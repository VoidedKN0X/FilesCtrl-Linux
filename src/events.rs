// SPDX-License-Identifier: GPL-3.0-only
//! Changes the screens follow (Android's StateFlows): settings, servers, bookmarks, running
//! operations and folders that changed. Listeners live as long as their widget; worker threads send
//! through [`send`].
use std::cell::RefCell;

use gtk::glib;
use gtk::prelude::*;

use crate::fs::Location;

#[derive(Clone, PartialEq, Debug)]
pub enum Event {
    Settings,
    Servers,
    Bookmarks,
    /// Progress of running operations moved.
    Tasks,
    TaskStarted,
    /// An operation ended (its id).
    TaskFinished(u64),
    /// Something in this folder changed (an operation, the editor).
    Changed(Location),
    /// The app locked or unlocked.
    Lock,
    /// A vault was locked or unlocked.
    Vaults,
}

impl Event {
    fn kind(&self) -> u8 {
        match self {
            Event::Settings => 0,
            Event::Servers => 1,
            Event::Bookmarks => 2,
            Event::Tasks => 3,
            Event::TaskStarted => 4,
            Event::TaskFinished(_) => 5,
            Event::Changed(_) => 6,
            Event::Lock => 7,
            Event::Vaults => 8,
        }
    }
}

type Listener = (u8, Box<dyn Fn(&Event) -> bool>);

thread_local! {
    static LISTENERS: RefCell<Vec<Listener>> = const { RefCell::new(vec![]) };
}

static CHANNEL: std::sync::OnceLock<(async_channel::Sender<Event>, async_channel::Receiver<Event>)> = std::sync::OnceLock::new();

fn channel() -> &'static (async_channel::Sender<Event>, async_channel::Receiver<Event>) {
    CHANNEL.get_or_init(async_channel::unbounded)
}

/// Call once on the main thread: events from worker threads arrive here.
pub fn init() {
    let rx = channel().1.clone();
    glib::MainContext::default().spawn_local(async move {
        while let Ok(e) = rx.recv().await {
            emit(&e);
        }
    });
}

/// From any thread.
pub fn send(e: Event) {
    let _ = channel().0.try_send(e);
}

pub fn send_changed(l: Location) {
    send(Event::Changed(l));
}

/// [f] runs on every event like [e] (same kind; any data) while [w] is alive (main thread).
pub fn on(e: Event, w: &impl IsA<gtk::Widget>, f: impl Fn(&Event) + 'static) {
    let weak = w.downgrade();
    // The widget keeps f (it goes with the widget's screen, release.rs); the list only a weak
    // reference, so a closed screen's closures (and everything they hold) don't stay behind.
    let f = crate::ui::release::tie(w, std::rc::Rc::new(f) as std::rc::Rc<dyn Fn(&Event)>);
    LISTENERS.with(|l| {
        l.borrow_mut().push((
            e.kind(),
            Box::new(move |ev| {
                let (Some(_), Some(f)) = (weak.upgrade(), f.upgrade()) else { return false };
                f(ev);
                true
            }),
        ))
    });
}

/// Main thread only.
pub fn emit(e: &Event) {
    let k = e.kind();
    let list = LISTENERS.with(|l| std::mem::take(&mut *l.borrow_mut()));
    let mut kept = Vec::with_capacity(list.len());
    for (ev, f) in list {
        if ev != k || f(e) {
            kept.push((ev, f));
        }
    }
    LISTENERS.with(|l| {
        let mut cur = l.borrow_mut();
        kept.append(&mut cur);
        *cur = kept;
    });
}

/// [f] runs on every event like [e] for the app's whole life (main thread).
pub fn on_global(e: Event, f: impl Fn(&Event) + 'static) {
    LISTENERS.with(|l| {
        l.borrow_mut().push((
            e.kind(),
            Box::new(move |ev| {
                f(ev);
                true
            }),
        ))
    });
}
