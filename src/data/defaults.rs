// SPDX-License-Identifier: GPL-3.0-only
//! FilesCtrl as the phone's file manager: the default app for folders (inode/directory) in the
//! user's mimeapps.list, as GNOME Settings sets it, and the D-Bus service that starts FilesCtrl when
//! another app asks the file manager to show something (org.freedesktop.FileManager1).

use gtk::gio;
use gtk::prelude::*;

const TYPE: &str = "inode/directory";

fn desktop_id() -> String {
    format!("{}.desktop", crate::app_id())
}

/// An installed app by its desktop entry id.
pub fn app(id: &str) -> Option<gio::AppInfo> {
    gio::AppInfo::all().into_iter().find(|a| a.id().is_some_and(|x| x == id))
}

/// Whether FilesCtrl opens folders by default now.
pub fn is_default() -> bool {
    let id = desktop_id();
    gio::AppInfo::default_for_type(TYPE, false).and_then(|a| a.id()).is_some_and(|x| x == id)
}

/// The app that opens folders now (its name), if any.
pub fn current_name() -> Option<String> {
    gio::AppInfo::default_for_type(TYPE, false).map(|a| a.display_name().to_string())
}

/// Makes FilesCtrl the default file manager. False when its .desktop entry isn't installed.
pub fn make_default() -> bool {
    let Some(me) = app(&desktop_id()) else { return false };
    let ok = me.set_as_default_for_type(TYPE).is_ok();
    if ok {
        write_dbus_service();
    }
    ok
}

/// ~/.local/share/dbus-1/services/org.freedesktop.FileManager1.service, so the session bus starts
/// FilesCtrl for "Show in folder" when it isn't running.
fn write_dbus_service() {
    if crate::test_mode() {
        return;
    }
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|_| "filesctrl".into());
    let dir = gtk::glib::user_data_dir().join("dbus-1/services");
    let _ = std::fs::create_dir_all(&dir);
    let text = format!("[D-BUS Service]\nName=org.freedesktop.FileManager1\nExec={exe} --gapplication-service\n");
    let _ = std::fs::write(dir.join("org.freedesktop.FileManager1.service"), text);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With the desktop entry in a test data folder, FilesCtrl becomes the default file manager in
    /// a test config folder (FILESCTRL_TEST_MIME=1 runs, which keep their environment to themselves).
    #[test]
    fn becomes_default() {
        if std::env::var("FILESCTRL_TEST_MIME").is_err() {
            return;
        }
        let d = std::env::temp_dir().join(format!("fc-mime-{}", std::process::id()));
        let apps = d.join("data/applications");
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::create_dir_all(d.join("config")).unwrap();
        let entry = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/data/com.vknxworks.FilesCtrl.desktop")).unwrap().replace("Exec=filesctrl", "Exec=/bin/true");
        std::fs::write(apps.join("com.vknxworks.FilesCtrl.desktop"), entry).unwrap();
        unsafe {
            std::env::set_var("XDG_DATA_HOME", d.join("data"));
            std::env::set_var("XDG_CONFIG_HOME", d.join("config"));
        }
        assert!(!is_default());
        assert!(make_default());
        assert!(is_default());
        let list = std::fs::read_to_string(d.join("config/mimeapps.list")).unwrap();
        assert!(list.contains("inode/directory=com.vknxworks.FilesCtrl.desktop"));
        std::fs::remove_dir_all(&d).ok();
    }
}
