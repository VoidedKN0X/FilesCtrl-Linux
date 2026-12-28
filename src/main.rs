// SPDX-License-Identifier: GPL-3.0-only
//! FilesCtrl for Linux phones: a file manager that opens your network shares (NFS, SMB, SFTP,
//! FTP and WebDAV), archives and Cryptomator vaults, on GTK4/libadwaita.

mod plain;
mod app;
mod crypt;
mod data;
mod dbus;
mod events;
mod fs;
mod haptic;
mod i18n;
// (Shared: each app uses the part it needs.)
#[allow(dead_code)]
mod intact;
mod ops;
mod picsize;
mod rt;
mod saved;
mod theme;
mod ui;
mod viewer;

use std::path::PathBuf;

use adw::prelude::*;
use gtk::{gio, glib};

/// The app id; test runs (FILESCTRL_TEST=1) have their own, so they never talk to the real one.
pub fn app_id() -> &'static str {
    if test_mode() { "com.vknxworks.FilesCtrl.Test" } else { "com.vknxworks.FilesCtrl" }
}

pub fn test_mode() -> bool {
    static T: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    cfg!(feature = "testhooks") && *T.get_or_init(|| std::env::var("FILESCTRL_TEST").map(|v| !v.is_empty() && v != "0").unwrap_or(false))
}

/// Debug output, only with G_MESSAGES_DEBUG=filesctrl (or all).
pub fn debug(msg: &str) {
    glib::g_debug!("filesctrl", "{msg}");
}

const HELP: &str = "Usage: filesctrl [FOLDER|FILE...] [options]

  FOLDER           open a folder (a file: its folder, with the file shown)
  --places         open the Places tab
  --edit FILE      open FILE in FilesCtrl's text editor
  --save-to FILE…  save copies of files into a folder you choose (\"Save to FilesCtrl\")
  --save-text TEXT save a text as a .txt file into a folder you choose
  --open LOCATION  open a saved place (a location key, as home-screen shortcuts use)
";

/// SIGTERM (logout, `kill`) quits like Quit, so shutdown runs (notifications withdrawn, files
/// closed). The handler only writes to a pipe; a thread waiting on it asks the main loop to quit,
/// so nothing polls.
fn quit_on_term() {
    use std::sync::atomic::{AtomicI32, Ordering};
    static FD: AtomicI32 = AtomicI32::new(-1);
    extern "C" fn on_term(_: libc::c_int) {
        let fd = FD.load(Ordering::Relaxed);
        if fd >= 0 {
            // write() is async-signal-safe.
            unsafe { libc::write(fd, b"q".as_ptr().cast(), 1) };
        }
    }
    let mut p = [0; 2];
    if unsafe { libc::pipe2(p.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return;
    }
    FD.store(p[1], Ordering::Relaxed);
    unsafe { libc::signal(libc::SIGTERM, on_term as *const () as libc::sighandler_t) };
    let rd = p[0];
    let _ = std::thread::Builder::new().name("term".into()).spawn(move || {
        let mut b = [0u8; 1];
        loop {
            let n = unsafe { libc::read(rd, b.as_mut_ptr().cast(), 1) };
            if n == 1 {
                break;
            }
            if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return;
        }
        glib::MainContext::default().invoke(|| {
            if let Some(a) = crate::app::get() {
                a.quit();
            }
        });
    });
}

fn main() -> glib::ExitCode {
    // The main thread owns the main context from here on: a thread that is ready before run() starts would take it otherwise, and the app
    // wouldn't open.
    let context = gtk::glib::MainContext::default();
    let _main = context.acquire();
    data::guard::harden_process();
    let _ = rt::rt();
    // How the lock's file is, before anything is written.
    data::lock::init();
    // "Forgot PIN?": what it started is finished before anything shows.
    data::reset::finish();
    data::sealed::start();
    // The app lock's state in the keyring and in the app's files are brought in line, off the start
    // path (it asks the keyring). A lock that was taken off by deleting a file comes back on.
    std::thread::spawn(|| {
        let turned_on = data::lock::reconcile();
        gtk::glib::MainContext::default().invoke(move || ui::lock::settled(turned_on));
    });
    // Test runs only: add a server (secrets encrypted with the test keyring items), or remove the
    // test keyring items again.
    if test_mode() {
        let args: Vec<String> = std::env::args().collect();
        if args.get(1).map(String::as_str) == Some("--test-add-server") {
            let s: data::servers::NetServer = serde_json::from_str(args.get(2).map(String::as_str).unwrap_or("{}")).expect("server json");
            data::servers::save(&s).expect("save");
            return glib::ExitCode::SUCCESS;
        }
        if args.get(1).map(String::as_str) == Some("--test-make-vault") {
            let (dir, pw) = (args.get(2).cloned().unwrap_or_default(), args.get(3).cloned().unwrap_or_default());
            fs::crypto::create_vault(&fs::local::LocalVfs, &dir, &pw, 1 << 15).expect("vault");
            return glib::ExitCode::SUCCESS;
        }
        if args.get(1).map(String::as_str) == Some("--test-forget-keys") {
            for k in [data::keys::CREDENTIALS, data::keys::DATA] {
                data::keys::delete(k);
            }
            rt::rt().block_on(data::lock::forget_test_items());
            return glib::ExitCode::SUCCESS;
        }
    }
    gio::resources_register_include!("filesctrl.gresource").expect("bundled resources");
    let app = adw::Application::builder().application_id(app_id()).flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE | gio::ApplicationFlags::HANDLES_OPEN).build();
    app.connect_startup(|app| {
        // The phone locks its screen or goes to sleep: FilesCtrl locks with it.
        data::guard::on_screen_lock(|| {
            if data::lock::enabled() {
                match ui::window::Window::current() {
                    Some(w) => w.show_lock(),
                    None => data::lock::lock(),
                }
            }
        });
        app::set(app);
        #[cfg(feature = "testhooks")]
        ui::soak::font("FILESCTRL_TEST_FONT");
        events::init();
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::IconTheme::for_display(&display).add_resource_path("/com/vknxworks/FilesCtrl/icons");
        }
        let s = data::settings::load();
        theme::init("/com/vknxworks/FilesCtrl", &s.theme, s.wallpaper_colour, s.reduce_transparency);
        let quit = gio::SimpleAction::new("quit", None);
        quit.connect_activate(|_, _| {
            if let Some(a) = app::get() {
                a.quit();
            }
        });
        app.add_action(&quit);
        app.set_accels_for_action("app.quit", &["<Ctrl>q"]);
        // Notifications' buttons: open the transfers list.
        let transfers = gio::SimpleAction::new("transfers", None);
        transfers.connect_activate(|_, _| {
            activate(&app::get().expect("app"), vec![ui::window::Pending::Transfers]);
        });
        app.add_action(&transfers);
        dbus::register(app);
        // Copies handed to other apps last time aren't needed any more.
        std::thread::spawn(ui::actions::clear_cache);
        let started = std::time::SystemTime::now();
        std::thread::spawn(move || data::copies::sweep(started));
        std::thread::spawn(data::defaults::repair_entries);
    });
    app.connect_shutdown(|app| {
        data::later::last_try(data::sealed::seal_now);
        fs::registry::close_all();
        ui::actions::clear_cache();
        // Test runs leave no notification behind.
        if test_mode() {
            app.withdraw_notification("ops");
        }
    });
    app.connect_open(|app, files, _| {
        let paths: Vec<String> = files.iter().map(|f| f.uri().to_string()).collect();
        activate(app, vec![ui::window::Pending::Open(paths)]);
    });
    app.connect_command_line(|app, cl| {
        let args: Vec<String> = cl.arguments().iter().skip(1).map(|a| a.to_string_lossy().to_string()).collect();
        let mut pending = vec![];
        let mut opens: Vec<String> = vec![];
        let mut save: Vec<PathBuf> = vec![];
        let mut save_mode = false;
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--help" | "-h" => {
                    cl.print_literal(HELP);
                    return glib::ExitCode::SUCCESS;
                }
                "--places" => pending.push(ui::window::Pending::Tab("places")),
                "--files" => pending.push(ui::window::Pending::Tab("files")),
                "--transfers" => pending.push(ui::window::Pending::Transfers),
                "--edit" => {
                    if let Some(a) = args.get(i + 1) {
                        pending.push(ui::window::Pending::Edit(cl.create_file_for_arg(a).uri().to_string()));
                        i += 1;
                    }
                }
                "--open" => {
                    if let Some(a) = args.get(i + 1) {
                        pending.push(ui::window::Pending::Location(a.clone()));
                        i += 1;
                    }
                }
                "--save-text" => {
                    if let Some(a) = args.get(i + 1) {
                        pending.push(ui::window::Pending::SaveText(a.clone()));
                        i += 1;
                    }
                }
                "--save-to" => save_mode = true,
                a if a.starts_with("--") => {}
                a => {
                    let f = cl.create_file_for_arg(a);
                    if save_mode {
                        if let Some(p) = f.path() {
                            save.push(p);
                        }
                    } else {
                        opens.push(f.uri().to_string());
                    }
                }
            }
            i += 1;
        }
        if save_mode {
            pending.push(ui::window::Pending::SaveFiles(save));
        }
        if !opens.is_empty() {
            pending.push(ui::window::Pending::Open(opens));
        }
        activate(app, pending);
        glib::ExitCode::SUCCESS
    });
    let args: Vec<String> = std::env::args().collect();
    quit_on_term();
    app.run_with_args(&args)
}

pub fn activate(app: &adw::Application, pending: Vec<ui::window::Pending>) {
    let w = match ui::window::Window::current() {
        Some(w) => w,
        None => {
            let w = ui::window::Window::new(app);
            for p in pending {
                w.queue(p);
            }
            w.start();
            w.present();
            return;
        }
    };
    // Locked before it's on the screen again, not once it is.
    if data::lock::needs_unlock() {
        w.show_lock();
    }
    w.present();
    for p in pending {
        w.open(p);
    }
}
