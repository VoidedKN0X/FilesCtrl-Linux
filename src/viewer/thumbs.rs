// SPDX-License-Identifier: GPL-3.0-only
//! Thumbnails for the file list and grid: photos and videos on this phone (from the shared
//! freedesktop thumbnail store ~/.cache/thumbnails when it has an up-to-date one, otherwise made
//! here: photos through glycin, scaled while decoding; videos as a frame from GStreamer), and
//! photos on servers up to 25 MB when "Thumbnails on network locations" is on. Never for files in
//! vaults or archives. Kept in memory only (a small LRU), made by a few worker threads, newest
//! request first so what's on screen comes first.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};

use gst::prelude::*;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use md5::Digest;

use crate::fs::{FileEntry, mime, registry};

const LOADERS: usize = 3;
const KEEP: usize = 400;
/// Photos on servers are read for a thumbnail only up to this size.
pub const NETWORK_MAX: u64 = 25 * 1024 * 1024;

type Key = (String, String, i64, u64, i32);

fn key(e: &FileEntry, size: i32) -> Key {
    (e.vfs.clone(), e.path.clone(), e.modified, e.size, size)
}

/// Whether a thumbnail is tried for [e] at all.
pub fn wanted(e: &FileEntry) -> bool {
    if e.is_dir || e.vfs.starts_with(crate::fs::crypto::PREFIX) || e.vfs.starts_with(crate::fs::archive::PREFIX) {
        return false;
    }
    let image = mime::is_image(e);
    if e.vfs == crate::fs::local::ID {
        return image || mime::is_video(e);
    }
    image && e.size <= NETWORK_MAX && crate::data::settings::load().network_thumbnails
}

// ---------- The memory cache (main thread) ----------

#[derive(Default)]
struct Mem {
    map: HashMap<Key, gdk::Texture>,
    order: VecDeque<Key>,
    failed: HashSet<Key>,
    waiting: HashMap<Key, Vec<Box<dyn FnOnce(Option<gdk::Texture>)>>>,
}

thread_local! {
    static MEM: RefCell<Mem> = RefCell::new(Mem::default());
}

/// The thumbnail of [e] at [size] pixels (logical; sharp on scaled screens); [done] gets it, or
/// None when there is none. Calls back on the main thread, right away when it's cached.
pub fn request(entry: &FileEntry, size: i32, done: impl FnOnce(Option<gdk::Texture>) + 'static) {
    if !wanted(entry) {
        done(None);
        return;
    }
    let k = key(entry, size);
    let hit = MEM.with(|m| {
        let mut m = m.borrow_mut();
        if let Some(t) = m.map.get(&k).cloned() {
            m.order.retain(|x| x != &k);
            m.order.push_back(k.clone());
            return Some(Some(t));
        }
        if m.failed.contains(&k) {
            return Some(None);
        }
        None
    });
    if let Some(t) = hit {
        done(t);
        return;
    }
    let first = MEM.with(|m| {
        let mut m = m.borrow_mut();
        let w = m.waiting.entry(k.clone()).or_default();
        w.push(Box::new(done));
        w.len() == 1
    });
    if !first {
        return;
    }
    let (tx, rx) = async_channel::bounded::<Option<SendTex>>(1);
    submit(Job { entry: entry.clone(), px: (size * 2).clamp(64, 512) as u32, tx });
    glib::MainContext::default().spawn_local(async move {
        // A closed channel: the job was dropped (fast scrolling, the app locked), not failed.
        let got = rx.recv().await;
        let dropped = got.is_err();
        let t = got.ok().flatten().map(|s| s.0);
        let list = MEM.with(|m| {
            let mut m = m.borrow_mut();
            match &t {
                Some(t) => {
                    m.map.insert(k.clone(), t.clone());
                    m.order.push_back(k.clone());
                    while m.order.len() > KEEP {
                        if let Some(old) = m.order.pop_front() {
                            m.map.remove(&old);
                        }
                    }
                }
                None if !dropped => {
                    m.failed.insert(k.clone());
                }
                None => {}
            }
            m.waiting.remove(&k).unwrap_or_default()
        });
        for f in list {
            f(t.clone());
        }
    });
}

/// Forgets every thumbnail (the app locked).
pub fn clear() {
    MEM.with(|m| {
        let mut m = m.borrow_mut();
        m.map.clear();
        m.order.clear();
        m.failed.clear();
    });
    QUEUE.0.lock().unwrap().clear();
}

// ---------- The loaders ----------

struct SendTex(gdk::Texture);
// Textures are immutable and may be handed between threads.
unsafe impl Send for SendTex {}

struct Job {
    entry: FileEntry,
    px: u32,
    tx: async_channel::Sender<Option<SendTex>>,
}

static QUEUE: (Mutex<Vec<Job>>, Condvar) = (Mutex::new(Vec::new()), Condvar::new());
static STARTED: std::sync::Once = std::sync::Once::new();

fn submit(job: Job) {
    STARTED.call_once(|| {
        for i in 0..LOADERS {
            let _ = std::thread::Builder::new().name(format!("filesctrl-thumbs-{i}")).spawn(|| {
                loop {
                    let job = {
                        let mut q = QUEUE.0.lock().unwrap();
                        while q.is_empty() {
                            q = QUEUE.1.wait(q).unwrap();
                        }
                        // Newest first: what's on screen now.
                        q.pop().unwrap()
                    };
                    let t = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| load_blocking(&job.entry, job.px))).ok().flatten();
                    let _ = job.tx.send_blocking(t.map(SendTex));
                }
            });
        }
    });
    let mut q = QUEUE.0.lock().unwrap();
    // Far too many waiting means fast scrolling: the oldest are dropped (they get no thumbnail now).
    if q.len() > 200 {
        q.drain(..100);
    }
    q.push(job);
    QUEUE.1.notify_one();
}

fn load_blocking(e: &FileEntry, px: u32) -> Option<gdk::Texture> {
    if e.vfs == crate::fs::local::ID {
        let path = Path::new(&e.path);
        if let Some(t) = from_store(path, e.modified / 1000, px) {
            return Some(t);
        }
        if mime::is_video(e) {
            return video_frame(path, px);
        }
        return super::decode::load(super::decode::Source::File(path), px).ok();
    }
    // A server (gvfs or FilesCtrl's own clients): the whole picture is read, then scaled.
    if e.size > NETWORK_MAX {
        return None;
    }
    let v = registry::get(&e.vfs).ok()?;
    let b = crate::fs::read_all(&*v, &e.path, NETWORK_MAX).ok()?;
    if b.len() as u64 > NETWORK_MAX {
        return None;
    }
    super::decode::load(super::decode::Source::Bytes(glib::Bytes::from_owned(b)), px).ok()
}

// ---------- The freedesktop thumbnail store (read only) ----------

fn store_dir() -> PathBuf {
    glib::user_cache_dir().join("thumbnails")
}

pub fn md5_hex(data: &[u8]) -> String {
    md5::Md5::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// The tEXt value of [key] in a PNG.
pub fn text_of(png: &[u8], key: &str) -> Option<String> {
    let mut i = 8;
    while i + 8 <= png.len() {
        let len = u32::from_be_bytes(png[i..i + 4].try_into().ok()?) as usize;
        let ty = &png[i + 4..i + 8];
        if ty == b"IDAT" {
            return None;
        }
        if ty == b"tEXt" {
            let body = png.get(i + 8..i + 8 + len)?;
            if let Some(z) = body.iter().position(|b| *b == 0) {
                if &body[..z] == key.as_bytes() {
                    return Some(String::from_utf8_lossy(&body[z + 1..]).to_string());
                }
            }
        }
        i += 12 + len;
    }
    None
}

/// An up-to-date thumbnail other apps (or the file manager before) stored for [path].
fn from_store(path: &Path, mtime_s: i64, px: u32) -> Option<gdk::Texture> {
    let uri = gio::File::for_path(path).uri().to_string();
    let name = format!("{}.png", md5_hex(uri.as_bytes()));
    let dirs: &[&str] = if px <= 128 { &["normal", "large", "x-large"] } else if px <= 256 { &["large", "x-large", "normal"] } else { &["x-large", "large"] };
    for d in dirs {
        let f = store_dir().join(d).join(&name);
        let Ok(bytes) = std::fs::read(&f) else { continue };
        if text_of(&bytes, "Thumb::MTime").and_then(|m| m.parse::<i64>().ok()) != Some(mtime_s) {
            continue;
        }
        if !crate::picsize::opens(&bytes, crate::picsize::OWN) {
            continue;
        }
        if let Ok(t) = gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)) {
            return Some(t);
        }
    }
    None
}

// ---------- Video frames ----------

/// A frame from a third into the video (at most a second in), upright, at most [px] on its longer side.
fn video_frame(path: &Path, px: u32) -> Option<gdk::Texture> {
    if gst::init().is_err() {
        return None;
    }
    let pb = gst::ElementFactory::make("playbin").build().ok()?;
    // (One small picture: the phone's video chip hangs on some films at the jump, and has room for a few at a time only.)
    super::hwseek::watch(&pb, true);
    pb.set_property("uri", gio::File::for_path(path).uri().to_string());
    let sink = gst::ElementFactory::make("fakesink").property("enable-last-sample", true).property("sync", false).build().ok()?;
    pb.set_property("video-sink", &sink);
    pb.set_property("audio-sink", &gst::ElementFactory::make("fakesink").build().ok()?);
    if let Ok(flip) = gst::ElementFactory::make("videoflip").property_from_str("video-direction", "auto").build() {
        pb.set_property("video-filter", &flip);
    }
    let stop = |pb: &gst::Element| {
        let _ = pb.set_state(gst::State::Null);
    };
    if pb.set_state(gst::State::Paused).is_err() {
        stop(&pb);
        return None;
    }
    if pb.state(gst::ClockTime::from_seconds(10)).0.is_err() {
        stop(&pb);
        return None;
    }
    if let Some(d) = pb.query_duration::<gst::ClockTime>() {
        let at = gst::ClockTime::from_mseconds((d.mseconds() / 3).min(1000));
        if at.mseconds() > 0 && pb.seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT, at).is_ok() {
            let _ = pb.state(gst::ClockTime::from_seconds(10));
        }
    }
    let caps = gst::Caps::builder("video/x-raw").field("format", "RGBA").build();
    let sample = pb.emit_by_name::<Option<gst::Sample>>("convert-sample", &[&caps]);
    stop(&pb);
    let sample = sample?;
    let s = sample.caps()?.structure(0)?.to_owned();
    let (w, h) = (s.get::<i32>("width").ok()? as usize, s.get::<i32>("height").ok()? as usize);
    let buf = sample.buffer()?.map_readable().ok()?;
    let stride = if h > 0 { buf.size() / h } else { w * 4 };
    if stride < w * 4 {
        return None;
    }
    Some(scale_rgba(buf.as_slice(), w, h, stride, px))
}

/// Box-filtered downscale of RGBA pixels to at most [max_edge] on the longer side.
pub fn scale_rgba(px: &[u8], w: usize, h: usize, stride: usize, max_edge: u32) -> gdk::Texture {
    let s = if max_edge > 0 && w.max(h) > max_edge as usize { max_edge as f64 / w.max(h) as f64 } else { 1.0 };
    let (tw, th) = (((w as f64 * s).round() as usize).max(1), ((h as f64 * s).round() as usize).max(1));
    let mut out = vec![0u8; tw * th * 4];
    for y in 0..th {
        let (y0, y1) = (y * h / th, ((y + 1) * h / th).max(y * h / th + 1).min(h));
        for x in 0..tw {
            let (x0, x1) = (x * w / tw, ((x + 1) * w / tw).max(x * w / tw + 1).min(w));
            let mut acc = [0u32; 4];
            let mut n = 0;
            for yy in y0..y1 {
                let row = &px[yy * stride..];
                for xx in x0..x1 {
                    for c in 0..4 {
                        acc[c] += row[xx * 4 + c] as u32;
                    }
                    n += 1;
                }
            }
            for c in 0..4 {
                out[(y * tw + x) * 4 + c] = (acc[c] / n.max(1)) as u8;
            }
        }
    }
    gdk::MemoryTexture::new(tw as i32, th as i32, gdk::MemoryFormat::R8g8b8a8, &glib::Bytes::from_owned(out), tw * 4).upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_names_and_png_text() {
        assert_eq!(md5_hex(b"file:///home/alex/photos/me.png"), "6a0ebfbd312dbc9cfceb9649843fa039");
        // A PNG with one tEXt chunk before IDAT.
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        let body = b"Thumb::MTime\x00123";
        png.extend((body.len() as u32).to_be_bytes());
        png.extend(b"tEXt");
        png.extend(body);
        png.extend([0, 0, 0, 0]);
        png.extend([0, 0, 0, 0]);
        png.extend(b"IDAT");
        assert_eq!(text_of(&png, "Thumb::MTime").as_deref(), Some("123"));
        assert_eq!(text_of(&png, "Thumb::URI"), None);
    }

    #[test]
    fn which_files() {
        let mut e = FileEntry::new("local", "/x/a.jpg", false, 10, 0);
        assert!(wanted(&e));
        e.vfs = "crypt:local|/v".into();
        assert!(!wanted(&e));
        e.vfs = "arc:local|/a.zip".into();
        assert!(!wanted(&e));
        let f = FileEntry::new("local", "/x/a.txt", false, 10, 0);
        assert!(!wanted(&f));
    }
}
