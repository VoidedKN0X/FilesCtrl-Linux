// SPDX-License-Identifier: GPL-3.0-only
//! The browser's dialogs (Dialogs.kt, ArchiveDialogs.kt, VaultUi.kt): trusting a host key or
//! certificate, archive and vault passwords, paste conflicts, compress, extract, properties and
//! permissions.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use adw::prelude::*;
use gtk::glib;

use crate::data::servers;
use crate::fs::{ErrKind, FileEntry, FsError, Location, Untrusted, Vfs, archive, mime, paths, registry};
use crate::i18n::{f, t};
use crate::ops::Conflict;
use crate::rt;
use crate::ui::widgets::*;
use crate::ui::window::Window;

fn host_of(id: &str) -> String {
    servers::get_plain(id).map(|s| s.host).unwrap_or_default()
}

fn trust_dialog(win: &Window, u: &Untrusted, host: &str, on_trust: Rc<dyn Fn()>) {
    let ssh = !u.certificate;
    let body = if ssh { f("This is the first connection to {host}. Check that its host key fingerprint matches the server's (ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub) before trusting it.", &[("host", &host)]) } else { f("{host} uses a certificate this phone doesn't trust. Only continue if this SHA-256 fingerprint matches your server's certificate.", &[("host", &host)]) };
    let d = adw::AlertDialog::new(Some(if ssh { t("Trust this server?") } else { t("Trust this certificate?") }), Some(&body));
    let b = vbox(8);
    // (A host key is one long word.)
    let (shown, wrap) = if u.certificate { (crate::fs::tls::in_fours(&u.fingerprint), gtk::pango::WrapMode::WordChar) } else { (u.fingerprint.clone(), gtk::pango::WrapMode::Char) };
    let fp = gtk::Label::builder().label(shown).wrap(true).wrap_mode(wrap).selectable(true).xalign(0.0).css_classes(["mono", "fingerprint"]).build();
    b.append(&fp);
    b.append(&label(t("No password is sent until you trust it."), &["dim-label", "caption"]));
    d.set_extra_child(Some(&b));
    d.add_responses(&[("cancel", t("Cancel")), ("ok", t("Trust"))]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    d.set_close_response("cancel");
    d.connect_response(None, move |_, r| {
        if r == "ok" {
            on_trust();
        }
    });
    d.present(Some(win.widget()));
    auto_respond(&d);
}

/// A saved server's host key or certificate isn't confirmed yet: ask, save it, then [on_trusted].
pub fn trust(win: &Window, u: &Untrusted, on_trusted: Rc<dyn Fn()>) {
    if u.changed {
        // A jump host's key changed: only its own settings can trust it again.
        return;
    }
    let host = host_of(&u.server_id);
    let (w, u2) = (win.clone(), u.clone());
    trust_dialog(win, u, &host, Rc::new(move || {
        let fp = u2.fingerprint.clone();
        let cert = u2.certificate;
        let r = servers::patch(&u2.server_id, |s| {
            if cert {
                s.cert_pin = fp.clone();
            } else {
                s.host_key = fp.clone();
            }
        });
        match r {
            Ok(()) => on_trusted(),
            Err(e) => w.toast(&e),
        }
    }));
}

/// For the server editor: asks, and [on_trust] keeps the key in the form.
pub fn trust_unsaved(win: &Window, u: &Untrusted, host: &str, on_trust: Rc<dyn Fn()>) {
    trust_dialog(win, u, host, on_trust);
}

/// "Password for {name}" for an archive; [on] gets what was typed.
pub fn archive_password(win: &Window, title: &str, wrong: bool, on: Rc<dyn Fn(String)>) {
    let d = adw::AlertDialog::new(Some(title), Some(if wrong { t("That password didn't work. Try again.") } else { t("This archive is password-protected.") }));
    let pw = password_entry(t("Password"));
    d.set_extra_child(Some(&pw));
    d.add_responses(&[("cancel", t("Cancel")), ("ok", t("Open"))]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    d.set_default_response(Some("ok"));
    d.set_close_response("cancel");
    d.set_response_enabled("ok", false);
    let d2 = d.clone();
    pw.connect_changed(move |e| d2.set_response_enabled("ok", !e.text().is_empty()));
    let p2 = pw.clone();
    d.connect_response(None, move |_, r| {
        if r == "ok" && !p2.text().is_empty() {
            on(p2.text().to_string());
        }
    });
    d.present(Some(win.widget()));
    glib::idle_add_local_once(move || {
        pw.grab_focus();
    });
}

/// "Unlock {name}": the vault's password, and whether to remember it.
pub fn vault_unlock(win: &Window, title: &str, wrong: bool, message: Option<String>, on: Rc<dyn Fn(String, bool)>) {
    let (body, error) = match (&message, wrong) {
        (Some(m), _) => (m.clone(), true),
        (None, true) => (t("That password didn't work. Try again.").to_string(), true),
        (None, false) => (t("Enter the vault's password. It's checked on this phone and never sent anywhere.").to_string(), false),
    };
    let d = adw::AlertDialog::new(Some(&f("Unlock {name}", &[("name", &title)])), None);
    let b = vbox(10);
    b.append(&label(&body, if error { &["error"] } else { &[] }));
    let pw = password_entry(t("Password"));
    b.append(&pw);
    let remember = adw::SwitchRow::builder().title(t("Remember the password on this phone")).subtitle(t("Saved encrypted with a key in the phone's keyring, and with your app lock PIN while the lock is on.")).build();
    remember.set_subtitle_lines(0);
    let lb = gtk::ListBox::builder().css_classes(["boxed-list"]).selection_mode(gtk::SelectionMode::None).build();
    lb.append(&remember);
    b.append(&lb);
    d.set_extra_child(Some(&b));
    d.add_responses(&[("cancel", t("Cancel")), ("ok", t("Unlock"))]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    d.set_default_response(Some("ok"));
    d.set_close_response("cancel");
    d.set_response_enabled("ok", false);
    let d2 = d.clone();
    pw.connect_changed(move |e| d2.set_response_enabled("ok", !e.text().is_empty()));
    let p2 = pw.clone();
    d.connect_response(None, move |_, r| {
        if r == "ok" && !p2.text().is_empty() {
            on(p2.text().to_string(), remember.is_active());
        }
    });
    d.present(Some(win.widget()));
    glib::idle_add_local_once(move || {
        pw.grab_focus();
    });
}

/// A small "working" dialog (scrypt and other slow work); close it with force_close.
pub fn busy(win: &Window, text: &str) -> adw::Dialog {
    let b = hbox(14);
    b.set_margin_top(24);
    b.set_margin_bottom(24);
    b.set_margin_start(24);
    b.set_margin_end(24);
    b.append(&adw::Spinner::builder().width_request(32).height_request(32).build());
    b.append(&gtk::Label::new(Some(text)));
    let d = adw::Dialog::builder().child(&b).can_close(false).build();
    d.present(Some(win.widget()));
    d
}

/// Names already taken in the destination: keep both, replace or skip.
pub fn conflicts(win: &Window, names: &[String], on: Rc<dyn Fn(Conflict)>) {
    let title = if names.len() == 1 { f("\"{name}\" already exists", &[("name", &names[0])]) } else { f("{n} items already exist", &[("n", &names.len())]) };
    let d = adw::AlertDialog::new(Some(&title), None);
    let lb = gtk::ListBox::builder().css_classes(["boxed-list"]).selection_mode(gtk::SelectionMode::None).build();
    let choice = Rc::new(Cell::new(Conflict::KeepBoth));
    let mut first: Option<gtk::CheckButton> = None;
    for (c, text) in [(Conflict::KeepBoth, t("Keep both (rename the new ones)")), (Conflict::Replace, t("Replace (folders are merged)")), (Conflict::Skip, t("Skip these"))] {
        let check = gtk::CheckButton::new();
        if let Some(g) = &first {
            check.set_group(Some(g));
        } else {
            check.set_active(true);
            first = Some(check.clone());
        }
        let ch = choice.clone();
        check.connect_toggled(move |b| {
            if b.is_active() {
                ch.set(c);
            }
        });
        let row = adw::ActionRow::builder().title(text).activatable_widget(&check).build();
        row.set_title_lines(0);
        row.add_prefix(&check);
        lb.append(&row);
    }
    d.set_extra_child(Some(&lb));
    d.add_responses(&[("cancel", t("Cancel")), ("ok", t("Paste"))]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    d.set_close_response("cancel");
    d.connect_response(None, move |_, r| {
        if r == "ok" {
            on(choice.get());
        }
    });
    d.present(Some(win.widget()));
    auto_respond(&d);
}

/// Compress: the archive's name, the format and an optional password.
pub fn compress(win: &Window, base: &str, on: Rc<dyn Fn(String, archive::Format, Option<String>)>) {
    let d = adw::AlertDialog::new(Some(t("Compress")), None);
    let b = vbox(10);
    let name = gtk::Entry::builder().text(base).activates_default(true).build();
    b.append(&field(t("Name"), &name, None));
    let lb = gtk::ListBox::builder().css_classes(["boxed-list"]).selection_mode(gtk::SelectionMode::None).build();
    let format = Rc::new(Cell::new(archive::Format::Zip));
    let pw = password_entry(t("Password (optional)"));
    let pw_hint = label(t("Leave empty for no password."), &["dim-label", "caption"]);
    let pw_box = vbox(4);
    pw_box.append(&pw);
    pw_box.append(&pw_hint);
    let mut first: Option<gtk::CheckButton> = None;
    for fmt in archive::FORMATS {
        let check = gtk::CheckButton::new();
        if let Some(g) = &first {
            check.set_group(Some(g));
        } else {
            check.set_active(true);
            first = Some(check.clone());
        }
        let (fm, pb) = (format.clone(), pw_box.clone());
        check.connect_toggled(move |b| {
            if b.is_active() {
                fm.set(fmt);
                pb.set_visible(fmt.passwords());
            }
        });
        let row = adw::ActionRow::builder().title(fmt.label()).subtitle(fmt.hint()).activatable_widget(&check).build();
        row.add_prefix(&check);
        lb.append(&row);
    }
    b.append(&lb);
    b.append(&pw_box);
    let h2 = pw_hint.clone();
    pw.connect_changed(move |e| h2.set_label(if e.text().is_empty() { t("Leave empty for no password.") } else { t("AES-256. There's no way to open the archive without this password.") }));
    d.set_extra_child(Some(&b));
    d.add_responses(&[("cancel", t("Cancel")), ("ok", t("Compress"))]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    d.set_default_response(Some("ok"));
    d.set_close_response("cancel");
    let d2 = d.clone();
    name.connect_changed(move |e| d2.set_response_enabled("ok", paths::valid_name(e.text().trim()).is_none()));
    d.connect_response(None, move |_, r| {
        if r != "ok" {
            return;
        }
        let fmt = format.get();
        let mut n = name.text().trim().to_string();
        if !n.to_lowercase().ends_with(fmt.ext()) {
            n.push_str(fmt.ext());
        }
        let p = pw.text().to_string();
        on(n, fmt, if fmt.passwords() && !p.is_empty() { Some(p) } else { None });
    });
    d.present(Some(win.widget()));
}

/// "Extract here": reads the archive first, so a password is asked for before anything is written.
pub fn extract(win: &Window, arc: &FileEntry, dest: Location) {
    let id = archive::id_for(&arc.location());
    let (w, arc) = (win.clone(), arc.clone());
    rt::spawn_local(async move {
        let id2 = id.clone();
        let r = rt::thread(move || -> Result<(), FsError> {
            let a = registry::archive_vfs(&id2)?;
            a.list("/").map(|_| ())
        })
        .await;
        match r {
            Ok(()) => {
                crate::ops::extract(arc, dest);
            }
            Err(e) if matches!(e.kind, ErrKind::Password { .. }) => {
                let wrong = matches!(e.kind, ErrKind::Password { wrong: true });
                let (a2, d2, id3, w2) = (arc.clone(), dest.clone(), id.clone(), w.clone());
                archive_password(&w, &f("Password for {name}", &[("name", &arc.name)]), wrong, Rc::new(move |pw: String| {
                    archive::set_password(&id3, &pw);
                    extract(&w2, &a2, d2.clone());
                }));
            }
            Err(e) => info(w.widget(), &f("Couldn't extract {name}", &[("name", &arc.name)]), &e.msg),
        }
    });
}

fn prop_row(title: &str, value: &str, mono: bool) -> adw::ActionRow {
    let r = adw::ActionRow::builder().title(glib::markup_escape_text(title)).subtitle(glib::markup_escape_text(value)).subtitle_selectable(true).build();
    r.add_css_class("property");
    r.set_subtitle_lines(0);
    if mono {
        r.add_css_class("mono-sub");
    }
    r
}

/// Properties: where it is, type, size (folders added up on request), free space, dates, link,
/// permissions (changeable where the file system allows) and owner.
pub fn properties(win: &Window, e: FileEntry, on_changed: Rc<dyn Fn()>) {
    let lb = gtk::ListBox::builder().css_classes(["boxed-list"]).selection_mode(gtk::SelectionMode::None).build();
    let col = vbox(12);
    col.set_margin_start(12);
    col.set_margin_end(12);
    col.set_margin_bottom(16);
    col.append(&lb);
    let d = sheet(win.widget(), &e.name, &col);
    let (w, d2, lb2, col2) = (win.clone(), d.clone(), lb.clone(), col.clone());
    rt::spawn_local(async move {
        let e2 = e.clone();
        // Fresh details (a folder's entry from the toolbar has none).
        let (st, space) = rt::thread(move || {
            let v = registry::get(&e2.vfs).ok();
            let st = v.as_ref().and_then(|v| v.stat(&e2.path).ok());
            let space = v.as_ref().and_then(|v| v.space(&e2.path));
            (st, space)
        })
        .await;
        let mut e = st.map(|s| FileEntry { name: e.name.clone(), ..s }).unwrap_or(e);
        if e.path == "/" {
            e.is_dir = true;
        }
        let disp = crate::ui::browser::display_path(&e.location());
        let where_ = if e.path == "/" { disp.clone() } else { crate::ui::browser::display_path(&e.parent_location()) };
        lb2.append(&prop_row(t("Location"), &where_, true));
        lb2.append(&prop_row(t("Type"), &if e.is_dir { t("Folder").to_string() } else { format!("{} · {}", kind_name(mime::kind(&e)), e.mime()) }, false));
        if e.is_dir {
            let row = prop_row(t("Size"), "", false);
            row.set_subtitle("");
            let calc = gtk::Button::builder().label(t("Calculate size")).css_classes(["flat"]).valign(gtk::Align::Center).build();
            row.add_suffix(&calc);
            let (r2, e3) = (row.clone(), e.clone());
            let cancel = Arc::new(AtomicBool::new(false));
            let c2 = cancel.clone();
            d2.connect_closed(move |_| c2.store(true, Ordering::SeqCst));
            calc.connect_clicked(move |b| {
                b.set_visible(false);
                r2.set_subtitle(t("Calculating…"));
                let (r3, e4, c3) = (r2.clone(), e3.clone(), cancel.clone());
                rt::spawn_local(async move {
                    let res = rt::thread(move || crate::ops::folder_size(&e4, &c3)).await;
                    r3.set_subtitle(&match res {
                        Ok((bytes, n)) => crate::i18n::plural(n as i64, "{size} · {n} item", "{size} · {n} items", &[("size", &crate::ui::util::size(bytes))]),
                        Err(_) => t("Couldn't calculate").into(),
                    });
                });
            });
            lb2.append(&row);
            if let Some(sp) = space.filter(|s| s.total > 0) {
                lb2.append(&prop_row(t("Space"), &f("{free} free of {total}", &[("free", &crate::ui::util::size(sp.free)), ("total", &crate::ui::util::size(sp.total))]), false));
            }
        } else {
            lb2.append(&prop_row(t("Size"), &f("{size} ({bytes} bytes)", &[("size", &crate::ui::util::size(e.size)), ("bytes", &group_digits(e.size))]), false));
        }
        lb2.append(&prop_row(t("Modified"), &if e.modified > 0 { crate::ui::util::date_time(e.modified, true) } else { "—".into() }, false));
        if let Some(target) = e.target.as_ref().filter(|_| e.is_link) {
            lb2.append(&prop_row(t("Link to"), target, true));
        }
        if e.mode != 0 {
            lb2.append(&prop_row(t("Permissions"), &format!("{}  ({})", crate::ui::util::perms(e.mode), crate::ui::util::octal(e.mode)), true));
        }
        if e.uid >= 0 {
            lb2.append(&prop_row(t("Owner"), &f("uid {uid} · gid {gid}", &[("uid", &e.uid), ("gid", &e.gid)]), true));
        }
        // (On a second line when they don't fit on one: with large text the sheet was wider than the screen.)
        let buttons = adw::WrapBox::builder().child_spacing(8).line_spacing(4).align(1.0).build();
        if !e.is_dir {
            let (w3, e5) = (w.clone(), e.clone());
            buttons.append(&flat(t("Checksums"), move |_| crate::ui::checksum::open(&w3, &e5)));
        }
        let can_chmod = registry::get(&e.vfs).map(|v| v.can_chmod() && !v.read_only()).unwrap_or(false);
        if can_chmod && e.mode != 0 && !e.is_link {
            let (w3, e5, oc, dd) = (w.clone(), e.clone(), on_changed.clone(), d2.clone());
            buttons.append(&flat(t("Permissions"), move |_| {
                dd.close();
                chmod(&w3, &e5, oc.clone());
            }));
        }
        if e.is_dir && crate::data::shortcuts::can_pin(&e.location()) {
            let (w3, e5) = (w.clone(), e.clone());
            buttons.append(&flat(t("Add to home screen"), move |_| crate::ui::browser::pin_shortcut(&w3, &e5.name, &e5.location())));
        }
        col2.append(&buttons);
    });
}

fn group_digits(n: u64) -> String {
    let s = n.to_string();
    let sep = match crate::i18n::lang() {
        "en" => ',',
        "fr" => '\u{202f}',
        _ => '.',
    };
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(sep);
        }
        out.push(c);
    }
    out
}

/// Read, write and exec for owner, group and others.
fn chmod(win: &Window, e: &FileEntry, on_changed: Rc<dyn Fn()>) {
    let d = adw::AlertDialog::new(Some(t("Permissions")), None);
    let mode = Rc::new(Cell::new(e.mode & 0o7777));
    let grid = gtk::Grid::builder().column_spacing(12).row_spacing(6).halign(gtk::Align::Center).build();
    for (i, h) in [t("Read"), t("Write"), t("Exec")].iter().enumerate() {
        grid.attach(&label(h, &["caption", "dim-label"]), i as i32 + 1, 0, 1, 1);
    }
    let octal = gtk::Label::builder().label(crate::ui::util::octal(mode.get())).css_classes(["mono"]).build();
    for (r, (who, shift)) in [(t("Owner"), 6), (t("Group"), 3), (t("Others"), 0)].iter().enumerate() {
        grid.attach(&label(who, &[]), 0, r as i32 + 1, 1, 1);
        for (c, bit) in [4u32, 2, 1].iter().enumerate() {
            let m = bit << shift;
            let cb = gtk::CheckButton::builder().active(mode.get() & m != 0).build();
            let (md, oc) = (mode.clone(), octal.clone());
            cb.connect_toggled(move |b| {
                let v = if b.is_active() { md.get() | m } else { md.get() & !m };
                md.set(v);
                oc.set_label(&crate::ui::util::octal(v));
            });
            grid.attach(&cb, c as i32 + 1, r as i32 + 1, 1, 1);
        }
    }
    let b = vbox(8);
    b.append(&grid);
    b.append(&octal);
    d.set_extra_child(Some(&b));
    d.add_responses(&[("cancel", t("Cancel")), ("ok", t("Apply"))]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    d.set_close_response("cancel");
    let (w, e) = (win.clone(), e.clone());
    d.connect_response(None, move |_, r| {
        if r != "ok" {
            return;
        }
        let (w2, e2, m, oc) = (w.clone(), e.clone(), mode.get(), on_changed.clone());
        rt::spawn_local(async move {
            let r = rt::thread(move || registry::get(&e2.vfs).and_then(|v| v.chmod(&e2.path, m))).await;
            match r {
                Ok(()) => oc(),
                Err(err) => info(w2.widget(), t("Permissions"), &err.msg),
            }
        });
    });
    d.present(Some(win.widget()));
}

/// Delete confirmation: from a server there is no recycle bin.
pub fn delete(win: &Window, items: &[FileEntry], on: Rc<dyn Fn()>) {
    let what = if items.len() == 1 { items[0].name.clone() } else { crate::i18n::plural(items.len() as i64, "{n} item", "{n} items", &[]) };
    let remote = items.first().map(|e| e.vfs.starts_with(registry::NET)).unwrap_or(false);
    confirm(win.widget(), &f("Delete {name}?", &[("name", &what)]), if remote { t("This deletes from the server. There is no recycle bin.") } else { t("This can't be undone.") }, t("Delete"), true, move || on());
}

#[allow(dead_code)]
fn unused(_: RefCell<()>) {}

/// A kind of file in the phone's language.
fn kind_name(k: mime::Kind) -> &'static str {
    match k {
        mime::Kind::Folder => t("Folder"),
        mime::Kind::Image => t("Image"),
        mime::Kind::Video => t("Video"),
        mime::Kind::Audio => t("Audio"),
        mime::Kind::Text => t("Text"),
        mime::Kind::Code => t("Code"),
        mime::Kind::Pdf => "PDF",
        mime::Kind::Archive => t("Archive"),
        mime::Kind::Apk => t("Android app"),
        mime::Kind::Document => t("Document"),
        mime::Kind::Sheet => t("Spreadsheet"),
        mime::Kind::Slides => t("Presentation"),
        mime::Kind::Other => t("File"),
    }
}
