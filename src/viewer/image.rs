// SPDX-License-Identifier: GPL-3.0-only
//! The picture viewer (ImageViewerScreen.kt): JPEG, PNG, WebP, GIF, HEIC, AVIF and everything else
//! the phone's image loaders (glycin) read, also on servers, in archives and in vaults. Swipe
//! through the folder's pictures, pinch or double-tap to zoom, rotate (only the view), the info
//! sheet, share, delete or open in another app. Pictures that aren't on this phone are read into
//! memory only (a vault's pictures are never written anywhere decrypted).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};

use super::decode;
use super::zoom::ZoomView;
use crate::fs::{FileEntry, registry};
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::widgets::*;
use crate::ui::window::Window;

/// Pictures read into memory (servers, archives, vaults) may be at most this big.
const MAX_MEMORY_BYTES: u64 = 256 * 1024 * 1024;
/// Decoded at most this big on the longer side (sharp when zoomed, without running out of memory).
const MAX_EDGE: u32 = 4096;

struct Slide {
    entry: FileEntry,
    zoom: ZoomView,
    overlay: gtk::Overlay,
    texture: RefCell<Option<gdk::Texture>>,
    rotation: Cell<u32>,
    state: Cell<u8>, // 0 not loaded, 1 loading, 2 shown, 3 failed
    /// Size of the picture (upright) and its EXIF, once read.
    info: RefCell<Option<((u32, u32), Option<super::exif::Exif>)>>,
    /// Bumped to stop an animation.
    anim: Cell<u64>,
}

/// Opens the viewer on [entries][index] (the pictures of one folder).
pub fn open(win: &Window, entries: Vec<FileEntry>, index: usize) {
    let entries: Vec<FileEntry> = entries.into_iter().filter(|e| !e.is_dir).collect();
    if entries.is_empty() {
        return;
    }
    let index = index.min(entries.len() - 1);
    let root = gtk::Overlay::new();
    root.add_css_class("viewer");
    let carousel = adw::Carousel::builder().allow_long_swipes(false).allow_scroll_wheel(true).hexpand(true).vexpand(true).build();
    root.set_child(Some(&carousel));
    let c = carousel.downgrade();
    crate::ui::pinch::edge(&root, move |on| {
        if let Some(c) = c.upgrade() {
            c.set_interactive(on && !c.has_css_class("zoomed"));
        }
    });
    let slides: Rc<RefCell<Vec<Rc<Slide>>>> = Rc::new(RefCell::new(vec![]));

    // Top bar: back, name and position.
    let top = hbox(4);
    top.add_css_class("viewer-bar");
    top.set_valign(gtk::Align::Start);
    let back = gtk::Button::builder().icon_name("go-previous-symbolic").tooltip_text(t("Back")).css_classes(["flat", "on-dark"]).build();
    top.append(&back);
    let titles = vbox(0);
    titles.set_hexpand(true);
    let name = gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::Middle).css_classes(["viewer-title", "heading"]).build();
    let pos = gtk::Label::builder().xalign(0.0).css_classes(["viewer-sub", "mono"]).build();
    titles.append(&name);
    titles.append(&pos);
    top.append(&titles);
    root.add_overlay(&top);

    // Bottom bar: rotate, info, share, open with, delete.
    let bottom = gtk::CenterBox::new();
    let row = hbox(12);
    bottom.set_center_widget(Some(&row));
    bottom.add_css_class("viewer-bar");
    bottom.set_valign(gtk::Align::End);
    root.add_overlay(&bottom);

    let page = adw::NavigationPage::builder().title(&entries[index].name).child(&root).build();
    {
        let p = page.clone();
        back.connect_clicked(move |_| {
            if let Some(nav) = p.parent().and_then(|w| w.downcast::<adw::NavigationView>().ok()) {
                nav.pop();
            }
        });
    }

    let current = {
        let (c, s) = (carousel.clone(), slides.clone());
        Rc::new(move || -> Option<Rc<Slide>> {
            let list = s.borrow();
            if list.is_empty() {
                return None;
            }
            let i = (c.position().round() as usize).min(list.len() - 1);
            Some(list[i].clone())
        })
    };

    let update_bar = {
        let (name, pos, c, s, cur) = (name.clone(), pos.clone(), carousel.clone(), slides.clone(), current.clone());
        Rc::new(move || {
            let n = s.borrow().len();
            if let Some(sl) = cur() {
                name.set_label(&sl.entry.name);
                let i = (c.position().round() as usize).min(n.saturating_sub(1));
                pos.set_label(&f("{n} / {total}", &[("n", &(i + 1)), ("total", &n)]));
                pos.set_visible(n > 1);
            }
        })
    };

    // Chrome shows and hides with a tap.
    let chrome = Rc::new(Cell::new(true));
    let toggle = {
        let (top, bottom, chrome) = (top.clone(), bottom.clone(), chrome.clone());
        Rc::new(move || {
            chrome.set(!chrome.get());
            top.set_visible(chrome.get());
            bottom.set_visible(chrome.get());
        })
    };

    for e in &entries {
        let zoom = ZoomView::new();
        zoom.set_hexpand(true);
        zoom.set_vexpand(true);
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&zoom));
        let sl = Rc::new(Slide { entry: e.clone(), zoom: zoom.clone(), overlay: overlay.clone(), texture: RefCell::new(None), rotation: Cell::new(0), state: Cell::new(0), info: RefCell::new(None), anim: Cell::new(0) });
        let tg = toggle.clone();
        zoom.connect_tap(move || tg());
        let c = carousel.clone();
        zoom.connect_zoom(move |scale| {
            let whole = scale <= 1.01;
            c.set_interactive(whole);
            if whole { c.remove_css_class("zoomed") } else { c.add_css_class("zoomed") }
        });
        carousel.append(&overlay);
        slides.borrow_mut().push(sl);
    }

    // Loads the shown picture and its neighbours; frees the others.
    let load_near = {
        let (c, s) = (carousel.clone(), slides.clone());
        Rc::new(move || {
            let list = s.borrow();
            if list.is_empty() {
                return;
            }
            let i = (c.position().round() as usize).min(list.len() - 1);
            for (k, sl) in list.iter().enumerate() {
                if k + 1 >= i && k <= i + 1 {
                    if sl.state.get() == 0 {
                        load(sl.clone());
                    }
                } else if sl.state.get() == 2 {
                    sl.anim.set(sl.anim.get() + 1);
                    sl.zoom.set_paintable(None::<&gdk::Texture>);
                    sl.texture.replace(None);
                    sl.state.set(0);
                }
            }
        })
    };

    {
        let (u, l, s) = (update_bar.clone(), load_near.clone(), slides.clone());
        carousel.connect_page_changed(move |_, _| {
            for sl in s.borrow().iter() {
                sl.zoom.reset();
            }
            u();
            l();
        });
    }

    // The buttons.
    let w = win.clone();
    let cur = current.clone();
    row.append(&square_button("object-rotate-right-symbolic", t("Rotate"), move || {
        if let Some(sl) = cur() {
            sl.rotation.set((sl.rotation.get() + 1) % 4);
            show(&sl);
        }
    }));
    let cur = current.clone();
    let w2 = w.clone();
    row.append(&square_button("dialog-information-symbolic", t("Info"), move || {
        if let Some(sl) = cur() {
            info_sheet(&w2, &sl);
        }
    }));
    let cur = current.clone();
    let w2 = w.clone();
    row.append(&square_button("send-to-symbolic", t("Share"), move || {
        if let Some(sl) = cur() {
            crate::ui::actions::share(&w2, std::slice::from_ref(&sl.entry));
        }
    }));
    let cur = current.clone();
    let w2 = w.clone();
    row.append(&square_button("document-open-symbolic", t("Open with"), move || {
        if let Some(sl) = cur() {
            crate::ui::actions::open_external(&w2, &sl.entry, true, false);
        }
    }));
    let del = {
        let (cur, w2, c, s, p, u, l) = (current.clone(), w.clone(), carousel.clone(), slides.clone(), page.clone(), update_bar.clone(), load_near.clone());
        square_button("user-trash-symbolic", t("Delete"), move || {
            let Some(sl) = cur() else { return };
            let (c, s, p, u, l, sl2) = (c.clone(), s.clone(), p.clone(), u.clone(), l.clone(), sl.clone());
            crate::ui::actions::delete(
                &w2,
                vec![sl.entry.clone()],
                Rc::new(move || {
                    c.remove(&sl2.overlay);
                    s.borrow_mut().retain(|x| !Rc::ptr_eq(x, &sl2));
                    if s.borrow().is_empty() {
                        if let Some(nav) = p.parent().and_then(|w| w.downcast::<adw::NavigationView>().ok()) {
                            nav.pop();
                        }
                        return;
                    }
                    u();
                    l();
                }),
            );
        })
    };
    row.append(&del);
    {
        // Delete only where things may be changed.
        let (cur, del) = (current.clone(), del.clone());
        let check = Rc::new(move || {
            if let Some(sl) = cur() {
                del.set_visible(!super::read_only(&sl.entry));
            }
        });
        let ch = check.clone();
        carousel.connect_position_notify(move |_| ch());
        glib::idle_add_local_once(move || check());
    }
    for b in [&row] {
        let mut c = b.first_child();
        while let Some(x) = c {
            x.add_css_class("on-dark");
            c = x.next_sibling();
        }
    }

    {
        let (c, u, l) = (carousel.clone(), update_bar.clone(), load_near.clone());
        let target = slides.borrow()[index].overlay.clone();
        // Scrolled to the picture once the carousel has its size: before that it can stay on the first.
        carousel.add_tick_callback(move |_, _| {
            if c.width() == 0 {
                return glib::ControlFlow::Continue;
            }
            c.scroll_to(&target, false);
            u();
            l();
            glib::ControlFlow::Break
        });
    }
    // Keys: arrows go through the pictures, Escape goes back.
    let keys = gtk::EventControllerKey::new();
    {
        let (c, s, p) = (carousel.clone(), slides.clone(), page.clone());
        keys.connect_key_pressed(move |_, key, _, _| {
            let list = s.borrow();
            let i = c.position().round() as usize;
            match key {
                gdk::Key::Right | gdk::Key::Page_Down if i + 1 < list.len() => c.scroll_to(&list[i + 1].overlay, true),
                gdk::Key::Left | gdk::Key::Page_Up if i > 0 => c.scroll_to(&list[i - 1].overlay, true),
                gdk::Key::Escape => {
                    if let Some(nav) = p.parent().and_then(|w| w.downcast::<adw::NavigationView>().ok()) {
                        nav.pop();
                    }
                }
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
    }
    root.add_controller(keys);
    {
        // Animations stop and memory goes when the viewer closes.
        let s = slides.clone();
        page.connect_hidden(move |_| {
            for sl in s.borrow().iter() {
                sl.anim.set(sl.anim.get() + 1);
                sl.texture.replace(None);
                sl.zoom.set_paintable(None::<&gdk::Texture>);
                sl.state.set(0);
            }
        });
        let l = load_near.clone();
        page.connect_shown(move |_| l());
    }
    win.push(&page);
}

/// What a worker thread sends back: the first frame, size, EXIF, and the bytes for animations.
struct Loaded {
    first: decode::Frame,
    size: (u32, u32),
    exif: Option<super::exif::Exif>,
    bytes: Option<glib::Bytes>,
    path: Option<std::path::PathBuf>,
}
// gdk::MemoryTexture and GBytes may move between threads.
unsafe impl Send for Loaded {}

fn load_blocking(e: &FileEntry) -> Result<Loaded, String> {
    let v = registry::get(&e.vfs).map_err(|x| x.msg)?;
    // On this phone: straight from the file (no size limit, nothing copied).
    let local = if e.vfs == crate::fs::local::ID { v.local_path(&e.path) } else { None };
    let (img, bytes, head) = match &local {
        Some(p) => {
            let head = std::fs::File::open(p).ok().and_then(|f| {
                use std::io::Read;
                let mut b = vec![];
                f.take(1024 * 1024).read_to_end(&mut b).ok().map(|_| b)
            });
            (decode::open(decode::Source::File(p)), None, head)
        }
        None => {
            if e.size > MAX_MEMORY_BYTES {
                return Err(t("This picture is too large to show here").into());
            }
            let b = super::read_bytes(e, MAX_MEMORY_BYTES, t("This picture is too large to show here")).map_err(|x| x.msg)?;
            let gb = glib::Bytes::from_owned(b);
            let head = gb[..gb.len().min(1024 * 1024)].to_vec();
            (decode::open(decode::Source::Bytes(gb.clone())), Some(gb), Some(head))
        }
    };
    let img = img.map_err(|m| if m == t(decode::TOO_LARGE) || m == t(decode::JPEG_XL) { m } else { t("This phone can't decode it. Another app may be able to open it.").to_string() })?;
    let size = img.size();
    let first = img.frame(MAX_EDGE).map_err(|_| t("This phone can't decode it. Another app may be able to open it.").to_string())?;
    let exif = head.as_deref().and_then(super::exif::read_exif);
    Ok(Loaded { first, size, exif, bytes, path: local })
}

fn load(sl: Rc<Slide>) {
    crate::debug(&format!("viewer: load {}", sl.entry.path));
    sl.state.set(1);
    let spin = super::spinner();
    sl.overlay.add_overlay(&spin);
    let e = sl.entry.clone();
    rt::spawn_local(async move {
        let r = rt::thread(move || load_blocking(&e)).await;
        crate::debug(&format!("viewer: loaded {:?}", r.as_ref().map(|l| l.size).map_err(|e| e.clone())));
        sl.overlay.remove_overlay(&spin);
        if sl.state.get() != 1 {
            return;
        }
        match r {
            Ok(l) => {
                sl.state.set(2);
                sl.info.replace(Some((l.size, l.exif)));
                let animated = l.first.delay_us > 0;
                sl.texture.replace(Some(l.first.texture));
                show(&sl);
                if animated {
                    animate(sl.clone(), l.path, l.bytes);
                }
            }
            Err(msg) => {
                sl.state.set(3);
                let b = vbox(8);
                b.set_valign(gtk::Align::Center);
                b.set_halign(gtk::Align::Center);
                b.set_margin_start(32);
                b.set_margin_end(32);
                b.append(&icon("image-missing-symbolic", 48, &["on-dark"]));
                let whole = msg == t("This picture is too large to show here") || msg == t("JPEG XL pictures can't be shown");
                b.append(&gtk::Label::builder().label(if whole { msg.clone() } else { t("Can't show this picture").to_string() }).wrap(true).justify(gtk::Justification::Center).css_classes(["viewer-title", "title-4"]).build());
                if !whole {
                    b.append(&gtk::Label::builder().label(msg).wrap(true).justify(gtk::Justification::Center).css_classes(["viewer-sub"]).build());
                }
                sl.overlay.add_overlay(&b);
            }
        }
    });
}

/// Shows the slide's picture turned as the user rotated it.
fn show(sl: &Slide) {
    let Some(tex) = sl.texture.borrow().clone() else { return };
    let r = sl.rotation.get();
    if r == 0 {
        sl.zoom.set_paintable(Some(&tex));
    } else {
        sl.zoom.set_paintable(Some(&rotate(&tex, r)));
    }
    sl.zoom.reset();
}

/// [tex] turned clockwise by [quarters] quarter turns.
pub fn rotate(tex: &gdk::Texture, quarters: u32) -> gdk::Texture {
    let (w, h) = (tex.width() as usize, tex.height() as usize);
    let mut d = gdk::TextureDownloader::new(tex);
    d.set_format(gdk::MemoryFormat::R8g8b8a8Premultiplied);
    let (bytes, stride) = d.download_bytes();
    let (out, nw, nh) = rotate_pixels(&bytes, w, h, stride, quarters);
    gdk::MemoryTexture::new(nw as i32, nh as i32, gdk::MemoryFormat::R8g8b8a8Premultiplied, &glib::Bytes::from_owned(out), nw * 4).upcast()
}

/// RGBA pixels turned clockwise by [quarters]: (pixels, width, height).
fn rotate_pixels(src: &[u8], w: usize, h: usize, stride: usize, quarters: u32) -> (Vec<u8>, usize, usize) {
    let q = quarters % 4;
    let (nw, nh) = if q % 2 == 1 { (h, w) } else { (w, h) };
    let mut out = vec![0u8; nw * nh * 4];
    for y in 0..h {
        for x in 0..w {
            let (nx, ny) = match q {
                1 => (h - 1 - y, x),
                2 => (w - 1 - x, h - 1 - y),
                3 => (y, w - 1 - x),
                _ => (x, y),
            };
            let s = y * stride + x * 4;
            let o = (ny * nw + nx) * 4;
            out[o..o + 4].copy_from_slice(&src[s..s + 4]);
        }
    }
    (out, nw, nh)
}

/// Plays an animated GIF or WebP frame by frame while it's on screen.
fn animate(sl: Rc<Slide>, path: Option<std::path::PathBuf>, bytes: Option<glib::Bytes>) {
    let run = sl.anim.get() + 1;
    sl.anim.set(run);
    let rx = decode::animate(path, bytes);
    rt::spawn_local(async move {
        while let Ok(frame) = rx.recv().await {
            if sl.anim.get() != run {
                return;
            }
            let delay = frame.delay_us.max(20_000);
            if sl.rotation.get() == 0 {
                sl.zoom.set_paintable(Some(&frame.texture));
            }
            sl.texture.replace(Some(frame.texture));
            glib::timeout_future(std::time::Duration::from_micros(delay as u64)).await;
        }
    });
}

fn info_row(list: &gtk::ListBox, label: &str, value: &str) {
    let r = adw::ActionRow::builder().title(glib::markup_escape_text(label)).subtitle(glib::markup_escape_text(value)).subtitle_selectable(true).css_classes(["property"]).build();
    r.set_subtitle_lines(0);
    list.append(&r);
}

/// The info sheet: where it is, size, dimensions, dates, camera, lens and exposure.
fn info_sheet(win: &Window, sl: &Slide) {
    let e = &sl.entry;
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).margin_start(12).margin_end(12).margin_bottom(16).build();
    let loc = if e.vfs.starts_with(crate::fs::archive::PREFIX) { super::display_path(&e.vfs, &e.path) } else { super::display_path(&e.vfs, &crate::fs::paths::parent(&e.path)) };
    info_row(&list, t("Name"), &e.name);
    info_row(&list, t("Location"), &loc);
    info_row(&list, t("Size"), &crate::ui::util::size(e.size));
    let info = sl.info.borrow();
    if let Some(((w, h), _)) = info.as_ref() {
        let mp = (*w as f64 * *h as f64) / 1_000_000.0;
        let mp = if crate::i18n::lang() == "en" { format!("{mp:.1}") } else { format!("{mp:.1}").replace('.', ",") };
        info_row(&list, t("Dimensions"), &f("{width} × {height} ({mp} MP)", &[("width", w), ("height", h), ("mp", &mp)]));
    }
    if e.modified > 0 {
        info_row(&list, t("Modified"), &crate::ui::util::date_time(e.modified, false));
    }
    if let Some((_, Some(x))) = info.as_ref() {
        if let Some(raw) = &x.date_time_original {
            info_row(&list, t("Taken"), &taken(raw));
        }
        if let Some(c) = camera(x) {
            info_row(&list, t("Camera"), &c);
        }
        if let Some(l) = &x.lens {
            info_row(&list, t("Lens"), l);
        }
        if let Some(ex) = exposure(x) {
            info_row(&list, t("Exposure"), &ex);
        }
    }
    let d = adw::Dialog::builder().content_width(480).title(t("Info")).build();
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&adw::HeaderBar::new());
    let sc = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(600).child(&list).build();
    tv.set_content(Some(&sc));
    d.set_child(Some(&tv));
    d.present(Some(win.widget()));
}

/// "2024:02:29 23:30:00" as a local date and time.
fn taken(raw: &str) -> String {
    let p: Vec<i32> = raw.split([':', ' ']).filter_map(|x| x.trim().parse().ok()).collect();
    if p.len() >= 6 {
        if let Ok(d) = glib::DateTime::from_local(p[0], p[1], p[2], p[3], p[4], p[5] as f64) {
            return crate::ui::util::date_time(d.to_unix() * 1000, false);
        }
    }
    raw.to_string()
}

pub fn camera(x: &super::exif::Exif) -> Option<String> {
    let make = x.make.as_deref().unwrap_or("").trim().to_string();
    let model = x.model.as_deref().unwrap_or("").trim().to_string();
    if model.is_empty() {
        return (!make.is_empty()).then_some(make);
    }
    if make.is_empty() || model.to_lowercase().starts_with(&make.to_lowercase()) {
        return Some(model);
    }
    Some(format!("{make} {model}"))
}

/// "f/1.8  1/120s  27mm  ISO 100".
pub fn exposure(x: &super::exif::Exif) -> Option<String> {
    let one = |v: f64| {
        let s = format!("{v:.1}");
        if crate::i18n::lang() == "en" { s } else { s.replace('.', ",") }
    };
    let mut parts = vec![];
    if let Some(fnum) = x.f_number {
        parts.push(format!("f/{}", one(fnum as f64)));
    }
    if let Some(e) = x.exposure.filter(|e| *e > 0.0) {
        parts.push(if e < 1.0 { format!("1/{}s", (1.0 / e).round() as i64) } else { format!("{}s", one(e as f64)) });
    }
    if let Some(fl) = x.focal.filter(|f| *f > 0.0) {
        parts.push(format!("{fl:.0}mm"));
    }
    if let Some(iso) = x.iso {
        parts.push(format!("ISO {iso}"));
    }
    (!parts.is_empty()).then(|| parts.join("  "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_pixels() {
        // 2×1: red, green → turned once: 1×2 red over green.
        let src = [255, 0, 0, 255, 0, 255, 0, 255];
        let (out, w, h) = rotate_pixels(&src, 2, 1, 8, 1);
        assert_eq!((w, h), (1, 2));
        assert_eq!(&out[..4], &[255, 0, 0, 255]);
        let (out, _, _) = rotate_pixels(&src, 2, 1, 8, 2);
        assert_eq!(&out[..4], &[0, 255, 0, 255]);
    }

    #[test]
    fn exposure_text() {
        let x = super::super::exif::Exif { f_number: Some(1.8), exposure: Some(1.0 / 120.0), focal: Some(26.6), iso: Some(100), make: Some("Fairphone".into()), model: Some("FP6".into()), ..Default::default() };
        assert_eq!(exposure(&x).unwrap(), "f/1.8  1/120s  27mm  ISO 100");
        assert_eq!(camera(&x).unwrap(), "Fairphone FP6");
    }
}
