// SPDX-License-Identifier: GPL-3.0-only
//! Bookmarks (Settings.kt's Bookmarks): sealed at rest like the saved servers. A sealed list that
//! can't be opened is shown as such and never written over.

use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::intact::{self, State};
use crate::data::{paths, sealed};
use crate::fs::Location;
use crate::i18n::t;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bookmark {
    pub name: String,
    /// A location key ("vfs|path").
    pub loc: String,
}

impl Bookmark {
    pub fn location(&self) -> Option<Location> {
        Location::from_key(&self.loc)
    }
}

#[derive(Default)]
struct Store {
    list: Vec<Bookmark>,
    loaded: bool,
    unreadable: bool,
}

static STORE: Mutex<Store> = Mutex::new(Store { list: vec![], loaded: false, unreadable: false });

pub fn path() -> std::path::PathBuf {
    paths::files_dir().join("bookmarks.json")
}

fn ensure(s: &mut Store) {
    if s.loaded {
        return;
    }
    s.loaded = true;
    let text = match intact::bytes(&path()) {
        Ok(Some(b)) => String::from_utf8_lossy(&b).into_owned(),
        Ok(None) => return,
        Err(_) => {
            s.unreadable = true;
            return;
        }
    };
    match sealed::open(text.trim()) {
        Some(plain) => {
            // What can't be read costs only itself, and a copy of the whole file is kept.
            let (d, state) = intact::parse::<Vec<Bookmark>>(&path(), plain.as_bytes());
            s.list = d;
            s.unreadable = state == State::Untouchable;
        }
        None => s.unreadable = true,
    }
}

fn persist(s: &Store) -> Result<(), String> {
    if s.unreadable {
        return Err(t("Your bookmarks can't be opened right now. Go to Places and tap Try again first.").into());
    }
    let json = serde_json::to_string(&s.list).unwrap_or_default();
    let old = std::fs::read_to_string(path()).unwrap_or_default();
    let Some(text) = sealed::seal(&json, &old) else { return Err(t("This phone's keyring isn't answering, so this can't be saved now. Try again in a moment.").into()) };
    intact::write(&path(), text.as_bytes()).map_err(|_| t("This couldn't be saved. Is this phone's storage full?").to_string())
}

/// The file is sealed when it's still ordinary text (the data key is there). False: that couldn't be written.
pub fn seal_ordinary() -> bool {
    let mut s = STORE.lock().unwrap();
    if !std::fs::read_to_string(path()).is_ok_and(|t| sealed::ordinary(&t)) {
        return true;
    }
    ensure(&mut s);
    s.unreadable || persist(&s).is_ok()
}

fn changed() {
    crate::events::send(crate::events::Event::Bookmarks);
    crate::data::shortcuts::bookmarks_changed();
}

pub fn all() -> Vec<Bookmark> {
    let mut s = STORE.lock().unwrap();
    ensure(&mut s);
    s.list.clone()
}

pub fn unreadable() -> bool {
    let mut s = STORE.lock().unwrap();
    ensure(&mut s);
    s.unreadable
}

pub fn contains(loc: &Location) -> bool {
    let key = loc.key();
    all().iter().any(|b| b.loc == key)
}

pub fn add(name: &str, loc: &Location) -> Result<(), String> {
    {
        let mut s = STORE.lock().unwrap();
        ensure(&mut s);
        let key = loc.key();
        if s.list.iter().any(|b| b.loc == key) {
            return Ok(());
        }
        s.list.push(Bookmark { name: name.to_string(), loc: key });
        if let Err(e) = persist(&s) {
            s.list.pop();
            return Err(e);
        }
    }
    changed();
    Ok(())
}

/// Err: it is still there.
pub fn remove(loc: &Location) -> Result<(), String> {
    {
        let mut s = STORE.lock().unwrap();
        ensure(&mut s);
        let key = loc.key();
        let before = s.list.clone();
        s.list.retain(|b| b.loc != key);
        if let Err(e) = persist(&s) {
            s.list = before;
            return Err(e);
        }
    }
    changed();
    Ok(())
}

/// Bookmarks on a server that was removed go with it.
pub fn remove_server(id: &str) {
    {
        let mut s = STORE.lock().unwrap();
        ensure(&mut s);
        let prefix = format!("net:{id}|");
        let before = s.list.len();
        s.list.retain(|b| !b.loc.starts_with(&prefix));
        if s.list.len() == before {
            return;
        }
        crate::saved::tell(persist(&s));
    }
    changed();
}

pub fn retry() {
    let mut s = STORE.lock().unwrap();
    s.loaded = false;
    s.unreadable = false;
    s.list.clear();
    ensure(&mut s);
    drop(s);
    changed();
}

/// False: what is there couldn't be set aside, and nothing has changed.
pub fn start_empty() -> bool {
    let mut s = STORE.lock().unwrap();
    ensure(&mut s);
    // (What can be opened stays.)
    if !s.unreadable {
        return true;
    }
    if !super::servers::set_aside(&path()) {
        return false;
    }
    s.list.clear();
    s.unreadable = false;
    s.loaded = true;
    drop(s);
    changed();
    true
}
