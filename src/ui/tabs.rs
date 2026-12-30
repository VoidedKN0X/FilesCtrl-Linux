// SPDX-License-Identifier: GPL-3.0-only
//! The browser's tabs and panes (Tabs.kt, BrowserPanes.kt). On a phone in portrait there's one pane
//! with tabs; on wide windows (landscape, tablets, external screens) a second pane with its own tabs
//! sits next to it. The tabs are restored when FilesCtrl starts again, but a start after FilesCtrl
//! was closed never reconnects to a server: those tabs are left out.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use serde::{Deserialize, Serialize};

use crate::data::settings;
use crate::events::{self, Event};
use crate::fs::{Location, archive, crypto};
use crate::i18n::{f, t};
use crate::ui::browser::{B, Browser};
use crate::ui::widgets::*;
use crate::ui::window::Window;

pub const MAX_TABS: usize = 12;

pub struct Pane {
    pub right: bool,
    pub tabs: RefCell<Vec<B>>,
    pub active: Cell<usize>,
    pub stack: gtk::Stack,
}

struct State {
    left: Rc<Pane>,
    right: Rc<Pane>,
    wide: Cell<bool>,
    focused_right: Cell<bool>,
    files: gtk::Box,
    sep: gtk::Separator,
    win: Window,
}

thread_local! {
    static STATE: RefCell<Option<Rc<State>>> = const { RefCell::new(None) };
    static SAVE_PENDING: Cell<bool> = const { Cell::new(false) };
}

fn state() -> Option<Rc<State>> {
    STATE.with(|s| s.borrow().clone())
}

pub fn wide() -> bool {
    state().map(|s| s.wide.get()).unwrap_or(false)
}

/// Two panes are showing.
pub fn dual_on() -> bool {
    wide() && settings::load().dual_pane
}

fn pane_of(b: &B) -> Option<Rc<Pane>> {
    let s = state()?;
    if s.right.tabs.borrow().iter().any(|x| Rc::ptr_eq(x, b)) { Some(s.right.clone()) } else { Some(s.left.clone()) }
}

pub fn tab_count(b: &B) -> usize {
    pane_of(b).map(|p| p.tabs.borrow().len()).unwrap_or(1)
}

/// The tab on screen in the pane last touched, which is the one that shows when there is room for one (Places, shortcuts and "Open" act on it).
pub fn focused() -> Option<B> {
    let s = state()?;
    let p = if s.focused_right.get() { &s.right } else { &s.left };
    p.tabs.borrow().get(p.active.get()).cloned()
}

/// The folder showing in the other pane, in dual pane.
pub fn other_location(b: &B) -> Option<Location> {
    if !dual_on() {
        return None;
    }
    let s = state()?;
    let mine = pane_of(b)?;
    let other = if mine.right { &s.left } else { &s.right };
    let t = other.tabs.borrow().get(other.active.get()).cloned()?;
    Some(t.location())
}

fn new_browser(win: &Window, pane: &Rc<Pane>, loc: Option<Location>) -> B {
    let b = Browser::new(win, loc);
    b.pane_right.set(pane.right);
    let pw = Rc::downgrade(pane);
    *b.on_location.borrow_mut() = Some(Rc::new(move || {
        if let Some(p) = pw.upgrade() {
            refresh_strips(&p);
        }
        save_soon();
    }));
    // Touching a pane makes it the focused one.
    let click = gtk::GestureClick::new();
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    let right = pane.right;
    click.connect_pressed(move |_, _, _, _| {
        if let Some(s) = state() {
            if s.focused_right.replace(right) != right {
                mark_focus();
            }
        }
    });
    b.root.add_controller(click);
    b
}

fn show(pane: &Rc<Pane>) {
    let tabs = pane.tabs.borrow();
    let i = pane.active.get().min(tabs.len().saturating_sub(1));
    pane.active.set(i);
    if let Some(b) = tabs.get(i) {
        if b.root.parent().is_none() {
            pane.stack.add_child(&b.root);
        }
        pane.stack.set_visible_child(&b.root);
        let b = b.clone();
        glib::idle_add_local_once(move || {
            b.ensure_loaded();
            b.update_header();
        });
    }
    drop(tabs);
    refresh_strips(pane);
}

/// The selected tab is in the accent only in the pane last touched (BrowserPanes.kt), raised in the other.
fn mark_focus() {
    let Some(s) = state() else { return };
    for p in [&s.left, &s.right] {
        let focused = !dual_on() || s.focused_right.get() == p.right;
        for b in p.tabs.borrow().iter() {
            if focused {
                b.tab_strip.add_css_class("focused");
            } else {
                b.tab_strip.remove_css_class("focused");
            }
        }
    }
}

/// The tab strip of every tab in [pane] (shown when there are several tabs, or two panes).
fn refresh_strips(pane: &Rc<Pane>) {
    let tabs = pane.tabs.borrow().clone();
    let show_strip = tabs.len() > 1 || dual_on();
    glib::idle_add_local_once(mark_focus);
    for (ti, b) in tabs.iter().enumerate() {
        let strip = &b.tab_strip;
        clear(strip);
        strip.set_visible(show_strip && ti == pane.active.get());
        if !strip.is_visible() {
            continue;
        }
        let sc_box = hbox(6);
        for (i, tb) in tabs.iter().enumerate() {
            let chip = hbox(2);
            chip.add_css_class("tab-chip");
            if i == pane.active.get() {
                chip.add_css_class("active");
            }
            let name = tb.title_text();
            let l = gtk::Button::builder().label(if name.is_empty() { "…".to_string() } else { name.clone() }).css_classes(["flat", "tab-label"]).build();
            let pw = Rc::downgrade(pane);
            l.connect_clicked(move |_| {
                if let Some(p) = pw.upgrade() {
                    p.active.set(i);
                    show(&p);
                    save_soon();
                }
            });
            chip.append(&l);
            if tabs.len() > 1 {
                let x = gtk::Button::builder().icon_name("window-close-symbolic").tooltip_text(f("Close tab {name}", &[("name", &name)])).css_classes(["flat", "tab-close"]).build();
                let pw = Rc::downgrade(pane);
                x.connect_clicked(move |_| {
                    if let Some(p) = pw.upgrade() {
                        close_index(&p, i);
                    }
                });
                chip.append(&x);
            }
            sc_box.append(&chip);
        }
        if tabs.len() < MAX_TABS {
            let add = gtk::Button::builder().icon_name("tab-new-symbolic").tooltip_text(t("New tab")).css_classes(["flat", "tab-add"]).build();
            let bw = Rc::downgrade(b);
            add.connect_clicked(move |_| {
                if let Some(b) = bw.upgrade() {
                    open_tab(&b, b.location());
                }
            });
            sc_box.append(&add);
        }
        let sc = gtk::ScrolledWindow::builder().vscrollbar_policy(gtk::PolicyType::Never).hscrollbar_policy(gtk::PolicyType::External).hexpand(true).child(&sc_box).build();
        strip.append(&sc);
    }
}

pub fn open_tab(from: &B, loc: Location) {
    let (Some(s), Some(p)) = (state(), pane_of(from)) else { return };
    if p.tabs.borrow().len() >= MAX_TABS {
        return;
    }
    let at = (p.active.get() + 1).min(p.tabs.borrow().len());
    let b = new_browser(&s.win, &p, Some(loc));
    p.tabs.borrow_mut().insert(at, b);
    p.active.set(at);
    show(&p);
    save_soon();
}

pub fn close_tab(b: &B) {
    let Some(p) = pane_of(b) else { return };
    let i = p.tabs.borrow().iter().position(|x| Rc::ptr_eq(x, b));
    if let Some(i) = i {
        close_index(&p, i);
    }
}

fn close_index(p: &Rc<Pane>, i: usize) {
    if p.tabs.borrow().len() <= 1 || i >= p.tabs.borrow().len() {
        return;
    }
    let gone = p.tabs.borrow_mut().remove(i);
    if gone.root.parent().is_some() {
        p.stack.remove(&gone.root);
    }
    let a = p.active.get();
    if a > i || a >= p.tabs.borrow().len() {
        p.active.set(a.saturating_sub(1));
    }
    show(p);
    save_soon();
}

pub fn open_in_other_pane(from: &B, loc: Location) {
    let (Some(s), Some(mine)) = (state(), pane_of(from)) else { return };
    let other = if mine.right { s.left.clone() } else { s.right.clone() };
    let t = other.tabs.borrow().get(other.active.get()).cloned();
    if let Some(t) = t {
        t.navigate(loc, true);
    }
}

/// Opens [loc] in the focused tab (Places, shortcuts, other apps).
pub fn open_location(loc: Location) {
    if let Some(b) = focused() {
        b.navigate(loc, true);
    }
}

pub fn show_items(folder: Location, items: Vec<String>) {
    if let Some(b) = focused() {
        b.show_items(folder, items);
    }
}

/// Back in the focused tab; false when there's nowhere to go back to.
pub fn back() -> bool {
    focused().map(|b| b.back()).unwrap_or(false)
}

// ---------- Saved between starts ----------

#[derive(Serialize, Deserialize, Default)]
struct Snapshot {
    left: Vec<String>,
    left_active: usize,
    right: Vec<String>,
    right_active: usize,
    focused_right: bool,
}

/// Where a tab is remembered: inside a vault, the folder the vault is in (decrypted names are never
/// written down).
fn savable(loc: &Location) -> Location {
    if let Some(f) = crypto::folder_of(&loc.vfs) {
        return savable(&f.parent());
    }
    loc.clone()
}

/// On a server, or in an archive or vault stored on one.
fn on_network(loc: &Location) -> bool {
    let mut l = savable(loc);
    for _ in 0..8 {
        if l.is_remote() || l.vfs.starts_with(crate::fs::registry::GIO) {
            return true;
        }
        match archive::archive_of(&l.vfs) {
            Some(a) => l = savable(&a),
            None => return false,
        }
    }
    false
}

pub fn save_soon() {
    if SAVE_PENDING.with(|p| p.replace(true)) {
        return;
    }
    glib::timeout_add_local_once(std::time::Duration::from_millis(800), || {
        SAVE_PENDING.with(|p| p.set(false));
        save_now();
    });
}

pub fn save_now() {
    let Some(s) = state() else { return };
    let keys = |p: &Rc<Pane>| p.tabs.borrow().iter().map(|b| savable(&b.location()).key()).collect::<Vec<_>>();
    let snap = Snapshot { left: keys(&s.left), left_active: s.left.active.get(), right: keys(&s.right), right_active: s.right.active.get(), focused_right: s.focused_right.get() };
    let text = serde_json::to_string(&snap).unwrap_or_default();
    std::thread::spawn(move || settings::set_tabs(&text));
}

fn restore(win: &Window, pane: &Rc<Pane>, keys: &[String], active: usize) {
    let mut tabs = vec![];
    let mut act = active;
    for (i, k) in keys.iter().enumerate().take(MAX_TABS) {
        let Some(loc) = Location::from_key(k) else { continue };
        // A fresh start never reconnects to a server.
        if on_network(&loc) {
            if i <= active && act > 0 {
                act -= 1;
            }
            continue;
        }
        tabs.push(new_browser(win, pane, Some(loc)));
    }
    if tabs.is_empty() {
        tabs.push(new_browser(win, pane, None));
    }
    pane.active.set(act.min(tabs.len() - 1));
    *pane.tabs.borrow_mut() = tabs;
}

/// The Files tab's content: the panes.
pub fn files_view(win: &Window) -> gtk::Widget {
    let mk = |right: bool| Rc::new(Pane { right, tabs: RefCell::new(vec![]), active: Cell::new(0), stack: gtk::Stack::builder().hexpand(true).build() });
    let (left, right) = (mk(false), mk(true));
    let files = hbox(0);
    files.append(&left.stack);
    let sep = gtk::Separator::new(gtk::Orientation::Vertical);
    files.append(&sep);
    files.append(&right.stack);
    let s = Rc::new(State { left: left.clone(), right: right.clone(), wide: Cell::new(false), focused_right: Cell::new(false), files: files.clone(), sep, win: win.clone() });
    STATE.with(|st| st.replace(Some(s.clone())));
    // The tabs from last time (read once the data key is available; never blocks the start).
    let snap: Snapshot = serde_json::from_str(&settings::tabs()).unwrap_or_default();
    restore(win, &left, &snap.left, snap.left_active);
    restore(win, &right, &snap.right, snap.right_active);
    s.focused_right.set(snap.focused_right);
    layout();
    events::on(Event::Settings, &files, |_| layout());
    files.upcast()
}

/// Wide window: the second pane shows when dual pane is on.
pub fn set_wide(on: bool) {
    let Some(s) = state() else { return };
    if s.wide.replace(on) != on {
        layout();
    }
}

fn layout() {
    let Some(s) = state() else { return };
    let dual = dual_on();
    s.sep.set_visible(dual);
    // (Room for one: the half you worked in, also after the phone was turned.)
    for p in [&s.left, &s.right] {
        let shows = dual || s.focused_right.get() == p.right;
        p.stack.set_visible(shows);
        if shows {
            show(p);
        }
    }
    refresh_strips(&s.left);
    refresh_strips(&s.right);
    for p in [&s.left, &s.right] {
        for b in p.tabs.borrow().iter() {
            b.update_header();
        }
    }
    let _ = &s.files;
}
