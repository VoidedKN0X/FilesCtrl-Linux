// SPDX-License-Identifier: GPL-3.0-only
//! Screens only a tap reaches, opened directly for checking on a device (FILESCTRL_PAGE=…, test
//! runs only): view:<path>, pdf:<path>, hex:<path>, audio:<path>, edit:<path>, props:<path>,
//! checksum:<path>, select:<name>[,<name>…], menu:more|sort|select|item:<name>, analyse, sync,
//! picker, compress:<name>, batch:<name>,<name>…, places.

use crate::fs::{FileEntry, Location, registry};
use crate::ui::window::Window;

fn entry(path: &str) -> Option<FileEntry> {
    registry::get(crate::fs::local::ID).ok()?.stat(path).ok()
}

pub fn open(w: &Window, name: &str) {
    if !crate::test_mode() {
        return;
    }
    let (kind, arg) = name.split_once(':').unwrap_or((name, ""));
    let b = crate::ui::tabs::focused();
    match kind {
        "view" => {
            if let Some(e) = entry(arg) {
                crate::viewer::image::open(w, vec![e], 0);
            }
        }
        "pdf" => {
            if let Some(e) = entry(arg) {
                crate::viewer::pdf::open(w, &e);
            }
        }
        "hex" => {
            if let Some(e) = entry(arg) {
                crate::viewer::hex::open(w, &e);
            }
        }
        "audio" => {
            if let Some(e) = entry(arg) {
                crate::viewer::audio::open(w, &e);
            }
        }
        "edit" => {
            if let Some(e) = entry(arg) {
                crate::viewer::editor::open(w, &e);
            }
        }
        "props" => {
            if let Some(e) = entry(arg) {
                crate::ui::dialogs::properties(w, e, std::rc::Rc::new(|| {}));
            }
        }
        "checksum" => {
            if let Some(e) = entry(arg) {
                crate::ui::checksum::open(w, &e);
            }
        }
        "analyse" => {
            if let Some(b) = b {
                crate::ui::analyser::open(w, b.location());
            }
        }
        "sync" => {
            if let Some(b) = b {
                crate::ui::sync::open(w, b.location());
            }
        }
        "picker" => crate::ui::picker::pick_folder(w, "Test", "OK", None, true, std::rc::Rc::new(|_l: Location| {})),
        "places" => w.select_tab("places"),
        "setlock" => {
            let (w2, pin) = (w.clone(), arg.to_string());
            crate::rt::spawn_local(async move {
                let ok = crate::rt::run(crate::data::lock::set_up(pin)).await;
                crate::rt::thread(|| {
                    crate::data::servers::rewrap(None, crate::data::lock::key());
                    crate::data::vaultpw::rewrap(None, crate::data::lock::key());
                })
                .await;
                w2.toast(if ok { "lock on" } else { "lock failed" });
            });
        }
        "lock" => w.show_lock(),
        "unlock" => {
            let (w2, pin) = (w.clone(), arg.to_string());
            crate::rt::spawn_local(async move {
                let r = crate::rt::run(crate::data::lock::unlock_with_pin(pin)).await;
                if r == crate::data::lock::PinResult::Ok {
                    crate::data::lock::unlocked();
                    if let Some(p) = w2.nav().find_page("lock") {
                        w2.nav().remove(&p);
                    }
                    w2.unlocked();
                } else {
                    w2.toast(&format!("{r:?}"));
                }
            });
        }
        "loc" => {
            if let Some(l) = Location::from_key(arg) {
                w.select_tab("files");
                crate::ui::tabs::open_location(l);
            }
        }
        _ => {
            if let Some(b) = b {
                b.test_hook(kind, arg);
            }
        }
    }
}
