// SPDX-License-Identifier: GPL-3.0-only
//! A picture you can pinch or double-tap to zoom (ZoomableImage in Viewer.kt): fitted to the
//! space, up to 8×, panned with a finger while zoomed. Tells its owner when it's zoomed in far
//! enough for a sharper decode, and when you keep pinching out past the closest zoom.

use std::cell::{Cell, RefCell};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene};

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct ZoomView {
        pub paintable: RefCell<Option<gdk::Paintable>>,
        pub scale: Cell<f64>,
        pub off: Cell<(f64, f64)>,
        pub pushed: Cell<f64>,
        pub on_tap: RefCell<Option<Box<dyn Fn()>>>,
        pub on_zoom: RefCell<Option<Box<dyn Fn(f64)>>>,
        pub on_egg: RefCell<Option<Box<dyn Fn()>>>,
        pub zoom_start: Cell<f64>,
        pub pan_start: Cell<(f64, f64)>,
        pub tap_pending: RefCell<Option<glib::SourceId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ZoomView {
        const NAME: &'static str = "FilesCtrlZoomView";
        type Type = super::ZoomView;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for ZoomView {
        fn constructed(&self) {
            self.parent_constructed();
            self.scale.set(1.0);
            self.pushed.set(1.0);
            let obj = self.obj();
            obj.set_hexpand(true);
            obj.set_vexpand(true);
            obj.set_overflow(gtk::Overflow::Hidden);
        }
    }

    impl WidgetImpl for ZoomView {
        // Asks for a large natural size, so containers that hand out natural sizes (the carousel)
        // give it all the room there is.
        fn measure(&self, _orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            (0, 4096, -1, -1)
        }
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let Some(p) = self.paintable.borrow().clone() else { return };
            let obj = self.obj();
            let (w, h) = (obj.width() as f64, obj.height() as f64);
            let (iw, ih) = (p.intrinsic_width().max(1) as f64, p.intrinsic_height().max(1) as f64);
            let fit = (w / iw).min(h / ih);
            let s = self.scale.get();
            let (dw, dh) = (iw * fit * s, ih * fit * s);
            let (ox, oy) = self.off.get();
            let x = (w - dw) / 2.0 + ox;
            let y = (h - dh) / 2.0 + oy;
            snapshot.save();
            snapshot.translate(&graphene::Point::new(x as f32, y as f32));
            p.snapshot(snapshot, dw, dh);
            snapshot.restore();
        }
    }
}

glib::wrapper! {
    pub struct ZoomView(ObjectSubclass<imp::ZoomView>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for ZoomView {
    fn default() -> Self {
        Self::new()
    }
}

impl ZoomView {
    pub fn new() -> Self {
        let v: Self = glib::Object::new();
        v.gestures();
        // The callbacks usually hold the screen around the view: they go with it (release.rs emits
        // destroy on a closed screen's widgets), or every photo opened stayed in memory.
        v.connect_destroy(|v| {
            v.imp().on_tap.take();
            v.imp().on_zoom.take();
            v.imp().on_egg.take();
        });
        v
    }

    pub fn set_paintable(&self, p: Option<&impl IsA<gdk::Paintable>>) {
        let p = p.map(|p| p.clone().upcast::<gdk::Paintable>());
        // A changing paintable (an animation) redraws itself.
        if let Some(p) = &p {
            let w = self.downgrade();
            p.connect_invalidate_contents(move |_| {
                if let Some(w) = w.upgrade() {
                    w.queue_draw();
                }
            });
        }
        self.imp().paintable.replace(p);
        self.queue_draw();
    }

    pub fn scale(&self) -> f64 {
        self.imp().scale.get()
    }

    pub fn reset(&self) {
        self.imp().scale.set(1.0);
        self.imp().off.set((0.0, 0.0));
        self.notify_zoom();
        self.queue_draw();
    }

    pub fn connect_tap(&self, f: impl Fn() + 'static) {
        self.imp().on_tap.replace(Some(Box::new(f)));
    }
    pub fn connect_zoom(&self, f: impl Fn(f64) + 'static) {
        self.imp().on_zoom.replace(Some(Box::new(f)));
    }
    pub fn connect_egg(&self, f: impl Fn() + 'static) {
        self.imp().on_egg.replace(Some(Box::new(f)));
    }

    fn notify_zoom(&self) {
        if let Some(f) = self.imp().on_zoom.borrow().as_ref() {
            f(self.imp().scale.get());
        }
    }

    /// Keeps the picture from being panned off screen.
    fn clamp_offset(&self) {
        let imp = self.imp();
        let s = imp.scale.get();
        if s <= 1.0 {
            imp.off.set((0.0, 0.0));
            return;
        }
        let Some(p) = imp.paintable.borrow().clone() else { return };
        let (w, h) = (self.width() as f64, self.height() as f64);
        let (iw, ih) = (p.intrinsic_width().max(1) as f64, p.intrinsic_height().max(1) as f64);
        let fit = (w / iw).min(h / ih);
        let (dw, dh) = (iw * fit * s, ih * fit * s);
        let (mx, my) = (((dw - w) / 2.0).max(0.0), ((dh - h) / 2.0).max(0.0));
        let (x, y) = imp.off.get();
        imp.off.set((x.clamp(-mx, mx), y.clamp(-my, my)));
    }

    fn zoom_to(&self, s: f64, at: Option<(f64, f64)>) {
        let imp = self.imp();
        let old = imp.scale.get();
        let s = s.clamp(1.0, 8.0);
        if let Some((px, py)) = at {
            // Zoom around the point under the fingers.
            let (cx, cy) = (self.width() as f64 / 2.0, self.height() as f64 / 2.0);
            let (ox, oy) = imp.off.get();
            let k = s / old;
            imp.off.set(((ox - (px - cx)) * k + (px - cx), (oy - (py - cy)) * k + (py - cy)));
        }
        imp.scale.set(s);
        self.clamp_offset();
        self.notify_zoom();
        self.queue_draw();
    }

    fn gestures(&self) {
        let zoom = gtk::GestureZoom::new();
        let w = self.downgrade();
        zoom.connect_begin(move |_, _| {
            if let Some(w) = w.upgrade() {
                w.imp().zoom_start.set(w.imp().scale.get());
            }
        });
        let w = self.downgrade();
        zoom.connect_scale_changed(move |g, d| {
            let Some(w) = w.upgrade() else { return };
            let imp = w.imp();
            let target = imp.zoom_start.get() * d;
            // Easter egg: keep pinching out past the closest zoom.
            if imp.scale.get() >= 8.0 && target > 8.0 {
                let p = target / 8.0;
                if p > 1.6 && imp.pushed.get() < 1.6 {
                    if let Some(f) = imp.on_egg.borrow().as_ref() {
                        f();
                    }
                }
                imp.pushed.set(p);
            } else {
                imp.pushed.set(1.0);
            }
            w.zoom_to(target, g.bounding_box_center());
        });
        self.add_controller(zoom.clone());

        let drag = gtk::GestureDrag::new();
        let moving = std::rc::Rc::new(std::cell::Cell::new(false));
        let (w, m) = (self.downgrade(), moving.clone());
        drag.connect_drag_begin(move |_, _, _| {
            let Some(w) = w.upgrade() else { return };
            m.set(false);
            w.imp().pan_start.set(w.imp().off.get());
        });
        let w = self.downgrade();
        let z = zoom.downgrade();
        drag.connect_drag_update(move |g, dx, dy| {
            let Some(w) = w.upgrade() else { return };
            if z.upgrade().is_some_and(|z| crate::ui::pinch::both(&z)) {
                // The finger that stays moves it on from here.
                let (x, y) = w.imp().off.get();
                w.imp().pan_start.set((x - dx, y - dy));
                return;
            }
            if w.imp().scale.get() <= 1.0 || crate::ui::aside::from_edge(g) {
                return;
            }
            // Ours once the finger really moves (before the pages would turn): claimed at the first touch, a tap or
            // double tap on a photo that is zoomed in never arrived.
            if !moving.get() && dx.abs().max(dy.abs()) < 4.0 {
                return;
            }
            moving.set(true);
            g.set_state(gtk::EventSequenceState::Claimed);
            let (x, y) = w.imp().pan_start.get();
            w.imp().off.set((x + dx, y + dy));
            w.clamp_offset();
            w.queue_draw();
        });
        self.add_controller(drag.clone());
        crate::ui::pinch::with_pan(&zoom, &drag);

        let click = gtk::GestureClick::new();
        let w = self.downgrade();
        click.connect_released(move |_, n, x, y| {
            let Some(w) = w.upgrade() else { return };
            if let Some(id) = w.imp().tap_pending.borrow_mut().take() {
                id.remove();
            }
            if n >= 2 {
                if w.imp().scale.get() > 1.0 { w.reset() } else { w.zoom_to(2.5, Some((x, y))) }
                return;
            }
            // A single tap waits a moment: it may become a double-tap.
            let w2 = w.downgrade();
            let id = glib::timeout_add_local_once(std::time::Duration::from_millis(260), move || {
                if let Some(w) = w2.upgrade() {
                    w.imp().tap_pending.borrow_mut().take();
                    if let Some(f) = w.imp().on_tap.borrow().as_ref() {
                        f();
                    }
                }
            });
            w.imp().tap_pending.replace(Some(id));
        });
        self.add_controller(click);
    }
}
