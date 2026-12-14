// SPDX-License-Identifier: GPL-3.0-only
//! Cryptomator vaults opened like folders (CryptoVfs.kt). STUB: filled in by the vault work.

use super::{FileEntry, FsError, Location, R, Sink, Source, Space, Vfs};

pub const PREFIX: &str = "crypt:";
pub const VAULT_FILE: &str = "vault.cryptomator";
pub const MASTERKEY_FILE: &str = "masterkey.cryptomator";

pub fn id_for(folder: &Location) -> String {
    format!("{PREFIX}{}", folder.key())
}

/// The folder a "crypt:" id stands for.
pub fn folder_of(id: &str) -> Option<Location> {
    Location::from_key(id.strip_prefix(PREFIX)?)
}

/// A folder listing that is a Cryptomator vault (vault.cryptomator and masterkey.cryptomator).
pub fn is_vault(entries: &[FileEntry]) -> bool {
    entries.iter().any(|e| !e.is_dir && e.name == VAULT_FILE) && entries.iter().any(|e| !e.is_dir && e.name == MASTERKEY_FILE)
}

pub struct CryptoVfs {
    id: String,
}

impl CryptoVfs {
    pub fn new(id: &str) -> R<Self> {
        Ok(CryptoVfs { id: id.to_string() })
    }
    pub fn unlocked(&self) -> bool {
        false
    }
    /// Checks [password] (scrypt, key unwrap) and keeps the keys in memory. A wrong one is
    /// ErrKind::Password { wrong: true }.
    pub fn unlock(&self, _password: &str) -> R<()> {
        Err(FsError::unsupported())
    }
    /// Wipes the keys.
    pub fn lock(&self) {}
}

impl Vfs for CryptoVfs {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn title(&self) -> String {
        folder_of(&self.id).map(|l| l.name()).unwrap_or_default()
    }
    fn list(&self, _dir: &str) -> R<Vec<FileEntry>> {
        Err(FsError::unsupported())
    }
    fn stat(&self, _path: &str) -> R<FileEntry> {
        Err(FsError::unsupported())
    }
    fn open_read(&self, _path: &str) -> R<Box<dyn Source>> {
        Err(FsError::unsupported())
    }
    fn open_write(&self, _path: &str) -> R<Box<dyn Sink>> {
        Err(FsError::unsupported())
    }
    fn mkdir(&self, _path: &str) -> R<()> {
        Err(FsError::unsupported())
    }
    fn delete(&self, _path: &str, _is_dir: bool) -> R<()> {
        Err(FsError::unsupported())
    }
    fn rename(&self, _from: &str, _to: &str) -> R<()> {
        Err(FsError::unsupported())
    }
    fn space(&self, _path: &str) -> Option<Space> {
        None
    }
}
