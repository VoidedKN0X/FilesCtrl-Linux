// SPDX-License-Identifier: GPL-3.0-only
//! Remembered Cryptomator vault passwords (VaultPasswords.kt): only when the user asks, encrypted
//! like server passwords (credentials key, and the lock's key while the app lock is on).

use std::collections::BTreeMap;
use std::sync::Mutex;

use crate::data::{kept_copies, paths, servers};

static CACHE: Mutex<Option<BTreeMap<String, String>>> = Mutex::new(None);

pub fn path() -> std::path::PathBuf {
    paths::files_dir().join("vault-passwords.json")
}

fn with<T>(f: impl FnOnce(&BTreeMap<String, String>) -> T) -> T {
    let mut c = CACHE.lock().unwrap();
    f(c.get_or_insert_with(|| crate::intact::load(&path())))
}

/// Changes the list. When it can't be written nothing changes, here either.
fn change(f: impl FnOnce(&mut BTreeMap<String, String>)) -> Result<(), String> {
    let mut c = CACHE.lock().unwrap();
    let m = c.get_or_insert_with(|| crate::intact::load(&path()));
    let mut new = m.clone();
    f(&mut new);
    if new == *m {
        return Ok(());
    }
    // The last one goes: what was kept of a damaged list may hold it too.
    if new.is_empty() && !kept_copies::delete(&path()) {
        return Err("a copy is still there".into());
    }
    let j = serde_json::to_vec(&new).map_err(|e| e.to_string())?;
    crate::intact::write(&path(), &j).map_err(|_| crate::i18n::t("This couldn't be saved. Is this phone's storage full?").to_string())?;
    *m = new;
    Ok(())
}

pub fn has(vault_id: &str) -> bool {
    with(|m| m.contains_key(vault_id))
}

pub fn count() -> usize {
    with(|m| m.len())
}

/// The saved password, when there is one and it can be opened now.
pub fn get(vault_id: &str) -> Option<String> {
    let enc = with(|m| m.get(vault_id).cloned())?;
    servers::decrypt_secret(&enc).filter(|s| !s.is_empty())
}

pub fn save(vault_id: &str, password: &str) -> Result<(), String> {
    let enc = servers::encrypt_secret(password)?;
    change(|m| {
        m.insert(vault_id.to_string(), enc);
    })
}

/// Err: it is still on this phone.
pub fn forget(vault_id: &str) -> Result<(), String> {
    change(|m| {
        m.remove(vault_id);
    })
}

/// True when none is left on disk.
pub fn forget_all() -> bool {
    *CACHE.lock().unwrap() = None;
    kept_copies::delete(&path()) && kept_copies::remove(&path())
}

/// Re-encrypts every secret from the lock's key [from] to [to] (None: without the lock). What can't
/// be opened stays as it is. False: it couldn't be saved.
pub fn rewrap(from: Option<[u8; 32]>, to: Option<[u8; 32]>) -> bool {
    change(|m| {
        for v in m.values_mut() {
            *v = servers::rewrapped(v, from, to);
        }
    })
    .is_ok()
}
