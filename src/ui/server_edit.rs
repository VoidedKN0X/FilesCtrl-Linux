// SPDX-License-Identifier: GPL-3.0-only
//! Add or edit a network location (ServerEditScreen.kt): the type, address, folder, login and the
//! security options of each protocol, a connection test, and removing it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::data::servers::{self, NetServer, PROTOS, Proto};
use crate::fs::{ErrKind, FsError, Vfs};
use crate::i18n::{f, plural, t};
use crate::rt;
use crate::ui::widgets::*;
use crate::ui::window::Window;

const MAX_KEY_BYTES: u64 = 64 * 1024;

struct Form {
    win: Window,
    base: NetServer,
    existing: bool,
    page: RefCell<Option<adw::NavigationPage>>,
    type_: Cell<Proto>,
    type_buttons: RefCell<Vec<(Proto, gtk::ToggleButton)>>,
    type_hint: gtk::Label,
    host: adw::EntryRow,
    find_btn: gtk::Button,
    port: adw::EntryRow,
    path: adw::EntryRow,
    exports_btn: gtk::Button,
    path_hint: gtk::Label,
    sec_group: adw::PreferencesGroup,
    secure: adw::SwitchRow,
    insecure: adw::SwitchRow,
    cert_row: adw::ActionRow,
    cert_pin: RefCell<String>,
    /// SMB: what the phone's SMB client does about signing and encryption (it can't be set per server).
    smb_note: adw::ActionRow,
    /// SMB: shown when the system part for Windows shares isn't installed.
    smb_missing: adw::ActionRow,
    smb_signing: bool,
    smb_encrypt: bool,
    nfs_group: adw::PreferencesGroup,
    version: Cell<u32>,
    version_buttons: RefCell<Vec<(u32, gtk::ToggleButton)>>,
    uid: adw::EntryRow,
    gid: adw::EntryRow,
    login_group: adw::PreferencesGroup,
    guest: adw::SwitchRow,
    username: adw::EntryRow,
    password: adw::PasswordEntryRow,
    key_row: adw::ActionRow,
    key_remove: gtk::Button,
    key_choose: gtk::Button,
    private_key: RefCell<String>,
    jump_row: adw::ActionRow,
    jump_id: RefCell<String>,
    jump_hint: gtk::Label,
    host_key_row: adw::ActionRow,
    host_key: RefCell<String>,
    read_only: adw::SwitchRow,
    name: adw::EntryRow,
    domain: adw::EntryRow,
    mount_port: adw::EntryRow,
    mount_hint: adw::ActionRow,
    timeout: adw::EntryRow,
    http_ok_host: RefCell<String>,
    test_btn: gtk::Button,
    result: gtk::Box,
    save_btn: gtk::Button,
    /// Changes made from code, not by the user.
    quiet: Cell<bool>,
}

fn entry_row(title: &str, text: &str) -> adw::EntryRow {
    let r = adw::EntryRow::builder().title(title).text(text).build();
    crate::ui::hint::fits(&r);
    r
}

fn digits(row: &adw::EntryRow, max: usize) {
    row.set_input_purpose(gtk::InputPurpose::Digits);
    row.connect_changed(move |r| {
        let s = r.text().to_string();
        let clean: String = s.chars().filter(|c| c.is_ascii_digit()).take(max).collect();
        if clean != s {
            r.set_text(&clean);
        }
    });
}

/// A field for a number within `range`, or left empty: anything else is marked as wrong, and nothing is saved.
fn right(row: &adw::EntryRow, range: std::ops::RangeInclusive<u32>) -> bool {
    let text = row.text();
    let ok = text.trim().is_empty() || text.trim().parse::<u32>().is_ok_and(|n| range.contains(&n));
    if ok { row.remove_css_class("error") } else { row.add_css_class("error") }
    row.upcast_ref::<gtk::Widget>().update_state(&[gtk::accessible::State::Invalid(if ok { gtk::AccessibleInvalidState::False } else { gtk::AccessibleInvalidState::True })]);
    ok
}

fn hint(text: &str) -> gtk::Label {
    let l = label(text, &["dim-label", "caption"]);
    l.set_margin_start(6);
    l.set_margin_end(6);
    l
}

impl Form {
    fn build_server(&self) -> NetServer {
        let ty = self.type_.get();
        let secure = self.secure.is_active();
        let insecure = self.insecure.is_active();
        let path = self.path.text().trim().to_string();
        NetServer {
            type_: ty,
            name: self.name.text().trim().to_string(),
            host: self.host.text().trim().to_string(),
            port: self.port.text().trim().parse().unwrap_or(0),
            path: if ty == Proto::Nfs && path.is_empty() { "/".into() } else { path },
            username: self.username.text().trim().to_string(),
            password: self.password.text().to_string(),
            domain: self.domain.text().trim().to_string(),
            private_key: self.private_key.borrow().clone(),
            host_key: self.host_key.borrow().clone(),
            cert_pin: if secure && insecure { self.cert_pin.borrow().clone() } else { String::new() },
            smb_signing: self.smb_signing,
            smb_encrypt: self.smb_encrypt,
            guest: ty == Proto::Smb && self.guest.is_active(),
            secure,
            insecure_tls: insecure,
            http_accepted_host: if matches!(ty, Proto::WebDav | Proto::Ftp) && !secure { self.http_ok_host.borrow().trim().to_string() } else { String::new() },
            read_only: self.read_only.is_active(),
            timeout_sec: self.timeout.text().trim().parse::<u32>().map(|v| v.clamp(2, 120)).unwrap_or(10),
            version: self.version.get(),
            uid: self.uid.text().parse().unwrap_or(1000),
            gid: self.gid.text().parse().unwrap_or(1000),
            mount_port: self.mount_port.text().trim().parse().unwrap_or(0),
            jump_id: if ty == Proto::Sftp { self.jump_id.borrow().clone() } else { String::new() },
            ..self.base.clone()
        }
    }

    fn valid(&self) -> bool {
        let ty = self.type_.get();
        // (All of them, so that each wrong one is marked.)
        let numbers = [right(&self.port, 0..=65535), right(&self.mount_port, 0..=65535), right(&self.timeout, 2..=120)];
        (numbers[0] && (numbers[1] || ty != Proto::Nfs) && numbers[2])
            && !self.host.text().trim().is_empty()
            && (ty != Proto::Nfs || (self.uid.text().parse::<u32>().is_ok() && self.gid.text().parse::<u32>().is_ok()))
            && (ty != Proto::Smb || self.guest.is_active() || !self.username.text().trim().is_empty())
    }

    fn set_switch(&self, s: &adw::SwitchRow, on: bool) {
        self.quiet.set(true);
        s.set_active(on);
        self.quiet.set(false);
    }

    /// Shows the fields of the chosen type.
    fn update(&self) {
        let ty = self.type_.get();
        self.quiet.set(true);
        for (p, b) in self.type_buttons.borrow().iter() {
            b.set_active(*p == ty);
        }
        for (v, b) in self.version_buttons.borrow().iter() {
            b.set_active(*v == self.version.get());
        }
        self.quiet.set(false);
        self.type_hint.set_label(ty.hint());
        self.find_btn.set_visible(ty == Proto::Nfs);
        self.exports_btn.set_visible(ty == Proto::Nfs);
        self.port.set_title(&format!(
            "{} ({})",
            t("Port"),
            if ty == Proto::Nfs { t("auto").to_string() } else { ty.default_port(self.secure.is_active()).to_string() }
        ));
        self.path.set_title(match ty {
            Proto::Nfs => t("Export path"),
            Proto::Smb => t("Share (optional)"),
            Proto::WebDav => t("Path"),
            _ => t("Folder (optional)"),
        });
        self.path_hint.set_label(match ty {
            Proto::Nfs => t("For NFSv4 this is the path in the server's NFSv4 tree, often the same as for v3."),
            Proto::Smb => t("Leave empty to see every share on the server."),
            Proto::WebDav => t("The WebDAV address on the server. Nextcloud: /remote.php/dav/files/USERNAME"),
            _ => t("Where to start browsing. Empty starts in your home folder."),
        });
        let tls_kind = ty == Proto::Ftp || ty == Proto::WebDav;
        let secure = self.secure.is_active();
        self.secure.set_visible(tls_kind);
        self.secure.set_title(if ty == Proto::Ftp { t("Encrypt (FTPS)") } else { t("Use HTTPS") });
        let sub = if !secure && ty == Proto::WebDav {
            t("Not encrypted (HTTP). Your password and files are sent in the clear. Fine on your home network or VPN, risky anywhere else.")
        } else if !secure {
            t("Not encrypted (FTP). Your password and files are sent in the clear. Fine on your home network or VPN, risky anywhere else.")
        } else if ty == Proto::Ftp {
            t("Explicit TLS on the normal FTP port")
        } else {
            ""
        };
        self.secure.set_subtitle(sub);
        if !secure && tls_kind {
            self.secure.add_css_class("warning-row");
        } else {
            self.secure.remove_css_class("warning-row");
        }
        self.insecure.set_visible(tls_kind && secure);
        let pin = self.cert_pin.borrow().clone();
        self.cert_row.set_visible(tls_kind && secure && self.insecure.is_active() && !pin.is_empty());
        self.cert_row.set_subtitle(&pin);
        let guest = self.guest.is_active();
        let smb_ready = crate::fs::gio_vfs::smb_available();
        self.smb_missing.set_visible(ty == Proto::Smb && !smb_ready);
        self.smb_note.set_visible(ty == Proto::Smb && smb_ready);
        self.sec_group.set_visible(tls_kind || ty == Proto::Smb);
        self.nfs_group.set_visible(ty == Proto::Nfs);
        self.login_group.set_visible(ty != Proto::Nfs);
        self.guest.set_visible(ty == Proto::Smb);
        self.guest.set_subtitle(if guest { t("Connecting as guest, without an account. Messages can't be signed or encrypted.") } else { t("Connect without an account") });
        self.username.set_visible(ty != Proto::Smb || !guest);
        let user_title = if ty == Proto::Ftp { format!("{} ({})", t("Username"), t("empty for anonymous")) } else { t("Username").to_string() };
        self.username.set_title(&user_title);
        self.password.set_visible(ty != Proto::Smb || !guest);
        let has_key = !self.private_key.borrow().is_empty();
        self.password.set_title(if ty == Proto::Sftp && has_key { t("Key passphrase") } else { t("Password") });
        let sftp = ty == Proto::Sftp;
        self.key_row.set_visible(sftp);
        self.key_row.set_title(if has_key { t("Private key loaded") } else { t("No private key") });
        self.key_remove.set_visible(has_key);
        self.key_choose.set_label(if has_key { t("Replace") } else { t("Choose") });
        self.jump_row.set_visible(sftp);
        self.jump_hint.set_visible(sftp);
        let jid = self.jump_id.borrow().clone();
        let jump = servers::get_plain(&jid);
        self.jump_row.set_subtitle(&match jump {
            Some(s) => s.title(),
            None if !jid.is_empty() => t("The jump host for this server is no longer saved").to_string(),
            None => t("None: connect directly").to_string(),
        });
        let hk = self.host_key.borrow().clone();
        self.host_key_row.set_visible(sftp && !hk.is_empty());
        self.host_key_row.set_subtitle(&hk);
        self.domain.set_visible(ty == Proto::Smb);
        self.mount_port.set_visible(ty == Proto::Nfs);
        self.mount_hint.set_visible(ty == Proto::Nfs);
        let host = self.host.text();
        self.name.set_title(&format!("{} — {}", t("Name (optional)"), if host.trim().is_empty() { t("My NAS").to_string() } else { host.trim().to_string() }));
        let valid = self.valid();
        self.save_btn.set_sensitive(valid);
        self.test_btn.set_sensitive(valid);
    }

    fn message(&self, text: &str) {
        info(self.win.widget(), t("Network"), text);
    }

    /// An address written as a URL ("http://nas:8080/dav", "sftp://alex@nas:2222/home/alex", "\\\\nas\\photos") is
    /// taken apart into the fields it belongs to. What is filled in already stays. While the form is still being
    /// filled in (not [done]), an address of another kind waits: its kind may be chosen next.
    fn normalize_address(&self, done: bool) {
        let Some(a) = split_address(&self.host.text(), self.type_.get()).filter(|a| done || a.same_kind) else { return };
        if let Some(on) = a.secure {
            self.set_switch(&self.secure, on);
        }
        if a.port > 0 {
            self.port.set_text(&a.port.to_string());
        }
        for (field, v) in [(&self.path, &a.path), (&self.username, &a.user), (self.password.upcast_ref(), &a.password)] {
            if !v.is_empty() && field.text().trim().is_empty() {
                field.set_text(v);
            }
        }
        self.host.set_text(&a.host);
    }
}

/// The parts of a server address that was written as a URL.
#[derive(Debug, Default, PartialEq)]
struct Address {
    /// It is an address of the chosen kind.
    same_kind: bool,
    host: String,
    port: u32,
    path: String,
    user: String,
    password: String,
    /// HTTPS or FTPS, where the address says so.
    secure: Option<bool>,
}

/// None for a plain name or number. An address of another kind ("https://nas:5001" for a Windows share)
/// gives only its host: the rest of it belongs to that other service.
fn split_address(raw: &str, ty: Proto) -> Option<Address> {
    let raw = raw.trim();
    let windows = raw.starts_with("\\\\");
    let raw = if windows { format!("smb:{}", raw.replace('\\', "/")) } else { raw.to_string() };
    if !raw.contains("://") {
        return None;
    }
    // (With the password apart, as it may have a colon in it.)
    let u = glib::Uri::parse(&raw, glib::UriFlags::HAS_PASSWORD).ok()?;
    let host = u.host().filter(|h| !h.is_empty())?.to_string();
    let (kind, secure) = match u.scheme().to_lowercase().as_str() {
        "http" | "dav" => (Proto::WebDav, Some(false)),
        "https" | "davs" => (Proto::WebDav, Some(true)),
        "ftp" => (Proto::Ftp, None),
        "ftps" => (Proto::Ftp, Some(true)),
        "sftp" | "ssh" => (Proto::Sftp, None),
        "smb" | "cifs" => (Proto::Smb, None),
        "nfs" => (Proto::Nfs, None),
        _ => return Some(Address { host, ..Default::default() }),
    };
    if kind != ty {
        return Some(Address { host, ..Default::default() });
    }
    let path = u.path().trim_end_matches('/').to_string();
    Some(Address {
        same_kind: true,
        host,
        port: u.port().max(0) as u32,
        path: if ty == Proto::Smb { path.trim_start_matches('/').to_string() } else { path },
        user: u.user().map(String::from).unwrap_or_default(),
        password: u.password().map(String::from).unwrap_or_default(),
        secure,
    })
}

type F = Rc<Form>;

/// Runs [then] with the built server, after the one-time "unencrypted connection" question for plain HTTP or FTP.
fn with_http_ok(fm: &F, then: Rc<dyn Fn(NetServer)>) {
    fm.normalize_address(true);
    let s = fm.build_server();
    if !(s.is_plain_http() || s.is_plain_ftp()) || s.plain_accepted() {
        then(s);
        return;
    }
    let f2 = fm.clone();
    ask_http(fm, Rc::new(move || {
        f2.http_ok_host.replace(f2.host.text().trim().to_string());
        then(f2.build_server());
    }), None);
}

fn ask_http(fm: &F, on_accept: Rc<dyn Fn()>, on_cancel: Option<Rc<dyn Fn()>>) {
    let host = fm.host.text().trim().to_string();
    let host = if host.is_empty() { t("My NAS").to_string() } else { host };
    let ftp = fm.type_.get() == Proto::Ftp;
    let body = if ftp {
        format!("{}\n\n{}", f("Without FTPS, FilesCtrl connects to {host} over plain FTP. Your username, password and every file you open or save are then sent unencrypted, and anyone on the network can read or change them. That's fine on your home network or over a VPN, but risky anywhere else.", &[("host", &host)]), t("Nothing is sent to this server until you choose Use FTP. FilesCtrl asks again if you change the address."))
    } else {
        format!("{}\n\n{}", f("With HTTPS off, FilesCtrl connects to {host} over plain HTTP. Your username, password and every file you open or save are then sent unencrypted, and anyone on the network can read or change them. That's fine on your home network or over a VPN, but risky anywhere else.", &[("host", &host)]), t("Nothing is sent to this server until you choose Use HTTP. FilesCtrl asks again if you change the address."))
    };
    let d = adw::AlertDialog::new(Some(t("Use an unencrypted connection?")), Some(&body));
    d.add_responses(&[("cancel", t("Cancel")), ("ok", if ftp { t("Use FTP") } else { t("Use HTTP") })]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Destructive);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    d.connect_response(None, move |_, r| {
        if r == "ok" {
            on_accept();
        } else if let Some(c) = &on_cancel {
            c();
        }
    });
    d.present(Some(fm.win.widget()));
}

fn connect_vfs(s: &NetServer) -> Box<dyn Vfs> {
    match s.type_ {
        Proto::Nfs => Box::new(crate::fs::nfs::NfsVfs::new(s.clone())),
        Proto::Sftp => Box::new(crate::fs::sftp::SftpVfs::new(s.clone())),
        _ => Box::new(crate::fs::gio_vfs::GioVfs::server(s.clone())),
    }
}

fn run_test(fm: &F, s: NetServer) {
    clear(&fm.result);
    fm.result.set_visible(false);
    fm.test_btn.set_sensitive(false);
    fm.test_btn.set_label(t("Connecting…"));
    let f2 = fm.clone();
    rt::spawn_local(async move {
        let s2 = s.clone();
        let r = rt::thread(move || -> Result<String, FsError> {
            let v = connect_vfs(&s2);
            let r = (|| {
                let items = v.list("/")?;
                let space = v.space("/");
                let what = match s2.type_ {
                    Proto::Nfs => match s2.version {
                        3 => "NFSv3".to_string(),
                        4 => "NFSv4.0".to_string(),
                        42 => "NFSv4.2".to_string(),
                        _ => "NFS".to_string(),
                    },
                    Proto::Ftp if s2.secure => "FTPS".to_string(),
                    p if s2.secure => f("{protocol} over HTTPS", &[("protocol", &p.label())]),
                    p => p.label().to_string(),
                };
                let n = items.len() as i64;
                let found = if s2.type_ == Proto::Smb && s2.path.trim().is_empty() {
                    plural(n, "Connected with {what}. {n} share found.", "Connected with {what}. {n} shares found.", &[("what", &what)])
                } else {
                    plural(n, "Connected with {what}. {n} item found.", "Connected with {what}. {n} items found.", &[("what", &what)])
                };
                Ok(match space.filter(|sp| sp.total > 0) {
                    Some(sp) => f("{result}\n{free} free of {total}.", &[("result", &found), ("free", &crate::ui::util::size(sp.free)), ("total", &crate::ui::util::size(sp.total))]),
                    None => found,
                })
            })();
            v.close();
            r
        })
        .await;
        f2.test_btn.set_label(t("Test connection"));
        f2.update();
        match r {
            Ok(text) => result_card(&f2, true, &text),
            Err(FsError { kind: ErrKind::Untrusted(u), .. }) => {
                let (f3, u2) = (f2.clone(), u.clone());
                let host = f2.host.text().trim().to_string();
                crate::ui::dialogs::trust_unsaved(&f2.win, &u, &host, Rc::new(move || {
                    if u2.certificate {
                        f3.cert_pin.replace(u2.fingerprint.clone());
                    } else if !u2.changed {
                        f3.host_key.replace(u2.fingerprint.clone());
                    }
                    f3.update();
                    run_test(&f3, f3.build_server());
                }));
            }
            Err(e) => result_card(&f2, false, &e.msg),
        }
    });
}

fn result_card(fm: &F, ok: bool, text: &str) {
    clear(&fm.result);
    fm.result.set_css_classes(&["ctrl-card", if ok { "result-ok" } else { "result-failed" }]);
    let row = hbox(12);
    row.append(&icon(if ok { "object-select-symbolic" } else { "dialog-error-symbolic" }, 20, &[if ok { "accent-icon" } else { "error" }]));
    let l = label(text, &[]);
    l.set_hexpand(true);
    l.set_selectable(true);
    row.append(&l);
    fm.result.append(&row);
    fm.result.set_visible(true);
    // It opens under the button, mostly below the screen: bring it into view once it has its size.
    let r = fm.result.clone();
    gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(60), move || {
        if let Some(vp) = r.ancestor(gtk::Viewport::static_type()).and_downcast::<gtk::Viewport>() {
            vp.scroll_to(&r, None);
        }
    });
}

fn pick_from(fm: &F, title: &str, options: Vec<String>, on: impl Fn(String) + 'static) {
    choice_sheet(fm.win.widget(), title, options.iter().map(|o| (o.clone(), o.clone())).collect(), None, on);
}

/// "Save"; its sign with large text, where the word left the title three letters a line.
fn save_button() -> gtk::Button {
    let b = gtk::Button::builder().css_classes(["pill-button"]).valign(gtk::Align::Center).build();
    if gtk::Settings::default().is_some_and(|s| s.gtk_xft_dpi() > 135_000) {
        b.set_icon_name("object-select-symbolic");
        b.set_tooltip_text(Some(t("Save")));
        b.update_property(&[gtk::accessible::Property::Label(t("Save"))]);
    } else {
        b.set_label(t("Save"));
    }
    b
}

/// Opens the page; [id] None adds a new network location.
pub fn open(win: &Window, id: Option<&str>) {
    let existing = id.and_then(servers::get);
    let base = existing.clone().unwrap_or_else(|| NetServer { type_: Proto::Smb, path: String::new(), ..Default::default() });
    let b = base.clone();
    let mk_toggle = |label_: &str| gtk::ToggleButton::builder().label(label_).css_classes(["chip-toggle"]).build();
    let fm: F = Rc::new(Form {
        win: win.clone(),
        existing: existing.is_some(),
        page: RefCell::new(None),
        type_: Cell::new(b.type_),
        type_buttons: RefCell::new(vec![]),
        type_hint: hint(""),
        host: entry_row(t("Server address"), &b.host),
        find_btn: gtk::Button::builder().icon_name("system-search-symbolic").tooltip_text(t("Find NFS servers")).css_classes(["flat"]).valign(gtk::Align::Center).build(),
        port: entry_row(t("Port"), &if b.port > 0 { b.port.to_string() } else { String::new() }),
        path: entry_row(t("Path"), &b.path),
        exports_btn: gtk::Button::builder().icon_name("folder-open-symbolic").tooltip_text(t("List the server's exports")).css_classes(["flat"]).valign(gtk::Align::Center).build(),
        path_hint: hint(""),
        sec_group: group(None, None),
        secure: adw::SwitchRow::builder().title(t("Use HTTPS")).active(b.secure).build(),
        insecure: adw::SwitchRow::builder().title(t("Accept self-signed certificates")).subtitle(t("For your own server with a certificate it made itself. You'll be asked to check its fingerprint once.")).active(b.insecure_tls).build(),
        cert_row: adw::ActionRow::builder().title(t("Trusted certificate (SHA-256)")).subtitle_lines(0).css_classes(["mono-sub"]).build(),
        cert_pin: RefCell::new(b.cert_pin.clone()),
        smb_note: adw::ActionRow::builder().title(t("Signing and encryption")).subtitle(t("Agreed between this phone's SMB client (Samba) and the server. FilesCtrl can't require them for a single server.")).subtitle_lines(0).build(),
        smb_missing: adw::ActionRow::builder().title(t("Windows shares need an extra package")).subtitle(t("Install gvfs-smb to connect to SMB servers: sudo apk add gvfs-smb")).subtitle_lines(0).css_classes(["warning-row"]).build(),
        smb_signing: b.smb_signing,
        smb_encrypt: b.smb_encrypt,
        nfs_group: group(Some(t("NFS version")), Some(t("NFS trusts the IDs the client sends. Use the uid/gid that owns your files on the server (often 1000 on Linux, 1026+ on Synology). 0 only works if the export has no_root_squash."))),
        version: Cell::new(b.version),
        version_buttons: RefCell::new(vec![]),
        uid: entry_row(t("User ID (uid)"), &b.uid.to_string()),
        gid: entry_row(t("Group ID (gid)"), &b.gid.to_string()),
        login_group: group(None, Some(t("Saved encrypted on this phone."))),
        guest: adw::SwitchRow::builder().title(t("Guest")).active(b.guest).build(),
        username: entry_row(t("Username"), &b.username),
        password: {
            let r = adw::PasswordEntryRow::builder().title(t("Password")).text(&b.password).build();
            crate::ui::hint::fits(&r);
            r
        },
        key_row: adw::ActionRow::builder().title(t("No private key")).build(),
        key_remove: gtk::Button::builder().label(t("Remove")).css_classes(["flat"]).valign(gtk::Align::Center).build(),
        key_choose: gtk::Button::builder().label(t("Choose")).css_classes(["outline-button", "small"]).valign(gtk::Align::Center).build(),
        private_key: RefCell::new(b.private_key.clone()),
        jump_row: adw::ActionRow::builder().title(t("Jump host")).build(),
        jump_id: RefCell::new(b.jump_id.clone()),
        jump_hint: hint(t("Reach this server through another saved SFTP server, like ssh -J. That server uses its own login and its own confirmed host key.")),
        host_key_row: adw::ActionRow::builder().title(t("Trusted host key")).subtitle_lines(0).css_classes(["mono-sub"]).build(),
        host_key: RefCell::new(b.host_key.clone()),
        read_only: adw::SwitchRow::builder().title(t("Read-only")).subtitle(t("Never change anything on this server")).active(b.read_only).build(),
        name: entry_row(t("Name (optional)"), &b.name),
        domain: entry_row(&format!("{} ({})", t("Domain / workgroup"), t("usually empty")), &b.domain),
        mount_port: entry_row(&format!("{} ({})", t("Mount port (v3)"), t("auto")), &if b.mount_port > 0 { b.mount_port.to_string() } else { String::new() }),
        mount_hint: adw::ActionRow::builder().subtitle(t("Set the port above and this one for servers without rpcbind/portmap.")).subtitle_lines(0).build(),
        timeout: entry_row(&format!("{}, 2–120", t("Timeout (seconds)")), &b.timeout_sec.to_string()),
        http_ok_host: RefCell::new(b.http_accepted_host.clone()),
        test_btn: gtk::Button::builder().label(t("Test connection")).css_classes(["accent-button"]).build(),
        result: vbox(0),
        save_btn: save_button(),
        quiet: Cell::new(false),
        base,
    });
    fm.result.set_visible(false);
    let col = column();

    // ----- Type -----
    col.append(&ctrl_label(t("Type")));
    let chips = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).column_spacing(8).row_spacing(8).max_children_per_line(5).homogeneous(false).build();
    for p in PROTOS {
        let tb = mk_toggle(&p.label().to_uppercase());
        let content = adw::ButtonContent::builder().icon_name(p.icon()).label(p.label().to_uppercase()).build();
        tb.set_child(Some(&content));
        let f2 = Rc::downgrade(&fm);
        tb.connect_toggled(move |b| {
            let Some(fm) = f2.upgrade() else { return };
            if fm.quiet.get() {
                return;
            }
            if b.is_active() {
                fm.type_.set(p);
                // A new WebDAV server uses HTTPS unless turned off; FTP stays plain unless FTPS is chosen.
                if !fm.existing {
                    fm.set_switch(&fm.secure, p == Proto::WebDav);
                }
                fm.normalize_address(false);
                clear(&fm.result);
                fm.result.set_visible(false);
            }
            fm.update();
        });
        chips.append(&tb);
        fm.type_buttons.borrow_mut().push((p, tb));
    }
    col.append(&chips);
    col.append(&fm.type_hint);

    // ----- Address and folder -----
    let g = group(None, None);
    fm.host.set_input_purpose(gtk::InputPurpose::Url);
    fm.host.add_suffix(&fm.find_btn);
    g.add(&fm.host);
    fm.port.set_input_purpose(gtk::InputPurpose::Digits);
    g.add(&fm.port);
    fm.path.add_suffix(&fm.exports_btn);
    g.add(&fm.path);
    col.append(&g);
    col.append(&fm.path_hint);
    let w = Rc::downgrade(&fm);
    fm.host.connect_changed(move |_| {
        if let Some(fm) = w.upgrade() {
            fm.update();
        }
    });
    // Taken apart as soon as the field is left, so that it can be looked at before it is used.
    let left = gtk::EventControllerFocus::new();
    let w = Rc::downgrade(&fm);
    left.connect_leave(move |_| {
        let w = w.clone();
        glib::idle_add_local_once(move || {
            if let Some(fm) = w.upgrade() {
                fm.normalize_address(false);
            }
        });
    });
    fm.host.add_controller(left);
    let w = Rc::downgrade(&fm);
    fm.find_btn.connect_clicked(move |b| {
        let Some(fm) = w.upgrade() else { return };
        b.set_sensitive(false);
        let (fm2, b2) = (fm.clone(), b.clone());
        rt::spawn_local(async move {
            let found = rt::thread(crate::fs::nfs::find_servers).await;
            b2.set_sensitive(true);
            if found.is_empty() {
                fm2.message(t("No NFS servers answered on this network. Type the address instead."));
            } else {
                let f3 = fm2.clone();
                pick_from(&fm2, t("Find NFS servers"), found, move |a| f3.host.set_text(&a));
            }
        });
    });
    let w = Rc::downgrade(&fm);
    fm.exports_btn.connect_clicked(move |b| {
        let Some(fm) = w.upgrade() else { return };
        fm.normalize_address(true);
        let host = fm.host.text().trim().to_string();
        if host.is_empty() {
            return;
        }
        b.set_sensitive(false);
        let (fm2, b2) = (fm.clone(), b.clone());
        rt::spawn_local(async move {
            let ex = rt::thread(move || crate::fs::nfs::list_exports(&host, 5)).await.unwrap_or_default();
            b2.set_sensitive(true);
            if ex.is_empty() {
                fm2.message(t("Couldn't list exports. The server may be NFSv4-only or block the mount service; type the path instead."));
            } else {
                let f3 = fm2.clone();
                pick_from(&fm2, t("List the server's exports"), ex, move |e| {
                    f3.path.set_text(&e);
                    if f3.name.text().trim().is_empty() {
                        f3.name.set_text(e.trim_end_matches('/').rsplit('/').next().unwrap_or(""));
                    }
                });
            }
        });
    });

    // ----- Security -----
    fm.sec_group.add(&fm.secure);
    fm.sec_group.add(&fm.insecure);
    let forget_cert = gtk::Button::builder().label(t("Forget")).css_classes(["flat"]).valign(gtk::Align::Center).build();
    fm.cert_row.add_suffix(&forget_cert);
    fm.sec_group.add(&fm.cert_row);
    fm.sec_group.add(&fm.smb_note);
    fm.sec_group.add(&fm.smb_missing);
    col.append(&fm.sec_group);
    let w = Rc::downgrade(&fm);
    forget_cert.connect_clicked(move |_| {
        if let Some(fm) = w.upgrade() {
            fm.cert_pin.replace(String::new());
            fm.update();
        }
    });
    let w = Rc::downgrade(&fm);
    fm.secure.connect_active_notify(move |s| {
        let Some(fm) = w.upgrade() else { return };
        if fm.quiet.get() {
            return;
        }
        let host = fm.host.text().trim().to_string();
        // WebDAV: turning HTTPS off asks once for this address.
        if !s.is_active() && fm.type_.get() == Proto::WebDav && !host.is_empty() && !fm.http_ok_host.borrow().trim().eq_ignore_ascii_case(&host) {
            fm.set_switch(s, true);
            let (f2, f3) = (fm.clone(), fm.clone());
            ask_http(&fm, Rc::new(move || {
                f2.http_ok_host.replace(f2.host.text().trim().to_string());
                f2.set_switch(&f2.secure, false);
                f2.update();
            }), Some(Rc::new(move || f3.update())));
            return;
        }
        clear(&fm.result);
        fm.result.set_visible(false);
        fm.update();
    });
    for sw in [&fm.insecure, &fm.guest] {
        let w = Rc::downgrade(&fm);
        sw.connect_active_notify(move |_| {
            if let Some(fm) = w.upgrade() {
                fm.update();
            }
        });
    }

    // ----- NFS -----
    let vrow = adw::ActionRow::builder().title(t("NFS version")).subtitle(t("Auto tries NFSv3 first, then NFSv4.")).subtitle_lines(0).build();
    // Under the text, not beside it: with large text four buttons leave the title no room.
    let versions = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).column_spacing(8).row_spacing(8).max_children_per_line(4).homogeneous(false).margin_start(8).margin_end(8).margin_top(8).margin_bottom(8).build();
    for (v, l) in [(0u32, t("Auto")), (3, "v3"), (4, "v4.0"), (42, "v4.2")] {
        let tb = mk_toggle(l);
        let w = Rc::downgrade(&fm);
        tb.connect_toggled(move |b| {
            let Some(fm) = w.upgrade() else { return };
            if fm.quiet.get() {
                return;
            }
            if b.is_active() {
                fm.version.set(v);
            }
            fm.update();
        });
        versions.append(&tb);
        fm.version_buttons.borrow_mut().push((v, tb));
    }
    fm.nfs_group.add(&vrow);
    fm.nfs_group.add(&adw::PreferencesRow::builder().activatable(false).focusable(false).child(&versions).build());
    digits(&fm.uid, 10);
    digits(&fm.gid, 10);
    fm.nfs_group.add(&fm.uid);
    fm.nfs_group.add(&fm.gid);
    col.append(&fm.nfs_group);
    for r in [&fm.uid, &fm.gid, &fm.username, &fm.port, &fm.mount_port, &fm.timeout] {
        let w = Rc::downgrade(&fm);
        r.connect_changed(move |_| {
            if let Some(fm) = w.upgrade() {
                fm.update();
            }
        });
    }

    // ----- Sign-in -----
    fm.login_group.add(&fm.guest);
    fm.login_group.add(&fm.username);
    fm.login_group.add(&fm.password);
    fm.key_row.add_prefix(&icon("dialog-password-symbolic", 16, &["dim-label"]));
    // (Under each other when they don't fit beside the text: with large text the page was wider than the screen.)
    let key_btns = adw::WrapBox::builder().child_spacing(6).line_spacing(6).align(1.0).valign(gtk::Align::Center).build();
    key_btns.append(&fm.key_remove);
    key_btns.append(&fm.key_choose);
    fm.key_row.add_suffix(&key_btns);
    fm.login_group.add(&fm.key_row);
    fm.jump_row.add_prefix(&icon("network-transmit-receive-symbolic", 16, &["dim-label"]));
    let jump_btn = gtk::Button::builder().label(t("Choose")).css_classes(["outline-button", "small"]).valign(gtk::Align::Center).build();
    fm.jump_row.add_suffix(&jump_btn);
    fm.login_group.add(&fm.jump_row);
    let forget_key = gtk::Button::builder().label(t("Forget")).css_classes(["flat"]).valign(gtk::Align::Center).build();
    fm.host_key_row.add_suffix(&forget_key);
    fm.login_group.add(&fm.host_key_row);
    col.append(&fm.login_group);
    col.append(&fm.jump_hint);
    let w = Rc::downgrade(&fm);
    fm.key_remove.connect_clicked(move |_| {
        if let Some(fm) = w.upgrade() {
            fm.private_key.replace(String::new());
            fm.update();
        }
    });
    let w = Rc::downgrade(&fm);
    fm.key_choose.connect_clicked(move |_| {
        let Some(fm) = w.upgrade() else { return };
        crate::data::lock::expect_return();
        let d = gtk::FileDialog::builder().modal(true).title(t("Choose key")).build();
        if let Some(h) = std::env::var_os("HOME") {
            let ssh = std::path::Path::new(&h).join(".ssh");
            if ssh.is_dir() {
                d.set_initial_folder(Some(&gio::File::for_path(ssh)));
            }
        }
        let fm2 = fm.clone();
        d.open(Some(fm.win.widget()), gio::Cancellable::NONE, move |r| {
            let Ok(file) = r else { return };
            // Key files are a few KB; never read a huge file picked by mistake.
            let read = (|| -> Result<Vec<u8>, String> {
                let s = file.read(gio::Cancellable::NONE).map_err(|e| e.message().to_string())?;
                let mut out = vec![];
                loop {
                    let b = s.read_bytes(8192, gio::Cancellable::NONE).map_err(|e| e.message().to_string())?;
                    if b.is_empty() || out.len() as u64 > MAX_KEY_BYTES {
                        break;
                    }
                    out.extend_from_slice(&b);
                }
                Ok(out)
            })();
            match read {
                Ok(bytes) => {
                    let text = String::from_utf8_lossy(&bytes).to_string();
                    if bytes.len() as u64 > MAX_KEY_BYTES || !text.contains("PRIVATE KEY") {
                        fm2.message(t("That doesn't look like a private key file."));
                    } else {
                        fm2.private_key.replace(text);
                        fm2.update();
                    }
                }
                Err(e) => fm2.message(&f("Couldn't read the key: {error}", &[("error", &crate::plain::cause(&e.to_string()))])),
            }
        });
    });
    let w = Rc::downgrade(&fm);
    jump_btn.connect_clicked(move |_| {
        let Some(fm) = w.upgrade() else { return };
        let mut options = vec![(String::new(), t("None: connect directly").to_string())];
        for s in servers::jump_candidates(&fm.base.id) {
            options.push((s.id.clone(), format!("{} ({})", s.title(), s.host)));
        }
        let sel = fm.jump_id.borrow().clone();
        let fm2 = fm.clone();
        let foot = t("Only saved SFTP servers that connect directly can be a jump host. Open a server once first, so its host key is confirmed.");
        choice_sheet_foot(fm.win.widget(), t("Jump host"), options, Some(sel), Some(foot), move |id| {
            fm2.jump_id.replace(id);
            fm2.update();
        });
    });
    let w = Rc::downgrade(&fm);
    forget_key.connect_clicked(move |_| {
        if let Some(fm) = w.upgrade() {
            fm.host_key.replace(String::new());
            fm.update();
        }
    });

    // ----- Other -----
    let g = group(None, None);
    g.add(&fm.read_only);
    g.add(&fm.name);
    col.append(&g);
    let adv = adw::ExpanderRow::builder().title(t("Advanced")).expanded(b.mount_port > 0 || b.timeout_sec != 10 || !b.domain.trim().is_empty()).build();
    adv.add_row(&fm.domain);
    fm.mount_port.set_input_purpose(gtk::InputPurpose::Digits);
    adv.add_row(&fm.mount_port);
    adv.add_row(&fm.mount_hint);
    fm.timeout.set_input_purpose(gtk::InputPurpose::Digits);
    adv.add_row(&fm.timeout);
    let g = group(None, None);
    g.add(&adv);
    col.append(&g);
    fm.test_btn.set_margin_top(4);
    col.append(&fm.test_btn);
    col.append(&fm.result);
    let w = Rc::downgrade(&fm);
    fm.test_btn.connect_clicked(move |_| {
        if let Some(fm) = w.upgrade() {
            let f2 = fm.clone();
            with_http_ok(&fm, Rc::new(move |s| run_test(&f2, s)));
        }
    });

    // ----- Header -----
    let title = match &existing {
        None => t("Add network").to_string(),
        Some(e) => f("Edit {name}", &[("name", &e.type_.label())]),
    };
    let hb = BackBar::new(&title, None, None);
    if let Some(ex) = existing.clone() {
        let rm = gtk::Button::builder().icon_name("user-trash-symbolic").tooltip_text(t("Remove")).css_classes(["flat", "destructive-icon"]).build();
        let w = Rc::downgrade(&fm);
        rm.connect_clicked(move |_| {
            let Some(fm) = w.upgrade() else { return };
            let (id, fm2) = (ex.id.clone(), fm.clone());
            confirm(fm.win.widget(), &f("Remove {name}?", &[("name", &ex.title())]), t("This only forgets the server in FilesCtrl. Nothing on the server is deleted."), t("Remove"), true, move || {
                if let Err(e) = servers::remove(&id) {
                    fm2.win.toast(format!("{} {e}", t("This couldn't be saved. Is this phone's storage full?")).trim_end());
                    return;
                }
                crate::data::bookmarks::remove_server(&id);
                close(&fm2);
            });
        });
        hb.pack_end(&rm);
    }
    hb.pack_end(&fm.save_btn);
    let w = Rc::downgrade(&fm);
    fm.save_btn.connect_clicked(move |_| {
        let Some(fm) = w.upgrade() else { return };
        let f2 = fm.clone();
        with_http_ok(&fm, Rc::new(move |s| {
            let f3 = f2.clone();
            rt::spawn_local(async move {
                let s2 = s.clone();
                match rt::thread(move || servers::save(&s2)).await {
                    Ok(()) => close(&f3),
                    Err(e) => f3.message(if e.is_empty() { t("Couldn't save the server") } else { &e }),
                }
            });
        }));
    });
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&hb.hb);
    tv.set_content(Some(&scrolled(&col)));
    let page = adw::NavigationPage::builder().title(title).child(&tv).build();
    fm.page.replace(Some(page.clone()));
    fm.update();
    // Keeps the form alive as long as the page.
    let keep = RefCell::new(Some(fm.clone()));
    page.connect_hidden(move |p| {
        if p.parent().is_none() {
            keep.borrow_mut().take();
        }
    });
    win.push(&page);
}

fn close(fm: &F) {
    let nav = fm.win.nav().clone();
    if let Some(p) = fm.page.borrow().clone() {
        if nav.visible_page().as_ref() == Some(&p) {
            nav.pop();
        } else {
            nav.remove(&p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(raw: &str, ty: Proto) -> Address {
        split_address(raw, ty).unwrap()
    }

    #[test]
    fn an_address_written_as_a_url() {
        let a = |host: &str, port: u32, path: &str, user: &str, secure: Option<bool>| Address { same_kind: true, host: host.into(), port, path: path.into(), user: user.into(), password: String::new(), secure };
        assert_eq!(split(" https://nas.local/dav/ ", Proto::WebDav), a("nas.local", 0, "/dav", "", Some(true)));
        assert_eq!(split("HTTP://nas:8080/", Proto::WebDav), a("nas", 8080, "", "", Some(false)));
        assert_eq!(split("sftp://alex@nas:2222/home/alex", Proto::Sftp), a("nas", 2222, "/home/alex", "alex", None));
        assert_eq!(split("smb://nas/photos/2026", Proto::Smb), a("nas", 0, "photos/2026", "", None));
        assert_eq!(split("\\\\nas\\photos", Proto::Smb), a("nas", 0, "photos", "", None));
        assert_eq!(split("ftps://nas", Proto::Ftp), a("nas", 0, "", "", Some(true)));
        assert_eq!(split("nfs://192.0.2.5/mnt/tank", Proto::Nfs), a("192.0.2.5", 0, "/mnt/tank", "", None));
        assert_eq!(split("sftp://[2001:db8::5]:22", Proto::Sftp), a("2001:db8::5", 22, "", "", None));
        let b = split("ftp://alex:p%3Aw@nas", Proto::Ftp);
        assert_eq!((b.user.as_str(), b.password.as_str(), b.secure), ("alex", "p:w", None));
    }

    #[test]
    fn an_address_of_another_kind_gives_its_host_only() {
        for ty in [Proto::Smb, Proto::Sftp, Proto::Nfs, Proto::Ftp] {
            assert_eq!(split("https://alex@nas.local:5001/webman", ty), Address { host: "nas.local".into(), ..Default::default() });
        }
        assert_eq!(split("afp://nas/x", Proto::Smb).host, "nas");
    }

    #[test]
    fn a_plain_address_stays() {
        for raw in ["nas", "nas.local", "192.0.2.5", "2001:db8::5", "", "https://", "://x"] {
            assert_eq!(split_address(raw, Proto::WebDav), None, "{raw}");
        }
    }
}
