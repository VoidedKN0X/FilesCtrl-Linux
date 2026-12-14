// SPDX-License-Identifier: GPL-3.0-only
//! File operations in the background (Ops.kt, OpService.kt): copy, move, delete, rename several,
//! compress, extract, sync and "Save to". Each runs on a thread of its own and can be paused,
//! resumed, cancelled and retried from the transfers list. While any runs, FilesCtrl stays alive
//! with its window closed, keeps the phone from suspending and says when it's done.

pub mod checksums;
pub mod plan;

use std::collections::HashSet;
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::fs::{self, ErrKind, FileEntry, FsError, Location, R, Vfs, archive, paths, registry};
use crate::i18n::{f, plural, t};
use plan::{SyncMeta, SyncPlan};

/// What to do when a pasted item's name is already taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict {
    Replace,
    KeepBoth,
    Skip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Running,
    Done,
    Failed,
    Cancelled,
}

/// Something shared with FilesCtrl to save: a file on this phone, or a text.
#[derive(Clone, Debug)]
pub enum Incoming {
    File(std::path::PathBuf),
    Text(String, String),
}

/// One operation as the transfers list shows it.
#[derive(Clone, Debug)]
pub struct TaskView {
    pub id: u64,
    pub title: String,
    pub state: State,
    pub paused: bool,
    pub pausable: bool,
    pub detail: String,
    pub bytes_total: u64,
    pub bytes_done: u64,
    pub files_total: u64,
    pub files_done: u64,
    pub error: Option<String>,
    pub warnings: Vec<String>,
    pub can_retry: bool,
}

impl TaskView {
    pub fn progress(&self) -> Option<f64> {
        if self.bytes_total > 0 {
            Some((self.bytes_done as f64 / self.bytes_total as f64).clamp(0.0, 1.0))
        } else if self.files_total > 0 {
            Some((self.files_done as f64 / self.files_total as f64).clamp(0.0, 1.0))
        } else {
            None
        }
    }
}

type Retry = Arc<dyn Fn() -> Arc<Task> + Send + Sync>;

pub struct Task {
    pub id: u64,
    title: String,
    uses: HashSet<String>,
    pausable: bool,
    cancel: AtomicBool,
    paused: AtomicBool,
    bytes_total: AtomicU64,
    bytes_done: AtomicU64,
    files_total: AtomicU64,
    files_done: AtomicU64,
    inner: Mutex<Inner>,
    retry: Option<Retry>,
}

struct Inner {
    state: State,
    detail: String,
    error: Option<String>,
    warnings: Vec<String>,
}

impl Task {
    fn view(&self) -> TaskView {
        let i = self.inner.lock().unwrap();
        TaskView {
            id: self.id,
            title: self.title.clone(),
            state: i.state,
            paused: self.paused.load(Ordering::SeqCst),
            pausable: self.pausable,
            detail: if self.paused.load(Ordering::SeqCst) && i.state == State::Running { t("Paused").to_string() } else { i.detail.clone() },
            bytes_total: self.bytes_total.load(Ordering::Relaxed),
            bytes_done: self.bytes_done.load(Ordering::Relaxed),
            files_total: self.files_total.load(Ordering::Relaxed),
            files_done: self.files_done.load(Ordering::Relaxed),
            error: i.error.clone(),
            warnings: i.warnings.clone(),
            can_retry: self.retry.is_some() && matches!(i.state, State::Failed | State::Cancelled),
        }
    }
    fn detail(&self, d: impl Into<String>) {
        self.inner.lock().unwrap().detail = d.into();
        ping();
    }
    fn warn(&self, w: impl Into<String>) {
        self.inner.lock().unwrap().warnings.push(w.into());
    }
    fn add_bytes(&self, n: u64) {
        self.bytes_done.fetch_add(n, Ordering::Relaxed);
        ping();
    }
    fn file_done(&self) {
        self.files_done.fetch_add(1, Ordering::Relaxed);
        ping();
    }
    /// Waits while paused; an error once cancelled.
    fn check(&self) -> R<()> {
        while self.paused.load(Ordering::SeqCst) && !self.cancel.load(Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        if self.cancel.load(Ordering::SeqCst) {
            return Err(FsError::cancelled());
        }
        Ok(())
    }
}

static TASKS: Mutex<Vec<Arc<Task>>> = Mutex::new(vec![]);
static NEXT: AtomicU64 = AtomicU64::new(1);
static LAST_PING: AtomicU64 = AtomicU64::new(0);

/// Tells the screens (at most a few times a second) that progress moved.
fn ping() {
    let now = crate::data::paths::now_ms() as u64;
    let last = LAST_PING.load(Ordering::Relaxed);
    if now.saturating_sub(last) >= 200 && LAST_PING.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
        crate::events::send(crate::events::Event::Tasks);
    }
}

pub fn tasks() -> Vec<TaskView> {
    TASKS.lock().unwrap().iter().map(|t| t.view()).collect()
}

pub fn running() -> usize {
    TASKS.lock().unwrap().iter().filter(|t| t.inner.lock().unwrap().state == State::Running).count()
}

/// The file systems running operations still use.
pub fn in_use() -> Vec<String> {
    TASKS.lock().unwrap().iter().filter(|t| t.inner.lock().unwrap().state == State::Running).flat_map(|t| t.uses.iter().cloned()).collect()
}

fn find(id: u64) -> Option<Arc<Task>> {
    TASKS.lock().unwrap().iter().find(|t| t.id == id).cloned()
}

pub fn pause(id: u64) {
    if let Some(t) = find(id).filter(|t| t.pausable) {
        t.paused.store(true, Ordering::SeqCst);
        crate::events::send(crate::events::Event::Tasks);
    }
}

pub fn resume(id: u64) {
    if let Some(t) = find(id) {
        t.paused.store(false, Ordering::SeqCst);
        crate::events::send(crate::events::Event::Tasks);
    }
}

pub fn cancel(id: u64) {
    if let Some(t) = find(id) {
        t.cancel.store(true, Ordering::SeqCst);
        t.paused.store(false, Ordering::SeqCst);
    }
}

/// Runs a failed or cancelled operation again; the old entry makes way for the new one.
pub fn retry(id: u64) {
    let Some(t) = find(id) else { return };
    if !t.view().can_retry {
        return;
    }
    TASKS.lock().unwrap().retain(|x| x.id != id);
    if let Some(r) = &t.retry {
        r();
    }
}

pub fn clear_finished() {
    TASKS.lock().unwrap().retain(|t| t.inner.lock().unwrap().state == State::Running);
    crate::events::send(crate::events::Event::Tasks);
}

/// Cancels everything (FilesCtrl quits).
pub fn cancel_all() {
    for t in TASKS.lock().unwrap().iter() {
        t.cancel.store(true, Ordering::SeqCst);
        t.paused.store(false, Ordering::SeqCst);
    }
}

fn launch(title: String, touched: Vec<Location>, uses: HashSet<String>, pausable: bool, retry: Option<Retry>, work: impl FnOnce(&Task) -> R<()> + Send + 'static) -> Arc<Task> {
    let task = Arc::new(Task {
        id: NEXT.fetch_add(1, Ordering::SeqCst),
        title,
        uses,
        pausable,
        cancel: AtomicBool::new(false),
        paused: AtomicBool::new(false),
        bytes_total: AtomicU64::new(0),
        bytes_done: AtomicU64::new(0),
        files_total: AtomicU64::new(0),
        files_done: AtomicU64::new(0),
        inner: Mutex::new(Inner { state: State::Running, detail: t("Preparing…").into(), error: None, warnings: vec![] }),
        retry,
    });
    {
        let mut l = TASKS.lock().unwrap();
        l.insert(0, task.clone());
        // Only a few finished ones stay listed.
        let mut finished = 0;
        l.retain(|x| {
            if x.inner.lock().unwrap().state == State::Running {
                return true;
            }
            finished += 1;
            finished <= 10
        });
    }
    crate::events::send(crate::events::Event::TaskStarted);
    let t2 = task.clone();
    std::thread::Builder::new()
        .name("filesctrl-op".into())
        .spawn(move || {
            let r = work(&t2);
            {
                let mut i = t2.inner.lock().unwrap();
                match r {
                    Ok(()) => {
                        i.state = State::Done;
                        i.detail = if i.warnings.is_empty() { t("Done").into() } else { plural(i.warnings.len() as i64, "Done with {n} problem", "Done with {n} problems", &[]) };
                    }
                    Err(e) if e.kind == ErrKind::Cancelled || t2.cancel.load(Ordering::SeqCst) => {
                        i.state = State::Cancelled;
                        i.detail = t("Cancelled").into();
                    }
                    Err(e) => {
                        i.state = State::Failed;
                        i.error = Some(e.msg.clone());
                        i.detail = t("Failed").into();
                    }
                }
            }
            t2.paused.store(false, Ordering::SeqCst);
            crate::events::send(crate::events::Event::TaskFinished(t2.id));
            for l in touched {
                crate::events::send_changed(l);
            }
        })
        .expect("thread");
    task
}

/// The finished task [id], for the message when it ends.
pub fn result(id: u64) -> Option<TaskView> {
    find(id).map(|t| t.view())
}

// ---------- Copy / move ----------

fn measure(v: &dyn Vfs, e: &FileEntry, t: &Task) -> R<(u64, u64)> {
    if !e.is_dir || e.is_link {
        return Ok((e.size, 1));
    }
    let mut bytes = 0;
    let mut files = 1;
    for c in v.list(&e.path)? {
        t.check()?;
        let (b, f) = measure(v, &c, t)?;
        bytes += b;
        files += f;
    }
    Ok((bytes, files))
}

/// For a retry: [target] already holds [e] (a folder onto a folder, or a file of the same size).
fn already_there(e: &FileEntry, dst: &dyn Vfs, target: &str) -> bool {
    match dst.stat(target) {
        Ok(there) => {
            if e.is_dir && !e.is_link {
                there.is_dir
            } else {
                !there.is_dir && there.size == e.size
            }
        }
        Err(_) => false,
    }
}

/// Refuses to write [target] unless it's inside [dir]; on this phone also by the real path, so a
/// folder link inside the destination can't point elsewhere.
fn check_inside(dst: &dyn Vfs, target: &str, dir: &str, allow_root: bool) -> R<()> {
    let refuse = || FsError::new(f("Refused to write outside the destination: {name}", &[("name", &paths::name(target))]));
    if !paths::is_within(target, dir) || (!allow_root && target.trim_end_matches('/') == dir.trim_end_matches('/')) {
        return Err(refuse());
    }
    if dst.id() == fs::local::ID {
        let base = std::fs::canonicalize(dir).ok();
        let parent = std::fs::canonicalize(paths::parent(target)).ok();
        if let (Some(b), Some(p)) = (base, parent) {
            let real = p.join(paths::name(target));
            if !(real.starts_with(&b) && (allow_root || real != b)) {
                return Err(refuse());
            }
        }
    }
    Ok(())
}

/// Streams [input] into [target] with progress; a half-written target this created is removed.
fn copy_into(input: &mut dyn Read, dst: &dyn Vfs, target: &str, t: &Task) -> R<()> {
    let mut out = dst.open_write(target)?;
    let r = fs::copy_stream(input, &mut out, |n| {
        t.add_bytes(n);
        t.check().is_ok()
    });
    let r = r.and_then(|_| out.finish());
    if r.is_err() {
        let _ = dst.delete(target, false);
    }
    r.map(|_| ())
}

fn copy_file(src: &dyn Vfs, e: &FileEntry, dst: &dyn Vfs, target: &str, t: &Task) -> R<()> {
    t.detail(e.name.clone());
    let mut input = src.open_read(&e.path)?;
    copy_into(&mut input, dst, target, t)?;
    if e.modified > 0 {
        let _ = dst.set_modified(target, e.modified);
    }
    if src.can_chmod() && dst.can_chmod() && e.mode & 0o777 != 0 {
        let _ = dst.chmod(target, e.mode & 0o777);
    }
    Ok(())
}

fn copy_tree(src: &dyn Vfs, e: &FileEntry, dst: &dyn Vfs, target: &str, t: &Task, resume: bool) -> R<()> {
    t.check()?;
    if e.is_link && e.is_dir {
        // Following folder links could loop or copy a whole other tree.
        t.warn(f("Skipped folder link {name}", &[("name", &e.name)]));
        t.file_done();
        return Ok(());
    }
    if e.is_dir {
        if !dst.exists(target) {
            dst.mkdir(target)?;
        }
        t.file_done();
        for c in src.list(&e.path)? {
            if !paths::is_safe_name(&c.name) {
                t.warn(f("Skipped unsafe name {name}", &[("name", &c.name)]));
                continue;
            }
            let ct = paths::join(target, &c.name);
            check_inside(dst, &ct, target, false)?;
            copy_tree(src, &c, dst, &ct, t, resume)?;
        }
        if e.modified > 0 {
            let _ = dst.set_modified(target, e.modified);
        }
        return Ok(());
    }
    if resume && already_there(e, dst, target) {
        t.add_bytes(e.size);
        t.file_done();
        return Ok(());
    }
    match copy_file(src, e, dst, target, t) {
        Err(err) if err.is_not_found() && e.is_link => t.warn(f("Skipped broken link {name}", &[("name", &e.name)])),
        r => r?,
    }
    t.file_done();
    Ok(())
}

fn delete_tree(v: &dyn Vfs, e: &FileEntry, t: Option<&Task>) -> R<()> {
    if let Some(t) = t {
        t.check()?;
        t.detail(e.name.clone());
    }
    if e.is_dir && !e.is_link {
        for c in v.list(&e.path)? {
            delete_tree(v, &c, t)?;
        }
    }
    v.delete(&e.path, e.is_dir && !e.is_link)
}

fn uses_of(items: &[FileEntry], more: &[&str]) -> HashSet<String> {
    items.iter().map(|e| e.vfs.clone()).chain(more.iter().map(|s| s.to_string())).collect()
}

/// Copies or moves [items] into [dest]. With [resume] (a retry) what already arrived is left as it
/// is and an item a move already took away is left out.
pub fn paste(items: Vec<FileEntry>, dest: Location, mv: bool, conflict: Conflict, resume: bool) -> Arc<Task> {
    let n = items.len() as i64;
    let title = if mv { plural(n, "Moving {n} item", "Moving {n} items", &[]) } else { plural(n, "Copying {n} item", "Copying {n} items", &[]) };
    let mut touched = vec![dest.clone()];
    if mv {
        touched.extend(items.iter().map(|e| e.parent_location()));
    }
    let uses = uses_of(&items, &[&dest.vfs]);
    let (i2, d2) = (items.clone(), dest.clone());
    let retry: Retry = Arc::new(move || paste(i2.clone(), d2.clone(), mv, conflict, true));
    launch(title, touched, uses, true, Some(retry), move |t| {
        let dst = registry::get(&dest.vfs)?;
        for src in &items {
            if src.is_dir && src.vfs == dest.vfs && paths::is_within(&dest.path, &src.path) {
                return Err(FsError::new(if mv { f("Can't move {name} into itself", &[("name", &src.name)]) } else { f("Can't copy {name} into itself", &[("name", &src.name)]) }));
            }
        }
        t.detail(t_("Counting files…"));
        let todo: Vec<&FileEntry> = if resume && mv { items.iter().filter(|e| registry::get(&e.vfs).map(|v| v.exists(&e.path)).unwrap_or(true)).collect() } else { items.iter().collect() };
        for src in &todo {
            t.check()?;
            if mv && src.vfs == dest.vfs {
                t.files_total.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            let (b, f) = measure(&*registry::get(&src.vfs)?, src, t)?;
            t.bytes_total.fetch_add(b, Ordering::Relaxed);
            t.files_total.fetch_add(f, Ordering::Relaxed);
        }
        for src in todo {
            t.check()?;
            let sv = registry::get(&src.vfs)?;
            let mut name = src.name.clone();
            if !paths::is_safe_name(&name) {
                t.warn(f("Skipped unsafe name {name}", &[("name", &src.name)]));
                t.file_done();
                continue;
            }
            let same_folder = src.vfs == dest.vfs && paths::parent(&src.path) == dest.path;
            if same_folder && mv {
                t.file_done();
                continue;
            }
            let mut target = paths::join(&dest.path, &name);
            if src.vfs == dest.vfs && target != src.path && paths::is_within(&src.path, &target) {
                t.warn(f("Skipped {name}: it's inside the item it would replace", &[("name", &src.name)]));
                t.file_done();
                continue;
            }
            if resume && !same_folder && dst.exists(&target) && already_there(src, &*dst, &target) {
                if !src.is_dir {
                    t.add_bytes(src.size);
                    t.file_done();
                    if mv {
                        delete_tree(&*sv, src, None)?;
                    }
                    continue;
                }
                copy_tree(&*sv, src, &*dst, &target, t, true)?;
                if mv {
                    delete_tree(&*sv, src, None)?;
                }
                continue;
            }
            if dst.exists(&target) {
                let policy = if same_folder { Conflict::KeepBoth } else { conflict };
                match policy {
                    Conflict::Skip => {
                        t.warn(f("Skipped {name}", &[("name", &src.name)]));
                        t.file_done();
                        continue;
                    }
                    Conflict::KeepBoth => {
                        name = paths::unique(&dest.path, &name, |p| dst.exists(p));
                        target = paths::join(&dest.path, &name);
                    }
                    Conflict::Replace => {
                        let existing = dst.stat(&target)?;
                        if !(existing.is_dir && src.is_dir) {
                            delete_tree(&*dst, &existing, None)?;
                        }
                    }
                }
            }
            if mv && src.vfs == dest.vfs && !dst.exists(&target) {
                t.detail(src.name.clone());
                match dst.rename(&src.path, &target) {
                    Ok(()) => {
                        t.file_done();
                        continue;
                    }
                    Err(_) => {
                        // Another volume: copy, then delete.
                        let (b, f) = measure(&*sv, src, t)?;
                        t.bytes_total.fetch_add(b, Ordering::Relaxed);
                        t.files_total.fetch_add(f.saturating_sub(1), Ordering::Relaxed);
                    }
                }
            }
            check_inside(&*dst, &target, &dest.path, false)?;
            copy_tree(&*sv, src, &*dst, &target, t, false)?;
            if mv {
                delete_tree(&*sv, src, None)?;
            }
        }
        Ok(())
    })
}

fn t_(s: &'static str) -> String {
    t(s).to_string()
}

// ---------- Delete ----------

pub fn delete(items: Vec<FileEntry>, resume: bool) -> Arc<Task> {
    let n = items.len() as i64;
    let touched: Vec<Location> = items.iter().map(|e| e.parent_location()).collect();
    let uses = uses_of(&items, &[]);
    let i2 = items.clone();
    let retry: Retry = Arc::new(move || delete(i2.clone(), true));
    launch(plural(n, "Deleting {n} item", "Deleting {n} items", &[]), touched, uses, true, Some(retry), move |t| {
        t.files_total.store(items.len() as u64, Ordering::Relaxed);
        for e in &items {
            t.check()?;
            let v = registry::get(&e.vfs)?;
            if resume && !v.exists(&e.path) {
                t.file_done();
                continue;
            }
            delete_tree(&*v, e, Some(t))?;
            t.file_done();
        }
        Ok(())
    })
}

// ---------- Rename several ----------

/// Renames each item in its own folder; when a new name is the current name of another item in the
/// list, everything goes through a temporary name first, so nothing is ever replaced.
pub fn rename_all(renames: Vec<(FileEntry, String)>) -> Arc<Task> {
    let list: Vec<(FileEntry, String)> = renames.into_iter().filter(|(e, n)| *n != e.name).collect();
    let n = list.len() as i64;
    let touched: Vec<Location> = list.iter().map(|(e, _)| e.parent_location()).collect();
    let uses: HashSet<String> = list.iter().map(|(e, _)| e.vfs.clone()).collect();
    launch(plural(n, "Renaming {n} item", "Renaming {n} items", &[]), touched, uses, true, None, move |t| {
        t.files_total.store(list.len() as u64, Ordering::Relaxed);
        let old: HashSet<&String> = list.iter().map(|(e, _)| &e.path).collect();
        let two = list.iter().any(|(e, n)| old.contains(&paths::join(&paths::parent(&e.path), n)));
        let mut stage: Vec<(std::sync::Arc<dyn Vfs>, String, String)> = vec![];
        let r: R<()> = (|| {
            for (e, n) in &list {
                t.check()?;
                t.detail(e.name.clone());
                if !paths::is_safe_name(n) || paths::valid_name(n).is_some() {
                    t.warn(f("Skipped unsafe name {name}", &[("name", n)]));
                    t.file_done();
                    continue;
                }
                let v = registry::get(&e.vfs)?;
                let dir = paths::parent(&e.path);
                let target = paths::join(&dir, n);
                if two || target.eq_ignore_ascii_case(&e.path) {
                    let tmp = paths::join(&dir, &paths::unique(&dir, &format!(".filesctrl-rename-{}-{}", t.id, e.name), |p| v.exists(p)));
                    v.rename(&e.path, &tmp)?;
                    stage.push((v, tmp, target));
                } else {
                    if v.exists(&target) {
                        t.warn(f("Skipped {name}", &[("name", n)]));
                        t.file_done();
                        continue;
                    }
                    v.rename(&e.path, &target)?;
                    t.file_done();
                }
            }
            Ok(())
        })();
        for (v, tmp, target) in stage {
            t.detail(paths::name(&target));
            let kept = || f("{name} was taken in the meantime; the item is now called {temporary}", &[("name", &paths::name(&target)), ("temporary", &paths::name(&tmp))]);
            if v.exists(&target) {
                t.warn(kept());
            } else if v.rename(&tmp, &target).is_err() {
                t.warn(kept());
            }
            t.file_done();
        }
        r
    })
}

// ---------- Archives ----------

fn walk(v: &dyn Vfs, e: &FileEntry, name: &str, t: &Task, sink: &mut dyn archive::ArchiveSink) -> R<()> {
    t.check()?;
    t.detail(e.name.clone());
    if e.is_link && e.is_dir {
        t.warn(f("Skipped folder link {name}", &[("name", &e.name)]));
        t.file_done();
        return Ok(());
    }
    if e.is_dir {
        sink.dir(&format!("{name}/"), e.modified, e.mode)?;
        t.file_done();
        for c in v.list(&e.path)? {
            if !paths::is_safe_name(&c.name) {
                continue;
            }
            walk(v, &c, &format!("{name}/{}", c.name), t, sink)?;
        }
        return Ok(());
    }
    let mut input = match v.open_read(&e.path) {
        Ok(i) => i,
        Err(err) if err.is_not_found() && e.is_link => {
            t.warn(f("Skipped broken link {name}", &[("name", &e.name)]));
            t.file_done();
            return Ok(());
        }
        Err(err) => return Err(err),
    };
    sink.file(name, e.size, e.modified, e.mode, &mut input, &mut |n| {
        t.add_bytes(n);
        t.check().is_ok()
    })?;
    t.file_done();
    Ok(())
}

/// Packs [items] into [dest]/[name] ([name] has the format's extension).
pub fn compress(items: Vec<FileEntry>, dest: Location, name: String, format: archive::Format, password: Option<String>) -> Arc<Task> {
    let password = password.filter(|p| !p.is_empty() && format.passwords());
    let uses = uses_of(&items, &[&dest.vfs]);
    // No retry with a password: it isn't kept after the first try.
    let retry: Option<Retry> = if password.is_none() {
        let (i2, d2, n2) = (items.clone(), dest.clone(), name.clone());
        Some(Arc::new(move || compress(i2.clone(), d2.clone(), n2.clone(), format, None)))
    } else {
        None
    };
    launch(f("Compressing to {name}", &[("name", &name)]), vec![dest.clone()], uses, true, retry, move |t| {
        let dst = registry::get(&dest.vfs)?;
        for e in &items {
            let (b, fl) = measure(&*registry::get(&e.vfs)?, e, t)?;
            t.bytes_total.fetch_add(b, Ordering::Relaxed);
            t.files_total.fetch_add(fl, Ordering::Relaxed);
        }
        let target = paths::join(&dest.path, &paths::unique(&dest.path, &name, |p| dst.exists(p)));
        let out = dst.open_write(&target)?;
        let r: R<()> = (|| {
            let mut sink = archive::writer(format, out, password.as_deref())?;
            for e in &items {
                walk(&*registry::get(&e.vfs)?, e, &e.name, t, &mut *sink)?;
            }
            t.detail(f("Uploading {name}", &[("name", &paths::name(&target))]));
            sink.finish()
        })();
        if r.is_err() {
            let _ = dst.delete(&target, false);
        }
        r
    })
}

/// Extracts [arc] (any archive FilesCtrl reads) into a new folder in [dest] named after it, or for
/// one compressed file ("notes.txt.gz"), the file itself into [dest].
pub fn extract(arc: FileEntry, dest: Location) -> Arc<Task> {
    let arc_id = archive::id_for(&arc.location());
    let uses: HashSet<String> = [arc.vfs.clone(), arc_id.clone(), dest.vfs.clone()].into();
    launch(f("Extracting {name}", &[("name", &arc.name)]), vec![dest.clone()], uses, false, None, move |t| {
        let a = registry::archive_vfs(&arc_id)?;
        let dst = registry::get(&dest.vfs)?;
        t.detail(f("Reading {name}", &[("name", &arc.name)]));
        t.bytes_total.store(a.total_size(), Ordering::Relaxed);
        let single = a.is_single_file();
        let root = if single {
            dest.path.clone()
        } else {
            let r = paths::join(&dest.path, &paths::unique(&dest.path, &a.base_name(), |p| dst.exists(p)));
            dst.mkdir(&r)?;
            r
        };
        let mut made: HashSet<String> = [root.clone()].into();
        let remote = dst.is_remote();
        let d2 = dst.clone();
        let root2 = root.clone();
        let mut guard = plan::ExtractGuard::new(move || if remote { None } else { d2.space(&root2).map(|s| s.free) });
        let mut created: Option<String> = None;
        let r = a.for_each_entry(&mut |e, input| {
            t.check()?;
            t.detail(e.name.clone());
            let rel = e.path.trim_start_matches('/');
            let target = if single { paths::join(&root, &paths::unique(&root, &e.name, |p| dst.exists(p))) } else { paths::join(&root, rel) };
            let dirs = if input.is_none() { target.clone() } else { paths::parent(&target) };
            if !single {
                let mut d = root.clone();
                for part in dirs.strip_prefix(&root).unwrap_or("").split('/').filter(|p| !p.is_empty()) {
                    d = paths::join(&d, part);
                    check_inside(&*dst, &d, &root, false)?;
                    if made.insert(d.clone()) && !dst.exists(&d) {
                        dst.mkdir(&d)?;
                    }
                }
            }
            let Some(input) = input else { return Ok(()) };
            check_inside(&*dst, &target, &root, single)?;
            created = Some(target.clone());
            let mut out = dst.open_write(&target)?;
            let mut stop = false;
            fs::copy_stream(input, &mut out, |n| {
                t.add_bytes(n);
                if guard.wrote(n) {
                    stop = true;
                    return false;
                }
                t.check().is_ok()
            })
            .map_err(|err| if stop { FsError::new(f("{what} failed: no space left", &[("what", &e.name)])) } else { err })?;
            out.finish()?;
            created = None;
            if e.modified > 0 {
                let _ = dst.set_modified(&target, e.modified);
            }
            t.file_done();
            Ok(())
        });
        if r.is_err() {
            if let Some(c) = created {
                let _ = dst.delete(&c, false);
            }
        }
        r?;
        let (unsafe_names, links) = a.skipped();
        if unsafe_names > 0 {
            t.warn(plural(unsafe_names as i64, "Left out {n} entry with an unsafe name", "Left out {n} entries with unsafe names", &[]));
        }
        if links > 0 {
            t.warn(plural(links as i64, "Left out {n} link", "Left out {n} links", &[]));
        }
        Ok(())
    })
}

// ---------- One-way folder sync ----------

fn list_tree(v: &dyn Vfs, root: &str, rel: &str, out: &mut std::collections::HashMap<String, SyncMeta>, on_folder: &mut dyn FnMut(), cancel: &dyn Fn() -> bool) -> R<()> {
    if cancel() {
        return Err(FsError::cancelled());
    }
    on_folder();
    let dir = if rel.is_empty() { root.to_string() } else { paths::join(root, rel) };
    for e in v.list(&dir)? {
        if !paths::is_safe_name(&e.name) || (e.is_dir && e.is_link) {
            continue;
        }
        let r = if rel.is_empty() { e.name.clone() } else { format!("{rel}/{}", e.name) };
        out.insert(r.clone(), SyncMeta { is_dir: e.is_dir, size: e.size, modified: e.modified });
        if e.is_dir {
            list_tree(v, root, &r, out, on_folder, cancel)?;
        }
    }
    Ok(())
}

/// Refuses a sync where one folder is inside the other.
pub fn sync_problem(src: &Location, dst: &Location) -> Option<String> {
    if src.vfs == dst.vfs && (paths::is_within(&dst.path, &src.path) || paths::is_within(&src.path, &dst.path)) {
        return Some(t("One folder is inside the other. Pick a folder outside this one.").into());
    }
    None
}

/// The dry run: what [sync] would do now. [on_folder] is called for every folder read.
pub fn plan_sync(src: &Location, dst: &Location, mirror: bool, on_folder: &mut dyn FnMut(), cancel: &dyn Fn() -> bool) -> R<SyncPlan> {
    if let Some(p) = sync_problem(src, dst) {
        return Err(FsError::new(p));
    }
    let mut from = std::collections::HashMap::new();
    list_tree(&*registry::get(&src.vfs)?, &src.path, "", &mut from, on_folder, cancel)?;
    let dv = registry::get(&dst.vfs)?;
    let mut to = std::collections::HashMap::new();
    if dv.exists(&dst.path) {
        list_tree(&*dv, &dst.path, "", &mut to, on_folder, cancel)?;
    }
    Ok(SyncPlan::of(&from, &to, mirror))
}

/// Makes [dst] match [src] one way. Only deletes the user confirmed in [confirmed] ever run; a
/// changed file is written next to the old one first and only then put in its place.
pub fn sync(src: Location, dst: Location, mirror: bool, confirmed: SyncPlan) -> Arc<Task> {
    let title = f("Syncing {from} to {to}", &[("from", &paths::name(&src.path)), ("to", &paths::name(&dst.path))]);
    let uses: HashSet<String> = [src.vfs.clone(), dst.vfs.clone()].into();
    let (s2, d2, c2) = (src.clone(), dst.clone(), confirmed.clone());
    let retry: Retry = Arc::new(move || sync(s2.clone(), d2.clone(), mirror, c2.clone()));
    launch(title, vec![dst.clone()], uses, true, Some(retry), move |t| {
        t.detail(t_("Counting files…"));
        let p = plan_sync(&src, &dst, mirror, &mut || {}, &|| t.cancel.load(Ordering::SeqCst))?;
        let (deletes, skipped) = p.deletes_allowed_by(&confirmed);
        if !skipped.is_empty() {
            t.warn(f("Not deleted, because they weren't in the dry run you confirmed (or the source now looks empty): {count}. Do a dry run again to check them.", &[("count", &skipped.len())]));
        }
        let from = registry::get(&src.vfs)?;
        let to = registry::get(&dst.vfs)?;
        t.bytes_total.store(p.bytes, Ordering::Relaxed);
        t.files_total.store((deletes.len() + p.create.len() + p.copy.len() + p.update.len()) as u64, Ordering::Relaxed);
        if !mirror {
            for c in &p.conflicts {
                t.warn(f("Left alone {name}: a file on one side and a folder on the other", &[("name", c)]));
            }
        }
        if !to.exists(&dst.path) {
            to.mkdir(&dst.path)?;
        }
        for rel in &deletes {
            t.check()?;
            let target = paths::join(&dst.path, rel);
            check_inside(&*to, &target, &dst.path, false)?;
            t.detail(rel.clone());
            if let Ok(e) = to.stat(&target) {
                delete_tree(&*to, &e, None)?;
            }
            t.file_done();
        }
        for rel in &p.create {
            t.check()?;
            let target = paths::join(&dst.path, rel);
            check_inside(&*to, &target, &dst.path, false)?;
            if !to.exists(&target) {
                to.mkdir(&target)?;
            }
            t.file_done();
        }
        for rel in p.copy.iter().chain(p.update.iter()) {
            t.check()?;
            let source = from.stat(&paths::join(&src.path, rel))?;
            let target = paths::join(&dst.path, rel);
            check_inside(&*to, &target, &dst.path, false)?;
            t.detail(rel.clone());
            if !to.exists(&target) {
                copy_file(&*from, &source, &*to, &target, t)?;
            } else {
                let dir = paths::parent(&target);
                let tmp = paths::join(&dir, &paths::unique(&dir, &format!(".filesctrl-sync-{}", paths::name(&target)), |x| to.exists(x)));
                copy_file(&*from, &source, &*to, &tmp, t)?;
                if let Ok(old) = to.stat(&target) {
                    if let Err(e) = delete_tree(&*to, &old, None) {
                        let _ = to.delete(&tmp, false);
                        return Err(e);
                    }
                }
                to.rename(&tmp, &target).map_err(|_| FsError::new(f("The new {name} couldn't be put in place; it's kept as {temporary}", &[("name", rel), ("temporary", &paths::name(&tmp))])))?;
                let _ = to.set_modified(&target, source.modified);
            }
            t.file_done();
        }
        Ok(())
    })
}

// ---------- Save shared files ("Save to FilesCtrl") ----------

/// Saves what another app handed over into [dest]. Taken names get " (1)", " (2)"…; nothing in the
/// folder is ever replaced.
pub fn save_incoming(items: Vec<Incoming>, dest: Location) -> Arc<Task> {
    let n = items.len() as i64;
    let uses: HashSet<String> = [dest.vfs.clone()].into();
    launch(plural(n, "Saving {n} item", "Saving {n} items", &[]), vec![dest.clone()], uses, true, None, move |t| {
        let dst = registry::get(&dest.vfs)?;
        t.files_total.store(items.len() as u64, Ordering::Relaxed);
        let sizes: Vec<Option<u64>> = items
            .iter()
            .map(|i| match i {
                Incoming::File(p) => std::fs::metadata(p).ok().map(|m| m.len()),
                Incoming::Text(_, s) => Some(s.len() as u64),
            })
            .collect();
        if sizes.iter().all(|s| s.is_some()) {
            t.bytes_total.store(sizes.iter().map(|s| s.unwrap_or(0)).sum(), Ordering::Relaxed);
        }
        let count = items.len();
        for item in items {
            t.check()?;
            let (name, mut input): (String, Box<dyn Read>) = match &item {
                Incoming::File(p) => {
                    let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| t_("Shared file"));
                    match std::fs::File::open(p) {
                        Ok(fh) => (name, Box::new(fh)),
                        Err(e) => {
                            if count == 1 {
                                return Err(FsError::from_io(e, crate::i18n::t("Reading"), &p.to_string_lossy()));
                            }
                            t.warn(f("{what} failed: {error}", &[("what", &name), ("error", &e)]));
                            t.file_done();
                            continue;
                        }
                    }
                }
                Incoming::Text(name, text) => (name.clone(), Box::new(std::io::Cursor::new(text.clone().into_bytes()))),
            };
            t.detail(name.clone());
            if !paths::is_safe_name(&name) {
                t.warn(f("Skipped unsafe name {name}", &[("name", &name)]));
                t.file_done();
                continue;
            }
            let target = paths::join(&dest.path, &paths::unique(&dest.path, &name, |p| dst.exists(p)));
            check_inside(&*dst, &target, &dest.path, false)?;
            if let Err(e) = copy_into(&mut input, &*dst, &target, t) {
                if count == 1 || e.kind == ErrKind::Cancelled {
                    return Err(e);
                }
                t.warn(f("{what} failed: {error}", &[("what", &name), ("error", &e)]));
            }
            t.file_done();
        }
        Ok(())
    })
}

// ---------- Properties ----------

/// A folder's size and item count, added up (Properties' "Calculate size").
pub fn folder_size(e: &FileEntry, cancel: &AtomicBool) -> R<(u64, u64)> {
    fn go(v: &dyn Vfs, e: &FileEntry, cancel: &AtomicBool) -> R<(u64, u64)> {
        if cancel.load(Ordering::SeqCst) {
            return Err(FsError::cancelled());
        }
        if !e.is_dir || e.is_link {
            return Ok((e.size, 1));
        }
        let mut b = 0;
        let mut n = 0;
        for c in v.list(&e.path)? {
            let (x, y) = go(v, &c, cancel)?;
            b += x;
            n += y;
        }
        Ok((b, n))
    }
    let v = registry::get(&e.vfs)?;
    let (b, n) = go(&*v, e, cancel)?;
    Ok((b, n.saturating_sub(1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(t: &Arc<Task>) -> TaskView {
        for _ in 0..200 {
            let v = t.view();
            if v.state != State::Running {
                return v;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("task didn't finish");
    }

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("fc-ops-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn copy_move_delete_rename() {
        let d = tmp("cmd");
        let a = d.join("a");
        std::fs::create_dir_all(a.join("sub")).unwrap();
        std::fs::write(a.join("sub/x.txt"), b"hello").unwrap();
        std::fs::write(d.join("y.txt"), b"y").unwrap();
        let b = d.join("b");
        std::fs::create_dir(&b).unwrap();
        let lv = fs::local::LocalVfs;
        let ea = lv.stat(&a.to_string_lossy()).unwrap();
        let ey = lv.stat(&d.join("y.txt").to_string_lossy()).unwrap();
        let v = wait(&paste(vec![ea.clone(), ey.clone()], Location::local(b.to_string_lossy().to_string()), false, Conflict::KeepBoth, false));
        assert_eq!(v.state, State::Done, "{v:?}");
        assert_eq!(std::fs::read(b.join("a/sub/x.txt")).unwrap(), b"hello");
        // Again: keep both.
        let v = wait(&paste(vec![ey.clone()], Location::local(b.to_string_lossy().to_string()), false, Conflict::KeepBoth, false));
        assert_eq!(v.state, State::Done);
        assert!(b.join("y (1).txt").exists());
        // Into itself is refused.
        let v = wait(&paste(vec![ea.clone()], Location::local(a.join("sub").to_string_lossy().to_string()), true, Conflict::KeepBoth, false));
        assert_eq!(v.state, State::Failed);
        // Move.
        let v = wait(&paste(vec![ey], Location::local(a.to_string_lossy().to_string()), true, Conflict::Replace, false));
        assert_eq!(v.state, State::Done);
        assert!(a.join("y.txt").exists() && !d.join("y.txt").exists());
        // Swap two names through the two-step rename.
        let e1 = lv.stat(&b.join("y.txt").to_string_lossy()).unwrap();
        let e2 = lv.stat(&b.join("y (1).txt").to_string_lossy()).unwrap();
        std::fs::write(b.join("y.txt"), b"one").unwrap();
        let v = wait(&rename_all(vec![(e1, "y (1).txt".into()), (e2, "y.txt".into())]));
        assert_eq!(v.state, State::Done, "{v:?}");
        assert_eq!(std::fs::read(b.join("y (1).txt")).unwrap(), b"one");
        let v = wait(&delete(vec![lv.stat(&b.to_string_lossy()).unwrap()], false));
        assert_eq!(v.state, State::Done);
        assert!(!b.exists());
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn saves_shared_items() {
        let d = tmp("save");
        let src = d.join("in.txt");
        std::fs::write(&src, b"shared").unwrap();
        std::fs::write(d.join("in.txt.keep"), b"").unwrap();
        let out = d.join("out");
        std::fs::create_dir(&out).unwrap();
        std::fs::write(out.join("in.txt"), b"old").unwrap();
        let v = wait(&save_incoming(vec![Incoming::File(src), Incoming::Text("note.txt".into(), "hi".into())], Location::local(out.to_string_lossy().to_string())));
        assert_eq!(v.state, State::Done, "{v:?}");
        assert_eq!(std::fs::read(out.join("in.txt")).unwrap(), b"old");
        assert_eq!(std::fs::read(out.join("in (1).txt")).unwrap(), b"shared");
        assert_eq!(std::fs::read(out.join("note.txt")).unwrap(), b"hi");
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn sync_one_way() {
        let d = tmp("sync");
        let (s, o) = (d.join("s"), d.join("o"));
        std::fs::create_dir_all(s.join("k")).unwrap();
        std::fs::create_dir_all(&o).unwrap();
        std::fs::write(s.join("k/a"), b"aaa").unwrap();
        std::fs::write(o.join("old"), b"x").unwrap();
        let (ls, lo) = (Location::local(s.to_string_lossy().to_string()), Location::local(o.to_string_lossy().to_string()));
        let p = plan_sync(&ls, &lo, true, &mut || {}, &|| false).unwrap();
        assert_eq!(p.delete, vec!["old".to_string()]);
        let v = wait(&sync(ls.clone(), lo.clone(), true, p));
        assert_eq!(v.state, State::Done, "{v:?}");
        assert!(o.join("k/a").exists() && !o.join("old").exists());
        assert!(sync_problem(&ls, &Location::local(s.join("k").to_string_lossy().to_string())).is_some());
        std::fs::remove_dir_all(&d).ok();
    }
}
