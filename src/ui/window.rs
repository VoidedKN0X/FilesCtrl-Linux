// SPDX-License-Identifier: GPL-3.0-only
//! The window (MainActivity.kt): navigation, toasts, the app lock and what other apps asked for.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::data::lock;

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
}

thread_local! {
    static CURRENT: RefCell<Option<Window>> = const { RefCell::new(None) };
}

impl Window {
    pub fn new(app: &adw::Application) -> Self {
        let nav = adw::NavigationView::new();
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&nav));
        let win = adw::ApplicationWindow::builder().application(app).title("FilesCtrl").default_width(400).default_height(800).width_request(360).height_request(294).content(&toasts).build();
        win.connect_close_request(|_| {
            lock::left_app();
            CURRENT.with(|c| c.replace(None));
            glib::Propagation::Proceed
        });
        win.connect_is_active_notify(|w| {
            let Some(me) = Window::current() else { return };
            if !w.is_active() {
                lock::left_app();
            } else if lock::needs_unlock() {
                me.show_lock();
            }
        });
        let this = Self(Rc::new(Inner { win, nav, toasts, pending: RefCell::new(vec![]) }));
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
    pub fn toast(&self, t: &str) {
        let toast = adw::Toast::new(&glib::markup_escape_text(t));
        toast.set_timeout(4);
        self.0.toasts.add_toast(toast);
    }

    pub fn start(&self) {
        if lock::needs_unlock() {
            lock::lock();
        }
        self.show_main();
        if lock::enabled() && lock::is_locked() {
            self.show_lock();
        }
    }

    pub fn show_main(&self) {
        self.0.nav.replace(&[crate::ui::home::page(self)]);
        self.run_pending();
    }

    pub fn show_lock(&self) {
        if self.0.nav.visible_page().and_then(|p| p.tag()).as_deref() == Some("lock") {
            return;
        }
        lock::lock();
        let mut dialog = self.0.win.visible_dialog();
        while let Some(d) = dialog {
            d.force_close();
            dialog = self.0.win.visible_dialog();
        }
        crate::ui::lock::lock_screen(self);
    }

    pub fn unlocked(&self) {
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
        let _list = std::mem::take(&mut *self.0.pending.borrow_mut());
    }
}
