// SPDX-License-Identifier: GPL-3.0-only
//! Hands out the file system for an id (VfsRegistry.kt): "local", "net:<server id>",
//! "gio:<mount root uri>" (phones, cameras and other drives gvfs mounts), "arc:<archive>" or
//! "crypt:<vault folder>". Connections are made when first used and kept until the server changes,
//! the app locks or FilesCtrl quits.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use super::{FsError, R, Vfs, archive, crypto, gio_vfs, local, nfs, sftp};
use crate::data::servers::{self, Proto};
use crate::i18n::t;

pub const NET: &str = "net:";
pub const GIO: &str = "gio:";

struct Reg {
    remotes: HashMap<String, Arc<dyn Vfs>>,
    archives: Vec<(String, Arc<archive::ArchiveVfs>)>,
    vaults: HashMap<String, Arc<crypto::CryptoVfs>>,
}

static REG: Mutex<Option<Reg>> = Mutex::new(None);

fn with<T>(f: impl FnOnce(&mut Reg) -> T) -> T {
    let mut g = REG.lock().unwrap();
    let r = g.get_or_insert_with(|| Reg { remotes: HashMap::new(), archives: vec![], vaults: HashMap::new() });
    f(r)
}

pub fn net_id(server: &str) -> String {
    format!("{NET}{server}")
}

/// The file system for [id].
pub fn get(id: &str) -> R<Arc<dyn Vfs>> {
    if id == local::ID {
        return Ok(Arc::new(local::LocalVfs));
    }
    if let Some(sid) = id.strip_prefix(NET) {
        if let Some(v) = with(|r| r.remotes.get(sid).cloned()) {
            return Ok(v);
        }
        if crate::data::lock::enabled() && crate::data::lock::is_locked() {
            return Err(FsError::kind(super::ErrKind::AppLocked, t("FilesCtrl is locked. Open it and unlock it first.")));
        }
        let Some(server) = servers::get(sid) else { return Err(FsError::new(t("That server no longer exists"))) };
        // (Never tried without its password: that would count as a wrong one at the server.)
        if crate::data::servers::secret_unread(sid) {
            return Err(FsError::new(t("The saved password can't be read from this phone's keyring now. Try again in a moment; if it stays like this, enter the password again.")));
        }
        let v: Arc<dyn Vfs> = match server.type_ {
            Proto::Nfs => Arc::new(nfs::NfsVfs::new(server)),
            Proto::Sftp => Arc::new(sftp::SftpVfs::new(server)),
            Proto::Smb | Proto::Ftp | Proto::WebDav => Arc::new(gio_vfs::GioVfs::server(server)),
        };
        return Ok(with(|r| r.remotes.entry(sid.to_string()).or_insert(v).clone()));
    }
    if let Some(uri) = id.strip_prefix(GIO) {
        return Ok(Arc::new(gio_vfs::GioVfs::mount(uri)));
    }
    if id.starts_with(archive::PREFIX) {
        return archive_vfs(id).map(|a| a as Arc<dyn Vfs>);
    }
    if id.starts_with(crypto::PREFIX) {
        return vault(id).map(|v| v as Arc<dyn Vfs>);
    }
    Err(FsError::new(t("Not a server")))
}

/// The tests' own file systems (a server that breaks on purpose).
#[cfg(any(test, feature = "testhooks"))]
pub fn put(server: &str, v: Arc<dyn Vfs>) {
    with(|r| r.remotes.insert(server.to_string(), v));
}

/// The connection to [server], only if one is open (Places shows storage use for those).
pub fn connected(server: &str) -> Option<Arc<dyn Vfs>> {
    with(|r| r.remotes.get(server).cloned())
}

pub fn archive_vfs(id: &str) -> R<Arc<archive::ArchiveVfs>> {
    if let Some(a) = with(|r| {
        let i = r.archives.iter().position(|(k, _)| k == id)?;
        // Most recently used last.
        let e = r.archives.remove(i);
        let a = e.1.clone();
        r.archives.push(e);
        Some(a)
    }) {
        return Ok(a);
    }
    let a = Arc::new(archive::ArchiveVfs::open(id)?);
    with(|r| {
        r.archives.push((id.to_string(), a.clone()));
        // A few are kept, so going back into one is instant.
        while r.archives.len() > 6 {
            r.archives.remove(0);
        }
    });
    Ok(a)
}

/// The archive [id] if it is open already. For the window's thread: opening one reads it, from a server perhaps.
pub fn open_archive(id: &str) -> Option<Arc<archive::ArchiveVfs>> {
    with(|r| r.archives.iter().find(|(k, _)| k == id).map(|(_, a)| a.clone()))
}

/// The vault whose folder [id] points at (locked until unlocked).
pub fn vault(id: &str) -> R<Arc<crypto::CryptoVfs>> {
    if let Some(v) = with(|r| r.vaults.get(id).cloned()) {
        return Ok(v);
    }
    let v = Arc::new(crypto::CryptoVfs::new(id)?);
    Ok(with(|r| r.vaults.entry(id.to_string()).or_insert(v).clone()))
}

pub fn unlocked_vaults() -> Vec<Arc<crypto::CryptoVfs>> {
    with(|r| r.vaults.values().filter(|v| v.unlocked()).cloned().collect())
}

/// Ids of [in_use] and every file system they sit inside.
fn needed(in_use: &[String]) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    let mut todo: Vec<String> = in_use.to_vec();
    while let Some(id) = todo.pop() {
        if !out.insert(id.clone()) {
            continue;
        }
        if let Some(l) = archive::archive_of(&id) {
            todo.push(l.vfs);
        }
        if let Some(l) = crypto::folder_of(&id) {
            todo.push(l.vfs);
        }
    }
    out
}

/// Locks every vault that no running operation ([in_use] vfs ids) needs; returns how many stay unlocked.
pub fn lock_vaults(in_use: &[String]) -> usize {
    crate::data::copies::forget_played();
    let need = needed(in_use);
    let vaults: Vec<Arc<crypto::CryptoVfs>> = with(|r| r.vaults.values().cloned().collect());
    let mut left = 0;
    for v in vaults {
        if !v.unlocked() {
            continue;
        }
        if need.contains(&v.id()) {
            left += 1;
        } else {
            v.lock();
        }
    }
    left
}

/// The app locked: every connection no running operation needs closes (its password leaves memory).
pub fn close_unneeded(in_use: &[String]) {
    let need = needed(in_use);
    let gone: Vec<Arc<dyn Vfs>> = with(|r| {
        let ids: Vec<String> = r.remotes.keys().filter(|k| !need.contains(&net_id(k))).cloned().collect();
        ids.iter().filter_map(|k| r.remotes.remove(k)).collect()
    });
    std::thread::spawn(move || {
        for v in gone {
            v.close();
        }
    });
    lock_vaults(in_use);
}

/// A server was saved or removed: its connection goes; the next use reconnects with the new settings.
pub fn server_changed(id: &str) {
    let old = with(|r| r.remotes.remove(id));
    if let Some(v) = old {
        std::thread::spawn(move || v.close());
    }
}

/// Quitting: every connection closes (gvfs mounts FilesCtrl made are unmounted).
pub fn close_all() {
    let all: Vec<Arc<dyn Vfs>> = with(|r| r.remotes.drain().map(|(_, v)| v).collect());
    for v in all {
        v.close();
    }
}

/// The name of the place [vfs] is in, for lists and bookmarks ("This phone", a server's name, …).
pub fn title_of(vfs: &str) -> String {
    if vfs == local::ID {
        return t("This phone").into();
    }
    if let Some(sid) = vfs.strip_prefix(NET) {
        return servers::get_plain(sid).map(|s| s.title()).unwrap_or_else(|| t("Server was removed").into());
    }
    if let Some(l) = archive::archive_of(vfs).or_else(|| crypto::folder_of(vfs)) {
        return l.name();
    }
    get(vfs).map(|v| v.title()).unwrap_or_default()
}

/// [Vfs::root_of] for the window's thread: an archive that isn't open yet is not read for it, and a server that isn't
/// connected yet needs no password for its name (a keyring that asked for its own held the window for 15 seconds).
pub fn root_of(loc: &crate::fs::Location) -> R<(String, String)> {
    if loc.is_archive() || loc.is_vault() || loc.vfs.starts_with(NET) {
        return Ok(("/".into(), title_of(&loc.vfs)));
    }
    get(&loc.vfs).map(|v| v.root_of(&loc.path))
}
