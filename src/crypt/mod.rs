// SPDX-License-Identifier: GPL-3.0-only
//! Cryptomator vault format 8 with the SIV_GCM cipher combo (Cryptomator.kt, AesSiv.kt), written
//! from the published specification (docs.cryptomator.org, "Security architecture" and "Vault
//! cryptography"); no code from Cryptomator's own (AGPL) cryptolib.
//!
//! - Names: AES-SIV (RFC 5297) with the parent directory ID as associated data, base64url, ".c9r".
//! - Directory paths: d/ + first 2 + next 30 characters of base32(sha1(AES-SIV(directory ID))).
//! - Contents: a 68-byte header (12-byte nonce, AES-GCM of 8 reserved 0xFF bytes and the 32-byte
//!   content key under the encryption masterkey, 16-byte tag), then 32 KiB cleartext chunks, each
//!   nonce(12) + ciphertext + tag(16), with AAD = chunk number (64-bit big-endian) + header nonce.
//! - The masterkey file: scrypt(password) unwraps (RFC 3394) the encryption and MAC masterkeys; the
//!   vault.cryptomator token is an HS256 JWT signed with both.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use base64::Engine;
use hmac::Mac;
use rand::RngCore;
use serde_json::Value;
use sha1::Digest;

pub const VAULT_FORMAT: i64 = 8;
pub const CIPHER_COMBO: &str = "SIV_GCM";
pub const DEFAULT_SHORTENING_THRESHOLD: usize = 220;
pub const VAULT_FILE: &str = "vault.cryptomator";
pub const MASTERKEY_FILE: &str = "masterkey.cryptomator";
pub const DIR_FILE: &str = "dir.c9r";
pub const DIR_ID_BACKUP: &str = "dirid.c9r";
pub const NAME_FILE: &str = "name.c9s";
pub const CONTENTS_FILE: &str = "contents.c9r";
pub const C9R: &str = ".c9r";
pub const C9S: &str = ".c9s";

pub const HEADER_NONCE: usize = 12;
pub const HEADER_SIZE: usize = 68;
pub const CHUNK: usize = 32 * 1024;
pub const CHUNK_NONCE: usize = 12;
pub const TAG: usize = 16;
pub const CHUNK_OVERHEAD: usize = CHUNK_NONCE + TAG;
pub const CT_CHUNK: usize = CHUNK + CHUNK_OVERHEAD;
/// Longest directory ID accepted from dir.c9r (the spec says at most 36 ASCII characters).
pub const MAX_DIR_ID: usize = 64;
/// Most memory scrypt may need (128 · r · N bytes): Cryptomator's defaults need 32 MiB.
pub const MAX_SCRYPT_MEMORY: u64 = 256 * 1024 * 1024;

/// Why a vault can't be opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultError {
    WrongPassword,
    Format,
    Cipher,
    Damaged,
    TooMuchMemory,
}

/// Cleartext size of a file whose ciphertext is [ct] bytes; None if impossible (damaged).
pub fn cleartext_size(ct: u64) -> Option<u64> {
    if ct < HEADER_SIZE as u64 {
        return None;
    }
    let body = ct - HEADER_SIZE as u64;
    let full = body / CT_CHUNK as u64;
    let rest = body % CT_CHUNK as u64;
    if rest > 0 && rest < CHUNK_OVERHEAD as u64 {
        return None;
    }
    Some(full * CHUNK as u64 + if rest == 0 { 0 } else { rest - CHUNK_OVERHEAD as u64 })
}

pub fn ciphertext_size(clear: u64) -> u64 {
    let full = clear / CHUNK as u64;
    let rest = clear % CHUNK as u64;
    HEADER_SIZE as u64 + full * CT_CHUNK as u64 + if rest == 0 { 0 } else { rest + CHUNK_OVERHEAD as u64 }
}

// ---------------------------------------------------------------- encodings

pub fn base64_url(b: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE.encode(b)
}

/// Padded or unpadded base64url.
pub fn from_base64_url(s: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s.trim_end_matches('=')).ok()
}

fn b64(s: &str) -> Result<Vec<u8>, VaultError> {
    base64::engine::general_purpose::STANDARD.decode(s.trim()).map_err(|_| VaultError::Damaged)
}

const B32: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// RFC 4648 base32, upper case, padded.
pub fn base32(data: &[u8]) -> String {
    let mut out = String::new();
    let (mut buf, mut bits) = (0u32, 0u32);
    for &b in data {
        buf = (buf << 8) | b as u32;
        bits += 8;
        while bits >= 5 {
            out.push(B32[((buf >> (bits - 5)) & 31) as usize] as char);
            bits -= 5;
        }
        buf &= (1 << bits) - 1;
    }
    if bits > 0 {
        out.push(B32[((buf << (5 - bits)) & 31) as usize] as char);
    }
    while out.len() % 8 != 0 {
        out.push('=');
    }
    out
}

pub fn sha1(b: &[u8]) -> [u8; 20] {
    sha1::Sha1::digest(b).into()
}

/// The name a node gets when its encrypted name is longer than the shortening threshold.
pub fn shortened_name(long_name: &str) -> String {
    base64_url(&sha1(long_name.as_bytes())) + C9S
}

/// Unicode NFC, as Cryptomator normalises names before encrypting them.
fn nfc(s: &str) -> String {
    gtk::glib::normalize(s, gtk::glib::NormalizeMode::AllCompose).to_string()
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    rand::thread_rng().fill_bytes(&mut b);
    b
}

/// A random UUID (version 4), as Cryptomator's directory IDs are.
pub fn new_uuid() -> String {
    let mut b: [u8; 16] = random_bytes();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

// ---------------------------------------------------------------- AES-SIV and key wrap

/// AES-SIV with [mac] as K1 (S2V) and [ctr] as K2 (CTR). Output V || C.
pub fn siv_encrypt(mac: &[u8; 32], ctr: &[u8; 32], plain: &[u8], ad: &[&[u8]]) -> Vec<u8> {
    use aes_siv::KeyInit as _;
    let mut key = [0u8; 64];
    key[..32].copy_from_slice(mac);
    key[32..].copy_from_slice(ctr);
    let mut c = aes_siv::siv::Aes256Siv::new_from_slice(&key).expect("key");
    key.fill(0);
    c.encrypt(ad, plain).expect("siv")
}

pub fn siv_decrypt(mac: &[u8; 32], ctr: &[u8; 32], ct: &[u8], ad: &[&[u8]]) -> Option<Vec<u8>> {
    use aes_siv::KeyInit as _;
    let mut key = [0u8; 64];
    key[..32].copy_from_slice(mac);
    key[32..].copy_from_slice(ctr);
    let mut c = aes_siv::siv::Aes256Siv::new_from_slice(&key).ok()?;
    key.fill(0);
    c.decrypt(ad, ct).ok()
}

pub fn key_wrap(kek: &[u8; 32], key: &[u8; 32]) -> Vec<u8> {
    use aes_kw::KeyInit as _;
    let kw = aes_kw::KwAes256::new_from_slice(kek).expect("kek");
    let mut buf = [0u8; 40];
    kw.wrap_key(key, &mut buf).expect("wrap").to_vec()
}

pub fn key_unwrap(kek: &[u8; 32], wrapped: &[u8]) -> Result<[u8; 32], VaultError> {
    use aes_kw::KeyInit as _;
    if wrapped.len() != 40 {
        return Err(VaultError::Damaged);
    }
    let kw = aes_kw::KwAes256::new_from_slice(kek).map_err(|_| VaultError::Damaged)?;
    let mut buf = [0u8; 40];
    let out = kw.unwrap_key(wrapped, &mut buf).map_err(|_| VaultError::WrongPassword)?;
    let mut k = [0u8; 32];
    k.copy_from_slice(&out[..32]);
    buf.fill(0);
    Ok(k)
}

pub fn scrypt_kek(password: &str, salt: &[u8], n: u64, r: u32) -> Result<[u8; 32], VaultError> {
    let log_n = n.trailing_zeros() as u8;
    let params = scrypt::Params::new(log_n, r, 1).map_err(|_| VaultError::Damaged)?;
    let mut out = [0u8; 32];
    scrypt::scrypt(password.as_bytes(), salt, &params, &mut out).map_err(|_| VaultError::Damaged)?;
    Ok(out)
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut m = <hmac::Hmac<sha2::Sha256> as hmac::KeyInit>::new_from_slice(key).expect("hmac");
    m.update(data);
    m.finalize().into_bytes().to_vec()
}

fn hmac_alg(alg: &str, key: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    Some(match alg {
        "HS256" => hmac_sha256(key, data),
        "HS384" => {
            let mut m = <hmac::Hmac<sha2::Sha384> as hmac::KeyInit>::new_from_slice(key).ok()?;
            m.update(data);
            m.finalize().into_bytes().to_vec()
        }
        "HS512" => {
            let mut m = <hmac::Hmac<sha2::Sha512> as hmac::KeyInit>::new_from_slice(key).ok()?;
            m.update(data);
            m.finalize().into_bytes().to_vec()
        }
        _ => return None,
    })
}

// ---------------------------------------------------------------- masterkey

/// A vault's two 256-bit masterkeys, only in memory while the vault is unlocked. [destroy]
/// overwrites them; after that every use fails.
pub struct Masterkey {
    raw: Mutex<[u8; 64]>,
    destroyed: AtomicBool,
}

impl Masterkey {
    pub fn new(enc: &[u8; 32], mac: &[u8; 32]) -> Self {
        let mut raw = [0u8; 64];
        raw[..32].copy_from_slice(enc);
        raw[32..].copy_from_slice(mac);
        Masterkey { raw: Mutex::new(raw), destroyed: AtomicBool::new(false) }
    }
    pub fn destroyed(&self) -> bool {
        self.destroyed.load(Ordering::SeqCst)
    }
    /// enc || mac (the JWT signing key); None once destroyed.
    fn raw(&self) -> Option<[u8; 64]> {
        if self.destroyed() {
            return None;
        }
        Some(*self.raw.lock().unwrap())
    }
    fn enc(&self) -> Option<[u8; 32]> {
        let r = self.raw()?;
        let mut k = [0u8; 32];
        k.copy_from_slice(&r[..32]);
        Some(k)
    }
    fn mac(&self) -> Option<[u8; 32]> {
        let r = self.raw()?;
        let mut k = [0u8; 32];
        k.copy_from_slice(&r[32..]);
        Some(k)
    }
    pub fn version_mac(&self, version: i64) -> Vec<u8> {
        let mut mk = self.mac().unwrap_or([0; 32]);
        let out = hmac_sha256(&mk, &(version as i32).to_be_bytes());
        mk.fill(0);
        out
    }
    pub fn destroy(&self) {
        self.raw.lock().unwrap().fill(0);
        self.destroyed.store(true, Ordering::SeqCst);
    }
}

impl Drop for Masterkey {
    fn drop(&mut self) {
        self.destroy();
    }
}

/// Opens a masterkey.cryptomator file with [password].
pub fn unlock_masterkey(json: &str, password: &str) -> Result<Masterkey, VaultError> {
    let m: Value = serde_json::from_str(json).map_err(|_| VaultError::Damaged)?;
    let s = |k: &str| m.get(k).and_then(|v| v.as_str()).ok_or(VaultError::Damaged);
    let i = |k: &str| m.get(k).and_then(|v| v.as_i64()).filter(|v| (0..=i32::MAX as i64).contains(v)).ok_or(VaultError::Damaged);
    let version = i("version")?;
    let salt = b64(s("scryptSalt")?)?;
    let n = i("scryptCostParam")? as u64;
    let r = i("scryptBlockSize")? as u64;
    let wrapped_enc = b64(s("primaryMasterKey")?)?;
    let wrapped_mac = b64(s("hmacMasterKey")?)?;
    let version_mac = b64(s("versionMac")?)?;
    if n < 2 || n & (n - 1) != 0 || !(1..=64).contains(&r) {
        return Err(VaultError::Damaged);
    }
    if 128 * r * n > MAX_SCRYPT_MEMORY {
        return Err(VaultError::TooMuchMemory);
    }
    let mut kek = scrypt_kek(password, &salt, n, r as u32)?;
    let res = (|| {
        let mut enc = key_unwrap(&kek, &wrapped_enc)?;
        let mut mac = key_unwrap(&kek, &wrapped_mac)?;
        let key = Masterkey::new(&enc, &mac);
        enc.fill(0);
        mac.fill(0);
        if !ct_eq(&version_mac, &key.version_mac(version)) {
            return Err(VaultError::Damaged);
        }
        Ok(key)
    })();
    kek.fill(0);
    res
}

/// A new masterkey file for [password] (and its keys): Cryptomator's own defaults are N = 32768,
/// r = 8 (tests use smaller ones).
pub fn new_masterkey_file(password: &str, n: u64, r: u32) -> (String, Masterkey) {
    let enc: [u8; 32] = random_bytes();
    let mac: [u8; 32] = random_bytes();
    let salt: [u8; 32] = random_bytes();
    let kek = scrypt_kek(password, &salt, n, r).expect("scrypt");
    let key = Masterkey::new(&enc, &mac);
    let std = base64::engine::general_purpose::STANDARD;
    let json = serde_json::json!({
        "version": 999,
        "scryptSalt": std.encode(salt),
        "scryptCostParam": n,
        "scryptBlockSize": r,
        "primaryMasterKey": std.encode(key_wrap(&kek, &enc)),
        "hmacMasterKey": std.encode(key_wrap(&kek, &mac)),
        "versionMac": std.encode(key.version_mac(999)),
    });
    (serde_json::to_string_pretty(&json).unwrap_or_default(), key)
}

// ---------------------------------------------------------------- vault.cryptomator (JWT)

#[derive(Debug, Clone)]
pub struct VaultConfig {
    pub format: i64,
    pub cipher_combo: String,
    pub shortening_threshold: usize,
    pub jti: String,
}

fn json_part(part: &str) -> Result<Value, VaultError> {
    let raw = from_base64_url(part).ok_or(VaultError::Damaged)?;
    serde_json::from_slice(&raw).map_err(|_| VaultError::Damaged)
}

/// The masterkey file named in the token's "kid" ("masterkeyfile:<name>").
pub fn masterkey_file_name(jwt: &str) -> Result<String, VaultError> {
    let parts: Vec<&str> = jwt.trim().split('.').collect();
    if parts.len() != 3 {
        return Err(VaultError::Damaged);
    }
    let h = json_part(parts[0])?;
    let Some(kid) = h.get("kid").and_then(|v| v.as_str()) else { return Ok(MASTERKEY_FILE.into()) };
    match kid.strip_prefix("masterkeyfile:") {
        Some(name) => Ok(name.to_string()),
        None => Err(VaultError::Format),
    }
}

/// Checks the token's signature with the masterkey and reads the vault settings.
pub fn verify_config(jwt: &str, key: &Masterkey) -> Result<VaultConfig, VaultError> {
    let parts: Vec<&str> = jwt.trim().split('.').collect();
    if parts.len() != 3 {
        return Err(VaultError::Damaged);
    }
    let h = json_part(parts[0])?;
    let alg = h.get("alg").and_then(|v| v.as_str()).unwrap_or("");
    let sig = from_base64_url(parts[2]).ok_or(VaultError::Damaged)?;
    let mut raw = key.raw().ok_or(VaultError::Damaged)?;
    let expected = hmac_alg(alg, &raw, format!("{}.{}", parts[0], parts[1]).as_bytes());
    raw.fill(0);
    let expected = expected.ok_or(VaultError::Damaged)?;
    if !ct_eq(&sig, &expected) {
        return Err(VaultError::Damaged);
    }
    let p = json_part(parts[1])?;
    let format = p.get("format").and_then(|v| v.as_i64()).ok_or(VaultError::Damaged)?;
    let combo = p.get("cipherCombo").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let threshold = p.get("shorteningThreshold").and_then(|v| v.as_i64()).filter(|t| (36..=100_000).contains(t)).map(|t| t as usize).unwrap_or(DEFAULT_SHORTENING_THRESHOLD);
    if format != VAULT_FORMAT {
        return Err(VaultError::Format);
    }
    if combo != CIPHER_COMBO {
        return Err(VaultError::Cipher);
    }
    Ok(VaultConfig { format, cipher_combo: combo, shortening_threshold: threshold, jti: p.get("jti").and_then(|v| v.as_str()).unwrap_or("").into() })
}

/// A signed vault.cryptomator token for a new vault.
pub fn new_config_token(key: &Masterkey) -> String {
    let e = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let h = e.encode(br#"{"kid":"masterkeyfile:masterkey.cryptomator","typ":"JWT","alg":"HS256"}"#);
    let payload = serde_json::json!({"jti": new_uuid(), "format": VAULT_FORMAT, "cipherCombo": CIPHER_COMBO, "shorteningThreshold": DEFAULT_SHORTENING_THRESHOLD});
    let p = e.encode(payload.to_string());
    let mut raw = key.raw().unwrap_or([0; 64]);
    let sig = hmac_sha256(&raw, format!("{h}.{p}").as_bytes());
    raw.fill(0);
    format!("{h}.{p}.{}", e.encode(sig))
}

// ---------------------------------------------------------------- the cryptor

/// A file's header: its nonce and content key.
pub struct Header {
    pub nonce: [u8; HEADER_NONCE],
    pub content_key: [u8; 32],
}

impl Drop for Header {
    fn drop(&mut self) {
        self.content_key.fill(0);
    }
}

/// A vault file was changed or damaged (its tag doesn't match), or the vault locked meanwhile.
#[derive(Debug)]
pub struct DataError;

/// Name, directory and content encryption with one vault's keys.
pub struct Cryptor {
    pub key: Masterkey,
}

impl Cryptor {
    pub fn new(key: Masterkey) -> Self {
        Cryptor { key }
    }

    fn keys(&self) -> Option<([u8; 32], [u8; 32])> {
        Some((self.key.mac()?, self.key.enc()?))
    }

    /// "name" in the directory [dir_id] -> "<base64url>.c9r".
    pub fn encrypt_name(&self, name: &str, dir_id: &str) -> Option<String> {
        let (mut mac, mut enc) = self.keys()?;
        let out = siv_encrypt(&mac, &enc, nfc(name).as_bytes(), &[dir_id.as_bytes()]);
        mac.fill(0);
        enc.fill(0);
        Some(base64_url(&out) + C9R)
    }

    /// The cleartext name of "<base64url>.c9r" in [dir_id]; None if it isn't one of this vault's.
    pub fn decrypt_name(&self, ct_name: &str, dir_id: &str) -> Option<String> {
        let b = from_base64_url(ct_name.strip_suffix(C9R)?)?;
        let (mut mac, mut enc) = self.keys()?;
        let out = siv_decrypt(&mac, &enc, &b, &[dir_id.as_bytes()]);
        mac.fill(0);
        enc.fill(0);
        String::from_utf8(out?).ok()
    }

    /// base32(sha1(AES-SIV(dirId))).
    pub fn hash_dir_id(&self, dir_id: &str) -> Option<String> {
        let (mut mac, mut enc) = self.keys()?;
        let out = siv_encrypt(&mac, &enc, dir_id.as_bytes(), &[]);
        mac.fill(0);
        enc.fill(0);
        Some(base32(&sha1(&out)))
    }

    /// "d/AB/CDEF…" for [dir_id], relative to the vault folder.
    pub fn dir_path(&self, dir_id: &str) -> Option<String> {
        let h = self.hash_dir_id(dir_id)?;
        Some(format!("d/{}/{}", &h[..2], &h[2..32]))
    }

    pub fn new_header(&self) -> Header {
        Header { nonce: random_bytes(), content_key: random_bytes() }
    }

    pub fn encrypt_header(&self, h: &Header) -> Option<Vec<u8>> {
        let mut enc = self.key.enc()?;
        let mut payload = [0xFFu8; 40];
        payload[8..].copy_from_slice(&h.content_key);
        let c = aes_gcm::Aes256Gcm::new_from_slice(&enc).ok()?;
        enc.fill(0);
        let nonce = aes_gcm::Nonce::try_from(&h.nonce[..]).ok()?;
        let ct = c.encrypt(&nonce, &payload[..]).ok()?;
        payload.fill(0);
        let mut out = h.nonce.to_vec();
        out.extend(ct);
        Some(out)
    }

    pub fn decrypt_header(&self, b: &[u8]) -> Result<Header, DataError> {
        if b.len() != HEADER_SIZE {
            return Err(DataError);
        }
        let mut enc = self.key.enc().ok_or(DataError)?;
        let c = aes_gcm::Aes256Gcm::new_from_slice(&enc).map_err(|_| DataError)?;
        enc.fill(0);
        let nonce = aes_gcm::Nonce::try_from(&b[..HEADER_NONCE]).map_err(|_| DataError)?;
        let mut p = c.decrypt(&nonce, &b[HEADER_NONCE..]).map_err(|_| DataError)?;
        let mut h = Header { nonce: [0; HEADER_NONCE], content_key: [0; 32] };
        h.nonce.copy_from_slice(&b[..HEADER_NONCE]);
        h.content_key.copy_from_slice(&p[8..40]);
        p.fill(0);
        Ok(h)
    }

    fn aad(chunk: u64, nonce: &[u8]) -> Vec<u8> {
        let mut a = chunk.to_be_bytes().to_vec();
        a.extend_from_slice(nonce);
        a
    }

    /// One chunk: nonce + ciphertext + tag.
    pub fn encrypt_chunk(&self, clear: &[u8], chunk: u64, h: &Header) -> Result<Vec<u8>, DataError> {
        if self.key.destroyed() {
            return Err(DataError);
        }
        let nonce: [u8; CHUNK_NONCE] = random_bytes();
        let c = aes_gcm::Aes256Gcm::new_from_slice(&h.content_key).map_err(|_| DataError)?;
        let n = aes_gcm::Nonce::try_from(&nonce[..]).map_err(|_| DataError)?;
        let ct = c.encrypt(&n, Payload { msg: clear, aad: &Self::aad(chunk, &h.nonce) }).map_err(|_| DataError)?;
        let mut out = nonce.to_vec();
        out.extend(ct);
        Ok(out)
    }

    pub fn decrypt_chunk(&self, ct: &[u8], chunk: u64, h: &Header) -> Result<Vec<u8>, DataError> {
        if self.key.destroyed() || ct.len() < CHUNK_OVERHEAD {
            return Err(DataError);
        }
        let c = aes_gcm::Aes256Gcm::new_from_slice(&h.content_key).map_err(|_| DataError)?;
        let n = aes_gcm::Nonce::try_from(&ct[..CHUNK_NONCE]).map_err(|_| DataError)?;
        c.decrypt(&n, Payload { msg: &ct[CHUNK_NONCE..], aad: &Self::aad(chunk, &h.nonce) }).map_err(|_| DataError)
    }

    /// A whole small file (header + chunks), e.g. dirid.c9r.
    pub fn encrypt_file(&self, clear: &[u8]) -> Result<Vec<u8>, DataError> {
        let h = self.new_header();
        let mut out = self.encrypt_header(&h).ok_or(DataError)?;
        for (i, c) in clear.chunks(CHUNK).enumerate() {
            out.extend(self.encrypt_chunk(c, i as u64, &h)?);
        }
        Ok(out)
    }

    pub fn decrypt_file(&self, ct: &[u8]) -> Result<Vec<u8>, DataError> {
        if ct.len() < HEADER_SIZE {
            return Err(DataError);
        }
        let h = self.decrypt_header(&ct[..HEADER_SIZE])?;
        let mut out = vec![];
        for (i, c) in ct[HEADER_SIZE..].chunks(CT_CHUNK).enumerate() {
            out.extend(self.decrypt_chunk(c, i as u64, &h)?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn siv_round_trip_and_tamper() {
        let mac = [1u8; 32];
        let ctr = [2u8; 32];
        let ct = siv_encrypt(&mac, &ctr, b"hello", &[b"dir"]);
        assert_eq!(siv_decrypt(&mac, &ctr, &ct, &[b"dir"]).unwrap(), b"hello");
        assert!(siv_decrypt(&mac, &ctr, &ct, &[b"other"]).is_none());
        assert_eq!(ct, siv_encrypt(&mac, &ctr, b"hello", &[b"dir"]));
    }

    /// RFC 5297 A.1 (AES-128-SIV) through the same crate: its S2V and CTR are the RFC's.
    #[test]
    fn rfc5297_a1() {
        use aes_siv::KeyInit as _;
        let key = hex("fffefdfc fbfaf9f8 f7f6f5f4 f3f2f1f0 f0f1f2f3 f4f5f6f7 f8f9fafb fcfdfeff");
        let ad = hex("10111213 14151617 18191a1b 1c1d1e1f 20212223 24252627");
        let pt = hex("11223344 55667788 99aabbcc ddee");
        let mut c = aes_siv::siv::Aes128Siv::new_from_slice(&key).unwrap();
        let out = c.encrypt(&[&ad[..]], &pt).unwrap();
        assert_eq!(out, hex("85632d07 c6e8f37f 950acd32 0a2ecc93 40c02b96 90c4dc04 daef7f6a fe5c"));
    }

    /// RFC 3394 4.6: 256-bit key data with a 256-bit KEK.
    #[test]
    fn rfc3394_4_6() {
        let kek: [u8; 32] = hex("000102030405060708090A0B0C0D0E0F101112131415161718191A1B1C1D1E1F").try_into().unwrap();
        let key: [u8; 32] = hex("00112233445566778899AABBCCDDEEFF000102030405060708090A0B0C0D0E0F").try_into().unwrap();
        let w = key_wrap(&kek, &key);
        assert_eq!(w, hex("28C9F404C4B810F4CBCCB35CFB87F8263F5786E2D80ED326CBC7F0E71A99F43BFB988B9B7A02DD21"));
        assert_eq!(key_unwrap(&kek, &w).unwrap(), key);
        let mut bad = w.clone();
        bad[5] ^= 1;
        assert_eq!(key_unwrap(&kek, &bad), Err(VaultError::WrongPassword));
    }

    /// RFC 7914 section 12, first vector (empty password and salt, N=16, r=1, p=1).
    #[test]
    fn rfc7914() {
        let params = scrypt::Params::new(4, 1, 1).unwrap();
        let mut out = [0u8; 64];
        scrypt::scrypt(b"", b"", &params, &mut out).unwrap();
        assert_eq!(out.to_vec(), hex("77d6576238657b203b19ca42c18a0497f16b4844e3074ae8dfdffa3fede21442fcd0069ded0948f8326a753a0fc81f17e8d3e0fb2e0d3628cf35e20c38d18906"));
    }

    #[test]
    fn base32_rfc4648() {
        assert_eq!(base32(b"f"), "MY======");
        assert_eq!(base32(b"foobar"), "MZXW6YTBOI======");
        assert_eq!(base32(b"fooba"), "MZXW6YTB");
    }

    #[test]
    fn masterkey_and_token() {
        let (json, key) = new_masterkey_file("secret", 1024, 8);
        let token = new_config_token(&key);
        let k2 = unlock_masterkey(&json, "secret").unwrap();
        assert_eq!(k2.raw(), key.raw());
        assert_eq!(unlock_masterkey(&json, "wrong").err(), Some(VaultError::WrongPassword));
        let cfg = verify_config(&token, &k2).unwrap();
        assert_eq!(cfg.shortening_threshold, 220);
        assert_eq!(masterkey_file_name(&token).unwrap(), MASTERKEY_FILE);
        let other = Masterkey::new(&[0; 32], &[0; 32]);
        assert_eq!(verify_config(&token, &other).err(), Some(VaultError::Damaged));
        let big = json.replace("\"scryptCostParam\": 1024", "\"scryptCostParam\": 1048576");
        assert_eq!(unlock_masterkey(&big, "secret").err(), Some(VaultError::TooMuchMemory));
    }

    #[test]
    fn sizes() {
        for n in [0u64, 1, 32768, 32769, 100_000] {
            assert_eq!(cleartext_size(ciphertext_size(n)), Some(n));
        }
        assert_eq!(cleartext_size(68 + 10), None);
    }

    /// The masterkey file from Cryptomator's cryptolib tests (MasterkeyFileAccessTest, password
    /// "asd"): scrypt, the key unwrap and the version MAC agree with Cryptomator's own code.
    #[test]
    fn cryptolib_masterkey_file() {
        let j = r#"{"version":3,"scryptSalt":"AAAAAAAAAAA=","scryptCostParam":2,"scryptBlockSize":8,"primaryMasterKey":"mM+qoQ+o0qvPTiDAZYt+flaC3WbpNAx1sTXaUzxwpy0M9Ctj6Tih/Q==","hmacMasterKey":"mM+qoQ+o0qvPTiDAZYt+flaC3WbpNAx1sTXaUzxwpy0M9Ctj6Tih/Q==","versionMac":"iUmRRHITuyJsJbVNqGNw+82YQ4A3Rma7j/y1v0DCVLA="}"#;
        assert!(unlock_masterkey(j, "asd").is_ok());
        assert_eq!(unlock_masterkey(j, "qwe").err(), Some(VaultError::WrongPassword));
    }
}
