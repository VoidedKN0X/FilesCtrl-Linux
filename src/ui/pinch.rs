// SPDX-License-Identifier: GPL-3.0-only
//! Two fingers zoom, one finger moves. Left to themselves, the moving takes the first finger as soon as that moves, and
//! the zoom stops: a picture that was zoomed in couldn't be pinched smaller.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;

/// Both fingers are down.
#[allow(dead_code)]
pub fn both(zoom: &gtk::GestureZoom) -> bool {
    zoom.sequences().len() > 1
}

/// For a picture that moves by a drag of its own: `zoom` and `pan` share their fingers. Both are on the same widget
/// already. The pan has to wait while `both`, and starts from where the picture is then.
#[allow(dead_code)]
pub fn with_pan(zoom: &gtk::GestureZoom, pan: &gtk::GestureDrag) {
    pan.group_with(zoom);
    // (Two fingers never turn a page or close it.)
    zoom.connect_scale_changed(|g, _| {
        g.set_state(gtk::EventSequenceState::Claimed);
    });
}

/// For a picture or a long page in a scroller, with `zoom` on that scroller: one finger moves it, and a second one that
/// comes later still zooms. The scroller's own dragging can't share its finger, so this takes its place, with the same
/// run after a flick. (Not in a scroller whose content has drags of its own.)
#[allow(dead_code)]
pub fn in_scroller(s: &gtk::ScrolledWindow, zoom: &gtk::GestureZoom) {
    s.set_kinetic_scrolling(false);
    let (pan, flick) = (gtk::GestureDrag::new(), gtk::GestureSwipe::new());
    zoom.set_propagation_phase(gtk::PropagationPhase::Capture);
    for g in [pan.upcast_ref::<gtk::GestureSingle>(), flick.upcast_ref()] {
        g.set_touch_only(true);
        g.set_propagation_phase(gtk::PropagationPhase::Capture);
        s.add_controller(g.clone());
    }
    with_pan(zoom, &pan);
    flick.group_with(zoom);
    let at = |s: &gtk::ScrolledWindow| (s.hadjustment().value(), s.vadjustment().value());
    // Where it was when the finger came down; whether the finger moves it; which run is the last one.
    let from = Rc::new(Cell::new((0.0, 0.0)));
    let moving = Rc::new(Cell::new(false));
    let run = Rc::new(Cell::new(0u32));
    let (f, m, r, sc) = (from.clone(), moving.clone(), run.clone(), s.downgrade());
    pan.connect_drag_begin(move |_, _, _| {
        m.set(false);
        r.set(r.get().wrapping_add(1));
        f.set(sc.upgrade().map(|s| at(&s)).unwrap_or_default());
    });
    let (m, z, sc) = (moving.clone(), zoom.downgrade(), s.downgrade());
    pan.connect_drag_update(move |g, dx, dy| {
        let Some(s) = sc.upgrade() else { return };
        if z.upgrade().is_some_and(|z| both(&z)) {
            let (x, y) = at(&s);
            from.set((x + dx, y + dy));
            m.set(false);
            return;
        }
        let (h, v) = (s.hadjustment(), s.vadjustment());
        let more = |a: &gtk::Adjustment| a.upper() - a.lower() > a.page_size() + 1.0;
        if !m.get() {
            if crate::ui::aside::from_edge(g) || !(more(&h) && dx.abs() > 8.0 || more(&v) && dy.abs() > 8.0) {
                return;
            }
            m.set(true);
            g.set_state(gtk::EventSequenceState::Claimed);
        }
        let (x, y) = from.get();
        h.set_value(x - dx);
        v.set_value(y - dy);
    });
    let sc = s.downgrade();
    flick.connect_swipe(move |_, vx, vy| {
        let Some(s) = sc.upgrade().filter(|_| moving.get() && vx.hypot(vy) > 50.0) else { return };
        let (x, y) = at(&s);
        let (this, run) = (run.get(), run.clone());
        let start = gtk::glib::monotonic_time();
        let last = Cell::new((x, y));
        s.add_tick_callback(move |s, clock| {
            // It slows down as GTK's own does. A new touch stops it, and so does anything else that moves the page.
            let gone = 1.0 - (-4.0 * (clock.frame_time() - start).max(0) as f64 / 1e6).exp();
            let (h, v) = at(s);
            if run.get() != this || gone > 0.998 || (h - last.get().0).hypot(v - last.get().1) > 1.0 {
                return gtk::glib::ControlFlow::Break;
            }
            s.hadjustment().set_value(x - vx / 4.0 * gone);
            s.vadjustment().set_value(y - vy / 4.0 * gone);
            last.set(at(s));
            gtk::glib::ControlFlow::Continue
        });
    });
}

/// A finger that comes down at the left edge of the window means "back", also where `within` turns pages or scrolls
/// sideways: `on(false)` then, and `on(true)` once it's up. `within` is around what turns or scrolls.
#[allow(dead_code)]
pub fn edge(within: &impl IsA<gtk::Widget>, on: impl Fn(bool) + 'static) {
    let ear = gtk::EventControllerLegacy::new();
    ear.set_propagation_phase(gtk::PropagationPhase::Capture);
    let off = Cell::new(false);
    // (From the window's own edge, as aside.rs has it.)
    let at_edge = |c: &gtk::EventControllerLegacy, e: &gtk::gdk::Event| {
        let (Some((x, _)), Some(n)) = (e.position(), c.widget().and_then(|w| w.native())) else { return false };
        x - n.surface_transform().0 < 24.0
    };
    ear.connect_event(move |c, e| {
        match e.event_type() {
            gtk::gdk::EventType::TouchBegin if !off.get() && at_edge(c, e) => {
                off.set(true);
                on(false);
            }
            gtk::gdk::EventType::TouchEnd | gtk::gdk::EventType::TouchCancel if off.replace(false) => on(true),
            _ => {}
        }
        gtk::glib::Propagation::Proceed
    });
    within.add_controller(ear);
}
