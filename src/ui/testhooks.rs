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
        // jobs:<file> — copies and moves one after the other, each line "mv|cp|un (unpack) from>>to keep|replace|skip",
        // "again" (Try again) or "mode x" (written to <file>.mode, for the stand-in server).
        #[cfg(feature = "testhooks")]
        "jobs" => {
            let file = arg.to_string();
            std::thread::spawn(move || {
                let put = |id: &str, type_, port, path: &str| {
                    let s = crate::data::servers::NetServer { id: id.into(), type_, host: "127.0.0.1".into(), port, path: path.into(), username: "alice".into(), password: "example-pw".into(), http_accepted_host: "127.0.0.1".into(), timeout_sec: 8, ..Default::default() };
                    crate::fs::registry::put(id, std::sync::Arc::new(crate::fs::gio_vfs::GioVfs::server(s)));
                };
                put("tdav", crate::data::servers::Proto::WebDav, 28410, "dav");
                put("tdav2", crate::data::servers::Proto::WebDav, 28410, "dav/two");
                let mut last = None;
                for l in std::fs::read_to_string(&file).unwrap_or_default().lines() {
                    let w: Vec<&str> = l.split_whitespace().collect();
                    let before: Vec<u64> = crate::ops::tasks().iter().map(|t| t.id).collect();
                    match w.as_slice() {
                        ["mode", m] => {
                            let _ = std::fs::write(format!("{file}.mode"), m);
                            continue;
                        }
                        // Someone else puts another file of the same name and size there.
                        ["other"] => {
                            let b = file.rsplit_once('/').map(|x| x.0).unwrap_or(".");
                            eprintln!("TEST other file: {:?}", std::fs::copy(format!("{b}/box/here/z/same.bin"), format!("{b}/box/dav/same.bin")));
                            continue;
                        }
                        ["rm", place] => {
                            let Some(a) = Location::from_key(place) else { continue };
                            match crate::fs::registry::get(&a.vfs).and_then(|v| v.stat(&a.path)) {
                                Ok(e) => drop(crate::ops::delete(vec![e], false)),
                                Err(e) => {
                                    eprintln!("TEST {l}: not there: {e}");
                                    continue;
                                }
                            }
                        }
                        ["again"] => crate::ops::retry(last.unwrap_or(0)),
                        [what, places, how] => {
                            let Some((a, b)) = places.split_once(">>") else { continue };
                            let (Some(a), Some(b)) = (Location::from_key(a), Location::from_key(b)) else { continue };
                            let e = match crate::fs::registry::get(&a.vfs).and_then(|v| v.stat(&a.path)) {
                                Ok(e) => e,
                                Err(e) => {
                                    eprintln!("TEST {l}: no source: {e}");
                                    continue;
                                }
                            };
                            let c = match *how {
                                "replace" => crate::ops::Conflict::Replace,
                                "skip" => crate::ops::Conflict::Skip,
                                _ => crate::ops::Conflict::KeepBoth,
                            };
                            if *what == "un" {
                                drop(crate::ops::extract(e, b));
                            } else {
                                crate::ops::paste(vec![e], b, *what == "mv", c);
                            }
                        }
                        _ => continue,
                    }
                    let started = std::time::Instant::now();
                    loop {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                        let Some(v) = crate::ops::tasks().into_iter().find(|t| !before.contains(&t.id)) else { break };
                        if v.state != crate::ops::State::Running {
                            eprintln!("TEST {:.1} s {l}: {:?} {} {:?}", started.elapsed().as_secs_f32(), v.state, v.error.unwrap_or_default(), v.warnings);
                            last = Some(v.id);
                            break;
                        }
                    }
                }
                eprintln!("TEST jobs done");
            });
        }
        "places" => w.select_tab("places"),
        #[cfg(feature = "testhooks")]
        "between" => {
            gtk::glib::timeout_add_local(std::time::Duration::from_secs(1), || {
                if crate::data::lock::enabled() && crate::data::lock::key().is_none() {
                    return gtk::glib::ControlFlow::Continue;
                }
                say_between();
                gtk::glib::ControlFlow::Break
            });
        }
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

/// FILESCTRL_TEST_BETWEEN=1: while the lock is being turned off, a vault password and a server are saved; are they readable afterwards?
#[cfg(feature = "testhooks")]
pub fn save_between() {
    if std::env::var("FILESCTRL_TEST_BETWEEN").is_ok() {
        let a = crate::data::vaultpw::save("between", "made-up-1");
        let s = crate::data::servers::NetServer { id: "between".into(), name: "Between".into(), host: "192.0.2.1".into(), password: "made-up-2".into(), ..Default::default() };
        println!("TEST between: saved {:?} {:?}", a, crate::data::servers::save(&s));
    }
}

#[cfg(feature = "testhooks")]
pub fn saved_between() {
    if std::env::var("FILESCTRL_TEST_BETWEEN").is_ok() {
        say_between();
    }
}

/// (Also FILESCTRL_PAGE=between, after an unlock.)
#[cfg(feature = "testhooks")]
fn say_between() {
    println!("TEST between: lock {}, vault {:?}, server {:?}", crate::data::lock::enabled(), crate::data::vaultpw::get("between"), crate::data::servers::get("between").map(|s| s.password));
}
