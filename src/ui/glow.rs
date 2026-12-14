// SPDX-License-Identifier: GPL-3.0-only
//! A soft glow under a drawing, like Compose's `Modifier.blur(14.dp, BlurredEdgeTreatment.Unbounded)`
//! on a copy of the hero ring: a [Glow] wraps the drawing area and, before it, draws `draw` (the
//! glow shape, usually the same arc at a lower alpha) through GSK's blur, unclipped. The drawing on
//! top redraws the glow with it (a child's redraw redraws its parent).
//!
//! Reusable: `Glow::new(&area, 14.0, move |cr, w, h| { … })`. Nothing here is specific to one app.

use std::cell::{Cell, RefCell};

use adw::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{cairo, glib, graphene};

type Draw = Box<dyn Fn(&cairo::Context, i32, i32)>;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Glow {
        pub radius: Cell<f32>,
        pub draw: RefCell<Option<Draw>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Glow {
        const NAME: &'static str = "CtrlGlow";
        type Type = super::Glow;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_layout_manager_type::<gtk::BinLayout>();
        }
    }

    impl ObjectImpl for Glow {
        fn dispose(&self) {
            while let Some(c) = self.obj().first_child() {
                c.unparent();
            }
        }
    }

    impl WidgetImpl for Glow {
        fn snapshot(&self, s: &gtk::Snapshot) {
            let obj = self.obj();
            let (w, h) = (obj.width(), obj.height());
            if w > 0 && h > 0 {
                if let Some(draw) = self.draw.borrow().as_ref() {
                    s.push_blur(self.radius.get() as f64);
                    let cr = s.append_cairo(&graphene::Rect::new(0.0, 0.0, w as f32, h as f32));
                    draw(&cr, w, h);
                    drop(cr);
                    s.pop();
                }
            }
            let mut c = obj.first_child();
            while let Some(ch) = c {
                obj.snapshot_child(&ch, s);
                c = ch.next_sibling();
            }
        }
    }
}

glib::wrapper! {
    pub struct Glow(ObjectSubclass<imp::Glow>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Glow {
    /// `child`: the drawing on top (sets the size). `radius`: the blur radius in logical px.
    /// `draw`: paints the shape to blur, in the child's coordinates.
    pub fn new(child: &impl IsA<gtk::Widget>, radius: f32, draw: impl Fn(&cairo::Context, i32, i32) + 'static) -> Self {
        let g: Self = glib::Object::new();
        g.imp().radius.set(radius);
        g.imp().draw.replace(Some(Box::new(draw)));
        g.set_halign(child.halign());
        g.set_valign(child.valign());
        child.set_parent(&g);
        g
    }
}
