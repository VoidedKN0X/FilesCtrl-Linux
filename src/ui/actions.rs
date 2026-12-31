// SPDX-License-Identifier: GPL-3.0-only
//! Handing files to other apps and the shared file actions (BrowserScreen.kt's openFile and
//! shareFiles). Files on this phone and on gvfs servers (SMB, FTP, WebDAV) go to the other app as
//! they are, so videos stream; files on NFS and SFTP servers, in archives and in vaults are copied
//! to FilesCtrl's cache first. With "Edit with", a copy of a server file is watched and every save
//! the other app makes is written back to the server. Vault files are handed over read-only.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::gio;

use crate::data::settings;
use crate::fs::{FileEntry, FsError, registry};
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::window::Window;

thread_local! {
    /// Copies being edited in another app: written back when they change.
    static WATCHES: RefCell<Vec<gio::FileMonitor>> = const { RefCell::new(vec![]) };
    /// Decrypted copies of vault files handed to other apps: deleted when their vault locks.
    static VAULT_COPIES: RefCell<Vec<(String, std::path::PathBuf)>> = const { RefCell::new(vec![]) };
    static WATCHING_VAULTS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The vault [vault] was locked (or FilesCtrl quits): its decrypted copies go.
fn drop_vault_copies() {
    VAULT_COPIES.with(|l| {
        l.borrow_mut().retain(|(id, path)| {
            let open = crate::fs::registry::vault(id).map(|v| v.unlocked()).unwrap_or(false);
            if !open {
                let _ = std::fs::remove_file(path);
            }
            open
        })
    });
}

fn note_vault_copy(e: &FileEntry, path: std::path::PathBuf) {
    // The vault this file is in (the innermost one).
    let id = e.vfs.clone();
    VAULT_COPIES.with(|l| l.borrow_mut().push((id, path)));
    if !WATCHING_VAULTS.with(|w| w.replace(true)) {
        crate::events::on_global(crate::events::Event::Vaults, |_| drop_vault_copies());
    }
}

/// A file FilesCtrl can hand to another app, copying it first when it has to.
fn handover(e: &FileEntry) -> Result<(gio::File, bool), FsError> {
    let v = registry::get(&e.vfs)?;
    if let Some(p) = v.local_path(&e.path).filter(|p| p.exists()) {
        return Ok((gio::File::for_path(p), false));
    }
    if let Some(u) = v.uri(&e.path) {
        return Ok((gio::File::for_uri(&u), false));
    }
    // A copy in the cache, in a folder of its own so the name stays as it is.
    use sha2::Digest;
    let tag: String = sha2::Sha256::digest(format!("{}|{}", e.vfs, e.path).as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect();
    let dir = crate::data::paths::cache_dir().join("open").join(tag);
    let _ = std::fs::create_dir_all(&dir);
    let target = dir.join(&e.name);
    let _ = std::fs::set_permissions(&target, std::os::unix::fs::PermissionsExt::from_mode(0o600));
    let mut input = v.open_read(&e.path)?;
    let mut out = std::fs::File::create(&target).map_err(|err| FsError::from_io(err, t("Opening"), &e.name))?;
    crate::fs::copy_stream(&mut input, &mut out, |_| true)?;
    drop(out);
    // Other apps can only read files in a vault.
    if e.vfs.starts_with(crate::fs::crypto::PREFIX) || crate::ui::browser::read_only_vfs(&e.vfs, 0) {
        let _ = std::fs::set_permissions(&target, std::os::unix::fs::PermissionsExt::from_mode(0o400));
    }
    Ok((gio::File::for_path(&target), true))
}

/// Writes the edited copy back to the file it came from whenever the other app saves it.
fn watch_copy(win: &Window, copy: &gio::File, e: &FileEntry) {
    let Ok(m) = copy.monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE) else { return };
    let (w, e) = (win.clone(), e.clone());
    m.connect_changed(move |_, file, _, ev| {
        if ev != gio::FileMonitorEvent::ChangesDoneHint {
            return;
        }
        let Some(path) = file.path() else { return };
        let (w2, e2) = (w.clone(), e.clone());
        rt::spawn_local(async move {
            let e3 = e2.clone();
            let r = rt::thread(move || -> Result<(), FsError> {
                let bytes = std::fs::read(&path).map_err(|err| FsError::from_io(err, t("Reading"), &e3.name))?;
                let v = registry::get(&e3.vfs)?;
                crate::ops::whole::save(&*v, &e3.path, &bytes)
            })
            .await;
            match r {
                Ok(()) => {
                    crate::events::send_changed(e2.parent_location());
                    w2.toast(t("Saved"));
                }
                Err(err) => w2.toast(&f("Saving {name} failed: {error}", &[("name", &e2.name), ("error", &err.msg)])),
            }
        });
    });
    WATCHES.with(|l| l.borrow_mut().push(m));
}

/// Opens [e] in another app: the default one, or the chooser when [chooser]; [edit] keeps the
/// changes the other app saves.
pub fn open_external(win: &Window, e: &FileEntry, chooser: bool, edit: bool) {
    if e.is_dir {
        return;
    }
    let (w, e) = (win.clone(), e.clone());
    rt::spawn_local(async move {
        let e2 = e.clone();
        let r = rt::thread(move || handover(&e2).map(|(f, copied)| (f.uri().to_string(), copied))).await;
        let (uri, copied) = match r {
            Ok(x) => x,
            Err(err) => {
                w.toast(&err.msg);
                return;
            }
        };
        let file = gio::File::for_uri(&uri);
        if copied && e.vfs.starts_with(crate::fs::crypto::PREFIX) {
            if let Some(p) = file.path() {
                note_vault_copy(&e, p);
            }
        }
        if edit && copied && !e.vfs.starts_with(crate::fs::crypto::PREFIX) {
            watch_copy(&w, &file, &e);
        }
        crate::data::lock::expect_return();
        let launcher = gtk::FileLauncher::new(Some(&file));
        launcher.set_always_ask(chooser || edit);
        let w2 = w.clone();
        launcher.launch(Some(w.widget()), gio::Cancellable::NONE, move |r| {
            if let Err(err) = r {
                if err.matches(gtk::DialogError::Dismissed) || err.matches(gtk::DialogError::Cancelled) {
                    return;
                }
                w2.toast(if edit { t("No app can edit this file") } else { t("No app can open this file") });
            }
        });
    });
}

/// Hands [items] to another app. Linux phones have no share sheet: one file opens the "Open with"
/// chooser; several are put on the clipboard as files, to paste into the other app.
pub fn share(win: &Window, items: &[FileEntry]) {
    let files: Vec<FileEntry> = items.iter().filter(|e| !e.is_dir).cloned().collect();
    if files.is_empty() {
        win.toast(t("Folders can't be shared"));
        return;
    }
    if files.len() == 1 {
        open_external(win, &files[0], true, false);
        return;
    }
    let w = win.clone();
    rt::spawn_local(async move {
        let r = rt::thread(move || files.iter().map(|e| handover(e).map(|(f, _)| f.uri().to_string())).collect::<Result<Vec<String>, FsError>>()).await;
        match r {
            Ok(uris) => {
                let gfiles: Vec<gio::File> = uris.iter().map(|u| gio::File::for_uri(u)).collect();
                let list = gtk::gdk::FileList::from_array(&gfiles);
                let provider = gtk::gdk::ContentProvider::for_value(&list.to_value());
                let _ = w.widget().clipboard().set_content(Some(&provider));
                w.toast(&f("{n} files copied to the clipboard: paste them into the other app", &[("n", &uris.len())]));
            }
            Err(e) => w.toast(&e.msg),
        }
    });
}

/// Deletes [items] (asking first when "Confirm before deleting" is on).
pub fn delete(win: &Window, items: Vec<FileEntry>, done: Rc<dyn Fn()>) {
    if items.is_empty() {
        return;
    }
    let go = Rc::new(move |items: Vec<FileEntry>, done: Rc<dyn Fn()>| {
        crate::ops::delete(items, false);
        done();
    });
    if settings::load().confirm_delete {
        let (i2, d2, g2) = (items.clone(), done.clone(), go.clone());
        crate::ui::dialogs::delete(win, &items, Rc::new(move || g2(i2.clone(), d2.clone())));
    } else {
        go(items, done);
    }
}

/// Removes the copies handed to other apps (at quit).
pub fn clear_cache() {
    let dir = crate::data::paths::cache_dir().join("open");
    let _ = std::fs::remove_dir_all(dir);
}
