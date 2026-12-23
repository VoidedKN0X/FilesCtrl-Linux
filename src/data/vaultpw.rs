// SPDX-License-Identifier: GPL-3.0-only
//! Remembered Cryptomator vault passwords (VaultPasswords.kt): only when the user asks, encrypted
//! like server passwords (credentials key, and the lock's key while the app lock is on).

use std::collections::BTreeMap;
use std::sync::Mutex;

use crate::data::{keys, paths, servers};

static CACHE: Mutex<Option<BTreeMap<String, String>>> = Mutex::new(None);

fn path() -> std::path::PathBuf {
    paths::files_dir().join("vault-passwords.json")
}

fn with<T>(f: impl FnOnce(&mut BTreeMap<String, String>) -> T, write: bool) -> T {
    let mut c = CACHE.lock().unwrap();
    let m = c.get_or_insert_with(|| std::fs::read(path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default());
    let r = f(m);
    if write {
        let _ = paths::write_atomic(&path(), &serde_json::to_vec(m).unwrap_or_default());
    }
    r
}

pub fn has(vault_id: &str) -> bool {
    with(|m| m.contains_key(vault_id), false)
}

pub fn count() -> usize {
    with(|m| m.len(), false)
}

/// The saved password, when there is one and it can be opened now.
pub fn get(vault_id: &str) -> Option<String> {
    let enc = with(|m| m.get(vault_id).cloned(), false)?;
    servers::decrypt_secret(&enc).filter(|s| !s.is_empty())
}

pub fn save(vault_id: &str, password: &str) -> Result<(), String> {
    let enc = servers::encrypt_secret(password)?;
    with(|m| m.insert(vault_id.to_string(), enc), true);
    Ok(())
}

pub fn forget(vault_id: &str) {
    with(|m| m.remove(vault_id), true);
}

/// True when none is left on disk.
pub fn forget_all() -> bool {
    *CACHE.lock().unwrap() = None;
    std::fs::remove_file(path()).is_ok() || !path().exists()
}

/// After the app lock was turned on or off (see [servers::rewrap]).
pub fn rewrap(old_lock_key: Option<[u8; 32]>) {
    with(
        |m| {
            for v in m.values_mut() {
                let cred = match v.strip_prefix("L1:") {
                    Some(body) => old_lock_key.and_then(|k| keys::unb64(body).and_then(|d| keys::open(&k, &d))).and_then(|p| String::from_utf8(p).ok()).unwrap_or_default(),
                    None => v.clone(),
                };
                *v = match (crate::data::lock::enabled(), crate::data::lock::key()) {
                    (true, Some(k)) if !cred.is_empty() => format!("L1:{}", keys::b64(&keys::seal(&k, cred.as_bytes()))),
                    _ => cred,
                };
            }
            m.retain(|_, v| !v.is_empty());
        },
        true,
    );
}
