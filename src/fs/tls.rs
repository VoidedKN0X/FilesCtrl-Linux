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
    /// The system trusts it for this host name.
    pub trusted: bool,
}

pub fn hex_colons(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(":")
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
        let mut r = BufReader::new(tcp.try_clone().map_err(|e| FsError::new(e.to_string()))?);
        let mut w = tcp.try_clone().map_err(|e| FsError::new(e.to_string()))?;
        read_ftp_reply(&mut r)?;
        w.write_all(b"AUTH TLS\r\n").map_err(|e| FsError::new(e.to_string()))?;
        let code = read_ftp_reply(&mut r)?;
        if code != 234 {
            return Err(FsError::new(f("{what} failed: TLS error ({error})", &[("what", &t("Connecting")), ("error", &format!("AUTH TLS {code}"))])));
        }
    }
    let sock = gio::Socket::from_fd(std::os::fd::OwnedFd::from(tcp)).map_err(|e| FsError::new(e.to_string()))?;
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
    Ok(Probe { sha256: hex_colons(&sha), trusted: errors.is_empty() })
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
