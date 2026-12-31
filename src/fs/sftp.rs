// SPDX-License-Identifier: GPL-3.0-only
//! SFTP servers through libssh (SftpVfs.kt): a password or a private key, the server's host key
//! checked against the one the user confirmed before anything secret is sent, and jump hosts
//! (another saved SFTP server to go through, like ssh -J, with its own login and host key). One
//! connection per server, used by one call at a time; it connects when first used and again after
//! it was lost. Nothing of the user's ~/.ssh (config, known_hosts, agent) is read.

use std::ffi::{CStr, CString, c_char, c_int, c_long, c_uint, c_void};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::RawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::{ErrKind, FileEntry, FsError, R, Sink, Source, Space, Untrusted, Vfs, paths};
use crate::data::servers::{NetServer, Proto};
use crate::i18n::{f, t};

// ---------- libssh ----------

type SshSession = *mut c_void;
type SftpSession = *mut c_void;
type SftpFileP = *mut c_void;
type SftpDir = *mut c_void;
type SshKey = *mut c_void;
type SshChannel = *mut c_void;

#[repr(C)]
struct SftpAttributes {
    name: *mut c_char,
    longname: *mut c_char,
    flags: u32,
    type_: u8,
    size: u64,
    uid: u32,
    gid: u32,
    owner: *mut c_char,
    group: *mut c_char,
    permissions: u32,
    atime64: u64,
    atime: u32,
    atime_nseconds: u32,
    createtime: u64,
    createtime_nseconds: u32,
    mtime64: u64,
    mtime: u32,
    mtime_nseconds: u32,
    acl: *mut c_void,
    extended_count: u32,
    extended_type: *mut c_void,
    extended_data: *mut c_void,
}

#[repr(C)]
#[allow(dead_code)]
struct SftpStatvfs {
    f_bsize: u64,
    f_frsize: u64,
    f_blocks: u64,
    f_bfree: u64,
    f_bavail: u64,
    f_files: u64,
    f_ffree: u64,
    f_favail: u64,
    f_fsid: u64,
    f_flag: u64,
    f_namemax: u64,
}

unsafe extern "C" {
    fn ssh_new() -> SshSession;
    fn ssh_free(s: SshSession);
    fn ssh_options_set(s: SshSession, opt: c_int, value: *const c_void) -> c_int;
    fn ssh_connect(s: SshSession) -> c_int;
    fn ssh_disconnect(s: SshSession);
    fn ssh_is_connected(s: SshSession) -> c_int;
    fn ssh_get_error(s: *mut c_void) -> *const c_char;
    fn ssh_get_server_publickey(s: SshSession, key: *mut SshKey) -> c_int;
    fn ssh_get_publickey_hash(key: SshKey, ty: c_int, hash: *mut *mut u8, len: *mut usize) -> c_int;
    fn ssh_get_fingerprint_hash(ty: c_int, hash: *mut u8, len: usize) -> *mut c_char;
    fn ssh_clean_pubkey_hash(hash: *mut *mut u8);
    fn ssh_key_free(key: SshKey);
    fn ssh_string_free_char(s: *mut c_char);
    fn ssh_pki_import_privkey_base64(b64: *const c_char, pass: *const c_char, auth_fn: *const c_void, auth_data: *mut c_void, key: *mut SshKey) -> c_int;
    fn ssh_userauth_none(s: SshSession, user: *const c_char) -> c_int;
    fn ssh_userauth_list(s: SshSession, user: *const c_char) -> c_int;
    fn ssh_userauth_publickey(s: SshSession, user: *const c_char, key: SshKey) -> c_int;
    fn ssh_userauth_password(s: SshSession, user: *const c_char, password: *const c_char) -> c_int;
    fn ssh_userauth_kbdint(s: SshSession, user: *const c_char, sub: *const c_char) -> c_int;
    fn ssh_userauth_kbdint_getnprompts(s: SshSession) -> c_int;
    fn ssh_userauth_kbdint_setanswer(s: SshSession, i: c_uint, answer: *const c_char) -> c_int;
    fn ssh_channel_new(s: SshSession) -> SshChannel;
    fn ssh_channel_open_forward(c: SshChannel, host: *const c_char, port: c_int, src: *const c_char, src_port: c_int) -> c_int;
    fn ssh_channel_read_nonblocking(c: SshChannel, buf: *mut c_void, count: u32, is_stderr: c_int) -> c_int;
    fn ssh_channel_poll_timeout(c: SshChannel, timeout: c_int, is_stderr: c_int) -> c_int;
    fn ssh_channel_write(c: SshChannel, data: *const c_void, len: u32) -> c_int;
    fn ssh_channel_is_eof(c: SshChannel) -> c_int;
    fn ssh_channel_send_eof(c: SshChannel) -> c_int;
    fn ssh_channel_close(c: SshChannel) -> c_int;
    fn ssh_channel_free(c: SshChannel);

    fn sftp_new(s: SshSession) -> SftpSession;
    fn sftp_init(s: SftpSession) -> c_int;
    fn sftp_free(s: SftpSession);
    fn sftp_get_error(s: SftpSession) -> c_int;
    fn sftp_extension_supported(s: SftpSession, name: *const c_char, data: *const c_char) -> c_int;
    fn sftp_opendir(s: SftpSession, path: *const c_char) -> SftpDir;
    fn sftp_readdir(s: SftpSession, d: SftpDir) -> *mut SftpAttributes;
    fn sftp_dir_eof(d: SftpDir) -> c_int;
    fn sftp_closedir(d: SftpDir) -> c_int;
    fn sftp_stat(s: SftpSession, path: *const c_char) -> *mut SftpAttributes;
    fn sftp_lstat(s: SftpSession, path: *const c_char) -> *mut SftpAttributes;
    fn sftp_attributes_free(a: *mut SftpAttributes);
    fn sftp_open(s: SftpSession, path: *const c_char, flags: c_int, mode: libc::mode_t) -> SftpFileP;
    fn sftp_close(f: SftpFileP) -> c_int;
    fn sftp_read(f: SftpFileP, buf: *mut c_void, count: usize) -> isize;
    fn sftp_write(f: SftpFileP, buf: *const c_void, count: usize) -> isize;
    fn sftp_seek64(f: SftpFileP, off: u64) -> c_int;
    fn sftp_mkdir(s: SftpSession, path: *const c_char, mode: libc::mode_t) -> c_int;
    fn sftp_rmdir(s: SftpSession, path: *const c_char) -> c_int;
    fn sftp_unlink(s: SftpSession, path: *const c_char) -> c_int;
    fn sftp_rename(s: SftpSession, from: *const c_char, to: *const c_char) -> c_int;
    fn sftp_chmod(s: SftpSession, path: *const c_char, mode: libc::mode_t) -> c_int;
    fn sftp_utimes(s: SftpSession, path: *const c_char, times: *const libc::timeval) -> c_int;
    fn sftp_readlink(s: SftpSession, path: *const c_char) -> *mut c_char;
    fn sftp_canonicalize_path(s: SftpSession, path: *const c_char) -> *mut c_char;
    fn sftp_statvfs(s: SftpSession, path: *const c_char) -> *mut SftpStatvfs;
    fn sftp_statvfs_free(v: *mut SftpStatvfs);
}

const OPT_HOST: c_int = 0;
const OPT_PORT: c_int = 1;
const OPT_FD: c_int = 3;
const OPT_USER: c_int = 4;
const OPT_KNOWNHOSTS: c_int = 8;
const OPT_TIMEOUT: c_int = 9;
const OPT_GLOBAL_KNOWNHOSTS: c_int = 35;
const OPT_PROCESS_CONFIG: c_int = 38;
const HASH_SHA256: c_int = 2;
const AUTH_SUCCESS: c_int = 0;
const AUTH_INFO: c_int = 3;
const METHOD_PASSWORD: c_int = 0x2;
const METHOD_INTERACTIVE: c_int = 0x10;
const SSH_EOF: c_int = -127;

const FX_EOF: c_int = 1;
const FX_NO_SUCH_FILE: c_int = 2;
const FX_PERMISSION_DENIED: c_int = 3;
const FX_FAILURE: c_int = 4;
const FX_NO_CONNECTION: c_int = 6;
const FX_CONNECTION_LOST: c_int = 7;
const FX_NO_SUCH_PATH: c_int = 10;
const FX_FILE_ALREADY_EXISTS: c_int = 11;
const FX_WRITE_PROTECT: c_int = 12;
const TYPE_DIRECTORY: u8 = 2;
const TYPE_SYMLINK: u8 = 3;

fn cstr(s: &str) -> R<CString> {
    CString::new(s).map_err(|_| FsError::new(t("Invalid character")))
}

fn take_cstr(p: *mut c_char) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string();
    unsafe { ssh_string_free_char(p) };
    Some(s)
}

fn session_error(s: SshSession) -> String {
    unsafe {
        let p = ssh_get_error(s);
        if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().to_string() }
    }
}

/// A session, freed (and disconnected) when dropped.
struct Ssh(SshSession);
unsafe impl Send for Ssh {}
impl Drop for Ssh {
    fn drop(&mut self) {
        unsafe {
            ssh_disconnect(self.0);
            ssh_free(self.0);
        }
    }
}

/// How a host key compares with the saved one.
fn host_fingerprint(s: SshSession) -> Option<String> {
    unsafe {
        let mut key: SshKey = std::ptr::null_mut();
        if ssh_get_server_publickey(s, &mut key) != 0 || key.is_null() {
            return None;
        }
        let mut hash: *mut u8 = std::ptr::null_mut();
        let mut len: usize = 0;
        let rc = ssh_get_publickey_hash(key, HASH_SHA256, &mut hash, &mut len);
        ssh_key_free(key);
        if rc != 0 {
            return None;
        }
        let fp = take_cstr(ssh_get_fingerprint_hash(HASH_SHA256, hash, len));
        ssh_clean_pubkey_hash(&mut hash);
        fp
    }
}

/// The same fingerprint, however it was written ("SHA256:abc", with or without "=" padding).
pub fn same_fingerprint(a: &str, b: &str) -> bool {
    let n = |s: &str| s.trim().trim_start_matches("SHA256:").trim_end_matches('=').to_string();
    !a.trim().is_empty() && n(a) == n(b)
}

/// For the jump host's own checks: which messages to use.
#[derive(Clone, Copy, PartialEq)]
enum Role {
    Target,
    Jump,
}

fn connect_error(s: &NetServer, detail: &str) -> FsError {
    let d = detail.to_lowercase();
    if d.contains("connection refused") || d.contains("no route") || d.contains("unreachable") {
        FsError::new(f("Couldn't reach {host} on port {port}. Is SSH running?", &[("host", &s.host), ("port", &s.effective_port())]))
    } else if d.contains("resolve") || d.contains("getaddrinfo") || d.contains("name or service") {
        FsError::new(f("Unknown server address {host}", &[("host", &s.host)]))
    } else if d.contains("timeout") || d.contains("timed out") {
        FsError::new(f("{what} failed: the server stopped responding", &[("what", &t("Connecting"))]))
    } else {
        FsError::new(f("{what} failed: {error}", &[("what", &t("Connecting")), ("error", &crate::plain::cause(&detail))]))
    }
}

/// Connects (over [fd] when going through a jump host), checks the host key and logs in.
fn open_session(s: &NetServer, fd: Option<RawFd>, role: Role) -> R<Ssh> {
    let h = unsafe { ssh_new() };
    if h.is_null() {
        return Err(FsError::new(t("Couldn't connect")));
    }
    let ssh = Ssh(h);
    let host = cstr(s.host.trim())?;
    let user_name = if s.username.trim().is_empty() { gtk::glib::user_name().to_string_lossy().to_string() } else { s.username.trim().to_string() };
    let user = cstr(&user_name)?;
    let port: c_uint = s.effective_port() as c_uint;
    let timeout: c_long = s.timeout_sec.clamp(3, 120) as c_long;
    let no_config: bool = false;
    let devnull = cstr("/dev/null")?;
    unsafe {
        // Nothing from ~/.ssh: no config, no known_hosts (FilesCtrl keeps its own confirmed keys).
        ssh_options_set(h, OPT_PROCESS_CONFIG, &no_config as *const bool as *const c_void);
        ssh_options_set(h, OPT_KNOWNHOSTS, devnull.as_ptr() as *const c_void);
        ssh_options_set(h, OPT_GLOBAL_KNOWNHOSTS, devnull.as_ptr() as *const c_void);
        ssh_options_set(h, OPT_HOST, host.as_ptr() as *const c_void);
        ssh_options_set(h, OPT_PORT, &port as *const c_uint as *const c_void);
        ssh_options_set(h, OPT_USER, user.as_ptr() as *const c_void);
        ssh_options_set(h, OPT_TIMEOUT, &timeout as *const c_long as *const c_void);
        if let Some(fd) = fd {
            let fd: c_int = fd;
            ssh_options_set(h, OPT_FD, &fd as *const c_int as *const c_void);
        }
    }
    if unsafe { ssh_connect(h) } != 0 {
        return Err(connect_error(s, &session_error(h)));
    }
    // The host key, before anything secret is sent.
    let fp = host_fingerprint(h).ok_or_else(|| FsError::new(f("{what} failed: {error}", &[("what", &t("Connecting")), ("error", &session_error(h))])))?;
    match role {
        Role::Target => {
            if s.host_key.trim().is_empty() {
                return Err(FsError::kind(
                    ErrKind::Untrusted(Untrusted { server_id: s.id.clone(), fingerprint: fp.clone(), certificate: false, changed: false }),
                    f("This SFTP server hasn't been trusted yet. Open it in FilesCtrl and check its host key ({fingerprint}).", &[("fingerprint", &fp)]),
                ));
            }
            if !same_fingerprint(&s.host_key, &fp) {
                return Err(FsError::new(f("The server's identity changed (host key {fingerprint}). If the server was reinstalled, clear the saved key in the share's settings; otherwise someone may be intercepting the connection.", &[("fingerprint", &fp)])));
            }
        }
        Role::Jump => {
            if !same_fingerprint(&s.host_key, &fp) {
                return Err(FsError::kind(
                    ErrKind::Untrusted(Untrusted { server_id: s.id.clone(), fingerprint: fp.clone(), certificate: false, changed: true }),
                    f("The host key of the jump host {name} has changed ({fingerprint}). Open {name} to check it.", &[("name", &s.title()), ("fingerprint", &fp)]),
                ));
            }
        }
    }
    authenticate(&ssh, s, &user)?;
    Ok(ssh)
}

fn authenticate(ssh: &Ssh, s: &NetServer, user: &CString) -> R<()> {
    let h = ssh.0;
    if !s.private_key.trim().is_empty() {
        let b64 = cstr(s.private_key.trim())?;
        let pass = if s.password.is_empty() { None } else { Some(cstr(&s.password)?) };
        let mut key: SshKey = std::ptr::null_mut();
        let rc = unsafe { ssh_pki_import_privkey_base64(b64.as_ptr(), pass.as_ref().map(|p| p.as_ptr()).unwrap_or(std::ptr::null()), std::ptr::null(), std::ptr::null_mut(), &mut key) };
        if rc != 0 || key.is_null() {
            return Err(FsError::new(t("That doesn't look like a private key file.")));
        }
        let rc = unsafe { ssh_userauth_publickey(h, user.as_ptr(), key) };
        unsafe { ssh_key_free(key) };
        return if rc == AUTH_SUCCESS { Ok(()) } else { Err(FsError::new(t("The server didn't accept the key"))) };
    }
    // Asking for "none" first gives the list of methods the server offers.
    if unsafe { ssh_userauth_none(h, user.as_ptr()) } == AUTH_SUCCESS {
        return Ok(());
    }
    let methods = unsafe { ssh_userauth_list(h, user.as_ptr()) };
    let pw = cstr(&s.password)?;
    if methods & METHOD_PASSWORD != 0 && unsafe { ssh_userauth_password(h, user.as_ptr(), pw.as_ptr()) } == AUTH_SUCCESS {
        return Ok(());
    }
    if methods & METHOD_INTERACTIVE != 0 {
        // Keyboard-interactive: the password answers the password prompt.
        let mut rc = unsafe { ssh_userauth_kbdint(h, user.as_ptr(), std::ptr::null()) };
        let mut rounds = 0;
        while rc == AUTH_INFO && rounds < 4 {
            let n = unsafe { ssh_userauth_kbdint_getnprompts(h) };
            for i in 0..n.max(0) {
                unsafe { ssh_userauth_kbdint_setanswer(h, i as c_uint, pw.as_ptr()) };
            }
            rc = unsafe { ssh_userauth_kbdint(h, user.as_ptr(), std::ptr::null()) };
            rounds += 1;
        }
        if rc == AUTH_SUCCESS {
            return Ok(());
        }
    }
    Err(FsError::new(t("Wrong username or password")))
}

#[cfg(not(test))]
fn jump_server(id: &str) -> Option<NetServer> {
    crate::data::servers::get(id)
}

/// Tests give their jump hosts here instead of saving them (no keyring, no app data).
#[cfg(test)]
static TEST_SERVERS: Mutex<Vec<NetServer>> = Mutex::new(vec![]);

#[cfg(test)]
fn jump_server(id: &str) -> Option<NetServer> {
    TEST_SERVERS.lock().unwrap().iter().find(|s| s.id == id).cloned()
}

/// Carries the target connection through a direct-tcpip channel of the jump host's session.
struct JumpPump {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for JumpPump {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Chan(SshChannel, Ssh);
unsafe impl Send for Chan {}

/// Connects to the jump host and opens a tunnel to [target]; returns the socket the target's
/// session runs over, and the pump that moves the bytes.
fn open_jump(target: &NetServer) -> R<(RawFd, JumpPump)> {
    let j = jump_server(&target.jump_id).ok_or_else(|| FsError::new(t("The jump host for this server is no longer saved")))?;
    if j.type_ != Proto::Sftp || j.id == target.id {
        return Err(FsError::new(t("The jump host for this server is no longer saved")));
    }
    if !j.jump_id.is_empty() {
        return Err(FsError::new(f("{name} connects through a jump host itself. Use one hop only.", &[("name", &j.title())])));
    }
    if j.host_key.trim().is_empty() {
        return Err(FsError::new(f("Open {name} once first to confirm its host key, then try again.", &[("name", &j.title())])));
    }
    let ssh = open_session(&j, None, Role::Jump)?;
    let ch = unsafe { ssh_channel_new(ssh.0) };
    if ch.is_null() {
        return Err(FsError::new(f("{what} failed: {error}", &[("what", &t("Connecting")), ("error", &session_error(ssh.0))])));
    }
    let host = cstr(target.host.trim())?;
    let local = cstr("127.0.0.1")?;
    if unsafe { ssh_channel_open_forward(ch, host.as_ptr(), target.effective_port() as c_int, local.as_ptr(), 0) } != 0 {
        let e = session_error(ssh.0);
        unsafe { ssh_channel_free(ch) };
        return Err(connect_error(target, &e));
    }
    let mut fds = [0 as c_int; 2];
    if unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0, fds.as_mut_ptr()) } != 0 {
        unsafe {
            ssh_channel_close(ch);
            ssh_channel_free(ch);
        }
        return Err(FsError::new(t("Couldn't connect")));
    }
    let (mine, theirs) = (fds[0], fds[1]);
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let chan = Chan(ch, ssh);
    let thread = std::thread::Builder::new()
        .name("filesctrl-jump".into())
        .spawn(move || {
            let chan = chan;
            pump(chan.0, mine, &stop2);
            unsafe {
                libc::close(mine);
                ssh_channel_send_eof(chan.0);
                ssh_channel_close(chan.0);
                ssh_channel_free(chan.0);
            }
            drop(chan.1);
        })
        .map_err(|_| FsError::new(t("Couldn't connect")))?;
    Ok((theirs, JumpPump { stop, thread: Some(thread) }))
}

fn pump(ch: SshChannel, fd: RawFd, stop: &AtomicBool) {
    let mut buf = vec![0u8; 64 * 1024];
    while !stop.load(Ordering::SeqCst) {
        // Channel -> socket.
        let avail = unsafe { ssh_channel_poll_timeout(ch, 5, 0) };
        if avail == SSH_EOF || avail < 0 {
            break;
        }
        if avail > 0 {
            let n = unsafe { ssh_channel_read_nonblocking(ch, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, 0) };
            if n < 0 {
                break;
            }
            let mut off = 0;
            while off < n as usize {
                let w = unsafe { libc::write(fd, buf[off..].as_ptr() as *const c_void, n as usize - off) };
                if w <= 0 {
                    return;
                }
                off += w as usize;
            }
        } else if unsafe { ssh_channel_is_eof(ch) } != 0 {
            break;
        }
        // Socket -> channel.
        let mut p = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        if unsafe { libc::poll(&mut p, 1, 5) } > 0 {
            if p.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) == 0 {
                continue;
            }
            let r = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut c_void, buf.len()) };
            if r <= 0 {
                break;
            }
            let mut off = 0;
            while off < r as usize {
                let w = unsafe { ssh_channel_write(ch, buf[off..].as_ptr() as *const c_void, (r as usize - off) as u32) };
                if w <= 0 {
                    return;
                }
                off += w as usize;
            }
        }
    }
}

/// A live connection: the SFTP session, its SSH session, and the jump tunnel if any (dropped in
/// that order).
struct Conn {
    sftp: SftpSession,
    ssh: Option<Ssh>,
    jump: Option<JumpPump>,
    /// The server folder "/" stands for.
    root: String,
    statvfs: bool,
}
unsafe impl Send for Conn {}

impl Drop for Conn {
    fn drop(&mut self) {
        unsafe { sftp_free(self.sftp) };
        // The session closes its end of the tunnel; then the pump ends.
        self.ssh.take();
        self.jump.take();
    }
}

struct Session {
    conn: Option<Conn>,
    generation: u64,
}

pub struct SftpVfs {
    server: NetServer,
    s: Arc<Mutex<Session>>,
}

/// A failed call's errno-like code: the SFTP status, or -1 when the connection is gone.
#[derive(Debug)]
struct Fail {
    code: c_int,
    detail: String,
}

fn fail(sftp: SftpSession, ssh: SshSession) -> Fail {
    let code = unsafe { sftp_get_error(sftp) };
    let gone = unsafe { ssh_is_connected(ssh) } == 0 || code == FX_NO_CONNECTION || code == FX_CONNECTION_LOST;
    Fail { code: if gone { -1 } else { code }, detail: session_error(ssh) }
}

/// A failed call as the Android app words it.
fn describe(fl: &Fail, what: &str, path: &str) -> FsError {
    let name = format!(" ({})", paths::name(path));
    match fl.code {
        FX_NO_SUCH_FILE | FX_NO_SUCH_PATH => FsError::not_found(path),
        FX_PERMISSION_DENIED => FsError::new(f("{what} failed: permission denied{detail}", &[("what", &what), ("detail", &name)])),
        FX_FILE_ALREADY_EXISTS => FsError::kind(ErrKind::Exists, f("{what} failed: already exists{detail}", &[("what", &what), ("detail", &name)])),
        FX_WRITE_PROTECT => FsError::kind(ErrKind::ReadOnly, t("Read-only")),
        -1 => FsError::new(f("{what} failed: {error}", &[("what", &what), ("error", &if fl.detail.is_empty() { t("Connection closed").to_string() } else { fl.detail.clone() })])),
        _ => {
            let d = if fl.detail.is_empty() { format!("SFTP {}", fl.code) } else { fl.detail.clone() };
            FsError::new(f("{what} failed: {error}{detail}", &[("what", &what), ("error", &d), ("detail", &name)]))
        }
    }
}

fn attr_entry(id: &str, path: &str, a: &SftpAttributes) -> FileEntry {
    let is_dir = a.type_ == TYPE_DIRECTORY || (a.permissions & libc::S_IFMT) == libc::S_IFDIR;
    let secs = if a.mtime64 > 0 { a.mtime64 as i64 } else { a.mtime as i64 };
    let mut e = FileEntry::new(id, path, is_dir, if is_dir { 0 } else { a.size }, secs * 1000 + a.mtime_nseconds as i64 / 1_000_000);
    e.mode = a.permissions;
    e.uid = a.uid as i64;
    e.gid = a.gid as i64;
    e
}

impl SftpVfs {
    pub fn new(server: NetServer) -> Self {
        SftpVfs { server, s: Arc::new(Mutex::new(Session { conn: None, generation: 0 })) }
    }

    fn connect(&self) -> R<Conn> {
        let s = &self.server;
        let (fd, jump) = if s.jump_id.is_empty() {
            (None, None)
        } else {
            let (fd, p) = open_jump(s)?;
            (Some(fd), Some(p))
        };
        let ssh = match open_session(s, fd, Role::Target) {
            Ok(x) => x,
            Err(e) => {
                if let Some(fd) = fd {
                    // libssh didn't take the socket over: close it so the pump ends.
                    unsafe { libc::close(fd) };
                }
                return Err(e);
            }
        };
        let sftp = unsafe { sftp_new(ssh.0) };
        if sftp.is_null() || unsafe { sftp_init(sftp) } != 0 {
            let e = session_error(ssh.0);
            if !sftp.is_null() {
                unsafe { sftp_free(sftp) };
            }
            return Err(FsError::new(f("{what} failed: {error}", &[("what", &t("Connecting")), ("error", &e)])));
        }
        let mut conn = Conn { sftp, ssh: Some(ssh), jump, root: String::new(), statvfs: false };
        let ext = (cstr("statvfs@openssh.com")?, cstr("2")?);
        conn.statvfs = unsafe { sftp_extension_supported(sftp, ext.0.as_ptr(), ext.1.as_ptr()) } != 0;
        // The start folder: as saved when absolute, else from the home folder.
        let start = s.path.trim();
        let root = if start.starts_with('/') {
            paths::normalize(start).unwrap_or_else(|| "/".into())
        } else {
            let c = cstr(if start.is_empty() { "." } else { start })?;
            take_cstr(unsafe { sftp_canonicalize_path(sftp, c.as_ptr()) }).ok_or_else(|| describe(&fail(sftp, conn.ssh.as_ref().unwrap().0), t("Connecting"), start))?
        };
        conn.root = root;
        Ok(conn)
    }

    /// Runs [op] on the connection (connecting first). When the connection is gone it's dropped,
    /// and a [retry]able call is tried once more on a new one.
    fn call<T>(&self, what: &str, path: &str, retry: bool, op: impl Fn(&Conn, &str) -> Result<T, Fail>) -> R<T> {
        let mut tries = if retry { 2 } else { 1 };
        loop {
            let mut s = self.s.lock().unwrap();
            if s.conn.is_none() {
                if crate::data::lock::enabled() && crate::data::lock::is_locked() {
                    return Err(FsError::kind(ErrKind::AppLocked, t("FilesCtrl is locked. Open it and unlock it first.")));
                }
                s.conn = Some(self.connect()?);
                s.generation += 1;
            }
            let c = s.conn.as_ref().unwrap();
            let remote = self.remote(&c.root, path);
            match op(c, &remote) {
                Ok(v) => return Ok(v),
                Err(fl) => {
                    crate::debug(&format!("sftp: {what} {path}: {fl:?}"));
                    if fl.code == -1 {
                        s.conn = None;
                        tries -= 1;
                        if tries > 0 {
                            continue;
                        }
                    }
                    return Err(describe(&fl, what, path));
                }
            }
        }
    }

    fn remote(&self, root: &str, p: &str) -> String {
        let rel = paths::normalize(p).unwrap_or_else(|| "/".into());
        if rel == "/" {
            return root.to_string();
        }
        if root == "/" { rel } else { format!("{root}{rel}") }
    }

    fn vpath(&self, p: &str) -> String {
        paths::normalize(p).unwrap_or_else(|| "/".into())
    }

    fn check_write(&self) -> R<()> {
        if self.server.read_only { Err(FsError::read_only()) } else { Ok(()) }
    }

    fn ssh(c: &Conn) -> SshSession {
        c.ssh.as_ref().map(|s| s.0).unwrap_or(std::ptr::null_mut())
    }

    /// Stat ([follow] links or not), the entry for [path], plus the link target.
    fn stat_with(&self, path: &str) -> R<FileEntry> {
        let p = self.vpath(path);
        let id = self.id();
        self.call(t("Reading"), &p, true, |c, r| {
            let cr = CString::new(r).map_err(|_| Fail { code: FX_FAILURE, detail: String::new() })?;
            let l = unsafe { sftp_lstat(c.sftp, cr.as_ptr()) };
            if l.is_null() {
                return Err(fail(c.sftp, Self::ssh(c)));
            }
            let is_link = unsafe { (*l).type_ == TYPE_SYMLINK || ((*l).permissions & libc::S_IFMT) == libc::S_IFLNK };
            let mut e = attr_entry(&id, &p, unsafe { &*l });
            unsafe { sftp_attributes_free(l) };
            if is_link {
                e.is_link = true;
                e.target = take_cstr(unsafe { sftp_readlink(c.sftp, cr.as_ptr()) });
                let st = unsafe { sftp_stat(c.sftp, cr.as_ptr()) };
                if !st.is_null() {
                    let mut f2 = attr_entry(&id, &p, unsafe { &*st });
                    unsafe { sftp_attributes_free(st) };
                    f2.is_link = true;
                    f2.target = e.target.take();
                    e = f2;
                }
            }
            Ok(e)
        })
    }

    fn open_file(&self, path: &str, write: bool) -> R<SftpFile> {
        let p = self.vpath(path);
        let flags = if write { libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC } else { libc::O_RDONLY };
        let fh = self.call(if write { t("Creating") } else { t("Opening") }, &p, !write, |c, r| {
            let cr = CString::new(r).map_err(|_| Fail { code: FX_FAILURE, detail: String::new() })?;
            let fh = unsafe { sftp_open(c.sftp, cr.as_ptr(), flags, 0o644) };
            if fh.is_null() { Err(fail(c.sftp, Self::ssh(c))) } else { Ok(fh as usize) }
        })?;
        let conn_gen = self.s.lock().unwrap().generation;
        Ok(SftpFile { s: self.s.clone(), fh: fh as SftpFileP, conn_gen, pos: 0, size: 0, name: paths::name(&p), closed: false })
    }
}

struct SftpFile {
    s: Arc<Mutex<Session>>,
    fh: SftpFileP,
    conn_gen: u64,
    pos: u64,
    size: u64,
    name: String,
    closed: bool,
}
// Used by one thread at a time; every call goes through the session's Mutex.
unsafe impl Send for SftpFile {}

impl SftpFile {
    fn with<T>(&self, op: impl FnOnce(&Conn) -> T) -> std::io::Result<T> {
        if self.closed {
            return Err(std::io::Error::other(t("File closed")));
        }
        let s = self.s.lock().unwrap();
        match &s.conn {
            Some(c) if s.generation == self.conn_gen => Ok(op(c)),
            _ => Err(std::io::Error::other(t("Connection closed"))),
        }
    }
    fn close_handle(&mut self) -> Result<(), ()> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        let s = self.s.lock().unwrap();
        match &s.conn {
            Some(_) if s.generation == self.conn_gen => {
                if unsafe { sftp_close(self.fh) } == 0 {
                    Ok(())
                } else {
                    Err(())
                }
            }
            _ => Err(()),
        }
    }
}

impl Read for SftpFile {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let fh = self.fh;
        let n = buf.len().min(256 * 1024);
        let (rc, err) = self.with(|c| {
            let rc = unsafe { sftp_read(fh, buf.as_mut_ptr() as *mut c_void, n) };
            (rc, if rc < 0 { Some(fail(c.sftp, SftpVfs::ssh(c))) } else { None })
        })?;
        if rc < 0 {
            let fl = err.unwrap_or(Fail { code: FX_FAILURE, detail: String::new() });
            if fl.code == FX_EOF {
                return Ok(0);
            }
            return Err(std::io::Error::other(describe(&fl, t("Reading"), &self.name).msg));
        }
        self.pos += rc as u64;
        Ok(rc as usize)
    }
}

impl Seek for SftpFile {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        let p = match pos {
            SeekFrom::Start(o) => o as i64,
            SeekFrom::Current(o) => self.pos as i64 + o,
            SeekFrom::End(o) => self.size as i64 + o,
        };
        if p < 0 {
            return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
        }
        let fh = self.fh;
        let rc = self.with(|_| unsafe { sftp_seek64(fh, p as u64) })?;
        if rc != 0 {
            return Err(std::io::Error::other(t("Reading")));
        }
        self.pos = p as u64;
        Ok(self.pos)
    }
}

impl Write for SftpFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let fh = self.fh;
        let n = buf.len().min(256 * 1024);
        let (rc, err) = self.with(|c| {
            let rc = unsafe { sftp_write(fh, buf.as_ptr() as *const c_void, n) };
            (rc, if rc < 0 { Some(fail(c.sftp, SftpVfs::ssh(c))) } else { None })
        })?;
        if rc < 0 {
            let fl = err.unwrap_or(Fail { code: FX_FAILURE, detail: String::new() });
            return Err(std::io::Error::other(describe(&fl, t("Writing"), &self.name).msg));
        }
        self.pos += rc as u64;
        Ok(rc as usize)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Sink for SftpFile {
    fn finish(mut self: Box<Self>) -> R<()> {
        self.close_handle().map_err(|_| FsError::new(f("Connection lost while saving {name}", &[("name", &self.name)])))
    }
}

impl Drop for SftpFile {
    fn drop(&mut self) {
        let _ = self.close_handle();
    }
}

fn c_of(r: &str) -> Result<CString, Fail> {
    CString::new(r).map_err(|_| Fail { code: FX_FAILURE, detail: t("Invalid character").into() })
}

impl Vfs for SftpVfs {
    fn id(&self) -> String {
        super::registry::net_id(&self.server.id)
    }
    fn title(&self) -> String {
        self.server.title()
    }
    fn is_remote(&self) -> bool {
        true
    }
    fn can_chmod(&self) -> bool {
        !self.server.read_only
    }
    fn read_only(&self) -> bool {
        self.server.read_only
    }
    fn list(&self, dir: &str) -> R<Vec<FileEntry>> {
        let d = self.vpath(dir);
        let id = self.id();
        self.call(t("Listing"), &d, true, |c, r| {
            let cr = c_of(r)?;
            let h = unsafe { sftp_opendir(c.sftp, cr.as_ptr()) };
            if h.is_null() {
                return Err(fail(c.sftp, Self::ssh(c)));
            }
            let mut out = vec![];
            let mut links = vec![];
            loop {
                let a = unsafe { sftp_readdir(c.sftp, h) };
                if a.is_null() {
                    break;
                }
                let ar = unsafe { &*a };
                let name = if ar.name.is_null() { String::new() } else { unsafe { CStr::from_ptr(ar.name) }.to_string_lossy().to_string() };
                if name != "." && name != ".." && paths::is_safe_name(&name) {
                    let p = paths::join(&d, &name);
                    let mut e = attr_entry(&id, &p, ar);
                    if ar.type_ == TYPE_SYMLINK || (ar.permissions & libc::S_IFMT) == libc::S_IFLNK {
                        e.is_link = true;
                        links.push(out.len());
                    }
                    out.push(e);
                }
                unsafe { sftp_attributes_free(a) };
            }
            let eof = unsafe { sftp_dir_eof(h) } != 0;
            unsafe { sftp_closedir(h) };
            if !eof {
                return Err(fail(c.sftp, Self::ssh(c)));
            }
            // Links show as what they point at, with where they point.
            for i in links {
                let rp = format!("{}/{}", r.trim_end_matches('/'), out[i].name);
                let Ok(cp) = CString::new(rp) else { continue };
                let target = take_cstr(unsafe { sftp_readlink(c.sftp, cp.as_ptr()) });
                let st = unsafe { sftp_stat(c.sftp, cp.as_ptr()) };
                if !st.is_null() {
                    let mut e = attr_entry(&id, &out[i].path, unsafe { &*st });
                    unsafe { sftp_attributes_free(st) };
                    e.is_link = true;
                    out[i] = e;
                }
                out[i].target = target;
            }
            Ok(out)
        })
    }
    fn stat(&self, path: &str) -> R<FileEntry> {
        let mut e = self.stat_with(path)?;
        if self.vpath(path) == "/" {
            e.is_dir = true;
        }
        Ok(e)
    }
    fn open_read(&self, path: &str) -> R<Box<dyn Source>> {
        let st = self.stat(path)?;
        if st.is_dir {
            return Err(FsError::new(t("That's a folder")));
        }
        let mut f = self.open_file(path, false)?;
        f.size = st.size;
        Ok(Box::new(f))
    }
    fn open_write(&self, path: &str) -> R<Box<dyn Sink>> {
        self.check_write()?;
        Ok(Box::new(self.open_file(path, true)?))
    }
    fn mkdir(&self, path: &str) -> R<()> {
        self.check_write()?;
        let p = self.vpath(path);
        if self.exists(&p) {
            return Err(FsError::exists(&p));
        }
        self.call(t("Creating folder"), &p, false, |c, r| {
            let cr = c_of(r)?;
            if unsafe { sftp_mkdir(c.sftp, cr.as_ptr(), 0o755) } == 0 { Ok(()) } else { Err(fail(c.sftp, Self::ssh(c))) }
        })
    }
    fn create_file(&self, path: &str) -> R<()> {
        self.check_write()?;
        let p = self.vpath(path);
        if self.exists(&p) {
            return Err(FsError::exists(&p));
        }
        let f = self.open_file(&p, true)?;
        Box::new(f).finish()
    }
    fn delete(&self, path: &str, is_dir: bool) -> R<()> {
        self.check_write()?;
        let p = self.vpath(path);
        self.call(t("Deleting"), &p, false, |c, r| {
            let cr = c_of(r)?;
            let rc = unsafe { if is_dir { sftp_rmdir(c.sftp, cr.as_ptr()) } else { sftp_unlink(c.sftp, cr.as_ptr()) } };
            if rc == 0 {
                return Ok(());
            }
            let mut fl = fail(c.sftp, Self::ssh(c));
            // OpenSSH answers "failure" for a folder that isn't empty.
            if is_dir && fl.code == FX_FAILURE {
                fl.detail = t("Folder isn't empty").into();
            }
            Err(fl)
        })
    }
    fn rename(&self, from: &str, to: &str) -> R<()> {
        self.check_write()?;
        let (a, b) = (self.vpath(from), self.vpath(to));
        if super::taken(self, &a, &b)? {
            return Err(FsError::exists(&b));
        }
        self.rename_free(from, to)
    }
    fn rename_free(&self, from: &str, to: &str) -> R<()> {
        self.check_write()?;
        let (a, b) = (self.vpath(from), self.vpath(to));
        let rb = {
            let s = self.s.lock().unwrap();
            s.conn.as_ref().map(|c| self.remote(&c.root, &b))
        };
        let this = self;
        self.call(t("Renaming"), &a, false, |c, r| {
            let target = rb.clone().unwrap_or_else(|| this.remote(&c.root, &b));
            let (ca, cb) = (c_of(r)?, c_of(&target)?);
            if unsafe { sftp_rename(c.sftp, ca.as_ptr(), cb.as_ptr()) } == 0 { Ok(()) } else { Err(fail(c.sftp, Self::ssh(c))) }
        })
    }
    fn set_modified(&self, path: &str, ms: i64) -> R<()> {
        if self.server.read_only {
            return Ok(());
        }
        let p = self.vpath(path);
        let tv = libc::timeval { tv_sec: (ms / 1000) as _, tv_usec: ((ms % 1000) * 1000) as _ };
        self.call(t("Setting time"), &p, false, |c, r| {
            let cr = c_of(r)?;
            let times = [tv, tv];
            if unsafe { sftp_utimes(c.sftp, cr.as_ptr(), times.as_ptr()) } == 0 { Ok(()) } else { Err(fail(c.sftp, Self::ssh(c))) }
        })
    }
    fn chmod(&self, path: &str, mode: u32) -> R<()> {
        self.check_write()?;
        let p = self.vpath(path);
        self.call(t("Changing permissions"), &p, false, |c, r| {
            let cr = c_of(r)?;
            if unsafe { sftp_chmod(c.sftp, cr.as_ptr(), (mode & 0o7777) as libc::mode_t) } == 0 { Ok(()) } else { Err(fail(c.sftp, Self::ssh(c))) }
        })
    }
    fn space(&self, path: &str) -> Option<Space> {
        let p = self.vpath(path);
        self.call(t("Reading"), &p, true, |c, r| {
            if !c.statvfs {
                return Ok(None);
            }
            let cr = c_of(r)?;
            let v = unsafe { sftp_statvfs(c.sftp, cr.as_ptr()) };
            if v.is_null() {
                return Ok(None);
            }
            let st = unsafe { &*v };
            let bs = if st.f_frsize > 0 { st.f_frsize } else { st.f_bsize };
            let sp = Space { total: st.f_blocks * bs, free: st.f_bavail * bs };
            unsafe { sftp_statvfs_free(v) };
            Ok(if sp.total > 0 { Some(sp) } else { None })
        })
        .ok()
        .flatten()
    }
    fn exists(&self, path: &str) -> bool {
        let p = self.vpath(path);
        self.call(t("Reading"), &p, true, |c, r| {
            let cr = c_of(r)?;
            let a = unsafe { sftp_lstat(c.sftp, cr.as_ptr()) };
            if a.is_null() {
                return Err(fail(c.sftp, Self::ssh(c)));
            }
            unsafe { sftp_attributes_free(a) };
            Ok(())
        })
        .is_ok()
    }
    fn identity(&self, path: &str) -> Option<String> {
        self.uri(path).and_then(|u| super::place_of(&u))
    }
    fn uri(&self, path: &str) -> Option<String> {
        Some(self.server.url(path))
    }
    fn close(&self) {
        // Waits for any running call, then disconnects (and the jump tunnel with it).
        self.s.lock().unwrap().conn = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprints_and_errors() {
        assert!(same_fingerprint("SHA256:abc=", "SHA256:abc"));
        assert!(!same_fingerprint("", "SHA256:abc"));
        assert!(!same_fingerprint("SHA256:abd", "SHA256:abc"));
        let e = describe(&Fail { code: FX_NO_SUCH_FILE, detail: String::new() }, "Reading", "/a/b");
        assert!(e.is_not_found());
        let e = describe(&Fail { code: FX_PERMISSION_DENIED, detail: String::new() }, "Listing", "/a/b");
        assert_eq!(e.msg, "Listing failed: permission denied (b)");
        let s = NetServer { host: "h".into(), port: 2222, ..Default::default() };
        assert!(connect_error(&s, "Connection refused").msg.contains("Is SSH running?"));
    }

    /// A relay on 127.0.0.1 that cuts the connection once [limit] bytes went by (0: never).
    fn relay(to: u16, limit: Arc<std::sync::atomic::AtomicU64>) -> u16 {
        use std::net::{Shutdown, TcpListener, TcpStream};
        use std::sync::atomic::{AtomicU64, Ordering};
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for a in l.incoming() {
                let a = a.unwrap();
                let b = TcpStream::connect(("127.0.0.1", to)).unwrap();
                let seen = Arc::new(AtomicU64::new(0));
                for (mut r, mut w) in [(a.try_clone().unwrap(), b.try_clone().unwrap()), (b, a)] {
                    let (seen, limit) = (seen.clone(), limit.clone());
                    std::thread::spawn(move || {
                        let mut buf = [0u8; 16384];
                        loop {
                            let n = r.read(&mut buf).unwrap_or(0);
                            let max = limit.load(Ordering::SeqCst);
                            let cut = max > 0 && seen.fetch_add(n as u64, Ordering::SeqCst) + n as u64 > max;
                            if n == 0 || cut || w.write_all(&buf[..n]).is_err() {
                                let _ = (r.shutdown(Shutdown::Both), w.shutdown(Shutdown::Both));
                                return;
                            }
                        }
                    });
                }
            }
        });
        port
    }

    /// Moves to and from that sshd while the connection breaks halfway, and "Try again" after it.
    #[test]
    fn moves_that_break_halfway() {
        use crate::fs::Location;
        use crate::ops::{self, Conflict, State};
        use std::sync::atomic::{AtomicU64, Ordering};
        let Ok(spec) = std::env::var("FILESCTRL_TEST_SFTP") else { return };
        let parts: Vec<&str> = spec.split('|').collect();
        let limit = Arc::new(AtomicU64::new(0));
        let port = relay(parts[0].parse().unwrap(), limit.clone());
        let dir = format!("{}.cut", parts[2]);
        std::fs::create_dir_all(format!("{dir}/there")).unwrap();
        std::fs::create_dir_all(format!("{dir}/here/d")).unwrap();
        let user = gtk::glib::user_name().to_string_lossy().to_string();
        let mut s = NetServer { id: "sftpcut".into(), type_: Proto::Sftp, host: "127.0.0.1".into(), port, username: user, private_key: std::fs::read_to_string(parts[1]).unwrap(), path: format!("{dir}/there"), timeout_sec: 5, ..Default::default() };
        let ErrKind::Untrusted(u) = SftpVfs::new(s.clone()).list("/").unwrap_err().kind else { panic!() };
        s.host_key = u.fingerprint;
        let v = Arc::new(SftpVfs::new(s));
        super::super::registry::put("sftpcut", v.clone());
        let done = |before: Vec<u64>| loop {
            std::thread::sleep(std::time::Duration::from_millis(50));
            let t = ops::tasks().into_iter().find(|t| !before.contains(&t.id)).unwrap();
            if t.state != State::Running {
                return t;
            }
        };
        let ids = || ops::tasks().iter().map(|t| t.id).collect::<Vec<_>>();
        let data: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let (first, second) = (format!("{dir}/here/d/1.bin"), format!("{dir}/here/d/2.bin"));
        std::fs::write(&first, &data[..500_000]).unwrap();
        std::fs::write(&second, &data).unwrap();
        // Up: the second file breaks, nothing leaves the phone.
        limit.store(1_500_000, Ordering::SeqCst);
        let b = ids();
        ops::paste(vec![super::super::local::LocalVfs.stat(&format!("{dir}/here/d")).unwrap()], Location::new("net:sftpcut", "/"), true, Conflict::KeepBoth);
        let t = done(b);
        println!("up, cut: {:?} {:?}", t.state, t.error);
        assert_eq!(t.state, State::Failed);
        assert_eq!((std::fs::read(&first).unwrap().len(), std::fs::read(&second).unwrap() == data), (500_000, true));
        // Try again, now the line holds.
        limit.store(0, Ordering::SeqCst);
        let b = ids();
        ops::retry(t.id);
        let t = done(b);
        assert_eq!(t.state, State::Done, "{t:?}");
        assert!(!std::path::Path::new(&format!("{dir}/here/d")).exists());
        assert!(std::fs::read(format!("{dir}/there/d/2.bin")).unwrap() == data);
        // Down: breaks, and nothing leaves the server.
        limit.store(1_500_000, Ordering::SeqCst);
        v.close();
        let e = v.stat("/d").unwrap();
        let b = ids();
        ops::paste(vec![e], Location::local(format!("{dir}/here")), true, Conflict::KeepBoth);
        let t = done(b);
        println!("down, cut: {:?} {:?}", t.state, t.error);
        assert_eq!(t.state, State::Failed);
        assert!(std::fs::read(format!("{dir}/there/d/2.bin")).unwrap() == data);
        limit.store(0, Ordering::SeqCst);
        let b = ids();
        ops::retry(t.id);
        assert_eq!(done(b).state, State::Done);
        assert!(std::fs::read(&second).unwrap() == data && !std::path::Path::new(&format!("{dir}/there/d")).exists());
    }

    /// Against a throwaway sshd on this PC (scripts/test-sftp.sh sets FILESCTRL_TEST_SFTP to
    /// "port|key file|folder"): the host key flow, files in that folder only, and a jump host.
    #[test]
    fn against_test_server() {
        let Ok(spec) = std::env::var("FILESCTRL_TEST_SFTP") else { return };
        let parts: Vec<&str> = spec.split('|').collect();
        let (port, key_file, dir) = (parts[0].parse::<u16>().unwrap(), parts[1], parts[2]);
        let key = std::fs::read_to_string(key_file).unwrap();
        let user = gtk::glib::user_name().to_string_lossy().to_string();
        let mut s = NetServer { id: "sftptest".into(), type_: Proto::Sftp, host: "127.0.0.1".into(), port, username: user, private_key: key, path: dir.into(), timeout_sec: 5, ..Default::default() };
        // Not trusted yet: the fingerprint comes back, nothing else happens.
        let e = SftpVfs::new(s.clone()).list("/").unwrap_err();
        let ErrKind::Untrusted(u) = e.kind.clone() else { panic!("{e:?}") };
        assert!(u.fingerprint.starts_with("SHA256:") && !u.certificate);
        // Another key saved: refused.
        s.host_key = "SHA256:AAAA".into();
        let e = SftpVfs::new(s.clone()).list("/").unwrap_err();
        assert!(e.msg.contains("identity changed"), "{e}");
        s.host_key = u.fingerprint.clone();
        let v = SftpVfs::new(s.clone());
        assert!(v.list("/").unwrap().is_empty());
        v.mkdir("/sub").unwrap();
        assert!(v.mkdir("/sub").is_err());
        let mut w = v.open_write("/sub/hello.txt").unwrap();
        w.write_all(b"hello sftp").unwrap();
        w.finish().unwrap();
        let mut r = v.open_read("/sub/hello.txt").unwrap();
        r.seek(SeekFrom::Start(6)).unwrap();
        let mut out = String::new();
        r.read_to_string(&mut out).unwrap();
        assert_eq!(out, "sftp");
        drop(r);
        let st = v.stat("/sub/hello.txt").unwrap();
        assert_eq!(st.size, 10);
        v.set_modified("/sub/hello.txt", 1_600_000_000_000).unwrap();
        assert_eq!(v.stat("/sub/hello.txt").unwrap().modified / 1000, 1_600_000_000);
        v.chmod("/sub/hello.txt", 0o600).unwrap();
        assert_eq!(v.stat("/sub/hello.txt").unwrap().perms(), 0o600);
        std::os::unix::fs::symlink("hello.txt", format!("{dir}/sub/link")).unwrap();
        let l = v.list("/sub").unwrap();
        let link = l.iter().find(|e| e.name == "link").unwrap();
        assert!(link.is_link && !link.is_dir && link.target.as_deref() == Some("hello.txt"));
        v.rename("/sub/hello.txt", "/sub/b.txt").unwrap();
        assert!(v.exists("/sub/b.txt") && !v.exists("/sub/hello.txt"));
        assert!(v.space("/").is_some());
        // Through a jump host (the same server, saved as another one).
        let jump = NetServer { id: "sftpjump".into(), name: "Jump".into(), host_key: u.fingerprint.clone(), path: String::new(), ..s.clone() };
        TEST_SERVERS.lock().unwrap().push(jump);
        let mut via = NetServer { id: "sftpvia".into(), jump_id: "sftpjump".into(), ..s.clone() };
        let v2 = SftpVfs::new(via.clone());
        assert_eq!(v2.list("/sub").unwrap().len(), 2);
        let mut r = v2.open_read("/sub/b.txt").unwrap();
        let mut out = String::new();
        r.read_to_string(&mut out).unwrap();
        assert_eq!(out, "hello sftp");
        drop(r);
        v2.close();
        // A jump host whose key changed is refused with its own message.
        TEST_SERVERS.lock().unwrap()[0].host_key = "SHA256:BBBB".into();
        let e = SftpVfs::new(via.clone()).list("/").unwrap_err();
        assert!(e.msg.contains("jump host Jump has changed"), "{e}");
        via.jump_id = "gone".into();
        assert!(SftpVfs::new(via).list("/").unwrap_err().msg.contains("no longer saved"));
        v.delete("/sub/link", false).unwrap();
        v.delete("/sub/b.txt", false).unwrap();
        v.delete("/sub", true).unwrap();
        v.close();
    }
}
