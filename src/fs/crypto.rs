// SPDX-License-Identifier: GPL-3.0-only
//! Cryptomator vaults opened like folders (CryptoVfs.kt): a format 8 (SIV_GCM) vault in any other
//! file system — this phone, a server, even another vault — shown as a normal folder tree once
//! unlocked. Everything is encrypted and decrypted on the fly; nothing decrypted is written anywhere
//! but into the vault itself. The keys live only in memory while unlocked; [CryptoVfs::lock] wipes
//! them. Decrypted names are checked like names from a server, so none can climb out of a folder.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use base64::Engine;

use super::{ErrKind, FileEntry, FsError, Location, R, Sink, Source, Space, Vfs, paths, registry};
use crate::crypt::{self, Cryptor, Header, VaultError};
use crate::i18n::t;

pub const PREFIX: &str = "crypt:";
pub const VAULT_FILE: &str = crypt::VAULT_FILE;
pub const MASTERKEY_FILE: &str = crypt::MASTERKEY_FILE;

/// The id of the vault whose folder is [folder]. Base64 keeps the "|" of location keys out, so a
/// vault inside a vault (or an archive) still has an id that parses.
pub fn id_for(folder: &Location) -> String {
    format!("{PREFIX}{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(folder.key()))
}

/// The folder a "crypt:" id stands for.
pub fn folder_of(id: &str) -> Option<Location> {
    let b = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(id.strip_prefix(PREFIX)?).ok()?;
    Location::from_key(&String::from_utf8(b).ok()?)
}

/// A folder listing that is a Cryptomator vault (vault.cryptomator and masterkey.cryptomator).
pub fn is_vault(entries: &[FileEntry]) -> bool {
    entries.iter().any(|e| !e.is_dir && e.name == VAULT_FILE) && entries.iter().any(|e| !e.is_dir && e.name == MASTERKEY_FILE)
}

fn locked() -> FsError {
    FsError::kind(ErrKind::VaultLocked, t("This vault is locked."))
}
fn damaged() -> FsError {
    FsError::new(t("This vault's settings files are damaged or weren't made by Cryptomator."))
}
/// One file in the vault, not the vault itself.
fn damaged_file() -> FsError {
    FsError::new(t("This file in the vault is damaged or incomplete. It was left as it is."))
}
fn data_error() -> std::io::Error {
    std::io::Error::other(t("This file in the vault is damaged or incomplete. It was left as it is."))
}

fn vault_error(e: VaultError) -> FsError {
    match e {
        VaultError::WrongPassword => FsError::kind(ErrKind::Password { wrong: true }, t("That password didn't work. Try again.")),
        VaultError::Format => FsError::new(t("This vault uses a Cryptomator vault format FilesCtrl can't open. FilesCtrl opens format 8 vaults (Cryptomator 1.6 and newer).")),
        VaultError::Cipher => FsError::new(t("This vault uses Cryptomator's older SIV_CTRMAC encryption, which FilesCtrl can't open yet. Vaults created with Cryptomator 1.6 or newer use SIV_GCM and open here.")),
        VaultError::TooMuchMemory => FsError::new(t("This vault's password settings need more memory than FilesCtrl can use on a phone.")),
        VaultError::Damaged => damaged(),
    }
}

pub struct CryptoVfs {
    id: String,
    /// Where the vault's encrypted files are.
    folder: Location,
    cryptor: RwLock<Option<Arc<Cryptor>>>,
    threshold: AtomicUsize,
    /// Cleartext folder path -> directory ID.
    dir_ids: Mutex<HashMap<String, String>>,
}

/// A node (file or folder) as stored: its name in the parent's ciphertext folder.
struct Node {
    long_name: String,
    shortened: bool,
    path: String,
}

impl Node {
    fn content_path(&self) -> String {
        if self.shortened { paths::join(&self.path, crypt::CONTENTS_FILE) } else { self.path.clone() }
    }
    fn dir_file(&self) -> String {
        paths::join(&self.path, crypt::DIR_FILE)
    }
    fn name_file(&self) -> String {
        paths::join(&self.path, crypt::NAME_FILE)
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Kind {
    File,
    Dir,
    Other,
}

impl CryptoVfs {
    pub fn new(id: &str) -> R<Self> {
        let folder = folder_of(id).ok_or_else(|| FsError::new(t("Not found")))?;
        let root = paths::normalize(&folder.path).ok_or_else(|| FsError::new(t("Not found")))?;
        Ok(CryptoVfs {
            id: id.to_string(),
            folder: Location::new(folder.vfs, root),
            cryptor: RwLock::new(None),
            threshold: AtomicUsize::new(crypt::DEFAULT_SHORTENING_THRESHOLD),
            dir_ids: Mutex::new(HashMap::new()),
        })
    }

    pub fn unlocked(&self) -> bool {
        self.cryptor.read().unwrap().as_ref().map(|c| !c.key.destroyed()).unwrap_or(false)
    }

    /// Checks [password] (slow: scrypt; off the main thread) and keeps the keys in memory.
    pub fn unlock(&self, password: &str) -> R<()> {
        let inner = self.inner()?;
        let jwt = String::from_utf8_lossy(&self.read_small(&*inner, &self.ip(VAULT_FILE), 64 * 1024)?).to_string();
        let key_name = crypt::masterkey_file_name(&jwt).map_err(vault_error)?;
        if !paths::is_safe_name(&key_name) || key_name.contains('\\') {
            return Err(damaged());
        }
        let json = String::from_utf8_lossy(&self.read_small(&*inner, &self.ip(&key_name), 64 * 1024)?).to_string();
        let key = crypt::unlock_masterkey(&json, password).map_err(vault_error)?;
        let cfg = crypt::verify_config(&jwt, &key).map_err(vault_error)?;
        self.dir_ids.lock().unwrap().clear();
        self.threshold.store(cfg.shortening_threshold, Ordering::SeqCst);
        *self.cryptor.write().unwrap() = Some(Arc::new(Cryptor::new(key)));
        crate::events::send(crate::events::Event::Vaults);
        Ok(())
    }

    /// Wipes the keys. Open streams stop working; the next use asks for the password again.
    pub fn lock(&self) {
        crate::data::copies::forget_played();
        let c = self.cryptor.write().unwrap().take();
        if let Some(c) = c {
            c.key.destroy();
        }
        self.dir_ids.lock().unwrap().clear();
        crate::events::send(crate::events::Event::Vaults);
    }

    fn c(&self) -> R<Arc<Cryptor>> {
        self.cryptor.read().unwrap().clone().filter(|c| !c.key.destroyed()).ok_or_else(locked)
    }

    fn inner(&self) -> R<Arc<dyn Vfs>> {
        registry::get(&self.folder.vfs)
    }

    fn ip(&self, rel: &str) -> String {
        paths::join(&self.folder.path, rel)
    }

    fn read_small(&self, inner: &dyn Vfs, path: &str, max: u64) -> R<Vec<u8>> {
        let b = super::read_all(inner, path, max)?;
        if b.len() as u64 > max {
            return Err(damaged());
        }
        Ok(b)
    }

    fn segments(path: &str) -> R<Vec<String>> {
        let p = paths::normalize(path).ok_or_else(|| FsError::not_found(path))?;
        Ok(p.split('/').filter(|s| !s.is_empty()).map(String::from).collect())
    }

    fn cipher_dir(&self, c: &Cryptor, dir_id: &str) -> R<String> {
        Ok(self.ip(&c.dir_path(dir_id).ok_or_else(locked)?))
    }

    fn node(&self, c: &Cryptor, parent_id: &str, name: &str) -> R<Node> {
        let long_name = c.encrypt_name(name, parent_id).ok_or_else(locked)?;
        let shortened = long_name.len() > self.threshold.load(Ordering::SeqCst);
        let stored = if shortened { crypt::shortened_name(&long_name) } else { long_name.clone() };
        Ok(Node { path: paths::join(&self.cipher_dir(c, parent_id)?, &stored), long_name, shortened })
    }

    /// Directory ID of the cleartext folder [path] ("" for the vault's top folder).
    fn dir_id_of(&self, inner: &dyn Vfs, c: &Cryptor, path: &str) -> R<String> {
        let mut id = String::new();
        let mut p = String::new();
        for s in Self::segments(path)? {
            p = format!("{p}/{s}");
            if let Some(cached) = self.dir_ids.lock().unwrap().get(&p).cloned() {
                id = cached;
                continue;
            }
            let node = self.node(c, &id, &s)?;
            let raw = match self.read_small(inner, &node.dir_file(), crypt::MAX_DIR_ID as u64) {
                Ok(r) => r,
                Err(e) if e.is_not_found() => {
                    if inner.exists(&node.path) {
                        return Err(FsError::new(t("Not a folder")));
                    }
                    return Err(FsError::not_found(path));
                }
                Err(e) => return Err(e),
            };
            id = String::from_utf8(raw).map_err(|_| damaged())?;
            self.dir_ids.lock().unwrap().insert(p.clone(), id.clone());
        }
        Ok(id)
    }

    fn node_of(&self, inner: &dyn Vfs, c: &Cryptor, path: &str) -> R<(String, Node)> {
        let segs = Self::segments(path)?;
        let Some((last, parents)) = segs.split_last() else { return Err(FsError::new(t("The top folder can't be renamed"))) };
        let parent_id = self.dir_id_of(inner, c, &format!("/{}", parents.join("/")))?;
        let n = self.node(c, &parent_id, last)?;
        Ok((parent_id, n))
    }

    fn forget(&self, path: &str) {
        let Some(p) = paths::normalize(path) else { return };
        self.dir_ids.lock().unwrap().retain(|k, _| !(k == &p || k.starts_with(&format!("{p}/"))));
    }

    /// What [n] is, with the stat for size and date; None when it doesn't exist.
    fn kind(&self, inner: &dyn Vfs, n: &Node) -> R<Option<(Kind, FileEntry)>> {
        let st = match inner.stat(&n.path) {
            Ok(s) => s,
            Err(e) if e.is_not_found() => return Ok(None),
            Err(e) => return Err(e),
        };
        if !n.shortened {
            return Ok(Some((if st.is_dir { Kind::Dir } else { Kind::File }, st)));
        }
        if !st.is_dir {
            return Ok(Some((Kind::Other, st)));
        }
        let kids = inner.list(&n.path)?;
        if let Some(c) = kids.iter().find(|k| k.name == crypt::CONTENTS_FILE && !k.is_dir) {
            return Ok(Some((Kind::File, c.clone())));
        }
        if kids.iter().any(|k| k.name == crypt::DIR_FILE) {
            return Ok(Some((Kind::Dir, st)));
        }
        Ok(Some((Kind::Other, st)))
    }

    fn entry(&self, path: &str, kind: Kind, st: &FileEntry) -> FileEntry {
        let size = if kind == Kind::File { crypt::cleartext_size(st.size).unwrap_or(0) } else { 0 };
        FileEntry::new(&self.id, path, kind == Kind::Dir, size, st.modified)
    }

    fn write_small(inner: &dyn Vfs, path: &str, data: &[u8]) -> R<()> {
        super::write_all(inner, path, data)
    }
}

/// Reads a vault file, decrypting chunk by chunk; seeking jumps to the chunk that holds the offset.
struct DecReader {
    c: Arc<Cryptor>,
    inner_vfs: Arc<dyn Vfs>,
    path: String,
    inner: Box<dyn Source>,
    inner_pos: u64,
    header: Header,
    size: u64,
    pos: u64,
    buf: Vec<u8>,
    buf_chunk: Option<u64>,
}

impl DecReader {
    fn load(&mut self, chunk: u64) -> std::io::Result<()> {
        let at = crypt::HEADER_SIZE as u64 + chunk * crypt::CT_CHUNK as u64;
        if self.inner_pos != at {
            if self.inner.seek(SeekFrom::Start(at)).is_err() {
                // Not seekable: start again and read up to the chunk.
                if at < self.inner_pos {
                    self.inner = self.inner_vfs.open_read(&self.path)?;
                    self.inner_pos = 0;
                }
                let skip = at - self.inner_pos;
                std::io::copy(&mut (&mut self.inner).take(skip), &mut std::io::sink())?;
            }
            self.inner_pos = at;
        }
        let mut ct = vec![0u8; crypt::CT_CHUNK];
        let mut n = 0;
        while n < ct.len() {
            match self.inner.read(&mut ct[n..]) {
                Ok(0) => break,
                Ok(k) => n += k,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        self.inner_pos += n as u64;
        self.buf = if n == 0 { vec![] } else { self.c.decrypt_chunk(&ct[..n], chunk, &self.header).map_err(|_| data_error())? };
        self.buf_chunk = Some(chunk);
        Ok(())
    }
}

impl Read for DecReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if out.is_empty() || self.pos >= self.size {
            return Ok(0);
        }
        if self.c.key.destroyed() {
            return Err(std::io::Error::other(t("This vault is locked.")));
        }
        let chunk = self.pos / crypt::CHUNK as u64;
        if self.buf_chunk != Some(chunk) {
            self.load(chunk)?;
        }
        let off = (self.pos % crypt::CHUNK as u64) as usize;
        if off >= self.buf.len() {
            return Ok(0);
        }
        let k = out.len().min(self.buf.len() - off);
        out[..k].copy_from_slice(&self.buf[off..off + k]);
        self.pos += k as u64;
        Ok(k)
    }
}

impl Seek for DecReader {
    fn seek(&mut self, p: SeekFrom) -> std::io::Result<u64> {
        let np = match p {
            SeekFrom::Start(o) => o as i64,
            SeekFrom::Current(o) => self.pos as i64 + o,
            SeekFrom::End(o) => self.size as i64 + o,
        };
        if np < 0 {
            return Err(std::io::Error::other("seek before start"));
        }
        self.pos = np as u64;
        Ok(self.pos)
    }
}

impl Drop for DecReader {
    fn drop(&mut self) {
        self.buf.fill(0);
    }
}

/// Writes a vault file: the header first, then 32 KiB chunks; [Sink::finish] writes the last one.
struct EncSink {
    c: Arc<Cryptor>,
    inner: Box<dyn Sink>,
    header: Header,
    buf: Vec<u8>,
    chunk: u64,
}

impl EncSink {
    fn flush_chunk(&mut self) -> std::io::Result<()> {
        let ct = self.c.encrypt_chunk(&self.buf, self.chunk, &self.header).map_err(|_| std::io::Error::other(t("This vault is locked.")))?;
        self.inner.write_all(&ct)?;
        self.chunk += 1;
        self.buf.fill(0);
        self.buf.clear();
        Ok(())
    }
}

impl Write for EncSink {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let mut rest = data;
        while !rest.is_empty() {
            let k = rest.len().min(crypt::CHUNK - self.buf.len());
            self.buf.extend_from_slice(&rest[..k]);
            rest = &rest[k..];
            if self.buf.len() == crypt::CHUNK {
                self.flush_chunk()?;
            }
        }
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

impl Sink for EncSink {
    fn finish(mut self: Box<Self>) -> R<()> {
        if !self.buf.is_empty() {
            self.flush_chunk().map_err(|e| FsError::new(e.to_string()))?;
        }
        let EncSink { inner, .. } = *self;
        inner.finish()
    }
}

impl Vfs for CryptoVfs {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn title(&self) -> String {
        paths::name(&self.folder.path)
    }
    fn is_remote(&self) -> bool {
        self.inner().map(|v| v.is_remote()).unwrap_or(false)
    }
    fn read_only(&self) -> bool {
        self.inner().map(|v| v.read_only()).unwrap_or(false)
    }
    fn root_of(&self, _path: &str) -> (String, String) {
        ("/".into(), self.title())
    }

    fn list(&self, dir: &str) -> R<Vec<FileEntry>> {
        let c = self.c()?;
        let inner = self.inner()?;
        let clear_dir = paths::normalize(dir).ok_or_else(|| FsError::not_found(dir))?;
        let dir_id = self.dir_id_of(&*inner, &c, &clear_dir)?;
        let cdir = self.cipher_dir(&c, &dir_id)?;
        let kids = match inner.list(&cdir) {
            Ok(k) => k,
            Err(e) if e.is_not_found() => return Err(FsError::new(t("The encrypted files of this folder are missing from the vault. Cryptomator's health check can repair it."))),
            Err(e) => return Err(e),
        };
        let mut out = Vec::with_capacity(kids.len());
        let mut seen = std::collections::HashSet::new();
        for k in kids {
            if k.name == crypt::DIR_ID_BACKUP {
                continue;
            }
            if k.name.ends_with(crypt::C9R) {
                let Some(name) = c.decrypt_name(&k.name, &dir_id) else { continue };
                if !paths::is_safe_name(&name) || !seen.insert(name.clone()) {
                    continue;
                }
                // A .c9r folder is a directory (or, rarely, a symbolic link, which opening reports).
                out.push(self.entry(&paths::join(&clear_dir, &name), if k.is_dir { Kind::Dir } else { Kind::File }, &k));
            } else if k.name.ends_with(crypt::C9S) && k.is_dir {
                let Ok(inside) = inner.list(&k.path) else { continue };
                let Ok(long) = self.read_small(&*inner, &paths::join(&k.path, crypt::NAME_FILE), 16 * 1024) else { continue };
                let long = String::from_utf8_lossy(&long).to_string();
                // The folder's name must be the hash of the long name it claims to stand for.
                if crypt::shortened_name(&long) != k.name {
                    continue;
                }
                let Some(name) = c.decrypt_name(&long, &dir_id) else { continue };
                if !paths::is_safe_name(&name) || !seen.insert(name.clone()) {
                    continue;
                }
                let p = paths::join(&clear_dir, &name);
                if let Some(contents) = inside.iter().find(|x| x.name == crypt::CONTENTS_FILE && !x.is_dir) {
                    out.push(self.entry(&p, Kind::File, contents));
                } else if inside.iter().any(|x| x.name == crypt::DIR_FILE) {
                    out.push(self.entry(&p, Kind::Dir, &k));
                }
            }
        }
        Ok(out)
    }

    fn stat(&self, path: &str) -> R<FileEntry> {
        let c = self.c()?;
        let inner = self.inner()?;
        let segs = Self::segments(path)?;
        if segs.is_empty() {
            let st = inner.stat(&self.folder.path)?;
            let mut e = FileEntry::new(&self.id, "/", true, 0, st.modified);
            e.name = self.title();
            return Ok(e);
        }
        let (_, n) = self.node_of(&*inner, &c, path)?;
        match self.kind(&*inner, &n)? {
            Some((k, st)) if k != Kind::Other => Ok(self.entry(&format!("/{}", segs.join("/")), k, &st)),
            _ => Err(FsError::not_found(path)),
        }
    }

    fn open_read(&self, path: &str) -> R<Box<dyn Source>> {
        let c = self.c()?;
        let inner = self.inner()?;
        let (_, n) = self.node_of(&*inner, &c, path)?;
        let (kind, st) = self.kind(&*inner, &n)?.ok_or_else(|| FsError::not_found(path))?;
        if kind != Kind::File {
            return Err(FsError::new(t("That's a folder")));
        }
        let cp = n.content_path();
        let mut src = inner.open_read(&cp)?;
        let mut hb = [0u8; crypt::HEADER_SIZE];
        src.read_exact(&mut hb).map_err(|_| damaged_file())?;
        let header = c.decrypt_header(&hb).map_err(|_| damaged_file())?;
        // A length no whole file has: never read as an empty one. (Less than the header that was just read:
        // this server doesn't tell sizes, so the file is counted.)
        let stored = if st.size < crypt::HEADER_SIZE as u64 { super::copy_stream(&mut inner.open_read(&cp)?, &mut std::io::sink(), |_| true)? } else { st.size };
        let size = crypt::cleartext_size(stored).ok_or_else(damaged_file)?;
        Ok(Box::new(DecReader { c, inner_vfs: inner, path: cp, inner: src, inner_pos: crypt::HEADER_SIZE as u64, header, size, pos: 0, buf: vec![], buf_chunk: None }))
    }

    fn open_write(&self, path: &str) -> R<Box<dyn Sink>> {
        let c = self.c()?;
        let inner = self.inner()?;
        if inner.read_only() {
            return Err(FsError::read_only());
        }
        let (_, n) = self.node_of(&*inner, &c, path)?;
        let existing = self.kind(&*inner, &n)?;
        if let Some((k, _)) = &existing {
            if *k != Kind::File {
                return Err(FsError::new(t("That's a folder")));
            }
        }
        if n.shortened && existing.is_none() {
            if !inner.exists(&n.path) {
                inner.mkdir(&n.path)?;
            }
            Self::write_small(&*inner, &n.name_file(), n.long_name.as_bytes())?;
        }
        let mut raw = inner.open_write(&n.content_path())?;
        let header = c.new_header();
        let hb = c.encrypt_header(&header).ok_or_else(locked)?;
        raw.write_all(&hb).map_err(|e| FsError::from_io(e, t("Writing"), path))?;
        Ok(Box::new(EncSink { c, inner: raw, header, buf: Vec::with_capacity(crypt::CHUNK), chunk: 0 }))
    }

    fn create_file(&self, path: &str) -> R<()> {
        let c = self.c()?;
        let inner = self.inner()?;
        let (_, n) = self.node_of(&*inner, &c, path)?;
        if self.kind(&*inner, &n)?.is_some() {
            return Err(FsError::kind(ErrKind::Exists, t("Already exists")));
        }
        self.open_write(path)?.finish()
    }

    fn mkdir(&self, path: &str) -> R<()> {
        let c = self.c()?;
        let inner = self.inner()?;
        if inner.read_only() {
            return Err(FsError::read_only());
        }
        let (_, n) = self.node_of(&*inner, &c, path)?;
        if inner.exists(&n.path) {
            return Err(FsError::kind(ErrKind::Exists, t("Already exists")));
        }
        let new_id = crypt::new_uuid();
        // The ciphertext folder first: if anything fails later there's at worst an unused empty folder.
        let rel = c.dir_path(&new_id).ok_or_else(locked)?;
        let d = self.ip("d");
        if !inner.exists(&d) {
            inner.mkdir(&d)?;
        }
        let two = self.ip(&paths::parent(&format!("/{rel}"))[1..]);
        if !inner.exists(&two) {
            inner.mkdir(&two)?;
        }
        let cdir = self.ip(&rel);
        inner.mkdir(&cdir)?;
        // Backup of the ID, so Cryptomator can recover the folder if dir.c9r is ever lost.
        let backup = c.encrypt_file(new_id.as_bytes()).map_err(|_| locked())?;
        Self::write_small(&*inner, &paths::join(&cdir, crypt::DIR_ID_BACKUP), &backup)?;
        inner.mkdir(&n.path)?;
        if n.shortened {
            Self::write_small(&*inner, &n.name_file(), n.long_name.as_bytes())?;
        }
        Self::write_small(&*inner, &n.dir_file(), new_id.as_bytes())
    }

    fn delete(&self, path: &str, _is_dir: bool) -> R<()> {
        let c = self.c()?;
        let inner = self.inner()?;
        let (_, n) = self.node_of(&*inner, &c, path)?;
        let (kind, _) = self.kind(&*inner, &n)?.ok_or_else(|| FsError::not_found(path))?;
        match kind {
            Kind::File => {
                inner.delete(&n.content_path(), false)?;
                if n.shortened {
                    let _ = inner.delete(&n.name_file(), false);
                    inner.delete(&n.path, true)?;
                }
            }
            Kind::Dir => {
                let id = self.dir_id_of(&*inner, &c, path)?;
                let cdir = self.cipher_dir(&c, &id)?;
                let inside = match inner.list(&cdir) {
                    Ok(l) => l,
                    Err(e) if e.is_not_found() => vec![],
                    Err(e) => return Err(e),
                };
                if inside.iter().any(|x| x.name != crypt::DIR_ID_BACKUP) {
                    return Err(FsError::kind(ErrKind::NotEmpty, t("The folder isn't empty.")));
                }
                for x in &inside {
                    inner.delete(&x.path, x.is_dir)?;
                }
                if inner.exists(&cdir) {
                    inner.delete(&cdir, true)?;
                }
                // The two-letter folder above it goes too once it's empty.
                let two = paths::parent(&cdir);
                if inner.list(&two).map(|l| l.is_empty()).unwrap_or(false) {
                    let _ = inner.delete(&two, true);
                }
                inner.delete(&n.dir_file(), false)?;
                if n.shortened {
                    let _ = inner.delete(&n.name_file(), false);
                }
                inner.delete(&n.path, true)?;
                self.forget(path);
            }
            Kind::Other => return Err(FsError::unsupported()),
        }
        Ok(())
    }

    fn rename(&self, from: &str, to: &str) -> R<()> {
        let c = self.c()?;
        let inner = self.inner()?;
        let (_, src) = self.node_of(&*inner, &c, from)?;
        let (_, dst) = self.node_of(&*inner, &c, to)?;
        let (kind, _) = self.kind(&*inner, &src)?.ok_or_else(|| FsError::not_found(from))?;
        if kind == Kind::Other {
            return Err(FsError::unsupported());
        }
        if src.path == dst.path {
            return Ok(());
        }
        if inner.exists(&dst.path) {
            return Err(FsError::exists(to));
        }
        if !src.shortened && !dst.shortened {
            // Files and folders alike: one rename of the encrypted node (a folder's ID stays).
            inner.rename(&src.path, &dst.path)?;
        } else {
            if dst.shortened || kind == Kind::Dir {
                inner.mkdir(&dst.path)?;
            }
            if dst.shortened {
                Self::write_small(&*inner, &dst.name_file(), dst.long_name.as_bytes())?;
            }
            if kind == Kind::Dir {
                inner.rename(&src.dir_file(), &dst.dir_file())?;
            } else {
                inner.rename(&src.content_path(), &dst.content_path())?;
            }
            if src.shortened {
                let _ = inner.delete(&src.name_file(), false);
            }
            if src.shortened || kind == Kind::Dir {
                inner.delete(&src.path, true)?;
            }
        }
        if kind == Kind::Dir {
            self.forget(from);
        }
        Ok(())
    }

    fn set_modified(&self, path: &str, ms: i64) -> R<()> {
        let c = self.c()?;
        let inner = self.inner()?;
        let (_, n) = self.node_of(&*inner, &c, path)?;
        match self.kind(&*inner, &n)? {
            Some((Kind::File, _)) => inner.set_modified(&n.content_path(), ms),
            Some(_) => inner.set_modified(&n.path, ms),
            None => Ok(()),
        }
    }

    fn space(&self, _path: &str) -> Option<Space> {
        self.inner().ok()?.space(&self.folder.path)
    }

    fn exists(&self, path: &str) -> bool {
        self.stat(path).is_ok()
    }
}

/// Makes a new, empty format 8 vault in [folder] of [v] (tests; scrypt N=[n]).
pub fn create_vault(v: &dyn Vfs, folder: &str, password: &str, n: u64) -> R<()> {
    let (json, key) = crypt::new_masterkey_file(password, n, 8);
    let token = crypt::new_config_token(&key);
    if !v.exists(folder) {
        v.mkdir(folder)?;
    }
    super::write_all(v, &paths::join(folder, MASTERKEY_FILE), json.as_bytes())?;
    super::write_all(v, &paths::join(folder, VAULT_FILE), token.as_bytes())?;
    let c = Cryptor::new(key);
    let rel = c.dir_path("").unwrap();
    let mut p = folder.to_string();
    for part in rel.split('/') {
        p = paths::join(&p, part);
        if !v.exists(&p) {
            v.mkdir(&p)?;
        }
    }
    super::write_all(v, &paths::join(&p, crypt::DIR_ID_BACKUP), &c.encrypt_file(b"").unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::local::LocalVfs;

    fn base(name: &str) -> String {
        let d = format!("/tmp/claude-1000/s/844160031733/scratchpad/fc-c/{name}-{}", std::process::id());
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn data(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 7 + i / 251) as u8).collect()
    }

    fn write(v: &CryptoVfs, p: &str, b: &[u8]) {
        let mut w = v.open_write(p).unwrap();
        // Uneven pieces, to cross chunk borders.
        for piece in b.chunks(5000) {
            w.write_all(piece).unwrap();
        }
        w.finish().unwrap();
    }

    fn read(v: &CryptoVfs, p: &str) -> Vec<u8> {
        let mut out = vec![];
        v.open_read(p).unwrap().read_to_end(&mut out).unwrap();
        out
    }

    #[test]
    fn ids_round_trip() {
        let l = Location::new("crypt:abc", "/x|y");
        assert_eq!(folder_of(&id_for(&l)), Some(l));
    }

    #[test]
    fn vault_end_to_end() {
        let d = base("e2e");
        let folder = format!("{d}/My Vault");
        create_vault(&LocalVfs, &folder, "pass word", 1024).unwrap();
        assert!(is_vault(&LocalVfs.list(&folder).unwrap()));
        let v = CryptoVfs::new(&id_for(&Location::local(folder.clone()))).unwrap();
        assert_eq!(v.list("/").unwrap_err().kind, ErrKind::VaultLocked);
        assert_eq!(v.unlock("nope").unwrap_err().kind, ErrKind::Password { wrong: true });
        v.unlock("pass word").unwrap();
        assert!(v.unlocked());
        assert!(v.list("/").unwrap().is_empty());

        v.mkdir("/docs").unwrap();
        v.mkdir("/docs/deep").unwrap();
        for (name, n) in [("empty", 0usize), ("one", 1), ("exact", 32768), ("big", 100_000)] {
            let p = format!("/docs/{name}.bin");
            write(&v, &p, &data(n));
            assert_eq!(read(&v, &p), data(n), "{name}");
            assert_eq!(v.stat(&p).unwrap().size, n as u64);
        }
        // Seeks across chunks.
        let mut r = v.open_read("/docs/big.bin").unwrap();
        let mut b = [0u8; 100];
        r.seek(SeekFrom::Start(40_000)).unwrap();
        r.read_exact(&mut b).unwrap();
        assert_eq!(&b[..], &data(100_000)[40_000..40_100]);
        r.seek(SeekFrom::Start(10)).unwrap();
        r.read_exact(&mut b).unwrap();
        assert_eq!(&b[..], &data(100_000)[10..110]);
        r.seek(SeekFrom::End(-50)).unwrap();
        let mut tail = vec![];
        r.read_to_end(&mut tail).unwrap();
        assert_eq!(tail, &data(100_000)[99_950..]);

        let mut names: Vec<String> = v.list("/docs").unwrap().into_iter().map(|e| e.name).collect();
        names.sort();
        assert_eq!(names, vec!["big.bin", "deep", "empty.bin", "exact.bin", "one.bin"]);
        // Encrypted names only on disk.
        let disk = std::process::Command::new("find").arg(&folder).output().unwrap();
        assert!(!String::from_utf8_lossy(&disk.stdout).contains("docs"));

        // Long names (shortened to .c9s).
        let long = "L".repeat(200) + ".txt";
        write(&v, &format!("/docs/{long}"), b"long one");
        assert_eq!(read(&v, &format!("/docs/{long}")), b"long one");
        let long_dir = "D".repeat(190);
        v.mkdir(&format!("/{long_dir}")).unwrap();
        write(&v, &format!("/{long_dir}/in.txt"), b"inside");
        assert!(v.list("/").unwrap().iter().any(|e| e.name == long_dir && e.is_dir));

        // Rename and move, also between short and long names.
        v.rename("/docs/one.bin", "/docs/uno.bin").unwrap();
        assert_eq!(read(&v, "/docs/uno.bin"), data(1));
        v.rename(&format!("/docs/{long}"), "/docs/short.txt").unwrap();
        assert_eq!(read(&v, "/docs/short.txt"), b"long one");
        v.rename("/docs/short.txt", &format!("/{long}")).unwrap();
        assert_eq!(read(&v, &format!("/{long}")), b"long one");
        v.rename("/docs/deep", "/deeper").unwrap();
        write(&v, "/deeper/x", b"x");
        v.rename(&format!("/{long_dir}"), "/shortdir").unwrap();
        assert_eq!(read(&v, "/shortdir/in.txt"), b"inside");

        // Delete: a non-empty folder is refused; files, then the folder.
        assert_eq!(v.delete("/deeper", true).unwrap_err().kind, ErrKind::NotEmpty);
        v.delete("/deeper/x", false).unwrap();
        v.delete("/deeper", true).unwrap();
        v.delete(&format!("/{long}"), false).unwrap();
        assert!(v.stat("/deeper").is_err());
        assert!(v.create_file("/docs/uno.bin").is_err());
        v.create_file("/new.txt").unwrap();
        assert_eq!(read(&v, "/new.txt"), b"");

        // A fresh instance (another unlock) reads the same.
        v.lock();
        assert!(!v.unlocked());
        assert_eq!(v.stat("/docs").unwrap_err().kind, ErrKind::VaultLocked);
        let v2 = CryptoVfs::new(&id_for(&Location::local(folder.clone()))).unwrap();
        v2.unlock("pass word").unwrap();
        assert_eq!(read(&v2, "/docs/big.bin"), data(100_000));
        // A changed byte is noticed.
        let ct_file = String::from_utf8(std::process::Command::new("sh").arg("-c").arg(format!("find '{folder}/d' -type f -size +90k")).output().unwrap().stdout).unwrap();
        let ct_file = ct_file.lines().next().unwrap().to_string();
        let mut bytes = std::fs::read(&ct_file).unwrap();
        bytes[500] ^= 1;
        std::fs::write(&ct_file, bytes).unwrap();
        let mut out = vec![];
        assert!(v2.open_read("/docs/big.bin").unwrap().read_to_end(&mut out).is_err());
        std::fs::remove_dir_all(&d).ok();
    }
}
