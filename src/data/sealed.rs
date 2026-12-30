// SPDX-License-Identifier: GPL-3.0-only
//! Encryption at rest (SealedText.kt, SealedPrefs.kt): the saved servers, bookmarks, open tabs and
//! last "Save to" folder are sealed with AES-256-GCM under the data key, 32 random bytes kept in the
//! keyring. Sealed text starts with `FILESCTRL-REST1:`; plain text (from before, or without a
//! keyring) still reads. A sealed text that can't be opened is never written over.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, mpsc};
use std::time::Duration;

use crate::data::{bookmarks, guard, keys, servers, settings};

pub const PREFIX: &str = "FILESCTRL-REST1:";

/// The keyring hasn't answered (yet): what is sealed can't be read, and isn't written over.
static SILENT: AtomicBool = AtomicBool::new(false);
/// Ends the pause before the keyring is asked again.
static NOW: Mutex<Option<mpsc::Sender<()>>> = Mutex::new(None);

pub fn silent() -> bool {
    SILENT.load(Ordering::SeqCst)
}

/// At the start: asks the keyring for the data key, off the main thread, and waits at most two
/// seconds. A keyring that doesn't answer is asked again (after 5 seconds, then ever less often, up
/// to once a minute), and the lists come back by themselves when it does.
pub fn start() {
    SILENT.store(true, Ordering::SeqCst);
    let (tx, rx) = mpsc::channel();
    let (go, now) = mpsc::channel();
    *NOW.lock().unwrap() = Some(go);
    std::thread::spawn(move || {
        let mut wait = 5;
        while keys::get(keys::DATA, false).is_err() {
            let _ = now.recv_timeout(Duration::from_secs(wait));
            while now.try_recv().is_ok() {}
            wait = (wait * 2).min(60);
        }
        SILENT.store(false, Ordering::SeqCst);
        // (Nobody waits any more after two seconds: the receiver is gone.)
        if tx.send(()).is_err() {
            servers::retry();
            bookmarks::retry();
        }
        // The key of the servers' passwords too, while the keyring is open: looked up only when a server was opened, the
        // window stood still for up to 15 seconds if the keyring had been shut meanwhile and asked for its password.
        let _ = keys::get(keys::CREDENTIALS, false);
        seal_now();
    });
    let _ = rx.recv_timeout(Duration::from_secs(2));
}

/// "Try again", or FilesCtrl came back in front.
pub fn try_now() {
    if silent() {
        guard::ask_again();
        if let Some(n) = NOW.lock().unwrap().as_ref() {
            let _ = n.send(());
        }
    }
}

/// [plain] sealed with the data key, to take the place of [old]; [plain] itself when there is no
/// keyring (as before). None: [old] is sealed and there's no key now, so it has to stay.
pub fn seal(plain: &str, old: &str) -> Option<String> {
    let key = if silent() { None } else { keys::get(keys::DATA, true).ok().flatten() };
    let text = seal_with(key, plain, old);
    if text.as_deref().is_some_and(ordinary) {
        super::later::later(seal_now);
    }
    text
}

/// Something is written in the open.
pub fn ordinary(s: &str) -> bool {
    let s = s.trim();
    !s.is_empty() && !s.starts_with(PREFIX)
}

/// What was saved as ordinary text is sealed. False: the keyring doesn't answer (yet).
pub fn seal_now() -> bool {
    // (Asked before the lists are held: nobody waits for the keyring because of this.)
    if silent() || !matches!(keys::get(keys::DATA, true), Ok(Some(_))) {
        return false;
    }
    servers::seal_ordinary() & bookmarks::seal_ordinary() & settings::seal_ordinary()
}

fn seal_with(key: Option<[u8; 32]>, plain: &str, old: &str) -> Option<String> {
    match key {
        _ if plain.is_empty() && key.is_some() => Some(String::new()),
        Some(k) => Some(format!("{PREFIX}{}", keys::b64(&keys::seal(&k, plain.as_bytes())))),
        None if old.trim_start().starts_with(PREFIX) => None,
        None => Some(plain.to_string()),
    }
}

/// The text; None when it's sealed and the key is missing or doesn't match.
pub fn open(s: &str) -> Option<String> {
    let Some(body) = s.strip_prefix(PREFIX) else { return Some(s.to_string()) };
    if silent() {
        return None;
    }
    let k = keys::get(keys::DATA, false).ok().flatten()?;
    keys::unb64(body).and_then(|d| keys::open(&k, &d)).and_then(|p| String::from_utf8(p).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sealed_text_is_never_replaced_without_the_key() {
        let old = seal_with(Some([3; 32]), "tabs", "").unwrap();
        assert!(old.starts_with(PREFIX) && !old.contains("tabs"));
        assert_eq!(seal_with(None, "other", &old), None);
        assert_eq!(seal_with(None, "", &old), None);
        assert_eq!(seal_with(None, "other", "plain before").as_deref(), Some("other"));
        assert_eq!(seal_with(Some([3; 32]), "", &old).as_deref(), Some(""));
        assert!(ordinary("tabs") && !ordinary(&old) && !ordinary(" \n"));
    }
}
