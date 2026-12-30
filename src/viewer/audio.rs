// SPDX-License-Identifier: GPL-3.0-only
//! The audio player (FileViewers.kt's AudioPlayerScreen) on GStreamer: play and pause, ten seconds
//! back and forward, a position bar, and the title, artist and album the file names. Files on this
//! phone and on servers gvfs reaches play where they are (streamed); files in archives, in vaults
//! and on other servers are copied to the cache first and the copy is deleted when the player
//! closes. It plays while its page is open, and pauses when you leave FilesCtrl.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gst::prelude::*;
use gtk::glib;

use crate::data::copies::{self, TempCopy};
use super::hand::Hand;
use crate::fs::{FileEntry, FsError, R, registry};
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::widgets::*;
use crate::ui::window::Window;

/// How long the sound service may be silent before playing is given up, and also the place of a file elsewhere.
const PATIENCE_MS: i64 = 5000;
const PATIENCE_ELSEWHERE_MS: i64 = 20_000;

/// "1:05" or "1:02:03".
pub fn time(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

/// Where GStreamer reads [e] from: a URI, and the temporary copy behind it if one was made.
fn source(e: &FileEntry) -> R<(String, Option<TempCopy>)> {
    let v = registry::get(&e.vfs)?;
    let direct = e.vfs == crate::fs::local::ID || e.vfs.starts_with(registry::NET) || e.vfs.starts_with(registry::GIO);
    if direct {
        if let Some(p) = v.local_path(&e.path).filter(|p| p.exists()) {
            return Ok((gtk::gio::File::for_path(p).uri().to_string(), None));
        }
        if let Some(u) = v.uri(&e.path) {
            return Ok((u, None));
        }
    }
    // A copy in the cache (vault files decrypted only there, and deleted again).
    let dir = crate::data::paths::cache_folder("play");
    let ext = crate::fs::ext_of(&e.name);
    let path = dir.join(format!("{}.{}", crate::data::paths::unique(), if ext.is_empty() { "bin".into() } else { ext }));
    let copy = TempCopy::new(path.clone());
    let mut input = v.open_read(&e.path)?;
    let mut out = copies::create(&path).map_err(|x| FsError::from_io(x, t("Writing"), &path.to_string_lossy()))?;
    crate::fs::copy_stream(&mut input, &mut out, |_| true)?;
    Ok((gtk::gio::File::for_path(&path).uri().to_string(), Some(copy)))
}

pub fn open(win: &Window, e: &FileEntry) {
    let (page, tv, _) = super::frame(&e.name, Some(&crate::ui::util::size(e.size)), "audio");
    tv.set_content(Some(&super::spinner()));
    let e = e.clone();
    let tv2 = tv.clone();
    let (w, p) = (win.clone(), page.clone());
    rt::spawn_local(async move {
        let e2 = e.clone();
        match rt::thread(move || source(&e2)).await {
            Err(err) => tv2.set_content(Some(&super::error_view(&e.name, &err.msg))),
            Ok((uri, copy)) => player(&w, &p, &tv2, &e, uri, copy),
        }
    });
    win.push(&page);
}

fn player(win: &Window, page: &adw::NavigationPage, tv: &adw::ToolbarView, e: &FileEntry, uri: String, copy: Option<TempCopy>) {
    let fail = {
        let (tv, name) = (tv.clone(), e.name.clone());
        move |msg: &str| tv.set_content(Some(&super::error_view(&name, &f("This file can't be played here ({error}). Try another app.", &[("error", &msg)]))))
    };
    if gst::init().is_err() {
        fail("GStreamer");
        return;
    }
    let Ok(pb) = gst::ElementFactory::make("playbin").build() else {
        fail("playbin");
        return;
    };
    // Audio only: no window for a video track or cover art.
    pb.set_property_from_str("flags", "audio+soft-volume");
    // The window never waits for the sound service: the player is only told things on a thread of its own.
    let Some(hand) = Hand::new(&pb).map(Rc::new) else {
        fail("playbin");
        return;
    };
    let copy = Rc::new(RefCell::new(copy));

    let col = vbox(12);
    col.set_valign(gtk::Align::Center);
    col.set_margin_start(24);
    col.set_margin_end(24);
    let tile = gtk::Box::builder().css_classes(["message-tile"]).halign(gtk::Align::Center).width_request(120).height_request(120).build();
    let note = icon("audio-x-generic-symbolic", 56, &["accent-icon"]);
    note.set_hexpand(true);
    tile.append(&note);
    // In its place while it should play and the place doesn't move on (a server that sends nothing).
    let turning = adw::Spinner::builder().width_request(56).height_request(56).hexpand(true).halign(gtk::Align::Center).valign(gtk::Align::Center).visible(false).build();
    tile.append(&turning);
    col.append(&tile);
    let title = gtk::Label::builder().label(&e.name).wrap(true).lines(2).ellipsize(gtk::pango::EllipsizeMode::End).justify(gtk::Justification::Center).css_classes(["title-2"]).margin_top(12).build();
    let artist = gtk::Label::builder().ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["dim-label"]).visible(false).build();
    col.append(&title);
    col.append(&artist);
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.001);
    scale.set_draw_value(false);
    scale.set_margin_top(12);
    col.append(&scale);
    let times = hbox(0);
    let pos_l = gtk::Label::builder().label("0:00").xalign(0.0).hexpand(true).css_classes(["mono", "dim-label"]).build();
    let dur_l = gtk::Label::builder().label("0:00").css_classes(["mono", "dim-label"]).build();
    times.append(&pos_l);
    times.append(&dur_l);
    col.append(&times);
    let buttons = hbox(16);
    buttons.set_halign(gtk::Align::Center);
    buttons.set_margin_top(8);
    col.append(&buttons);
    tv.set_content(Some(&col));

    let playing = Rc::new(Cell::new(false));
    let duration = Rc::new(Cell::new(0i64));
    let dragging = Rc::new(Cell::new(false));
    // The player got as far as being able to play.
    let ready = Rc::new(Cell::new(false));
    // It said what is wrong: nothing else comes over that.
    let failed = Rc::new(Cell::new(false));
    let position = {
        let (hand, playing, duration) = (hand.clone(), playing.clone(), duration.clone());
        move || {
            let p = hand.place.position(playing.get()).unwrap_or(0);
            if duration.get() > 0 { p.min(duration.get()) } else { p }
        }
    };
    // The newest move of the bar; one that still waits is overruled by any other seek.
    let newest = Rc::new(Cell::new(0u32));
    let seek = {
        let (hand, newest, dragging) = (hand.clone(), newest.clone(), dragging.clone());
        move |ms: i64| {
            newest.set(newest.get().wrapping_add(1));
            dragging.set(false);
            hand.seek(ms)
        }
    };
    let play_btn = gtk::Button::builder().icon_name("media-playback-start-symbolic").tooltip_text(t("Play")).css_classes(["square-button", "accent-button"]).build();
    let set_playing = {
        let (hand, playing, btn) = (hand.clone(), playing.clone(), play_btn.downgrade());
        Rc::new(move |on: bool| {
            playing.set(on);
            hand.set_state(if on { gst::State::Playing } else { gst::State::Paused });
            let Some(btn) = btn.upgrade() else { return };
            btn.set_icon_name(if on { "media-playback-pause-symbolic" } else { "media-playback-start-symbolic" });
            btn.set_tooltip_text(Some(if on { t("Pause") } else { t("Play") }));
        })
    };
    {
        let (position, seek) = (position.clone(), seek.clone());
        buttons.append(&square_button("media-seek-backward-symbolic", t("10 seconds back"), move || seek(position() - 10_000)));
    }
    {
        let (sp, playing, duration, position, seek) = (set_playing.clone(), playing.clone(), duration.clone(), position.clone(), seek.clone());
        play_btn.connect_clicked(move |_| {
            if playing.get() {
                sp(false);
            } else {
                if duration.get() > 0 && position() >= duration.get() - 200 {
                    seek(0);
                }
                sp(true);
            }
        });
    }
    buttons.append(&play_btn);
    {
        let (position, seek, duration) = (position.clone(), seek.clone(), duration.clone());
        buttons.append(&square_button("media-seek-forward-symbolic", t("10 seconds forward"), move || {
            let d = duration.get();
            let to = position() + 10_000;
            seek(if d > 0 { to.min(d) } else { to });
        }));
    }

    // The bar: dragging shows the time, and it goes there once the bar rests for a moment. (The bar takes the touch
    // for itself: a gesture of ours on it never hears that it was let go.)
    {
        let (dragging, duration, pos_l, seek) = (dragging.clone(), duration.clone(), pos_l.clone(), seek.clone());
        scale.connect_change_value(move |_, _, v| {
            if duration.get() > 0 {
                let ms = (v.clamp(0.0, 1.0) * duration.get() as f64) as i64;
                dragging.set(true);
                pos_l.set_label(&time(ms));
                let n = newest.get().wrapping_add(1);
                newest.set(n);
                let (seek, newest) = (seek.clone(), newest.clone());
                glib::timeout_add_local_once(std::time::Duration::from_millis(250), move || {
                    if newest.get() == n {
                        seek(ms);
                    }
                });
            }
            glib::Propagation::Proceed
        });
    }

    // Tags, errors and the end.
    let bus = pb.bus().expect("bus");
    let watch = {
        let (title, artist, fail, sp, name, hand) = (title.clone(), artist.clone(), fail.clone(), set_playing.clone(), e.name.clone(), hand.clone());
        let (ready, failed, playing, pb) = (ready.clone(), failed.clone(), playing.clone(), pb.clone());
        bus.add_watch_local(move |_, msg| {
            use gst::MessageView;
            if let MessageView::StateChanged(s) = msg.view() {
                if s.current() >= gst::State::Paused && msg.src().is_some_and(|x| x == &pb) {
                    ready.set(true);
                }
            }
            if hand.between() {
                return glib::ControlFlow::Continue;
            }
            match msg.view() {
                MessageView::Tag(tg) => {
                    let tags = tg.tags();
                    let get = |k: &str| tags.generic(k).and_then(|v| v.get::<String>().ok()).filter(|s| !s.trim().is_empty());
                    if let Some(tl) = get("title") {
                        title.set_label(&tl);
                    } else {
                        title.set_label(&name);
                    }
                    let line: Vec<String> = [get("artist"), get("album")].into_iter().flatten().collect();
                    if !line.is_empty() {
                        artist.set_label(&line.join(" · "));
                        artist.set_visible(true);
                    }
                }
                MessageView::Error(er) => {
                    failed.set(true);
                    playing.set(false);
                    hand.set_state(gst::State::Null);
                    fail(&er.error().message().to_string());
                }
                MessageView::Eos(_) => sp(false),
                _ => {}
            }
            glib::ControlFlow::Continue
        })
        .ok()
    };
    let watch = Rc::new(RefCell::new(watch));

    // Position: four times a second while the page lives.
    {
        let (scale, pos_l, dur_l, duration, dragging, hand, position) = (scale.clone(), pos_l.clone(), dur_l.clone(), duration.clone(), dragging.clone(), hand.clone(), position.clone());
        let (tv, name, playing) = (tv.clone(), e.name.clone(), playing.clone());
        // (What was copied to the cache is here too.)
        let here = e.vfs == crate::fs::local::ID || copy.borrow().is_some();
        let since = std::time::Instant::now();
        // Where it was when it last moved on, and when.
        let moved = Cell::new((0i64, since));
        let wk = page.downgrade();
        glib::timeout_add_local(std::time::Duration::from_millis(250), move || {
            if wk.upgrade().is_none() || failed.get() {
                return glib::ControlFlow::Break;
            }
            // (Opening the sound output is part of a state change, or of the player's own work after it.)
            let patience = if here { PATIENCE_MS } else { PATIENCE_ELSEWHERE_MS };
            if hand.stuck_ms() > patience || !ready.get() && since.elapsed().as_millis() as i64 > patience {
                // (It stops as soon as the sound service lets go.)
                playing.set(false);
                hand.set_state(gst::State::Null);
                let why = if here { t("This phone's sound service doesn't answer, so this can't be played now.") } else { t("Either the place where this file is or this phone's sound service doesn't answer, so it can't be played now.") };
                tv.set_content(Some(&super::error_view(&name, why)));
                return glib::ControlFlow::Break;
            }
            if duration.get() <= 0 {
                if let Some(d) = hand.place.duration() {
                    duration.set(d);
                    dur_l.set_label(&time(d));
                }
            }
            if !dragging.get() {
                let p = position();
                // (The place counts on by itself after it was last heard, also where nothing plays: less than half a second is no
                // way forward.)
                if !playing.get() || (p - moved.get().0).abs() >= 500 {
                    moved.set((p, std::time::Instant::now()));
                }
                let waits = moved.get().1.elapsed().as_millis() >= 1500;
                if turning.is_visible() != waits {
                    note.set_visible(!waits);
                    turning.set_visible(waits);
                }
                pos_l.set_label(&time(p));
                if duration.get() > 0 {
                    scale.set_value(p as f64 / duration.get() as f64);
                }
            }
            glib::ControlFlow::Continue
        });
    }
    // Starts playing; pauses when FilesCtrl is left; stops when the page closes.
    hand.load(uri, gst::State::Paused);
    set_playing(true);
    {
        let sp = set_playing.clone();
        let playing = playing.clone();
        let wk = page.downgrade();
        let id = win.widget().connect_is_active_notify(move |w| {
            if !w.is_active() && playing.get() && wk.upgrade().is_some() {
                sp(false);
            }
        });
        let w = win.widget().clone();
        let id = RefCell::new(Some(id));
        let (hand, copy, watch) = (hand.clone(), copy.clone(), watch.clone());
        page.connect_hidden(move |_| {
            hand.set_state(gst::State::Null);
            watch.borrow_mut().take();
            copy.borrow_mut().take();
            if let Some(id) = id.borrow_mut().take() {
                w.disconnect(id);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn times() {
        assert_eq!(super::time(65_000), "1:05");
        assert_eq!(super::time(3_723_000), "1:02:03");
        assert_eq!(super::time(-5), "0:00");
    }
}
