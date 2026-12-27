// SPDX-License-Identifier: GPL-3.0-only
//! Settings (SettingsScreen.kt, BackupSection.kt): appearance, privacy and security with the app
//! lock, Cryptomator vaults, files, FilesCtrl as the default file manager, notifications, backing up
//! and restoring the settings, and the saved servers in other apps' file choosers.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::data::backup::{self, BackupError};
use crate::data::settings::{self, LOCK_TIMEOUTS, VAULT_TIMEOUTS};
use crate::data::{defaults, lock, servers, vaultpw};
use crate::events::{self, Event};
use crate::i18n::{f, plural, t};
use crate::rt;
use crate::ui::widgets::*;
use crate::ui::window::Window;

pub fn sub_page(title: &str, tag: &str, child: &impl IsA<gtk::Widget>) -> adw::NavigationPage {
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&BackBar::new(title, None, None).hb);
    tv.set_content(Some(child));
    adw::NavigationPage::builder().title(title).name(tag).child(&tv).build()
}

pub fn page(win: &Window) -> adw::NavigationPage {
    let col = column();
    build(win, &col);
    let page = sub_page(t("Settings"), "settings", &scrolled(&col));
    let (w, c) = (win.clone(), col.clone());
    page.connect_showing(move |_| {
        clear(&c);
        build(&w, &c);
    });
    for e in [Event::Settings, Event::Lock, Event::Servers] {
        let (w, c) = (win.clone(), col.clone());
        events::on(e, &col, move |_| rebuild_keeping_scroll(&w, &c));
    }
    page
}

fn rebuild_keeping_scroll(win: &Window, c: &gtk::Box) {
    let sc = c.ancestor(gtk::ScrolledWindow::static_type()).and_then(|s| s.downcast::<gtk::ScrolledWindow>().ok());
    let v = sc.as_ref().map(|s| s.vadjustment().value());
    clear(c);
    build(win, c);
    if let (Some(s), Some(v)) = (sc, v) {
        glib::idle_add_local_once(move || s.vadjustment().set_value(v));
    }
}

/// A row that shows its current choice and picks another in a bottom sheet.
fn choice<T: Clone + PartialEq + 'static>(win: &Window, title: &str, icon_name: &str, options: Vec<(T, String)>, selected: T, on: impl Fn(T) + 'static) -> adw::ActionRow {
    let current = options.iter().find(|(v, _)| *v == selected).map(|(_, n)| n.clone()).unwrap_or_default();
    let (w, title2) = (win.clone(), title.to_string());
    let on = Rc::new(on);
    nav_row(title, Some(&current), Some(icon_name), move || {
        let on = on.clone();
        choice_sheet(w.widget(), &title2, options.clone(), Some(selected.clone()), move |v| on(v));
    })
}

fn set(f: impl FnOnce(&mut settings::Settings)) {
    settings::update(f);
}

pub fn theme_name(k: &str) -> &'static str {
    match k {
        "light" => t("Light"),
        "dark" => t("Dark"),
        "black" => t("Pure black"),
        _ => t("Follow system"),
    }
}

pub fn lock_timeout_label(s: i64) -> &'static str {
    match s {
        0 => t("As soon as you leave the app"),
        60 => t("After 1 minute away"),
        300 => t("After 5 minutes away"),
        900 => t("After 15 minutes away"),
        3600 => t("After 1 hour away"),
        _ => t("Only when the app restarts"),
    }
}

fn build(win: &Window, col: &gtk::Box) {
    let s = settings::load();

    // ----- Appearance -----
    let g = group(Some(t("Appearance")), None);
    g.add(&choice(win, t("Theme"), "weather-clear-night-symbolic", crate::theme::CHOICES.iter().map(|(k, _)| (k.to_string(), theme_name(k).to_string())).collect(), s.theme.clone(), |c| {
        set(|s| s.theme = c.clone());
        crate::theme::apply(&c);
    }));
    g.add(&switch_row(t("Grid view"), Some(t("Show files as tiles instead of a list")), Some("view-grid-symbolic"), s.grid, |on| set(|s| s.grid = on)));
    g.add(&switch_row(t("Dual pane"), Some(t("Two folders side by side on tablets, unfolded foldables and in landscape")), Some("filesctrl-split-symbolic"), s.dual_pane, |on| set(|s| s.dual_pane = on)));
    col.append(&g);

    privacy_group(win, col, &s);

    // ----- Cryptomator vaults -----
    let g = group(Some(t("Cryptomator vaults")), Some(t("Vaults open in FilesCtrl wherever they are: on this phone or on a server. Their keys stay in memory only while a vault is unlocked and are wiped when you lock it, when FilesCtrl locks, or after the time below.")));
    g.add(&choice(win, t("Lock vaults"), "alarm-symbolic", VAULT_TIMEOUTS.iter().map(|v| (*v, lock_timeout_label(*v).to_string())).collect(), s.vault_lock_seconds, |v| set(|s| s.vault_lock_seconds = v)));
    let saved = vaultpw::count();
    let sub = if saved > 0 { plural(saved as i64, "A password is saved for {n} vault", "Passwords are saved for {n} vaults", &[]) } else { t("No vault passwords are saved").to_string() };
    let r = row(t("Forget saved vault passwords"), Some(&sub), Some("dialog-password-symbolic"));
    if saved > 0 {
        r.set_activatable(true);
        let w = win.clone();
        r.connect_activated(move |_| {
            w.toast(if vaultpw::forget_all() { t("Saved password forgotten") } else { t("This couldn't be saved. Is this phone's storage full?") });
            events::emit(&Event::Settings);
        });
    } else {
        r.set_sensitive(false);
    }
    g.add(&r);
    col.append(&g);

    // ----- Files -----
    let g = group(Some(t("Files")), None);
    g.add(&switch_row(t("Show hidden files"), Some(t("Names starting with a dot")), Some("view-reveal-symbolic"), s.show_hidden, |on| set(|s| s.show_hidden = on)));
    g.add(&switch_row(t("Folders first"), Some(t("Keep folders above files when sorting")), Some("view-sort-ascending-symbolic"), s.folders_first, |on| set(|s| s.folders_first = on)));
    g.add(&switch_row(t("Confirm before deleting"), None, Some("user-trash-symbolic"), s.confirm_delete, |on| set(|s| s.confirm_delete = on)));
    g.add(&switch_row(t("Thumbnails on network locations"), Some(t("Load image previews over the network (images up to 25 MB)")), Some("image-x-generic-symbolic"), s.network_thumbnails, |on| set(|s| s.network_thumbnails = on)));
    g.add(&switch_row(t("Open pictures, PDFs and audio in FilesCtrl"), Some(t("Use the built-in viewers and player. Off: they open in the app you choose")), Some("x-office-document-symbolic"), s.built_in_viewer, |on| set(|s| s.built_in_viewer = on)));
    g.add(&switch_row(t("Bookmarks on the app icon"), Some(t("Long-press FilesCtrl's icon on the home screen to open your first four bookmarks")), Some("user-bookmarks-symbolic"), s.launcher_bookmarks, |on| {
        set(|s| s.launcher_bookmarks = on);
        crate::data::shortcuts::bookmarks_changed();
    }));
    col.append(&g);

    // ----- Default apps -----
    let g = group(Some(t("Default apps")), None);
    let is = defaults::is_default();
    let sub = if is {
        t("FilesCtrl opens folders you open in other apps").to_string()
    } else {
        match defaults::current_name() {
            Some(n) => f("{app} opens folders now. Tap to use FilesCtrl", &[("app", &n)]),
            None => t("No app opens folders now. Tap to use FilesCtrl").to_string(),
        }
    };
    let r = row(t("Use as default file manager"), Some(&sub), Some("system-file-manager-symbolic"));
    if is {
        r.add_suffix(&gtk::Image::from_icon_name("object-select-symbolic"));
    } else {
        r.set_activatable(true);
        let w = win.clone();
        r.connect_activated(move |_| {
            if !defaults::make_default() {
                w.toast(t("Couldn't change the default app"));
            }
            events::emit(&Event::Settings);
        });
    }
    g.add(&r);
    col.append(&g);

    // ----- Permissions -----
    let g = group(Some(t("Permissions")), None);
    g.add(&row(t("Notifications"), Some(t("Allowed: copies and moves show their progress, and a note when they finish in the background")), Some("preferences-system-notifications-symbolic")));
    col.append(&g);

    backup_group(win, col);

    // ----- Other apps -----
    let g = group(Some(t("Other apps")), None);
    g.add(&switch_row(t("Network locations in other apps"), Some(t("Saved servers appear as bookmarks in other apps' file choosers (\"Open\" and \"Save\" in any app), and files opened from FilesCtrl stream straight from the server.")), Some("send-to-symbolic"), s.servers_in_other_apps, |on| {
        set(|s| s.servers_in_other_apps = on);
        std::thread::spawn(sync_gtk_bookmarks);
    }));
    col.append(&g);
}

fn privacy_group(win: &Window, col: &gtk::Box, s: &settings::Settings) {
    let g = group(Some(t("Privacy and security")), Some(t("FilesCtrl has no analytics or tracking. It only connects to the network locations you add.")));
    let w = win.clone();
    g.add(&switch_row(t("App lock"), Some(t("Ask for an app PIN (and optionally your fingerprint) when opening FilesCtrl. While locked, saved passwords and keys stay encrypted with the PIN, and your servers don't show in other apps' file pickers. Copies and moves that are already running finish.")), Some("system-lock-screen-symbolic"), lock::enabled(), move |on| {
        if on {
            crate::ui::lock::enable(&w);
        } else {
            crate::ui::lock::disable(&w);
        }
    }));
    if lock::enabled() {
        let w = win.clone();
        g.add(&nav_row(t("Change app PIN"), Some(&f("At least {n} digits, separate from your phone's PIN", &[("n", &lock::PIN_MIN)])), Some("dialog-password-symbolic"), move || crate::ui::lock::change(&w)));
        let fp_on = lock::fingerprint_enabled();
        let fp = switch_row(t("Unlock with fingerprint"), Some(t("Your fingerprint, checked by the phone itself. The PIN is still needed after a restart and every 72 hours.")), Some("auth-fingerprint-symbolic"), fp_on, {
            let w = win.clone();
            move |on| {
                if !on {
                    rt::spawn_local(async { rt::run(lock::disable_fingerprint()).await });
                    return;
                }
                // (Left without the PIN: this page is built again, with the row off.)
                let (w2, stays) = (w.clone(), crate::ui::lock::page_stays(&w));
                crate::ui::lock::before_fingerprint(&w, std::rc::Rc::new(move |at| {
                    if lock::locks() != at {
                        return;
                    }
                    // Confirm your fingerprint once before it can unlock.
                    let (w, stays) = (w2.clone(), stays.clone());
                    w.toast(t("Touch the fingerprint sensor"));
                    rt::spawn_local(async move {
                        let ok = crate::ui::lock::turn_on_fingerprint(&w, at, stays).await;
                        if lock::locks() != at {
                            return;
                        }
                        if !ok {
                            w.toast(t("Couldn't set up fingerprint unlock"));
                        }
                        events::emit(&Event::Settings);
                    });
                }));
            }
        });
        if !fp_on {
            let fp2 = fp.clone();
            fp.set_sensitive(false);
            rt::spawn_local(async move {
                let have = crate::data::fprint::available().await;
                fp2.set_sensitive(have);
                if !have {
                    fp2.set_subtitle(t("Set up a fingerprint on this phone first"));
                }
            });
        }
        g.add(&fp);
        g.add(&choice(win, t("Lock again"), "alarm-symbolic", LOCK_TIMEOUTS.iter().map(|s| (*s, lock_timeout_label(*s).to_string())).collect(), s.lock_timeout, |v| set(|s| s.lock_timeout = v)));
    }
    // As on Android, the look's two switches sit at the end of this group.
    g.add(&switch_row(t("Colour from wallpaper"), Some(t("Use your wallpaper's colour as the accent instead of this app's own")), Some("preferences-color-symbolic"), s.wallpaper_colour, |on| {
        let s = settings::update(|s| s.wallpaper_colour = on);
        crate::theme::set_options(s.wallpaper_colour, s.reduce_transparency);
    }));
    g.add(&switch_row(t("Reduce transparency"), Some(t("Solid panels instead of glass, nothing blurred")), Some("view-restore-symbolic"), s.reduce_transparency, |on| {
        let s = settings::update(|s| s.reduce_transparency = on);
        crate::theme::set_options(s.wallpaper_colour, s.reduce_transparency);
    }));
    col.append(&g);
}

fn backup_group(win: &Window, col: &gtk::Box) {
    let g = group(Some(t("Back up and restore")), Some(t("Never in the file: passwords, private keys, the app PIN, vault passwords, or the host keys and certificates you confirmed.")));
    let w = win.clone();
    g.add(&action_row(t("Save settings to a file"), Some(t("Appearance, sorting, viewers, privacy options; servers and bookmarks if you want")), Some("document-save-symbolic"), move || ask_export(&w)));
    let w = win.clone();
    g.add(&action_row(t("Restore settings from a file"), Some(t("Shows what's in the file first")), Some("document-open-symbolic"), move || {
        lock::expect_return();
        let d = gtk::FileDialog::builder().modal(true).build();
        let w2 = w.clone();
        d.open(Some(w.widget()), gio::Cancellable::NONE, move |res| {
            let Ok(file) = res else { return };
            let w3 = w2.clone();
            rt::spawn_local(async move {
                // A settings file is small; anything far bigger isn't one.
                let r = rt::thread(move || -> Result<String, BackupError> {
                    let s = file.read(gio::Cancellable::NONE).map_err(|_| BackupError::NotValid)?;
                    let mut out = vec![];
                    loop {
                        let b = s.read_bytes(16384, gio::Cancellable::NONE).map_err(|_| BackupError::NotValid)?;
                        if b.is_empty() {
                            break;
                        }
                        out.extend_from_slice(&b);
                        if out.len() > backup::MAX_BYTES {
                            return Err(BackupError::NotValid);
                        }
                    }
                    Ok(String::from_utf8_lossy(&out).to_string())
                })
                .await;
                let text = match r {
                    Ok(t) => t,
                    Err(_) => {
                        w3.toast(t("Couldn't read the file"));
                        return;
                    }
                };
                match backup::parse(&text) {
                    Err(BackupError::TooNew) => w3.toast(t("This file is from a newer FilesCtrl. Update the app first.")),
                    Err(BackupError::NotValid) => w3.toast(t("This isn't a FilesCtrl settings file")),
                    Ok(c) => restore_question(&w3, c),
                }
            });
        });
    }));
    col.append(&g);
}

fn ask_export(win: &Window) {
    let d = adw::AlertDialog::new(Some(t("Save settings to a file")), Some(t("The settings are saved as a JSON file in a place you choose. Servers and bookmarks are included only if you tick the box: then their addresses, ports, user names, folders and options are in the file, readable by anyone who has it.")));
    let check = gtk::CheckButton::builder().label(t("Include servers and bookmarks (without passwords or keys)")).build();
    crate::ui::widgets::wrap_check(&check);
    d.set_extra_child(Some(&check));
    d.add_responses(&[("cancel", t("Cancel")), ("ok", t("Choose a file"))]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    d.set_default_response(Some("ok"));
    d.set_close_response("cancel");
    let w = win.clone();
    d.connect_response(None, move |_, r| {
        if r != "ok" {
            return;
        }
        let places = check.is_active();
        lock::expect_return();
        let fd = gtk::FileDialog::builder().initial_name(format!("filesctrl-settings-{}.json", crate::ui::util::today_iso())).modal(true).build();
        let w2 = w.clone();
        fd.save(Some(w.widget()), gio::Cancellable::NONE, move |res| {
            let Ok(file) = res else { return };
            let w3 = w2.clone();
            rt::spawn_local(async move {
                let ok = rt::thread(move || {
                    // A file without them would look like a whole one.
                    if places && (crate::data::servers::unreadable() || crate::data::bookmarks::unreadable()) {
                        return None;
                    }
                    let now = glib::DateTime::now_local().ok().and_then(|d| d.format_iso8601().ok()).map(|s| s.to_string()).unwrap_or_default();
                    let text = backup::export(places, &now);
                    file.replace_contents(text.as_bytes(), None, false, gio::FileCreateFlags::REPLACE_DESTINATION, gio::Cancellable::NONE).is_ok().into()
                })
                .await;
                w3.toast(match ok {
                    Some(true) => t("Settings saved"),
                    Some(false) => t("Couldn't save the file"),
                    None => t("Nothing was saved: your servers or bookmarks can't be opened now."),
                });
            });
        });
    });
    d.present(Some(win.widget()));
}

fn restore_question(win: &Window, c: backup::Contents) {
    let names: Vec<String> = c.servers.iter().map(|s| s.title()).collect();
    let servers = if names.is_empty() { t("none").to_string() } else { names.join(", ") };
    let when = if c.created_at.is_empty() { "?".to_string() } else { c.created_at.clone() };
    let body = f("Saved on {date}.\n\nYour settings are replaced. Privacy can only get stricter: Hide in screenshots and Hide in recent apps are never turned off, and the app lock and vaults never wait longer before locking. The app lock itself doesn't change.\n\nServers to add: {servers}. Bookmarks in the file: {bookmarks}. Servers you already have, and everything else that's here, stay. Added servers need their password or key, and their host key or certificate confirmed, before they connect.", &[("date", &when), ("servers", &servers), ("bookmarks", &c.bookmarks.len())]);
    let w = win.clone();
    let c = std::sync::Arc::new(c);
    confirm(win.widget(), t("Restore these settings?"), &body, t("Restore"), false, move || {
        let (w, c) = (w.clone(), c.clone());
        rt::spawn_local(async move {
            let c2 = c.clone();
            let r = rt::thread(move || backup::restore(&c2)).await;
            let s = settings::load();
            crate::theme::apply(&s.theme);
            crate::theme::set_options(s.wallpaper_colour, s.reduce_transparency);
            std::thread::spawn(sync_gtk_bookmarks);
            if let Some(p) = r.problems.first() {
                w.toast(&f("Couldn't restore everything: {error}", &[("error", p)]));
            } else {
                w.toast(&f("Settings restored. Servers added: {added} (already here: {kept}). Bookmarks added: {bookmarks}.", &[("added", &r.servers_added), ("kept", &r.servers_kept), ("bookmarks", &r.bookmarks_added)]));
            }
        });
    });
}

// ---------- Servers in other apps' file choosers ----------

const TAG: &str = "FilesCtrl: ";

fn bookmarks_file() -> std::path::PathBuf {
    glib::user_config_dir().join("gtk-3.0").join("bookmarks")
}

/// Writes the saved servers into GTK's bookmarks (what file choosers show) while "Network locations
/// in other apps" is on and FilesCtrl is unlocked, and takes them out otherwise. Only lines FilesCtrl
/// added (labelled "FilesCtrl: …") are ever changed. Call off the main thread.
pub fn sync_gtk_bookmarks() {
    let want = settings::load().servers_in_other_apps && !(lock::enabled() && lock::is_locked());
    let path = bookmarks_file();
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = old.lines().filter(|l| !l.contains(&format!(" {TAG}"))).map(String::from).collect();
    if want {
        for s in servers::all_plain() {
            let uri = s.url("/");
            let uri = glib::Uri::escape_string(&uri, Some(":/@[]"), true).to_string();
            lines.push(format!("{uri} {TAG}{}", s.title().replace('\n', " ")));
        }
    }
    let mut new = lines.join("\n");
    if !new.is_empty() {
        new.push('\n');
    }
    if new == old || (new.is_empty() && !path.exists()) {
        return;
    }
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = crate::data::paths::write_atomic(&path, new.as_bytes());
}
