// SPDX-License-Identifier: GPL-3.0-only
//! "Forgot PIN?": the saved passwords and keys go first, the app lock last.
//!
//! That a reset has started is written down first, in a file that survives FilesCtrl being killed, and
//! FilesCtrl starts again: no open connection, unlocked vault or copy in memory of the old run is left.
//! The erasing happens at that start, before a window shows, and is done again at the next one if it was
//! cut off. The lock is only taken off when everything is gone. The network locations themselves stay
//! (without their passwords), and so does every file: only FilesCtrl's own folder, cache and keyring
//! items are touched.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::data::{guard, lock, paths, servers, vaultpw};

/// The last try left something behind (the lock screen says so).
static FAILED: AtomicBool = AtomicBool::new(false);

fn marker() -> PathBuf {
    paths::files_dir().join("reset-started")
}

/// Makes a new or removed file in [dir] survive a power cut.
fn sync_dir(dir: &Path) {
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
}

/// Test builds: CTRL_TEST_RESET_KILL=<step> ends the app at that step, with no chance to tidy up.
fn test_kill(step: &str) {
    if cfg!(any(test, feature = "testhooks")) && std::env::var("CTRL_TEST_RESET_KILL").as_deref() == Ok(step) {
        std::process::abort();
    }
}

/// Writes down that everything has to go, and starts FilesCtrl again to do it. Copies that are still
/// running are cancelled first. Only returns when that didn't work; nothing has been erased then.
pub async fn start() {
    if guard::write_private(&marker(), b"1").is_err() {
        return;
    }
    sync_dir(&paths::files_dir());
    test_kill("started");
    for t in crate::ops::tasks() {
        crate::ops::cancel(t.id);
    }
    for _ in 0..50 {
        if crate::ops::running() == 0 {
            break;
        }
        gtk::glib::timeout_future(std::time::Duration::from_millis(100)).await;
    }
    use std::os::unix::process::CommandExt;
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let _ = std::process::Command::new(exe.strip_suffix(" (deleted)").unwrap_or(&exe)).exec();
    let _ = std::fs::remove_file(marker());
}

/// The right PIN (or finger) was given after all: what's left stays.
pub fn cancel() {
    if marker().exists() {
        let _ = std::fs::remove_file(marker());
    }
    FAILED.store(false, Ordering::SeqCst);
}

pub fn failed() -> bool {
    FAILED.load(Ordering::SeqCst)
}

/// At the start, before anything else: finishes a reset that was started. Without one, nothing.
pub fn finish() {
    if !marker().exists() {
        return;
    }
    if !(servers::forget_secrets() & vaultpw::forget_all() & empty(&paths::cache_dir())) {
        FAILED.store(true, Ordering::SeqCst);
        return;
    }
    sync_dir(&paths::files_dir());
    test_kill("erased");
    crate::rt::rt().block_on(lock::reset());
    test_kill("unlocked");
    let _ = std::fs::remove_file(marker());
    sync_dir(&paths::files_dir());
}

/// Deletes what is in [dir]. True when nothing is left.
fn empty(dir: &Path) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else { return !dir.exists() };
    let mut ok = true;
    for e in rd.flatten() {
        // (A link is removed itself, not what it points to.)
        let r = if e.file_type().is_ok_and(|t| t.is_dir()) { std::fs::remove_dir_all(e.path()) } else { std::fs::remove_file(e.path()) };
        ok &= r.is_ok();
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empties_only_its_own() {
        let d = std::env::temp_dir().join(format!("filesctrl-reset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("own/open/a")).unwrap();
        std::fs::create_dir_all(d.join("other")).unwrap();
        std::fs::write(d.join("own/open/a/copy.txt"), "x").unwrap();
        std::fs::write(d.join("other/kept.txt"), "x").unwrap();
        std::os::unix::fs::symlink(d.join("other"), d.join("own/link")).unwrap();
        assert!(empty(&d.join("own")));
        assert_eq!(std::fs::read_dir(d.join("own")).unwrap().count(), 0);
        assert!(d.join("other/kept.txt").exists(), "what a link points to stays");
        assert!(empty(&d.join("not-there")));
        let _ = std::fs::remove_dir_all(&d);
    }
}
