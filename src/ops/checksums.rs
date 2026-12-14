// SPDX-License-Identifier: GPL-3.0-only
//! Checksums of a file in one pass (Checksums.kt): MD5, SHA-1, SHA-256, SHA-512 and CRC32, also for
//! files on servers, in archives and in vaults.

use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};

use md5::Digest;

use crate::fs::{FileEntry, FsError, R, registry};
use crate::i18n::t;

pub const NAMES: [&str; 5] = ["MD5", "SHA-1", "SHA-256", "SHA-512", "CRC32"];

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The five hashes of [e], in [NAMES] order. [progress] gets the bytes read so far.
pub fn compute(e: &FileEntry, cancel: &AtomicBool, progress: &mut dyn FnMut(u64)) -> R<Vec<String>> {
    let v = registry::get(&e.vfs)?;
    let mut input = v.open_read(&e.path)?;
    let mut m5 = md5::Md5::new();
    let mut s1 = sha1::Sha1::new();
    let mut s256 = sha2::Sha256::new();
    let mut s512 = sha2::Sha512::new();
    let mut crc = crc32fast::Hasher::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(FsError::cancelled());
        }
        let n = match input.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(FsError::new(crate::i18n::f("{what} failed: {error}", &[("what", &t("Reading")), ("error", &e)]))),
        };
        let b = &buf[..n];
        m5.update(b);
        s1.update(b);
        s256.update(b);
        s512.update(b);
        crc.update(b);
        done += n as u64;
        progress(done);
    }
    Ok(vec![hex(&m5.finalize()), hex(&s1.finalize()), hex(&s256.finalize()), hex(&s512.finalize()), format!("{:08x}", crc.finalize())])
}

/// Which hash a pasted one matches: Some(index) when it equals one of [hashes]; Err(Some(name))
/// when it looks like that kind of hash but differs; Err(None) when it matches nothing.
pub fn compare(pasted: &str, hashes: &[String]) -> Result<usize, Option<&'static str>> {
    let p: String = pasted.trim().chars().filter(|c| !c.is_whitespace() && *c != ':').collect::<String>().to_lowercase();
    let p = p.strip_prefix("0x").unwrap_or(&p).to_string();
    if let Some(i) = hashes.iter().position(|h| *h == p) {
        return Ok(i);
    }
    let kind = match p.len() {
        32 => Some("MD5"),
        40 => Some("SHA-1"),
        64 => Some("SHA-256"),
        128 => Some("SHA-512"),
        8 => Some("CRC32"),
        _ => None,
    };
    Err(kind.filter(|_| p.chars().all(|c| c.is_ascii_hexdigit())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_of_abc() {
        let d = std::env::temp_dir().join(format!("fc-sum-{}", std::process::id()));
        std::fs::write(&d, b"abc").unwrap();
        let e = FileEntry::new("local", &d.to_string_lossy(), false, 3, 0);
        let h = compute(&e, &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert_eq!(h[0], "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(h[1], "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(h[2], "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(h[4], "352441c2");
        assert_eq!(compare("BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD", &h), Ok(2));
        assert_eq!(compare(&"0".repeat(64), &h), Err(Some("SHA-256")));
        assert_eq!(compare("nope", &h), Err(None));
        std::fs::remove_file(d).ok();
    }
}
