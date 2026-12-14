// SPDX-License-Identifier: GPL-3.0-only
//! Archives opened like folders, read-only (ArchiveVfs.kt), and the archive writers
//! (ArchiveWriters.kt). Reading goes through libarchive (ZIP with AES or ZipCrypto passwords, RAR4
//! and RAR5, TAR with any compression, CPIO, AR/DEB, ISO, and single compressed files such as
//! notes.txt.gz); 7z through sevenz-rust2, also AES-256 encrypted with hidden names. An archive that
//! isn't on this phone is copied into the cache first (one inside a vault is read in memory only,
//! so nothing decrypted lands outside the vault). Writing: ZIP (optionally AES-256) and TAR.* through
//! libarchive, 7z (LZMA2, optionally AES-256 with encrypted names) through sevenz-rust2.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_long, c_void};
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use base64::Engine;

use super::{ErrKind, FileEntry, FsError, Location, R, Sink, Source, Space, Vfs, paths, registry};
use crate::i18n::{f, t};

pub const PREFIX: &str = "arc:";

/// The file system id of the archive at [archive]. Base64 keeps the "|" of location keys out, so
/// places inside archives (and archives inside archives) keep working as location keys.
pub fn id_for(archive: &Location) -> String {
    format!("{PREFIX}{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(archive.key().as_bytes()))
}

/// The archive file an "arc:" id stands for.
pub fn archive_of(id: &str) -> Option<Location> {
    let b = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(id.strip_prefix(PREFIX)?).ok()?;
    Location::from_key(&String::from_utf8(b).ok()?)
}

static PASSWORDS: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

/// Remembers the password for the archive [id] (memory only) for the next open.
pub fn set_password(id: &str, password: &str) {
    PASSWORDS.lock().unwrap().get_or_insert_with(HashMap::new).insert(id.to_string(), password.to_string());
}

fn password_of(id: &str) -> Option<String> {
    PASSWORDS.lock().unwrap().as_ref().and_then(|m| m.get(id).cloned())
}

fn pw_error(wrong: bool) -> FsError {
    FsError::kind(ErrKind::Password { wrong }, if wrong { t("Wrong password for this archive") } else { t("This archive is password-protected") })
}

fn read_only_error() -> FsError {
    FsError::kind(ErrKind::ReadOnly, t("Archives are read-only here. Extract or copy files out to change them."))
}

// ---------- libarchive ----------

#[allow(non_camel_case_types)]
mod ffi {
    use super::*;
    pub enum archive {}
    pub enum archive_entry {}
    pub type WriteCb = unsafe extern "C" fn(*mut archive, *mut c_void, *const c_void, usize) -> isize;
    pub type OpenCb = unsafe extern "C" fn(*mut archive, *mut c_void) -> c_int;
    pub type CloseCb = unsafe extern "C" fn(*mut archive, *mut c_void) -> c_int;
    unsafe extern "C" {
        pub fn archive_read_new() -> *mut archive;
        pub fn archive_read_support_filter_all(a: *mut archive) -> c_int;
        pub fn archive_read_support_format_all(a: *mut archive) -> c_int;
        pub fn archive_read_support_format_raw(a: *mut archive) -> c_int;
        pub fn archive_read_add_passphrase(a: *mut archive, p: *const c_char) -> c_int;
        pub fn archive_read_open_filename(a: *mut archive, name: *const c_char, block: usize) -> c_int;
        pub fn archive_read_open_memory(a: *mut archive, buf: *const c_void, size: usize) -> c_int;
        pub fn archive_read_next_header(a: *mut archive, e: *mut *mut archive_entry) -> c_int;
        pub fn archive_read_data(a: *mut archive, buf: *mut c_void, size: usize) -> isize;
        pub fn archive_read_data_skip(a: *mut archive) -> c_int;
        pub fn archive_read_free(a: *mut archive) -> c_int;
        pub fn archive_read_has_encrypted_entries(a: *mut archive) -> c_int;
        pub fn archive_error_string(a: *mut archive) -> *const c_char;
        pub fn archive_format(a: *mut archive) -> c_int;
        pub fn archive_filter_count(a: *mut archive) -> c_int;
        pub fn archive_filter_code(a: *mut archive, n: c_int) -> c_int;

        pub fn archive_entry_pathname(e: *mut archive_entry) -> *const c_char;
        pub fn archive_entry_pathname_utf8(e: *mut archive_entry) -> *const c_char;
        pub fn archive_entry_filetype(e: *mut archive_entry) -> libc::mode_t;
        pub fn archive_entry_perm(e: *mut archive_entry) -> libc::mode_t;
        pub fn archive_entry_size(e: *mut archive_entry) -> i64;
        pub fn archive_entry_size_is_set(e: *mut archive_entry) -> c_int;
        pub fn archive_entry_mtime(e: *mut archive_entry) -> libc::time_t;
        pub fn archive_entry_mtime_nsec(e: *mut archive_entry) -> c_long;
        pub fn archive_entry_mtime_is_set(e: *mut archive_entry) -> c_int;
        pub fn archive_entry_is_encrypted(e: *mut archive_entry) -> c_int;
        pub fn archive_entry_is_data_encrypted(e: *mut archive_entry) -> c_int;

        pub fn archive_write_new() -> *mut archive;
        pub fn archive_write_set_format_zip(a: *mut archive) -> c_int;
        pub fn archive_write_set_format_pax_restricted(a: *mut archive) -> c_int;
        pub fn archive_write_add_filter_gzip(a: *mut archive) -> c_int;
        pub fn archive_write_add_filter_xz(a: *mut archive) -> c_int;
        pub fn archive_write_add_filter_zstd(a: *mut archive) -> c_int;
        pub fn archive_write_add_filter_none(a: *mut archive) -> c_int;
        pub fn archive_write_set_options(a: *mut archive, o: *const c_char) -> c_int;
        pub fn archive_write_set_passphrase(a: *mut archive, p: *const c_char) -> c_int;
        pub fn archive_write_set_bytes_in_last_block(a: *mut archive, n: c_int) -> c_int;
        pub fn archive_write_open(a: *mut archive, data: *mut c_void, open: Option<OpenCb>, write: Option<WriteCb>, close: Option<CloseCb>) -> c_int;
        pub fn archive_write_header(a: *mut archive, e: *mut archive_entry) -> c_int;
        pub fn archive_write_data(a: *mut archive, buf: *const c_void, size: usize) -> isize;
        pub fn archive_write_finish_entry(a: *mut archive) -> c_int;
        pub fn archive_write_close(a: *mut archive) -> c_int;
        pub fn archive_write_free(a: *mut archive) -> c_int;

        pub fn archive_entry_new() -> *mut archive_entry;
        pub fn archive_entry_free(e: *mut archive_entry);
        pub fn archive_entry_set_pathname_utf8(e: *mut archive_entry, p: *const c_char);
        pub fn archive_entry_set_filetype(e: *mut archive_entry, t: libc::c_uint);
        pub fn archive_entry_set_perm(e: *mut archive_entry, p: libc::mode_t);
        pub fn archive_entry_set_size(e: *mut archive_entry, s: i64);
        pub fn archive_entry_set_mtime(e: *mut archive_entry, s: libc::time_t, ns: c_long);
    }
}

const OK: c_int = 0;
const EOF: c_int = 1;
const WARN: c_int = -20;
const AE_IFMT: u32 = 0o170000;
const AE_IFREG: u32 = 0o100000;
const AE_IFDIR: u32 = 0o040000;
const AE_IFLNK: u32 = 0o120000;
const FMT_RAW: c_int = 0x90000;
const FMT_MASK: c_int = 0xff0000;

fn err_string(a: *mut ffi::archive) -> String {
    let p = unsafe { ffi::archive_error_string(a) };
    if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string() }
}

fn looks_like_password_error(msg: &str) -> bool {
    let m = msg.to_lowercase();
    m.contains("passphrase") || m.contains("password") || m.contains("decrypt") || m.contains("encrypt")
}

/// An open libarchive reader (freed on drop).
struct Reader {
    a: *mut ffi::archive,
    _pw: Option<CString>,
}

impl Drop for Reader {
    fn drop(&mut self) {
        unsafe { ffi::archive_read_free(self.a) };
    }
}

impl Reader {
    fn open(src: &Data, password: Option<&str>) -> R<Reader> {
        let a = unsafe { ffi::archive_read_new() };
        if a.is_null() {
            return Err(FsError::new(t("Unknown archive")));
        }
        let pw = password.and_then(|p| CString::new(p).ok());
        let r = Reader { a, _pw: pw };
        unsafe {
            ffi::archive_read_support_filter_all(a);
            ffi::archive_read_support_format_all(a);
            ffi::archive_read_support_format_raw(a);
            if let Some(p) = &r._pw {
                ffi::archive_read_add_passphrase(a, p.as_ptr());
            }
        }
        let rc = match src {
            Data::File(p, _) => {
                let c = CString::new(p.to_string_lossy().as_bytes()).map_err(|_| FsError::new(t("Invalid character")))?;
                unsafe { ffi::archive_read_open_filename(a, c.as_ptr(), 64 * 1024) }
            }
            Data::Memory(b) => unsafe { ffi::archive_read_open_memory(a, b.as_ptr() as *const c_void, b.len()) },
        };
        if rc != OK {
            return Err(FsError::new(err_string(a)));
        }
        Ok(r)
    }
    /// The next header; None at the end.
    fn next(&mut self) -> R<Option<*mut ffi::archive_entry>> {
        let mut e: *mut ffi::archive_entry = std::ptr::null_mut();
        let rc = unsafe { ffi::archive_read_next_header(self.a, &mut e) };
        match rc {
            OK | WARN => Ok(Some(e)),
            EOF => Ok(None),
            _ => Err(FsError::new(err_string(self.a))),
        }
    }
    fn skip(&mut self) {
        unsafe { ffi::archive_read_data_skip(self.a) };
    }
    fn format(&self) -> c_int {
        unsafe { ffi::archive_format(self.a) }
    }
    fn filter(&self) -> c_int {
        unsafe { if ffi::archive_filter_count(self.a) > 0 { ffi::archive_filter_code(self.a, 0) } else { 0 } }
    }
}

/// An entry's data as Read.
struct DataReader<'a> {
    r: &'a mut Reader,
    encrypted: bool,
    had_password: bool,
}

impl Read for DataReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = unsafe { ffi::archive_read_data(self.r.a, buf.as_mut_ptr() as *mut c_void, buf.len()) };
        if n < 0 {
            let msg = err_string(self.r.a);
            if self.encrypted || looks_like_password_error(&msg) {
                return Err(std::io::Error::other(pw_error(self.had_password)));
            }
            return Err(std::io::Error::other(if msg.is_empty() { t("Couldn't open").to_string() } else { msg }));
        }
        Ok(n as usize)
    }
}

fn entry_path(e: *mut ffi::archive_entry) -> String {
    unsafe {
        let p = ffi::archive_entry_pathname_utf8(e);
        let p = if p.is_null() { ffi::archive_entry_pathname(e) } else { p };
        if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().to_string() }
    }
}

fn entry_mtime(e: *mut ffi::archive_entry) -> i64 {
    unsafe {
        if ffi::archive_entry_mtime_is_set(e) == 0 {
            return 0;
        }
        ffi::archive_entry_mtime(e) as i64 * 1000 + ffi::archive_entry_mtime_nsec(e) as i64 / 1_000_000
    }
}

// ---------- The archive as a tree ----------

enum Data {
    /// A file on this phone; true when it's FilesCtrl's own copy (deleted with the archive).
    File(PathBuf, bool),
    Memory(Arc<Vec<u8>>),
}

impl Drop for Data {
    fn drop(&mut self) {
        if let Data::File(p, true) = self {
            let _ = std::fs::remove_file(p);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Lib,
    SevenZ,
    Single,
}

#[derive(Clone)]
struct Node {
    entry: FileEntry,
    /// Position of the entry in the archive (libarchive header number, or 7z file index).
    index: Option<usize>,
    encrypted: bool,
    /// The entry's name as stored (7z entries are found by it).
    raw: String,
    children: Vec<String>,
}

struct Tree {
    kind: Kind,
    label: String,
    nodes: HashMap<String, Node>,
    unsafe_names: usize,
    links: usize,
    total: u64,
}

pub struct ArchiveVfs {
    id: String,
    name: String,
    data: Data,
    tree: Tree,
    password: Option<String>,
}

fn compressor_label(code: c_int) -> &'static str {
    match code {
        1 => "gzip",
        2 => "bzip2",
        3 => "compress",
        5 => "LZMA",
        6 => "xz",
        9 => "lzip",
        10 => "lrzip",
        11 => "lzop",
        12 => "grzip",
        13 => "LZ4",
        14 => "Zstandard",
        _ => "",
    }
}

fn compressor_suffix(code: c_int) -> &'static str {
    match code {
        1 => "GZ",
        2 => "BZ2",
        3 => "Z",
        5 => "LZMA",
        6 => "XZ",
        9 => "LZ",
        13 => "LZ4",
        14 => "ZST",
        _ => "",
    }
}

fn archiver_label(fmt: c_int) -> &'static str {
    match fmt & FMT_MASK {
        0x10000 => "CPIO",
        0x20000 => "SHAR",
        0x30000 => "TAR",
        0x40000 => "ISO",
        0x50000 => "ZIP",
        0x70000 => "AR",
        0x80000 => "MTREE",
        0xA0000 => "XAR",
        0xB0000 => "LHA",
        0xC0000 => "CAB",
        0xD0000 | 0x100000 => "RAR",
        0xE0000 => "7z",
        0xF0000 => "WARC",
        _ => "",
    }
}

const COMPRESSED_EXTS: [&str; 13] = [".gz", ".gzip", ".bz2", ".bzip2", ".xz", ".lzma", ".zst", ".zstd", ".lz4", ".lz", ".z", ".br", ".sz"];

fn single_name(archive_name: &str) -> String {
    let lower = archive_name.to_lowercase();
    for e in COMPRESSED_EXTS {
        if lower.ends_with(e) && archive_name.len() > e.len() {
            return archive_name[..archive_name.len() - e.len()].to_string();
        }
    }
    format!("{archive_name}.out")
}

impl Tree {
    fn new(kind: Kind, root_name: &str, id: &str) -> Tree {
        let mut nodes = HashMap::new();
        let mut root = FileEntry::new(id, "/", true, 0, 0);
        root.name = root_name.to_string();
        root.mode = AE_IFDIR | 0o755;
        nodes.insert("/".to_string(), Node { entry: root, index: None, encrypted: false, raw: String::new(), children: vec![] });
        Tree { kind, label: String::new(), nodes, unsafe_names: 0, links: 0, total: 0 }
    }

    /// Adds an entry by its raw name; unsafe names are counted and left out.
    #[allow(clippy::too_many_arguments)]
    fn add(&mut self, id: &str, raw: &str, is_dir: bool, size: u64, mtime: i64, mode: u32, index: usize, encrypted: bool) {
        let Some(path) = clean_path(raw) else {
            if !raw.trim_matches(|c| c == '/' || c == '.').is_empty() {
                self.unsafe_names += 1;
            }
            return;
        };
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        let mut p = String::new();
        for (i, part) in parts.iter().enumerate() {
            let parent = if p.is_empty() { "/".to_string() } else { p.clone() };
            p = format!("{p}/{part}");
            let last = i == parts.len() - 1;
            if !self.nodes.contains_key(&p) {
                let mut e = FileEntry::new(id, &p, true, 0, mtime);
                e.mode = AE_IFDIR | 0o755;
                self.nodes.insert(p.clone(), Node { entry: e, index: None, encrypted: false, raw: String::new(), children: vec![] });
                if let Some(par) = self.nodes.get_mut(&parent) {
                    par.children.push(p.clone());
                }
            }
            if last {
                let n = self.nodes.get_mut(&p).unwrap();
                // A duplicate entry: the later one wins.
                if !n.entry.is_dir {
                    self.total = self.total.saturating_sub(n.entry.size);
                }
                n.entry.is_dir = is_dir;
                n.entry.size = if is_dir { 0 } else { size };
                n.entry.modified = mtime;
                n.entry.mode = mode;
                n.index = if is_dir { n.index } else { Some(index) };
                n.encrypted = encrypted;
                n.raw = raw.to_string();
                if !is_dir {
                    self.total += size;
                }
            }
        }
    }
}

/// "a/./b//c" -> "/a/b/c"; None for names with "..", NUL, or that are empty. A leading "/" or
/// drive letter is dropped (absolute paths in tar files).
fn clean_path(raw: &str) -> Option<String> {
    let s = raw.replace('\\', "/");
    let s = if s.len() > 2 && s.as_bytes()[1] == b':' && s.as_bytes()[0].is_ascii_alphabetic() { s[2..].to_string() } else { s };
    let parts: Vec<&str> = s.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    if parts.is_empty() || parts.iter().any(|p| !paths::is_safe_name(p)) {
        return None;
    }
    Some(format!("/{}", parts.join("/")))
}

fn is_7z(data: &Data) -> bool {
    let mut head = [0u8; 6];
    let ok = match data {
        Data::File(p, _) => std::fs::File::open(p).and_then(|mut f| f.read_exact(&mut head)).is_ok(),
        Data::Memory(b) => {
            if b.len() >= 6 {
                head.copy_from_slice(&b[..6]);
                true
            } else {
                false
            }
        }
    };
    ok && head == [b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C]
}

/// A place is in a vault (also through archives): its plain bytes never go to the cache.
fn inside_vault(loc: &Location) -> bool {
    let mut vfs = loc.vfs.clone();
    for _ in 0..16 {
        if vfs.starts_with(super::crypto::PREFIX) {
            return true;
        }
        match archive_of(&vfs) {
            Some(l) => vfs = l.vfs,
            None => return false,
        }
    }
    false
}

fn fetch(loc: &Location) -> R<Data> {
    if loc.is_local() {
        return Ok(Data::File(PathBuf::from(&loc.path), false));
    }
    let v = registry::get(&loc.vfs)?;
    let name = loc.name();
    let size = v.stat(&loc.path).map(|e| e.size).unwrap_or(0);
    if inside_vault(loc) {
        let mut b = vec![];
        v.open_read(&loc.path)?.read_to_end(&mut b).map_err(|e| FsError::from_io(e, t("Reading"), &loc.path))?;
        return Ok(Data::Memory(Arc::new(b)));
    }
    let dir = crate::data::paths::cache_dir().join("archives");
    let _ = std::fs::create_dir_all(&dir);
    if let Some(sp) = super::local::statvfs(&dir.to_string_lossy()) {
        if sp.free < size + (16 << 20) {
            return Err(FsError::new(f("Not enough free space on the phone to read this {kind} (it has to be copied from the server first)", &[("kind", &name)])));
        }
    }
    use sha2::Digest;
    let h = sha2::Sha256::digest(format!("{}{}{}", loc.key(), crate::data::paths::now_ms(), std::process::id()).as_bytes());
    let tag: String = h.iter().take(8).map(|b| format!("{b:02x}")).collect();
    let path = dir.join(format!("{tag}.arc"));
    let data = Data::File(path.clone(), true);
    let store_err = || FsError::new(t("Couldn't store a copy of the archive"));
    let mut out = std::fs::File::create(&path).map_err(|_| store_err())?;
    let mut input = v.open_read(&loc.path)?;
    super::copy_stream(&mut input, &mut out, |_| true)?;
    out.sync_all().map_err(|_| store_err())?;
    Ok(data)
}

/// A temporary file (an entry too big for memory), deleted on drop.
struct TempFile {
    f: std::fs::File,
    path: PathBuf,
}
impl Read for TempFile {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.f.read(b)
    }
}
impl Seek for TempFile {
    fn seek(&mut self, p: SeekFrom) -> std::io::Result<u64> {
        self.f.seek(p)
    }
}
impl Write for TempFile {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.f.write(b)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.f.flush()
    }
}
impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

trait SourceSink: Write + Read + Seek + Send {
    fn into_source(self: Box<Self>) -> Box<dyn Source>;
}
impl SourceSink for Cursor<Vec<u8>> {
    fn into_source(self: Box<Self>) -> Box<dyn Source> {
        self
    }
}
impl SourceSink for TempFile {
    fn into_source(self: Box<Self>) -> Box<dyn Source> {
        self
    }
}

const MEMORY_LIMIT: u64 = 32 << 20;

fn sevenz_password(p: &Option<String>) -> sevenz_rust2::Password {
    match p {
        Some(p) => sevenz_rust2::Password::new(p),
        None => sevenz_rust2::Password::empty(),
    }
}

fn sevenz_err(e: sevenz_rust2::Error, had_password: bool) -> FsError {
    use sevenz_rust2::Error as E;
    match e {
        E::PasswordRequired => pw_error(false),
        E::MaybeBadPassword(_) => pw_error(had_password),
        E::ChecksumVerificationFailed if had_password => pw_error(true),
        E::Io(io, _) => match io.get_ref().and_then(|x| x.downcast_ref::<FsError>()) {
            Some(fe) => fe.clone(),
            None if had_password => pw_error(true),
            None => FsError::new(f("{what} failed: {error}", &[("what", &t("Reading")), ("error", &io)])),
        },
        other => FsError::new(f("{what} failed: {error}", &[("what", &t("Reading")), ("error", &other)])),
    }
}

trait SevenSource: Read + Seek + Send {}
impl<T: Read + Seek + Send> SevenSource for T {}

struct MemRef(Arc<Vec<u8>>);
impl AsRef<[u8]> for MemRef {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

fn open_7z(data: &Data, password: &Option<String>) -> R<sevenz_rust2::ArchiveReader<Box<dyn SevenSource>>> {
    let src: Box<dyn SevenSource> = match data {
        Data::File(p, _) => Box::new(std::fs::File::open(p).map_err(|e| FsError::from_io(e, t("Opening"), &p.to_string_lossy()))?),
        Data::Memory(b) => Box::new(Cursor::new(MemRef(b.clone()))),
    };
    sevenz_rust2::ArchiveReader::new(src, sevenz_password(password)).map_err(|e| sevenz_err(e, password.is_some()))
}

fn nt_to_ms(t: sevenz_rust2::NtTime) -> i64 {
    let v: u64 = t.into();
    if v == 0 {
        return 0;
    }
    (v as i64 - 116_444_736_000_000_000) / 10_000
}

/// Passes 7z data through, turning a failed read with a password into the password error.
struct ErrReader<'a> {
    inner: &'a mut dyn Read,
    had: bool,
}
impl Read for ErrReader<'_> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(b).map_err(|e| if self.had { std::io::Error::other(pw_error(true)) } else { e })
    }
}

/// The FsError carried inside an io::Error from [DataReader], else [e] itself.
fn unwrap_pw(e: FsError, had: bool) -> FsError {
    if e.msg.contains(&pw_error(had).msg) { pw_error(had) } else { e }
}

impl ArchiveVfs {
    pub fn open(id: &str) -> R<Self> {
        let loc = archive_of(id).ok_or_else(|| FsError::new(t("Unknown archive")))?;
        let name = loc.name();
        let data = fetch(&loc)?;
        let password = password_of(id);
        let tree = if is_7z(&data) { Self::read_7z(id, &name, &data, &password)? } else { Self::read_lib(id, &name, &data, &password)? };
        Ok(ArchiveVfs { id: id.to_string(), name, data, tree, password })
    }

    fn read_7z(id: &str, name: &str, data: &Data, password: &Option<String>) -> R<Tree> {
        let mut r = open_7z(data, password)?;
        let mut tree = Tree::new(Kind::SevenZ, name, id);
        tree.label = "7z".into();
        let mut first_encrypted: Option<(String, u64)> = None;
        let files = r.archive().files.clone();
        for (i, e) in files.iter().enumerate() {
            if e.is_anti_item {
                continue;
            }
            let attrs = e.windows_attributes;
            // Unix mode in the high 16 bits (p7zip), with the 0x8000 flag.
            let unix = if e.has_windows_attributes && attrs & 0x8000 != 0 { attrs >> 16 } else { 0 };
            if unix & AE_IFMT == AE_IFLNK {
                tree.links += 1;
                continue;
            }
            let enc = !e.is_directory && e.has_stream && r.archive().is_file_encrypted(i);
            if enc && first_encrypted.is_none() {
                first_encrypted = Some((e.name.clone(), e.size));
            }
            let mode = if unix != 0 { unix } else if e.is_directory { AE_IFDIR | 0o755 } else { AE_IFREG | 0o644 };
            let mtime = if e.has_last_modified_date { nt_to_ms(e.last_modified_date) } else { 0 };
            tree.add(id, &e.name, e.is_directory, e.size, mtime, mode, i, enc);
        }
        if let Some((want, size)) = first_encrypted {
            if password.is_none() {
                return Err(pw_error(false));
            }
            // Check the password on the first encrypted file now, so a wrong one is said straight away.
            let limit = if size <= 4 << 20 { size } else { 64 * 1024 };
            let res = r.for_each_entries_with_decision(|e, rd| {
                if e.name != want {
                    return Ok(sevenz_rust2::EntryDecision::Continue);
                }
                let mut buf = vec![];
                rd.take(limit).read_to_end(&mut buf)?;
                Ok(if limit == size { sevenz_rust2::EntryDecision::Continue } else { sevenz_rust2::EntryDecision::Stop })
            });
            if res.is_err() {
                return Err(pw_error(true));
            }
        }
        Ok(tree)
    }

    fn read_lib(id: &str, name: &str, data: &Data, password: &Option<String>) -> R<Tree> {
        let not_archive = || FsError::new(f("{name} isn't an archive FilesCtrl can open", &[("name", &name)]));
        let mut r = Reader::open(data, password.as_deref()).map_err(|_| not_archive())?;
        let mut tree = Tree::new(Kind::Lib, name, id);
        let mut i = 0usize;
        let mut encrypted_seen: Option<usize> = None;
        let mut rar = false;
        loop {
            let e = match r.next() {
                Ok(Some(e)) => e,
                Ok(None) => break,
                Err(err) => {
                    let fmt = r.format() & FMT_MASK;
                    if fmt == 0xD0000 || fmt == 0x100000 {
                        if unsafe { ffi::archive_read_has_encrypted_entries(r.a) } > 0 || looks_like_password_error(&err.msg) {
                            return Err(FsError::new(t("This RAR archive uses encryption FilesCtrl can't read")));
                        }
                        return Err(FsError::new(f("Couldn't read the RAR archive: {error}", &[("error", &err.msg)])));
                    }
                    if looks_like_password_error(&err.msg) {
                        return Err(pw_error(password.is_some()));
                    }
                    if i == 0 {
                        return Err(not_archive());
                    }
                    return Err(FsError::new(f("{what} failed: {error}", &[("what", &t("Reading")), ("error", &err.msg)])));
                }
            };
            if i == 0 {
                let fmt = r.format();
                let filter = r.filter();
                if fmt & FMT_MASK == FMT_RAW {
                    if filter == 0 {
                        return Err(not_archive());
                    }
                    tree.kind = Kind::Single;
                    tree.label = f("{format} compressed file", &[("format", &compressor_label(filter))]);
                } else {
                    let a = archiver_label(fmt);
                    let c = compressor_suffix(filter);
                    tree.label = if c.is_empty() || matches!(a, "ZIP" | "RAR" | "7z" | "") { a.to_string() } else { format!("{a}.{c}") };
                }
                rar = matches!(fmt & FMT_MASK, 0xD0000 | 0x100000);
            }
            if tree.kind == Kind::Single {
                let size = if unsafe { ffi::archive_entry_size_is_set(e) } != 0 { unsafe { ffi::archive_entry_size(e) }.max(0) as u64 } else { 0 };
                tree.add(id, &single_name(name), false, size, entry_mtime(e), AE_IFREG | 0o644, i, false);
                r.skip();
                i += 1;
                continue;
            }
            let ft = unsafe { ffi::archive_entry_filetype(e) } as u32;
            let perm = unsafe { ffi::archive_entry_perm(e) } as u32;
            let enc = unsafe { ffi::archive_entry_is_data_encrypted(e) != 0 || ffi::archive_entry_is_encrypted(e) != 0 };
            let raw = entry_path(e);
            if ft == AE_IFLNK || (ft != AE_IFREG && ft != AE_IFDIR && ft != 0) {
                // Links and devices are left out.
                if ft == AE_IFLNK {
                    tree.links += 1;
                }
                r.skip();
                i += 1;
                continue;
            }
            let is_dir = ft == AE_IFDIR || raw.ends_with('/');
            let size = if is_dir { 0 } else { unsafe { ffi::archive_entry_size(e) }.max(0) as u64 };
            let mode = (if is_dir { AE_IFDIR } else { AE_IFREG }) | (perm & 0o7777);
            if enc && !is_dir && encrypted_seen.is_none() {
                encrypted_seen = Some(i);
            }
            tree.add(id, &raw, is_dir, size, entry_mtime(e), mode, i, enc && !is_dir);
            r.skip();
            i += 1;
        }
        if let Some(idx) = encrypted_seen {
            if rar {
                return Err(FsError::new(t("This RAR archive uses encryption FilesCtrl can't read")));
            }
            if password.is_none() {
                return Err(pw_error(false));
            }
            // A wrong password is said straight away: read a little of the first encrypted file.
            let mut r = Reader::open(data, password.as_deref())?;
            let mut n = 0;
            while r.next()?.is_some() {
                if n == idx {
                    let mut buf = [0u8; 4096];
                    let mut d = DataReader { r: &mut r, encrypted: true, had_password: true };
                    d.read(&mut buf).map_err(|_| pw_error(true))?;
                    break;
                }
                r.skip();
                n += 1;
            }
        }
        Ok(tree)
    }

    /// "ZIP", "7z", "TAR.GZ", … once read.
    pub fn format_label(&self) -> String {
        self.tree.label.clone()
    }
    /// The archive is one compressed file (notes.txt.gz), not a folder tree.
    pub fn is_single_file(&self) -> bool {
        self.tree.kind == Kind::Single
    }
    /// The archive's name without its extensions ("photos" for photos.tar.gz): the folder it
    /// extracts into.
    pub fn base_name(&self) -> String {
        let n = &self.name;
        let lower = n.to_lowercase();
        let exts = [
            ".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tar.lz4", ".tar.lzma", ".tar.br", ".tar.z", ".tgz", ".tbz2", ".tbz", ".txz", ".tzst", ".tlz", ".zip", ".7z", ".rar", ".tar", ".cpio", ".ar", ".deb", ".iso", ".jar", ".apk", ".gz", ".bz2", ".xz", ".zst", ".lz4", ".lzma", ".br",
        ];
        let base = match exts.iter().find(|e| lower.ends_with(*e)) {
            Some(e) => n[..n.len() - e.len()].to_string(),
            None => match n.rfind('.') {
                Some(i) if i > 0 => n[..i].to_string(),
                _ => n.clone(),
            },
        };
        if base.trim().is_empty() { "extracted".into() } else { base }
    }
    /// Total uncompressed size (for progress).
    pub fn total_size(&self) -> u64 {
        self.tree.total
    }
    /// Entries left out because their names were unsafe, and links left out.
    pub fn skipped(&self) -> (usize, usize) {
        (self.tree.unsafe_names, self.tree.links)
    }

    fn node(&self, path: &str) -> R<&Node> {
        let p = paths::normalize(path).ok_or_else(|| FsError::not_found(path))?;
        self.tree.nodes.get(&p).ok_or_else(|| FsError::not_found(path))
    }

    fn by_index(&self) -> HashMap<usize, &Node> {
        self.tree.nodes.values().filter_map(|n| n.index.map(|i| (i, n))).collect()
    }

    /// Every entry in one pass: folders first (with None, shallow ones first; some are only
    /// implied by the files' paths), then files in archive order with their contents. Paths are
    /// cleaned ("/dir/file", never with ".." or absolute parts); links are left out.
    pub fn for_each_entry(&self, cb: &mut dyn FnMut(&FileEntry, Option<&mut dyn Read>) -> R<()>) -> R<()> {
        let mut dirs: Vec<&Node> = self.tree.nodes.values().filter(|n| n.entry.is_dir && n.entry.path != "/").collect();
        dirs.sort_by(|a, b| a.entry.path.matches('/').count().cmp(&b.entry.path.matches('/').count()).then(a.entry.path.cmp(&b.entry.path)));
        for d in dirs {
            cb(&d.entry, None)?;
        }
        let idx = self.by_index();
        let had = self.password.is_some();
        match self.tree.kind {
            Kind::SevenZ => {
                let by_name: HashMap<&str, &Node> = idx.values().map(|n| (n.raw.as_str(), *n)).collect();
                let mut r = open_7z(&self.data, &self.password)?;
                let mut failure: Option<FsError> = None;
                let res = r.for_each_entries(|e, rd| {
                    if let Some(n) = by_name.get(e.name.as_str()).filter(|n| !n.entry.is_dir) {
                        let mut rd2 = ErrReader { inner: rd, had };
                        if let Err(e) = cb(&n.entry, Some(&mut rd2)) {
                            failure = Some(e);
                            return Ok(false);
                        }
                    }
                    Ok(true)
                });
                if let Some(e) = failure {
                    return Err(unwrap_pw(e, had));
                }
                res.map_err(|e| sevenz_err(e, had))
            }
            Kind::Lib | Kind::Single => {
                let mut r = Reader::open(&self.data, self.password.as_deref())?;
                let mut i = 0usize;
                while r.next()?.is_some() {
                    if let Some(n) = idx.get(&i).filter(|n| !n.entry.is_dir) {
                        let mut d = DataReader { r: &mut r, encrypted: n.encrypted, had_password: had };
                        cb(&n.entry, Some(&mut d)).map_err(|e| unwrap_pw(e, had))?;
                    }
                    r.skip();
                    i += 1;
                }
                Ok(())
            }
        }
    }

    /// The bytes of a file entry: in memory when small, else in a temporary file.
    fn read_entry(&self, n: &Node) -> R<Box<dyn Source>> {
        let index = n.index.ok_or_else(|| FsError::not_found(&n.entry.path))?;
        let had = self.password.is_some();
        if n.encrypted && !had {
            return Err(pw_error(false));
        }
        let in_memory = matches!(self.data, Data::Memory(_)) || n.entry.size <= MEMORY_LIMIT;
        let mut sink: Box<dyn SourceSink> = if in_memory {
            Box::new(Cursor::new(Vec::with_capacity(n.entry.size.min(MEMORY_LIMIT) as usize)))
        } else {
            let dir = crate::data::paths::cache_dir().join("archives");
            let _ = std::fs::create_dir_all(&dir);
            let path = dir.join(format!("entry-{}-{}-{index}", std::process::id(), crate::data::paths::now_ms()));
            let file = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(&path).map_err(|_| FsError::new(t("Couldn't store a copy of the archive")))?;
            Box::new(TempFile { f: file, path })
        };
        let mut found = false;
        match self.tree.kind {
            Kind::SevenZ => {
                let mut r = open_7z(&self.data, &self.password)?;
                let mut failure: Option<FsError> = None;
                let res = r.for_each_entries_with_decision(|e, rd| {
                    if e.name != n.raw {
                        return Ok(sevenz_rust2::EntryDecision::Continue);
                    }
                    found = true;
                    let mut rd2 = ErrReader { inner: rd, had };
                    if let Err(e) = super::copy_stream(&mut rd2, &mut sink, |_| true) {
                        failure = Some(e);
                    }
                    Ok(sevenz_rust2::EntryDecision::Stop)
                });
                if let Some(e) = failure {
                    return Err(unwrap_pw(e, had));
                }
                res.map_err(|e| sevenz_err(e, had))?;
            }
            _ => {
                let mut r = Reader::open(&self.data, self.password.as_deref())?;
                let mut i = 0usize;
                while r.next()?.is_some() {
                    if i == index {
                        found = true;
                        let mut d = DataReader { r: &mut r, encrypted: n.encrypted, had_password: had };
                        super::copy_stream(&mut d, &mut sink, |_| true).map_err(|e| unwrap_pw(e, had))?;
                        break;
                    }
                    r.skip();
                    i += 1;
                }
            }
        }
        if !found {
            return Err(FsError::not_found(&n.entry.path));
        }
        sink.seek(SeekFrom::Start(0)).map_err(|e| FsError::new(e.to_string()))?;
        Ok(sink.into_source())
    }
}

impl Vfs for ArchiveVfs {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn title(&self) -> String {
        self.name.clone()
    }
    fn read_only(&self) -> bool {
        true
    }
    fn root_of(&self, _path: &str) -> (String, String) {
        ("/".into(), self.name.clone())
    }
    fn list(&self, dir: &str) -> R<Vec<FileEntry>> {
        let n = self.node(dir)?;
        if !n.entry.is_dir {
            return Err(FsError::new(t("Not a folder")));
        }
        Ok(n.children.iter().filter_map(|c| self.tree.nodes.get(c)).map(|c| c.entry.clone()).collect())
    }
    fn stat(&self, path: &str) -> R<FileEntry> {
        self.node(path).map(|n| n.entry.clone())
    }
    fn open_read(&self, path: &str) -> R<Box<dyn Source>> {
        let n = self.node(path)?;
        if n.entry.is_dir {
            return Err(FsError::new(t("That's a folder")));
        }
        self.read_entry(n)
    }
    fn open_write(&self, _path: &str) -> R<Box<dyn Sink>> {
        Err(read_only_error())
    }
    fn mkdir(&self, _path: &str) -> R<()> {
        Err(read_only_error())
    }
    fn create_file(&self, _path: &str) -> R<()> {
        Err(read_only_error())
    }
    fn delete(&self, _path: &str, _is_dir: bool) -> R<()> {
        Err(read_only_error())
    }
    fn rename(&self, _from: &str, _to: &str) -> R<()> {
        Err(read_only_error())
    }
    fn space(&self, _path: &str) -> Option<Space> {
        None
    }
    fn exists(&self, path: &str) -> bool {
        self.node(path).is_ok()
    }
}

// ---------- Writing ----------

/// Formats FilesCtrl can create.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Zip,
    SevenZ,
    TarGz,
    TarXz,
    TarZst,
    Tar,
}

pub const FORMATS: [Format; 6] = [Format::Zip, Format::SevenZ, Format::TarGz, Format::TarXz, Format::TarZst, Format::Tar];

impl Format {
    pub fn label(self) -> &'static str {
        match self {
            Format::Zip => "ZIP",
            Format::SevenZ => "7z",
            Format::TarGz => "TAR.GZ",
            Format::TarXz => "TAR.XZ",
            Format::TarZst => "TAR.ZST",
            Format::Tar => "TAR",
        }
    }
    pub fn ext(self) -> &'static str {
        match self {
            Format::Zip => ".zip",
            Format::SevenZ => ".7z",
            Format::TarGz => ".tar.gz",
            Format::TarXz => ".tar.xz",
            Format::TarZst => ".tar.zst",
            Format::Tar => ".tar",
        }
    }
    /// Can be password-protected (AES-256).
    pub fn passwords(self) -> bool {
        matches!(self, Format::Zip | Format::SevenZ)
    }
    pub fn hint(self) -> &'static str {
        match self {
            Format::Zip => t("Opens everywhere"),
            Format::SevenZ => t("Smallest; password also hides file names"),
            Format::TarGz => t("Usual on Linux; keeps permissions"),
            Format::TarXz => t("Smaller than .tar.gz, slower"),
            Format::TarZst => t("Fast and small"),
            Format::Tar => t("No compression"),
        }
    }
}

/// Receives folders and files, in order, and writes them into an archive.
pub trait ArchiveSink: Send {
    /// [name] ends with "/".
    fn dir(&mut self, name: &str, modified: i64, mode: u32) -> R<()>;
    fn file(&mut self, name: &str, size: u64, modified: i64, mode: u32, input: &mut dyn Read, progress: &mut dyn FnMut(u64) -> bool) -> R<()>;
    fn finish(self: Box<Self>) -> R<()>;
}

/// A writer for [format] into [out]; [password] encrypts (ZIP and 7z).
pub fn writer(format: Format, out: Box<dyn Sink>, password: Option<&str>) -> R<Box<dyn ArchiveSink>> {
    let password = password.filter(|p| !p.is_empty() && format.passwords());
    match format {
        Format::SevenZ => SevenWriter::new(out, password).map(|w| Box::new(w) as Box<dyn ArchiveSink>),
        _ => LibWriter::new(format, out, password).map(|w| Box::new(w) as Box<dyn ArchiveSink>),
    }
}

fn write_failed(error: &dyn std::fmt::Display) -> FsError {
    FsError::new(f("{what} failed: {error}", &[("what", &t("Writing")), ("error", error)]))
}

fn changed_size(name: &str) -> FsError {
    FsError::new(f("{name} changed size while it was being compressed", &[("name", &paths::name(name))]))
}

/// Where libarchive's output goes: the Sink, and the first error it gave.
struct Out {
    sink: Option<Box<dyn Sink>>,
    err: Option<FsError>,
}

unsafe extern "C" fn write_cb(_a: *mut ffi::archive, data: *mut c_void, buf: *const c_void, len: usize) -> isize {
    let out = unsafe { &mut *(data as *mut Out) };
    let Some(s) = out.sink.as_mut() else { return -1 };
    let b = unsafe { std::slice::from_raw_parts(buf as *const u8, len) };
    match s.write_all(b) {
        Ok(()) => len as isize,
        Err(e) => {
            out.err = Some(write_failed(&e));
            -1
        }
    }
}

unsafe extern "C" fn noop_cb(_a: *mut ffi::archive, _data: *mut c_void) -> c_int {
    OK
}

struct LibWriter {
    a: *mut ffi::archive,
    out: Box<Out>,
    _pw: Option<CString>,
    closed: bool,
}

// One thread at a time uses the writer (it moves into the operation's thread).
unsafe impl Send for LibWriter {}

impl LibWriter {
    fn new(format: Format, sink: Box<dyn Sink>, password: Option<&str>) -> R<LibWriter> {
        let a = unsafe { ffi::archive_write_new() };
        let pw = password.and_then(|p| CString::new(p).ok());
        let mut w = LibWriter { a, out: Box::new(Out { sink: Some(sink), err: None }), _pw: pw, closed: true };
        let check = |rc: c_int| if rc == OK || rc == WARN { Ok(()) } else { Err(write_failed(&err_string(a))) };
        unsafe {
            match format {
                Format::Zip => {
                    check(ffi::archive_write_set_format_zip(a))?;
                    if let Some(p) = &w._pw {
                        let o = CString::new("zip:encryption=aes256").unwrap();
                        check(ffi::archive_write_set_options(a, o.as_ptr()))?;
                        check(ffi::archive_write_set_passphrase(a, p.as_ptr()))?;
                    }
                }
                _ => {
                    check(ffi::archive_write_set_format_pax_restricted(a))?;
                    check(match format {
                        Format::TarGz => ffi::archive_write_add_filter_gzip(a),
                        Format::TarXz => ffi::archive_write_add_filter_xz(a),
                        Format::TarZst => ffi::archive_write_add_filter_zstd(a),
                        _ => ffi::archive_write_add_filter_none(a),
                    })?;
                }
            }
            ffi::archive_write_set_bytes_in_last_block(a, 1);
            let data = &mut *w.out as *mut Out as *mut c_void;
            let rc = ffi::archive_write_open(a, data, Some(noop_cb), Some(write_cb), Some(noop_cb));
            if rc != OK {
                return Err(w.out.err.take().unwrap_or_else(|| write_failed(&err_string(a))));
            }
            w.closed = false;
        }
        Ok(w)
    }

    fn fail(&mut self) -> FsError {
        self.out.err.take().unwrap_or_else(|| write_failed(&err_string(self.a)))
    }

    fn header(&mut self, name: &str, is_dir: bool, size: u64, modified: i64, mode: u32) -> R<()> {
        let c = CString::new(name).map_err(|_| FsError::new(t("Invalid character")))?;
        unsafe {
            let e = ffi::archive_entry_new();
            ffi::archive_entry_set_pathname_utf8(e, c.as_ptr());
            ffi::archive_entry_set_filetype(e, if is_dir { AE_IFDIR } else { AE_IFREG });
            let perm = mode & 0o7777;
            ffi::archive_entry_set_perm(e, if perm != 0 { perm } else if is_dir { 0o755 } else { 0o644 });
            ffi::archive_entry_set_size(e, if is_dir { 0 } else { size as i64 });
            if modified > 0 {
                ffi::archive_entry_set_mtime(e, (modified / 1000) as libc::time_t, ((modified % 1000) * 1_000_000) as c_long);
            }
            let rc = ffi::archive_write_header(self.a, e);
            ffi::archive_entry_free(e);
            if rc != OK && rc != WARN {
                return Err(self.fail());
            }
        }
        Ok(())
    }
}

impl ArchiveSink for LibWriter {
    fn dir(&mut self, name: &str, modified: i64, mode: u32) -> R<()> {
        self.header(name, true, 0, modified, mode)?;
        unsafe { ffi::archive_write_finish_entry(self.a) };
        Ok(())
    }
    fn file(&mut self, name: &str, size: u64, modified: i64, mode: u32, input: &mut dyn Read, progress: &mut dyn FnMut(u64) -> bool) -> R<()> {
        self.header(name, false, size, modified, mode)?;
        let mut buf = vec![0u8; 256 * 1024];
        let mut total = 0u64;
        loop {
            let n = match input.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(FsError::new(f("{what} failed: {error}", &[("what", &t("Reading")), ("error", &e)]))),
            };
            total += n as u64;
            if total > size {
                return Err(changed_size(name));
            }
            let mut off = 0;
            while off < n {
                let w = unsafe { ffi::archive_write_data(self.a, buf[off..n].as_ptr() as *const c_void, n - off) };
                if w <= 0 {
                    return Err(self.fail());
                }
                off += w as usize;
            }
            if !progress(n as u64) {
                return Err(FsError::cancelled());
            }
        }
        if total != size {
            return Err(changed_size(name));
        }
        if unsafe { ffi::archive_write_finish_entry(self.a) } < WARN {
            return Err(self.fail());
        }
        Ok(())
    }
    fn finish(mut self: Box<Self>) -> R<()> {
        let rc = unsafe { ffi::archive_write_close(self.a) };
        self.closed = true;
        if rc != OK && rc != WARN {
            return Err(self.fail());
        }
        if let Some(e) = self.out.err.take() {
            return Err(e);
        }
        let sink = self.out.sink.take().ok_or_else(|| write_failed(&"archive"))?;
        sink.finish()
    }
}

impl Drop for LibWriter {
    fn drop(&mut self) {
        unsafe {
            if !self.closed {
                // Unfinished: nothing more reaches the Sink.
                self.out.sink = None;
                ffi::archive_write_close(self.a);
            }
            ffi::archive_write_free(self.a);
        }
    }
}

/// 7z: written to a temporary file (it needs to seek), then streamed into the Sink.
struct SevenWriter {
    w: Option<sevenz_rust2::ArchiveWriter<std::fs::File>>,
    tmp: PathBuf,
    out: Option<Box<dyn Sink>>,
}

impl SevenWriter {
    fn new(out: Box<dyn Sink>, password: Option<&str>) -> R<SevenWriter> {
        let dir = crate::data::paths::cache_dir();
        let tmp = dir.join(format!("pack-{}-{}.7z", std::process::id(), crate::data::paths::now_ms()));
        let file = std::fs::File::options().read(true).write(true).create_new(true).open(&tmp).map_err(|e| FsError::from_io(e, t("Creating file"), &tmp.to_string_lossy()))?;
        let mut me = SevenWriter { w: None, tmp, out: Some(out) };
        let mut w = sevenz_rust2::ArchiveWriter::new(file).map_err(|e| write_failed(&e))?;
        use sevenz_rust2::encoder_options::{AesEncoderOptions, Lzma2Options};
        match password {
            Some(p) => {
                w.set_content_methods(vec![AesEncoderOptions::new(sevenz_rust2::Password::new(p)).into(), Lzma2Options::from_level(6).into()]);
                w.set_encrypt_header(true);
            }
            None => {
                w.set_content_methods(vec![Lzma2Options::from_level(6).into()]);
                w.set_encrypt_header(false);
            }
        }
        me.w = Some(w);
        Ok(me)
    }

    fn entry(name: &str, dir: bool, modified: i64) -> sevenz_rust2::ArchiveEntry {
        let mut e = if dir { sevenz_rust2::ArchiveEntry::new_directory(name.trim_end_matches('/')) } else { sevenz_rust2::ArchiveEntry::new_file(name) };
        if modified > 0 {
            if let Ok(t) = sevenz_rust2::NtTime::try_from(std::time::UNIX_EPOCH + std::time::Duration::from_millis(modified as u64)) {
                e.last_modified_date = t;
                e.has_last_modified_date = true;
            }
        }
        e
    }
}

/// Counts what passes, tells [progress], and remembers why it stopped.
struct Counted<'a> {
    inner: &'a mut dyn Read,
    progress: &'a mut dyn FnMut(u64) -> bool,
    total: u64,
    cancelled: bool,
    err: Option<String>,
}
impl Read for Counted<'_> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        let n = match self.inner.read(b) {
            Ok(n) => n,
            Err(e) => {
                self.err = Some(e.to_string());
                return Err(e);
            }
        };
        self.total += n as u64;
        if n > 0 && !(self.progress)(n as u64) {
            self.cancelled = true;
            return Err(std::io::Error::other("cancelled"));
        }
        Ok(n)
    }
}

impl ArchiveSink for SevenWriter {
    fn dir(&mut self, name: &str, modified: i64, _mode: u32) -> R<()> {
        let w = self.w.as_mut().ok_or_else(|| write_failed(&"7z"))?;
        w.push_archive_entry::<&[u8]>(Self::entry(name, true, modified), None).map_err(|e| write_failed(&e))?;
        Ok(())
    }
    fn file(&mut self, name: &str, size: u64, modified: i64, _mode: u32, input: &mut dyn Read, progress: &mut dyn FnMut(u64) -> bool) -> R<()> {
        let w = self.w.as_mut().ok_or_else(|| write_failed(&"7z"))?;
        let mut c = Counted { inner: input, progress, total: 0, cancelled: false, err: None };
        let r = w.push_archive_entry(Self::entry(name, false, modified), Some(&mut c));
        if c.cancelled {
            return Err(FsError::cancelled());
        }
        if let Some(e) = c.err {
            return Err(FsError::new(f("{what} failed: {error}", &[("what", &t("Reading")), ("error", &e)])));
        }
        r.map_err(|e| write_failed(&e))?;
        if c.total != size {
            return Err(changed_size(name));
        }
        Ok(())
    }
    fn finish(mut self: Box<Self>) -> R<()> {
        let w = self.w.take().ok_or_else(|| write_failed(&"7z"))?;
        let mut file = w.finish().map_err(|e| write_failed(&e))?;
        file.flush().map_err(|e| write_failed(&e))?;
        file.seek(SeekFrom::Start(0)).map_err(|e| write_failed(&e))?;
        let mut out = self.out.take().ok_or_else(|| write_failed(&"7z"))?;
        super::copy_stream(&mut file, &mut out, |_| true)?;
        out.finish()
    }
}

impl Drop for SevenWriter {
    fn drop(&mut self) {
        self.w.take();
        let _ = std::fs::remove_file(&self.tmp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::local::LocalVfs;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("fc-arc-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn make(format: Format, path: &std::path::Path, password: Option<&str>) {
        let out = LocalVfs.open_write(&path.to_string_lossy()).unwrap();
        let mut w = writer(format, out, password).unwrap();
        w.dir("top/", 1_700_000_000_000, 0o755).unwrap();
        w.dir("top/sub/", 1_700_000_000_000, 0o755).unwrap();
        let data = b"hello archive".to_vec();
        w.file("top/sub/a.txt", data.len() as u64, 1_700_000_000_000, 0o640, &mut &data[..], &mut |_| true).unwrap();
        let big: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        w.file("top/big.bin", big.len() as u64, 0, 0o644, &mut &big[..], &mut |_| true).unwrap();
        w.file("loose.txt", 3, 0, 0, &mut &b"xyz"[..], &mut |_| true).unwrap();
        w.finish().unwrap();
    }

    fn check(id: &str) {
        let a = ArchiveVfs::open(id).unwrap();
        let names: Vec<String> = a.list("/").unwrap().iter().map(|e| e.name.clone()).collect();
        assert!(names.contains(&"top".to_string()) && names.contains(&"loose.txt".to_string()), "{names:?}");
        let mut b = vec![];
        a.open_read("/top/sub/a.txt").unwrap().read_to_end(&mut b).unwrap();
        assert_eq!(b, b"hello archive");
        let mut b = vec![];
        a.open_read("/top/big.bin").unwrap().read_to_end(&mut b).unwrap();
        assert_eq!(b.len(), 300_000);
        assert_eq!(b[1000], (1000 % 251) as u8);
        assert!(a.stat("/top/sub").unwrap().is_dir);
        assert!(a.open_write("/x").is_err());
        let mut seen = vec![];
        a.for_each_entry(&mut |e, r| {
            if let Some(r) = r {
                let mut v = vec![];
                r.read_to_end(&mut v).unwrap();
                seen.push((e.path.clone(), v.len()));
            } else {
                seen.push((e.path.clone(), usize::MAX));
            }
            Ok(())
        })
        .unwrap();
        assert!(seen.contains(&("/top/sub/a.txt".to_string(), 13)), "{seen:?}");
        assert!(seen.contains(&("/top/sub".to_string(), usize::MAX)));
        assert_eq!(a.total_size(), 13 + 300_000 + 3);
    }

    #[test]
    fn writes_and_reads_every_format() {
        let d = dir("formats");
        for fm in FORMATS {
            let p = d.join(format!("t{}", fm.ext()));
            make(fm, &p, None);
            let id = id_for(&Location::local(p.to_string_lossy().to_string()));
            check(&id);
            let a = ArchiveVfs::open(&id).unwrap();
            assert_eq!(a.base_name(), "t");
            assert!(!a.is_single_file());
            assert!(!a.format_label().is_empty(), "{fm:?}");
        }
        let a = ArchiveVfs::open(&id_for(&Location::local(d.join("t.tar.gz").to_string_lossy().to_string()))).unwrap();
        assert_eq!(a.format_label(), "TAR.GZ");
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn passwords() {
        let d = dir("pw");
        for fm in [Format::Zip, Format::SevenZ] {
            let p = d.join(format!("s{}", fm.ext()));
            make(fm, &p, Some("secret"));
            let id = id_for(&Location::local(p.to_string_lossy().to_string()));
            match ArchiveVfs::open(&id) {
                Err(e) => assert_eq!(e.kind, ErrKind::Password { wrong: false }, "{fm:?} {e:?}"),
                Ok(_) => panic!("{fm:?} opened without a password"),
            }
            set_password(&id, "nope");
            match ArchiveVfs::open(&id) {
                Err(e) => assert_eq!(e.kind, ErrKind::Password { wrong: true }, "{fm:?} {e:?}"),
                Ok(_) => panic!("{fm:?} opened with a wrong password"),
            }
            set_password(&id, "secret");
            check(&id);
        }
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn single_files_and_unsafe_names() {
        let d = dir("single");
        let p = d.join("notes.txt.gz");
        if std::process::Command::new("sh").arg("-c").arg(format!("printf 'some notes' | gzip > '{}'", p.display())).status().map(|s| s.success()).unwrap_or(false) {
            let a = ArchiveVfs::open(&id_for(&Location::local(p.to_string_lossy().to_string()))).unwrap();
            assert!(a.is_single_file());
            assert_eq!(a.format_label(), "gzip compressed file");
            assert_eq!(a.base_name(), "notes.txt");
            let mut b = String::new();
            a.open_read("/notes.txt").unwrap().read_to_string(&mut b).unwrap();
            assert_eq!(b, "some notes");
        }
        // A tar with "../evil" and a symlink, made by hand (ustar headers).
        fn hdr(out: &mut Vec<u8>, name: &str, kind: u8, data: &[u8], link: &str) {
            let mut h = [0u8; 512];
            h[..name.len()].copy_from_slice(name.as_bytes());
            h[100..107].copy_from_slice(b"0000644");
            h[108..115].copy_from_slice(b"0000000");
            h[116..123].copy_from_slice(b"0000000");
            h[124..135].copy_from_slice(format!("{:011o}", data.len()).as_bytes());
            h[136..147].copy_from_slice(b"00000000000");
            h[156] = kind;
            h[157..157 + link.len()].copy_from_slice(link.as_bytes());
            h[257..263].copy_from_slice(b"ustar\0");
            h[263..265].copy_from_slice(b"00");
            h[148..156].copy_from_slice(b"        ");
            let sum: u32 = h.iter().map(|b| *b as u32).sum();
            h[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
            out.extend_from_slice(&h);
            out.extend_from_slice(data);
            out.resize(out.len().div_ceil(512) * 512, 0);
        }
        let tar = d.join("bad.tar");
        let mut out = vec![];
        hdr(&mut out, "../evil", b'0', b"bad", "");
        hdr(&mut out, "link", b'2', b"", "/etc/passwd");
        hdr(&mut out, "ok.txt", b'0', b"fine", "");
        out.extend_from_slice(&[0u8; 1024]);
        std::fs::write(&tar, out).unwrap();
        let a = ArchiveVfs::open(&id_for(&Location::local(tar.to_string_lossy().to_string()))).unwrap();
        let names: Vec<String> = a.list("/").unwrap().iter().map(|e| e.name.clone()).collect();
        assert_eq!(names, vec!["ok.txt".to_string()]);
        assert_eq!(a.skipped(), (1, 1));
        assert_eq!(a.format_label(), "TAR");
        let mut n = 0;
        a.for_each_entry(&mut |e, r| {
            assert_eq!(e.path, "/ok.txt");
            let mut s = String::new();
            r.unwrap().read_to_string(&mut s).unwrap();
            assert_eq!(s, "fine");
            n += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(n, 1);
        // Not an archive.
        let txt = d.join("plain.txt");
        std::fs::write(&txt, "just text").unwrap();
        assert!(ArchiveVfs::open(&id_for(&Location::local(txt.to_string_lossy().to_string()))).is_err());
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn system_tools_archives() {
        // Zip made by Info-ZIP's zip, when it's installed (synthetic files only).
        let d = dir("tools");
        std::fs::create_dir_all(d.join("in/x")).unwrap();
        std::fs::write(d.join("in/x/f.txt"), "from zip").unwrap();
        let ok = std::process::Command::new("sh").arg("-c").arg(format!("cd '{}' && zip -qr ../z.zip .", d.join("in").display())).status().map(|s| s.success()).unwrap_or(false);
        let sh = |c: String| std::process::Command::new("sh").arg("-c").arg(c).status().map(|s| s.success()).unwrap_or(false);
        let has = |t: &str| sh(format!("command -v {t} >/dev/null"));
        let read = |p: &std::path::Path, pw: Option<&str>, path: &str| -> String {
            let id = id_for(&Location::local(p.to_string_lossy().to_string()));
            if let Some(pw) = pw {
                set_password(&id, pw);
            }
            let a = ArchiveVfs::open(&id).unwrap();
            let mut s = String::new();
            a.open_read(path).unwrap().read_to_string(&mut s).unwrap();
            s
        };
        if has("7z") {
            // 7-Zip's own encrypted 7z with hidden names, and AES zip, read here.
            assert!(sh(format!("cd '{}' && 7z a -bd -y -psecret -mhe=on ../e.7z . >/dev/null && 7z a -bd -y -tzip -psecret -mem=AES256 ../e.zip . >/dev/null", d.join("in").display())));
            assert_eq!(read(&d.join("e.7z"), Some("secret"), "/x/f.txt"), "from zip");
            assert_eq!(read(&d.join("e.zip"), Some("secret"), "/x/f.txt"), "from zip");
            // Ours, tested by 7-Zip.
            for fm in [Format::Zip, Format::SevenZ] {
                let p = d.join(format!("ours{}", fm.ext()));
                make(fm, &p, Some("secret"));
                assert!(sh(format!("7z t -bd -psecret '{}' >/dev/null", p.display())), "7z can't test our {fm:?}");
            }
        }
        if has("bsdtar") {
            for (fl, name) in [("-J", "b.tar.xz"), ("--format cpio", "b.cpio"), ("--zstd", "b.tar.zst")] {
                assert!(sh(format!("cd '{}' && bsdtar -c {fl} -f ../{name} x", d.join("in").display())));
                assert_eq!(read(&d.join(name), None, "/x/f.txt"), "from zip");
            }
            // Ours, listed by bsdtar.
            let p = d.join("ours.tar.gz");
            make(Format::TarGz, &p, None);
            assert!(sh(format!("bsdtar -tzf '{}' | grep -q top/sub/a.txt", p.display())));
        }
        if ok {
            let a = ArchiveVfs::open(&id_for(&Location::local(d.parent().unwrap().join("z.zip").to_string_lossy().to_string()))).unwrap();
            let mut s = String::new();
            a.open_read("/x/f.txt").unwrap().read_to_string(&mut s).unwrap();
            assert_eq!(s, "from zip");
            std::fs::remove_file(d.parent().unwrap().join("z.zip")).ok();
        }
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn ids_round_trip() {
        let l = Location::new("net:ab", "/x|y.zip");
        let id = id_for(&l);
        assert!(!id[PREFIX.len()..].contains('|'));
        assert_eq!(archive_of(&id), Some(l));
        let inner = Location::new(id.clone(), "/a/b");
        assert_eq!(Location::from_key(&inner.key()), Some(inner));
    }
}
