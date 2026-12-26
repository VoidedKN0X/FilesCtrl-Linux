// SPDX-License-Identifier: GPL-3.0-only
//! FilesCtrl's settings as a JSON file you keep (SettingsBackup.kt), the same format as the Android
//! app's: the switches and choices, and when asked the saved servers and bookmarks. Never in the
//! file: passwords, private keys, the app PIN, vault passwords, or the host keys and certificates
//! you confirmed. Privacy settings only get stricter when restoring.

use serde_json::{Value, json};

use crate::data::servers::{self, NetServer};
use crate::data::settings::{self, LOCK_TIMEOUTS};
use crate::data::{bookmarks, lock};
use crate::fs::{Location, local, registry};

pub const FORMAT: &str = "filesctrl-settings";
pub const VERSION: i64 = 1;
pub const MAX_BYTES: usize = 512 * 1024;

#[derive(Debug, PartialEq)]
pub enum BackupError {
    NotValid,
    TooNew,
}

/// What a parsed file holds, for the "what will be replaced" question.
pub struct Contents {
    pub json: Value,
    pub created_at: String,
    pub servers: Vec<NetServer>,
    pub bookmarks: Vec<(String, String)>,
    #[allow(dead_code)]
    pub has_settings: bool,
}

fn theme_name(t: &str) -> &'static str {
    match t {
        "light" => "Light",
        "dark" => "Dark",
        "black" => "Black",
        _ => "System",
    }
}

pub fn export(include_places: bool, now: &str) -> String {
    let s = settings::load();
    let mut o = json!({
        "format": FORMAT, "version": VERSION, "appVersion": env!("CARGO_PKG_VERSION"), "createdAt": now,
        "settings": {
            "theme": theme_name(&s.theme), "dynamicColor": s.wallpaper_colour, "showHidden": s.show_hidden,
            "foldersFirst": s.folders_first, "sortBy": s.sort_by, "sortDescending": s.sort_descending,
            "grid": s.grid, "confirmDelete": s.confirm_delete, "networkThumbnails": s.network_thumbnails,
            "builtInViewer": s.built_in_viewer, "dualPane": s.dual_pane, "launcherBookmarks": s.launcher_bookmarks,
            "vaultLockSeconds": s.vault_lock_seconds, "lockTimeoutSeconds": s.lock_timeout,
            "hideScreenshots": s.hide_screenshots, "hideRecents": s.hide_recents,
            "reduceTransparency": s.reduce_transparency, "serversInOtherApps": s.servers_in_other_apps,
        }
    });
    if include_places {
        o["servers"] = Value::Array(servers::all_plain().iter().map(|x| serde_json::to_value(x.cleaned()).unwrap_or(Value::Null)).collect());
        o["bookmarks"] = Value::Array(bookmarks::all().iter().map(|b| json!({"name": b.name, "loc": b.loc})).collect());
    }
    serde_json::to_string_pretty(&o).unwrap_or_default()
}

pub fn parse(text: &str) -> Result<Contents, BackupError> {
    let o: Value = serde_json::from_str(text).map_err(|_| BackupError::NotValid)?;
    if o.get("format").and_then(|v| v.as_str()) != Some(FORMAT) {
        return Err(BackupError::NotValid);
    }
    if o.get("version").and_then(|v| v.as_i64()).unwrap_or(0) > VERSION {
        return Err(BackupError::TooNew);
    }
    let servers = o.get("servers").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| serde_json::from_value::<NetServer>(x.clone()).ok()).map(|s| s.cleaned()).collect()).unwrap_or_default();
    let bookmarks = o
        .get("bookmarks")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| Some((x.get("name")?.as_str().unwrap_or("").to_string(), x.get("loc")?.as_str()?.to_string()))).filter(|(_, l)| !l.trim().is_empty()).collect())
        .unwrap_or_default();
    Ok(Contents {
        created_at: o.get("createdAt").and_then(|v| v.as_str()).unwrap_or("").chars().take(10).collect(),
        has_settings: o.get("settings").map(|v| v.is_object()).unwrap_or(false),
        servers,
        bookmarks,
        json: o,
    })
}

/// True when [new] locks again at least as soon as [cur] (-1 = only when the app restarts).
pub fn stricter_timeout(new: i64, cur: i64) -> bool {
    if new < -1 {
        return false;
    }
    if cur == -1 {
        return new != -1;
    }
    if new == -1 {
        return false;
    }
    new < cur
}

/// False: they couldn't be saved.
fn apply_settings(o: &Value) -> bool {
    let b = |k: &str| o.get(k).and_then(|v| v.as_bool());
    let i = |k: &str| o.get(k).and_then(|v| v.as_i64());
    let st = |k: &str| o.get(k).and_then(|v| v.as_str()).map(String::from);
    let theme = st("theme").and_then(|n| match n.as_str() {
        "System" => Some("system"),
        "Light" => Some("light"),
        "Dark" => Some("dark"),
        "Black" => Some("black"),
        _ => None,
    });
    let cur = settings::load();
    let ok = settings::change(|s| {
        if let Some(t) = theme {
            s.theme = t.into();
        }
        if let Some(v) = b("dynamicColor") {
            s.wallpaper_colour = v;
        }
        if let Some(v) = b("showHidden") {
            s.show_hidden = v;
        }
        if let Some(v) = b("foldersFirst") {
            s.folders_first = v;
        }
        if let Some(v) = st("sortBy").filter(|v| settings::SORTS.contains(&v.as_str())) {
            s.sort_by = v;
        }
        if let Some(v) = b("sortDescending") {
            s.sort_descending = v;
        }
        if let Some(v) = b("grid") {
            s.grid = v;
        }
        if let Some(v) = b("confirmDelete") {
            s.confirm_delete = v;
        }
        if let Some(v) = b("networkThumbnails") {
            s.network_thumbnails = v;
        }
        if let Some(v) = b("builtInViewer") {
            s.built_in_viewer = v;
        }
        if let Some(v) = b("dualPane") {
            s.dual_pane = v;
        }
        if let Some(v) = b("launcherBookmarks") {
            s.launcher_bookmarks = v;
        }
        if let Some(v) = b("reduceTransparency") {
            s.reduce_transparency = v;
        }
        if let Some(v) = b("serversInOtherApps") {
            s.servers_in_other_apps = v;
        }
        if let Some(v) = i("vaultLockSeconds") {
            if v >= 0 && v < cur.vault_lock_seconds && settings::VAULT_TIMEOUTS.contains(&v) {
                s.vault_lock_seconds = v;
            }
        }
        if let Some(v) = i("lockTimeoutSeconds") {
            if LOCK_TIMEOUTS.contains(&v) && stricter_timeout(v, cur.lock_timeout) {
                s.lock_timeout = v;
            }
        }
        if b("hideScreenshots") == Some(true) {
            s.hide_screenshots = true;
        }
        if b("hideRecents") == Some(true) {
            s.hide_recents = true;
        }
    });
    let _ = lock::enabled();
    ok.1
}

/// What [restore] did: servers added, servers already here, bookmarks added.
pub struct Restored {
    pub servers_added: usize,
    pub servers_kept: usize,
    pub bookmarks_added: usize,
    pub problems: Vec<String>,
}

/// Applies [c]: settings replaced (privacy only stricter, the app lock never turned on or off);
/// servers added when not here yet, without secrets or trusted keys; bookmarks added for places
/// that exist here. Nothing already here is removed. Off the main thread.
pub fn restore(c: &Contents) -> Restored {
    let mut problems = vec![];
    if c.json.get("settings").filter(|v| v.is_object()).is_some_and(|s| !apply_settings(s)) {
        problems.push(crate::i18n::t("This couldn't be saved. Is this phone's storage full?").to_string());
    }
    let mut ids = std::collections::HashMap::new();
    let (mut added, mut kept) = (0, 0);
    let here = servers::all_plain();
    for s in &c.servers {
        if let Some(same) = here.iter().find(|x| x.same_as(s)) {
            ids.insert(s.id.clone(), same.id.clone());
            kept += 1;
            continue;
        }
        let id = if servers::get_plain(&s.id).is_none() && !s.id.is_empty() { s.id.clone() } else { servers::new_id() };
        let jump = if s.jump_id.is_empty() { String::new() } else { ids.get(&s.jump_id).cloned().or_else(|| servers::get_plain(&s.jump_id).map(|_| s.jump_id.clone())).unwrap_or_default() };
        let n = NetServer { id: id.clone(), jump_id: jump, ..s.clone() };
        match servers::save(&n) {
            Ok(()) => {
                ids.insert(s.id.clone(), id);
                added += 1;
            }
            Err(e) => problems.push(e),
        }
    }
    let mut marks = 0;
    for (name, key) in &c.bookmarks {
        let Some(loc) = Location::from_key(key) else { continue };
        let mapped = if let Some(old) = loc.server_id() {
            let Some(here) = ids.get(old) else { continue };
            Location::new(registry::net_id(here), loc.path.clone())
        } else if loc.vfs == local::ID {
            loc
        } else {
            continue;
        };
        if bookmarks::contains(&mapped) {
            continue;
        }
        let name = if name.trim().is_empty() { mapped.name() } else { name.clone() };
        match bookmarks::add(&name, &mapped) {
            Ok(()) => marks += 1,
            Err(e) => problems.push(e),
        }
    }
    Restored { servers_added: added, servers_kept: kept, bookmarks_added: marks, problems }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeouts_only_stricter() {
        assert!(stricter_timeout(0, 300));
        assert!(!stricter_timeout(900, 300));
        assert!(stricter_timeout(60, -1));
        assert!(!stricter_timeout(-1, 60));
    }

    #[test]
    fn parses_android_files() {
        let text = r#"{"format":"filesctrl-settings","version":1,"createdAt":"2026-12-01T10:00","settings":{"theme":"Dark"},
          "servers":[{"id":"ab12cd34","type":"SMB","host":"nas","password":"x","hostKey":"k"}],"bookmarks":[{"name":"M","loc":"local|/x"}]}"#;
        let c = parse(text).unwrap();
        assert_eq!(c.created_at, "2026-12-01");
        assert_eq!(c.servers.len(), 1);
        assert!(c.servers[0].password.is_empty() && c.servers[0].host_key.is_empty());
        assert_eq!(c.bookmarks.len(), 1);
        assert_eq!(parse(r#"{"format":"filesctrl-settings","version":9}"#).err(), Some(BackupError::TooNew));
        assert_eq!(parse("{}").err(), Some(BackupError::NotValid));
    }
}
