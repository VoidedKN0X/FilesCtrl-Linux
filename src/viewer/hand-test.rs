// SPDX-License-Identifier: GPL-3.0-only
//! Tests of the player's thread with a pipeline that hangs.

use super::*;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};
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

/// A film (picture and sound) whose decoder takes [setup] after each jump and breaks when the next one comes meanwhile.
struct Film {
    line: gst::Pipeline,
    /// Jumps that reached the decoder, and those that broke it.
    jumps: Arc<AtomicU32>,
    broken: Arc<AtomicU32>,
}

fn film(setup: Duration) -> Option<Film> {
    gst::init().ok()?;
    let line = gst::Pipeline::new();
    let (jumps, broken, flushed) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)), Arc::new(AtomicBool::new(false)));
    for kind in ["videotestsrc", "audiotestsrc"] {
        let src = gst::ElementFactory::make(kind).build().ok()?;
        let raw = gst::ElementFactory::make("capsfilter").build().ok()?;
        if kind == "videotestsrc" {
            raw.set_property("caps", gst::Caps::builder("video/x-raw").field("width", 64i32).field("height", 48i32).field("framerate", gst::Fraction::new(30, 1)).build());
        }
        let queue = gst::ElementFactory::make("queue").build().ok()?;
        let out = gst::ElementFactory::make("fakesink").property("sync", true).build().ok()?;
        line.add_many([&src, &raw, &queue, &out]).ok()?;
        gst::Element::link_many([&src, &raw, &queue, &out]).ok()?;
        if kind == "audiotestsrc" {
            continue;
        }
        let (jumps, broken, flushed) = (jumps.clone(), broken.clone(), flushed.clone());
        let at_work = Arc::new(AtomicBool::new(false));
        out.static_pad("sink")?.add_probe(gst::PadProbeType::BUFFER | gst::PadProbeType::EVENT_FLUSH, move |_, info| {
            match &info.data {
                Some(gst::PadProbeData::Event(e)) if e.type_() == gst::EventType::FlushStart => {
                    jumps.fetch_add(1, Ordering::SeqCst);
                    if flushed.load(Ordering::SeqCst) || at_work.load(Ordering::SeqCst) {
                        broken.fetch_add(1, Ordering::SeqCst);
                    }
                    flushed.store(true, Ordering::SeqCst);
                }
                Some(gst::PadProbeData::Buffer(_)) if flushed.load(Ordering::SeqCst) => {
                    at_work.store(true, Ordering::SeqCst);
                    std::thread::sleep(setup);
                    at_work.store(false, Ordering::SeqCst);
                    flushed.store(false, Ordering::SeqCst);
                }
                _ => {}
            }
            gst::PadProbeReturn::Ok
        });
    }
    Some(Film { line, jumps, broken })
}

fn runs_on(h: &Hand, from: i64) {
    assert!(until(|| h.place.position(false).is_some_and(|ms| ms > from + 300 && ms < from + 5000)), "it stands still at {:?}, not after {from}", h.place.position(false));
}

#[test]
fn a_film_plays_on_after_jumps_close_together() {
    let Some(f) = film(Duration::from_millis(150)) else {
        eprintln!("not run: no videotestsrc here");
        return;
    };
    let h = Hand::new(f.line.upcast_ref()).unwrap();
    h.set_state(gst::State::Playing);
    runs_on(&h, 0);
    // One tap on the bar gives the same twice.
    h.seek_with(20_000, 1.0, gst::SeekFlags::ACCURATE);
    std::thread::sleep(Duration::from_millis(20));
    h.seek_with(20_000, 1.0, gst::SeekFlags::ACCURATE);
    runs_on(&h, 20_000);
    assert_eq!(f.jumps.load(Ordering::SeqCst), 1);
    // Dragged along it: the last place counts, and not every one on the way was a jump.
    for n in 1..=60 {
        h.seek_with(20_000 + n * 500, 1.0, gst::SeekFlags::ACCURATE);
        assert_eq!(h.place.position(false), Some(20_000 + n * 500));
        std::thread::sleep(Duration::from_millis(10));
    }
    runs_on(&h, 50_000);
    assert!((2..12).contains(&f.jumps.load(Ordering::SeqCst)), "{:?}", f.jumps);
    // Paused, one after the other, and on.
    h.set_state(gst::State::Paused);
    h.seek_with(5_000, 1.0, gst::SeekFlags::ACCURATE);
    h.seek_with(5_033, 1.0, gst::SeekFlags::ACCURATE);
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!((h.place.position(false), f.line.current_state()), (Some(5_033), gst::State::Paused));
    h.set_state(gst::State::Playing);
    runs_on(&h, 5_033);
    assert_eq!(f.broken.load(Ordering::SeqCst), 0, "a jump came into another one");
}

#[test]
fn pause_and_close_dont_wait_for_a_jump() {
    let Some(f) = film(Duration::from_millis(1500)) else {
        eprintln!("not run: no videotestsrc here");
        return;
    };
    let h = Hand::new(f.line.upcast_ref()).unwrap();
    h.set_state(gst::State::Playing);
    runs_on(&h, 0);
    h.seek(20_000);
    std::thread::sleep(Duration::from_millis(50));
    h.seek(30_000);
    let told = Arc::new(AtomicBool::new(false));
    let t2 = told.clone();
    let t = Instant::now();
    h.run(move |_| t2.store(true, Ordering::SeqCst));
    assert!(until(|| told.load(Ordering::SeqCst)));
    assert!(t.elapsed() < Duration::from_millis(500), "{:?}", t.elapsed());
    // Stopped: the jump that waited is gone too.
    h.set_state(gst::State::Ready);
    assert!(until(|| f.line.current_state() == gst::State::Ready));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!((f.jumps.load(Ordering::SeqCst), h.place.position(false)), (1, None));
}

#[test]
fn a_jump_that_never_ends_opens_the_film_again() {
    let Some(f) = film(Duration::ZERO) else {
        eprintln!("not run: no videotestsrc here");
        return;
    };
    let h = Hand::new(f.line.upcast_ref()).unwrap();
    h.set_state(gst::State::Playing);
    runs_on(&h, 0);
    let out = f.line.iterate_sinks().into_iter().flatten().next().unwrap();
    nothing_comes(&f.line, &out);
    h.seek(20_000);
    std::thread::sleep(Duration::from_millis(100));
    h.seek(30_000);
    runs_on(&h, 30_000);
    assert_eq!(f.line.current_state(), gst::State::Playing);
}

/// From the next jump on no picture or sound comes, until it's opened again.
fn nothing_comes(line: &gst::Pipeline, out: &gst::Element) {
    let pad = out.static_pad("sink").unwrap();
    let id = pad
        .add_probe(gst::PadProbeType::BUFFER | gst::PadProbeType::EVENT_DOWNSTREAM, |_, info| match &info.data {
            Some(gst::PadProbeData::Event(e)) if e.type_() != gst::EventType::Eos => gst::PadProbeReturn::Ok,
            _ => gst::PadProbeReturn::Drop,
        })
        .unwrap();
    let (line, pad, id) = (line.clone(), pad.clone(), Mutex::new(Some(id)));
    let bus = line.bus().unwrap();
    bus.enable_sync_message_emission();
    bus.connect_sync_message(Some("state-changed"), move |_, m| {
        if let gst::MessageView::StateChanged(c) = m.view() {
            if m.src().is_some_and(|s| s == &line) && c.current() == gst::State::Ready {
                if let Some(id) = id.lock().unwrap().take() {
                    pad.remove_probe(id);
                }
            }
        }
    });
}

#[test]
fn no_jump_into_a_film_that_doesnt_open() {
    let Some(f) = film(Duration::ZERO) else {
        eprintln!("not run: no videotestsrc here");
        return;
    };
    let h = Hand::new(f.line.upcast_ref()).unwrap();
    h.set_state(gst::State::Playing);
    runs_on(&h, 0);
    let pad = f.line.iterate_sinks().into_iter().flatten().next().unwrap().static_pad("sink").unwrap();
    pad.add_probe(gst::PadProbeType::BUFFER, |_, _| gst::PadProbeReturn::Drop).unwrap();
    h.seek(20_000);
    std::thread::sleep(Duration::from_millis(100));
    h.seek(30_000);
    // It's opened again after 2 s; meanwhile another place is asked for, again and again, also in the
    // moment in which it's being opened.
    let t = Instant::now();
    let bus = f.line.bus().unwrap();
    let mut n = 0;
    let error = loop {
        n += 1;
        h.seek(30_000 + n);
        if let Some(m) = bus.timed_pop_filtered(gst::ClockTime::from_mseconds(1), &[gst::MessageType::Error]) {
            break m.src().is_some_and(|s| s == &f.line);
        }
        assert!(t.elapsed() < Duration::from_secs(9), "it's never said");
    };
    assert!(error && t.elapsed() > Duration::from_secs(4), "{:?}", t.elapsed());
    assert_eq!(f.jumps.load(Ordering::SeqCst), 1);
}

/// [secs] of silence.
fn wav(name: &str, secs: u32) -> String {
    let (rate, len) = (8000u32, secs * 16000);
    let mut b = b"RIFF".to_vec();
    b.extend((36 + len).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend([1, 0, 1, 0]);
    b.extend(rate.to_le_bytes());
    b.extend((rate * 2).to_le_bytes());
    b.extend([2, 0, 16, 0]);
    b.extend(b"data");
    b.extend(len.to_le_bytes());
    b.resize(b.len() + len as usize, 0);
    let p = std::env::temp_dir().join(format!("hand-{}-{name}.wav", std::process::id()));
    std::fs::write(&p, b).unwrap();
    format!("file://{}", p.display())
}

#[test]
fn a_song_opened_again_isnt_the_next_one_at_the_old_place() {
    let parts = || {
        gst::init().ok()?;
        gst::ElementFactory::find("wavparse")?;
        let pb = gst::ElementFactory::make("playbin").build().ok()?;
        let out = gst::ElementFactory::make("fakesink").property("sync", true).build().ok()?;
        pb.set_property_from_str("flags", "audio");
        pb.set_property("audio-sink", &out);
        Some((pb.downcast::<gst::Pipeline>().ok()?, out))
    };
    let Some((line, out)) = parts() else {
        eprintln!("not run: no playbin or wavparse here");
        return;
    };
    let (one, two) = (wav("one", 60), wav("two", 50));
    let h = Hand::new(line.upcast_ref()).unwrap();
    // The next song isn't in: the same one again, at the new place.
    h.load(one.clone(), gst::State::Playing);
    runs_on(&h, 0);
    nothing_comes(&line, &out);
    h.seek(20_000);
    std::thread::sleep(Duration::from_millis(100));
    h.seek(30_000);
    runs_on(&h, 30_000);
    assert_eq!(line.property::<Option<String>>("current-uri"), Some(one.clone()));
    // It is in: that one, from the start.
    line.set_property("uri", &two);
    nothing_comes(&line, &out);
    h.seek(20_000);
    std::thread::sleep(Duration::from_millis(100));
    h.seek(30_000);
    // (playbin names the next one as soon as it's in: only the position tells when it plays.)
    assert!(until(|| h.place.position(false).is_some_and(|ms| ms < 2_000)));
    assert_eq!(line.property::<Option<String>>("current-uri"), Some(two.clone()));
    h.follows();
    runs_on(&h, 0);
    // And from then on it's a song like any other.
    nothing_comes(&line, &out);
    h.seek(20_000);
    std::thread::sleep(Duration::from_millis(100));
    h.seek(30_000);
    runs_on(&h, 30_000);
    for u in [one, two] {
        let _ = std::fs::remove_file(u.trim_start_matches("file://"));
    }
}
