// SPDX-License-Identifier: GPL-3.0-only
//! Where a player is in what it plays, without waiting for the answer. The sound output is asked for it, and a sound
//! service that doesn't answer (just restarted, or stuck) holds that for as long as it likes: the question goes out
//! on a thread of its own, and the window shows what was last heard.

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use gst::prelude::*;

#[derive(Default)]
struct Shared {
    /// Jumps (seeks and loads) asked for, and done. Between them the player says the position from before.
    asked: AtomicU64,
    done: AtomicU64,
    /// The last known position, and when that was (ms on [`Place::clock`]).
    at: Mutex<Option<(i64, i64)>>,
    /// The length in ms; 0: not known.
    length: AtomicI64,
    asking: AtomicBool,
}

/// The thread ends when this goes.
pub struct Place {
    ask: Sender<()>,
    shared: Arc<Shared>,
    clock: Instant,
}

/// A jump is done when this goes, whichever way.
pub struct Jump(Arc<Shared>);

impl Drop for Jump {
    fn drop(&mut self) {
        self.0.done.fetch_add(1, Ordering::SeqCst);
    }
}

impl Place {
    pub fn new(pb: &gst::Element) -> Option<Place> {
        let (ask, rx) = channel::<()>();
        let (pb, shared, clock) = (pb.clone(), Arc::new(Shared::default()), Instant::now());
        let s = shared.clone();
        std::thread::Builder::new()
            .name("position".into())
            .spawn(move || {
                while let Ok(()) = rx.recv() {
                    let n = s.asked.load(Ordering::SeqCst);
                    if s.done.load(Ordering::SeqCst) == n {
                        let p = pb.query_position::<gst::ClockTime>();
                        let now = clock.elapsed().as_millis() as i64;
                        let d = pb.query_duration::<gst::ClockTime>();
                        let mut at = s.at.lock().unwrap_or_else(|e| e.into_inner());
                        // (Meanwhile it was sent elsewhere: this is about before.)
                        if s.asked.load(Ordering::SeqCst) == n {
                            if let Some(p) = p {
                                *at = Some((p.mseconds() as i64, now));
                            }
                            s.length.store(d.map_or(0, |d| d.mseconds() as i64), Ordering::SeqCst);
                        }
                    }
                    s.asking.store(false, Ordering::SeqCst);
                }
            })
            .ok()?;
        Some(Place { ask, shared, clock })
    }

    fn now(&self) -> i64 {
        self.clock.elapsed().as_millis() as i64
    }

    /// It's sent to [ms] of what it plays. Drop what this returns when the player was told (in the job that does it).
    #[must_use]
    pub fn jump(&self, ms: i64) -> Jump {
        let mut at = self.shared.at.lock().unwrap_or_else(|e| e.into_inner());
        self.shared.asked.fetch_add(1, Ordering::SeqCst);
        *at = Some((ms.max(0), self.now()));
        Jump(self.shared.clone())
    }

    /// It gets something else to play, or nothing: no position until it plays. As with [`Place::jump`].
    #[must_use]
    pub fn other(&self) -> Jump {
        let mut at = self.shared.at.lock().unwrap_or_else(|e| e.into_inner());
        self.shared.asked.fetch_add(1, Ordering::SeqCst);
        self.shared.length.store(0, Ordering::SeqCst);
        *at = None;
        Jump(self.shared.clone())
    }

    /// The next song started by itself: its position counts from the start.
    #[allow(dead_code)]
    pub fn follows(&self) {
        drop(self.jump(0));
        self.shared.length.store(0, Ordering::SeqCst);
    }

    /// Where it is, in ms, as last heard; while [playing], with the time since (a second at most: then it's not known
    /// whether it still plays). Asks for the next time.
    pub fn position(&self, playing: bool) -> Option<i64> {
        if !self.shared.asking.swap(true, Ordering::SeqCst) {
            let _ = self.ask.send(());
        }
        let (ms, at) = (*self.shared.at.lock().unwrap_or_else(|e| e.into_inner()))?;
        Some(if playing { ms + (self.now() - at).clamp(0, 1000) } else { ms })
    }

    /// How long it is, in ms, as last heard with the position.
    pub fn duration(&self) -> Option<i64> {
        Some(self.shared.length.load(Ordering::SeqCst)).filter(|d| *d > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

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
    fn the_position_is_known_without_waiting() {
        let parts = || {
            gst::init().ok()?;
            let line = gst::Pipeline::new();
            let src = gst::ElementFactory::make("audiotestsrc").property("num-buffers", 3000i32).build().ok()?;
            let out = gst::ElementFactory::make("fakesink").property("sync", true).build().ok()?;
            line.add_many([&src, &out]).ok()?;
            src.link(&out).ok()?;
            Some(line)
        };
        let Some(line) = parts() else {
            eprintln!("not run: no audiotestsrc here");
            return;
        };
        let p = Place::new(line.upcast_ref()).unwrap();
        assert_eq!(p.position(false), None);
        line.set_state(gst::State::Playing).unwrap();
        assert!(until(|| p.position(true).is_some_and(|ms| ms > 100)), "it runs on");
        // Sent on, and told only later: the new place at once, and never the old one again.
        let jump = p.jump(20_000);
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(200) {
            let ms = p.position(true).unwrap();
            assert!((20_000..21_100).contains(&ms), "{ms}");
            std::thread::sleep(Duration::from_millis(3));
        }
        line.seek_simple(gst::SeekFlags::FLUSH, gst::ClockTime::from_mseconds(20_000)).unwrap();
        drop(jump);
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(300) {
            let ms = p.position(true).unwrap();
            assert!((19_900..22_000).contains(&ms), "{ms}");
            std::thread::sleep(Duration::from_millis(3));
        }
        // Something else.
        let other = p.other();
        assert_eq!((p.position(true), p.duration()), (None, None));
        line.set_state(gst::State::Null).unwrap();
        drop(other);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!((p.position(true), p.duration()), (None, None));
    }
}
