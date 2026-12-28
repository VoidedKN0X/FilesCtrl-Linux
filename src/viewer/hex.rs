// SPDX-License-Identifier: GPL-3.0-only
//! The hex viewer (FileViewers.kt's HexViewerScreen): offset, 16 bytes in hex and the same bytes as
//! text, for any file of any size. Bytes are read in 4 KiB pieces as rows come into view (by
//! seeking, or reading through where a server can't seek), and only a few pieces are kept.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Seek, SeekFrom};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use adw::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};

use crate::fs::{FileEntry, FsError, R, Source, registry};
use crate::i18n::{plural, t};
use crate::rt;
use crate::ui::window::Window;

pub const ROW: u64 = 16;
const CHUNK: u64 = 4096;
const KEEP_CHUNKS: usize = 256;

/// "0x1F", "1f" (hex) or "4096" (decimal) as an offset; None when it isn't a number.
pub fn parse_offset(text: &str) -> Option<u64> {
    let t = text.trim().to_lowercase();
    if t.is_empty() {
        return None;
    }
    if let Some(h) = t.strip_prefix("0x") {
        u64::from_str_radix(h, 16).ok()
    } else if t.chars().any(|c| ('a'..='f').contains(&c)) {
        u64::from_str_radix(&t, 16).ok()
    } else {
        t.parse().ok()
    }
}

/// One row: offset, 16 bytes in hex, and as text (dots for anything that isn't printable ASCII).
/// [bytes] are the row's bytes when they're loaded; [n] how many the row has.
pub fn hex_line(start: u64, bytes: Option<&[u8]>, n: usize) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut s = format!("{start:08X}  ");
    let mut text = String::with_capacity(16);
    for i in 0..ROW as usize {
        if i == 8 {
            s.push(' ');
        }
        match bytes.and_then(|b| b.get(i)).filter(|_| i < n) {
            Some(&b) => {
                s.push(HEX[(b >> 4) as usize] as char);
                s.push(HEX[(b & 15) as usize] as char);
                s.push(' ');
                text.push(if (0x20..=0x7E).contains(&b) { b as char } else { '.' });
            }
            None => s.push_str(if i < n { ".. " } else { "   " }),
        }
    }
    s.push(' ');
    s.push_str(&text);
    s
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Rows {
        pub n: Cell<u32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Rows {
        const NAME: &'static str = "FilesCtrlHexRows";
        type Type = super::Rows;
        type Interfaces = (gio::ListModel,);
    }

    impl ObjectImpl for Rows {}

    impl ListModelImpl for Rows {
        fn item_type(&self) -> glib::Type {
            glib::BoxedAnyObject::static_type()
        }
        fn n_items(&self) -> u32 {
            self.n.get()
        }
        fn item(&self, position: u32) -> Option<glib::Object> {
            (position < self.n.get()).then(|| glib::BoxedAnyObject::new(position).upcast())
        }
    }
}

glib::wrapper! {
    /// Row numbers 0..n, made as they're shown.
    pub struct Rows(ObjectSubclass<imp::Rows>) @implements gio::ListModel;
}

impl Rows {
    fn new(n: u32) -> Self {
        let r: Rows = glib::Object::new();
        r.imp().n.set(n);
        r
    }
}

/// The open file on the worker side: read pieces by seeking, or by reading through.
struct Reader {
    entry: FileEntry,
    src: Option<Box<dyn Source>>,
    pos: u64,
}

impl Reader {
    fn chunk(&mut self, index: u64) -> R<Vec<u8>> {
        let at = index * CHUNK;
        if self.src.is_none() {
            let v = registry::get(&self.entry.vfs)?;
            self.src = Some(v.open_read(&self.entry.path)?);
            self.pos = 0;
        }
        let src = self.src.as_mut().unwrap();
        if self.pos != at {
            match src.seek(SeekFrom::Start(at)) {
                Ok(p) if p == at => self.pos = at,
                _ => {
                    // Can't seek: read through (from the start again when going back).
                    if at < self.pos {
                        let v = registry::get(&self.entry.vfs)?;
                        *src = v.open_read(&self.entry.path)?;
                        self.pos = 0;
                    }
                    let skip = at - self.pos;
                    let n = std::io::copy(&mut (&mut *src).take(skip), &mut std::io::sink()).map_err(|e| FsError::new(e.to_string()))?;
                    self.pos += n;
                }
            }
        }
        let mut buf = Vec::with_capacity(CHUNK as usize);
        (&mut *src).take(CHUNK).read_to_end(&mut buf).map_err(|e| FsError::new(e.to_string()))?;
        self.pos += buf.len() as u64;
        Ok(buf)
    }
}

pub fn open(win: &Window, e: &FileEntry) {
    let sub = format!("{} · {}", crate::ui::util::size(e.size), plural(e.size.min(i64::MAX as u64) as i64, "{n} byte", "{n} bytes", &[]));
    let (page, tv, _) = super::frame(&e.name, Some(&sub), "hex");
    tv.set_content(Some(&super::spinner()));
    let e = e.clone();
    let tv2 = tv.clone();
    rt::spawn_local(async move {
        let e2 = e.clone();
        // The real size (the listing may not know it, e.g. inside archives).
        let st = rt::thread(move || registry::get(&e2.vfs).and_then(|v| v.stat(&e2.path))).await;
        match st {
            Err(err) => tv2.set_content(Some(&super::error_view(&e.name, &err.msg))),
            Ok(s) if s.size == 0 => tv2.set_content(Some(&super::error_view(&e.name, t("This file is empty.")))),
            Ok(s) => tv2.set_content(Some(&view(e, s.size))),
        }
    });
    win.push(&page);
}

fn view(e: FileEntry, size: u64) -> gtk::Box {
    let rows_n = size.div_ceil(ROW).min(u32::MAX as u64) as u32;
    let model = Rows::new(rows_n);
    let chunks: Rc<RefCell<HashMap<u64, Rc<Vec<u8>>>>> = Rc::new(RefCell::new(HashMap::new()));
    let order: Rc<RefCell<VecDeque<u64>>> = Rc::new(RefCell::new(VecDeque::new()));
    let pending: Rc<RefCell<HashSet<u64>>> = Rc::new(RefCell::new(HashSet::new()));
    let reader = Arc::new(Mutex::new(Reader { entry: e.clone(), src: None, pos: 0 }));
    let failed: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let l = gtk::Label::builder().xalign(0.0).css_classes(["mono", "hex-row"]).selectable(false).build();
        l.set_margin_start(12);
        l.set_margin_end(12);
        item.downcast_ref::<gtk::ListItem>().unwrap().set_child(Some(&l));
    });
    {
        let (chunks, order, pending, reader, model, failed) = (chunks.clone(), order.clone(), pending.clone(), reader.clone(), model.clone(), failed.clone());
        factory.connect_bind(move |_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().unwrap();
            let Some(row) = item.item().and_then(|o| o.downcast::<glib::BoxedAnyObject>().ok()).map(|b| *b.borrow::<u32>()) else { return };
            let label = item.child().and_downcast::<gtk::Label>().unwrap();
            let start = row as u64 * ROW;
            let n = (size - start).min(ROW) as usize;
            let ci = start / CHUNK;
            let at = (start % CHUNK) as usize;
            let have = chunks.borrow().get(&ci).cloned();
            match have {
                Some(c) => label.set_label(&hex_line(start, c.get(at..), n)),
                None => {
                    label.set_label(&hex_line(start, None, n));
                    if failed.borrow().is_some() || !pending.borrow_mut().insert(ci) {
                        return;
                    }
                    let (r, chunks, order, pending, model, failed) = (reader.clone(), chunks.clone(), order.clone(), pending.clone(), model.clone(), failed.clone());
                    rt::spawn_local(async move {
                        let got = rt::thread(move || r.lock().unwrap().chunk(ci)).await;
                        pending.borrow_mut().remove(&ci);
                        match got {
                            Ok(b) => {
                                chunks.borrow_mut().insert(ci, Rc::new(b));
                                let mut o = order.borrow_mut();
                                o.push_back(ci);
                                while o.len() > KEEP_CHUNKS {
                                    if let Some(old) = o.pop_front() {
                                        chunks.borrow_mut().remove(&old);
                                    }
                                }
                                // The rows of this piece are shown again with their bytes.
                                let first = (ci * CHUNK / ROW) as u32;
                                let count = ((CHUNK / ROW) as u32).min(model.imp().n.get().saturating_sub(first));
                                model.items_changed(first, count, count);
                            }
                            Err(err) => {
                                failed.replace(Some(err.msg));
                            }
                        }
                    });
                }
            }
        });
    }
    let list = gtk::ListView::new(Some(gtk::NoSelection::new(Some(model.clone()))), Some(factory));
    list.add_css_class("hex-list");
    let sc = gtk::ScrolledWindow::builder().vexpand(true).child(&list).build();

    // "Go to offset".
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    bar.set_margin_start(12);
    bar.set_margin_end(12);
    bar.set_margin_top(6);
    let entry = gtk::Entry::builder().placeholder_text(t("Go to offset")).hexpand(true).input_purpose(gtk::InputPurpose::FreeForm).build();
    entry.set_tooltip_text(Some(t("Decimal (4096) or hex (0x1000)")));
    let go = gtk::Button::builder().label(t("Go")).css_classes(["flat"]).build();
    bar.append(&entry);
    bar.append(&go);
    let hint = gtk::Label::builder().label(t("Decimal (4096) or hex (0x1000)")).xalign(0.0).wrap(true).css_classes(["dim-label", "caption"]).margin_start(16).margin_end(16).margin_bottom(4).build();
    let jump = {
        let (entry, list) = (entry.clone(), list.clone());
        Rc::new(move || {
            if let Some(off) = parse_offset(&entry.text()) {
                let row = (off.min(size.saturating_sub(1)) / ROW).min(u32::MAX as u64) as u32;
                list.scroll_to(row, gtk::ListScrollFlags::NONE, None);
            }
        })
    };
    let j = jump.clone();
    go.connect_clicked(move |_| j());
    entry.connect_activate(move |_| jump());

    let b = gtk::Box::new(gtk::Orientation::Vertical, 0);
    b.append(&bar);
    b.append(&hint);
    b.append(&sc);
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets() {
        assert_eq!(parse_offset("4096"), Some(4096));
        assert_eq!(parse_offset("0x1000"), Some(4096));
        assert_eq!(parse_offset("1f"), Some(31));
        assert_eq!(parse_offset(" "), None);
        assert_eq!(parse_offset("xyz"), None);
    }

    #[test]
    fn rows() {
        let b: Vec<u8> = (0x41..0x51).collect();
        assert_eq!(hex_line(16, Some(&b), 16), "00000010  41 42 43 44 45 46 47 48  49 4A 4B 4C 4D 4E 4F 50  ABCDEFGHIJKLMNOP");
        assert_eq!(hex_line(0, Some(&[0, 0x7f]), 2), format!("00000000  00 7F {} ..", " ".repeat(3 * 6 + 1 + 3 * 8)));
        assert!(hex_line(0, None, 3).starts_with("00000000  .. .. ..    "));
    }
}
