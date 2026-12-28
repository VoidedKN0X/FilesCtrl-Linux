// SPDX-License-Identifier: GPL-3.0-only
//! Where FilesCtrl keeps things. Saved servers, bookmarks, vault passwords and the app lock's state
//! live in ~/.local/share/filesctrl (Android's filesDir, readable only by you); settings live in
//! ~/.config/filesctrl, temporary copies in ~/.cache/filesctrl. Test runs (FILESCTRL_TEST=1) use
//! filesctrl-test instead, and FILESCTRL_DATA points all of it elsewhere.

use std::path::{Path, PathBuf};

fn ensure(p: PathBuf) -> PathBuf {
    let _ = std::fs::create_dir_all(&p);
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700));
    p
}

/// Test runs and unit tests only: FILESCTRL_DATA keeps everything in one folder.
fn test_data() -> Option<String> {
    if cfg!(any(test, feature = "testhooks")) { std::env::var("FILESCTRL_DATA").ok() } else { None }
}

fn dir_name() -> &'static str {
    if crate::test_mode() { "filesctrl-test" } else { "filesctrl" }
}

/// Temporary copies (viewer copies, archives from servers, files handed to other apps).
pub fn cache_dir() -> PathBuf {
    if let Some(d) = test_data() {
        return ensure(PathBuf::from(d).join("cache"));
    }
    ensure(gtk::glib::user_cache_dir().join(dir_name()))
}

/// Private app storage.
pub fn files_dir() -> PathBuf {
    if let Some(d) = test_data() {
        return ensure(PathBuf::from(d));
    }
    ensure(gtk::glib::user_data_dir().join(dir_name()))
}

pub fn config_dir() -> PathBuf {
    if let Some(d) = test_data() {
        return ensure(PathBuf::from(d).join("config"));
    }
    ensure(gtk::glib::user_config_dir().join(dir_name()))
}

/// Writes through a temporary file, a sync and a rename, so a crash never leaves half a file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_file_name(format!("{}.tmp", path.file_name().and_then(|n| n.to_str()).unwrap_or("file")));
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

/// A folder in [cache_dir], only for this user too.
pub fn cache_folder(name: &str) -> PathBuf {
    ensure(cache_dir().join(name))
}

/// A part for a temporary file's name that no other call gets, also not in the same millisecond.
pub fn unique() -> String {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    format!("{}-{}-{}", std::process::id(), now_ms(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}
