// SPDX-License-Identifier: GPL-3.0-only
//! A move never loses anything: servers that store short, stop halfway, forget to answer or turn
//! out to be the very place the files come from.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use super::*;
use crate::fs::{Sink, Source, Space, local::LocalVfs};

/// What goes wrong, for file names that hold the text.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Bad {
    No,
    /// Keeps half of the file and says it's all fine.
    StoresHalf,
    /// The upload breaks halfway.
    Cuts,
    /// And the half file can't be removed.
    CutsAndStays,
    /// Deletes, but the answer gets lost.
    DeleteLost,
    /// Can't delete.
    DeleteFails,
    /// Closing the file fails.
    CloseFails,
    /// Reading ends halfway as if that were the end of the file.
    EndsEarly,
    /// Can't say whether something exists.
    NoAnswer,
    /// Renames, but the answer gets lost.
    RenameLost,
    /// Tells no sizes: every file shows as 0 bytes.
    NoSizes,
    /// Capitals and small letters are the same to it (Windows, many NAS shares).
    AnyCase,
    /// "é" is the same to it as one character or as an e with an accent (a Mac's share).
    AnyForm,
    /// Takes no names that begin with a dot.
    NoDots,
}

/// A server whose files are a folder of this PC.
struct Srv {
    id: String,
    dir: PathBuf,
    bad: Mutex<(Bad, &'static str)>,
    /// How the next renames go (false: refused); after that they work.
    renames: Mutex<Vec<bool>>,
    /// Runs once when a file is opened for writing.
    on_write: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// Files that were lost to a rename.
    renamed_over: AtomicU64,
}

impl Srv {
    fn new(name: &str, dir: PathBuf) -> Arc<Srv> {
        let s = Arc::new(Srv { id: format!("net:{name}"), dir, bad: Mutex::new((Bad::No, "")), renames: Mutex::new(vec![]), on_write: Mutex::new(None), renamed_over: AtomicU64::new(0) });
        registry::put(name, s.clone());
        s
    }
    fn set(&self, b: Bad, name: &'static str) {
        *self.bad.lock().unwrap() = (b, name);
    }
    fn is(&self, b: Bad, path: &str) -> bool {
        let g = self.bad.lock().unwrap();
        g.0 == b && whole::real(path).contains(g.1)
    }
    fn p(&self, path: &str) -> String {
        let mut p = self.dir.to_string_lossy().to_string();
        for part in path.split('/').filter(|x| !x.is_empty()) {
            let mut name = part.to_string();
            let bad = self.bad.lock().unwrap().0;
            if matches!(bad, Bad::AnyCase | Bad::AnyForm) {
                let one = |n: &str| if bad == Bad::AnyCase { n.to_lowercase() } else { gtk::glib::normalize(n, gtk::glib::NormalizeMode::DefaultCompose).to_string() };
                if let Some(x) = std::fs::read_dir(&p).ok().and_then(|d| d.flatten().map(|e| e.file_name().to_string_lossy().to_string()).find(|n| one(n) == one(part))) {
                    name = x;
                }
            }
            p = format!("{p}/{name}");
        }
        p
    }
    fn e(&self, path: &str, mut e: FileEntry) -> FileEntry {
        if self.is(Bad::NoSizes, path) {
            e.size = 0;
        }
        e.vfs = self.id.clone();
        e.path = path.to_string();
        e
    }
}

struct Half {
    inner: Box<dyn Source>,
    left: u64,
}
impl Read for Half {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        let n = (b.len() as u64).min(self.left) as usize;
        let n = self.inner.read(&mut b[..n])?;
        self.left -= n as u64;
        Ok(n)
    }
}
impl Seek for Half {
    fn seek(&mut self, _: SeekFrom) -> std::io::Result<u64> {
        Err(std::io::Error::other("no"))
    }
}

struct Out {
    inner: Box<dyn Sink>,
    data: Vec<u8>,
    bad: Bad,
}
impl Write for Out {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        if matches!(self.bad, Bad::Cuts | Bad::CutsAndStays) {
            self.inner.write_all(&b[..b.len() / 2])?;
            return Err(std::io::Error::other("connection reset"));
        }
        self.data.extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl Sink for Out {
    fn finish(mut self: Box<Self>) -> R<()> {
        let n = if self.bad == Bad::StoresHalf { self.data.len() / 2 } else { self.data.len() };
        self.inner.write_all(&self.data[..n]).unwrap();
        self.inner.finish()?;
        if self.bad == Bad::CloseFails { Err(FsError::new("close failed")) } else { Ok(()) }
    }
}

impl Vfs for Srv {
    fn identity(&self, path: &str) -> Option<String> {
        Some(self.p(path))
    }
    fn id(&self) -> String {
        self.id.clone()
    }
    fn title(&self) -> String {
        self.id.clone()
    }
    fn is_remote(&self) -> bool {
        true
    }
    fn list(&self, dir: &str) -> R<Vec<FileEntry>> {
        Ok(LocalVfs.list(&self.p(dir))?.into_iter().map(|e| self.e(&paths::join(dir, &e.name), e.clone())).collect())
    }
    fn stat(&self, path: &str) -> R<FileEntry> {
        if self.is(Bad::NoAnswer, path) {
            return Err(FsError::new("timed out"));
        }
        Ok(self.e(path, LocalVfs.stat(&self.p(path))?))
    }
    fn open_read(&self, path: &str) -> R<Box<dyn Source>> {
        let inner = LocalVfs.open_read(&self.p(path))?;
        if self.is(Bad::EndsEarly, path) {
            let left = LocalVfs.stat(&self.p(path))?.size / 2;
            return Ok(Box::new(Half { inner, left }));
        }
        Ok(inner)
    }
    fn create_file(&self, path: &str) -> R<()> {
        if self.bad.lock().unwrap().0 == Bad::NoDots && paths::name(path).starts_with('.') {
            return Err(FsError::new("refused"));
        }
        LocalVfs.create_file(&self.p(path))
    }
    fn open_write(&self, path: &str) -> R<Box<dyn Sink>> {
        if self.bad.lock().unwrap().0 == Bad::NoDots && paths::name(path).starts_with('.') {
            return Err(FsError::new("refused"));
        }
        if let Some(f) = self.on_write.lock().unwrap().take() {
            f();
        }
        let bad = self.bad.lock().unwrap().0;
        let bad = if self.is(bad, path) { bad } else { Bad::No };
        Ok(Box::new(Out { inner: LocalVfs.open_write(&self.p(path))?, data: vec![], bad }))
    }
    fn mkdir(&self, path: &str) -> R<()> {
        LocalVfs.mkdir(&self.p(path))
    }
    fn delete(&self, path: &str, is_dir: bool) -> R<()> {
        if self.is(Bad::DeleteLost, path) {
            LocalVfs.delete(&self.p(path), is_dir)?;
            return Err(FsError::new("connection reset"));
        }
        if self.is(Bad::CutsAndStays, path) || self.is(Bad::DeleteFails, path) {
            return Err(FsError::new("connection reset"));
        }
        LocalVfs.delete(&self.p(path), is_dir)
    }
    fn rename(&self, from: &str, to: &str) -> R<()> {
        let mut g = self.renames.lock().unwrap();
        if !g.is_empty() && !g.remove(0) {
            return Err(FsError::new("refused"));
        }
        drop(g);
        LocalVfs.rename(&self.p(from), &self.p(to))?;
        if self.is(Bad::RenameLost, from) { Err(FsError::new("connection reset")) } else { Ok(()) }
    }
    /// A server that renames over what is there: only the caller's look protects it.
    fn rename_free(&self, from: &str, to: &str) -> R<()> {
        let _ = std::fs::remove_file(self.p(to)).map(|_| self.renamed_over.fetch_add(1, Ordering::SeqCst));
        self.rename(from, to)
    }
    fn set_modified(&self, path: &str, ms: i64) -> R<()> {
        LocalVfs.set_modified(&self.p(path), ms)
    }
    fn space(&self, _: &str) -> Option<Space> {
        None
    }
}

struct Box1 {
    d: PathBuf,
    srv: Arc<Srv>,
}
/// One test at a time: only the last few finished jobs stay listed, and "Try again" needs them.
static ONE: Mutex<()> = Mutex::new(());
impl Drop for Box1 {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.d);
    }
}
impl Box1 {
    /// "here" on this phone and "there" on the server.
    fn new(name: &str) -> Box1 {
        let d = std::env::temp_dir().join(format!("fc-move-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("here")).unwrap();
        std::fs::create_dir_all(d.join("there")).unwrap();
        let srv = Srv::new(name, d.join("there"));
        Box1 { d, srv }
    }
    fn here(&self, p: &str) -> PathBuf {
        self.d.join("here").join(p)
    }
    fn there(&self, p: &str) -> PathBuf {
        self.d.join("there").join(p)
    }
    fn write(&self, p: &str, data: &[u8]) {
        let f = self.d.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, data).unwrap();
    }
    fn e(&self, p: &str) -> FileEntry {
        LocalVfs.stat(&self.here(p).to_string_lossy()).unwrap()
    }
    /// The part files anywhere on the server.
    fn parts(&self) -> Vec<PathBuf> {
        fn go(d: &std::path::Path, out: &mut Vec<PathBuf>) {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                if e.path().is_dir() {
                    go(&e.path(), out);
                } else if e.file_name().to_string_lossy().starts_with(".filesctrl-") {
                    out.push(e.path());
                }
            }
        }
        let mut out = vec![];
        go(&self.d.join("there"), &mut out);
        out
    }
    fn server(&self) -> Location {
        Location::new(self.srv.id.clone(), "/")
    }
    fn phone(&self) -> Location {
        Location::local(self.d.join("here").to_string_lossy().to_string())
    }
}

fn wait(t: Arc<Task>) -> TaskView {
    for _ in 0..500 {
        let v = t.view();
        if v.state != State::Running {
            return v;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("task didn't finish");
}
fn mv(items: Vec<FileEntry>, to: Location, c: Conflict) -> TaskView {
    wait(paste(items, to, true, c))
}
/// "Try again", as the transfers list does it.
fn again(v: &TaskView) -> TaskView {
    let before: HashSet<u64> = tasks().iter().map(|t| t.id).collect();
    assert!(v.can_retry, "{v:?}");
    let title = v.title.clone();
    retry(v.id);
    let id = tasks().iter().find(|t| !before.contains(&t.id) && t.title == title).unwrap().id;
    wait(find(id).unwrap())
}

#[test]
fn a_short_store_keeps_the_original() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let b = Box1::new("short");
    b.write("here/a.bin", &[7; 1000]);
    b.srv.set(Bad::StoresHalf, "");
    let v = mv(vec![b.e("a.bin")], b.server(), Conflict::KeepBoth);
    assert!(b.here("a.bin").exists(), "original gone, server has {} of 1000: {v:?}", std::fs::metadata(b.there("a.bin")).unwrap().len());
    assert_eq!(v.state, State::Failed);
    // And when the server is well again, "Try again" finishes it.
    b.srv.set(Bad::No, "");
    let v = again(&v);
    assert_eq!(v.state, State::Done, "{v:?}");
    assert_eq!(std::fs::read(b.there("a.bin")).unwrap(), vec![7; 1000]);
    assert!(!b.here("a.bin").exists());
}

#[test]
fn a_cut_or_failed_close_keeps_the_original() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    for bad in [Bad::Cuts, Bad::CloseFails] {
        let b = Box1::new("cut");
        b.write("here/d/a.bin", &[7; 1000]);
        b.write("here/d/b.bin", &[8; 1000]);
        b.srv.set(bad, "b.bin");
        let v = mv(vec![b.e("d")], b.server(), Conflict::KeepBoth);
        assert_eq!(v.state, State::Failed, "{bad:?}");
        assert!(b.here("d/a.bin").exists() && b.here("d/b.bin").exists(), "{bad:?}");
    }
}

#[test]
fn a_download_that_ends_early_keeps_the_original() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let b = Box1::new("early");
    b.write("there/a.bin", &[7; 1000]);
    b.srv.set(Bad::EndsEarly, "a.bin");
    let e = b.srv.stat("/a.bin").unwrap();
    let v = mv(vec![e], b.phone(), Conflict::KeepBoth);
    assert!(b.there("a.bin").exists(), "only {} of 1000 left: {v:?}", std::fs::metadata(b.here("a.bin")).unwrap().len());
    assert_eq!(v.state, State::Failed);
}

#[test]
fn what_a_folder_move_skipped_or_missed_stays() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let b = Box1::new("skip");
    b.write("here/d/a.txt", b"a");
    b.write("here/other/x", b"x");
    std::os::unix::fs::symlink(b.here("other"), b.here("d/link")).unwrap();
    std::os::unix::fs::symlink("nowhere", b.here("d/broken")).unwrap();
    let late = b.here("d/late.txt");
    *b.srv.on_write.lock().unwrap() = Some(Box::new(move || std::fs::write(late, b"late").unwrap()));
    let v = mv(vec![b.e("d")], b.server(), Conflict::KeepBoth);
    assert!(b.there("d/a.txt").exists());
    assert!(b.here("d/late.txt").exists(), "a file added meanwhile was deleted: {v:?}");
    assert!(b.here("d/link").symlink_metadata().is_ok() && b.here("d/broken").symlink_metadata().is_ok(), "links deleted: {v:?}");
    assert!(!b.here("d/a.txt").exists());
    assert!(!v.warnings.is_empty());
}

#[test]
fn a_file_changed_meanwhile_stays() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let b = Box1::new("changed");
    b.write("here/a.txt", b"old");
    let f = b.here("a.txt");
    *b.srv.on_write.lock().unwrap() = Some(Box::new(move || std::fs::write(f, b"new and longer").unwrap()));
    let v = mv(vec![b.e("a.txt")], b.server(), Conflict::KeepBoth);
    assert!(b.here("a.txt").exists() || std::fs::read(b.there("a.txt")).unwrap() == b"new and longer", "{v:?}");
}

#[test]
fn try_again_knows_its_own_files() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    for c in [Conflict::KeepBoth, Conflict::Skip] {
        let b = Box1::new("again");
        // On the server: another file, same name and size.
        b.write("there/a.bin", &[1; 1000]);
        b.write("here/z.bin", &[9; 1000]);
        b.write("here/a.bin", &[7; 1000]);
        b.srv.set(Bad::Cuts, "z.bin");
        let v = mv(vec![b.e("z.bin"), b.e("a.bin")], b.server(), c);
        assert_eq!(v.state, State::Failed);
        b.srv.set(Bad::No, "");
        let v = again(&v);
        assert_eq!(std::fs::read(b.there("a.bin")).unwrap(), vec![1; 1000]);
        let kept = b.here("a.bin").exists() || std::fs::read(b.there("a (1).bin")).is_ok_and(|d| d == vec![7; 1000]);
        assert!(kept, "{c:?}: the original is gone and was never copied: {v:?}");
        assert_eq!(std::fs::read(b.there("z.bin")).unwrap(), vec![9; 1000]);
    }
}

#[test]
fn try_again_leaves_a_file_that_came_meanwhile() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    for (inside, removed) in [(false, true), (false, false), (true, true), (true, false)] {
        let b = Box1::new("meanwhile");
        let name = if inside { "d/a.bin" } else { "a.bin" };
        b.write(&format!("here/{name}"), &[7; 1000]);
        b.srv.set(if removed { Bad::Cuts } else { Bad::CutsAndStays }, "a.bin");
        let v = mv(vec![b.e(if inside { "d" } else { "a.bin" })], b.server(), Conflict::KeepBoth);
        assert_eq!(v.state, State::Failed);
        // Never half a file under the real name, also where the half one couldn't be removed.
        assert!(!b.there(name).exists());
        assert_eq!(b.parts().len(), if removed { 0 } else { 1 });
        // Someone else puts another file there, with the same name and size.
        b.srv.set(Bad::No, "");
        b.write(&format!("there/{name}"), &[1; 1000]);
        let v = again(&v);
        assert_eq!(v.state, State::Done, "{v:?}");
        assert_eq!(std::fs::read(b.there(name)).unwrap(), vec![1; 1000], "{inside} {removed}: replaced without asking");
        assert_eq!(std::fs::read(b.there(&name.replace("a.bin", "a (1).bin"))).unwrap(), vec![7; 1000]);
        assert!(!b.here(name).exists());
        assert!(b.parts().is_empty(), "{:?}", b.parts());
    }
    // And without anyone else, its own half file isn't in the way.
    let b = Box1::new("half");
    b.write("here/a.bin", &[7; 1000]);
    b.srv.set(Bad::CutsAndStays, "a.bin");
    let v = mv(vec![b.e("a.bin")], b.server(), Conflict::KeepBoth);
    b.srv.set(Bad::No, "");
    assert_eq!(again(&v).state, State::Done);
    assert_eq!((std::fs::read(b.there("a.bin")).unwrap(), b.there("a (1).bin").exists()), (vec![7; 1000], false));
}

#[test]
fn no_answer_is_not_a_no() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let b = Box1::new("noanswer");
    b.write("there/a.txt", b"on the server");
    b.write("here/a.txt", b"from the phone");
    b.srv.set(Bad::NoAnswer, "a.txt");
    let v = wait(paste(vec![b.e("a.txt")], b.server(), false, Conflict::KeepBoth));
    assert_eq!(std::fs::read(b.there("a.txt")).unwrap(), b"on the server", "overwritten without asking: {v:?}");
    assert_eq!(v.state, State::Failed);
    assert!(b.here("a.txt").exists());
}

#[test]
fn the_same_place_reached_two_ways() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    for replace in [true, false] {
        for moving in [true, false] {
            // A link to the folder on this phone.
            let b = Box1::new("same");
            b.write("here/real/a.txt", b"only copy");
            std::os::unix::fs::symlink(b.here("real"), b.here("way")).unwrap();
            let c = if replace { Conflict::Replace } else { Conflict::Skip };
            let to = Location::local(b.here("way").to_string_lossy().to_string());
            let v = wait(paste(vec![b.e("real/a.txt")], to, moving, c));
            assert_eq!(std::fs::read(b.here("real/a.txt")).ok().as_deref(), Some(&b"only copy"[..]), "link, {c:?}, move {moving}: {v:?}");
            // The same server saved twice.
            let b = Box1::new("one");
            let two = Srv::new("two", b.d.join("there"));
            b.write("there/a.txt", b"only copy");
            b.write("there/d/b.txt", b"only copy");
            for p in ["/a.txt", "/d"] {
                let v = wait(paste(vec![b.srv.stat(p).unwrap()], Location::new(two.id.clone(), "/"), moving, c));
                assert_eq!(std::fs::read(b.there("a.txt")).ok().as_deref(), Some(&b"only copy"[..]), "server, {c:?}, move {moving}: {v:?}");
                assert_eq!(std::fs::read(b.there("d/b.txt")).ok().as_deref(), Some(&b"only copy"[..]), "server folder, {c:?}, move {moving}: {v:?}");
            }
        }
    }
}

#[test]
fn a_replacement_that_fails_leaves_the_old_file() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let b = Box1::new("replace");
    b.write("there/a.txt", b"old");
    b.write("here/a.txt", &[5; 1000]);
    b.srv.set(Bad::StoresHalf, "");
    let v = wait(paste(vec![b.e("a.txt")], b.server(), false, Conflict::Replace));
    assert_eq!(std::fs::read(b.there("a.txt")).ok().as_deref(), Some(&b"old"[..]), "{v:?}");
    b.srv.set(Bad::No, "");
    let v = again(&v);
    assert_eq!(v.state, State::Done, "{v:?}");
    assert_eq!(std::fs::read(b.there("a.txt")).unwrap(), vec![5; 1000]);
    assert_eq!(std::fs::read_dir(b.there("")).unwrap().count(), 1, "nothing temporary left");
}

#[test]
fn a_rename_whose_answer_got_lost() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let b = Box1::new("lost");
    b.write("there/a.txt", b"data");
    b.write("there/d/x", b"");
    b.srv.set(Bad::RenameLost, "a.txt");
    let v = mv(vec![b.srv.stat("/a.txt").unwrap()], Location::new(b.srv.id.clone(), "/d"), Conflict::KeepBoth);
    assert_eq!(std::fs::read(b.there("d/a.txt")).unwrap(), b"data");
    assert_eq!(v.state, State::Done, "{v:?}");
}

#[test]
fn a_sync_never_puts_a_short_file_in_place() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let b = Box1::new("sync");
    b.write("here/a.txt", &[5; 1000]);
    b.write("there/a.txt", b"old");
    LocalVfs.set_modified(&b.there("a.txt").to_string_lossy(), 1_000_000).unwrap();
    b.srv.set(Bad::StoresHalf, "");
    let v = wait(sync(b.phone(), b.server(), false, SyncPlan::default()));
    assert_eq!(std::fs::read(b.there("a.txt")).ok().as_deref(), Some(&b"old"[..]), "{v:?}");
    assert_eq!(v.state, State::Failed);
}

#[test]
fn a_mirror_deletes_only_after_everything_was_copied() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let b = Box1::new("mirror");
    b.write("here/new.txt", &[5; 1000]);
    b.write("here/turned/x.txt", b"now a folder");
    b.write("there/old.txt", b"old");
    b.write("there/turned", b"was a file");
    let plan = plan_sync(&b.phone(), &b.server(), true, &mut || {}, &|| false).unwrap();
    // The copy fails: what would have been deleted is still there.
    b.srv.set(Bad::Cuts, "new.txt");
    let v = wait(sync(b.phone(), b.server(), true, plan));
    assert_eq!(v.state, State::Failed, "{v:?}");
    assert_eq!(std::fs::read(b.there("old.txt")).ok().as_deref(), Some(&b"old"[..]));
    b.srv.set(Bad::No, "");
    let v = again(&v);
    assert_eq!(v.state, State::Done, "{v:?}");
    assert!(!b.there("old.txt").exists());
    assert_eq!(std::fs::read(b.there("new.txt")).unwrap(), vec![5; 1000]);
    assert_eq!(std::fs::read(b.there("turned/x.txt")).unwrap(), b"now a folder");
}

#[test]
fn a_mirror_to_a_server_that_ignores_letter_case() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let b = Box1::new("mirrorcase");
    b.write("here/a.txt", b"new");
    b.write("here/dir/b.txt", b"new b");
    b.write("there/A.txt", b"old");
    b.write("there/DIR/b.txt", b"old b");
    b.write("there/z.txt", b"goes");
    b.srv.set(Bad::AnyCase, "");
    let plan = plan_sync(&b.phone(), &b.server(), true, &mut || {}, &|| false).unwrap();
    let v = wait(sync(b.phone(), b.server(), true, plan));
    assert_eq!(v.state, State::Done, "{v:?}");
    let at = |p: &str| std::fs::read(b.srv.p(p)).ok();
    assert_eq!((at("/a.txt"), at("/dir/b.txt"), at("/z.txt")), (Some(b"new".to_vec()), Some(b"new b".to_vec()), None));
}

#[test]
fn a_mirror_to_a_server_that_writes_accents_another_way() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let b = Box1::new("mirrorform");
    b.write("here/caf\u{e9}.txt", b"new");
    b.write("here/\u{e9}t\u{e9}/b.txt", b"new b");
    b.write("there/cafe\u{301}.txt", b"old");
    b.write("there/e\u{301}te\u{301}/b.txt", b"old b");
    b.write("there/z.txt", b"goes");
    b.srv.set(Bad::AnyForm, "");
    let plan = plan_sync(&b.phone(), &b.server(), true, &mut || {}, &|| false).unwrap();
    let v = wait(sync(b.phone(), b.server(), true, plan));
    assert_eq!(v.state, State::Done, "{v:?}");
    let at = |p: &str| std::fs::read(b.srv.p(p)).ok();
    assert_eq!((at("/caf\u{e9}.txt"), at("/\u{e9}t\u{e9}/b.txt"), at("/z.txt")), (Some(b"new".to_vec()), Some(b"new b".to_vec()), None));
}

#[test]
fn a_sync_with_itself_reached_two_ways_is_refused() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let b = Box1::new("one");
    let two = Srv::new("two", b.d.join("there"));
    b.write("there/d/e/a.txt", b"only copy");
    let at = |p: &str| Location::new(two.id.clone(), p);
    let here = Location::new(b.srv.id.clone(), "/d");
    for other in ["/d", "/d/e", "/"] {
        assert!(plan_sync(&here, &at(other), true, &mut || {}, &|| false).is_err(), "{other}");
        assert!(plan_sync(&at(other), &here, true, &mut || {}, &|| false).is_err(), "{other}, the other way");
    }
    // Inside, in a folder that is still to be made.
    assert!(plan_sync(&here, &at("/d/new/one"), true, &mut || {}, &|| false).is_err());
    b.write("there/f/x", b"");
    assert!(plan_sync(&here, &at("/f"), true, &mut || {}, &|| false).is_ok());
}

#[test]
fn a_vault_on_a_server_that_tells_no_sizes() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let b = Box1::new("nosizes");
    let data: Vec<u8> = (0..40_000).map(|i| (i % 251) as u8).collect();
    b.write("here/x", b"");
    crate::fs::crypto::create_vault(&*b.srv, "/v", "pass word", 1024).unwrap();
    let v = registry::vault(&crate::fs::crypto::id_for(&Location::new(b.srv.id.clone(), "/v"))).unwrap();
    v.unlock("pass word").unwrap();
    let mut w = v.open_write("/a.bin").unwrap();
    w.write_all(&data).unwrap();
    w.finish().unwrap();
    b.srv.set(Bad::NoSizes, "");
    let mut out = vec![];
    v.open_read("/a.bin").unwrap().read_to_end(&mut out).unwrap();
    assert_eq!(out.len(), data.len());
    assert!(out == data);
    // And copied from there, out of the vault and plain.
    b.write("there/p.bin", &data);
    let v = wait(paste(vec![v.stat("/a.bin").unwrap(), b.srv.stat("/p.bin").unwrap()], b.phone(), false, Conflict::KeepBoth));
    assert_eq!(v.state, State::Done, "{v:?}");
    assert!(std::fs::read(b.here("a.bin")).unwrap() == data && std::fs::read(b.here("p.bin")).unwrap() == data);
}

#[test]
fn an_ordinary_move_is_complete() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let b = Box1::new("fine");
    b.write("here/d/a.txt", b"a");
    b.write("here/d/e/empty", b"");
    std::fs::create_dir_all(b.here("d/hollow")).unwrap();
    let v = mv(vec![b.e("d")], b.server(), Conflict::KeepBoth);
    assert_eq!((v.state, v.warnings.len()), (State::Done, 0), "{v:?}");
    assert!(!b.here("d").exists());
    assert_eq!(std::fs::read(b.there("d/a.txt")).unwrap(), b"a");
    assert!(b.there("d/e/empty").exists() && b.there("d/hollow").is_dir());
    // Onto a folder that is there: Replace merges, and what else is in it stays.
    b.write("here/d/a.txt", b"newer");
    b.write("there/d/own", b"own");
    let v = mv(vec![b.e("d")], b.server(), Conflict::Replace);
    assert_eq!((v.state, v.warnings.len()), (State::Done, 0), "{v:?}");
    assert_eq!(std::fs::read(b.there("d/a.txt")).unwrap(), b"newer");
    assert_eq!(std::fs::read(b.there("d/own")).unwrap(), b"own");
    assert!(!b.here("d").exists());
}

/// In and out of a vault that lies on a server.
#[test]
fn moves_with_a_vault_keep_the_original_when_the_server_fails() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let b = Box1::new("vault");
    let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
    crate::fs::crypto::create_vault(&*b.srv, "/v", "pass word", 1024).unwrap();
    let id = crate::fs::crypto::id_for(&Location::new(b.srv.id.clone(), "/v"));
    let vault = registry::vault(&id).unwrap();
    vault.unlock("pass word").unwrap();
    let root = Location::new(id.clone(), "/");
    let whole = |p: &str| {
        let mut out = vec![];
        vault.open_read(p).unwrap().read_to_end(&mut out).unwrap();
        out
    };
    for bad in [Bad::StoresHalf, Bad::Cuts, Bad::CloseFails] {
        b.write("here/in.bin", &data);
        b.srv.set(bad, ".c9r");
        let v = mv(vec![b.e("in.bin")], root.clone(), Conflict::KeepBoth);
        assert_eq!(v.state, State::Failed, "{bad:?} {v:?}");
        assert!(std::fs::read(b.here("in.bin")).unwrap() == data, "{bad:?}");
        b.srv.set(Bad::No, "");
        let v = again(&v);
        assert_eq!(v.state, State::Done, "{bad:?} {v:?}");
        assert!(!b.here("in.bin").exists());
        let names: Vec<String> = vault.list("/").unwrap().into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["in.bin"], "{bad:?}");
        assert!(whole("/in.bin") == data);
        // Out again: the server's file ends too early first.
        b.srv.set(Bad::EndsEarly, ".c9r");
        let v = mv(vec![vault.stat("/in.bin").unwrap()], b.phone(), Conflict::KeepBoth);
        assert_eq!(v.state, State::Failed, "{v:?}");
        b.srv.set(Bad::No, "");
        assert!(whole("/in.bin") == data);
        let v = again(&v);
        assert_eq!(v.state, State::Done, "{v:?}");
        assert!(std::fs::read(b.here("in.bin")).unwrap() == data);
        assert!(vault.list("/").unwrap().is_empty());
    }
}

#[test]
fn another_letter_case_never_replaces_a_file() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let b = Box1::new("case");
    b.write("here/a.txt", b"small");
    b.write("here/A.txt", b"capital");
    let (a, up) = (b.here("a.txt").to_string_lossy().to_string(), b.here("A.txt").to_string_lossy().to_string());
    assert!(LocalVfs.rename(&a, &up).is_err());
    assert_eq!((std::fs::read(&a).unwrap(), std::fs::read(&up).unwrap()), (b"small".to_vec(), b"capital".to_vec()));
    std::fs::remove_file(&up).unwrap();
    LocalVfs.rename(&a, &up).unwrap();
    assert_eq!(std::fs::read(&up).unwrap(), b"small");
}

#[test]
fn a_replacement_whose_delete_had_no_answer() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    // The file it replaces is the source itself, reached a way nobody can see.
    let b = Box1::new("lostdel");
    let other = Srv::new("lostdel2", b.d.join("there"));
    b.write("there/a.txt", b"only copy");
    b.srv.set(Bad::DeleteLost, "a.txt");
    let v = mv(vec![other.stat("/a.txt").unwrap()], b.server(), Conflict::Replace);
    assert_eq!(std::fs::read(b.there("a.txt")).ok().as_deref(), Some(&b"only copy"[..]), "{v:?}");
    // An ordinary one: the old file is gone, the new one takes its place.
    let b = Box1::new("lostdel3");
    b.write("here/a.txt", b"new");
    b.write("there/a.txt", b"old");
    b.srv.set(Bad::DeleteLost, "a.txt");
    let v = mv(vec![b.e("a.txt")], b.server(), Conflict::Replace);
    assert_eq!(v.state, State::Done, "{v:?}");
    assert_eq!((std::fs::read(b.there("a.txt")).unwrap(), b.here("a.txt").exists()), (b"new".to_vec(), false));
    // The old one can't go: everything stays as it was, and nothing is left over.
    let b = Box1::new("lostdel4");
    b.write("here/a.txt", b"new");
    b.write("there/a.txt", b"old");
    b.srv.set(Bad::DeleteFails, "/a.txt");
    let v = mv(vec![b.e("a.txt")], b.server(), Conflict::Replace);
    assert_eq!(v.state, State::Failed);
    assert_eq!((std::fs::read(b.there("a.txt")).unwrap(), std::fs::read(b.here("a.txt")).unwrap()), (b"old".to_vec(), b"new".to_vec()));
    assert_eq!(std::fs::read_dir(b.d.join("there")).unwrap().count(), 1);
}

#[test]
fn an_old_file_that_stepped_aside_is_put_back_or_named() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    for back in [true, false] {
        let b = Box1::new("aside");
        b.write("there/d/a.txt", b"new");
        b.write("there/a.txt", b"old");
        // Aside works, the move doesn't, putting back does or doesn't.
        *b.srv.renames.lock().unwrap() = vec![true, false, back];
        b.srv.set(Bad::CloseFails, "");
        let v = mv(vec![b.srv.stat("/d/a.txt").unwrap()], b.server(), Conflict::Replace);
        assert_eq!(v.state, State::Failed, "{v:?}");
        assert_eq!(std::fs::read(b.there("d/a.txt")).unwrap(), b"new");
        let aside = std::fs::read_dir(b.d.join("there")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).find(|n| n.starts_with(".filesctrl-part"));
        if back {
            assert_eq!((std::fs::read(b.there("a.txt")).unwrap(), aside), (b"old".to_vec(), None));
        } else {
            let aside = aside.expect("the old file");
            assert_eq!(std::fs::read(b.there(&aside)).unwrap(), b"old");
            assert!(v.error.as_deref().unwrap_or("").contains(&aside), "not named: {v:?}");
        }
    }
}

#[test]
fn delete_again_needs_an_answer() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let b = Box1::new("delagain");
    b.write("there/a.txt", b"x");
    b.srv.set(Bad::DeleteFails, "a.txt");
    let v = wait(delete(vec![b.srv.stat("/a.txt").unwrap()], false));
    assert_eq!(v.state, State::Failed);
    b.srv.set(Bad::NoAnswer, "a.txt");
    let v = again(&v);
    assert_eq!(v.state, State::Failed, "said done, but it's still there: {v:?}");
    b.srv.set(Bad::No, "");
    let v = again(&v);
    assert_eq!((v.state, b.there("a.txt").exists()), (State::Done, false));
}

#[test]
fn a_damaged_vault_file_is_not_an_empty_one() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let b = Box1::new("damaged");
    let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
    crate::fs::crypto::create_vault(&*b.srv, "/v", "pass word", 1024).unwrap();
    let vault = registry::vault(&crate::fs::crypto::id_for(&Location::new(b.srv.id.clone(), "/v"))).unwrap();
    vault.unlock("pass word").unwrap();
    b.write("here/in.bin", &data);
    assert_eq!(mv(vec![b.e("in.bin")], Location::new(vault.id(), "/"), Conflict::KeepBoth).state, State::Done);
    fn big(d: &std::path::Path) -> Option<PathBuf> {
        std::fs::read_dir(d).unwrap().flatten().find_map(|e| if e.path().is_dir() { big(&e.path()) } else { (e.metadata().unwrap().len() > 100_000).then(|| e.path()) })
    }
    let f = big(&b.d.join("there")).unwrap();
    let whole = std::fs::read(&f).unwrap();
    // Cut off just after the header, and just after the first part.
    for n in [68 + 10, 68 + 32768 + 28 + 10] {
        std::fs::write(&f, &whole[..n]).unwrap();
        for moving in [false, true] {
            let v = wait(paste(vec![vault.stat("/in.bin").unwrap()], b.phone(), moving, Conflict::KeepBoth));
            assert_eq!(std::fs::read(&f).ok().map(|x| x.len()), Some(n), "the encrypted original is gone: {v:?}");
            assert_eq!(v.state, State::Failed, "{n} {v:?}");
            assert!(!b.here("in.bin").exists());
        }
    }
}

#[test]
fn a_new_file_has_its_name_only_when_it_is_whole() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    for (moving, replace) in [(false, false), (true, false), (true, true)] {
        let b = Box1::new("whole");
        b.write("here/a.bin", &[7; 1000]);
        if replace {
            b.write("there/a.bin", &[1; 10]);
        }
        // While it is written, only a part file is there.
        let (dir, seen) = (b.d.join("there"), Arc::new(Mutex::new(vec![])));
        let s2 = seen.clone();
        *b.srv.on_write.lock().unwrap() = Some(Box::new(move || {
            *s2.lock().unwrap() = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
        }));
        let v = wait(paste(vec![b.e("a.bin")], b.server(), moving, Conflict::Replace));
        assert_eq!((v.state, v.warnings.len()), (State::Done, 0), "{v:?}");
        assert_eq!(*seen.lock().unwrap(), if replace { vec!["a.bin".to_string()] } else { vec![] });
        assert_eq!((std::fs::read(b.there("a.bin")).unwrap(), b.here("a.bin").exists()), (vec![7; 1000], !moving));
        assert!(b.parts().is_empty());
    }
}

#[test]
fn a_file_that_comes_during_the_copy_is_not_overwritten() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    for (c, inside) in [(Conflict::KeepBoth, false), (Conflict::Replace, true)] {
        let b = Box1::new("during");
        let (item, name) = if inside { ("d", "d/a.bin") } else { ("a.bin", "a.bin") };
        b.write(&format!("here/{name}"), &[7; 1000]);
        // (In a folder that was there before. One the job makes itself is only looked at for its own names.)
        if inside {
            b.write("there/d/x.txt", b"x");
        }
        let other = b.there(name);
        *b.srv.on_write.lock().unwrap() = Some(Box::new(move || std::fs::write(other, b"somebody else's").unwrap()));
        let v = mv(vec![b.e(item)], b.server(), c);
        assert_eq!(v.state, State::Done, "{v:?}");
        let at = |n: &str| std::fs::read(b.there(n)).ok();
        if c == Conflict::Replace {
            assert_eq!((at("d/a.bin"), at("d/a (1).bin")), (Some(vec![7; 1000]), None));
        } else {
            assert_eq!((at(name), at(&name.replace("a.bin", "a (1).bin"))), (Some(b"somebody else's".to_vec()), Some(vec![7; 1000])));
            assert!(v.warnings.iter().any(|w| w.contains("a (1).bin")), "{v:?}");
        }
        assert!(!b.here(name).exists() && b.parts().is_empty());
    }
}

#[test]
fn where_nothing_can_be_renamed_files_still_arrive() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let b = Box1::new("norename");
    for n in ["a.bin", "b.bin", "sub/c.bin"] {
        b.write(&format!("here/d/{n}"), &[7; 1000]);
    }
    *b.srv.renames.lock().unwrap() = vec![false; 20];
    let v = mv(vec![b.e("d")], b.server(), Conflict::KeepBoth);
    assert_eq!((v.state, v.warnings.len()), (State::Done, 0), "{v:?}");
    for n in ["d/a.bin", "d/b.bin", "d/sub/c.bin"] {
        assert_eq!(std::fs::read(b.there(n)).unwrap(), vec![7; 1000]);
    }
    // Asked once, then straight.
    assert_eq!(b.srv.renames.lock().unwrap().len(), 19);
    assert!(!b.here("d").exists() && b.parts().is_empty());
    // Also in the place of an old one.
    b.write("here/a.txt", b"new");
    b.write("there/a.txt", b"old");
    let v = mv(vec![b.e("a.txt")], b.server(), Conflict::Replace);
    assert_eq!((v.state, std::fs::read(b.there("a.txt")).unwrap()), (State::Done, b"new".to_vec()), "{v:?}");
    assert!(!b.here("a.txt").exists() && b.parts().is_empty());
}

#[test]
fn names_that_come_twice_into_a_new_folder_are_all_kept() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    // Everything in the files below "there", in order.
    let all = |b: &Box1| {
        let (mut l, mut dirs) = (vec![], vec![b.d.join("there")]);
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                if e.path().is_dir() { dirs.push(e.path()) } else { l.push(std::fs::read_to_string(e.path()).unwrap()) }
            }
        }
        l.sort();
        l
    };
    // Two names that the server takes for one: copied, moved and unpacked.
    for (bad, x, y) in [(Bad::AnyCase, "A.txt", "a.txt"), (Bad::AnyForm, "caf\u{e9}.txt", "cafe\u{301}.txt")] {
        for what in ["copy", "move", "replace", "unpack"] {
            // (Packing "é" needs the app's locale, which a test doesn't have.)
            if what == "unpack" && bad == Bad::AnyForm {
                continue;
            }
            let b = Box1::new("twice");
            b.srv.set(bad, "");
            b.write(&format!("here/d/{x}"), b"one");
            b.write(&format!("here/d/{y}"), b"two");
            let v = match what {
                "unpack" => {
                    let z = wait(compress(vec![b.e("d")], Location::local(b.d.join("here").to_string_lossy()), "z.zip".into(), archive::Format::Zip, None));
                    assert_eq!(z.state, State::Done, "{z:?}");
                    wait(extract(b.e("z.zip"), b.server()))
                }
                "replace" => wait(paste(vec![b.e("d")], b.server(), false, Conflict::Replace)),
                _ => wait(paste(vec![b.e("d")], b.server(), what == "move", Conflict::KeepBoth)),
            };
            assert_eq!(b.srv.renamed_over.load(Ordering::SeqCst), 0, "{bad:?} {what} {v:?}");
            if what != "replace" {
                assert_eq!((v.state, all(&b)), (State::Done, vec!["one".to_string(), "two".into()]), "{bad:?} {what} {v:?}");
            }
        }
    }
    // Two folders of one name, both new to the place: the second goes into what the first made.
    let b = Box1::new("twice2");
    b.write("here/x/d/a.txt", b"one");
    b.write("here/y/d/a.txt", b"two");
    let v = wait(paste(vec![b.e("x/d"), b.e("y/d")], b.server(), false, Conflict::Skip));
    assert_eq!((b.srv.renamed_over.load(Ordering::SeqCst), v.state), (0, State::Done), "{v:?}");
    assert!(all(&b).contains(&"one".to_string()), "{:?}", all(&b));
    // The same name twice in an archive: the later one counts, by a delete and not by the rename.
    let b = Box1::new("twice3");
    b.write("here/z.tar", &two_in_a_tar());
    let v = wait(extract(b.e("z.tar"), b.server()));
    assert_eq!((v.state, all(&b), b.srv.renamed_over.load(Ordering::SeqCst)), (State::Done, vec!["two".to_string()], 0), "{v:?}");
}

/// "a.txt" twice, with "one" and "two".
fn two_in_a_tar() -> Vec<u8> {
    let mut out = vec![];
    for text in ["one", "two"] {
        let mut h = [0u8; 512];
        h[..5].copy_from_slice(b"a.txt");
        h[100..107].copy_from_slice(b"0000644");
        h[124..135].copy_from_slice(b"00000000003");
        h[136..147].copy_from_slice(b"00000000000");
        h[148..156].copy_from_slice(b"        ");
        h[156] = b'0';
        let sum: u32 = h.iter().map(|b| *b as u32).sum();
        h[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
        out.extend_from_slice(&h);
        let mut d = [0u8; 512];
        d[..3].copy_from_slice(text.as_bytes());
        out.extend_from_slice(&d);
    }
    out.extend_from_slice(&[0; 1024]);
    out
}

#[test]
fn where_hidden_names_are_refused_files_still_arrive() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let b = Box1::new("nodots");
    b.srv.set(Bad::NoDots, "");
    b.write("here/d/a.bin", &[7; 1000]);
    b.write("here/d/sub/b.bin", &[8; 1000]);
    let v = mv(vec![b.e("d")], b.server(), Conflict::KeepBoth);
    assert_eq!((v.state, v.warnings.len()), (State::Done, 0), "{v:?}");
    assert_eq!((std::fs::read(b.there("d/a.bin")).unwrap(), std::fs::read(b.there("d/sub/b.bin")).unwrap()), (vec![7; 1000], vec![8; 1000]));
    // Packing, unpacking, and saving a text.
    b.write("here/t.txt", b"text");
    let v = wait(compress(vec![b.e("t.txt")], b.server(), "t.zip".into(), archive::Format::Zip, None));
    assert_eq!((v.state, v.warnings.len()), (State::Done, 0), "{v:?}");
    let v = wait(extract(b.srv.stat("/t.zip").unwrap(), b.server()));
    assert_eq!((v.state, std::fs::read(b.there("t/t.txt")).unwrap()), (State::Done, b"text".to_vec()), "{v:?}");
    whole::save(&*b.srv, "/t/t.txt", b"other").unwrap();
    assert_eq!(std::fs::read(b.there("t/t.txt")).unwrap(), b"other");
}

#[test]
fn saving_a_text_never_leaves_half_of_it() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let b = Box1::new("save");
    b.write("there/a.txt", b"the old text");
    // The upload breaks, is stored short, or its end fails: the old text is still whole.
    for bad in [Bad::Cuts, Bad::StoresHalf, Bad::CloseFails] {
        b.srv.set(bad, "");
        assert!(whole::save(&*b.srv, "/a.txt", b"the new text").is_err());
        assert_eq!(std::fs::read(b.there("a.txt")).unwrap(), b"the old text");
        assert!(b.parts().is_empty(), "{bad:?} {:?}", b.parts());
    }
    b.srv.set(Bad::No, "");
    whole::save(&*b.srv, "/a.txt", b"the new text").unwrap();
    whole::save(&*b.srv, "/new.txt", b"new").unwrap();
    assert_eq!((std::fs::read(b.there("a.txt")).unwrap(), std::fs::read(b.there("new.txt")).unwrap()), (b"the new text".to_vec(), b"new".to_vec()));
    // A place that refuses the rename.
    *b.srv.renames.lock().unwrap() = vec![false; 20];
    whole::save(&*b.srv, "/a.txt", b"third").unwrap();
    assert_eq!(std::fs::read(b.there("a.txt")).unwrap(), b"third");
    assert!(b.parts().is_empty(), "{:?}", b.parts());
    // On this phone: another file under the same name, with the old one's permissions; a link stays a link, and a file
    // with two names keeps both.
    b.write("here/s.sh", b"old");
    std::fs::set_permissions(b.here("s.sh"), std::fs::Permissions::from_mode(0o751)).unwrap();
    std::os::unix::fs::symlink("s.sh", b.here("link")).unwrap();
    let ino = std::fs::metadata(b.here("s.sh")).unwrap().ino();
    let p = |n: &str| b.here(n).to_string_lossy().to_string();
    whole::save(&LocalVfs, &p("link"), b"new").unwrap();
    let m = std::fs::metadata(b.here("s.sh")).unwrap();
    assert_eq!((std::fs::read(b.here("s.sh")).unwrap(), m.mode() & 0o777), (b"new".to_vec(), 0o751));
    assert!(m.ino() != ino && std::fs::symlink_metadata(b.here("link")).unwrap().file_type().is_symlink());
    std::fs::hard_link(b.here("s.sh"), b.here("two")).unwrap();
    whole::save(&LocalVfs, &p("two"), b"both").unwrap();
    assert_eq!(std::fs::read(b.here("s.sh")).unwrap(), b"both");
    assert_eq!(std::fs::read_dir(b.d.join("here")).unwrap().count(), 3);
}

#[test]
fn a_part_that_is_being_written_stays_also_by_another_way() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let b = Box1::new("ways");
    let other = Srv::new("ways2", b.d.join("there"));
    b.write("here/a.bin", &[7; 1000]);
    b.write("here/b.bin", &[8; 1000]);
    // While b.bin is written, a job begins in the same folder by way of the other server.
    let seen = Arc::new(Mutex::new(vec![]));
    let (s2, dir) = (seen.clone(), b.d.join("there"));
    let v = wait(paste(vec![b.e("a.bin")], b.server(), false, Conflict::KeepBoth));
    assert_eq!(v.state, State::Done, "{v:?}");
    let dst = b.srv.clone();
    let t = Task::new(String::new(), Default::default(), false, None);
    let r = whole::put(&*dst, "/b.bin", &t, whole::Taken::Number, &mut |p| {
        LocalVfs.create_file(&dst.p(p))?;
        whole::sweep(&*other, "/");
        *s2.lock().unwrap() = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.starts_with(".filesctrl-part-")).collect::<Vec<_>>();
        crate::fs::write_all(&*dst, p, &[8; 1000]).map(|_| 1000)
    });
    assert_eq!(r.unwrap(), ("/b.bin".to_string(), 1000));
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert_eq!(std::fs::read(b.there("b.bin")).unwrap(), vec![8; 1000]);
    assert!(b.parts().is_empty());
}

#[test]
fn only_its_own_left_over_parts_go() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let b = Box1::new("sweep");
    let own = whole::left_name();
    let others = [".filesctrl-part-7", ".filesctrl-part-00000000-0123abcd", ".filesctrl-old.tmp"];
    for n in others.iter().copied().chain([own.as_str(), "d/x.txt"]) {
        b.write(&format!("there/{n}"), b"half");
    }
    b.write(&format!("there/d/{own}"), b"half");
    b.write("here/d/a.txt", b"whole");
    let v = wait(paste(vec![b.e("d")], b.server(), false, Conflict::Replace));
    assert_eq!(v.state, State::Done, "{v:?}");
    assert!(!b.there(&own).exists() && !b.there(&format!("d/{own}")).exists());
    assert!(others.iter().all(|n| b.there(n).exists()) && b.there("d/x.txt").exists() && b.there("d/a.txt").exists());
    // The same in a folder that stays as it is, and in those in it; not in one that isn't in the copied one.
    b.write("here/d/sub/b.txt", b"whole");
    let parts = [format!("there/d/{own}"), format!("there/d/sub/{own}"), format!("there/d/else/{own}")];
    for n in &parts {
        b.write(n, b"half");
    }
    for n in others {
        b.write(&format!("there/d/sub/{n}"), b"half");
    }
    let v = wait(paste(vec![b.e("d")], b.server(), false, Conflict::KeepBoth));
    assert_eq!(v.state, State::Done, "{v:?}");
    let is = |n: &str| b.there(n.trim_start_matches("there/")).exists();
    assert!(!is(&parts[0]) && !is(&parts[1]) && is(&parts[2]) && is("d/x.txt") && is("d/a.txt"));
    assert!(others.iter().all(|n| is(&format!("d/sub/{n}"))) && is("d (1)/a.txt") && is("d (1)/sub/b.txt"));
}

#[test]
fn packing_and_unpacking_write_the_same_way() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let b = Box1::new("pack");
    b.write("here/d/a.bin", &[7; 100_000]);
    let other = b.there("d.zip");
    *b.srv.on_write.lock().unwrap() = Some(Box::new(move || std::fs::write(other, b"somebody else's").unwrap()));
    let v = wait(compress(vec![b.e("d")], b.server(), "d.zip".into(), archive::Format::Zip, None));
    assert_eq!(v.state, State::Done, "{v:?}");
    assert_eq!(std::fs::read(b.there("d.zip")).unwrap(), b"somebody else's");
    assert!(b.there("d (1).zip").exists() && b.parts().is_empty());
    // Unpacked again, with a break halfway: nothing half, and only what was whole.
    b.srv.set(Bad::Cuts, "a.bin");
    let v = wait(extract(b.srv.stat("/d (1).zip").unwrap(), b.server()));
    assert_eq!(v.state, State::Failed, "{v:?}");
    assert!(b.parts().is_empty() && !b.there("d (1)/d/a.bin").exists());
    b.srv.set(Bad::No, "");
    let v = wait(extract(b.srv.stat("/d (1).zip").unwrap(), b.server()));
    assert_eq!(v.state, State::Done, "{v:?}");
    assert_eq!(std::fs::read(b.there("d (1) (1)/d/a.bin")).unwrap(), vec![7; 100_000]);
    assert!(b.parts().is_empty());
}
