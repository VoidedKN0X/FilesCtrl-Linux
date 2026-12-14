// SPDX-License-Identifier: GPL-3.0-only
//! The built-in viewers (FileViewers.kt, ImageViewerScreen.kt), the text editor (EditorScreen.kt)
//! and file thumbnails. Everything is read through the file's own file system, so it works the
//! same for files on this phone, on servers, in archives and in vaults.

pub mod audio;
pub mod decode;
pub mod editor;
pub mod exif;
pub mod hex;
pub mod image;
pub mod pdf;
pub mod thumbs;
pub mod zoom;

use adw::prelude::*;

use crate::fs::{FileEntry, R, registry};
use crate::i18n::f;

/// The path as people read it: a folder on this phone, smb://nas/share/… for a server, and the
/// archive's or vault's own path followed by the path inside it.
pub fn display_path(vfs: &str, path: &str) -> String {
    if let Some(id) = vfs.strip_prefix(registry::NET) {
        if let Some(s) = crate::data::servers::get_plain(id) {
            return s.url(path);
        }
    }
    if let Some(l) = crate::fs::archive::archive_of(vfs) {
        return format!("{}{}", display_path(&l.vfs, &l.path), if path == "/" { "" } else { path });
    }
    if let Some(l) = crate::fs::crypto::folder_of(vfs) {
        return format!("{}{}", display_path(&l.vfs, &l.path), if path == "/" { "" } else { path });
    }
    if let Some(uri) = vfs.strip_prefix(registry::GIO) {
        return format!("{}{}", uri.trim_end_matches('/'), path);
    }
    path.to_string()
}

/// A file's bytes, at most [max]; [too_large] as the error past it.
pub fn read_bytes(e: &FileEntry, max: u64, too_large: &str) -> R<Vec<u8>> {
    let v = registry::get(&e.vfs)?;
    let b = crate::fs::read_all(&*v, &e.path, max)?;
    if b.len() as u64 > max {
        return Err(crate::fs::FsError::new(too_large));
    }
    Ok(b)
}

/// A viewer page: a header bar with the back button, the title and a subtitle.
pub fn frame(title: &str, subtitle: Option<&str>, tag: &str) -> (adw::NavigationPage, adw::ToolbarView, adw::HeaderBar, adw::WindowTitle) {
    let tv = adw::ToolbarView::new();
    let hb = adw::HeaderBar::new();
    let wt = adw::WindowTitle::new(title, subtitle.unwrap_or(""));
    hb.set_title_widget(Some(&wt));
    tv.add_top_bar(&hb);
    let page = adw::NavigationPage::builder().title(title).tag(tag).child(&tv).build();
    (page, tv, hb, wt)
}

/// "Couldn't open {name}" with the reason under it (ViewerError).
pub fn error_view(name: &str, message: &str) -> gtk::Box {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 6);
    b.set_valign(gtk::Align::Center);
    b.set_halign(gtk::Align::Center);
    b.set_vexpand(true);
    b.set_margin_start(24);
    b.set_margin_end(24);
    b.append(&gtk::Label::builder().label(f("Couldn't open {name}", &[("name", &name)])).wrap(true).justify(gtk::Justification::Center).css_classes(["title-4"]).build());
    b.append(&gtk::Label::builder().label(message).wrap(true).justify(gtk::Justification::Center).css_classes(["dim-label"]).build());
    b
}

pub fn spinner() -> gtk::Widget {
    let s = adw::Spinner::new();
    s.set_size_request(32, 32);
    s.set_halign(gtk::Align::Center);
    s.set_valign(gtk::Align::Center);
    s.set_vexpand(true);
    s.upcast()
}

/// Whether nothing may be changed where [e] is (read-only servers, archives).
pub fn read_only(e: &FileEntry) -> bool {
    e.vfs.starts_with(crate::fs::archive::PREFIX) || registry::get(&e.vfs).map(|v| v.read_only()).unwrap_or(true)
}

/// A temporary copy in the cache (audio from archives and vaults), deleted when dropped.
pub struct TempCopy(pub std::path::PathBuf);
impl Drop for TempCopy {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
