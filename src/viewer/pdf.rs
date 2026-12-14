// SPDX-License-Identifier: GPL-3.0-only
//! The PDF viewer (FileViewers.kt's PdfViewerScreen) on poppler, the PDF library the phone's
//! document viewers use: pages one under the other at the screen's width, drawn when they come into
//! view and kept in memory only, zoom with a pinch or the buttons, and the page number.
//! Password-protected PDFs open in another app.

use std::cell::{Cell, RefCell};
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
/// Rendered pages kept at once.
const KEEP: usize = 10;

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
    /// Width it was rendered at (0: not rendered).
    rendered: Cell<i32>,
    loading: Cell<bool>,
}

pub fn open(win: &Window, e: &FileEntry) {
    let (page, tv, hb, title) = super::frame(&e.name, None, "pdf");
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
            Ok((doc, sizes)) => show(&tv2, &hb, &title, Arc::new(Mutex::new(doc)), sizes),
        }
    });
    win.push(&page);
}

fn show(tv: &adw::ToolbarView, hb: &adw::HeaderBar, title: &adw::WindowTitle, doc: Arc<Mutex<Doc>>, sizes: Vec<(f64, f64)>) {
    let total = sizes.len();
    let col = gtk::Box::new(gtk::Orientation::Vertical, 8);
    col.set_margin_top(8);
    col.set_margin_bottom(8);
    col.set_halign(gtk::Align::Center);
    let pages: Rc<Vec<PageView>> = Rc::new(
        (0..total)
            .map(|i| {
                let pic = gtk::Picture::builder().can_shrink(true).content_fit(gtk::ContentFit::Fill).css_classes(["pdf-page"]).build();
                pic.update_property(&[gtk::accessible::Property::Label(&f("Page {n}", &[("n", &(i + 1))]))]);
                col.append(&pic);
                PageView { picture: pic, rendered: Cell::new(0), loading: Cell::new(false) }
            })
            .collect(),
    );
    let sc = gtk::ScrolledWindow::builder().vexpand(true).hexpand(true).child(&col).build();
    let zoom = Rc::new(Cell::new(1.0f64));
    let order: Rc<RefCell<Vec<usize>>> = Rc::new(RefCell::new(vec![]));

    // Page sizes follow the window width and the zoom.
    let layout = {
        let (sc, pages, zoom, sizes) = (sc.clone(), pages.clone(), zoom.clone(), sizes.clone());
        Rc::new(move || -> i32 {
            let w = ((sc.width() - 16).max(100) as f64 * zoom.get()) as i32;
            for (i, p) in pages.iter().enumerate() {
                let (pw, ph) = sizes[i];
                p.picture.set_size_request(w, (w as f64 * ph / pw) as i32);
            }
            w
        })
    };
    // Draws the pages in view (and drops far-away ones); updates "Page n of total".
    let refresh = {
        let (sc, pages, doc, layout, order, title) = (sc.clone(), pages.clone(), doc.clone(), layout.clone(), order.clone(), title.clone());
        Rc::new(move || {
            let w = layout();
            let adj = sc.vadjustment();
            let (top, bottom) = (adj.value(), adj.value() + adj.page_size());
            let mut current = 0;
            for (i, p) in pages.iter().enumerate() {
                let Some(b) = p.picture.compute_bounds(&sc.child().unwrap()) else { continue };
                let (y0, y1) = (b.y() as f64, (b.y() + b.height()) as f64);
                if y0 <= top + adj.page_size() / 2.0 {
                    current = i;
                }
                let near = y1 >= top - adj.page_size() && y0 <= bottom + adj.page_size();
                if !near || p.loading.get() || p.rendered.get() == w {
                    continue;
                }
                p.loading.set(true);
                let (doc, pages, order) = (doc.clone(), pages.clone(), order.clone());
                let scale = sc.scale_factor().max(1);
                rt::spawn_local(async move {
                    let px = w * scale;
                    let r = rt::thread(move || render(&doc.lock().unwrap(), i, px)).await;
                    let p = &pages[i];
                    p.loading.set(false);
                    if let Some((pw, ph, data, stride)) = r {
                        let tex = gdk::MemoryTexture::new(pw, ph, gdk::MemoryFormat::B8g8r8a8Premultiplied, &glib::Bytes::from_owned(data), stride);
                        p.picture.set_paintable(Some(&tex));
                        p.rendered.set(w);
                        let mut o = order.borrow_mut();
                        o.retain(|x| *x != i);
                        o.push(i);
                        while o.len() > KEEP {
                            let old = o.remove(0);
                            pages[old].picture.set_paintable(None::<&gdk::Paintable>);
                            pages[old].rendered.set(0);
                        }
                    }
                });
            }
            title.set_subtitle(&f("Page {n} of {total}", &[("n", &(current + 1)), ("total", &total)]));
        })
    };
    {
        let r = refresh.clone();
        sc.vadjustment().connect_value_changed(move |_| r());
        // Once shown, and when the window changes size (the horizontal page size follows it).
        let (r, last, sc2) = (refresh.clone(), Rc::new(Cell::new(0)), sc.clone());
        sc.hadjustment().connect_changed(move |_| {
            if sc2.width() != last.get() {
                last.set(sc2.width());
                r();
            }
        });
        let r = refresh.clone();
        sc.connect_map(move |_| {
            let r = r.clone();
            glib::idle_add_local_once(move || r());
        });
    }
    // Zoom: buttons and pinch.
    let set_zoom = {
        let (zoom, refresh) = (zoom.clone(), refresh.clone());
        Rc::new(move |z: f64| {
            zoom.set(z.clamp(1.0, 4.0));
            refresh();
        })
    };
    let (z, s) = (zoom.clone(), set_zoom.clone());
    hb.pack_end(&square_button("zoom-in-symbolic", t("Zoom in"), move || s(z.get() * 1.5)));
    let (z, s) = (zoom.clone(), set_zoom.clone());
    hb.pack_end(&square_button("zoom-out-symbolic", t("Zoom out"), move || s(z.get() / 1.5)));
    let pinch = gtk::GestureZoom::new();
    let start = Rc::new(Cell::new(1.0));
    {
        let (st, zoom) = (start.clone(), zoom.clone());
        pinch.connect_begin(move |_, _| st.set(zoom.get()));
        let (start, s) = (start.clone(), set_zoom.clone());
        pinch.connect_scale_changed(move |_, scale| s(start.get() * scale));
    }
    sc.add_controller(pinch);
    tv.set_content(Some(&sc));
}
