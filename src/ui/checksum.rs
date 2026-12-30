// SPDX-License-Identifier: GPL-3.0-only
//! Checksums of one file (ChecksumDialog.kt): MD5, SHA-1, SHA-256, SHA-512 and CRC32 in a single read
//! (streamed from servers, with progress), each with a copy button, and a field to paste a hash to
//! compare with.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use adw::prelude::*;
use gtk::glib;

use crate::fs::FileEntry;
use crate::i18n::{f, t};
use crate::ops::checksums::{self, NAMES};
use crate::rt;
use crate::ui::util;
use crate::ui::widgets::*;
use crate::ui::window::Window;

pub fn open(win: &Window, e: &FileEntry) {
    let body = vbox(8);
    body.append(&gtk::Label::builder().label(&e.name).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).lines(2).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["mono", "dim-label"]).build());
    let content = vbox(6);
    let reading = label("", &["mono"]);
    let pb = gtk::ProgressBar::new();
    content.append(&reading);
    content.append(&pb);
    body.append(&content);
    let d = adw::AlertDialog::new(Some(t("Checksums")), None);
    d.set_extra_child(Some(&body));
    d.add_response("close", t("Close"));
    d.set_close_response("close");
    let cancel = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicU64::new(0));
    let c2 = cancel.clone();
    d.connect_closed(move |_| c2.store(true, Ordering::SeqCst));
    let size = e.size;
    let finished = std::rc::Rc::new(std::cell::Cell::new(false));
    {
        let (done, reading, pb, fin) = (done.clone(), reading.clone(), pb.clone(), finished.clone());
        let tick = move || {
            let n = done.load(Ordering::Relaxed);
            if size > 0 {
                reading.set_label(&f("Reading {done} of {total}…", &[("done", &util::size(n)), ("total", &util::size(size))]));
                pb.set_fraction((n as f64 / size as f64).clamp(0.0, 1.0));
            } else {
                reading.set_label(&f("Reading {done}…", &[("done", &util::size(n))]));
                pb.pulse();
            }
        };
        tick();
        glib::timeout_add_local(std::time::Duration::from_millis(150), move || {
            if fin.get() {
                return glib::ControlFlow::Break;
            }
            tick();
            glib::ControlFlow::Continue
        });
    }
    let (e2, w) = (e.clone(), win.clone());
    rt::spawn_local(async move {
        let (c3, d3) = (cancel.clone(), done.clone());
        let r = rt::thread(move || checksums::compute(&e2, &c3, &mut |n| d3.store(n, Ordering::Relaxed))).await;
        finished.set(true);
        if cancel.load(Ordering::SeqCst) {
            return;
        }
        clear(&content);
        match r {
            Ok(hashes) => show(&w, &content, hashes),
            Err(err) => content.append(&label(&f("Couldn't read the file: {error}", &[("error", &err.msg)]), &["error"])),
        }
    });
    d.present(Some(win.widget()));
}

fn show(win: &Window, content: &gtk::Box, hashes: Vec<String>) {
    let rows: Vec<gtk::Box> = NAMES
        .iter()
        .zip(hashes.iter())
        .map(|(name, h)| {
            let r = hbox(8);
            r.add_css_class("hash-row");
            let texts = vbox(0);
            texts.set_hexpand(true);
            texts.append(&ctrl_label(name));
            // No hyphen where a line breaks: it would look like a part of the checksum.
            let plain = gtk::pango::AttrList::new();
            plain.insert(gtk::pango::AttrInt::new_insert_hyphens(false));
            texts.append(&gtk::Label::builder().label(h.as_str()).attributes(&plain).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::Char).selectable(true).css_classes(["mono"]).build());
            r.append(&texts);
            let b = gtk::Button::builder().icon_name("edit-copy-symbolic").tooltip_text(f("Copy {name}", &[("name", name)])).css_classes(["flat"]).valign(gtk::Align::Center).build();
            let (w, h2, n2) = (win.clone(), h.clone(), name.to_string());
            b.connect_clicked(move |b| {
                copy_text(b, &h2);
                w.toast(&f("{name} copied", &[("name", &n2)]));
            });
            r.append(&b);
            content.append(&r);
            r
        })
        .collect();
    let entry = gtk::Entry::builder().placeholder_text(t("Paste a hash")).secondary_icon_name("edit-paste-symbolic").secondary_icon_tooltip_text(t("Paste")).build();
    crate::ui::hint::fits(&entry);
    content.append(&field(t("Compare with"), &entry, None));
    let result = label("", &[]);
    result.set_visible(false);
    content.append(&result);
    entry.connect_icon_press(|e, _| {
        let e = e.clone();
        e.clipboard().read_text_async(gtk::gio::Cancellable::NONE, move |r| {
            if let Ok(Some(s)) = r {
                e.set_text(s.trim());
            }
        });
    });
    entry.connect_changed(move |e| {
        let s = e.text().to_string();
        for r in &rows {
            r.remove_css_class("matched");
        }
        if s.trim().is_empty() {
            result.set_visible(false);
            return;
        }
        result.set_visible(true);
        result.remove_css_class("error");
        result.remove_css_class("accent-text");
        match checksums::compare(&s, &hashes) {
            Ok(i) => {
                rows[i].add_css_class("matched");
                result.add_css_class("accent-text");
                result.set_label(&f("Matches the {name}", &[("name", &NAMES[i])]));
            }
            Err(Some(kind)) => {
                result.add_css_class("error");
                result.set_label(&f("Doesn't match: this looks like a {name}, and the file's is different", &[("name", &kind)]));
            }
            Err(None) => {
                result.add_css_class("error");
                result.set_label(t("Doesn't match any of the hashes above"));
            }
        }
    });
}
