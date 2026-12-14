// SPDX-License-Identifier: GPL-3.0-only
//! Archives opened like folders, read-only (ArchiveVfs.kt), and the archive writers
//! (ArchiveWriters.kt). STUB: filled in by the archive work.

use std::io::Read;

use super::{FileEntry, FsError, Location, R, Sink, Source, Space, Vfs};

pub const PREFIX: &str = "arc:";

/// The file system id of the archive at [archive].
pub fn id_for(archive: &Location) -> String {
    format!("{PREFIX}{}", archive.key())
}

/// The archive file an "arc:" id stands for.
pub fn archive_of(id: &str) -> Option<Location> {
    Location::from_key(id.strip_prefix(PREFIX)?)
}

/// Remembers the password for the archive [id] (memory only) for the next open.
pub fn set_password(_id: &str, _password: &str) {}

pub struct ArchiveVfs {
    id: String,
}

impl ArchiveVfs {
    pub fn open(id: &str) -> R<Self> {
        Ok(ArchiveVfs { id: id.to_string() })
    }
    /// "ZIP", "7z", "TAR.GZ", … once read.
    pub fn format_label(&self) -> String {
        String::new()
    }
    /// The archive is one compressed file (notes.txt.gz), not a folder tree.
    pub fn is_single_file(&self) -> bool {
        false
    }
    /// The archive's name without its extensions ("photos" for photos.tar.gz): the folder it
    /// extracts into.
    pub fn base_name(&self) -> String {
        String::new()
    }
    /// Total uncompressed size (for progress).
    pub fn total_size(&self) -> u64 {
        0
    }
    /// Entries left out because their names were unsafe, and links left out (after a full pass).
    pub fn skipped(&self) -> (usize, usize) {
        (0, 0)
    }
    /// Every entry in one pass, in archive order: folders with None, files with their contents.
    /// Paths are cleaned ("/dir/file", never with ".." or absolute parts); links are left out.
    pub fn for_each_entry(&self, _f: &mut dyn FnMut(&FileEntry, Option<&mut dyn Read>) -> R<()>) -> R<()> {
        Err(FsError::unsupported())
    }
}

impl Vfs for ArchiveVfs {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn title(&self) -> String {
        archive_of(&self.id).map(|l| l.name()).unwrap_or_default()
    }
    fn read_only(&self) -> bool {
        true
    }
    fn list(&self, _dir: &str) -> R<Vec<FileEntry>> {
        Err(FsError::unsupported())
    }
    fn stat(&self, _path: &str) -> R<FileEntry> {
        Err(FsError::unsupported())
    }
    fn open_read(&self, _path: &str) -> R<Box<dyn Source>> {
        Err(FsError::unsupported())
    }
    fn open_write(&self, _path: &str) -> R<Box<dyn Sink>> {
        Err(FsError::unsupported())
    }
    fn mkdir(&self, _path: &str) -> R<()> {
        Err(FsError::unsupported())
    }
    fn delete(&self, _path: &str, _is_dir: bool) -> R<()> {
        Err(FsError::unsupported())
    }
    fn rename(&self, _from: &str, _to: &str) -> R<()> {
        Err(FsError::unsupported())
    }
    fn space(&self, _path: &str) -> Option<Space> {
        None
    }
}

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
        use crate::i18n::t;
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
pub fn writer(_format: Format, _out: Box<dyn Sink>, _password: Option<&str>) -> R<Box<dyn ArchiveSink>> {
    Err(FsError::unsupported())
}
