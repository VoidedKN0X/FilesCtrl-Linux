// SPDX-License-Identifier: GPL-3.0-only
//! NFS servers through libnfs (NfsVfs.kt, NfsSession.kt): NFSv3 and NFSv4 with the uid/gid the
//! user chose, the NFS and mount ports, and a timeout. One libnfs context per server, used by one
//! call at a time; it connects when first used and again after the connection was lost.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::{Arc, Mutex};

use super::{ErrKind, FileEntry, FsError, R, Sink, Source, Space, Vfs, paths};
use crate::data::servers::NetServer;
use crate::i18n::{f, t};

// ---------- libnfs (sync API) ----------

#[repr(C)]
struct NfsContext {
    _p: [u8; 0],
}
#[repr(C)]
struct NfsFh {
    _p: [u8; 0],
}
#[repr(C)]
struct NfsDir {
    _p: [u8; 0],
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct NfsStat64 {
    dev: u64,
    ino: u64,
    mode: u64,
    nlink: u64,
    uid: u64,
    gid: u64,
    rdev: u64,
    size: u64,
    blksize: u64,
    blocks: u64,
    atime: u64,
    mtime: u64,
    ctime: u64,
    atime_nsec: u64,
    mtime_nsec: u64,
    ctime_nsec: u64,
    used: u64,
}

#[repr(C)]
#[allow(dead_code)]
struct NfsDirent {
    next: *mut NfsDirent,
    name: *mut c_char,
    inode: u64,
    type_: u32,
    mode: u32,
    size: u64,
    atime: libc::timeval,
    mtime: libc::timeval,
    ctime: libc::timeval,
    uid: u32,
    gid: u32,
    nlink: u32,
    dev: u64,
    rdev: u64,
    blksize: u64,
    blocks: u64,
    used: u64,
    atime_nsec: u32,
    mtime_nsec: u32,
    ctime_nsec: u32,
}

#[repr(C)]
#[derive(Default)]
struct NfsStatvfs64 {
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

#[repr(C)]
struct ExportNode {
    ex_dir: *mut c_char,
    ex_groups: *mut c_void,
    ex_next: *mut ExportNode,
}

#[repr(C)]
struct ServerList {
    next: *mut ServerList,
    addr: *mut c_char,
}

unsafe extern "C" {
    fn nfs_init_context() -> *mut NfsContext;
    fn nfs_destroy_context(nfs: *mut NfsContext);
    fn nfs_get_error(nfs: *mut NfsContext) -> *mut c_char;
    fn nfs_set_uid(nfs: *mut NfsContext, uid: c_int);
    fn nfs_set_gid(nfs: *mut NfsContext, gid: c_int);
    fn nfs_set_version(nfs: *mut NfsContext, version: c_int) -> c_int;
    fn nfs_set_nfsport(nfs: *mut NfsContext, port: c_int);
    fn nfs_set_mountport(nfs: *mut NfsContext, port: c_int);
    fn nfs_set_timeout(nfs: *mut NfsContext, ms: c_int);
    fn nfs_set_readonly(nfs: *mut NfsContext, ro: c_int);
    fn nfs_mount(nfs: *mut NfsContext, server: *const c_char, export: *const c_char) -> c_int;
    fn nfs_umount(nfs: *mut NfsContext) -> c_int;
    fn nfs_stat64(nfs: *mut NfsContext, path: *const c_char, st: *mut NfsStat64) -> c_int;
    fn nfs_lstat64(nfs: *mut NfsContext, path: *const c_char, st: *mut NfsStat64) -> c_int;
    fn nfs_open(nfs: *mut NfsContext, path: *const c_char, flags: c_int, fh: *mut *mut NfsFh) -> c_int;
    fn nfs_creat(nfs: *mut NfsContext, path: *const c_char, mode: c_int, fh: *mut *mut NfsFh) -> c_int;
    fn nfs_close(nfs: *mut NfsContext, fh: *mut NfsFh) -> c_int;
    fn nfs_pread(nfs: *mut NfsContext, fh: *mut NfsFh, buf: *mut c_void, count: usize, offset: u64) -> c_int;
    fn nfs_pwrite(nfs: *mut NfsContext, fh: *mut NfsFh, buf: *const c_void, count: usize, offset: u64) -> c_int;
    fn nfs_mkdir(nfs: *mut NfsContext, path: *const c_char) -> c_int;
    fn nfs_rmdir(nfs: *mut NfsContext, path: *const c_char) -> c_int;
    fn nfs_unlink(nfs: *mut NfsContext, path: *const c_char) -> c_int;
    fn nfs_rename(nfs: *mut NfsContext, from: *const c_char, to: *const c_char) -> c_int;
    fn nfs_chmod(nfs: *mut NfsContext, path: *const c_char, mode: c_int) -> c_int;
    fn nfs_utimes(nfs: *mut NfsContext, path: *const c_char, times: *mut libc::timeval) -> c_int;
    fn nfs_statvfs64(nfs: *mut NfsContext, path: *const c_char, st: *mut NfsStatvfs64) -> c_int;
    fn nfs_readlink(nfs: *mut NfsContext, path: *const c_char, buf: *mut c_char, size: c_int) -> c_int;
    fn nfs_opendir(nfs: *mut NfsContext, path: *const c_char, dir: *mut *mut NfsDir) -> c_int;
    fn nfs_readdir(nfs: *mut NfsContext, dir: *mut NfsDir) -> *mut NfsDirent;
    fn nfs_closedir(nfs: *mut NfsContext, dir: *mut NfsDir);
    fn mount_getexports_timeout(server: *const c_char, timeout: c_int) -> *mut ExportNode;
    fn mount_free_export_list(exports: *mut ExportNode);
    fn nfs_find_local_servers() -> *mut ServerList;
    fn free_nfs_srvr_list(srv: *mut ServerList);
}

const NF3DIR: u32 = 2;
const NF3LNK: u32 = 5;
/// The most read or written in one call.
const CHUNK: usize = 1 << 20;

fn cstr(s: &str) -> R<CString> {
    CString::new(s).map_err(|_| FsError::new(t("Invalid character")))
}

/// The export as libnfs wants it: absolute, "/" when empty.
pub fn normalise_export(e: &str) -> String {
    let t = e.trim();
    if t.is_empty() {
        "/".into()
    } else if t.starts_with('/') {
        t.to_string()
    } else {
        format!("/{t}")
    }
}

fn strerror(errno: i32) -> String {
    unsafe { CStr::from_ptr(libc::strerror(errno)).to_string_lossy().to_string() }
}

/// Errors that mean the connection is gone (reconnecting may help).
fn is_connection_error(errno: i32) -> bool {
    [libc::ETIMEDOUT, libc::ENOTCONN, libc::EPIPE, libc::ECONNRESET, libc::ECONNREFUSED, libc::ESTALE, libc::EHOSTUNREACH, libc::ENETUNREACH].contains(&errno)
}

/// A failed call, as NfsSession.describe words it.
pub fn describe(errno: i32, what: &str, path: Option<&str>) -> FsError {
    if errno == libc::ENOENT {
        return match path {
            Some(p) => FsError::not_found(p),
            None => FsError::kind(ErrKind::NotFound, t("Not found")),
        };
    }
    let friendly = match errno {
        libc::EACCES | libc::EPERM => t("Permission denied").to_string(),
        libc::EEXIST => t("Already exists").to_string(),
        libc::ENOTEMPTY => t("Folder isn't empty").to_string(),
        libc::EROFS => t("The share is read-only").to_string(),
        libc::ENOSPC => t("No space left on the server").to_string(),
        libc::EDQUOT => t("Quota exceeded").to_string(),
        libc::ETIMEDOUT => t("The server stopped responding").to_string(),
        libc::ENAMETOOLONG => t("Name is too long").to_string(),
        libc::EISDIR => t("That's a folder").to_string(),
        libc::ENOTDIR => t("Not a folder").to_string(),
        libc::ESTALE => t("The file changed on the server; refresh and try again").to_string(),
        e => strerror(e),
    };
    let where_ = path.map(|p| format!(" ({})", paths::name(p))).unwrap_or_default();
    let kind = match errno {
        libc::EEXIST => ErrKind::Exists,
        libc::ENOTEMPTY => ErrKind::NotEmpty,
        libc::EROFS => ErrKind::ReadOnly,
        _ => ErrKind::Other,
    };
    FsError::kind(kind, f("{what} failed: {error}{detail}", &[("what", &what), ("error", &friendly), ("detail", &where_)]))
}

/// A failed mount, with a hint at the usual cause.
pub fn describe_mount(errno: i32, version: u32, detail: &str) -> FsError {
    let v = if version == 42 { "NFSv4.2".to_string() } else { format!("NFSv{version}") };
    let hint = match errno {
        libc::EACCES | libc::EPERM => Some(t("The server refused the mount. Check that the export allows this phone's IP address and has the \"insecure\" option, since apps that don't run as root can't use the privileged ports some servers require.")),
        libc::ENOENT => Some(t("The export path doesn't exist on the server.")),
        libc::ETIMEDOUT => Some(t("No answer from the server. Check the address and that you're on the same network.")),
        libc::ECONNREFUSED => Some(if version == 3 { t("Connection refused. Is NFS (and rpcbind/portmap on port 111) running? An NFSv4-only server needs version NFSv4.") } else { t("Connection refused on the NFS port (usually 2049).") }),
        libc::EHOSTUNREACH | libc::ENETUNREACH => Some(t("The server can't be reached from this network.")),
        _ => None,
    };
    let base = format!("{v}: {}", if detail.trim().is_empty() { strerror(errno) } else { detail.trim().to_string() });
    FsError::new(match hint {
        Some(h) => format!("{base}\n\n{h}"),
        None => base,
    })
}

struct Ctx(*mut NfsContext);
// One thread at a time uses it (behind the Mutex).
unsafe impl Send for Ctx {}

impl Ctx {
    fn error(&self) -> String {
        unsafe {
            let p = nfs_get_error(self.0);
            if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().to_string() }
        }
    }
}

impl Drop for Ctx {
    fn drop(&mut self) {
        unsafe {
            nfs_umount(self.0);
            nfs_destroy_context(self.0);
        }
    }
}

struct Session {
    ctx: Option<Ctx>,
    /// Counts connections, so a file opened on an old one isn't used on a new one.
    generation: u64,
}

pub struct NfsVfs {
    server: NetServer,
    s: Arc<Mutex<Session>>,
}

fn stat_call(h: *mut NfsContext, c: &CString, follow: bool) -> Result<NfsStat64, i32> {
    let mut s = NfsStat64::default();
    let rc = unsafe { if follow { nfs_stat64(h, c.as_ptr(), &mut s) } else { nfs_lstat64(h, c.as_ptr(), &mut s) } };
    if rc < 0 { Err(-rc) } else { Ok(s) }
}

fn rc0(rc: c_int) -> Result<(), i32> {
    if rc < 0 { Err(-rc) } else { Ok(()) }
}

impl NfsVfs {
    pub fn new(server: NetServer) -> Self {
        NfsVfs { server, s: Arc::new(Mutex::new(Session { ctx: None, generation: 0 })) }
    }

    fn connect(&self) -> R<Ctx> {
        let s = &self.server;
        let versions: Vec<u32> = match s.version {
            3 | 4 | 42 => vec![s.version],
            // Auto: v3 is the most widely exported; v4 for servers without rpcbind.
            _ => vec![3, 4],
        };
        let host = cstr(s.host.trim())?;
        let export = cstr(&normalise_export(&s.path))?;
        let mut first: Option<FsError> = None;
        for v in versions {
            let h = unsafe { nfs_init_context() };
            if h.is_null() {
                return Err(FsError::new(t("Couldn't start the NFS client")));
            }
            unsafe {
                nfs_set_version(h, if v == 3 { 3 } else { 4 });
                nfs_set_uid(h, s.uid as c_int);
                nfs_set_gid(h, s.gid as c_int);
                if s.port > 0 {
                    nfs_set_nfsport(h, s.port as c_int);
                }
                if s.mount_port > 0 {
                    nfs_set_mountport(h, s.mount_port as c_int);
                }
                nfs_set_timeout(h, (s.timeout_sec.clamp(2, 120) * 1000) as c_int);
                if s.read_only {
                    nfs_set_readonly(h, 1);
                }
            }
            let rc = unsafe { nfs_mount(h, host.as_ptr(), export.as_ptr()) };
            if rc == 0 {
                return Ok(Ctx(h));
            }
            let detail = unsafe {
                let p = nfs_get_error(h);
                if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().to_string() }
            };
            crate::debug(&format!("nfs: mount v{v}: {rc} {detail}"));
            // Never mounted: only destroyed.
            unsafe { nfs_destroy_context(h) };
            first.get_or_insert(describe_mount(-rc, v, &detail));
        }
        Err(first.unwrap_or_else(|| FsError::new(t("Couldn't connect"))))
    }

    /// Runs [op] on the connection (connecting first). A connection error drops the connection,
    /// and a [retry]able call is tried once more on a new one.
    fn call<T>(&self, what: &str, path: Option<&str>, retry: bool, op: impl Fn(*mut NfsContext) -> Result<T, i32>) -> R<T> {
        let mut tries = if retry { 2 } else { 1 };
        loop {
            let mut s = self.s.lock().unwrap();
            if s.ctx.is_none() {
                if crate::data::lock::enabled() && crate::data::lock::is_locked() {
                    return Err(FsError::kind(ErrKind::AppLocked, t("FilesCtrl is locked. Open it and unlock it first.")));
                }
                s.ctx = Some(self.connect()?);
                s.generation += 1;
            }
            let h = s.ctx.as_ref().unwrap().0;
            match op(h) {
                Ok(v) => return Ok(v),
                Err(errno) => {
                    let detail = s.ctx.as_ref().unwrap().error();
                    crate::debug(&format!("nfs: {what} {path:?}: {errno} {detail}"));
                    if is_connection_error(errno) {
                        s.ctx = None;
                        tries -= 1;
                        if tries > 0 {
                            continue;
                        }
                    }
                    return Err(describe(errno, what, path));
                }
            }
        }
    }

    fn path(&self, p: &str) -> String {
        paths::normalize(p).unwrap_or_else(|| "/".into())
    }

    fn entry(&self, path: &str, st: &NfsStat64, is_link: bool, target: Option<String>) -> FileEntry {
        let is_dir = (st.mode as u32 & libc::S_IFMT) == libc::S_IFDIR;
        let mut e = FileEntry::new(&self.id(), path, is_dir, if is_dir { 0 } else { st.size }, (st.mtime as i64) * 1000 + (st.mtime_nsec as i64) / 1_000_000);
        e.mode = st.mode as u32;
        e.uid = st.uid as i64;
        e.gid = st.gid as i64;
        e.is_link = is_link;
        e.target = target;
        e
    }

    fn check_write(&self) -> R<()> {
        if self.server.read_only { Err(FsError::read_only()) } else { Ok(()) }
    }

    fn readlink(&self, path: &str) -> Option<String> {
        let c = cstr(path).ok()?;
        self.call(t("Reading link"), Some(path), false, |h| {
            let mut buf = vec![0 as c_char; 4096];
            rc0(unsafe { nfs_readlink(h, c.as_ptr(), buf.as_mut_ptr(), buf.len() as c_int - 1) })?;
            Ok(unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().to_string())
        })
        .ok()
    }

    fn file(&self, fh: usize, size: u64, path: &str) -> NfsFile {
        let conn_gen = self.s.lock().unwrap().generation;
        NfsFile { s: self.s.clone(), fh: fh as *mut NfsFh, conn_gen, pos: 0, size, name: paths::name(path), closed: false }
    }
}

/// The exports a server offers (mount protocol), for "List the server's exports".
pub fn list_exports(host: &str, timeout: u32) -> R<Vec<String>> {
    let c = cstr(host.trim())?;
    let list = unsafe { mount_getexports_timeout(c.as_ptr(), (timeout.clamp(2, 120) * 1000) as c_int) };
    if list.is_null() {
        return Err(FsError::new(t("Couldn't list exports. The server may be NFSv4-only or block the mount service; type the path instead.")));
    }
    let mut out = vec![];
    let mut p = list;
    while !p.is_null() {
        unsafe {
            if !(*p).ex_dir.is_null() {
                out.push(CStr::from_ptr((*p).ex_dir).to_string_lossy().to_string());
            }
            p = (*p).ex_next;
        }
    }
    unsafe { mount_free_export_list(list) };
    out.sort();
    out.dedup();
    Ok(out)
}

/// NFS servers that answer on this network ("Find NFS servers"); only when the user asks.
pub fn find_servers() -> Vec<String> {
    let list = unsafe { nfs_find_local_servers() };
    let mut out = vec![];
    let mut p = list;
    while !p.is_null() {
        unsafe {
            if !(*p).addr.is_null() {
                out.push(CStr::from_ptr((*p).addr).to_string_lossy().to_string());
            }
            p = (*p).next;
        }
    }
    if !list.is_null() {
        unsafe { free_nfs_srvr_list(list) };
    }
    out.sort();
    out.dedup();
    out
}

/// An open file: reads at an offset (seekable) or writes in order.
struct NfsFile {
    s: Arc<Mutex<Session>>,
    fh: *mut NfsFh,
    conn_gen: u64,
    pos: u64,
    size: u64,
    name: String,
    closed: bool,
}
// Used by one thread at a time; every call goes through the session's Mutex.
unsafe impl Send for NfsFile {}

impl NfsFile {
    fn close_handle(&mut self) -> Result<(), i32> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        let s = self.s.lock().unwrap();
        match &s.ctx {
            Some(c) if s.generation == self.conn_gen => rc0(unsafe { nfs_close(c.0, self.fh) }),
            // The connection it belonged to is gone (and the handle with it).
            _ => Err(libc::ENOTCONN),
        }
    }
    fn with<T>(&self, op: impl FnOnce(*mut NfsContext) -> T) -> std::io::Result<T> {
        if self.closed {
            return Err(std::io::Error::other(t("File closed")));
        }
        let s = self.s.lock().unwrap();
        match &s.ctx {
            Some(c) if s.generation == self.conn_gen => Ok(op(c.0)),
            _ => Err(std::io::Error::other(t("Connection closed"))),
        }
    }
}

impl Read for NfsFile {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = buf.len().min(CHUNK);
        if n == 0 {
            return Ok(0);
        }
        let (fh, pos) = (self.fh, self.pos);
        let rc = self.with(|h| unsafe { nfs_pread(h, fh, buf.as_mut_ptr() as *mut c_void, n, pos) })?;
        if rc < 0 {
            return Err(std::io::Error::other(describe(-rc, t("Reading"), Some(&self.name)).msg));
        }
        self.pos += rc as u64;
        Ok(rc as usize)
    }
}

impl Seek for NfsFile {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        let p = match pos {
            SeekFrom::Start(o) => o as i64,
            SeekFrom::Current(o) => self.pos as i64 + o,
            SeekFrom::End(o) => self.size as i64 + o,
        };
        if p < 0 {
            return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
        }
        self.pos = p as u64;
        Ok(self.pos)
    }
}

impl Write for NfsFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = buf.len().min(CHUNK);
        if n == 0 {
            return Ok(0);
        }
        let (fh, pos) = (self.fh, self.pos);
        let rc = self.with(|h| unsafe { nfs_pwrite(h, fh, buf.as_ptr() as *const c_void, n, pos) })?;
        if rc < 0 {
            return Err(std::io::Error::other(describe(-rc, t("Writing"), Some(&self.name)).msg));
        }
        self.pos += rc as u64;
        Ok(rc as usize)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Sink for NfsFile {
    fn finish(mut self: Box<Self>) -> R<()> {
        match self.close_handle() {
            Ok(()) => Ok(()),
            Err(libc::ENOTCONN) => Err(FsError::new(f("Connection lost while saving {name}", &[("name", &self.name)]))),
            Err(e) => Err(describe(e, t("Saving"), Some(&self.name))),
        }
    }
}

impl Drop for NfsFile {
    fn drop(&mut self) {
        let _ = self.close_handle();
    }
}

impl Vfs for NfsVfs {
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
        let dir = self.path(dir);
        let c = cstr(&dir)?;
        let raw = self.call(t("Listing"), Some(&dir), true, |h| {
            let mut d: *mut NfsDir = std::ptr::null_mut();
            rc0(unsafe { nfs_opendir(h, c.as_ptr(), &mut d) })?;
            let mut out = vec![];
            loop {
                let e = unsafe { nfs_readdir(h, d) };
                if e.is_null() {
                    break;
                }
                let e = unsafe { &*e };
                if e.name.is_null() {
                    continue;
                }
                let name = unsafe { CStr::from_ptr(e.name) }.to_string_lossy().to_string();
                // The type comes in `type` (NF3DIR, …), the permissions in `mode`.
                let fmt = match e.type_ {
                    NF3DIR => libc::S_IFDIR,
                    NF3LNK => libc::S_IFLNK,
                    _ => libc::S_IFREG,
                };
                let st = NfsStat64 { mode: (e.mode as u64 & 0o7777) | fmt as u64, uid: e.uid as u64, gid: e.gid as u64, size: e.size, mtime: e.mtime.tv_sec as u64, mtime_nsec: e.mtime_nsec as u64, ..Default::default() };
                out.push((name, st));
            }
            unsafe { nfs_closedir(h, d) };
            Ok(out)
        })?;
        let mut out = vec![];
        for (name, st) in raw {
            if name == "." || name == ".." || !paths::is_safe_name(&name) {
                continue;
            }
            let p = paths::join(&dir, &name);
            if (st.mode as u32 & libc::S_IFMT) == libc::S_IFLNK {
                // Links show as what they point at.
                let target = self.readlink(&p);
                let cp = cstr(&p)?;
                let followed = self.call(t("Reading"), Some(&p), false, |h| stat_call(h, &cp, true)).ok();
                out.push(self.entry(&p, followed.as_ref().unwrap_or(&st), true, target));
            } else {
                out.push(self.entry(&p, &st, false, None));
            }
        }
        Ok(out)
    }
    fn stat(&self, path: &str) -> R<FileEntry> {
        let p = self.path(path);
        let c = cstr(&p)?;
        let lst = self.call(t("Reading"), Some(&p), true, |h| stat_call(h, &c, false))?;
        if (lst.mode as u32 & libc::S_IFMT) == libc::S_IFLNK {
            let target = self.readlink(&p);
            let st = self.call(t("Reading"), Some(&p), false, |h| stat_call(h, &c, true)).unwrap_or(lst);
            return Ok(self.entry(&p, &st, true, target));
        }
        let mut e = self.entry(&p, &lst, false, None);
        if p == "/" {
            e.is_dir = true;
        }
        Ok(e)
    }
    fn open_read(&self, path: &str) -> R<Box<dyn Source>> {
        let p = self.path(path);
        let st = self.stat(&p)?;
        if st.is_dir {
            return Err(FsError::new(t("That's a folder")));
        }
        let c = cstr(&p)?;
        let fh = self.call(t("Opening"), Some(&p), true, |h| {
            let mut fh: *mut NfsFh = std::ptr::null_mut();
            rc0(unsafe { nfs_open(h, c.as_ptr(), libc::O_RDONLY, &mut fh) })?;
            Ok(fh as usize)
        })?;
        Ok(Box::new(self.file(fh, st.size, &p)))
    }
    fn open_write(&self, path: &str) -> R<Box<dyn Sink>> {
        self.check_write()?;
        let p = self.path(path);
        let c = cstr(&p)?;
        let fh = self.call(t("Creating"), Some(&p), false, |h| {
            let mut fh: *mut NfsFh = std::ptr::null_mut();
            let rc = unsafe {
                let r = nfs_open(h, c.as_ptr(), libc::O_WRONLY | libc::O_TRUNC, &mut fh);
                if r == -libc::ENOENT { nfs_creat(h, c.as_ptr(), 0o644, &mut fh) } else { r }
            };
            rc0(rc)?;
            Ok(fh as usize)
        })?;
        Ok(Box::new(self.file(fh, 0, &p)))
    }
    fn mkdir(&self, path: &str) -> R<()> {
        self.check_write()?;
        let p = self.path(path);
        let c = cstr(&p)?;
        self.call(t("Creating folder"), Some(&p), false, |h| rc0(unsafe { nfs_mkdir(h, c.as_ptr()) }))
    }
    fn create_file(&self, path: &str) -> R<()> {
        self.check_write()?;
        let p = self.path(path);
        if self.exists(&p) {
            return Err(FsError::exists(&p));
        }
        let c = cstr(&p)?;
        self.call(t("Creating file"), Some(&p), false, |h| {
            let mut fh: *mut NfsFh = std::ptr::null_mut();
            rc0(unsafe { nfs_creat(h, c.as_ptr(), 0o644, &mut fh) })?;
            rc0(unsafe { nfs_close(h, fh) })
        })
    }
    fn delete(&self, path: &str, is_dir: bool) -> R<()> {
        self.check_write()?;
        let p = self.path(path);
        let c = cstr(&p)?;
        self.call(t("Deleting"), Some(&p), false, |h| rc0(unsafe { if is_dir { nfs_rmdir(h, c.as_ptr()) } else { nfs_unlink(h, c.as_ptr()) } }))
    }
    fn rename(&self, from: &str, to: &str) -> R<()> {
        self.check_write()?;
        let (a, b) = (self.path(from), self.path(to));
        if super::taken(self, &a, &b)? {
            return Err(FsError::exists(&b));
        }
        self.rename_free(from, to)
    }
    fn rename_free(&self, from: &str, to: &str) -> R<()> {
        self.check_write()?;
        let (a, b) = (self.path(from), self.path(to));
        let (ca, cb) = (cstr(&a)?, cstr(&b)?);
        self.call(t("Renaming"), Some(&a), false, |h| rc0(unsafe { nfs_rename(h, ca.as_ptr(), cb.as_ptr()) }))
    }
    fn set_modified(&self, path: &str, ms: i64) -> R<()> {
        if self.server.read_only {
            return Ok(());
        }
        let p = self.path(path);
        let c = cstr(&p)?;
        let tv = libc::timeval { tv_sec: (ms / 1000) as _, tv_usec: ((ms % 1000) * 1000) as _ };
        self.call(t("Setting time"), Some(&p), false, |h| {
            let mut times = [tv, tv];
            rc0(unsafe { nfs_utimes(h, c.as_ptr(), times.as_mut_ptr()) })
        })
    }
    fn chmod(&self, path: &str, mode: u32) -> R<()> {
        self.check_write()?;
        let p = self.path(path);
        let c = cstr(&p)?;
        self.call(t("Changing permissions"), Some(&p), false, |h| rc0(unsafe { nfs_chmod(h, c.as_ptr(), (mode & 0o7777) as c_int) }))
    }
    fn space(&self, path: &str) -> Option<Space> {
        let p = self.path(path);
        let c = cstr(&p).ok()?;
        let st = self
            .call(t("Reading"), Some(&p), true, |h| {
                let mut s = NfsStatvfs64::default();
                rc0(unsafe { nfs_statvfs64(h, c.as_ptr(), &mut s) })?;
                Ok(s)
            })
            .ok()?;
        let bs = if st.f_frsize > 0 { st.f_frsize } else { st.f_bsize };
        let total = st.f_blocks * bs;
        if total == 0 {
            return None;
        }
        Some(Space { total, free: st.f_bavail * bs })
    }
    fn exists(&self, path: &str) -> bool {
        let p = self.path(path);
        let Ok(c) = cstr(&p) else { return false };
        self.call(t("Reading"), Some(&p), true, |h| stat_call(h, &c, false)).is_ok()
    }
    fn identity(&self, path: &str) -> Option<String> {
        self.uri(path).and_then(|u| super::place_of(&u))
    }
    fn uri(&self, path: &str) -> Option<String> {
        Some(self.server.url(path))
    }
    fn close(&self) {
        // Waits for any running call, then disconnects.
        self.s.lock().unwrap().ctx = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_and_errors() {
        assert_eq!(normalise_export(""), "/");
        assert_eq!(normalise_export(" srv/share "), "/srv/share");
        assert_eq!(normalise_export("/x"), "/x");
        assert!(describe(libc::ENOENT, "Reading", Some("/a/b")).is_not_found());
        let e = describe(libc::EACCES, "Listing", Some("/a/b"));
        assert_eq!(e.msg, "Listing failed: Permission denied (b)");
        assert_eq!(describe(libc::EEXIST, "Creating", None).kind, ErrKind::Exists);
        let m = describe_mount(libc::ECONNREFUSED, 3, "RPC: refused");
        assert!(m.msg.starts_with("NFSv3: RPC: refused\n\n") && m.msg.contains("rpcbind"));
        assert!(describe_mount(libc::ENOENT, 42, "").msg.starts_with("NFSv4.2: "));
        assert!(is_connection_error(libc::ETIMEDOUT) && !is_connection_error(libc::ENOENT));
    }

    /// A refused connection on this PC's own loopback (nothing listens on the NFS port in tests):
    /// the error comes back as a message, nothing hangs. No network scan.
    #[test]
    fn refused_connection_fails_cleanly() {
        if std::env::var("FILESCTRL_TEST_NFS_LOOPBACK").is_err() {
            return;
        }
        let v = NfsVfs::new(NetServer { host: "127.0.0.1".into(), version: 4, port: 1, timeout_sec: 2, ..Default::default() });
        let e = v.list("/").unwrap_err();
        assert!(e.msg.starts_with("NFSv4"), "{e}");
    }
}
