// SPDX-License-Identifier: GPL-3.0-only
//! The window (MainActivity.kt, ShareActivity.kt, OpService.kt): navigation, toasts, the app lock,
//! what other apps asked for, and operations that keep running with the window closed.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::data::{lock, servers, settings};
use crate::events::{self, Event};
use crate::fs::{Location, registry};
use crate::i18n::{f, plural, t};

/// Something to do once FilesCtrl is unlocked.
#[derive(Clone, Debug)]
pub enum Pending {
    Tab(&'static str),
    Transfers,
    /// Folders or files to show (URIs).
    Open(Vec<String>),
    /// FileManager1.ShowItems: the items in their folders.
    ShowItems(Vec<String>),
    /// FileManager1.ShowItemProperties.
    Properties(Vec<String>),
    /// A saved place (location key) from a shortcut.
    Location(String),
    /// A file (URI) for the text editor.
    Edit(String),
    /// "Save to FilesCtrl": files on this phone.
    SaveFiles(Vec<PathBuf>),
    /// "Save to FilesCtrl": a text.
    SaveText(String),
}

#[derive(Clone)]
pub struct Window(Rc<Inner>);

struct Inner {
    win: adw::ApplicationWindow,
    nav: adw::NavigationView,
    toasts: adw::ToastOverlay,
    pending: RefCell<Vec<Pending>>,
    vault_timer: RefCell<Option<glib::SourceId>>,
}

thread_local! {
    static CURRENT: RefCell<Option<Window>> = const { RefCell::new(None) };
    static HOLD: RefCell<Option<gio::ApplicationHoldGuard>> = const { RefCell::new(None) };
    static INHIBIT: Cell<u32> = const { Cell::new(0) };
    static WATCHING: Cell<bool> = const { Cell::new(false) };
}

/// While operations run, FilesCtrl stays alive with its window closed and the phone doesn't
/// suspend; when the last one ends with the window closed or in the background, a notification
/// says how it went.
fn watch_operations() {
    if WATCHING.with(|w| w.replace(true)) {
        return;
    }
    events::on_global(Event::TaskStarted, |_| update_hold());
    events::on_global(Event::TaskFinished(0), |e| {
        update_hold();
        let Event::TaskFinished(id) = e else { return };
        let Some(app) = crate::app::get() else { return };
        let active = Window::current().map(|w| w.0.win.is_active()).unwrap_or(false);
        let Some(v) = crate::ops::result(*id) else { return };
        if active {
            // With the app open: say only when something went wrong.
            if let Some(w) = Window::current() {
                match v.state {
                    crate::ops::State::Failed => w.toast(&f("{what} failed: {error}", &[("what", &v.title), ("error", &v.error.clone().unwrap_or_default())])),
                    crate::ops::State::Done if !v.warnings.is_empty() => w.toast(&f("{what}: {n} skipped ({first})", &[("what", &v.title), ("n", &v.warnings.len()), ("first", &v.warnings[0])])),
                    _ => {}
                }
            }
            if crate::ops::running() == 0 {
                app.withdraw_notification("ops");
            }
            return;
        }
        let n = gio::Notification::new(t("File operation finished"));
        let body = match v.state {
            crate::ops::State::Failed => f("{what} failed: {error}", &[("what", &v.title), ("error", &v.error.clone().unwrap_or_default())]),
            crate::ops::State::Cancelled => format!("{} · {}", v.title, t("Cancelled")),
            _ => format!("{} · {}", v.title, v.detail),
        };
        n.set_body(Some(&body));
        n.set_default_action("app.transfers");
        app.send_notification(Some("ops"), &n);
    });
}

fn update_hold() {
    let Some(app) = crate::app::get() else { return };
    let running = crate::ops::running();
    HOLD.with(|h| {
        let mut h = h.borrow_mut();
        if running > 0 && h.is_none() {
            *h = Some(app.hold());
        } else if running == 0 {
            h.take();
        }
    });
    INHIBIT.with(|c| {
        if running > 0 && c.get() == 0 {
            let win = Window::current().map(|w| w.0.win.clone());
            let cookie = app.inhibit(win.as_ref(), gtk::ApplicationInhibitFlags::SUSPEND, Some(t("File operation in progress")));
            c.set(cookie);
        } else if running == 0 && c.get() != 0 {
            app.uninhibit(c.replace(0));
        }
    });
}

/// The window closed (or went to the background) with operations still running.
fn note_running() {
    let n = crate::ops::running();
    if n == 0 {
        return;
    }
    let Some(app) = crate::app::get() else { return };
    let note = gio::Notification::new(t("File operation in progress"));
    note.set_body(Some(&plural(n as i64, "{n} operation running", "{n} operations running", &[])));
    note.set_default_action("app.transfers");
    app.send_notification(Some("ops"), &note);
}

impl Window {
    pub fn new(app: &adw::Application) -> Self {
        watch_operations();
        let nav = adw::NavigationView::new();
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&nav));
        let win = adw::ApplicationWindow::builder().application(app).title("FilesCtrl").default_width(400).default_height(800).width_request(360).height_request(120).build();
        crate::ui::calm::dialogs(&win);
        crate::ui::inview::pages(&win);
        crate::ui::touchtext::install(&win);
        crate::ui::cover::install(&win, &toasts);
        // Closed screens and dialogs are freed (release.rs).
        crate::ui::release::watch(&win, &nav);
        win.connect_close_request(|_| {
            lock::left_app();
            crate::ui::tabs::save_now();
            note_running();
            CURRENT.with(|c| c.replace(None));
            glib::Propagation::Proceed
        });
        win.connect_is_active_notify(|w| {
            let Some(me) = Window::current() else { return };
            if !w.is_active() {
                lock::left_app();
                me.start_vault_timer();
            } else {
                crate::data::sealed::try_now();
                if let Some(id) = me.0.vault_timer.borrow_mut().take() {
                    id.remove();
                }
                if lock::needs_unlock() {
                    me.show_lock();
                }
                crate::data::away::here();
            }
        });
        // Back with the keyboard or the phone's back gesture: the browser goes back first.
        let keys = gtk::EventControllerKey::new();
        let nv = nav.clone();
        keys.connect_key_pressed(move |_, key, _, state| {
            let back = key == gtk::gdk::Key::Back || (key == gtk::gdk::Key::Left && state.contains(gtk::gdk::ModifierType::ALT_MASK));
            if back && nv.visible_page().and_then(|p| p.tag()).as_deref() == Some("home") && crate::ui::home::current_tab().as_deref() == Some("files") {
                crate::ui::tabs::back();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        win.add_controller(keys);
        let this = Self(Rc::new(Inner { win, nav, toasts, pending: RefCell::new(vec![]), vault_timer: RefCell::new(None) }));
        CURRENT.with(|c| c.replace(Some(this.clone())));
        this
    }

    pub fn current() -> Option<Window> {
        CURRENT.with(|c| c.borrow().clone())
    }
    pub fn present(&self) {
        self.0.win.present();
    }
    pub fn widget(&self) -> &adw::ApplicationWindow {
        &self.0.win
    }
    pub fn nav(&self) -> &adw::NavigationView {
        &self.0.nav
    }
    pub fn push(&self, p: &adw::NavigationPage) {
        self.0.nav.push(p);
    }
    /// Messages sit above the floating tab bar while the tabs show, not on it.
    fn lift_toasts(&self) {
        if self.0.nav.visible_page().and_then(|p| p.tag()).is_some_and(|t| t == "home") {
            self.0.toasts.add_css_class("above-bar");
        } else {
            self.0.toasts.remove_css_class("above-bar");
        }
    }
    pub fn toast(&self, t: &str) {
        let toast = adw::Toast::new("");
        toast.set_custom_title(Some(&message_label(t, self.0.win.width(), 30)));
        toast.set_timeout(4);
        self.lift_toasts();
        self.0.toasts.add_toast(toast);
    }
    /// Back to the tabs, showing [name] ("files" or "places").
    pub fn select_tab(&self, name: &str) {
        if let Some(h) = self.0.nav.find_page("home") {
            self.0.nav.pop_to_page(&h);
        }
        crate::ui::home::select_tab(name);
    }

    /// Unlocked vaults lock after FilesCtrl has been in the background this long.
    fn start_vault_timer(&self) {
        if registry::unlocked_vaults().is_empty() {
            return;
        }
        let secs = settings::load().vault_lock_seconds.max(0) as u64;
        let w = self.clone();
        let id = glib::timeout_add_local_once(std::time::Duration::from_secs(secs.max(1)), move || {
            w.0.vault_timer.replace(None);
            registry::lock_vaults(&crate::ops::in_use());
            crate::viewer::thumbs::clear();
            events::emit(&Event::Vaults);
        });
        if let Some(old) = self.0.vault_timer.replace(Some(id)) {
            old.remove();
        }
    }

    pub fn start(&self) {
        if lock::needs_unlock() {
            lock::lock();
        }
        self.show_main();
        if lock::enabled() && lock::is_locked() {
            self.show_lock();
        }
        tell_unreadable(&self.0.win);
        let me = self.clone();
        crate::saved::on_failure(move || {
            let now = me.0.win.is_visible() && !(lock::enabled() && !lock::is_open());
            if now {
                me.toast(crate::i18n::t("This couldn't be saved. Is this phone's storage full?"));
            }
            now
        });
        crate::saved::later();
    }

    pub fn show_main(&self) {
        self.0.nav.replace(&[crate::ui::home::page(self)]);
        self.run_pending();
    }

    pub fn show_lock(&self) {
        if crate::ui::cover::shown(&self.0.win) {
            return;
        }
        lock::lock();
        // Every connection no running operation needs closes, vaults lock, previews are forgotten.
        registry::close_unneeded(&crate::ops::in_use());
        crate::viewer::thumbs::clear();
        std::thread::spawn(crate::ui::settings::sync_gtk_bookmarks);
        events::emit(&Event::Lock);
        events::emit(&Event::Vaults);
        let mut dialog = self.0.win.visible_dialog();
        while let Some(d) = dialog {
            // (Hidden first: its closing would go on once the window is back, over the lock.)
            d.set_visible(false);
            d.force_close();
            dialog = self.0.win.visible_dialog();
        }
        // Pages that showed files (viewers, editors) go; not an editor with unsaved changes (it can't be
        // popped by a swipe either): that stays under the lock, or what was typed would be lost.
        let unsaved = self.0.nav.visible_page().is_some_and(|p| !p.can_pop());
        if let Some(h) = self.0.nav.find_page("home").filter(|_| !unsaved) {
            self.0.nav.pop_to_page(&h);
        }
        crate::ui::lock::lock_screen(self);
    }

    pub fn unlocked(&self) {
        std::thread::spawn(crate::ui::settings::sync_gtk_bookmarks);
        events::emit(&Event::Lock);
        self.run_pending();
    }

    pub fn queue(&self, p: Pending) {
        self.0.pending.borrow_mut().push(p);
    }

    pub fn open(&self, p: Pending) {
        self.0.pending.borrow_mut().push(p);
        self.run_pending();
    }

    fn run_pending(&self) {
        if lock::enabled() && lock::is_locked() {
            return;
        }
        let list = std::mem::take(&mut *self.0.pending.borrow_mut());
        for p in list {
            match p {
                Pending::Tab(t) => self.select_tab(t),
                Pending::Transfers => crate::ui::transfers::open(self),
                Pending::Open(uris) => {
                    for u in uris {
                        self.open_uri(&u, false);
                    }
                }
                Pending::ShowItems(uris) => {
                    for u in uris {
                        self.open_uri(&u, true);
                    }
                }
                Pending::Properties(uris) => {
                    if let Some((loc, _)) = uris.first().and_then(|u| location_for_uri(u)) {
                        let w = self.clone();
                        crate::rt::spawn_local(async move {
                            let l2 = loc.clone();
                            let e = crate::rt::thread(move || registry::get(&l2.vfs).and_then(|v| v.stat(&l2.path))).await;
                            if let Ok(e) = e {
                                crate::ui::dialogs::properties(&w, e, Rc::new(|| {}));
                            }
                        });
                    }
                }
                Pending::Location(key) => match Location::from_key(&key) {
                    Some(l) if l.server_id().map(|id| servers::get_plain(id).is_none()).unwrap_or(false) => self.toast(t("This network location was removed from FilesCtrl")),
                    Some(l) => {
                        self.select_tab("files");
                        crate::ui::tabs::open_location(l);
                    }
                    None => {}
                },
                Pending::Edit(uri) => crate::viewer::editor::open_uri(self, &uri),
                Pending::SaveFiles(paths) => self.save_to(paths.into_iter().map(crate::ops::Incoming::File).collect()),
                Pending::SaveText(text) => {
                    let stamp = glib::DateTime::now_local().ok().and_then(|d| d.format("%Y-%m-%d %H.%M.%S").ok()).map(|s| s.to_string()).unwrap_or_default();
                    let name = format!("{}.txt", f("Shared text {date}", &[("date", &stamp)]));
                    self.save_to(vec![crate::ops::Incoming::Text(name, text)]);
                }
            }
        }
    }

    /// Shows a folder, or a file in its folder ([select]: highlighted).
    fn open_uri(&self, uri: &str, select: bool) {
        let Some((loc, is_dir)) = location_for_uri(uri) else {
            self.toast(t("FilesCtrl can't open this file"));
            return;
        };
        self.select_tab("files");
        if is_dir && !select {
            crate::ui::tabs::open_location(loc);
        } else {
            crate::ui::tabs::show_items(loc.parent(), vec![loc.path.clone()]);
        }
    }

    /// "Save to FilesCtrl": choose a folder (the last one used first), then save in the background.
    fn save_to(&self, items: Vec<crate::ops::Incoming>) {
        if items.is_empty() {
            self.toast(t("Nothing to save was shared"));
            return;
        }
        let start = Location::from_key(&settings::last_save_to());
        let n = items.len() as i64;
        let title = plural(n, "{n} item to save", "{n} items to save", &[]);
        let w = self.clone();
        crate::ui::picker::pick_folder(self, &title, t("Save here"), start, true, Rc::new(move |dest: Location| {
            let key = dest.key();
            std::thread::spawn(move || settings::set_last_save_to(&key));
            crate::ops::save_incoming(items.clone(), dest.clone());
            w.toast(&plural(n, "Saving {n} item to {place}", "Saving {n} items to {place}", &[("place", &crate::ui::picker::place_label(&dest))]));
        }));
    }
}

/// Where a URI another app handed over is: a local path, a saved server's file, or a gvfs mount.
pub fn location_for_uri(uri: &str) -> Option<(Location, bool)> {
    let file = gio::File::for_uri(uri);
    if let Some(p) = file.path() {
        let p = p.to_string_lossy().to_string();
        let is_dir = std::fs::metadata(&p).map(|m| m.is_dir()).unwrap_or(false);
        return Some((Location::local(p), is_dir));
    }
    let uri = file.uri().to_string();
    // A saved server whose address is the start of this URI.
    for s in servers::all_plain() {
        let base = s.url("/");
        let base = base.trim_end_matches('/');
        if let Some(rest) = uri.strip_prefix(base) {
            if rest.is_empty() || rest.starts_with('/') {
                let path = glib::Uri::unescape_string(if rest.is_empty() { "/" } else { rest }, None::<&str>).map(|s| s.to_string()).unwrap_or_else(|| rest.to_string());
                return Some((Location::new(registry::net_id(&s.id), path), true));
            }
        }
    }
    let mount = file.find_enclosing_mount(gio::Cancellable::NONE).ok()?;
    let root = mount.root().uri().to_string();
    let rest = uri.strip_prefix(root.trim_end_matches('/')).unwrap_or("/");
    let path = glib::Uri::unescape_string(if rest.is_empty() { "/" } else { rest }, None::<&str>).map(|s| s.to_string()).unwrap_or_else(|| "/".into());
    let is_dir = file.query_file_type(gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE) == gio::FileType::Directory;
    Some((Location::new(format!("{}{}", registry::GIO, root), path), is_dir))
}

/// Says once what of the app's own files couldn't be read.
/// Not behind the app lock: the note stays until it is unlocked (lock.rs asks again then).
pub fn tell_unreadable(win: &adw::ApplicationWindow) {
    if crate::ui::cover::shown(win) {
        return;
    }
    crate::ui::unreadable::tell(win, &[
        (crate::data::settings::path(), t("Settings: some are back to what they were at the start, and your servers no longer show in other apps. Check them.")),
        (crate::data::servers::path(), t("Servers: one or more may be missing. Add them again.")),
        (crate::data::bookmarks::path(), t("Bookmarks: some may be missing.")),
        (crate::data::vaultpw::path(), t("Saved vault passwords: you may have to enter them again.")),
        (crate::data::lock::lost_file(), t("App lock: what it saved was damaged, so the lock is off now. Set a PIN again.")),
    ]);
}

/// A message's words: a long text wraps instead of being cut off at the edge. No more characters a line than there is
/// room for beside the close button, in a narrow window or with large text, or the message is measured too low for its
/// lines and the first and last line are cut off. `width`: the window's, `most`: characters a line at most.
fn message_label(text: &str, width: i32, most: i32) -> gtk::Label {
    let label = gtk::Label::builder().label(text).wrap_mode(gtk::pango::WrapMode::WordChar).justify(gtk::Justification::Center).build();
    let m = label.pango_context().metrics(None, None);
    let letter = m.approximate_char_width().max(m.approximate_digit_width()).max(1) as f64 / gtk::pango::SCALE as f64;
    let fit = |beside: i32| ((if width == 0 { 360 } else { width } - beside) as f64 / letter) as i32;
    let chars = fit(136).clamp(8, most);
    // (But as many as its longest word has, up to 19: a word stays whole where there is room.)
    let chars = text.split_whitespace().map(|w| w.chars().count() as i32).max().unwrap_or(0).min(19).min(fit(96)).max(chars);
    label.set_wrap(text.chars().count() as i32 > chars);
    label.set_max_width_chars(chars);
    label
}
