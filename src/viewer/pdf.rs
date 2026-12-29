// SPDX-License-Identifier: GPL-3.0-only
//! The PDF viewer (FileViewers.kt's PdfViewerScreen) on poppler, the PDF library the phone's
//! document viewers use: pages one under the other at the screen's width, drawn when they come into
//! view and kept in memory only, zoom with a pinch or the buttons, and the page number.
//! Password-protected PDFs open in another app.

use std::cell::Cell;
use std::ffi::{c_char, c_int, c_void};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use adw::prelude::*;
use gtk::glib::translate::*;
use gtk::{gdk, glib};

use crate::fs::FileEntry;
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::widgets::*;
use crate::ui::window::Window;

unsafe extern "C" {
    fn poppler_document_new_from_bytes(bytes: *mut glib::ffi::GBytes, password: *const c_char, error: *mut *mut glib::ffi::GError) -> *mut c_void;
    fn poppler_document_get_n_pages(doc: *mut c_void) -> c_int;
    fn poppler_document_get_page(doc: *mut c_void, index: c_int) -> *mut c_void;
    fn poppler_page_get_size(page: *mut c_void, w: *mut f64, h: *mut f64);
    fn poppler_page_render(page: *mut c_void, cairo: *mut gtk::cairo::ffi::cairo_t);
    fn poppler_error_quark() -> glib::ffi::GQuark;
}

const MAX_BYTES: u64 = 512 * 1024 * 1024;
const POPPLER_ERROR_ENCRYPTED: i32 = 1;

/// An open document; poppler is used by one thread at a time (behind the mutex).
struct Doc(*mut c_void);
unsafe impl Send for Doc {}
impl Drop for Doc {
    fn drop(&mut self) {
        unsafe { glib::gobject_ffi::g_object_unref(self.0 as *mut _) };
    }
}

enum OpenError {
    Protected,
    Other(String),
}

fn open_doc(bytes: Vec<u8>) -> Result<(Doc, Vec<(f64, f64)>), OpenError> {
    let gb = glib::Bytes::from_owned(bytes);
    let mut err: *mut glib::ffi::GError = std::ptr::null_mut();
    let d = unsafe { poppler_document_new_from_bytes(gb.to_glib_none().0, std::ptr::null(), &mut err) };
    if d.is_null() {
        let e: Option<glib::Error> = if err.is_null() { None } else { Some(unsafe { from_glib_full(err) }) };
        let protected = e.as_ref().map(|e| unsafe { e.as_ptr().as_ref() }.map(|x| x.domain == unsafe { poppler_error_quark() } && x.code == POPPLER_ERROR_ENCRYPTED).unwrap_or(false)).unwrap_or(false);
        return Err(if protected { OpenError::Protected } else { OpenError::Other(e.map(|e| e.message().to_string()).unwrap_or_else(|| t("Couldn't open the file").into())) });
    }
    if !err.is_null() {
        unsafe { glib::ffi::g_error_free(err) };
    }
    let doc = Doc(d);
    let n = unsafe { poppler_document_get_n_pages(d) }.max(0);
    let mut sizes = vec![];
    for i in 0..n {
        let p = unsafe { poppler_document_get_page(d, i) };
        let (mut w, mut h) = (612.0, 792.0);
        if !p.is_null() {
            unsafe {
                poppler_page_get_size(p, &mut w, &mut h);
                glib::gobject_ffi::g_object_unref(p as *mut _);
            }
        }
        sizes.push((w.max(1.0), h.max(1.0)));
    }
    Ok((doc, sizes))
}

/// Pixels of page [i] at [width] pixels wide: (width, height, BGRA premultiplied, stride).
fn render(doc: &Doc, i: usize, width: i32) -> Option<(i32, i32, Vec<u8>, usize)> {
    let p = unsafe { poppler_document_get_page(doc.0, i as c_int) };
    if p.is_null() {
        return None;
    }
    let (mut w, mut h) = (0.0, 0.0);
    unsafe { poppler_page_get_size(p, &mut w, &mut h) };
    let scale = width as f64 / w.max(1.0);
    let (pw, ph) = (width.max(1), ((h * scale).round() as i32).clamp(1, 16384));
    let out = (|| {
        let mut surf = gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, pw, ph).ok()?;
        {
            let cr = gtk::cairo::Context::new(&surf).ok()?;
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.paint().ok()?;
            cr.scale(scale, scale);
            unsafe { poppler_page_render(p, cr.to_raw_none()) };
        }
        surf.flush();
        let stride = surf.stride() as usize;
        let data = surf.data().ok()?.to_vec();
        Some((pw, ph, data, stride))
    })();
    unsafe { glib::gobject_ffi::g_object_unref(p as *mut _) };
    out
}

struct PageView {
    picture: gtk::Picture,
    /// Pixels wide it was rendered at (0: not rendered).
    rendered: Cell<i32>,
    loading: Cell<bool>,
}

pub fn open(win: &Window, e: &FileEntry) {
    let (page, tv, bar) = super::frame(&e.name, None, "pdf");
    tv.set_content(Some(&super::spinner()));
    let e = e.clone();
    let tv2 = tv.clone();
    rt::spawn_local(async move {
        let e2 = e.clone();
        let r = rt::thread(move || {
            let b = super::read_bytes(&e2, MAX_BYTES, t("Couldn't open the file")).map_err(|x| OpenError::Other(x.msg))?;
            open_doc(b)
        })
        .await;
        match r {
            Err(OpenError::Protected) => tv2.set_content(Some(&super::error_view(&e.name, t("This PDF has a password. Open it in another app.")))),
            Err(OpenError::Other(m)) => tv2.set_content(Some(&super::error_view(&e.name, &m))),
            Ok((doc, sizes)) => show(&tv2, &bar, Arc::new(Mutex::new(doc)), sizes),
        }
    });
    win.push(&page);
}

/// A page is drawn at most this wide.
const MAX_PX: i32 = 2400;

/// Above, between and below the pages; it doesn't grow with the zoom.
const GAP: f64 = 8.0;

fn page_width(window: i32, zoom: f64) -> i32 {
    ((window - 16).max(100) as f64 * zoom) as i32
}

fn page_height(width: i32, (pw, ph): (f64, f64)) -> i32 {
    (width as f64 * ph / pw) as i32
}

/// Where the point `y` of pages `old` wide is when they are `new` wide, and the height of all of them.
fn place(sizes: &[(f64, f64)], old: i32, new: i32, y: f64) -> (f64, f64) {
    let (mut was, mut now, mut at) = (GAP, GAP, None);
    for s in sizes {
        let (h0, h1) = (page_height(old, *s) as f64, page_height(new, *s) as f64);
        // (In the gap below a page: its end.)
        if at.is_none() && y < was + h0 + GAP {
            at = Some(now + ((y - was) / h0.max(1.0)).clamp(0.0, 1.0) * h1);
        }
        was += h0 + GAP;
        now += h1 + GAP;
    }
    (at.unwrap_or(now), now)
}

/// The page in the middle of what's in view, and the pages to have drawn: those in view and one view
/// further up and down.
fn in_view(sizes: &[(f64, f64)], width: i32, top: f64, view: f64) -> (usize, std::ops::Range<usize>) {
    let (mut next, mut current, mut first, mut end) = (GAP, 0, None, 0);
    for (i, s) in sizes.iter().enumerate() {
        let (y0, y1) = (next, next + page_height(width, *s) as f64);
        next = y1 + GAP;
        if y0 <= top + view / 2.0 {
            current = i;
        }
        if y1 >= top - view && y0 <= top + 2.0 * view {
            first.get_or_insert(i);
            end = i + 1;
        }
    }
    (current, first.unwrap_or(end)..end)
}

struct Viewer {
    // (Weak: the scroller's own handlers hold the viewer.)
    sc: glib::WeakRef<gtk::ScrolledWindow>,
    label: gtk::Label,
    doc: Arc<Mutex<Doc>>,
    sizes: Vec<(f64, f64)>,
    pages: Vec<PageView>,
    zoom: Cell<f64>,
    /// The window's width the pages were last laid out for (0: not yet).
    window: Cell<i32>,
}

impl Viewer {
    /// Draws the pages in view and lets go of the far ones; updates "Page n of total".
    fn refresh(self: &Rc<Self>) {
        let Some(sc) = self.sc.upgrade() else { return };
        // Not shown yet: it comes again with the first real width.
        if self.window.get() == 0 {
            return;
        }
        let w = page_width(self.window.get(), self.zoom.get());
        // (At most 2400 pixels wide: at the largest zoom a page would take 130 MB.)
        let px = (w * sc.scale_factor().max(1)).min(MAX_PX);
        let adj = sc.vadjustment();
        // (Worked out: a page's own place is counted from what is in view, and is the old one right after a zoom.)
        let (current, near) = in_view(&self.sizes, w, adj.value(), adj.page_size());
        for (i, p) in self.pages.iter().enumerate() {
            if !near.contains(&i) {
                // Far away: the picture goes, to keep memory low.
                if p.rendered.replace(0) != 0 {
                    p.picture.set_paintable(None::<&gdk::Paintable>);
                }
                continue;
            }
            if p.loading.get() || p.rendered.get() == px {
                continue;
            }
            p.loading.set(true);
            let (me, doc) = (self.clone(), self.doc.clone());
            rt::spawn_local(async move {
                let r = rt::thread(move || render(&doc.lock().unwrap(), i, px)).await;
                let p = &me.pages[i];
                p.loading.set(false);
                p.rendered.set(px);
                if let Some((pw, ph, data, stride)) = r {
                    let tex = gdk::MemoryTexture::new(pw, ph, gdk::MemoryFormat::B8g8r8a8Premultiplied, &glib::Bytes::from_owned(data), stride);
                    p.picture.set_paintable(Some(&tex));
                }
                // Scrolled past, zoomed or turned while it was drawn.
                me.refresh();
            });
        }
        self.label.set_label(&f("Page {n} of {total}", &[("n", &(current + 1)), ("total", &self.pages.len())]));
        self.label.set_visible(true);
    }

    /// Lays the pages out for this window width and zoom; what's at `at` (in what's in view; None: its
    /// middle) comes to the middle.
    fn resize(self: &Rc<Self>, window: i32, zoom: f64, at: Option<(f64, f64)>) {
        let Some(sc) = self.sc.upgrade() else { return };
        let before = self.window.replace(window);
        let (old, new) = (page_width(before, self.zoom.replace(zoom)), page_width(window, zoom));
        for (p, s) in self.pages.iter().zip(&self.sizes) {
            p.picture.set_size_request(new, page_height(new, *s));
        }
        if before > 0 && old != new {
            let (across, down) = (sc.hadjustment(), sc.vadjustment());
            let (vw, vh) = (across.page_size(), down.page_size());
            let (x, y) = at.unwrap_or((vw / 2.0, vh / 2.0));
            // (Before the pages are laid out again: a place that is set during or after that isn't shown.)
            // A page is in the middle while it is narrower than the window.
            let left = |w: i32| ((vw - w as f64) / 2.0).max(0.0);
            let part = (across.value() + x - left(old)) / old as f64;
            across.set_upper(vw.max(new as f64));
            across.set_value(left(new) + part * new as f64 - vw / 2.0);
            let (y, all) = place(&self.sizes, old, new, down.value() + y);
            down.set_upper(vh.max(all));
            down.set_value(y - vh / 2.0);
        }
        self.refresh();
    }

    fn set_zoom(self: &Rc<Self>, zoom: f64, at: Option<(f64, f64)>) {
        if self.window.get() > 0 {
            self.resize(self.window.get(), zoom.clamp(1.0, 4.0), at);
        }
    }
}

fn show(tv: &adw::ToolbarView, bar: &crate::ui::widgets::BackBar, doc: Arc<Mutex<Doc>>, sizes: Vec<(f64, f64)>) {
    let col = gtk::Box::new(gtk::Orientation::Vertical, GAP as i32);
    col.set_margin_top(GAP as i32);
    col.set_margin_bottom(GAP as i32);
    col.set_halign(gtk::Align::Center);
    let pages = (0..sizes.len())
        .map(|i| {
            let pic = gtk::Picture::builder().can_shrink(true).content_fit(gtk::ContentFit::Fill).css_classes(["pdf-page"]).build();
            pic.update_property(&[gtk::accessible::Property::Label(&f("Page {n}", &[("n", &(i + 1))]))]);
            col.append(&pic);
            PageView { picture: pic, rendered: Cell::new(0), loading: Cell::new(false) }
        })
        .collect();
    let sc = gtk::ScrolledWindow::builder().vexpand(true).hexpand(true).child(&col).build();
    let v = Rc::new(Viewer { sc: sc.downgrade(), label: bar.live_subtitle(), doc, sizes, pages, zoom: Cell::new(1.0), window: Cell::new(0) });
    {
        let v2 = v.clone();
        sc.vadjustment().connect_value_changed(move |_| v2.refresh());
        // Laid out for the window's width once there is one, and again when it changes (turned): the
        // same page stays in view. (The horizontal page size follows the width.)
        let (v2, waiting) = (v.clone(), Rc::new(Cell::new(false)));
        sc.hadjustment().connect_changed(move |adj| {
            if adj.page_size() as i32 == v2.window.get() || waiting.replace(true) {
                return;
            }
            // (Not in the middle of laying out the window.)
            let (v3, waiting) = (v2.clone(), waiting.clone());
            glib::idle_add_local_once(move || {
                waiting.set(false);
                let Some(w) = v3.sc.upgrade().map(|sc| sc.width()).filter(|w| *w > 0) else { return };
                if w != v3.window.get() {
                    v3.resize(w, v3.zoom.get(), None);
                }
            });
        });
    }
    // Zoom: buttons and pinch; what's in the middle stays there.
    let v2 = v.clone();
    bar.pack_end(&square_button("zoom-in-symbolic", t("Zoom in"), move || v2.set_zoom(v2.zoom.get() * 1.5, None)));
    let v2 = v.clone();
    bar.pack_end(&square_button("zoom-out-symbolic", t("Zoom out"), move || v2.set_zoom(v2.zoom.get() / 1.5, None)));
    let pinch = gtk::GestureZoom::new();
    let start = Rc::new(Cell::new(1.0));
    let (st, v2) = (start.clone(), v.clone());
    pinch.connect_begin(move |_, _| st.set(v2.zoom.get()));
    pinch.connect_scale_changed(move |_, scale| v.set_zoom(start.get() * scale, None));
    sc.add_controller(pinch.clone());
    crate::ui::pinch::in_scroller(&sc, &pinch);
    tv.set_content(Some(&sc));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zoom_keeps_the_place_on_a_late_page() {
        let sizes = vec![(100.0, 150.0); 120];
        // Page 115, a quarter down: 114 pages with their gaps are above it, the gaps as large as before.
        let at = |w: f64| 8.0 + 114.0 * (w * 1.5 + 8.0) + 0.25 * w * 1.5;
        assert_eq!(place(&sizes, 400, 800, at(400.0)), (at(800.0), 8.0 + 120.0 * 1208.0));
        assert_eq!(place(&sizes, 800, 400, at(800.0)).0, at(400.0));
        // In the gap under page 1: its end. Above the first page: its top.
        assert_eq!(place(&sizes, 400, 800, 8.0 + 600.0 + 4.0).0, 8.0 + 1200.0);
        assert_eq!(place(&sizes, 400, 800, 2.0).0, 8.0);
        // Below everything, and no pages at all.
        assert_eq!(place(&sizes, 400, 800, 1e9).0, 8.0 + 120.0 * 1208.0);
        assert_eq!(place(&[], 400, 800, 50.0), (8.0, 8.0));
    }

    #[test]
    fn the_pages_in_view_are_the_ones_drawn_and_counted() {
        // Upright and lying pages, 390 wide, 825 in view.
        for page in [(100.0, 141.0), (160.0, 90.0)] {
            let sizes = vec![page; 120];
            let step = page_height(390, page) as f64 + GAP;
            for i in 0..120 {
                let top = GAP + i as f64 * step;
                let (current, near) = in_view(&sizes, 390, top, 825.0);
                let last = (((top + 825.0 - GAP) / step) as usize).min(119);
                assert!(near.contains(&i) && near.contains(&last), "page {} at the top: {near:?}", i + 1);
                assert!((i..=last).contains(&current));
                assert!(near.len() <= (3.0 * 825.0 / step) as usize + 2);
            }
        }
        assert_eq!(in_view(&[], 390, 0.0, 825.0), (0, 0..0));
    }
}
