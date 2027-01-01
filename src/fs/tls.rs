// SPDX-License-Identifier: GPL-3.0-only
//! Certificate checks for FTPS and WebDAV over HTTPS (TlsPin.kt). Before gvfs connects, FilesCtrl
//! looks at the server's certificate itself: one the system trusts is fine; a self-signed one is
//! only used with "Accept self-signed certificates" on, after the user confirmed its SHA-256
//! fingerprint, and never when it no longer matches the confirmed one.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use gtk::gio;
use gtk::prelude::*;

use super::{FsError, R};
use crate::i18n::{f, t};

/// What the server showed.
#[derive(Clone, Debug)]
pub struct Probe {
    /// SHA-256 of the certificate (DER), upper-case hex with colons.
    pub sha256: String,
    /// SHA-1 of the same certificate, upper-case hex without separators: what gvfs shows in its
    /// certificate question, used to tell that it is asking about this very certificate.
    pub sha1: String,
    /// The system trusts it for this host name.
    pub trusted: bool,
}

/// True when the certificate question gvfs asks ([message], which lists the certificate's
/// fingerprint) is about the certificate with these fingerprints (hex, any separators). A question
/// without a fingerprint, or with another one, is not: the connection gvfs opened then shows a
/// different certificate than the one FilesCtrl checked.
pub fn question_is_about(message: &str, sha1: &str, sha256: &str) -> bool {
    let hex = |s: &str| s.chars().filter(|c| c.is_ascii_hexdigit()).map(|c| c.to_ascii_uppercase()).collect::<String>();
    let (sha1, sha256) = (hex(sha1), hex(sha256));
    let mut found = 0;
    for line in message.lines() {
        // The fingerprint is the end of its line: hex digits with spaces or colons between them.
        let tail: String = line.chars().rev().take_while(|c| c.is_ascii_hexdigit() || *c == ' ' || *c == ':').collect::<Vec<_>>().into_iter().rev().collect();
        let h = hex(&tail);
        // The label's own letters can run into the tail ("...(SHA1): AB CD"): keep whole pairs only.
        let digits: String = tail.split(|c| c == ' ' || c == ':').filter(|p| p.len() == 2).collect::<Vec<_>>().concat().to_ascii_uppercase();
        for cand in [h, digits] {
            if cand.len() == 40 || cand.len() == 64 {
                if (cand.len() == 40 && sha1.len() == 40 && cand == sha1) || (cand.len() == 64 && sha256.len() == 64 && cand == sha256) {
                    found += 1;
                    break;
                }
                return false;
            }
        }
    }
    found > 0
}

pub fn hex_colons(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(":")
}

/// The same for showing it: compared by eye, so in groups of four, and a line never ends inside one.
pub fn in_fours(fingerprint: &str) -> String {
    fingerprint.split(':').collect::<Vec<_>>().chunks(4).map(|c| c.join(":")).collect::<Vec<_>>().join(" ")
}

pub fn connect(host: &str, port: u16, timeout: u32) -> R<TcpStream> {
    let addrs: Vec<_> = (host, port).to_socket_addrs().map_err(|_| FsError::new(f("Unknown server address {host}", &[("host", &host)])))?.collect();
    let mut last = None;
    for a in addrs {
        match TcpStream::connect_timeout(&a, Duration::from_secs(timeout.max(1) as u64)) {
            Ok(s) => {
                let _ = s.set_read_timeout(Some(Duration::from_secs(timeout.max(1) as u64)));
                let _ = s.set_write_timeout(Some(Duration::from_secs(timeout.max(1) as u64)));
                return Ok(s);
            }
            Err(e) => last = Some(e),
        }
    }
    Err(FsError::new(match last {
        Some(e) if e.kind() == std::io::ErrorKind::TimedOut => t("The server stopped responding").to_string(),
        _ => f("Couldn't reach {host} on port {port}", &[("host", &host), ("port", &port)]),
    }))
}

/// Connects to [host]:[port] (after FTP's AUTH TLS when [ftp_explicit]) and reads the certificate.
pub fn probe(host: &str, port: u16, ftp_explicit: bool, timeout: u32) -> R<Probe> {
    let tcp = connect(host, port, timeout)?;
    if ftp_explicit {
        let mut r = BufReader::new(tcp.try_clone().map_err(|e| FsError::new(crate::plain::cause(&e.to_string())))?);
        let mut w = tcp.try_clone().map_err(|e| FsError::new(crate::plain::cause(&e.to_string())))?;
        read_ftp_reply(&mut r)?;
        w.write_all(b"AUTH TLS\r\n").map_err(|e| FsError::new(crate::plain::cause(&e.to_string())))?;
        let code = read_ftp_reply(&mut r)?;
        if code != 234 {
            return Err(FsError::new(f("{what} failed: TLS error ({error})", &[("what", &t("Connecting")), ("error", &format!("AUTH TLS {code}"))])));
        }
    }
    let sock = gio::Socket::from_fd(std::os::fd::OwnedFd::from(tcp)).map_err(|e| FsError::new(crate::plain::cause(&e.to_string())))?;
    let conn = sock.connection_factory_create_connection();
    let identity = gio::NetworkAddress::new(host, port);
    let tls = gio::TlsClientConnection::new(&conn, Some(&identity)).map_err(|e| FsError::new(f("{what} failed: TLS error ({error})", &[("what", &t("Connecting")), ("error", &e)])))?;
    // Accept anything here: this only looks; whether to trust it is decided below.
    tls.connect_accept_certificate(|_, _, _| true);
    tls.handshake(gio::Cancellable::NONE).map_err(|e| FsError::new(f("{what} failed: TLS error ({error})", &[("what", &t("Connecting")), ("error", &e)])))?;
    let cert = tls.peer_certificate().ok_or_else(|| FsError::new(t("Certificate not trusted yet")))?;
    let errors = tls.peer_certificate_errors();
    let der: Vec<u8> = cert.certificate().map(|b| b.to_vec()).unwrap_or_default();
    use sha2::Digest;
    let sha = sha2::Sha256::digest(&der);
    let _ = tls.close(gio::Cancellable::NONE);
    let sha1: String = sha1::Sha1::digest(&der).iter().map(|x| format!("{x:02X}")).collect();
    Ok(Probe { sha256: hex_colons(&sha), sha1, trusted: errors.is_empty() })
}

fn read_ftp_reply(r: &mut impl BufRead) -> R<u32> {
    let mut first = String::new();
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).map_err(|_| FsError::new(t("The server stopped responding")))? == 0 {
            return Err(FsError::new(t("Connection closed")));
        }
        if first.is_empty() {
            first = line.clone();
        }
        // Multi-line replies end with "NNN " (code and a space).
        if line.len() >= 4 && line.as_bytes()[3] == b' ' && line[..3] == first[..3.min(first.len())] {
            break;
        }
        if first.len() >= 4 && first.as_bytes()[3] == b' ' {
            break;
        }
    }
    first.get(..3).and_then(|c| c.parse().ok()).ok_or_else(|| FsError::new(t("Connection closed")))
}

#[cfg(test)]
mod tests {
    use super::question_is_about;

    const SHA1: &str = "0A1B2C3D4E5F60718293A4B5C6D7E8F901234567";
    const SHA256: &str = "AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99";

    fn gvfs(fp: &str) -> String {
        format!("The site's identity can't be verified.\nCertificate information:\n\tIdentity: nas.example.org\n\tVerified by: nas.example.org\n\tExpires: 01/02/2030\n\tFingerprint (SHA1): {fp}\nAre you really sure you would like to continue?")
    }

    #[test]
    fn the_checked_certificate_is_accepted() {
        assert!(question_is_about(&gvfs("0A 1B 2C 3D 4E 5F 60 71 82 93 A4 B5 C6 D7 E8 F9 01 23 45 67"), SHA1, SHA256));
        assert!(question_is_about(&gvfs("0a:1b:2c:3d:4e:5f:60:71:82:93:a4:b5:c6:d7:e8:f9:01:23:45:67"), SHA1, SHA256));
        // A later gvfs that shows SHA-256, and a translated label.
        assert!(question_is_about("Vingerafdruk (SHA-256): AA BB CC DD EE FF 00 11 22 33 44 55 66 77 88 99 AA BB CC DD EE FF 00 11 22 33 44 55 66 77 88 99", SHA1, SHA256));
    }

    #[test]
    fn another_certificate_or_none_is_refused() {
        assert!(!question_is_about(&gvfs("FF 1B 2C 3D 4E 5F 60 71 82 93 A4 B5 C6 D7 E8 F9 01 23 45 67"), SHA1, SHA256));
        assert!(!question_is_about("Continue anyway?", SHA1, SHA256));
        assert!(!question_is_about(&gvfs(""), SHA1, SHA256));
        assert!(!question_is_about(&gvfs("0A 1B 2C"), SHA1, SHA256));
        // Nothing known about the checked certificate: never accept.
        assert!(!question_is_about(&gvfs("0A 1B 2C 3D 4E 5F 60 71 82 93 A4 B5 C6 D7 E8 F9 01 23 45 67"), "", ""));
        // One matching line does not excuse a second, different certificate.
        let two = format!("{}\n\tFingerprint (SHA1): FF 1B 2C 3D 4E 5F 60 71 82 93 A4 B5 C6 D7 E8 F9 01 23 45 67", gvfs("0A 1B 2C 3D 4E 5F 60 71 82 93 A4 B5 C6 D7 E8 F9 01 23 45 67"));
        assert!(!question_is_about(&two, SHA1, SHA256));
    }
}
