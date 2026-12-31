// SPDX-License-Identifier: GPL-3.0-only
//! The text editor (EditorScreen.kt, EditorActivity.kt) for config files and notes: files in
//! FilesCtrl (on this phone, on servers, in archives and vaults) and files other apps hand over
//! (`filesctrl --edit FILE`, "Open with" for text). Up to 4 MB; UTF-8 (a BOM is kept) or, when the
//! bytes aren't UTF-8, Windows-1252; saved back the same way.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::fs::{FileEntry, FsError, Location, R, paths, registry};
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::window::Window;

pub const MAX_EDIT_BYTES: u64 = 4 * 1024 * 1024;

/// How the bytes were decoded, so saving writes them back the same way.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Encoding {
    Utf8 { bom: bool },
    Windows1252,
}

impl Encoding {
    pub fn label(self) -> String {
        match self {
            Encoding::Utf8 { bom: true } => t("UTF-8 BOM").into(),
            Encoding::Utf8 { bom: false } => "UTF-8".into(),
            Encoding::Windows1252 => "windows-1252".into(),
        }
    }
    pub fn encode(self, text: &str) -> Vec<u8> {
        match self {
            Encoding::Utf8 { bom } => {
                let mut out = if bom { vec![0xEF, 0xBB, 0xBF] } else { vec![] };
                out.extend_from_slice(text.as_bytes());
                out
            }
            Encoding::Windows1252 => text.chars().map(|c| cp1252_byte(c).unwrap_or(b'?')).collect(),
        }
    }
}

/// Windows-1252's characters for 0x80..0x9F (the rest is Latin-1); '\0' where it has none.
const CP1252: [char; 32] = [
    '€', '\0', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\0', 'Ž', '\0', '\0', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\0', 'ž', 'Ÿ',
];

fn cp1252_char(b: u8) -> char {
    if (0x80..0xA0).contains(&b) {
        let c = CP1252[(b - 0x80) as usize];
        if c == '\0' { b as char } else { c }
    } else {
        b as char
    }
}

fn cp1252_byte(c: char) -> Option<u8> {
    let u = c as u32;
    if u < 0x80 || (0xA0..=0xFF).contains(&u) {
        return Some(u as u8);
    }
    CP1252.iter().position(|x| *x == c).map(|i| 0x80 + i as u8).or(if (0x80..0xA0).contains(&u) { Some(u as u8) } else { None })
}

/// NUL bytes near the start mean it isn't text (images, archives, programs).
pub fn looks_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8000).any(|b| *b == 0)
}

/// UTF-8 (with or without BOM) when the bytes are valid UTF-8, otherwise Windows-1252.
pub fn decode(bytes: &[u8]) -> (String, Encoding) {
    let bom = bytes.starts_with(&[0xEF, 0xBB, 0xBF]);
    let body = if bom { &bytes[3..] } else { bytes };
    match std::str::from_utf8(body) {
        Ok(s) => (s.to_string(), Encoding::Utf8 { bom }),
        Err(_) => (body.iter().map(|b| cp1252_char(*b)).collect(), Encoding::Windows1252),
    }
}

/// What the editor loads and saves.
#[derive(Clone)]
enum Src {
    Vfs(FileEntry),
    /// A file another app handed over.
    Uri(gio::File),
}

impl Src {
    fn name(&self) -> String {
        match self {
            Src::Vfs(e) => e.name.clone(),
            Src::Uri(f) => f.basename().map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|| t("Text file").into()),
        }
    }
    fn read(&self) -> R<Vec<u8>> {
        match self {
            Src::Vfs(e) => {
                let v = registry::get(&e.vfs)?;
                if v.stat(&e.path).map(|s| s.size > MAX_EDIT_BYTES).unwrap_or(false) {
                    return Err(FsError::new(t("This file is too large to edit here (over 4 MB).")));
                }
                let b = crate::fs::read_all(&*v, &e.path, MAX_EDIT_BYTES)?;
                if b.len() as u64 > MAX_EDIT_BYTES {
                    return Err(FsError::new(t("This file is too large to edit here (over 4 MB).")));
                }
                Ok(b)
            }
            Src::Uri(f) => {
                let s = f.read(gio::Cancellable::NONE).map_err(|e| FsError::new(if e.matches(gio::IOErrorEnum::PermissionDenied) { t("The other app didn't give permission to read this file.").to_string() } else { e.message().to_string() }))?;
                use std::io::Read;
                let mut out = vec![];
                s.into_read().take(MAX_EDIT_BYTES + 1).read_to_end(&mut out).map_err(|e| FsError::new(e.to_string()))?;
                if out.len() as u64 > MAX_EDIT_BYTES {
                    return Err(FsError::new(t("This file is too large to edit here (over 4 MB).")));
                }
                Ok(out)
            }
        }
    }
    fn write(&self, bytes: &[u8]) -> R<()> {
        match self {
            Src::Vfs(e) => {
                let v = registry::get(&e.vfs)?;
                if v.read_only() {
                    return Err(FsError::new(t("Not allowed to save here. Use \"Save a copy\" instead.")));
                }
                crate::ops::whole::save(&*v, &e.path, bytes)
            }
            Src::Uri(f) => f
                .replace_contents(bytes, None, false, gio::FileCreateFlags::NONE, gio::Cancellable::NONE)
                .map(|_| ())
                .map_err(|e| FsError::new(if e.matches(gio::IOErrorEnum::PermissionDenied) || e.matches(gio::IOErrorEnum::ReadOnly) { t("Not allowed to save here. Use \"Save a copy\" instead.").to_string() } else { e.message().to_string() })),
        }
    }
    /// (subtitle, read-only)
    fn describe(&self) -> (String, bool) {
        match self {
            Src::Vfs(e) => (crate::fs::registry::title_of(&e.vfs), super::read_only(e)),
            Src::Uri(file) => {
                let writable = file.query_info("access::can-write", gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE).map(|i| !i.has_attribute("access::can-write") || i.boolean("access::can-write")).unwrap_or(false);
                let place = file.parent().map(|p| p.parse_name().to_string()).unwrap_or_default();
                let mut parts = vec![];
                if !place.is_empty() {
                    parts.push(f("From {place}", &[("place", &place)]));
                }
                if !writable {
                    parts.push(t("read-only").into());
                }
                (parts.join(" · "), !writable)
            }
        }
    }
    fn folder(&self) -> Option<Location> {
        match self {
            Src::Vfs(e) => Some(e.parent_location()),
            Src::Uri(f) => f.parent().and_then(|p| p.path()).map(|p| Location::local(p.to_string_lossy().to_string())),
        }
    }
}

/// Opens [e] in the editor.
pub fn open(win: &Window, e: &FileEntry) {
    editor(win, Src::Vfs(e.clone()));
}

/// Opens a file another app handed over (a URI or a path).
pub fn open_uri(win: &Window, uri: &str) {
    let f = if uri.contains("://") { gio::File::for_uri(uri) } else { gio::File::for_path(uri) };
    // A file on this phone opens like one in FilesCtrl (same saving, folder refreshed after).
    if let Some(p) = f.path() {
        let lv = crate::fs::local::LocalVfs;
        use crate::fs::Vfs;
        if let Ok(e) = lv.stat(&p.to_string_lossy()) {
            if !e.is_dir {
                return editor(win, Src::Vfs(e));
            }
        }
    }
    editor(win, Src::Uri(f));
}

fn editor(win: &Window, src: Src) {
    let name = src.name();
    let tv = adw::ToolbarView::new();
    let wt = crate::ui::widgets::BackBar::new(&name, None, Some(Box::new(|| {})));
    let hb = wt.hb.clone();
    tv.add_top_bar(&hb);
    let page = adw::NavigationPage::builder().title(&name).child(&tv).build();
    tv.set_content(Some(&super::spinner()));

    // The bar's back button (it asks first when there are unsaved changes).
    let back = wt.back.clone();
    let wrap = gtk::ToggleButton::builder().icon_name("view-wrapped-symbolic").tooltip_text(t("Wrap lines")).active(true).build();
    let save = gtk::Button::builder().icon_name("document-save-symbolic").tooltip_text(t("Save")).sensitive(false).build();
    let more = gtk::MenuButton::builder().icon_name("view-more-symbolic").tooltip_text(t("More")).build();
    hb.pack_end(&more);
    hb.pack_end(&save);
    hb.pack_end(&wrap);
    for w in [wrap.upcast_ref::<gtk::Widget>(), save.upcast_ref(), more.upcast_ref()] {
        w.set_sensitive(false);
    }

    let view = gtk::TextView::builder().monospace(true).wrap_mode(gtk::WrapMode::WordChar).left_margin(12).right_margin(12).top_margin(8).bottom_margin(8).build();
    view.add_css_class("editor");
    let buffer = view.buffer();
    let original: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
    let encoding = Rc::new(Cell::new(Encoding::Utf8 { bom: false }));
    let (subtitle, read_only) = (Rc::new(RefCell::new(String::new())), Rc::new(Cell::new(false)));
    let loaded = Rc::new(Cell::new(false));
    let saving = Rc::new(Cell::new(false));

    let text_of = {
        let b = buffer.clone();
        Rc::new(move || b.text(&b.start_iter(), &b.end_iter(), false).to_string())
    };
    let dirty = {
        let (o, tx, l) = (original.clone(), text_of.clone(), loaded.clone());
        Rc::new(move || l.get() && *o.borrow() != tx())
    };
    let refresh = {
        let (wt, sub, enc, dirty, save, page, name, ro, l) = (wt.clone(), subtitle.clone(), encoding.clone(), dirty.clone(), save.clone(), page.clone(), name.clone(), read_only.clone(), loaded.clone());
        Rc::new(move || {
            let d = dirty();
            wt.set_title(&format!("{}{name}", if d { "• " } else { "" }));
            let parts: Vec<String> = [sub.borrow().clone(), if l.get() { enc.get().label() } else { String::new() }].into_iter().filter(|s| !s.is_empty()).collect();
            wt.set_subtitle(&parts.join(" · "));
            save.set_sensitive(l.get() && (d || ro.get()));
            // Swiping back or Escape would lose the changes: only the back button (which asks) leaves.
            page.set_can_pop(!d);
        })
    };
    {
        let r = refresh.clone();
        let id = buffer.connect_changed(move |_| r());
        // The buffer's handler holds the page (through refresh), and the page the buffer: drop the
        // handler once the page is closed, or every opened file stays in memory (release.rs).
        let (b, id) = (buffer.clone(), RefCell::new(Some(id)));
        crate::ui::release::on_close(&page, move || {
            if let Some(id) = id.take() {
                b.disconnect(id);
            }
        });
    }
    {
        let v = view.clone();
        wrap.connect_toggled(move |b| v.set_wrap_mode(if b.is_active() { gtk::WrapMode::WordChar } else { gtk::WrapMode::None }));
    }

    // Saving, in place or as a copy; [then] runs after it worked.
    let save_to: Rc<dyn Fn(Option<Location>, Option<Rc<dyn Fn()>>)> = {
        let (w, src, tx, enc, orig, r, saving) = (win.clone(), src.clone(), text_of.clone(), encoding.clone(), original.clone(), refresh.clone(), saving.clone());
        let name = name.clone();
        Rc::new(move |copy_into: Option<Location>, then: Option<Rc<dyn Fn()>>| {
            if saving.get() {
                return;
            }
            saving.set(true);
            let text = tx();
            let bytes = enc.get().encode(&text);
            let (w, src, orig, r, saving, name) = (w.clone(), src.clone(), orig.clone(), r.clone(), saving.clone(), name.clone());
            rt::spawn_local(async move {
                let in_place = copy_into.is_none();
                let res = rt::thread(move || -> R<Option<Location>> {
                    match copy_into {
                        None => {
                            src.write(&bytes)?;
                            Ok(src.folder())
                        }
                        Some(dir) => {
                            let v = registry::get(&dir.vfs)?;
                            let target = paths::join(&dir.path, &paths::unique(&dir.path, &name, |p| v.exists(p)));
                            crate::ops::whole::save(&*v, &target, &bytes).map_err(|e| FsError::new(format!("{}: {}", t("Couldn't create the copy"), e.msg)))?;
                            Ok(Some(dir))
                        }
                    }
                })
                .await;
                saving.set(false);
                match res {
                    Ok(folder) => {
                        if in_place {
                            *orig.borrow_mut() = text;
                        }
                        r();
                        w.toast(t("Saved"));
                        if let Some(l) = folder {
                            crate::events::send_changed(l);
                        }
                        if let Some(then) = then {
                            then();
                        }
                    }
                    Err(e) => w.toast(&if e.msg.is_empty() { t("Save failed").to_string() } else { e.msg }),
                }
            });
        })
    };
    let save_copy: Rc<dyn Fn(Option<Rc<dyn Fn()>>)> = {
        let (w, st, src) = (win.clone(), save_to.clone(), src.clone());
        Rc::new(move |then: Option<Rc<dyn Fn()>>| {
            let st = st.clone();
            crate::ui::picker::pick_folder(&w, t("Save a copy"), t("Save here"), src.folder(), true, Rc::new(move |loc: Location| st(Some(loc), then.clone())));
        })
    };
    {
        let (st, sc, ro) = (save_to.clone(), save_copy.clone(), read_only.clone());
        save.connect_clicked(move |_| if ro.get() { sc(None) } else { st(None, None) });
    }
    {
        let menu = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let pop = gtk::Popover::new();
        let b = gtk::Button::builder().label(t("Save a copy")).css_classes(["flat"]).build();
        let (sc, p2) = (save_copy.clone(), pop.clone());
        b.connect_clicked(move |_| {
            p2.popdown();
            sc(None);
        });
        menu.append(&b);
        pop.set_child(Some(&menu));
        more.set_popover(Some(&pop));
    }
    let leave = {
        let p = page.clone();
        Rc::new(move || {
            p.set_can_pop(true);
            if let Some(nav) = p.parent().and_then(|w| w.downcast::<adw::NavigationView>().ok()) {
                nav.pop();
            }
        })
    };
    {
        let (w, dirty, ro, st, sc, leave, name) = (win.clone(), dirty.clone(), read_only.clone(), save_to.clone(), save_copy.clone(), leave.clone(), name.clone());
        back.connect_clicked(move |_| {
            if !dirty() {
                leave();
                return;
            }
            let d = adw::AlertDialog::new(
                Some(t("Unsaved changes")),
                Some(&if ro.get() { f("{name} can't be changed in place. Save your edits as a copy?", &[("name", &name)]) } else { f("Save your changes to {name}?", &[("name", &name)]) }),
            );
            d.add_responses(&[("cancel", t("Cancel")), ("discard", t("Discard")), ("save", if ro.get() { t("Save a copy") } else { t("Save") })]);
            d.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
            d.set_response_appearance("save", adw::ResponseAppearance::Suggested);
            d.set_default_response(Some("save"));
            d.set_close_response("cancel");
            let (ro, st, sc, leave) = (ro.clone(), st.clone(), sc.clone(), leave.clone());
            d.connect_response(None, move |_, r| match r {
                "discard" => leave(),
                "save" => {
                    let l = leave.clone();
                    let then: Rc<dyn Fn()> = Rc::new(move || l());
                    if ro.get() { sc(Some(then)) } else { st(None, Some(then)) }
                }
                _ => {}
            });
            d.connect_map(|d| crate::ui::widgets::whole_buttons(d.upcast_ref()));
            d.present(Some(w.widget()));
        });
    }

    // Loading.
    {
        let (tv, view, buffer, orig, enc, sub, ro, loaded, r, name) = (tv.clone(), view.clone(), buffer.clone(), original.clone(), encoding.clone(), subtitle.clone(), read_only.clone(), loaded.clone(), refresh.clone(), name.clone());
        let (wrap, save, more) = (wrap.clone(), save.clone(), more.clone());
        let src = src.clone();
        rt::spawn_local(async move {
            let s2 = src.clone();
            let res = rt::thread(move || {
                let (subtitle, read_only) = s2.describe();
                s2.read().map(|b| (b, subtitle, read_only))
            })
            .await;
            match res {
                Err(e) => tv.set_content(Some(&super::error_view(&name, &if e.msg.is_empty() { t("Couldn't open the file").to_string() } else { e.msg }))),
                Ok((bytes, subtitle, read_only)) => {
                    *sub.borrow_mut() = subtitle;
                    ro.set(read_only);
                    if read_only {
                        save.set_icon_name("document-save-as-symbolic");
                        save.set_tooltip_text(Some(t("Save a copy")));
                    }
                    if looks_binary(&bytes) {
                        r();
                        tv.set_content(Some(&super::error_view(&name, t("This looks like a binary file, not text, so it can't be edited here."))));
                        return;
                    }
                    let (text, e) = decode(&bytes);
                    enc.set(e);
                    *orig.borrow_mut() = text.clone();
                    buffer.set_text(&text);
                    buffer.place_cursor(&buffer.start_iter());
                    loaded.set(true);
                    for w in [wrap.upcast_ref::<gtk::Widget>(), more.upcast_ref()] {
                        w.set_sensitive(true);
                    }
                    let sc = gtk::ScrolledWindow::builder().vexpand(true).hexpand(true).child(&view).build();
                    tv.set_content(Some(&sc));
                    r();
                }
            }
        });
    }
    let _ = glib::MainContext::default();
    win.push(&page);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodings() {
        let (s, e) = decode(b"\xEF\xBB\xBFhi");
        assert_eq!((s.as_str(), e), ("hi", Encoding::Utf8 { bom: true }));
        assert_eq!(e.encode("hé"), b"\xEF\xBB\xBFh\xC3\xA9");
        let (s, e) = decode(b"caf\xE9 \x80");
        assert_eq!((s.as_str(), e), ("café €", Encoding::Windows1252));
        assert_eq!(e.encode(&s), b"caf\xE9 \x80");
        let (_, e) = decode("plain ✓".as_bytes());
        assert_eq!(e, Encoding::Utf8 { bom: false });
        assert!(looks_binary(b"\x89PNG\r\n\x1a\n\0\0"));
        assert!(!looks_binary(b"key = value\n"));
    }
}
