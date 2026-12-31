// SPDX-License-Identifier: GPL-3.0-only
//! The file systems FilesCtrl browses (Vfs.kt): this phone, network locations, archives and
//! Cryptomator vaults, behind one blocking interface. Calls block, so they run on worker threads;
//! failures carry a message fit to show.

pub mod archive;
pub mod crypto;
pub mod gio_vfs;
pub mod local;
pub mod nfs;
pub mod registry;
pub mod sftp;
pub mod tls;

use std::io::{Read, Seek, Write};

use crate::i18n::{f, t};

/// A place in one of the file systems: "local", "net:<server id>", "arc:<archive>" or
/// "crypt:<vault folder>", and a path inside it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Location {
    pub vfs: String,
    pub path: String,
}

impl Location {
    pub fn new(vfs: impl Into<String>, path: impl Into<String>) -> Self {
        Location { vfs: vfs.into(), path: path.into() }
    }
    pub fn local(path: impl Into<String>) -> Self {
        Location::new(local::ID, path)
    }
    pub fn key(&self) -> String {
        format!("{}|{}", self.vfs, self.path)
    }
    pub fn from_key(key: &str) -> Option<Location> {
        let i = key.find('|').filter(|i| *i > 0)?;
        let vfs = &key[..i];
        // Saved by older versions, when only NFS existed.
        let vfs = match vfs.strip_prefix("nfs:") {
            Some(id) => format!("net:{id}"),
            None => vfs.to_string(),
        };
        Some(Location::new(vfs, &key[i + 1..]))
    }
    pub fn parent(&self) -> Location {
        Location::new(self.vfs.clone(), paths::parent(&self.path))
    }
    pub fn child(&self, name: &str) -> Location {
        Location::new(self.vfs.clone(), paths::join(&self.path, name))
    }
    pub fn name(&self) -> String {
        paths::name(&self.path)
    }
    pub fn is_local(&self) -> bool {
        self.vfs == local::ID
    }
    pub fn is_remote(&self) -> bool {
        self.vfs.starts_with(registry::NET)
    }
    pub fn is_archive(&self) -> bool {
        self.vfs.starts_with(archive::PREFIX)
    }
    pub fn is_vault(&self) -> bool {
        self.vfs.starts_with(crypto::PREFIX)
    }
    /// The server id of a network location.
    pub fn server_id(&self) -> Option<&str> {
        self.vfs.strip_prefix(registry::NET)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FileEntry {
    pub vfs: String,
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    /// Milliseconds since the epoch (0 when unknown).
    pub modified: i64,
    /// Unix mode bits (type + permissions), or 0 if unknown.
    pub mode: u32,
    pub uid: i64,
    pub gid: i64,
    pub is_link: bool,
    /// Where a link points (local and SFTP).
    pub target: Option<String>,
}

impl FileEntry {
    pub fn new(vfs: &str, path: &str, is_dir: bool, size: u64, modified: i64) -> Self {
        FileEntry { vfs: vfs.to_string(), path: path.to_string(), name: paths::name(path), is_dir, size, modified, mode: 0, uid: -1, gid: -1, is_link: false, target: None }
    }
    pub fn hidden(&self) -> bool {
        self.name.starts_with('.')
    }
    pub fn ext(&self) -> String {
        if self.is_dir {
            return String::new();
        }
        ext_of(&self.name)
    }
    pub fn mime(&self) -> String {
        if self.is_dir { "inode/directory".into() } else { mime::of_name(&self.name) }
    }
    pub fn location(&self) -> Location {
        Location::new(self.vfs.clone(), self.path.clone())
    }
    pub fn parent_location(&self) -> Location {
        Location::new(self.vfs.clone(), paths::parent(&self.path))
    }
    #[cfg(test)]
    pub fn perms(&self) -> u32 {
        self.mode & 0o777
    }
}

pub fn ext_of(name: &str) -> String {
    match name.rfind('.') {
        Some(i) if i + 1 < name.len() => name[i + 1..].to_lowercase(),
        _ => String::new(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Space {
    pub total: u64,
    pub free: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ErrKind {
    NotFound,
    Exists,
    NotEmpty,
    ReadOnly,
    /// An archive needs a password ([wrong]: the one given didn't work).
    Password { wrong: bool },
    /// A vault is locked.
    VaultLocked,
    /// A host key or certificate the user hasn't confirmed yet: what to show, and what to save.
    Untrusted(Untrusted),
    /// FilesCtrl is locked: nothing new connects.
    AppLocked,
    Cancelled,
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Untrusted {
    pub server_id: String,
    /// Host key ("SHA256:…") or certificate (SHA-256, hex with colons).
    pub fingerprint: String,
    pub certificate: bool,
    /// The jump host's key changed (SFTP): only the jump host's own settings can trust it.
    pub changed: bool,
}

/// A failure with a message fit to show.
#[derive(Clone, Debug, PartialEq)]
pub struct FsError {
    pub kind: ErrKind,
    pub msg: String,
}

impl FsError {
    pub fn new(msg: impl Into<String>) -> Self {
        // Whatever the system said behind the app's own words is put in plain words here, once.
        let msg = msg.into();
        FsError { kind: ErrKind::Other, msg: if msg.contains("(os error ") { crate::plain::tail(&msg) } else { msg } }
    }
    pub fn kind(kind: ErrKind, msg: impl Into<String>) -> Self {
        FsError { kind, msg: msg.into() }
    }
    pub fn not_found(path: &str) -> Self {
        FsError::kind(ErrKind::NotFound, f("{name}: not found", &[("name", &paths::name(path))]))
    }
    pub fn exists(path: &str) -> Self {
        FsError::kind(ErrKind::Exists, f("{name} already exists", &[("name", &paths::name(path))]))
    }
    pub fn read_only() -> Self {
        FsError::kind(ErrKind::ReadOnly, t("This server is read-only"))
    }
    pub fn unsupported() -> Self {
        FsError::new(t("Not supported here"))
    }
    pub fn cancelled() -> Self {
        FsError::kind(ErrKind::Cancelled, t("Cancelled"))
    }
    pub fn is_not_found(&self) -> bool {
        self.kind == ErrKind::NotFound
    }
    pub fn from_io(e: std::io::Error, what: &str, path: &str) -> Self {
        use std::io::ErrorKind as K;
        match e.kind() {
            K::NotFound => FsError::not_found(path),
            K::AlreadyExists => FsError::kind(ErrKind::Exists, f("{what} failed: already exists{detail}", &[("what", &what), ("detail", &"")])),
            K::PermissionDenied => FsError::new(f("{what} failed: permission denied{detail}", &[("what", &what), ("detail", &"")])),
            K::DirectoryNotEmpty => FsError::kind(ErrKind::NotEmpty, f("{what} failed: folder isn't empty{detail}", &[("what", &what), ("detail", &"")])),
            K::StorageFull => FsError::new(f("{what} failed: no space left", &[("what", &what)])),
            K::ReadOnlyFilesystem => FsError::kind(ErrKind::ReadOnly, t("Read-only")),
            _ => FsError::new(f("{what} failed: {error}", &[("what", &what), ("error", &crate::plain::cause(&e.to_string()))])),
        }
    }
}

impl std::fmt::Display for FsError {
    fn fmt(&self, fm: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fm.write_str(&self.msg)
    }
}

impl std::error::Error for FsError {}

impl From<FsError> for std::io::Error {
    fn from(e: FsError) -> Self {
        std::io::Error::other(e.msg)
    }
}

pub type R<T> = Result<T, FsError>;

/// Where a server address points: without the user, the host in small letters.
pub fn place_of(uri: &str) -> Option<String> {
    let (scheme, rest) = uri.split_once("://")?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.rsplit_once('@').map(|(_, h)| h).unwrap_or(host);
    Some(format!("{}://{}/{}", scheme.to_lowercase(), host.to_lowercase(), path.trim_end_matches('/')))
}

/// Something to read from. Seeking may fail on streams that can't (then readers fall back to
/// reading through).
pub trait Source: Read + Seek + Send {}
impl<T: Read + Seek + Send> Source for T {}

/// Something to write to; [Sink::finish] makes sure everything arrived (closing a network file
/// can fail).
pub trait Sink: Write + Send {
    fn finish(self: Box<Self>) -> R<()>;
}

/// A file system FilesCtrl can browse. Every call blocks.
pub trait Vfs: Send + Sync {
    fn id(&self) -> String;
    /// The name shown for the file system.
    fn title(&self) -> String;
    fn is_remote(&self) -> bool {
        false
    }
    fn can_chmod(&self) -> bool {
        false
    }
    /// Nothing may be changed here (read-only servers, archives).
    fn read_only(&self) -> bool {
        false
    }
    /// The topmost path of the volume/share that contains [path], and its label in the breadcrumbs.
    fn root_of(&self, path: &str) -> (String, String) {
        let _ = path;
        ("/".into(), self.title())
    }
    fn list(&self, dir: &str) -> R<Vec<FileEntry>>;
    fn stat(&self, path: &str) -> R<FileEntry>;
    fn open_read(&self, path: &str) -> R<Box<dyn Source>>;
    /// Creates or truncates.
    fn open_write(&self, path: &str) -> R<Box<dyn Sink>>;
    fn mkdir(&self, path: &str) -> R<()>;
    fn create_file(&self, path: &str) -> R<()> {
        if self.exists(path) {
            return Err(FsError::exists(path));
        }
        self.open_write(path)?.finish()
    }
    /// Deletes one file or one empty folder.
    fn delete(&self, path: &str, is_dir: bool) -> R<()>;
    /// Renames/moves within this file system.
    fn rename(&self, from: &str, to: &str) -> R<()>;
    /// The same for one who has just seen that [to] is free: a server isn't asked for it again.
    fn rename_free(&self, from: &str, to: &str) -> R<()> {
        self.rename(from, to)
    }
    fn set_modified(&self, _path: &str, _ms: i64) -> R<()> {
        Ok(())
    }
    fn chmod(&self, _path: &str, _mode: u32) -> R<()> {
        Err(FsError::unsupported())
    }
    fn space(&self, path: &str) -> Option<Space>;
    fn exists(&self, path: &str) -> bool {
        self.stat(path).is_ok()
    }
    /// The same text for the same file or folder, however it was reached; None when that can't be told.
    fn identity(&self, _path: &str) -> Option<String> {
        None
    }
    /// A path on this phone's file system for [path], when there is one (other apps open it).
    fn local_path(&self, _path: &str) -> Option<std::path::PathBuf> {
        None
    }
    /// A URI GIO understands for [path] (network files handed to other apps stream through gvfs).
    fn uri(&self, _path: &str) -> Option<String> {
        None
    }
    /// Drops connections (locking, server edited).
    fn close(&self) {}
}

pub mod paths {
    use crate::i18n::t;

    pub fn join(dir: &str, name: &str) -> String {
        if dir.ends_with('/') { format!("{dir}{name}") } else { format!("{dir}/{name}") }
    }
    pub fn parent(path: &str) -> String {
        let t = path.trim_end_matches('/');
        match t.rfind('/') {
            Some(i) if i > 0 => t[..i].to_string(),
            _ => "/".to_string(),
        }
    }
    pub fn name(path: &str) -> String {
        let t = path.trim_end_matches('/');
        let n = t.rsplit('/').next().unwrap_or("");
        if n.is_empty() { "/".into() } else { n.to_string() }
    }
    /// An absolute path without repeated or trailing slashes, or None if it has "." or ".." segments
    /// or a NUL (paths from outside the app).
    pub fn normalize(path: &str) -> Option<String> {
        if path.contains('\0') {
            return None;
        }
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        if parts.iter().any(|p| *p == "." || *p == "..") {
            return None;
        }
        Some(format!("/{}", parts.join("/")))
    }
    /// True if [child] is [dir] or below it (whole segments, never with "." or "..").
    pub fn is_within(child: &str, dir: &str) -> bool {
        let (Some(c), Some(d)) = (normalize(child), normalize(dir)) else { return false };
        d == "/" || c == d || c.starts_with(&format!("{d}/"))
    }
    /// A name read from a server or archive is safe as one path segment.
    pub fn is_safe_name(name: &str) -> bool {
        !name.is_empty() && name != "." && name != ".." && !name.contains('/') && !name.contains('\0')
    }
    /// Why [name] can't be used, or None.
    pub fn valid_name(name: &str) -> Option<&'static str> {
        if name.trim().is_empty() {
            Some(t("Enter a name"))
        } else if name == "." || name == ".." {
            Some(t("That name isn't allowed"))
        } else if name.contains('/') {
            Some(t("Names can't contain /"))
        } else if name.contains('\0') {
            Some(t("Invalid character"))
        } else if name.len() > 255 {
            Some(t("Name is too long"))
        } else {
            None
        }
    }
    /// "name.ext" -> "name (1).ext", "name (2).ext", … until [exists] says no.
    pub fn unique(dir: &str, name: &str, exists: impl Fn(&str) -> bool) -> String {
        if !exists(&join(dir, name)) {
            return name.to_string();
        }
        let (base, ext) = match name.rfind('.') {
            Some(i) if i > 0 => (&name[..i], &name[i..]),
            _ => (name, ""),
        };
        let mut i = 1;
        loop {
            let n = format!("{base} ({i}){ext}");
            if !exists(&join(dir, &n)) {
                return n;
            }
            i += 1;
        }
    }
}

pub mod mime {
    use super::{FileEntry, ext_of};

    pub fn of_name(name: &str) -> String {
        let ext = ext_of(name);
        if ext.is_empty() {
            return "application/octet-stream".into();
        }
        let extra = match ext.as_str() {
            "kt" | "kts" => Some("text/x-kotlin"),
            "md" => Some("text/markdown"),
            "log" | "conf" | "cfg" | "ini" | "toml" | "rs" | "go" | "ts" | "properties" | "gradle" | "env" | "nfo" => Some("text/plain"),
            "yaml" | "yml" => Some("text/yaml"),
            "sh" => Some("text/x-shellscript"),
            "py" => Some("text/x-python"),
            "srt" => Some("application/x-subrip"),
            "mkv" => Some("video/x-matroska"),
            "flac" => Some("audio/flac"),
            "opus" => Some("audio/ogg"),
            "heic" => Some("image/heic"),
            "avif" => Some("image/avif"),
            "7z" => Some("application/x-7z-compressed"),
            "rar" => Some("application/vnd.rar"),
            "tgz" => Some("application/gzip"),
            "zst" | "tzst" => Some("application/zstd"),
            "cpio" => Some("application/x-cpio"),
            _ => None,
        };
        if let Some(m) = extra {
            return m.into();
        }
        let (ct, uncertain) = gtk::gio::content_type_guess(Some(name), None);
        if uncertain && ct == "application/octet-stream" {
            return ct.to_string();
        }
        gtk::gio::content_type_get_mime_type(&ct).map(|m| m.to_string()).unwrap_or_else(|| "application/octet-stream".into())
    }

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub enum Kind {
        Folder,
        Image,
        Video,
        Audio,
        Text,
        Code,
        Pdf,
        Archive,
        Apk,
        Document,
        Sheet,
        Slides,
        Other,
    }

    const CODE: &[&str] = &["kt", "kts", "java", "c", "h", "cpp", "hpp", "py", "js", "ts", "sh", "rs", "go", "json", "xml", "html", "css", "yaml", "yml", "toml", "gradle", "sql"];
    const ARCHIVE: &[&str] = &["zip", "7z", "rar", "tar", "tgz", "tbz", "tbz2", "txz", "tzst", "tlz", "taz", "cpio", "ar", "deb", "gz", "gzip", "bz2", "bzip2", "xz", "lzma", "zst", "zstd", "lz4", "br", "sz", "z"];
    /// Zips inside with their own app (installers, e-books, office files): browsable from the menu.
    const ZIP_FAMILY: &[&str] = &["apk", "apks", "xapk", "aab", "jar", "aar", "war", "cbz", "epub", "docx", "xlsx", "pptx", "odt", "ods", "odp", "xpi", "crx", "kmz", "ipa", "nupkg", "whl", "mrpack", "mcpack", "mcworld", "flatpak", "flatpakref", "snap", "appimage"];

    pub fn is_archive(e: &FileEntry) -> bool {
        if e.is_dir {
            return false;
        }
        let n = e.name.to_lowercase();
        ARCHIVE.contains(&e.ext().as_str()) || [".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tar.lz4"].iter().any(|x| n.ends_with(x))
    }

    pub fn can_browse_as_archive(e: &FileEntry) -> bool {
        is_archive(e) || (!e.is_dir && ZIP_FAMILY.contains(&e.ext().as_str()) && e.ext() != "appimage" && e.ext() != "snap" && e.ext() != "flatpak" && e.ext() != "flatpakref")
    }

    pub fn kind(e: &FileEntry) -> Kind {
        if e.is_dir {
            return Kind::Folder;
        }
        let m = e.mime();
        let x = e.ext();
        let x = x.as_str();
        if m.starts_with("image/") {
            Kind::Image
        } else if m.starts_with("video/") {
            Kind::Video
        } else if m.starts_with("audio/") {
            Kind::Audio
        } else if x == "pdf" {
            Kind::Pdf
        } else if x == "apk" {
            Kind::Apk
        } else if ARCHIVE.contains(&x) {
            Kind::Archive
        } else if CODE.contains(&x) {
            Kind::Code
        } else if m.starts_with("text/") {
            Kind::Text
        } else if ["doc", "docx", "odt", "rtf"].contains(&x) {
            Kind::Document
        } else if ["xls", "xlsx", "ods", "csv"].contains(&x) {
            Kind::Sheet
        } else if ["ppt", "pptx", "odp"].contains(&x) {
            Kind::Slides
        } else {
            Kind::Other
        }
    }

    const TEXT_EXT: &[&str] = &[
        "txt", "text", "md", "markdown", "rst", "log", "csv", "tsv", "conf", "cfg", "config", "ini", "env", "properties", "prop", "toml", "yaml", "yml", "json", "jsonc", "json5", "ndjson", "xml", "plist", "html", "htm", "css", "scss", "less", "js", "mjs", "cjs", "ts", "tsx", "jsx", "vue", "svelte", "kt", "kts", "java", "gradle", "groovy", "scala", "c", "h", "cc", "cpp", "cxx", "hpp", "cs", "go", "rs", "swift", "dart", "py", "pyw", "rb", "php", "pl", "pm", "lua", "r", "sql", "sh", "bash", "zsh", "fish", "ksh", "ps1", "psm1", "bat", "cmd", "service", "timer", "socket", "mount", "rules", "desktop", "srt", "vtt", "ass", "ssa", "sub", "nfo", "cue", "m3u", "m3u8", "pls", "tex", "bib", "diff", "patch", "gitignore", "gitattributes", "editorconfig", "dockerignore", "lock", "pem", "crt", "key", "pub", "asc", "gpx", "kml", "svg", "ics", "vcf", "reg", "inf", "nix", "tf", "hcl", "proto", "graphql", "cmake", "mk", "gemspec",
    ];
    const TEXT_NAMES: &[&str] = &["dockerfile", "makefile", "readme", "license", "changelog", "authors", "hosts", "fstab", "crontab", "exports", "passwd", "group", "shadow", "procfile", "gemfile", "rakefile", "vagrantfile", "jenkinsfile", "caddyfile", "pkgbuild", "apkbuild"];
    /// Text files that usually have a better app; tapping opens that app.
    const VIEWER_FIRST: &[&str] = &["svg", "html", "htm", "csv", "tsv", "ics", "vcf", "gpx", "kml", "m3u", "m3u8", "pls", "srt", "vtt", "ass", "ssa", "sub", "cue", "pem", "crt", "asc", "desktop"];

    /// Tapping opens the built-in editor.
    pub fn opens_in_editor(e: &FileEntry) -> bool {
        is_text_like(e) && !VIEWER_FIRST.contains(&e.ext().as_str())
    }

    pub fn is_text_like(e: &FileEntry) -> bool {
        if e.is_dir {
            return false;
        }
        let k = kind(e);
        if k == Kind::Text || k == Kind::Code {
            return true;
        }
        let m = e.mime();
        if m.starts_with("text/") || m.ends_with("+xml") || m.ends_with("+json") || ["application/json", "application/xml", "application/javascript", "application/x-sh", "application/x-shellscript", "application/yaml", "application/x-yaml", "application/toml", "application/sql", "application/x-subrip", "application/x-desktop"].contains(&m.as_str()) {
            return true;
        }
        let lower = e.name.to_lowercase();
        TEXT_EXT.contains(&e.ext().as_str()) || TEXT_NAMES.contains(&lower.as_str()) || (lower.starts_with('.') && !lower[1..].contains('.'))
    }

    pub fn is_image(e: &FileEntry) -> bool {
        !e.is_dir && ["jpg", "jpeg", "png", "webp", "gif", "heic", "heif", "avif", "bmp", "jxl", "tif", "tiff", "ico", "svg"].contains(&e.ext().as_str()) && e.ext() != "svg"
    }
    pub fn is_pdf(e: &FileEntry) -> bool {
        !e.is_dir && e.ext() == "pdf"
    }
    pub fn is_audio(e: &FileEntry) -> bool {
        !e.is_dir && (e.mime().starts_with("audio/") || ["mp3", "flac", "ogg", "opus", "m4a", "aac", "wav", "wma", "oga", "mka"].contains(&e.ext().as_str()))
    }
    pub fn is_video(e: &FileEntry) -> bool {
        !e.is_dir && e.mime().starts_with("video/")
    }
}

/// Whether renaming [from] to [to] would replace something else. No answer is an error, never "free".
/// With only the letter case changed, the folder's own list tells whether both names exist (a card
/// that ignores case has just one).
pub fn taken(v: &dyn Vfs, from: &str, to: &str) -> R<bool> {
    if from == to {
        return Ok(false);
    }
    match v.stat(to) {
        // A broken link has no file behind it, but it's there.
        Err(e) if e.is_not_found() => Ok(v.exists(to)),
        Err(e) => Err(e),
        Ok(_) if from.to_lowercase() == to.to_lowercase() => Ok(v.list(&paths::parent(to))?.iter().any(|e| e.name == paths::name(to))),
        Ok(_) => Ok(true),
    }
}

/// "Writing failed: …", once: the network files already say it themselves.
fn stream_error(what: &str, e: &std::io::Error) -> FsError {
    let text = e.to_string();
    if text.starts_with(&f("{what} failed: {error}", &[("what", &what), ("error", &"")])) {
        return FsError::new(text);
    }
    FsError::new(f("{what} failed: {error}", &[("what", &what), ("error", &crate::plain::cause(&text))]))
}

/// Copies [from] into [to] in 256 KiB steps, telling [progress] each step; false from [progress]
/// stops the copy (cancelled).
pub fn copy_stream(from: &mut dyn Read, to: &mut dyn Write, mut progress: impl FnMut(u64) -> bool) -> R<u64> {
    let mut buf = vec![0u8; 256 * 1024];
    let mut total = 0u64;
    loop {
        let n = match from.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(stream_error(t("Reading"), &e)),
        };
        to.write_all(&buf[..n]).map_err(|e| stream_error(t("Writing"), &e))?;
        total += n as u64;
        if !progress(n as u64) {
            return Err(FsError::cancelled());
        }
    }
    Ok(total)
}

/// Reads a whole (small) file.
pub fn read_all(v: &dyn Vfs, path: &str, max: u64) -> R<Vec<u8>> {
    let mut r = v.open_read(path)?;
    let mut out = vec![];
    (&mut r).take(max + 1).read_to_end(&mut out).map_err(|e| FsError::from_io(e, t("Reading"), path))?;
    Ok(out)
}

/// Writes a whole (small) file.
pub fn write_all(v: &dyn Vfs, path: &str, data: &[u8]) -> R<()> {
    let mut w = v.open_write(path)?;
    w.write_all(data).map_err(|e| FsError::from_io(e, t("Writing"), path))?;
    w.finish()?;
    crate::ops::check_stored(v, path, &paths::name(path), data.len() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_rules() {
        assert_eq!(paths::parent("/a/b/"), "/a");
        assert_eq!(paths::parent("/a"), "/");
        assert_eq!(paths::name("/a/b.txt"), "b.txt");
        assert_eq!(paths::normalize("/a//b/"), Some("/a/b".into()));
        assert_eq!(paths::normalize("/a/../b"), None);
        assert!(paths::is_within("/a/b", "/a"));
        assert!(!paths::is_within("/ab", "/a"));
        assert_eq!(paths::unique("/d", "x.txt", |p| p == "/d/x.txt" || p == "/d/x (1).txt"), "x (2).txt");
        assert_eq!(Location::from_key("nfs:ab|/x"), Some(Location::new("net:ab", "/x")));
    }
}
