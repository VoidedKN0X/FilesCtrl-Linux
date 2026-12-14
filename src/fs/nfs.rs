// SPDX-License-Identifier: GPL-3.0-only
//! NFS servers through libnfs (NfsVfs.kt, NfsSession.kt). STUB: filled in by the NFS/SFTP work.

use super::{FileEntry, FsError, R, Sink, Source, Space, Vfs};
use crate::data::servers::NetServer;

pub struct NfsVfs {
    server: NetServer,
}

impl NfsVfs {
    pub fn new(server: NetServer) -> Self {
        NfsVfs { server }
    }
}

/// The exports a server offers (mount protocol), for "List the server's exports".
pub fn list_exports(_host: &str, _timeout: u32) -> R<Vec<String>> {
    Err(FsError::unsupported())
}

/// NFS servers that answer on this network ("Find NFS servers"); only when the user asks.
pub fn find_servers() -> Vec<String> {
    vec![]
}

impl Vfs for NfsVfs {
    fn id(&self) -> String {
        super::registry::net_id(&self.server.id)
    }
    fn title(&self) -> String {
        self.server.title()
    }
    fn is_remote(&self) -> bool {
        true
    }
    fn read_only(&self) -> bool {
        self.server.read_only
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
