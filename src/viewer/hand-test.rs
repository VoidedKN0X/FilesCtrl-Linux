// SPDX-License-Identifier: GPL-3.0-only
//! Tests of the player's thread with a pipeline that hangs.

use super::*;
use std::sync::mpsc::Receiver;
use std::time::Duration;

/// How often playbin was told to load something.
static TOLD: std::sync::Mutex<u32> = std::sync::Mutex::new(0);

/// An element whose state change waits until it is let go, as a silent sound service does.
fn hanging() -> Option<(gst::Element, Sender<()>)> {
    gst::init().ok()?;
    let pb = gst::ElementFactory::make("playbin").build().ok()?;
    let (tx, rx): (Sender<()>, Receiver<()>) = channel();
    let rx = std::sync::Mutex::new(rx);
    // (Its first property change after a load is what waits here: the same thread as the state change.)
    pb.connect_notify(Some("uri"), move |_, _| {
        *TOLD.lock().unwrap() += 1;
        let _ = rx.lock().unwrap().recv_timeout(Duration::from_secs(20));
    });
    Some((pb, tx))
}

fn until(f: impl Fn() -> bool) -> bool {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(5) {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

#[test]
fn nothing_waits_for_a_player_that_hangs() {
    let Some((pb, go)) = hanging() else {
        eprintln!("not run: no playbin here");
        return;
    };
    let h = Hand::new(&pb).unwrap();
    let t = Instant::now();
    h.load("file:///nothing/1".into(), gst::State::Paused);
    assert!(until(|| h.stuck_ms() > 50), "it hangs");
    for n in 2..6 {
        h.load(format!("file:///nothing/{n}"), gst::State::Paused);
    }
    h.set_state(gst::State::Paused);
    h.seek(1000);
    h.set_volume(0.4);
    assert_eq!(h.volume(), (40, false));
    assert!(h.between(), "what it says is about something else");
    // The place asked for, although it isn't there yet.
    assert_eq!((h.place.position(false), h.place.position(false), h.place.duration()), (Some(1000), Some(1000), None));
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    // Let go: only the newest is still told.
    go.send(()).unwrap();
    go.send(()).unwrap();
    assert!(until(|| !h.between() && h.stuck_ms() == 0));
    // (The first and the newest.)
    assert_eq!(*TOLD.lock().unwrap(), 2);
    // Closing doesn't wait either, and ends in silence.
    h.load("file:///nothing/6".into(), gst::State::Paused);
    assert!(until(|| h.stuck_ms() > 50));
    let t = Instant::now();
    drop(h);
    assert!(t.elapsed() < Duration::from_millis(200));
    go.send(()).unwrap();
    assert!(until(|| pb.current_state() == gst::State::Null));
}
