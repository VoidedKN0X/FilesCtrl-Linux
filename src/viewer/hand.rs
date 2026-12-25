// SPDX-License-Identifier: GPL-3.0-only
//! Does what the music player's playbin is told on a thread of its own, one thing after the other. Opening and
//! closing the phone's sound output is part of a state change, and a sound service that doesn't answer (just
//! restarted, or stuck) holds that for as long as it likes: the window, the notification and the lock may not wait.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::time::Instant;

use gst::prelude::*;

use super::place::Place;

type Job = Box<dyn FnOnce(&gst::Element) + Send>;

#[derive(Default)]
struct Shared {
    /// The newest load; an older one that still waits is left out.
    asked: AtomicU64,
    /// The newest load that playbin was told.
    told: AtomicU64,
    /// Since when it's at the thing it does now (ms on [`Hand::clock`]); 0: at nothing.
    since: AtomicI64,
    volume: AtomicU32,
    muted: AtomicBool,
}

pub struct Hand {
    tx: Sender<Job>,
    shared: Arc<Shared>,
    clock: Instant,
    /// Where it is. (Asked on a thread of its own: this one may be waiting for the same sound output.)
    pub place: Place,
}

impl Hand {
    pub fn new(pb: &gst::Element) -> Option<Hand> {
        let shared = Arc::new(Shared::default());
        shared.volume.store(1.0f32.to_bits(), Ordering::SeqCst);
        // Reading these asks the sound output, which may hang too: they are only read where they change.
        if pb.find_property("volume").is_some() && pb.find_property("mute").is_some() {
            let s = shared.clone();
            pb.connect_notify(Some("volume"), move |pb, _| s.volume.store((pb.property::<f64>("volume") as f32).to_bits(), Ordering::SeqCst));
            let s = shared.clone();
            pb.connect_notify(Some("mute"), move |pb, _| s.muted.store(pb.property("mute"), Ordering::SeqCst));
        }
        let place = Place::new(pb)?;
        let (tx, rx) = channel::<Job>();
        let (pb, s, clock) = (pb.clone(), shared.clone(), Instant::now());
        std::thread::Builder::new()
            .name("music".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    s.since.store(clock.elapsed().as_millis() as i64 + 1, Ordering::SeqCst);
                    job(&pb);
                    s.since.store(0, Ordering::SeqCst);
                }
                // The player is gone: silent for good.
                let _ = pb.set_state(gst::State::Null);
            })
            .ok()?;
        Some(Hand { tx, shared, clock, place })
    }

    /// Tells playbin something else, after what it was told before.
    pub fn run(&self, job: impl FnOnce(&gst::Element) + Send + 'static) {
        let _ = self.tx.send(Box::new(job));
    }

    /// Plays or pauses, and so on.
    pub fn set_state(&self, state: gst::State) {
        // (Stopped: it is nowhere.)
        let jump = (state <= gst::State::Ready).then(|| self.place.other());
        self.run(move |pb| {
            let _ = pb.set_state(state);
            drop(jump);
        });
    }

    /// Something else from the start.
    pub fn load(&self, uri: String, state: gst::State) {
        let n = self.shared.asked.fetch_add(1, Ordering::SeqCst) + 1;
        let (s, jump) = (self.shared.clone(), self.place.other());
        self.run(move |pb| {
            let _jump = jump;
            let newest = || s.asked.load(Ordering::SeqCst) == n;
            if !newest() {
                return;
            }
            let _ = pb.set_state(gst::State::Ready);
            pb.set_property("uri", &uri);
            s.told.store(n, Ordering::SeqCst);
            if newest() {
                let _ = pb.set_state(state);
            }
        });
    }

    /// Something else was asked for and playbin doesn't know yet: what it says now is about the one before.
    pub fn between(&self) -> bool {
        self.shared.asked.load(Ordering::SeqCst) != self.shared.told.load(Ordering::SeqCst)
    }

    #[allow(dead_code)]
    pub fn seek(&self, ms: i64) {
        self.seek_with(ms, 1.0, gst::SeekFlags::KEY_UNIT);
    }

    /// Goes to [ms] and plays from there at [rate] (1.0: as it is).
    #[allow(dead_code)]
    pub fn seek_with(&self, ms: i64, rate: f64, how: gst::SeekFlags) {
        let jump = self.place.jump(ms);
        self.run(move |pb| {
            let _jump = jump;
            let _ = pb.seek(rate, gst::SeekFlags::FLUSH | how, gst::SeekType::Set, gst::ClockTime::from_mseconds(ms.max(0) as u64), gst::SeekType::None, gst::ClockTime::NONE);
        });
    }

    /// 0.0 to 1.0.
    #[allow(dead_code)]
    pub fn set_volume(&self, v: f64) {
        self.shared.volume.store((v as f32).to_bits(), Ordering::SeqCst);
        self.run(move |pb| pb.set_property("volume", v));
    }

    #[allow(dead_code)]
    pub fn set_muted(&self, on: bool) {
        self.shared.muted.store(on, Ordering::SeqCst);
        self.run(move |pb| pb.set_property("mute", on));
    }

    /// The volume (0 to 100) and whether it's muted, as they last changed.
    #[allow(dead_code)]
    pub fn volume(&self) -> (i32, bool) {
        ((f32::from_bits(self.shared.volume.load(Ordering::SeqCst)) * 100.0).round() as i32, self.shared.muted.load(Ordering::SeqCst))
    }

    /// For how long it has been at one thing, in ms.
    #[allow(dead_code)]
    pub fn stuck_ms(&self) -> i64 {
        match self.shared.since.load(Ordering::SeqCst) {
            0 => 0,
            t => self.clock.elapsed().as_millis() as i64 + 1 - t,
        }
    }
}

impl Drop for Hand {
    fn drop(&mut self) {
        // Loads that still wait are left out; then the thread sees that nobody asks any more.
        self.shared.asked.fetch_add(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
#[path = "hand-test.rs"]
mod tests;
