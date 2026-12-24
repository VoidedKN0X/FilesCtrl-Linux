// SPDX-License-Identifier: GPL-3.0-only
//! Home screen shortcuts (Shortcuts.kt). Phosh's app grid shows the desktop entries in
//! ~/.local/share/applications, so "Add to home screen" writes one that opens the folder in
//! FilesCtrl, and "Bookmarks on the app icon" adds the first four bookmarks as actions of FilesCtrl's
//! own entry (long-press its icon).

use crate::fs::Location;
use crate::i18n::t;

fn apps_dir() -> std::path::PathBuf {
    gtk::glib::user_data_dir().join("applications")
}

fn quote(s: &str) -> String {
    // Desktop entry Exec quoting: double quotes, with \ " ` $ escaped (and % doubled).
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '`' | '$' | '\\' => {
                out.push_str("\\\\");
                out.push(c);
            }
            '%' => out.push_str("%%"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

fn exe() -> String {
    crate::data::defaults::stable_exe()
}

fn clean_name(s: &str) -> String {
    s.chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }).collect()
}

/// Folders inside vaults can't be pinned (their names are secret), nor places inside archives.
pub fn can_pin(loc: &Location) -> bool {
    !loc.is_vault() && !loc.vfs.starts_with(crate::fs::crypto::PREFIX)
}

/// Writes a desktop entry for [loc] named [name]. False when it couldn't be written.
pub fn pin(name: &str, loc: &Location) -> bool {
    if !can_pin(loc) {
        return false;
    }
    use sha2::Digest;
    let h = sha2::Sha256::digest(loc.key().as_bytes());
    let tag: String = h.iter().take(6).map(|b| format!("{b:02x}")).collect();
    let icon = if loc.is_remote() { "folder-remote" } else { "folder" };
    let text = format!(
        "[Desktop Entry]\nType=Application\nName={}\nComment={}\nExec={} --open {}\nIcon={icon}\nTerminal=false\nNoDisplay=false\nCategories=Utility;\nX-FilesCtrl-Shortcut=true\nX-Purism-FormFactor=Workstation;Mobile;\n",
        clean_name(name),
        t("Open in FilesCtrl"),
        quote(&exe()),
        quote(&loc.key())
    );
    let dir = apps_dir();
    let _ = std::fs::create_dir_all(&dir);
    std::fs::write(dir.join(format!("{}.shortcut-{tag}.desktop", crate::app_id())), text).is_ok()
}

/// "Forgot PIN?": every folder shortcut and the bookmarks on the app icon go.
pub fn forget_all() {
    let start = format!("{}.shortcut-", crate::app_id());
    for e in std::fs::read_dir(apps_dir()).into_iter().flatten().flatten() {
        if e.file_name().to_str().is_some_and(|n| n.starts_with(&start) && n.ends_with(".desktop")) {
            let _ = std::fs::remove_file(e.path());
        }
    }
    write_actions(vec![]);
}

const MARK: &str = "X-FilesCtrl-Bookmark-Actions";

/// Rewrites the bookmark actions of FilesCtrl's own desktop entry in ~/.local/share/applications
/// (only when it is installed there).
pub fn bookmarks_changed() {
    if crate::data::bookmarks::unreadable() {
        // Not known now which there are: the ones in the app grid stay.
        return;
    }
    let on = crate::data::settings::load().launcher_bookmarks;
    write_actions(if on { crate::data::bookmarks::all().into_iter().filter(|b| b.location().is_some_and(|l| can_pin(&l))).take(4).collect() } else { vec![] });
}

fn write_actions(marks: Vec<crate::data::bookmarks::Bookmark>) {
    let path = apps_dir().join(format!("{}.desktop", crate::app_id()));
    let Ok(text) = std::fs::read_to_string(&path) else { return };
    // Drop the old bookmark actions.
    let mut out = String::new();
    let mut skip = false;
    let mut actions: Vec<String> = vec![];
    for line in text.lines() {
        if line.starts_with('[') {
            skip = line.starts_with("[Desktop Action bookmark");
        }
        if skip || line.starts_with(MARK) {
            continue;
        }
        if let Some(a) = line.strip_prefix("Actions=") {
            actions = a.split(';').filter(|x| !x.is_empty() && !x.starts_with("bookmark")).map(String::from).collect();
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    let ids: Vec<String> = (0..marks.len()).map(|i| format!("bookmark{i}")).collect();
    let all: Vec<String> = actions.iter().cloned().chain(ids.iter().cloned()).collect();
    // Actions= goes back into the main group, before the first action group.
    let mut main = String::new();
    let mut rest = String::new();
    let mut in_main = true;
    for line in out.lines() {
        if line.starts_with("[Desktop Action") {
            in_main = false;
        }
        let target = if in_main { &mut main } else { &mut rest };
        target.push_str(line);
        target.push('\n');
    }
    let mut result = main.trim_end().to_string();
    result.push('\n');
    if !all.is_empty() {
        result.push_str(&format!("Actions={};\n", all.join(";")));
    }
    result.push_str(&format!("{MARK}=true\n"));
    if !rest.is_empty() {
        result.push('\n');
        result.push_str(rest.trim_end());
        result.push('\n');
    }
    for (i, b) in marks.iter().enumerate() {
        result.push_str(&format!("\n[Desktop Action bookmark{i}]\nName={}\nExec={} --open {}\n", clean_name(&b.name), quote(&exe()), quote(&b.loc)));
    }
    if result != text {
        let _ = std::fs::write(&path, result);
    }
}
