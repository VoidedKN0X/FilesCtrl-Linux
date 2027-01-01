// SPDX-License-Identifier: GPL-3.0-only
//! A new file gets its name only once it is whole. Until then it is called ".filesctrl-part-", eight hex digits of this
//! installation, "-" and eight more, in the same folder. A copy that is cut off (FilesCtrl ended, a power cut) so never
//! leaves half a file that looks like the real one, and what it leaves is taken away by the next job in that folder:
//! only this installation's own, as another phone may be writing one there. FilesCtrl for Android does the same.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::Ordering;

use super::{Task, copy_into, free_name, lookup, move_within, moved, remove_half, swap_in, temporary};
use crate::fs::{FileEntry, FsError, R, Vfs, paths};
use crate::i18n::f;

/// Chosen once for this installation.
fn start() -> &'static str {
    static S: OnceLock<String> = OnceLock::new();
    S.get_or_init(|| {
        let f = crate::data::paths::files_dir().join("part-id");
        let id = std::fs::read_to_string(&f).ok().filter(|x| hex8(x)).unwrap_or_else(|| {
            let id = format!("{:08x}", rand::random::<u32>());
            let _ = crate::data::paths::write_atomic(&f, id.as_bytes());
            id
        });
        format!(".filesctrl-part-{id}-")
    })
}

fn hex8(x: &str) -> bool {
    x.len() == 8 && x.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// This program's own part files, by name: the same folder may be reached in two ways. True: being written; false: it's
/// done with, but couldn't be removed.
static OWN: Mutex<Option<HashMap<String, bool>>> = Mutex::new(None);

fn own<T>(f: impl FnOnce(&mut HashMap<String, bool>) -> T) -> T {
    f(OWN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new))
}

struct Part<'a> {
    dst: &'a dyn Vfs,
    path: String,
    renamed: std::cell::Cell<bool>,
}

impl<'a> Part<'a> {
    fn new(dst: &'a dyn Vfs, target: &str) -> Part<'a> {
        let path = paths::join(&paths::parent(target), &format!("{}{:08x}", start(), rand::random::<u32>()));
        own(|o| o.insert(paths::name(&path), true));
        #[cfg(test)]
        FOR.lock().unwrap().push((path.clone(), target.to_string()));
        Part { dst, path, renamed: Default::default() }
    }
    fn remove(&self) {
        if !matches!(lookup(self.dst, &self.path), Ok(None)) {
            remove_half(self.dst, &self.path);
        }
    }
}

impl Drop for Part<'_> {
    fn drop(&mut self) {
        // (No question to a server after every file.)
        let gone = self.renamed.get() || matches!(lookup(self.dst, &self.path), Ok(None));
        own(|o| {
            let k = paths::name(&self.path);
            if gone { o.remove(&k) } else { o.insert(k, false) }
        });
    }
}

/// Exactly the names [Part] gives. (Not ".filesctrl-part-7": under such a name an old file may be kept that couldn't be
/// put back.)
fn is_part(name: &str) -> bool {
    name.strip_prefix(start()).is_some_and(hex8)
}

/// Takes away the part files in [dir] that no copy will finish any more.
pub fn sweep(dst: &dyn Vfs, dir: &str) {
    sweep_list(dst, &dst.list(dir).unwrap_or_default());
}

/// The same when [e] gets another name, as there is a folder [taken] already: that one may be an earlier copy of it that
/// was cut off. Looks in it, and in those folders in it that [e] has too.
pub fn sweep_like(src: &dyn Vfs, e: &FileEntry, dst: &dyn Vfs, taken: &str, t: &Task) {
    if t.check().is_err() {
        return;
    }
    let there = dst.list(taken).unwrap_or_default();
    sweep_list(dst, &there);
    let folder = |x: &&FileEntry| x.is_dir && !x.is_link;
    if !there.iter().any(|x| folder(&x)) {
        return;
    }
    for c in src.list(&e.path).unwrap_or_default().iter().filter(folder) {
        if let Some(x) = there.iter().filter(folder).find(|x| x.name == c.name) {
            sweep_like(src, c, dst, &x.path, t);
        }
    }
}

fn sweep_list(dst: &dyn Vfs, there: &[FileEntry]) {
    for e in there {
        if !is_part(&e.name) || e.is_dir || e.is_link {
            continue;
        }
        let writing = own(|o| o.get(&e.name).copied()).unwrap_or(false);
        if !writing && dst.delete(&e.path, false).is_ok() {
            own(|o| o.remove(&e.name));
        }
    }
}

/// Before the first file of [t] is written in or below [dir]: clears away what was left there, and looks whether the
/// place takes such names at all. (A share can be set to refuse names that begin with a dot.) If it doesn't, everything
/// is written straight under its real name, as with a place that doesn't rename.
pub fn prepare(dst: &dyn Vfs, dir: &str, t: &Task) {
    sweep(dst, dir);
    // (In a vault the names are unreadable ones.)
    if dst.id().starts_with(crate::fs::crypto::PREFIX) {
        return;
    }
    let part = Part::new(dst, &paths::join(dir, "x"));
    match dst.create_file(&part.path) {
        Ok(()) => part.remove(),
        // (Only a place that answers and has no such file: not a lost connection.)
        Err(_) if matches!(lookup(dst, &part.path), Ok(None)) => {
            part.renamed.set(true);
            t.straight.store(true, Ordering::Relaxed);
        }
        Err(_) => {}
    }
}

/// Saves [data] as [path]. What is there already is only replaced once the new one is whole: being cut off in the middle
/// never leaves half a file in its place.
pub fn save(dst: &dyn Vfs, path: &str, data: &[u8]) -> R<()> {
    // (One after the other: another app may save twice in a row.)
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let t = &Task::new(String::new(), Default::default(), false, None);
    let write = &mut |p: &str| crate::fs::write_all(dst, p, data).map(|_| data.len() as u64).inspect_err(|_| if p != path { remove_half(dst, p) });
    let Some(old) = lookup(dst, path)? else {
        prepare(dst, &paths::parent(path), t);
        return put(dst, path, t, Taken::Number, write).map(|_| ());
    };
    if dst.id() == crate::fs::local::ID {
        return save_here(path, data);
    }
    // A link would become a file, and a file that nobody may write to would be written after all.
    if old.is_dir || old.is_link || (old.mode != 0 && old.mode & 0o222 == 0) {
        return write(path).map(|_| ());
    }
    prepare(dst, &paths::parent(path), t);
    if t.straight.load(Ordering::Relaxed) {
        return write(path).map(|_| ());
    }
    let (tmp, _) = put(dst, &temporary(dst, path, t)?, t, Taken::Number, write)?;
    if dst.can_chmod() && old.mode & 0o777 != 0 {
        let _ = dst.chmod(&tmp, old.mode & 0o777);
    }
    // Somebody else's file (signed in as root, or a shared group) stays theirs: only its content is replaced.
    let new = dst.stat(&tmp)?;
    if (new.uid, new.gid) != (old.uid, old.gid) {
        write(path)?;
        remove_half(dst, &tmp);
        return Ok(());
    }
    swap_in(dst, path, dst, &tmp, &old, &old.name, t).map(|_| ())
}

/// The same on this phone. GIO writes the new file beside the old one, with its owner and permissions, and renames it
/// over it; only where that can't be (several names for one file, a folder that can't be written in) it writes into it.
fn save_here(path: &str, data: &[u8]) -> R<()> {
    use gtk::{gio, gio::prelude::FileExt};
    let real = std::fs::canonicalize(path).map_err(|e| FsError::from_io(e, crate::i18n::t("Writing"), path))?;
    gio::File::for_path(real).replace_contents(data, None, false, gio::FileCreateFlags::NONE, gio::Cancellable::NONE).map(|_| ()).map_err(|e| {
        use std::io::{Error, ErrorKind as K};
        let e = match e.kind::<gio::IOErrorEnum>() {
            Some(gio::IOErrorEnum::PermissionDenied) => K::PermissionDenied.into(),
            Some(gio::IOErrorEnum::NoSpace) => K::StorageFull.into(),
            Some(gio::IOErrorEnum::ReadOnly) => K::ReadOnlyFilesystem.into(),
            _ => Error::other(e.message().to_string()),
        };
        FsError::from_io(e, crate::i18n::t("Writing"), path)
    })
}

/// What a job made and wrote at its destination, so that a server needn't be asked before every file whether the name is
/// free: in a folder the job itself just made, only names it brought there can be taken.
#[derive(Default)]
pub struct Placed(Mutex<(HashSet<String>, HashSet<String>)>);

impl Placed {
    /// The job made the folder [dir]: the place said so itself, and it wasn't there before.
    pub fn made(&self, dir: &str) {
        let mut p = self.0.lock().unwrap();
        p.0.insert(dir.to_string());
        p.1.insert(same(dir));
    }
    fn file(&self, path: &str) {
        self.0.lock().unwrap().1.insert(same(path));
    }
    /// True when nothing can be at [path] yet.
    pub fn is_new(&self, path: &str) -> bool {
        let p = self.0.lock().unwrap();
        p.0.contains(&paths::parent(path)) && !p.1.contains(&same(path))
    }
}

/// Names that some place takes for the same one give the same here: other capitals, an accent written another way, a dot
/// or space at the end. (Two that are really different only cost a look.)
fn same(path: &str) -> String {
    let p = gtk::glib::normalize(path.to_uppercase().to_lowercase(), gtk::glib::NormalizeMode::All).to_lowercase();
    p.split('/').map(|x| x.trim_end_matches(['.', ' '])).collect::<Vec<_>>().join("/")
}

/// What has to happen when [target] is taken by the time the file is whole.
pub enum Taken<'a> {
    /// The new one gets another name.
    Number,
    /// It takes its place, by this.
    Replace(&'a mut dyn FnMut(&str) -> R<()>),
}

/// Writes a new file with [write], which gets the path to write to, removes what it wrote when it fails and gives the
/// number of bytes. Returns where the file is now, and that number.
///
/// Some places don't rename (a few servers, some folders of other apps): there the file is copied once more under its
/// real name, and for the rest of [t] everything is written straight under it, as FilesCtrl did everywhere before.
/// Between the last look and the rename a server may still get a file of that name from somebody else: SFTP and the
/// shares refuse the rename then, NFS doesn't. On this phone the kernel makes sure of it.
pub fn put(dst: &dyn Vfs, target: &str, t: &Task, mut taken: Taken, write: &mut dyn FnMut(&str) -> R<u64>) -> R<(String, u64)> {
    if t.straight.load(Ordering::Relaxed) {
        return Ok((target.to_string(), write(target)?));
    }
    let new = t.placed.is_new(target);
    t.placed.file(target);
    let part = Part::new(dst, target);
    let r = (|| {
        let n = write(&part.path)?;
        let mut to = target.to_string();
        for _ in 0..50 {
            // (On this phone the rename itself finds out, at a server it's looked at just before.)
            let free = !dst.is_remote() || (new && to == target) || lookup(dst, &to)?.is_none();
            if free && moved(dst, &part.path, &to, dst.rename_free(&part.path, &to))? {
                part.renamed.set(true);
                if to != target {
                    t.warn(f("{name} was taken in the meantime; the item is now called {temporary}", &[("name", &paths::name(target)), ("temporary", &paths::name(&to))]));
                }
                t.placed.file(&to);
                return Ok((to, n));
            }
            if free && lookup(dst, &to)?.is_none() {
                break;
            }
            if let Taken::Replace(swap) = &mut taken {
                // (Under a name that is never cleared away: what [swap] can't put in place it keeps there.)
                let kept = temporary(dst, target, t)?;
                if !move_within(dst, &part.path, &kept)? {
                    return Err(FsError::exists(target));
                }
                part.renamed.set(true);
                swap(&kept)?;
                return Ok((to, n));
            }
            let dir = paths::parent(target);
            to = paths::join(&dir, &free_name(dst, &dir, &paths::name(target))?);
        }
        t.straight.store(true, Ordering::Relaxed);
        let mut again = dst.open_read(&part.path)?;
        let bytes = copy_into(&mut again, dst, &to, &paths::name(&to), t)?;
        t.bytes_done.fetch_sub(bytes, Ordering::Relaxed);
        drop(again);
        part.remove();
        Ok((to, n))
    })();
    if r.is_err() && !part.renamed.get() {
        part.remove();
    }
    r
}

#[cfg(test)]
static FOR: Mutex<Vec<(String, String)>> = Mutex::new(vec![]);

/// For the tests' servers: the real name of the file that is being written under `path`.
#[cfg(test)]
pub fn real(path: &str) -> String {
    FOR.lock().unwrap().iter().rev().find(|x| x.0 == path).map_or(path.to_string(), |x| x.1.clone())
}

/// A part file of an earlier run.
#[cfg(test)]
pub fn left_name() -> String {
    format!("{}0123abcd", start())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_new_names_in_its_own_folders() {
        let p = Placed::default();
        assert!(!p.is_new("/d/a.txt"));
        p.made("/d");
        assert!(p.is_new("/d/a.txt") && !p.is_new("/d/sub/a.txt") && !p.is_new("/D/a.txt") && !p.is_new("/a.txt"));
        p.file("/d/Caf\u{e9}.txt");
        for x in ["Caf\u{e9}.txt", "CAFE\u{301}.TXT", "caf\u{e9}.txt.", "caf\u{c9}.txt "] {
            assert!(!p.is_new(&format!("/d/{x}")), "{x}");
        }
        assert!(p.is_new("/d/cafe.txt"));
        // Written by way of the same folder under another name, and a folder itself.
        p.file("/D/b.txt");
        p.made("/d/sub");
        assert!(!p.is_new("/d/b.txt") && !p.is_new("/d/SUB") && p.is_new("/d/sub/b.txt"));
    }

    #[test]
    fn only_its_own_names() {
        let own = start();
        assert!(own.len() == 25 && is_part(&format!("{own}0123abcd")) && is_part(&format!("{own}ffffffff")));
        for no in ["", "0123abc", "0123abcde", "0123ABCD", "0123abcd.txt", "0123abc ", "0123abcd (2)"].map(|x| format!("{own}{x}")).into_iter().chain([".filesctrl-part-7", ".filesctrl-part-7 (2)", ".filesctrl-part-zz23abcd-0123abcd"].map(String::from)) {
            let no = &no;
            assert!(!is_part(no), "{no}");
        }
    }
}
