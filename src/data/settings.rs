// SPDX-License-Identifier: GPL-3.0-only
//! FilesCtrl's settings (Settings.kt, LockSettings.kt), in ~/.config/filesctrl/settings.json. The two
//! that say where you have been (the open tabs and the last "Save to" folder) are sealed with the
//! data key ([crate::data::sealed]); the switches and choices are plain values.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

use crate::intact::{self, State};
use crate::data::paths;

/// Seconds away before the app lock asks again; -1 = only when the app restarts.
pub const LOCK_TIMEOUTS: [i64; 6] = [0, 60, 300, 900, 3600, -1];
/// Seconds in the background before unlocked vaults lock (0 = as soon as you leave).
pub const VAULT_TIMEOUTS: [i64; 5] = [0, 60, 300, 900, 3600];
pub const SORTS: [&str; 4] = ["Name", "Size", "Modified", "Type"];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// System, Light, Dark or Black.
    pub theme: String,
    /// "Colour from wallpaper" (on by default since Ctrl Island): the tones come from the phone's
    /// accent colour instead of FilesCtrl's sky blue. A new key, so the old switch (off by default
    /// before) doesn't carry over, as on Android.
    pub wallpaper_colour: bool,
    pub reduce_transparency: bool,
    pub show_hidden: bool,
    pub folders_first: bool,
    /// Name, Size, Modified or Type.
    pub sort_by: String,
    pub sort_descending: bool,
    pub grid: bool,
    pub confirm_delete: bool,
    /// Image previews read over the network.
    pub network_thumbnails: bool,
    /// Pictures, PDFs and audio open in FilesCtrl's own viewers.
    pub built_in_viewer: bool,
    pub dual_pane: bool,
    /// The first bookmarks as actions of FilesCtrl's app-grid entry.
    pub launcher_bookmarks: bool,
    /// Saved servers as bookmarks in other apps' file choosers.
    pub servers_in_other_apps: bool,
    pub vault_lock_seconds: i64,
    pub lock_timeout: i64,
    /// Kept for settings files from Android (Linux has no such switches; see the README).
    pub hide_screenshots: bool,
    pub hide_recents: bool,
    /// The open tabs of both panes (sealed).
    pub tabs: String,
    /// Where "Save to…" saved last time, a location key (sealed).
    pub last_save_to: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme: "system".into(),
            wallpaper_colour: true,
            reduce_transparency: false,
            show_hidden: false,
            folders_first: true,
            sort_by: "Name".into(),
            sort_descending: false,
            grid: false,
            confirm_delete: true,
            network_thumbnails: true,
            built_in_viewer: true,
            dual_pane: true,
            launcher_bookmarks: true,
            servers_in_other_apps: false,
            vault_lock_seconds: 300,
            lock_timeout: 0,
            hide_screenshots: false,
            hide_recents: false,
            tabs: String::new(),
            last_save_to: String::new(),
        }
    }
}

static CACHE: Mutex<Option<Settings>> = Mutex::new(None);

pub fn path() -> std::path::PathBuf {
    paths::config_dir().join("settings.json")
}

fn clean(mut s: Settings) -> Settings {
    if !LOCK_TIMEOUTS.contains(&s.lock_timeout) {
        s.lock_timeout = 0;
    }
    if !VAULT_TIMEOUTS.contains(&s.vault_lock_seconds) {
        s.vault_lock_seconds = 300;
    }
    if !SORTS.contains(&s.sort_by.as_str()) {
        s.sort_by = "Name".into();
    }
    if !["system", "light", "dark", "black"].contains(&s.theme.as_str()) {
        s.theme = "system".into();
    }
    s
}

/// What can't be read is as it was at first, and what might have been turned off for your privacy stays off. A copy of the file as it
/// was is kept (intact.rs).
fn read_file() -> Settings {
    let (mut s, state) = intact::load_checked::<Settings>(&path());
    if state.suspect() {
        s.servers_in_other_apps = false;
        s.launcher_bookmarks = false;
    }
    if state == State::Damaged {
        crate::saved::json(&s, |b| intact::write(&path(), b));
    }
    s
}

pub fn load() -> Settings {
    let mut c = CACHE.lock().unwrap();
    if let Some(s) = c.as_ref() {
        return s.clone();
    }
    let s: Settings = read_file();
    let s = clean(s);
    *c = Some(s.clone());
    s
}

/// Saves a change; returns the settings after it. A failure is said (saved.rs).
pub fn update(f: impl FnOnce(&mut Settings)) -> Settings {
    change(f).0
}

/// As [update], and whether it was saved.
pub fn change(f: impl FnOnce(&mut Settings)) -> (Settings, bool) {
    let s = {
        let mut c = CACHE.lock().unwrap();
        let mut s = c.clone().unwrap_or_else(|| {
            drop(c.take());
            read_file()
        });
        f(&mut s);
        let s = clean(s);
        *c = Some(s.clone());
        s
    };
    let ok = crate::saved::json(&s, |b| intact::write(&path(), b));
    crate::events::send(crate::events::Event::Settings);
    (s, ok)
}

/// Back to the defaults ("Forgot PIN?" keeps the settings; this is for tests).
#[allow(dead_code)]
pub fn reset() {
    update(|s| *s = Settings::default());
}

/// The keyring didn't answer when the open tabs were wanted.
static TABS_UNREAD: AtomicBool = AtomicBool::new(false);

/// The open tabs (unsealed); "" when there are none or they can't be opened.
pub fn tabs() -> String {
    let tabs = crate::data::sealed::open(&load().tabs);
    TABS_UNREAD.store(tabs.is_none() && crate::data::sealed::silent(), Ordering::SeqCst);
    tabs.unwrap_or_default()
}
pub fn set_tabs(v: &str) {
    // (Tabs that couldn't be read at the start stay for the next time.)
    if let Some(sealed) = crate::data::sealed::seal(v, &load().tabs).filter(|_| !TABS_UNREAD.load(Ordering::SeqCst)) {
        update(|s| s.tabs = sealed);
    }
}
/// What is still ordinary text in the file is sealed (the data key is there). False: that couldn't be written.
pub fn seal_ordinary() -> bool {
    use crate::data::sealed::{ordinary, seal};
    let left = || {
        let s = read_file();
        ordinary(&s.tabs) || ordinary(&s.last_save_to)
    };
    if left() {
        // (In one step: tabs that are saved meanwhile are never replaced by older ones.)
        update(|s| {
            for x in [&mut s.tabs, &mut s.last_save_to] {
                if ordinary(x) && let Some(sealed) = seal(x, x) {
                    *x = sealed;
                }
            }
        });
        return !left();
    }
    true
}
pub fn last_save_to() -> String {
    crate::data::sealed::open(&load().last_save_to).unwrap_or_default()
}
pub fn set_last_save_to(v: &str) {
    if let Some(sealed) = crate::data::sealed::seal(v, &load().last_save_to) {
        update(|s| s.last_save_to = sealed);
    }
}
