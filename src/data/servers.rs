// SPDX-License-Identifier: GPL-3.0-only
//! Saved network locations (Servers.kt). The list is sealed at rest with the data key; passwords and
//! private keys are also encrypted one by one with the credentials key in the keyring and, while the
//! app lock is on, with the lock's key too, so they can't be read while FilesCtrl is locked.

use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::intact::{self, State};
use crate::data::{keys, paths, sealed};
use crate::i18n::t;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "UPPERCASE")]
pub enum Proto {
    #[default]
    Nfs,
    Smb,
    Sftp,
    Ftp,
    #[serde(rename = "WEBDAV")]
    WebDav,
}

pub const PROTOS: [Proto; 5] = [Proto::Nfs, Proto::Smb, Proto::Sftp, Proto::Ftp, Proto::WebDav];

impl Proto {
    pub fn label(self) -> &'static str {
        match self {
            Proto::Nfs => "NFS",
            Proto::Smb => "SMB",
            Proto::Sftp => "SFTP",
            Proto::Ftp => "FTP",
            Proto::WebDav => "WebDAV",
        }
    }
    pub fn default_port(self, secure: bool) -> u16 {
        match self {
            Proto::Nfs => 0,
            Proto::Smb => 445,
            Proto::Sftp => 22,
            Proto::Ftp => 21,
            Proto::WebDav => {
                if secure {
                    443
                } else {
                    80
                }
            }
        }
    }
    pub fn hint(self) -> &'static str {
        match self {
            Proto::Nfs => t("Linux servers and NAS boxes (NFSv3 / v4)."),
            Proto::Smb => t("Windows shares, Samba and most NAS boxes (SMB 2/3)."),
            Proto::Sftp => t("Files over SSH, on any machine running an SSH server."),
            Proto::Ftp => t("FTP servers, optionally encrypted with TLS (FTPS)."),
            Proto::WebDav => t("Nextcloud, ownCloud and other WebDAV servers."),
        }
    }
    pub fn icon(self) -> &'static str {
        match self {
            Proto::Nfs => "network-server-symbolic",
            Proto::Smb => "network-workgroup-symbolic",
            Proto::Sftp => "utilities-terminal-symbolic",
            Proto::Ftp => "network-transmit-receive-symbolic",
            Proto::WebDav => "weather-overcast-symbolic",
        }
    }
}

/// A saved network location; which fields matter depends on [type_]. The JSON names are the
/// Android app's, so backups move between the two.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NetServer {
    pub id: String,
    #[serde(rename = "type")]
    pub type_: Proto,
    pub name: String,
    pub host: String,
    /// 0 = the protocol's default. NFS: the NFS port (0 = portmapper / 2049).
    pub port: u16,
    /// NFS: export path. SMB: "share" or "share/folder" (empty = list shares). Others: start folder.
    pub path: String,
    pub username: String,
    /// In memory: the password (SFTP with a key: its passphrase). On disk: encrypted.
    pub password: String,
    pub domain: String,
    /// SFTP: private key text (OpenSSH/PEM). On disk: encrypted.
    pub private_key: String,
    /// SFTP: the confirmed host key's fingerprint ("SHA256:…").
    pub host_key: String,
    /// FTPS / WebDAV over HTTPS with [insecure_tls]: SHA-256 of the certificate the user accepted.
    pub cert_pin: String,
    pub smb_signing: bool,
    pub smb_encrypt: bool,
    pub guest: bool,
    /// FTP: FTPS (explicit TLS). WebDAV: HTTPS.
    pub secure: bool,
    pub insecure_tls: bool,
    /// WebDAV over plain HTTP: the address the user accepted the warning for.
    pub http_accepted_host: String,
    pub read_only: bool,
    pub timeout_sec: u32,
    /// NFS: 0 = auto (v3, then v4), 3, 4 or 42.
    pub version: u32,
    pub uid: u32,
    pub gid: u32,
    pub mount_port: u16,
    /// SFTP: another saved SFTP server to connect through ("" = direct).
    pub jump_id: String,
}

impl Default for NetServer {
    fn default() -> Self {
        NetServer {
            id: new_id(),
            type_: Proto::Nfs,
            name: String::new(),
            host: String::new(),
            port: 0,
            path: String::new(),
            username: String::new(),
            password: String::new(),
            domain: String::new(),
            private_key: String::new(),
            host_key: String::new(),
            cert_pin: String::new(),
            smb_signing: true,
            smb_encrypt: false,
            guest: false,
            secure: false,
            insecure_tls: false,
            http_accepted_host: String::new(),
            read_only: false,
            timeout_sec: 10,
            version: 0,
            uid: 1000,
            gid: 1000,
            mount_port: 0,
            jump_id: String::new(),
        }
    }
}

pub fn new_id() -> String {
    use rand::Rng;
    let mut r = rand::thread_rng();
    (0..8).map(|_| char::from_digit(r.gen_range(0..16), 16).unwrap()).collect()
}

impl NetServer {
    pub fn title(&self) -> String {
        if self.name.trim().is_empty() { self.host.clone() } else { self.name.clone() }
    }
    pub fn effective_port(&self) -> u16 {
        if self.port > 0 { self.port } else { self.type_.default_port(self.secure) }
    }
    /// WebDAV over plain HTTP.
    pub fn is_plain_http(&self) -> bool {
        self.type_ == Proto::WebDav && !self.secure
    }
    /// FTP without TLS.
    pub fn is_plain_ftp(&self) -> bool {
        self.type_ == Proto::Ftp && !self.secure
    }
    /// The user confirmed the unencrypted connection (HTTP or FTP) to this address in the form.
    pub fn plain_accepted(&self) -> bool {
        (self.is_plain_http() || self.is_plain_ftp()) && !self.http_accepted_host.trim().is_empty() && self.http_accepted_host.trim().eq_ignore_ascii_case(self.host.trim())
    }
    pub fn http_accepted(&self) -> bool {
        self.is_plain_http() && !self.http_accepted_host.trim().is_empty() && self.http_accepted_host.trim().eq_ignore_ascii_case(self.host.trim())
    }
    pub fn scheme(&self) -> &'static str {
        match self.type_ {
            Proto::Nfs => "nfs",
            Proto::Smb => "smb",
            Proto::Sftp => "sftp",
            Proto::Ftp => {
                if self.secure {
                    "ftps"
                } else {
                    "ftp"
                }
            }
            Proto::WebDav => {
                if self.secure {
                    "davs"
                } else {
                    "dav"
                }
            }
        }
    }
    /// e.g. smb://nas/media/x, for showing and "Copy path".
    pub fn url(&self, inner: &str) -> String {
        let base = format!("/{}", self.path.trim_matches('/'));
        let full = format!("{}/{}", base.trim_end_matches('/'), inner.trim_start_matches('/'));
        let full = full.trim_end_matches('/');
        let full = if full.is_empty() { "/" } else { full };
        let default = self.port == 0 || self.port == self.type_.default_port(self.secure);
        let host = if self.host.contains(':') && !self.host.starts_with('[') { format!("[{}]", self.host) } else { self.host.clone() };
        format!("{}://{}{}{}", self.scheme(), host, if default { String::new() } else { format!(":{}", self.port) }, full)
    }
    /// Same protocol, address, port, folder and user (backups don't add a server twice).
    pub fn same_as(&self, o: &NetServer) -> bool {
        self.type_ == o.type_ && self.host.trim().eq_ignore_ascii_case(o.host.trim()) && self.effective_port() == o.effective_port() && self.path.trim_matches('/') == o.path.trim_matches('/') && self.username == o.username
    }
    /// Without secrets, trusted keys, certificates or accepted plain HTTP (backups).
    pub fn cleaned(&self) -> NetServer {
        NetServer { password: String::new(), private_key: String::new(), host_key: String::new(), cert_pin: String::new(), http_accepted_host: String::new(), ..self.clone() }
    }
}

// ---------- Secrets ----------

const LOCKED_PREFIX: &str = "L1:";

/// Encrypts a password or key for the disk: with the credentials key, and the lock's key while
/// the app lock is on.
pub fn encrypt_secret(plain: &str) -> Result<String, String> {
    if plain.is_empty() {
        return Ok(String::new());
    }
    let cred = keys::encrypt_secret(plain).map_err(|e| e.to_string())?;
    if crate::data::lock::enabled() {
        let Some(k) = crate::data::lock::key() else { return Err(t("FilesCtrl is locked. Unlock it to save passwords.").into()) };
        return Ok(format!("{LOCKED_PREFIX}{}", keys::b64(&keys::seal(&k, cred.as_bytes()))));
    }
    Ok(cred)
}

/// The secret; None while it can't be opened (locked, or the key is gone).
pub fn decrypt_secret(enc: &str) -> Option<String> {
    if enc.is_empty() {
        return Some(String::new());
    }
    let cred = match enc.strip_prefix(LOCKED_PREFIX) {
        Some(body) => {
            let k = crate::data::lock::key()?;
            String::from_utf8(keys::open(&k, &keys::unb64(body)?)?).ok()?
        }
        None => enc.to_string(),
    };
    keys::decrypt_secret(&cred).ok().flatten().filter(|p| !p.is_empty())
}

// ---------- The store ----------

#[derive(Default)]
struct Store {
    /// As on disk: secrets encrypted.
    list: Vec<NetServer>,
    loaded: bool,
    /// The sealed list can't be opened: shown as such, never written over.
    unreadable: bool,
}

static STORE: Mutex<Store> = Mutex::new(Store { list: vec![], loaded: false, unreadable: false });

pub fn path() -> std::path::PathBuf {
    paths::files_dir().join("servers.json")
}

#[derive(Serialize, Deserialize, Default)]
struct Disk {
    list: Vec<NetServer>,
}

fn ensure(s: &mut Store) {
    if s.loaded {
        return;
    }
    s.loaded = true;
    let text = match intact::bytes(&path()) {
        Ok(Some(b)) => String::from_utf8_lossy(&b).into_owned(),
        Ok(None) => return,
        Err(_) => {
            s.unreadable = true;
            return;
        }
    };
    match sealed::open(text.trim()) {
        Some(plain) => {
            // What can't be read costs only itself, and a copy of the whole file is kept.
            let (d, state) = intact::parse::<Disk>(&path(), plain.as_bytes());
            s.list = d.list;
            s.unreadable = state == State::Untouchable;
        }
        None => s.unreadable = true,
    }
}

fn persist(s: &Store) -> Result<(), String> {
    if s.unreadable {
        return Err(t("Your saved servers can't be opened right now, so nothing can be saved next to them. Go to Places and tap Try again first.").into());
    }
    let json = serde_json::to_string(&Disk { list: s.list.clone() }).unwrap_or_default();
    let old = std::fs::read_to_string(path()).unwrap_or_default();
    let Some(text) = sealed::seal(&json, &old) else { return Err(t("This phone's keyring isn't answering, so this can't be saved now. Try again in a moment.").into()) };
    intact::write(&path(), text.as_bytes()).map_err(|_| t("This couldn't be saved. Is this phone's storage full?").to_string())
}

/// The file is sealed when it's still ordinary text (the data key is there). False: that couldn't be written.
pub fn seal_ordinary() -> bool {
    let mut s = STORE.lock().unwrap();
    if !std::fs::read_to_string(path()).is_ok_and(|t| sealed::ordinary(&t)) {
        return true;
    }
    ensure(&mut s);
    s.unreadable || persist(&s).is_ok()
}

fn opened(s: &NetServer) -> NetServer {
    NetServer { password: decrypt_secret(&s.password).unwrap_or_default(), private_key: decrypt_secret(&s.private_key).unwrap_or_default(), ..s.clone() }
}

/// Without decrypting anything (lists, titles).
pub fn all_plain() -> Vec<NetServer> {
    let mut s = STORE.lock().unwrap();
    ensure(&mut s);
    s.list.iter().map(|x| x.cleaned_keep_trust()).collect()
}

impl NetServer {
    fn cleaned_keep_trust(&self) -> NetServer {
        NetServer { password: String::new(), private_key: String::new(), ..self.clone() }
    }
}

pub fn get(id: &str) -> Option<NetServer> {
    // (Its passwords are opened after the list is let go: the keyring may be asking for its password meanwhile, and the
    // window, which needs the list for a title, stood still until that was answered.)
    saved(id).as_ref().map(opened)
}

/// As it is on the disk, its secrets still encrypted.
fn saved(id: &str) -> Option<NetServer> {
    let mut s = STORE.lock().unwrap();
    ensure(&mut s);
    s.list.iter().find(|x| x.id == id).cloned()
}

pub fn get_plain(id: &str) -> Option<NetServer> {
    let mut s = STORE.lock().unwrap();
    ensure(&mut s);
    s.list.iter().find(|x| x.id == id).map(|x| x.cleaned_keep_trust())
}

pub fn unreadable() -> bool {
    let mut s = STORE.lock().unwrap();
    ensure(&mut s);
    s.unreadable
}

/// Saves (adds or replaces) [server]; its secrets are encrypted here.
pub fn save(server: &NetServer) -> Result<(), String> {
    let password = encrypt_secret(&server.password)?;
    let private_key = encrypt_secret(&server.private_key)?;
    let disk = NetServer { password, private_key, ..server.clone() };
    // A saved secret that can't be read now showed as empty: it isn't replaced by that. (The keyring is asked before the
    // list is held. One that changed since then stays too.)
    let before = saved(&server.id);
    let unread = |now_empty: bool, enc: Option<&String>| now_empty && enc.is_some_and(|e| decrypt_secret(e).is_none());
    let keep_password = unread(disk.password.is_empty(), before.as_ref().map(|b| &b.password));
    let keep_key = unread(disk.private_key.is_empty(), before.as_ref().map(|b| &b.private_key));
    {
        let mut s = STORE.lock().unwrap();
        ensure(&mut s);
        if s.unreadable {
            return Err(t("Your saved servers can't be opened right now, so nothing can be saved next to them. Go to Places and tap Try again first.").into());
        }
        let old = s.list.iter().position(|x| x.id == server.id);
        match old {
            Some(i) => {
                let (was, mut disk) = (&s.list[i], disk);
                if disk.password.is_empty() && (keep_password || before.as_ref().is_none_or(|b| b.password != was.password)) {
                    disk.password = was.password.clone();
                }
                if disk.private_key.is_empty() && (keep_key || before.as_ref().is_none_or(|b| b.private_key != was.private_key)) {
                    disk.private_key = was.private_key.clone();
                }
                s.list[i] = disk;
            }
            None => s.list.push(disk),
        }
        persist(&s)?;
    }
    crate::fs::registry::server_changed(&server.id);
    crate::events::send(crate::events::Event::Servers);
    Ok(())
}

/// Changes only what [f] changes, keeping the saved secrets as they are (trusting a key, accepting HTTP).
pub fn patch(id: &str, f: impl FnOnce(&mut NetServer)) -> Result<(), String> {
    {
        let mut s = STORE.lock().unwrap();
        ensure(&mut s);
        let Some(x) = s.list.iter_mut().find(|x| x.id == id) else { return Err(t("That server no longer exists").into()) };
        let (pw, key) = (x.password.clone(), x.private_key.clone());
        f(x);
        x.password = pw;
        x.private_key = key;
        persist(&s)?;
    }
    crate::fs::registry::server_changed(id);
    crate::events::send(crate::events::Event::Servers);
    Ok(())
}

/// Deletes what was set aside of the list, by intact.rs and by [set_aside].
fn forget_copies() -> bool {
    super::kept_copies::delete(&path()) && super::kept_copies::starting(&paths::files_dir(), "servers.unreadable-")
}

/// Err: it couldn't be deleted from the disk, so it is still there (it would be back at the next start).
pub fn remove(id: &str) -> Result<(), String> {
    {
        let mut s = STORE.lock().unwrap();
        ensure(&mut s);
        let before = s.list.clone();
        // The last one goes: what was kept of a list that couldn't be read may hold sign-ins too.
        if !s.unreadable && s.list.len() == 1 && s.list[0].id == id && !forget_copies() {
            return Err(String::new());
        }
        s.list.retain(|x| x.id != id);
        // Servers that went through it connect directly again.
        for x in s.list.iter_mut() {
            if x.jump_id == id {
                x.jump_id.clear();
            }
        }
        if let Err(e) = persist(&s) {
            s.list = before;
            return Err(e);
        }
    }
    crate::fs::registry::server_changed(id);
    crate::events::send(crate::events::Event::Servers);
    Ok(())
}

/// Re-encrypts every secret from the lock's key [from] to [to] (None: without the lock). What can't
/// be opened stays as it is. False: it couldn't be saved.
pub fn rewrap(from: Option<[u8; 32]>, to: Option<[u8; 32]>) -> bool {
    let mut s = STORE.lock().unwrap();
    ensure(&mut s);
    for x in s.list.iter_mut() {
        x.password = rewrapped(&x.password, from, to);
        x.private_key = rewrapped(&x.private_key, from, to);
    }
    persist(&s).is_ok()
}

/// One at a time: turning the lock on or off with what it encrypts, and [seal_again].
pub static SEALING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// After an unlock, on a thread: what is saved without the lock's key is encrypted with it again (FilesCtrl ended while the lock was
/// being turned off, or that couldn't be written).
pub fn seal_again() {
    let _one = SEALING.blocking_lock();
    let Some(key) = crate::data::lock::key().filter(|_| crate::data::lock::enabled()) else { return };
    let left = {
        let mut s = STORE.lock().unwrap();
        ensure(&mut s);
        s.list.iter().any(|x| open(&x.password) || open(&x.private_key))
    };
    if left {
        rewrap(None, Some(key));
    }
    crate::data::vaultpw::rewrap(None, Some(key));
}

/// A secret that is saved without the lock's key.
fn open(enc: &str) -> bool {
    !enc.is_empty() && !enc.starts_with(LOCKED_PREFIX)
}

/// One secret for the lock's key [to]; as it was when [from] doesn't open it.
pub fn rewrapped(enc: &str, from: Option<[u8; 32]>, to: Option<[u8; 32]>) -> String {
    let cred = match enc.strip_prefix(LOCKED_PREFIX) {
        Some(body) => match from.and_then(|k| keys::open(&k, &keys::unb64(body)?)).and_then(|p| String::from_utf8(p).ok()) {
            Some(c) => c,
            None => return enc.to_string(),
        },
        None => enc.to_string(),
    };
    match to {
        Some(k) if !cred.is_empty() => format!("{LOCKED_PREFIX}{}", keys::b64(&keys::seal(&k, cred.as_bytes()))),
        _ => cred,
    }
}

/// A saved password or key of this server can't be read now (the keyring doesn't answer, or its key
/// is gone).
pub fn secret_unread(id: &str) -> bool {
    saved(id).is_some_and(|x| decrypt_secret(&x.password).is_none() || decrypt_secret(&x.private_key).is_none())
}

/// "Try again" on the unreadable card.
pub fn retry() {
    let mut s = STORE.lock().unwrap();
    s.loaded = false;
    s.unreadable = false;
    s.list.clear();
    ensure(&mut s);
    drop(s);
    crate::events::send(crate::events::Event::Servers);
}

/// Nothing is at [p] any more: what was there is kept aside as "<name>.unreadable-<time>.json". (Not to be seen is
/// not gone.)
pub fn set_aside(p: &std::path::Path) -> bool {
    let gone = |p: &std::path::Path| p.symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    let name = p.file_stem().and_then(|n| n.to_str()).unwrap_or("file");
    let mut n = paths::now_ms();
    let aside = loop {
        let a = p.with_file_name(format!("{name}.unreadable-{n}.json"));
        if a.symlink_metadata().is_err() {
            break a;
        }
        n += 1;
    };
    gone(p) || (std::fs::rename(p, aside).is_ok() && gone(p))
}

/// "Start without them": what can't be opened is kept aside, not deleted. False: that didn't work, and nothing has
/// changed.
pub fn start_empty() -> bool {
    let mut s = STORE.lock().unwrap();
    ensure(&mut s);
    // (What can be opened stays.)
    if !s.unreadable {
        return true;
    }
    if !set_aside(&path()) {
        return false;
    }
    s.list.clear();
    s.unreadable = false;
    s.loaded = true;
    drop(s);
    crate::events::send(crate::events::Event::Servers);
    true
}

/// Saved SFTP servers that may be a jump host for [for_id]: direct ones, with a confirmed host key.
pub fn jump_candidates(for_id: &str) -> Vec<NetServer> {
    all_plain().into_iter().filter(|s| s.type_ == Proto::Sftp && s.id != for_id && s.jump_id.is_empty() && !s.host_key.is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_cant_be_set_aside_isnt_taken_for_gone() {
        use std::os::unix::fs::PermissionsExt;
        unsafe extern "C" {
            fn setfsuid(uid: u32) -> i32;
        }
        // (Also refused when the tests run as root.)
        unsafe { setfsuid(65534) };
        let d = std::env::temp_dir().join(format!("filesctrl-aside-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("servers.json");
        assert!(set_aside(&p), "nothing there");
        std::fs::write(&p, b"x").unwrap();
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o500)).unwrap();
        assert!(!set_aside(&p));
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(p.exists() && set_aside(&p) && !p.exists());
        std::fs::write(&p, b"y").unwrap();
        assert!(set_aside(&p));
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 2, "both are kept");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_secret_takes_the_lock_key_once() {
        let (a, b) = ([7; 32], [8; 32]);
        let sealed = rewrapped("c1", None, Some(a));
        assert!(open("c1") && !open(&sealed) && !open(""));
        assert_eq!(rewrapped(&sealed, None, Some(a)), sealed, "one that has it stays as it is");
        assert_eq!(rewrapped(&sealed, Some(a), None), "c1");
        assert_eq!(rewrapped(&sealed, Some(b), None), sealed, "another key opens nothing, and nothing is lost");
        assert_eq!(rewrapped("", None, Some(a)), "");
    }

    #[test]
    fn urls_and_json() {
        let s = NetServer { type_: Proto::Smb, host: "nas".into(), path: "media".into(), ..Default::default() };
        assert_eq!(s.url("/x/y"), "smb://nas/media/x/y");
        let w = NetServer { type_: Proto::WebDav, host: "h".into(), secure: true, port: 8443, ..Default::default() };
        assert_eq!(w.url("/"), "davs://h:8443/");
        let j = serde_json::to_string(&w).unwrap();
        assert!(j.contains("\"type\":\"WEBDAV\"") && j.contains("\"insecureTls\""));
        let back: NetServer = serde_json::from_str(r#"{"id":"a","type":"SFTP","host":"x","jumpId":"b"}"#).unwrap();
        assert_eq!(back.type_, Proto::Sftp);
        assert!(back.smb_signing);
        assert_eq!(back.timeout_sec, 10);
    }
}
