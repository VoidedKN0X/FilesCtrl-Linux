//! The temporary copies in the cache folder: what an archive or the player needs as a file for a while. They can hold
//! what is protected where it comes from (a vault, an archive with a password), so none may stay behind.

use super::paths;
use std::fs::{File, OpenOptions};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

/// A new file only this user can read.
pub fn create(path: &Path) -> std::io::Result<File> {
    OpenOptions::new().read(true).write(true).create_new(true).mode(0o600).open(path)
}

/// A file whose name is taken away again at once (an entry too big for memory, a 7z being packed): nothing of it stays
/// behind, also not when the app is killed.
pub fn nameless(dir: &Path, kind: &str) -> std::io::Result<File> {
    let path = dir.join(format!("{kind}-{}", paths::unique()));
    let file = create(&path)?;
    std::fs::remove_file(&path)?;
    Ok(file)
}

static PLAYED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// The player's copy of a sound from a vault, an archive or a server: it opens it by its name. Deleted when dropped.
pub struct TempCopy(PathBuf);
impl TempCopy {
    /// Before the file is made, so it is known from its first byte on.
    pub fn new(path: PathBuf) -> TempCopy {
        PLAYED.lock().unwrap_or_else(PoisonError::into_inner).push(path.clone());
        TempCopy(path)
    }
}
impl Drop for TempCopy {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        PLAYED.lock().unwrap_or_else(PoisonError::into_inner).retain(|p| *p != self.0);
    }
}

/// The app or a vault locks: the player's copies go now, not only once its page is gone.
pub fn forget_played() {
    for p in PLAYED.lock().unwrap_or_else(PoisonError::into_inner).iter() {
        let _ = std::fs::remove_file(p);
    }
}

#[derive(Debug, PartialEq)]
enum Left {
    /// Made by this process.
    By(u32),
    /// The copy of an archive on a server: its name doesn't say by whom.
    Archive,
}

/// Whose copy a file with this name is; None for every name FilesCtrl doesn't give.
fn left(folder: &str, name: &str) -> Option<Left> {
    let numbers = |s: &str, counts: &[usize]| {
        let v: Vec<&str> = s.split('-').collect();
        let good = counts.contains(&v.len()) && v.iter().all(|x| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit()));
        good.then(|| v[0].parse().ok()).flatten().map(Left::By)
    };
    match folder {
        // (The names of 1.0.28 and before: since then these two have none.)
        "" => numbers(name.strip_prefix("pack-")?.strip_suffix(".7z")?, &[2]),
        "archives" => match name.strip_suffix(".arc") {
            Some(tag) => (tag.len() == 16 && tag.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))).then_some(Left::Archive),
            None => numbers(name.strip_prefix("entry-")?, &[3]),
        },
        "play" => name.split_once('.').filter(|(_, end)| !end.is_empty()).and_then(|(n, _)| numbers(n, &[2, 3])),
        _ => None,
    }
}

fn is_filesctrl(pid: u32) -> bool {
    std::fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("filesctrl")))
}

/// Deletes the copies that stayed behind when FilesCtrl was killed. Only from the app's start ([started]), which only the
/// first FilesCtrl of a session has. Worker thread.
pub fn sweep(started: SystemTime) {
    let cache = paths::cache_dir();
    for folder in ["", "archives", "play"] {
        sweep_in(&cache.join(folder), folder, started, std::process::id(), is_filesctrl);
    }
}

fn sweep_in(dir: &Path, folder: &str, started: SystemTime, me: u32, running: impl Fn(u32) -> bool) {
    if !std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
        return;
    }
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Some(whose) = e.file_name().to_str().and_then(|n| left(folder, n)) else { continue };
        // (The metadata of the entry itself: a link is never followed.)
        let Ok(m) = e.metadata() else { continue };
        if !m.is_file() {
            continue;
        }
        let before = m.modified().is_ok_and(|t| t < started);
        let over = match whose {
            // (An earlier process can have had the number this one has now.)
            Left::By(p) if p == me => before,
            Left::By(p) => !running(p),
            Left::Archive => before,
        };
        if over {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Seek, SeekFrom, Write};
    use std::os::unix::fs::PermissionsExt;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("fc-copies-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn nothing_stays_of_a_nameless_file() {
        let d = dir("nameless");
        let mut f = nameless(&d, "entry").unwrap();
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0);
        f.write_all(b"secret").unwrap();
        f.seek(SeekFrom::Start(0)).unwrap();
        let mut s = String::new();
        f.read_to_string(&mut s).unwrap();
        assert_eq!(s, "secret");
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn the_players_copy_goes_with_it_and_with_the_lock() {
        let d = dir("play");
        let (a, b) = (TempCopy::new(d.join("a.ogg")), TempCopy::new(d.join("b.ogg")));
        for c in [&a, &b] {
            assert_eq!(create(&c.0).unwrap().metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
        drop(a);
        // (b's file itself can be gone already: another test that locks a vault takes it along.)
        assert!(!d.join("a.ogg").exists() && PLAYED.lock().unwrap().contains(&d.join("b.ogg")));
        forget_played();
        assert!(!d.join("b.ogg").exists());
        drop(b);
        assert!(!PLAYED.lock().unwrap().iter().any(|p| p.starts_with(&d)));
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn names() {
        for (folder, n) in [("", "pack-7-17.7z"), ("archives", "entry-7-17-3"), ("play", "7-17.mp3"), ("play", "7-17-0.bin"), ("play", "7-17-0.tar.gz")] {
            assert_eq!(left(folder, n), Some(Left::By(7)), "{folder}/{n}");
        }
        assert_eq!(left("archives", "0011223344aabbcc.arc"), Some(Left::Archive));
        for (folder, n) in [
            ("", "pack-7-17"), ("", "pack-7-17-3.7z"), ("", "pack--17.7z"), ("", "entry-7-17-3"), ("", "7-17.mp3"), ("", "servers.json"),
            ("archives", "entry-7-17"), ("archives", "entry-7-17-3-4"), ("archives", "entry-7-17-x"), ("archives", "entry-7-17-3.txt"), ("archives", "my entry-7-17-3"),
            ("archives", "entry-99999999999-17-3"), ("archives", "0011223344aabbc.arc"), ("archives", "0011223344AABBCC.arc"), ("archives", "holiday.arc"), ("archives", ".arc"),
            ("play", "7.mp3"), ("play", "7-17"), ("play", "7-17."), ("play", "song-17.mp3"), ("play", "7-17-1-2.mp3"), ("play", ".mp3"), ("open", "7-17.mp3"),
        ] {
            assert_eq!(left(folder, n), None, "{folder}/{n}");
        }
    }

    #[test]
    fn only_what_was_left_behind_is_swept() {
        let d = dir("sweep");
        let put = |n: &str| std::fs::write(d.join(n), b"x").unwrap();
        let there = |n: &str| d.join(n).symlink_metadata().is_ok();
        let all = ["7-17.mp3", "7-17-0.mp3", "8-17.mp3", "9-17.mp3", "song.mp3"];
        all.iter().for_each(|n| put(n));
        std::os::unix::fs::symlink(d.join("song.mp3"), d.join("7-18.mp3")).unwrap();
        std::fs::create_dir(d.join("7-19.mp3")).unwrap();
        let (early, late) = (SystemTime::UNIX_EPOCH, SystemTime::now() + std::time::Duration::from_secs(60));
        // 8 runs, 9 is this process and made its file after the start.
        sweep_in(&d, "play", early, 9, |p| p == 8);
        assert!(!there("7-17.mp3") && !there("7-17-0.mp3"));
        for n in ["8-17.mp3", "9-17.mp3", "song.mp3", "7-18.mp3", "7-19.mp3"] {
            assert!(there(n), "{n}");
        }
        // What an earlier process with this one's number left.
        sweep_in(&d, "play", late, 9, |_| true);
        assert!(!there("9-17.mp3") && there("8-17.mp3"));
        // An archive's copy: only one from before the start.
        put("0011223344aabbcc.arc");
        sweep_in(&d, "archives", early, 9, |_| false);
        assert!(there("0011223344aabbcc.arc"));
        sweep_in(&d, "archives", late, 9, |_| true);
        assert!(!there("0011223344aabbcc.arc") && there("8-17.mp3") && there("song.mp3"));
        // A folder behind a link isn't ours.
        let link = d.with_extension("link");
        std::os::unix::fs::symlink(&d, &link).unwrap();
        sweep_in(&link, "play", late, 9, |_| false);
        assert!(there("8-17.mp3"));
        std::fs::remove_file(link).ok();
        std::fs::remove_dir_all(&d).ok();
    }
}
