// SPDX-License-Identifier: GPL-3.0-only
//! This phone's storage (LocalVfs.kt): the home folder ("Internal storage"), SD cards and USB
//! drives the system mounted, and the rest of the file system read as the user may.

use std::fs;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::PathBuf;

use gtk::gio;
use gtk::prelude::*;

use super::{FileEntry, FsError, R, Sink, Source, Space, Vfs, paths};
use crate::i18n::t;

pub const ID: &str = "local";

pub struct LocalVfs;

/// A storage volume: the home folder (primary), or a mounted card or drive.
#[derive(Clone, Debug, PartialEq)]
pub struct Volume {
    pub path: String,
    pub label: String,
    pub primary: bool,
    pub removable: bool,
    /// A USB drive (else an SD card or other).
    pub usb: bool,
}

pub fn home() -> String {
    gtk::glib::home_dir().to_string_lossy().to_string()
}

/// The home folder.
pub fn primary() -> Volume {
    Volume { path: home(), label: t("Internal storage").to_string(), primary: true, removable: false, usb: false }
}

/// The home folder first, then mounted cards and drives that have a path on this phone. The first
/// call asks gvfs's services and waits for them (up to a third of a second): never on the way to the first window.
pub fn volumes() -> Vec<Volume> {
    let mut out = vec![primary()];
    for m in gio::VolumeMonitor::get().mounts() {
        let Some(p) = m.root().path() else { continue };
        let p = p.to_string_lossy().to_string();
        if p == "/" || out.iter().any(|v| v.path == p) || p.starts_with(&format!("{}/", home())) && !p.contains("/gvfs/") {
            continue;
        }
        if p.contains("/gvfs/") {
            continue;
        }
        let drive = m.drive();
        let usb = drive.as_ref().and_then(|d| d.identifier("unix-device")).map(|d| d.contains("/sd")).unwrap_or(false) || m.name().to_lowercase().contains("usb");
        let removable = drive.as_ref().map(|d| d.is_removable() || d.is_media_removable()).unwrap_or(true);
        out.push(Volume { path: p, label: m.name().to_string(), primary: false, removable, usb });
    }
    out
}

fn entry(path: &str, md: &fs::Metadata, link: Option<&fs::Metadata>) -> FileEntry {
    // For links: what they point at (a link to a folder browses like a folder).
    let target_md = md;
    let mut e = FileEntry::new(ID, path, target_md.is_dir(), if target_md.is_dir() { 0 } else { target_md.len() }, target_md.mtime() * 1000 + target_md.mtime_nsec() / 1_000_000);
    e.mode = target_md.mode();
    e.uid = target_md.uid() as i64;
    e.gid = target_md.gid() as i64;
    if let Some(l) = link {
        e.is_link = l.file_type().is_symlink();
        if e.is_link {
            e.target = fs::read_link(path).ok().map(|p| p.to_string_lossy().to_string());
        }
    }
    e
}

pub fn statvfs(path: &str) -> Option<Space> {
    let c = std::ffi::CString::new(path).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    let bs = s.f_frsize as u64;
    Some(Space { total: s.f_blocks as u64 * bs, free: s.f_bavail as u64 * bs })
}

struct FileSink {
    f: fs::File,
    path: String,
}
impl Write for FileSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.f.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.f.flush()
    }
}
impl Sink for FileSink {
    fn finish(self: Box<Self>) -> R<()> {
        self.f.sync_all().map_err(|e| FsError::from_io(e, t("Saving"), &self.path))
    }
}

pub fn set_times(path: &str, ms: i64) -> R<()> {
    let c = std::ffi::CString::new(path).map_err(|_| FsError::new(t("Invalid character")))?;
    let ts = libc::timespec { tv_sec: (ms / 1000) as _, tv_nsec: ((ms % 1000) * 1_000_000) as _ };
    let times = [libc::timespec { tv_sec: 0, tv_nsec: libc::UTIME_OMIT }, ts];
    if unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), times.as_ptr(), 0) } != 0 {
        return Err(FsError::from_io(std::io::Error::last_os_error(), t("Setting time"), path));
    }
    Ok(())
}

/// Renames, and fails with EEXIST when something is at [to], also when it came there this moment.
fn rename_new(from: &str, to: &str) -> std::io::Result<()> {
    // (Only the letter case changes: on a card that ignores it, both are the same file.)
    if from.to_lowercase() != to.to_lowercase() {
        let (a, b) = (std::ffi::CString::new(from)?, std::ffi::CString::new(to)?);
        if unsafe { libc::syscall(libc::SYS_renameat2, libc::AT_FDCWD, a.as_ptr(), libc::AT_FDCWD, b.as_ptr(), libc::RENAME_NOREPLACE) } == 0 {
            return Ok(());
        }
        let e = std::io::Error::last_os_error();
        // Not every file system knows that kind of rename.
        if !matches!(e.raw_os_error(), Some(libc::EINVAL | libc::ENOSYS | libc::ENOTSUP)) {
            return Err(e);
        }
    }
    fs::rename(from, to)
}

impl Vfs for LocalVfs {
    fn id(&self) -> String {
        ID.into()
    }
    fn title(&self) -> String {
        t("This phone").into()
    }
    fn can_chmod(&self) -> bool {
        true
    }
    fn root_of(&self, path: &str) -> (String, String) {
        // In the home folder it is the home folder: volumes() leaves out what is mounted inside it.
        let vols = if paths::is_within(path, &home()) { vec![primary()] } else { volumes() };
        // The deepest volume that holds the path.
        let mut best: Option<&Volume> = None;
        for v in &vols {
            if paths::is_within(path, &v.path) && best.map(|b| v.path.len() > b.path.len()).unwrap_or(true) {
                best = Some(v);
            }
        }
        match best {
            Some(v) => (v.path.clone(), v.label.clone()),
            None => ("/".into(), t("Root").into()),
        }
    }
    fn list(&self, dir: &str) -> R<Vec<FileEntry>> {
        let rd = fs::read_dir(dir).map_err(|e| match e.kind() {
            std::io::ErrorKind::PermissionDenied => FsError::new(t("Can't read this folder (permission denied)")),
            std::io::ErrorKind::NotFound => FsError::not_found(dir),
            std::io::ErrorKind::NotADirectory => FsError::new(t("Not a folder")),
            _ => FsError::from_io(e, t("Listing"), dir),
        })?;
        let mut out = vec![];
        for d in rd.flatten() {
            let name = d.file_name().to_string_lossy().to_string();
            let p = paths::join(dir, &name);
            let Ok(lmd) = d.metadata() else { continue };
            let md = if lmd.file_type().is_symlink() { fs::metadata(&p).unwrap_or(lmd.clone()) } else { lmd.clone() };
            out.push(entry(&p, &md, Some(&lmd)));
        }
        Ok(out)
    }
    fn stat(&self, path: &str) -> R<FileEntry> {
        let lmd = fs::symlink_metadata(path).map_err(|e| FsError::from_io(e, t("Reading"), path))?;
        let md = if lmd.file_type().is_symlink() { fs::metadata(path).unwrap_or(lmd.clone()) } else { lmd.clone() };
        Ok(entry(path, &md, Some(&lmd)))
    }
    fn open_read(&self, path: &str) -> R<Box<dyn Source>> {
        let f = fs::File::open(path).map_err(|e| FsError::from_io(e, t("Opening"), path))?;
        if f.metadata().map(|m| m.is_dir()).unwrap_or(false) {
            return Err(FsError::new(t("That's a folder")));
        }
        Ok(Box::new(f))
    }
    fn open_write(&self, path: &str) -> R<Box<dyn Sink>> {
        let f = fs::File::create(path).map_err(|e| FsError::from_io(e, t("Creating file"), path))?;
        Ok(Box::new(FileSink { f, path: path.into() }))
    }
    fn mkdir(&self, path: &str) -> R<()> {
        fs::create_dir(path).map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => FsError::kind(super::ErrKind::Exists, t("Already exists")),
            _ => FsError::from_io(e, t("Creating folder"), path),
        })
    }
    fn create_file(&self, path: &str) -> R<()> {
        fs::OpenOptions::new().write(true).create_new(true).open(path).map(|_| ()).map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => FsError::kind(super::ErrKind::Exists, t("Already exists")),
            _ => FsError::from_io(e, t("Creating file"), path),
        })
    }
    fn delete(&self, path: &str, is_dir: bool) -> R<()> {
        let md = fs::symlink_metadata(path).map_err(|e| FsError::from_io(e, t("Deleting"), path))?;
        let r = if is_dir && !md.file_type().is_symlink() { fs::remove_dir(path) } else { fs::remove_file(path) };
        r.map_err(|e| FsError::new(crate::i18n::f("Couldn't delete {name}: {error}", &[("name", &paths::name(path)), ("error", &FsError::from_io(e, t("Deleting"), path))])))
    }
    fn rename(&self, from: &str, to: &str) -> R<()> {
        if super::taken(self, from, to)? {
            return Err(FsError::exists(to));
        }
        rename_new(from, to).map_err(|e| {
            if e.raw_os_error() == Some(libc::EEXIST) {
                FsError::exists(to)
            } else if e.raw_os_error() == Some(libc::EXDEV) {
                FsError::new(t("Different volume"))
            } else {
                FsError::new(crate::i18n::f("Couldn't rename: {error}", &[("error", &FsError::from_io(e, t("Renaming"), from))]))
            }
        })
    }
    fn set_modified(&self, path: &str, ms: i64) -> R<()> {
        set_times(path, ms)
    }
    fn chmod(&self, path: &str, mode: u32) -> R<()> {
        fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o7777)).map_err(|e| FsError::from_io(e, t("Changing permissions"), path))
    }
    fn space(&self, path: &str) -> Option<Space> {
        statvfs(path)
    }
    fn exists(&self, path: &str) -> bool {
        fs::symlink_metadata(path).is_ok()
    }
    fn identity(&self, path: &str) -> Option<String> {
        fs::metadata(path).ok().map(|m| format!("{}:{}", m.dev(), m.ino()))
    }
    fn local_path(&self, path: &str) -> Option<PathBuf> {
        Some(PathBuf::from(path))
    }
    fn uri(&self, path: &str) -> Option<String> {
        Some(gio::File::for_path(path).uri().to_string())
    }
}
