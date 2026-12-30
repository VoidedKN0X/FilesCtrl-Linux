// SPDX-License-Identifier: GPL-3.0-only
//! Photo decoding through glycin (the phone's own image loaders, the ones GTK and the file manager
//! use, each running sandboxed): JPEG, PNG, WebP, GIF, HEIC/HEIF, AVIF, TIFF, BMP and ICO (never JPEG XL or a drawing:
//! see picsize.rs), upright (EXIF orientation applied), scaled while decoding when asked, and animations frame by
//! frame (Android's ImageDecoder and AnimatedImageDrawable).

use std::ffi::c_void;
use std::path::Path;

use gtk::{gdk, gio, glib};
use glib::translate::*;

use crate::i18n::t;
use crate::picsize;

#[link(name = "glycin-2")]
unsafe extern "C" {
    fn gly_loader_new(file: *mut gio::ffi::GFile) -> *mut c_void;
    fn gly_loader_new_for_bytes(bytes: *mut glib::ffi::GBytes) -> *mut c_void;
    fn gly_loader_set_accepted_memory_formats(loader: *mut c_void, selection: u32);
    fn gly_loader_load(loader: *mut c_void, error: *mut *mut glib::ffi::GError) -> *mut c_void;
    fn gly_frame_request_new() -> *mut c_void;
    fn gly_frame_request_set_scale(request: *mut c_void, width: u32, height: u32);
    fn gly_image_get_specific_frame(image: *mut c_void, request: *mut c_void, error: *mut *mut glib::ffi::GError) -> *mut c_void;
    fn gly_image_next_frame(image: *mut c_void, error: *mut *mut glib::ffi::GError) -> *mut c_void;
    fn gly_image_get_width(image: *mut c_void) -> u32;
    fn gly_image_get_height(image: *mut c_void) -> u32;
    fn gly_frame_get_delay(frame: *mut c_void) -> i64;
    fn gly_frame_get_width(frame: *mut c_void) -> u32;
    fn gly_frame_get_height(frame: *mut c_void) -> u32;
    fn gly_frame_get_stride(frame: *mut c_void) -> u32;
    fn gly_frame_get_buf_bytes(frame: *mut c_void) -> *mut glib::ffi::GBytes;
    fn gly_frame_get_memory_format(frame: *mut c_void) -> i32;
}

const SEL_R8G8B8A8_PREMULTIPLIED: u32 = 1 << 2;
const SEL_R8G8B8A8: u32 = 1 << 5;
const SEL_R8G8B8: u32 = 1 << 7;

/// A GObject owned here, released when dropped.
struct Obj(*mut c_void);
impl Drop for Obj {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { glib::gobject_ffi::g_object_unref(self.0 as *mut _) };
        }
    }
}
// glycin's objects are thread-safe GObjects; each is used by one thread at a time here.
unsafe impl Send for Obj {}

fn check(p: *mut c_void, err: *mut glib::ffi::GError) -> Result<Obj, String> {
    if p.is_null() {
        let msg = if err.is_null() { "can't decode".to_string() } else { unsafe { glib::Error::from_glib_full(err) }.message().to_string() };
        return Err(msg);
    }
    if !err.is_null() {
        unsafe { glib::ffi::g_error_free(err) };
    }
    Ok(Obj(p))
}

pub const TOO_LARGE: &str = "This picture is too large to show here";
pub const JPEG_XL: &str = "JPEG XL pictures can't be shown";

/// An opened picture: its size and its frames.
pub struct Image {
    img: Obj,
    _loader: Obj,
}

pub enum Source<'a> {
    File(&'a Path),
    Bytes(glib::Bytes),
}

/// Whether the phone's readers may have it, told by its first bytes, never by its name.
fn may_open(src: &Source) -> Result<(), String> {
    let jpeg_xl = match src {
        Source::File(p) => picsize::file_jpeg_xl(p),
        Source::Bytes(b) => picsize::jpeg_xl(b),
    };
    let opens = |most: u64| match src {
        Source::File(p) => picsize::file_opens(p, most),
        Source::Bytes(b) => picsize::opens(b, most),
    };
    if jpeg_xl {
        Err(t(JPEG_XL).into())
    } else if opens(picsize::OWN) {
        Ok(())
    } else if opens(u64::MAX) {
        Err(t(TOO_LARGE).into())
    } else {
        Err("not a kind that opens here".into())
    }
}

pub fn open(src: Source) -> Result<Image, String> {
    may_open(&src)?;
    let loader = unsafe {
        match src {
            Source::File(p) => gly_loader_new(gio::File::for_path(p).to_glib_none().0),
            Source::Bytes(b) => gly_loader_new_for_bytes(b.to_glib_none().0),
        }
    };
    let loader = check(loader, std::ptr::null_mut())?;
    unsafe { gly_loader_set_accepted_memory_formats(loader.0, SEL_R8G8B8A8 | SEL_R8G8B8 | SEL_R8G8B8A8_PREMULTIPLIED) };
    let mut err = std::ptr::null_mut();
    let img = unsafe { gly_loader_load(loader.0, &mut err) };
    let img = Image { img: check(img, err)?, _loader: loader };
    // Only the header was read until here: a picture that would take all the memory isn't decoded.
    let (w, h) = img.size();
    if picsize::pixels(w, h) > picsize::OWN {
        return Err(t(TOO_LARGE).into());
    }
    Ok(img)
}

/// One decoded frame: the picture and how long it shows (0 for a still picture).
pub struct Frame {
    pub texture: gdk::Texture,
    pub delay_us: i64,
}

fn to_frame(f: &Obj) -> Result<Frame, String> {
    unsafe {
        let (w, h, stride) = (gly_frame_get_width(f.0), gly_frame_get_height(f.0), gly_frame_get_stride(f.0));
        let bytes: glib::Bytes = from_glib_none(gly_frame_get_buf_bytes(f.0));
        let format = match gly_frame_get_memory_format(f.0) {
            2 => gdk::MemoryFormat::R8g8b8a8Premultiplied,
            5 => gdk::MemoryFormat::R8g8b8a8,
            7 => gdk::MemoryFormat::R8g8b8,
            x => return Err(format!("memory format {x}")),
        };
        let texture = gdk::MemoryTexture::new(w as i32, h as i32, format, &bytes, stride as usize).upcast();
        Ok(Frame { texture, delay_us: gly_frame_get_delay(f.0) })
    }
}

use gtk::prelude::*;

impl Image {
    /// Upright size.
    pub fn size(&self) -> (u32, u32) {
        unsafe { (gly_image_get_width(self.img.0), gly_image_get_height(self.img.0)) }
    }
    /// The first frame, at most [max_edge] pixels on its longer side (0: full size).
    pub fn frame(&self, max_edge: u32) -> Result<Frame, String> {
        let (w, h) = self.size();
        let _turn = picsize::turn(w, h);
        let req = Obj(unsafe { gly_frame_request_new() });
        if max_edge > 0 && w.max(h) > max_edge {
            let s = max_edge as f64 / w.max(h) as f64;
            unsafe { gly_frame_request_set_scale(req.0, ((w as f64 * s).round() as u32).max(1), ((h as f64 * s).round() as u32).max(1)) };
        }
        let mut err = std::ptr::null_mut();
        let f = check(unsafe { gly_image_get_specific_frame(self.img.0, req.0, &mut err) }, err)?;
        to_frame(&f)
    }
    /// The next frame of an animation (loops at the end).
    pub fn next(&self) -> Result<Frame, String> {
        let mut err = std::ptr::null_mut();
        let f = check(unsafe { gly_image_next_frame(self.img.0, &mut err) }, err)?;
        to_frame(&f)
    }
}

/// A picture scaled so its longer side is at most [max_edge] (0: full size).
pub fn load(src: Source, max_edge: u32) -> Result<gdk::Texture, String> {
    let img = open(src)?;
    // A folder full of very large pictures would take all the memory: those keep their icon.
    if picsize::pixels(img.size().0, img.size().1) > picsize::SENT { return Err(t(TOO_LARGE).into()); }
    img.frame(max_edge).map(|f| f.texture)
}

/// Plays an animation: frames are decoded on a thread of their own, two ahead, and arrive on the
/// main thread. Ends when the receiver is dropped. Nothing arrives for a still picture.
pub fn animate(src_path: Option<std::path::PathBuf>, bytes: Option<glib::Bytes>) -> async_channel::Receiver<Frame> {
    let (tx, rx) = async_channel::bounded::<Frame>(2);
    std::thread::spawn(move || {
        let img = match (&src_path, bytes) {
            (Some(p), _) => open(Source::File(p)),
            (None, Some(b)) => open(Source::Bytes(b)),
            _ => return,
        };
        let Ok(img) = img else { return };
        // Several frames are kept at full size: a very large animation stays on its first one.
        let (w, h) = img.size();
        if picsize::pixels(w, h) > picsize::SENT {
            return;
        }
        let Ok(first) = img.next() else { return };
        if first.delay_us <= 0 {
            return;
        }
        if tx.send_blocking(first).is_err() {
            return;
        }
        // Long animations are decoded as they play, never all at once.
        while let Ok(f) = img.next() {
            if tx.send_blocking(f).is_err() {
                return;
            }
        }
    });
    rx
}
