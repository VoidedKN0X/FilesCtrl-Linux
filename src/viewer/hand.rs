// SPDX-License-Identifier: GPL-3.0-only
//! Does what the music player's playbin is told on a thread of its own, one thing after the other. Opening and
//! closing the phone's sound output is part of a state change, and a sound service that doesn't answer (just
//! restarted, or stuck) holds that for as long as it likes: the window, the notification and the lock may not wait.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use gst::prelude::*;

use super::place::{Jump, Place};

type Job = Box<dyn FnOnce(&gst::Element) + Send>;

/// For how long a seek waits for the one before it, until the player starts again at the new place. (4.7 s were
/// measured in a 4K film with few whole pictures, where nothing was wrong: twice that.)
const SEEK_WAIT: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 10 });
/// For how long the film may take when it was opened again for a seek; then something is wrong with it.
const OPEN_WAIT: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 10 });

/// A seek into a player that is still at the one before breaks the film: the phone's video decoder sets its picture
/// buffers up again after each, and one in the middle of that either ends in an error or never comes back (seen with
/// GStreamer 1.28.9). So there is one at a time, and of those that wait only the newest.
struct Seek {
    ms: i64,
    rate: f64,
    how: gst::SeekFlags,
    jump: Jump,
    /// Its turn among the other things asked for.
    turn: u64,
    /// Since when it's this one's (or an older one's, in its place) turn.
    waits: Option<Instant>,
    /// The film was opened again for this one.
    again: bool,
}

struct Told {
    turn: u64,
    /// What a seek that still waits, or is on its way, was about is gone after this.
    afresh: bool,
    job: Job,
}

#[derive(Default)]
struct Todo {
    jobs: std::collections::VecDeque<Told>,
    seek: Option<Seek>,
    /// The seek the player is at now: a tap on a bar can ask for the same one twice.
    going: Option<(i64, f64, gst::SeekFlags)>,
    turn: u64,
    /// The newest of [`Told::afresh`].
    fresh: u64,
    closed: bool,
}

/// What to do next.
enum Next {
    Job(Job),
    Seek(Seek),
    /// The seek before it doesn't end.
    Again(Seek),
    /// Opening it again didn't help either.
    GiveUp,
    End,
}

#[derive(Default)]
struct Shared {
    todo: Mutex<Todo>,
    /// Whether it was last told to play. (The player itself says "paused" while it's on its way to a new place.)
    plays: AtomicBool,
    /// The next song was put in while this one still plays (for no gap between them). Until [`Hand::follows`].
    ahead: AtomicBool,
    news: Condvar,
    /// The newest load; an older one that still waits is left out.
    asked: AtomicU64,
    /// The newest load that playbin was told.
    told: AtomicU64,
    /// Since when it's at the thing it does now (ms on [`Hand::clock`]); 0: at nothing.
    since: AtomicI64,
    volume: AtomicU32,
    muted: AtomicBool,
}

impl Shared {
    fn todo(&self) -> MutexGuard<'_, Todo> {
        self.todo.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Waits for the next thing to do.
    fn next(&self, pb: &gst::Element, at: &mut At) -> Next {
        loop {
            // (Asked before the lock is taken: the window takes it too.)
            let busy = at.busy(pb);
            let mut todo = self.todo();
            if at.jump.is_none() {
                todo.going = None;
            }
            let first = todo.jobs.front().map(|j| j.turn);
            if let Some(k) = todo.seek.as_mut().filter(|k| first.is_none_or(|turn| k.turn < turn)) {
                let waited = k.waits.get_or_insert_with(Instant::now).elapsed();
                if busy && at.told.is_some() {
                    if waited >= SEEK_WAIT {
                        return Next::Again(todo.seek.take().unwrap());
                    }
                } else if busy {
                    // (Something else that opens takes its time: from a server that can be long.)
                    if k.again && waited >= OPEN_WAIT {
                        todo.seek = None;
                        return Next::GiveUp;
                    }
                } else {
                    let k = todo.seek.take().unwrap();
                    todo.going = Some((k.ms, k.rate, k.how));
                    return Next::Seek(k);
                }
            }
            if let Some(j) = todo.jobs.pop_front() {
                if j.afresh {
                    (at.told, at.jump, todo.going) = (None, None, None);
                }
                return Next::Job(j.job);
            }
            if todo.closed {
                return Next::End;
            }
            // (Looked at again only while a seek is on its way.)
            if todo.seek.is_some() || at.jump.is_some() {
                drop(self.news.wait_timeout(todo, Duration::from_millis(15)));
            } else {
                drop(self.news.wait(todo));
            }
        }
    }
}

/// How far the thread is with the last seek.
#[derive(Default)]
struct At {
    /// When it was told; None: the player is through with it.
    told: Option<Instant>,
    /// Until then the player may still say the position from before.
    jump: Option<Jump>,
}

impl At {
    /// The player is still on its way to where it was sent, or opens something.
    fn busy(&mut self, pb: &gst::Element) -> bool {
        let busy = matches!(pb.state(gst::ClockTime::ZERO).0, Ok(gst::StateChangeSuccess::Async));
        if !busy {
            self.told = None;
        }
        if !busy || self.told.is_none_or(|t| t.elapsed() > SEEK_WAIT) {
            self.jump = None;
        }
        busy
    }

    fn seek(&mut self, pb: &gst::Element, k: Seek) {
        let went = pb.seek(k.rate, gst::SeekFlags::FLUSH | k.how, gst::SeekType::Set, gst::ClockTime::from_mseconds(k.ms as u64), gst::SeekType::None, gst::ClockTime::NONE);
        if went.is_ok() {
            (self.told, self.jump) = (Some(Instant::now()), Some(k.jump));
        }
    }

    /// Opens what is there again, at the new place.
    fn again(&mut self, pb: &gst::Element, k: Seek, s: &Shared) {
        (self.told, self.jump) = (None, None);
        let ahead = s.ahead.swap(false, Ordering::SeqCst);
        let _ = pb.set_state(gst::State::Ready);
        let _ = pb.set_state(if s.plays.load(Ordering::SeqCst) { gst::State::Playing } else { gst::State::Paused });
        // It waits for that, unless something else was asked for meanwhile. (The place was in the song before, when the
        // next one is in already: that one starts, as it would have in a moment.)
        let mut todo = s.todo();
        if !todo.closed && todo.fresh < k.turn && !ahead {
            // (Another place asked for meanwhile is in what was opened again just as well.)
            let k = todo.seek.take().unwrap_or(k);
            todo.seek = Some(Seek { waits: None, again: true, ..k });
        }
    }
}

pub struct Hand {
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
        if pb.find_property("uri").is_some() {
            let s = shared.clone();
            pb.connect_notify(Some("uri"), move |pb, _| s.ahead.store(pb.current_state() >= gst::State::Paused, Ordering::SeqCst));
        }
        let place = Place::new(pb)?;
        let (pb, s, clock) = (pb.clone(), shared.clone(), Instant::now());
        std::thread::Builder::new()
            .name("music".into())
            .spawn(move || {
                let mut at = At::default();
                loop {
                    let next = s.next(&pb, &mut at);
                    s.since.store(clock.elapsed().as_millis() as i64 + 1, Ordering::SeqCst);
                    match next {
                        Next::Job(job) => job(&pb),
                        Next::Seek(k) => at.seek(&pb, k),
                        Next::Again(k) => at.again(&pb, k, &s),
                        Next::GiveUp => {
                            if let Some(bus) = pb.bus() {
                                let _ = bus.post(gst::message::Error::builder(gst::CoreError::Seek, "the player doesn't get to the new place").src(&pb).build());
                            }
                        }
                        Next::End => break,
                    }
                    s.since.store(0, Ordering::SeqCst);
                }
                // The player is gone: silent for good.
                let _ = pb.set_state(gst::State::Null);
            })
            .ok()?;
        Some(Hand { shared, clock, place })
    }

    /// Tells playbin something else, after what it was told before. (Only a seek that still waits for another one
    /// doesn't hold it up.)
    pub fn run(&self, job: impl FnOnce(&gst::Element) + Send + 'static) {
        self.add(false, Box::new(job));
    }

    /// [afresh]: a seek that still waits was about what is there now.
    fn add(&self, afresh: bool, job: Job) {
        let mut todo = self.shared.todo();
        if afresh {
            todo.seek = None;
        }
        todo.turn += 1;
        let turn = todo.turn;
        if afresh {
            todo.fresh = turn;
        }
        todo.jobs.push_back(Told { turn, afresh, job });
        self.shared.news.notify_all();
    }

    /// Plays or pauses, and so on.
    pub fn set_state(&self, state: gst::State) {
        // (Stopped: it is nowhere.)
        let (s, jump) = (self.shared.clone(), (state <= gst::State::Ready).then(|| self.place.other()));
        self.add(jump.is_some(), Box::new(move |pb| {
            s.plays.store(state == gst::State::Playing, Ordering::SeqCst);
            let _ = pb.set_state(state);
            drop(jump);
        }));
    }

    /// Something else from the start.
    pub fn load(&self, uri: String, state: gst::State) {
        let n = self.shared.asked.fetch_add(1, Ordering::SeqCst) + 1;
        let (s, jump) = (self.shared.clone(), self.place.other());
        self.add(true, Box::new(move |pb| {
            let _jump = jump;
            let newest = || s.asked.load(Ordering::SeqCst) == n;
            if !newest() {
                return;
            }
            let _ = pb.set_state(gst::State::Ready);
            pb.set_property("uri", &uri);
            s.ahead.store(false, Ordering::SeqCst);
            s.told.store(n, Ordering::SeqCst);
            if newest() {
                s.plays.store(state == gst::State::Playing, Ordering::SeqCst);
                let _ = pb.set_state(state);
            }
        }));
    }

    /// The next song, put in while the last one still played, started by itself.
    #[allow(dead_code)]
    pub fn follows(&self) {
        self.shared.ahead.store(false, Ordering::SeqCst);
        self.place.follows();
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
        let mut todo = self.shared.todo();
        if todo.jobs.is_empty() && todo.seek.is_none() && todo.going == Some((ms.max(0), rate, how)) {
            return;
        }
        todo.turn += 1;
        let (waits, again) = todo.seek.take().map_or((None, false), |k| (k.waits, k.again));
        todo.seek = Some(Seek { ms: ms.max(0), rate, how, jump, turn: todo.turn, waits, again });
        self.shared.news.notify_all();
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
        // Loads that still wait are left out, and a seek; then the thread sees that nobody asks any more.
        self.shared.asked.fetch_add(1, Ordering::SeqCst);
        let mut todo = self.shared.todo();
        (todo.seek, todo.closed) = (None, true);
        self.shared.news.notify_all();
    }
}

#[cfg(test)]
#[path = "hand-test.rs"]
mod tests;
