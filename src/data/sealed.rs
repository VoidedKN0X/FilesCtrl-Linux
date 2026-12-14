// SPDX-License-Identifier: GPL-3.0-only
//! Encryption at rest (SealedText.kt, SealedPrefs.kt): the saved servers, bookmarks, open tabs and
//! last "Save to" folder are sealed with AES-256-GCM under the data key, 32 random bytes kept in the
//! keyring. Sealed text starts with `FILESCTRL-REST1:`; plain text (from before, or without a
//! keyring) still reads. A sealed text that can't be opened is never written over.

use crate::data::keys;

pub const PREFIX: &str = "FILESCTRL-REST1:";

pub fn is_sealed(s: &str) -> bool {
    s.starts_with(PREFIX)
}

/// [plain] sealed with the data key; [plain] itself when there is no keyring (as before).
pub fn seal(plain: &str) -> String {
    if plain.is_empty() {
        return String::new();
    }
    match keys::get(keys::DATA, true) {
        Some(k) => format!("{PREFIX}{}", keys::b64(&keys::seal(&k, plain.as_bytes()))),
        None => plain.to_string(),
    }
}

/// The text; None when it's sealed and the key is missing or doesn't match.
pub fn open(s: &str) -> Option<String> {
    let Some(body) = s.strip_prefix(PREFIX) else { return Some(s.to_string()) };
    let k = keys::get(keys::DATA, false)?;
    keys::unb64(body).and_then(|d| keys::open(&k, &d)).and_then(|p| String::from_utf8(p).ok())
}
