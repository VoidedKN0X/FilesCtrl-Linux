// SPDX-License-Identifier: GPL-3.0-only
//! SMB, FTP/FTPS and WebDAV servers through GIO and gvfs (SmbVfs.kt, FtpVfs.kt, WebDavVfs.kt), and
//! drives gvfs mounts (phones and cameras over MTP). FilesCtrl mounts a server when it's first used,
//! answers gvfs' password question from the saved login, checks certificates itself first
//! ([super::tls]) and unmounts what it mounted when the connection closes.

use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use super::{ErrKind, FileEntry, FsError, R, Sink, Source, Space, Untrusted, Vfs, paths};
use crate::data::servers::{NetServer, Proto};
use crate::i18n::{f, t};

const ATTRS: &str = "standard::name,standard::display-name,standard::type,standard::size,standard::is-symlink,standard::symlink-target,time::modified,time::modified-usec,unix::mode,unix::uid,unix::gid,access::can-write";

pub struct GioVfs {
    id: String,
    title: String,
    /// The URI of the folder "/" stands for (no trailing slash).
    base: String,
    server: Option<NetServer>,
    /// Mounts this connection made (unmounted on close).
    mounted: Mutex<Vec<String>>,
    /// The certificate was checked (once per connection).
    checked: AtomicBool,
    /// The self-signed certificate the user confirmed, as this connection saw it (SHA-1, SHA-256):
    /// the only one gvfs' certificate question is answered with "accept" for.
    accepted: Mutex<Option<(String, String, std::time::Instant)>>,
}

/// The system part for Windows shares (the gvfs-smb package) is installed.
pub fn smb_available() -> bool {
    if crate::test_mode() && std::env::var_os("FILESCTRL_TEST_NO_SMB").is_some() {
        return false;
    }
    ["/usr/share/gvfs/mounts/smb.mount", "/usr/local/share/gvfs/mounts/smb.mount"].iter().any(|p| std::path::Path::new(p).exists())
}

fn encode_userinfo(s: &str) -> String {
    glib::Uri::escape_string(s, None, false).to_string()
}

impl GioVfs {
    pub fn server(s: NetServer) -> Self {
        let id = super::registry::net_id(&s.id);
        let host = if s.host.contains(':') && !s.host.starts_with('[') { format!("[{}]", s.host.trim()) } else { s.host.trim().to_string() };
        let mut user = String::new();
        if s.type_ == Proto::Smb {
            if !s.guest && !s.username.is_empty() {
                if !s.domain.trim().is_empty() {
                    user = format!("{};{}@", encode_userinfo(s.domain.trim()), encode_userinfo(&s.username));
                } else {
                    user = format!("{}@", encode_userinfo(&s.username));
                }
            }
        } else if !s.username.is_empty() {
            user = format!("{}@", encode_userinfo(&s.username));
        }
        let default = s.port == 0 || s.port == s.type_.default_port(s.secure);
        let port = if default { String::new() } else { format!(":{}", s.port) };
        let path: String = s.path.trim_matches('/').split('/').filter(|p| !p.is_empty()).map(|p| format!("/{}", glib::Uri::escape_string(p, None, false))).collect();
        let base = format!("{}://{user}{host}{port}{path}", s.scheme());
        GioVfs { id, title: s.title(), base, server: Some(s), mounted: Mutex::new(vec![]), checked: AtomicBool::new(false), accepted: Mutex::new(None) }
    }

    /// A drive gvfs mounted (MTP phones, cameras), by its root URI.
    pub fn mount(uri: &str) -> Self {
        let f = gio::File::for_uri(uri);
        let title = f.find_enclosing_mount(gio::Cancellable::NONE).map(|m| m.name().to_string()).unwrap_or_else(|_| uri.to_string());
        GioVfs { id: format!("{}{uri}", super::registry::GIO), title, base: uri.trim_end_matches('/').to_string(), server: None, mounted: Mutex::new(vec![]), checked: AtomicBool::new(true), accepted: Mutex::new(None) }
    }

    fn file(&self, path: &str) -> gio::File {
        let rel: String = path.split('/').filter(|p| !p.is_empty()).map(|p| format!("/{}", glib::Uri::escape_string(p, None, false))).collect();
        let uri = if rel.is_empty() { format!("{}/", self.base) } else { format!("{}{rel}", self.base) };
        gio::File::for_uri(&uri)
    }

    fn timeout(&self) -> u32 {
        self.server.as_ref().map(|s| s.timeout_sec.clamp(3, 120)).unwrap_or(30)
    }

    /// Checks the certificate before anything is sent (FTPS, HTTPS).
    fn check_tls(&self) -> R<bool> {
        let Some(s) = &self.server else { return Ok(false) };
        let tls = match s.type_ {
            Proto::WebDav => s.secure,
            Proto::Ftp => s.secure,
            _ => false,
        };
        if s.type_ == Proto::WebDav && !s.secure && !s.http_accepted() {
            return Err(FsError::new(f("{host} uses plain HTTP, which you haven't accepted for this address. Edit the server and tap Test connection or Save to confirm, or turn on Use HTTPS.", &[("host", &s.host)])));
        }
        if !tls || self.checked.load(Ordering::SeqCst) {
            return Ok(tls && s.insecure_tls && !s.cert_pin.is_empty() && self.accepted.lock().unwrap().is_some());
        }
        let p = super::tls::probe(s.host.trim(), s.effective_port(), s.type_ == Proto::Ftp, self.timeout())?;
        if p.trusted {
            self.checked.store(true, Ordering::SeqCst);
            return Ok(false);
        }
        if !s.insecure_tls {
            let what = if s.type_ == Proto::Ftp { t("Connecting") } else { t("Connecting") };
            return Err(FsError::new(f("{what} failed: the server's certificate isn't trusted or doesn't match {host}. Turn on \"Accept self-signed certificates\" if it's your own server.", &[("what", &what), ("host", &s.host)])));
        }
        if s.cert_pin.is_empty() {
            return Err(FsError::kind(ErrKind::Untrusted(Untrusted { server_id: s.id.clone(), fingerprint: p.sha256, certificate: true, changed: false }), t("Certificate not trusted yet")));
        }
        if !s.cert_pin.eq_ignore_ascii_case(&p.sha256) {
            return Err(FsError::new(f("The server's certificate changed (SHA-256 {fingerprint}). If you replaced it, forget the saved certificate in the server's settings; otherwise someone may be intercepting the connection.", &[("fingerprint", &p.sha256)])));
        }
        *self.accepted.lock().unwrap() = Some((p.sha1, p.sha256, std::time::Instant::now()));
        self.checked.store(true, Ordering::SeqCst);
        Ok(true)
    }

    /// Mounts the location [file] is in, answering gvfs' questions from the saved server.
    fn mount_for(&self, file: &gio::File) -> R<()> {
        if self.server.as_ref().is_some_and(|s| s.type_ == Proto::Smb) && !smb_available() {
            return Err(FsError::new(t("Install gvfs-smb to connect to SMB servers: sudo apk add gvfs-smb")));
        }
        // Each mount is a new connection by gvfs: look at the certificate again just before it,
        // unless that was done a moment ago (the check that runs before every first operation).
        if self.server.as_ref().is_some_and(|s| s.secure && s.insecure_tls && matches!(s.type_, Proto::WebDav | Proto::Ftp)) {
            let fresh = self.accepted.lock().unwrap().as_ref().is_some_and(|a| a.2.elapsed() < Duration::from_secs(3));
            if !fresh {
                self.checked.store(false, Ordering::SeqCst);
                *self.accepted.lock().unwrap() = None;
            }
        }
        let accept_cert = if self.check_tls()? { self.accepted.lock().unwrap().clone().map(|a| (a.0, a.1)) } else { None };
        let cert_differs = std::sync::Arc::new(AtomicBool::new(false));
        let cert_differs2 = cert_differs.clone();
        let server = self.server.clone();
        let (tx, rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let file2 = file.clone();
        let wrong = std::sync::Arc::new(AtomicBool::new(false));
        let wrong2 = wrong.clone();
        glib::MainContext::default().invoke(move || {
            let op = gio::MountOperation::new();
            let asked = std::rc::Rc::new(std::cell::Cell::new(0u32));
            let s2 = server.clone();
            op.connect_ask_password(move |op, _msg, _user, _domain, flags| {
                let Some(s) = s2.as_ref() else {
                    op.reply(gio::MountOperationResult::Aborted);
                    return;
                };
                asked.set(asked.get() + 1);
                if asked.get() > 1 {
                    wrong2.store(true, Ordering::SeqCst);
                    op.reply(gio::MountOperationResult::Aborted);
                    return;
                }
                if (s.guest || s.username.is_empty()) && flags.contains(gio::AskPasswordFlags::ANONYMOUS_SUPPORTED) {
                    op.set_anonymous(true);
                } else {
                    op.set_username(Some(&s.username));
                    op.set_password(Some(&s.password));
                    if !s.domain.trim().is_empty() {
                        op.set_domain(Some(s.domain.trim()));
                    } else if flags.contains(gio::AskPasswordFlags::NEED_DOMAIN) {
                        op.set_domain(Some("WORKGROUP"));
                    }
                }
                op.set_password_save(gio::PasswordSave::Never);
                op.reply(gio::MountOperationResult::Handled);
            });
            op.connect_local("ask-question", false, move |args| {
                // Only certificate questions come here. gvfs asks about the certificate of the
                // connection IT opened: "accept" only when that is the very certificate FilesCtrl
                // just checked against the one the user confirmed (the question lists its
                // fingerprint); anything else may be someone in between.
                let op = args[0].get::<gio::MountOperation>().ok()?;
                let message = args[1].get::<String>().unwrap_or_default();
                let same = accept_cert.as_ref().is_some_and(|(sha1, sha256)| super::tls::question_is_about(&message, sha1, sha256));
                if !same {
                    cert_differs2.store(true, Ordering::SeqCst);
                }
                if same {
                    op.set_choice(0);
                    op.reply(gio::MountOperationResult::Handled);
                } else {
                    // "No" has to be said in so many words: gvfs only looks at the choice (the first
                    // one is "Yes", and that is what an operation that was never answered holds), not
                    // at whether the question was aborted. The last choice is the refusal.
                    let choices = args.get(2).and_then(|c| c.get::<Vec<String>>().ok()).map(|c| c.len()).unwrap_or(2);
                    op.set_choice(choices.saturating_sub(1).max(1) as i32);
                    op.reply(gio::MountOperationResult::Aborted);
                }
                None
            });
            file2.mount_enclosing_volume(gio::MountMountFlags::NONE, Some(&op), gio::Cancellable::NONE, move |r| {
                let _ = tx.send(r.map_err(|e| {
                    if e.matches(gio::IOErrorEnum::AlreadyMounted) {
                        String::new()
                    } else {
                        e.message().to_string()
                    }
                }));
            });
        });
        let res = rx.recv_timeout(Duration::from_secs(self.timeout() as u64 + 30)).unwrap_or_else(|_| Err(t("The server stopped responding").into()));
        match res {
            Err(e) if !e.is_empty() => {
                if wrong.load(Ordering::SeqCst) {
                    // gvfs also asks for the password again when no server answers at all: look first.
                    if let Some(s) = self.server.as_ref().filter(|s| s.type_ == Proto::Smb) {
                        super::tls::connect(s.host.trim(), s.effective_port(), 5)?;
                    }
                    return Err(FsError::new(t("Wrong username or password")));
                }
                if cert_differs.load(Ordering::SeqCst) {
                    self.checked.store(false, Ordering::SeqCst);
                    return Err(FsError::new(t("The server showed another certificate than the one FilesCtrl had just checked. Nothing was sent. If you replaced the certificate, forget the saved one in the server's settings; otherwise someone may be intercepting the connection.")));
                }
                Err(FsError::new(f("The server refused the connection: {error}", &[("error", &e)])))
            }
            _ => {
                if let Ok(m) = file.find_enclosing_mount(gio::Cancellable::NONE) {
                    let uri = m.root().uri().to_string();
                    let mut l = self.mounted.lock().unwrap();
                    if !l.contains(&uri) {
                        l.push(uri);
                    }
                }
                Ok(())
            }
        }
    }

    /// Runs [op] on [file], mounting first when gvfs says it isn't mounted.
    fn run<T>(&self, path: &str, what: &str, op: impl Fn(&gio::File) -> Result<T, glib::Error>) -> R<T> {
        if self.server.is_some() && !self.checked.load(Ordering::SeqCst) {
            self.check_tls()?;
        }
        let file = self.file(path);
        match op(&file) {
            Ok(v) => Ok(v),
            Err(e) if e.matches(gio::IOErrorEnum::NotMounted) => {
                // gvfs opens a WebDAV server only by a folder that exists, not by a file in it.
                let dav = self.server.as_ref().is_some_and(|s| s.type_ == Proto::WebDav);
                self.mount_for(&if dav { self.file("/") } else { file.clone() })?;
                op(&file).map_err(|e| self.err(e, what, path))
            }
            Err(e) => Err(self.err(e, what, path)),
        }
    }

    fn err(&self, e: glib::Error, what: &str, path: &str) -> FsError {
        use gio::IOErrorEnum as E;
        let host = self.server.as_ref().map(|s| s.host.clone()).unwrap_or_default();
        let port = self.server.as_ref().map(|s| s.effective_port()).unwrap_or(0);
        if e.matches(E::NotFound) {
            FsError::not_found(path)
        } else if e.matches(E::Exists) {
            FsError::kind(ErrKind::Exists, f("{what} failed: already exists{detail}", &[("what", &what), ("detail", &"")]))
        } else if e.matches(E::PermissionDenied) {
            FsError::new(f("{what} failed: permission denied{detail}", &[("what", &what), ("detail", &"")]))
        } else if e.matches(E::NotEmpty) {
            FsError::kind(ErrKind::NotEmpty, f("{what} failed: folder isn't empty{detail}", &[("what", &what), ("detail", &"")]))
        } else if e.matches(E::NoSpace) {
            FsError::new(f("{what} failed: no space left on the server", &[("what", &what)]))
        } else if e.matches(E::ReadOnly) {
            FsError::kind(ErrKind::ReadOnly, t("The share is read-only"))
        } else if e.matches(E::HostNotFound) {
            FsError::new(f("Unknown server address {host}", &[("host", &host)]))
        } else if e.matches(E::ConnectionRefused) || e.matches(E::HostUnreachable) || e.matches(E::NetworkUnreachable) {
            FsError::new(match self.server.as_ref().map(|s| s.type_) {
                Some(Proto::Smb) => f("Couldn't reach {host} on port {port}. Is file sharing (SMB) on?", &[("host", &host), ("port", &port)]),
                Some(Proto::Ftp) => f("Couldn't reach {host} on port {port}. Is the FTP server running?", &[("host", &host), ("port", &port)]),
                _ => f("Couldn't reach {host} on port {port}", &[("host", &host), ("port", &port)]),
            })
        } else if e.matches(E::TimedOut) {
            FsError::new(f("{what} failed: the server stopped responding", &[("what", &what)]))
        } else if e.matches(E::IsDirectory) {
            FsError::new(t("That's a folder"))
        } else if e.matches(E::NotDirectory) {
            FsError::new(t("Not a folder"))
        } else if e.matches(E::Cancelled) {
            FsError::cancelled()
        } else if e.matches(E::NotSupported) {
            FsError::unsupported()
        } else {
            FsError::new(f("{what} failed: {error}", &[("what", &what), ("error", &e.message())]))
        }
    }

    fn entry(&self, path: &str, info: &gio::FileInfo) -> FileEntry {
        let ft = info.file_type();
        let is_dir = matches!(ft, gio::FileType::Directory | gio::FileType::Mountable | gio::FileType::Shortcut);
        let secs = info.attribute_uint64("time::modified") as i64;
        let usec = info.attribute_uint32("time::modified-usec") as i64;
        let mut e = FileEntry::new(&self.id, path, is_dir, if is_dir { 0 } else { info.size().max(0) as u64 }, secs * 1000 + usec / 1000);
        if info.has_attribute("unix::mode") {
            e.mode = info.attribute_uint32("unix::mode");
        }
        if info.has_attribute("unix::uid") {
            e.uid = info.attribute_uint32("unix::uid") as i64;
            e.gid = info.attribute_uint32("unix::gid") as i64;
        }
        if info.has_attribute("standard::is-symlink") {
            e.is_link = info.is_symlink();
        }
        if info.has_attribute("standard::symlink-target") {
            e.target = info.symlink_target().map(|p| p.to_string_lossy().to_string());
        }
        e
    }

    fn check_write(&self) -> R<()> {
        if self.read_only() { Err(FsError::read_only()) } else { Ok(()) }
    }
}

struct GioSource {
    s: gio::FileInputStream,
}
// GIO streams may be used from any thread, one at a time (the Box is only ever on one thread).
unsafe impl Send for GioSource {}
impl Read for GioSource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.s.read(buf, gio::Cancellable::NONE).map_err(|e| std::io::Error::other(e.message().to_string()))
    }
}
impl Seek for GioSource {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        let (off, ty) = match pos {
            SeekFrom::Start(o) => (o as i64, glib::SeekType::Set),
            SeekFrom::Current(o) => (o, glib::SeekType::Cur),
            SeekFrom::End(o) => (o, glib::SeekType::End),
        };
        if !self.s.can_seek() {
            return Err(std::io::Error::other("not seekable"));
        }
        self.s.seek(off, ty, gio::Cancellable::NONE).map_err(|e| std::io::Error::other(e.message().to_string()))?;
        Ok(self.s.tell() as u64)
    }
}

struct GioSink {
    s: gio::FileOutputStream,
    name: String,
}
unsafe impl Send for GioSink {}
impl Write for GioSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.s.write(buf, gio::Cancellable::NONE).map(|n| n as usize).map_err(|e| std::io::Error::other(e.message().to_string()))
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.s.flush(gio::Cancellable::NONE).map_err(|e| std::io::Error::other(e.message().to_string()))
    }
}
impl Sink for GioSink {
    fn finish(self: Box<Self>) -> R<()> {
        self.s.close(gio::Cancellable::NONE).map_err(|e| FsError::new(f("Saving {name} failed: {error}", &[("name", &self.name), ("error", &e.message())])))
    }
}

impl Vfs for GioVfs {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn title(&self) -> String {
        self.title.clone()
    }
    fn is_remote(&self) -> bool {
        self.server.is_some()
    }
    fn read_only(&self) -> bool {
        self.server.as_ref().map(|s| s.read_only).unwrap_or(false)
    }
    fn root_of(&self, _path: &str) -> (String, String) {
        ("/".into(), self.title.clone())
    }
    fn list(&self, dir: &str) -> R<Vec<FileEntry>> {
        let infos = self.run(dir, t("Listing"), |f| {
            let en = f.enumerate_children(ATTRS, gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE)?;
            let mut out = vec![];
            while let Some(i) = en.next_file(gio::Cancellable::NONE)? {
                out.push(i);
            }
            Ok(out)
        })?;
        let mut out = vec![];
        for i in infos {
            let name = i.name().to_string_lossy().to_string();
            // Share lists name their entries by display name.
            let name = if name.is_empty() { i.display_name().to_string() } else { name };
            if !paths::is_safe_name(&name) {
                continue;
            }
            out.push(self.entry(&paths::join(dir, &name), &i));
        }
        Ok(out)
    }
    fn stat(&self, path: &str) -> R<FileEntry> {
        let i = self.run(path, t("Reading"), |f| f.query_info(ATTRS, gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE))?;
        let mut e = self.entry(path, &i);
        if path == "/" || path.is_empty() {
            e.is_dir = true;
        }
        Ok(e)
    }
    fn open_read(&self, path: &str) -> R<Box<dyn Source>> {
        let s = self.run(path, t("Opening"), |f| f.read(gio::Cancellable::NONE))?;
        Ok(Box::new(GioSource { s }))
    }
    fn open_write(&self, path: &str) -> R<Box<dyn Sink>> {
        self.check_write()?;
        let s = self.run(path, t("Creating"), |f| f.replace(None, false, gio::FileCreateFlags::REPLACE_DESTINATION, gio::Cancellable::NONE))?;
        Ok(Box::new(GioSink { s, name: paths::name(path) }))
    }
    fn mkdir(&self, path: &str) -> R<()> {
        self.check_write()?;
        self.run(path, t("Creating folder"), |f| f.make_directory(gio::Cancellable::NONE))
    }
    fn create_file(&self, path: &str) -> R<()> {
        self.check_write()?;
        let s = self.run(path, t("Creating file"), |f| f.create(gio::FileCreateFlags::NONE, gio::Cancellable::NONE))?;
        s.close(gio::Cancellable::NONE).map_err(|e| self.err(e, t("Creating file"), path))
    }
    fn delete(&self, path: &str, _is_dir: bool) -> R<()> {
        self.check_write()?;
        self.run(path, t("Deleting"), |f| f.delete(gio::Cancellable::NONE))
    }
    fn rename(&self, from: &str, to: &str) -> R<()> {
        self.check_write()?;
        if super::taken(self, from, to)? {
            return Err(FsError::exists(to));
        }
        self.rename_free(from, to)
    }
    fn rename_free(&self, from: &str, to: &str) -> R<()> {
        self.check_write()?;
        let dest = self.file(to);
        if paths::parent(from) == paths::parent(to) {
            let name = paths::name(to);
            return self.run(from, t("Renaming"), |f| f.set_display_name(&name, gio::Cancellable::NONE)).map(|_| ());
        }
        self.run(from, t("Renaming"), |f| f.move_(&dest, gio::FileCopyFlags::NOFOLLOW_SYMLINKS | gio::FileCopyFlags::NO_FALLBACK_FOR_MOVE, gio::Cancellable::NONE, None))
    }
    fn set_modified(&self, path: &str, ms: i64) -> R<()> {
        if self.read_only() {
            return Ok(());
        }
        let _ = self.run(path, t("Setting time"), |f| {
            f.set_attribute_uint64("time::modified", (ms / 1000) as u64, gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE)?;
            let _ = f.set_attribute_uint32("time::modified-usec", ((ms % 1000) * 1000) as u32, gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE);
            Ok(())
        });
        Ok(())
    }
    fn space(&self, path: &str) -> Option<Space> {
        let i = self.run(path, t("Reading"), |f| f.query_filesystem_info("filesystem::size,filesystem::free", gio::Cancellable::NONE)).ok()?;
        let total = i.attribute_uint64("filesystem::size");
        if total == 0 {
            return None;
        }
        Some(Space { total, free: i.attribute_uint64("filesystem::free") })
    }
    fn local_path(&self, path: &str) -> Option<std::path::PathBuf> {
        // gvfs' FUSE folder, when it runs.
        self.file(path).path()
    }
    fn identity(&self, path: &str) -> Option<String> {
        self.uri(path).and_then(|u| super::place_of(&u))
    }
    fn uri(&self, path: &str) -> Option<String> {
        Some(self.file(path).uri().to_string())
    }
    fn close(&self) {
        let list = std::mem::take(&mut *self.mounted.lock().unwrap());
        for uri in list {
            glib::MainContext::default().invoke(move || {
                if let Ok(m) = gio::File::for_uri(&uri).find_enclosing_mount(gio::Cancellable::NONE) {
                    m.unmount_with_operation(gio::MountUnmountFlags::FORCE, None::<&gio::MountOperation>, gio::Cancellable::NONE, |_| {});
                }
            });
        }
    }
}

impl Drop for GioVfs {
    fn drop(&mut self) {
        self.close();
    }
}
