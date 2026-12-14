// SPDX-License-Identifier: GPL-3.0-only
//! Places (Places.kt): this phone's storage as the hero with a ring for the space used, SD cards,
//! USB drives and phones or cameras gvfs mounted, the saved network locations with "Add network",
//! and the bookmarks.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::data::{bookmarks, servers};
use crate::events::{self, Event};
use crate::fs::{Location, Space, local, registry};
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::util;
use crate::ui::widgets::*;
use crate::ui::window::Window;

thread_local! {
    static REFRESH: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
}

pub fn refresh() {
    if let Some(f) = REFRESH.with(|r| r.borrow().clone()) {
        f();
    }
}

fn used_percent(sp: Space) -> i64 {
    ((1.0 - sp.free as f64 / sp.total as f64) * 100.0).clamp(0.0, 100.0) as i64
}

/// The open place: the focused tab's location.
fn current() -> Option<Location> {
    crate::ui::tabs::focused().map(|b| b.location())
}

fn open(loc: Location) {
    crate::ui::home::select_tab("files");
    crate::ui::tabs::open_location(loc);
}

/// A ring for the used share, with the free space inside (CtrlHeroRing).
fn ring(frac: f64, free: &str) -> gtk::Overlay {
    let area = gtk::DrawingArea::builder().content_width(184).content_height(184).halign(gtk::Align::Center).build();
    area.set_draw_func(move |a, cr, w, h| {
        let size = w.min(h) as f64;
        let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
        let r = size / 2.0 - 10.0;
        let style = a.style_context();
        #[allow(deprecated)]
        let accent = style.lookup_color("accent_bg_color").unwrap_or(gtk::gdk::RGBA::new(0.22, 0.74, 0.97, 1.0));
        #[allow(deprecated)]
        let track = style.lookup_color("ctrl_raised").unwrap_or(gtk::gdk::RGBA::new(0.5, 0.5, 0.5, 0.25));
        cr.set_line_width(12.0);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.set_source_rgba(track.red() as f64, track.green() as f64, track.blue() as f64, track.alpha().max(0.25) as f64);
        cr.arc(cx, cy, r, 0.0, std::f64::consts::TAU);
        let _ = cr.stroke();
        if frac > 0.0 {
            cr.set_source_rgba(accent.red() as f64, accent.green() as f64, accent.blue() as f64, 1.0);
            let start = -std::f64::consts::FRAC_PI_2;
            cr.arc(cx, cy, r, start, start + std::f64::consts::TAU * frac.clamp(0.0, 1.0));
            let _ = cr.stroke();
        }
    });
    let o = gtk::Overlay::new();
    o.set_child(Some(&area));
    let (num, unit) = match free.rsplit_once(' ') {
        Some((n, u)) => (n.to_string(), u.to_string()),
        None => (free.to_string(), String::new()),
    };
    let b = hbox(4);
    b.set_halign(gtk::Align::Center);
    b.set_valign(gtk::Align::Center);
    b.append(&gtk::Label::builder().label(&num).css_classes(["big-number"]).build());
    if !unit.is_empty() {
        b.append(&gtk::Label::builder().label(&unit).css_classes(["big-unit"]).valign(gtk::Align::End).build());
    }
    o.add_overlay(&b);
    o
}

fn place_row(lead: &gtk::Widget, title: &str, meta: Option<&str>, usage: Option<Space>, status: Option<gtk::Widget>, trailing: Vec<gtk::Widget>, on: impl Fn() + 'static) -> gtk::Box {
    let row = hbox(0);
    row.add_css_class("place-line");
    let main = hbox(12);
    main.set_hexpand(true);
    let lw = gtk::Box::builder().width_request(52).valign(gtk::Align::Center).build();
    lw.append(lead);
    main.append(&lw);
    let tx = vbox(3);
    tx.set_hexpand(true);
    tx.set_valign(gtk::Align::Center);
    tx.append(&gtk::Label::builder().label(title).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["file-name"]).build());
    if let Some(m) = meta.filter(|m| !m.is_empty()) {
        tx.append(&gtk::Label::builder().label(m).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["file-meta"]).build());
    }
    if let Some(sp) = usage {
        tx.append(&progress_line(1.0 - sp.free as f64 / sp.total as f64));
    }
    main.append(&tx);
    if let Some(s) = status {
        s.set_valign(gtk::Align::Center);
        s.set_margin_start(12);
        main.append(&s);
    }
    let btn = gtk::Button::builder().child(&main).css_classes(["flat", "place-button"]).hexpand(true).build();
    btn.connect_clicked(move |_| on());
    row.append(&btn);
    for tw in trailing {
        tw.set_valign(gtk::Align::Center);
        row.append(&tw);
    }
    row
}

fn chip(text: &str) -> gtk::Widget {
    gtk::Label::builder().label(text).css_classes(["proto-chip"]).halign(gtk::Align::Start).build().upcast()
}

fn dot(on: bool) -> gtk::Widget {
    let d = gtk::Box::builder().css_classes(["status-dot"]).width_request(8).height_request(8).build();
    if on {
        d.add_css_class("on");
    }
    d.upcast()
}

fn status_label(text: &str) -> gtk::Widget {
    gtk::Label::builder().label(text.to_uppercase()).css_classes(["status-pill"]).build().upcast()
}

pub fn view(win: &Window) -> gtk::Widget {
    let col = vbox(0);
    col.add_css_class("places");
    let sc = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).child(&adw::Clamp::builder().maximum_size(720).child(&col).build()).build();
    sc.add_css_class("tab-content");
    let tv = adw::ToolbarView::new();
    let hb = adw::HeaderBar::builder().show_title(false).show_end_title_buttons(false).show_start_title_buttons(false).build();
    hb.pack_start(&gtk::Label::builder().label("FILES").css_classes(["wordmark"]).build());
    hb.pack_end(&crate::ui::home::profile_button(win));
    tv.add_top_bar(&hb);
    tv.set_content(Some(&sc));
    let w = win.clone();
    let c2 = col.clone();
    let build: Rc<dyn Fn()> = Rc::new(move || build(&w, &c2));
    build();
    REFRESH.with(|r| r.replace(Some(build.clone())));
    let b2 = build.clone();
    events::on(Event::Servers, &col, move |_| b2());
    let b2 = build.clone();
    events::on(Event::Bookmarks, &col, move |_| b2());
    // Cards and drives coming and going.
    let vm = gio::VolumeMonitor::get();
    let b2 = Rc::downgrade(&build);
    let again = move || {
        if let Some(b) = b2.upgrade() {
            b();
        }
    };
    let a2 = again.clone();
    vm.connect_mount_added(move |_, _| a2());
    vm.connect_mount_removed(move |_, _| again());
    tv.upcast()
}

fn build(win: &Window, col: &gtk::Box) {
    clear(col);
    let title = vbox(2);
    title.add_css_class("tab-head");
    title.append(&gtk::Label::builder().label(t("This phone").to_uppercase()).xalign(0.0).css_classes(["ctrl-label"]).build());
    title.append(&gtk::Label::builder().label(t("Places")).xalign(0.0).css_classes(["page-title"]).build());
    col.append(&title);
    let cur = current();
    let vols = local::volumes();
    // The hero: this phone's main storage, free space as the big number.
    if let Some(primary) = vols.iter().find(|v| v.primary).cloned() {
        let card = vbox(10);
        card.add_css_class("hero-card");
        let top = hbox(8);
        let l = gtk::Label::builder().label(format!("{} · {}", t("Storage"), primary.label).to_uppercase()).xalign(0.0).hexpand(true).css_classes(["ctrl-label"]).build();
        top.append(&l);
        let trailing = gtk::Label::builder().css_classes(["ctrl-label", "accent-text"]).build();
        top.append(&trailing);
        card.append(&top);
        let ring_slot = vbox(0);
        card.append(&ring_slot);
        let meta = gtk::Label::builder().css_classes(["mono", "dim-label"]).build();
        card.append(&meta);
        let is_open = cur.as_ref().map(|c| c.is_local() && crate::fs::paths::is_within(&c.path, &primary.path)).unwrap_or(false);
        let path = primary.path.clone();
        let (rs, tr, me) = (ring_slot.clone(), trailing.clone(), meta.clone());
        rt::spawn_local(async move {
            let sp = rt::thread(move || local::statvfs(&path)).await.filter(|s| s.total > 0);
            let free = sp.map(|s| util::size(s.free)).unwrap_or_else(|| "—".into());
            rs.append(&ring(sp.map(|s| 1.0 - s.free as f64 / s.total as f64).unwrap_or(0.0), &free));
            tr.set_label(&if is_open { t("Open").to_uppercase() } else { sp.map(|s| f("{n}% used", &[("n", &used_percent(s))])).unwrap_or_default() });
            if let Some(s) = sp {
                me.set_label(&f("{free} free of {total}", &[("free", &util::size(s.free)), ("total", &util::size(s.total))]));
            }
        });
        let btn = gtk::Button::builder().child(&card).css_classes(["flat", "hero-button"]).build();
        let p = primary.path.clone();
        btn.connect_clicked(move |_| open(Location::local(p.clone())));
        col.append(&btn);
    }
    // SD cards, USB drives, and phones or cameras gvfs mounted.
    let others: Vec<_> = vols.iter().filter(|v| !v.primary).cloned().collect();
    let gvfs: Vec<gio::Mount> = gio::VolumeMonitor::get()
        .mounts()
        .into_iter()
        .filter(|m| {
            let uri = m.root().uri().to_string();
            let scheme = uri.split(':').next().unwrap_or("");
            ["mtp", "gphoto2", "afc"].contains(&scheme)
        })
        .collect();
    if !others.is_empty() || !gvfs.is_empty() {
        col.append(&section_header(t("This phone"), None));
        for v in others {
            let ic = if v.usb { "drive-harddisk-usb-symbolic" } else { "filesctrl-sd-symbolic" };
            let row = place_row(&icon(ic, 20, &["dim-label"]).upcast(), &v.label, None, None, None, vec![], {
                let p = v.path.clone();
                move || open(Location::local(p.clone()))
            });
            let is_open = cur.as_ref().map(|c| c.is_local() && crate::fs::paths::is_within(&c.path, &v.path)).unwrap_or(false);
            col.append(&row);
            let path = v.path.clone();
            let r2 = row.clone();
            rt::spawn_local(async move {
                let sp = rt::thread(move || local::statvfs(&path)).await.filter(|s| s.total > 0);
                if let Some(s) = sp {
                    if let Some(tx) = find_texts(&r2) {
                        tx.append(&gtk::Label::builder().label(f("{free} free of {total}", &[("free", &util::size(s.free)), ("total", &util::size(s.total))])).xalign(0.0).css_classes(["file-meta"]).build());
                        tx.append(&progress_line(1.0 - s.free as f64 / s.total as f64));
                    }
                }
            });
            if is_open {
                if let Some(main) = r2_main(&row) {
                    main.append(&status_label(t("Open")));
                }
            }
        }
        for m in gvfs {
            let uri = m.root().uri().to_string();
            let id = format!("{}{}", registry::GIO, uri);
            let row = place_row(&icon("phone-symbolic", 20, &["dim-label"]).upcast(), &m.name(), None, None, Some(dot(cur.as_ref().map(|c| c.vfs == id).unwrap_or(false))), vec![], move || open(Location::new(id.clone(), "/")));
            col.append(&row);
        }
    }
    // Saved servers or bookmarks that are encrypted and can't be opened: say so.
    if servers::unreadable() || bookmarks::unreadable() {
        col.append(&unreadable_card(win));
    }
    let list = servers::all_plain();
    col.append(&section_header(t("Network"), Some(&format!("{:02}", list.len()))));
    for s in list {
        let id = registry::net_id(&s.id);
        let connected = registry::connected(&s.id).is_some();
        let is_open = cur.as_ref().map(|c| c.vfs == id).unwrap_or(false);
        let meta = if s.is_plain_http() { f("{place} · {note}", &[("place", &s.host), ("note", &t("Not encrypted (HTTP)"))]) } else { s.host.clone() };
        let edit = gtk::Button::builder().icon_name("document-edit-symbolic").tooltip_text(f("Edit {name}", &[("name", &s.title())])).css_classes(["flat", "row-menu"]).build();
        let (w2, sid) = (win.clone(), s.id.clone());
        edit.connect_clicked(move |_| crate::ui::server_edit::open(&w2, Some(&sid)));
        let label: String = s.type_.label().to_uppercase().chars().take(6).collect();
        let id2 = id.clone();
        let row = place_row(&chip(&label), &s.title(), Some(&meta), None, Some(dot(is_open || connected)), vec![edit.upcast()], move || open(Location::new(id2.clone(), "/")));
        col.append(&row);
        // Storage use for servers that are connected (the list itself never connects).
        if connected {
            let r2 = row.clone();
            let sid = s.id.clone();
            let host = s.host.clone();
            rt::spawn_local(async move {
                let sp = rt::thread(move || registry::connected(&sid).and_then(|v| v.space("/"))).await.filter(|x| x.total > 0);
                if let (Some(sp), Some(tx)) = (sp, find_texts(&r2)) {
                    if let Some(m) = tx.first_child().and_then(|c| c.next_sibling()).and_downcast::<gtk::Label>() {
                        m.set_label(&f("{used} of {total} used", &[("used", &util::size(sp.total - sp.free)), ("total", &util::size(sp.total))]));
                    }
                    tx.append(&progress_line(1.0 - sp.free as f64 / sp.total as f64));
                    let _ = host;
                }
            });
        }
    }
    let add = hbox(10);
    add.append(&icon("list-add-symbolic", 20, &["accent-icon"]));
    let tx = vbox(0);
    tx.append(&gtk::Label::builder().label(t("Add network")).xalign(0.0).css_classes(["file-name", "strong"]).build());
    tx.append(&gtk::Label::builder().label(t("NFS, SMB, SFTP, FTP or WebDAV")).xalign(0.0).css_classes(["file-meta"]).build());
    add.append(&tx);
    let add_btn = gtk::Button::builder().child(&add).css_classes(["outline-button", "add-network"]).build();
    let w2 = win.clone();
    add_btn.connect_clicked(move |_| crate::ui::server_edit::open(&w2, None));
    col.append(&add_btn);
    let marks = bookmarks::all();
    if !marks.is_empty() {
        col.append(&section_header(t("Bookmarks"), None));
        for b in marks {
            let Some(loc) = b.location() else { continue };
            let mut trailing: Vec<gtk::Widget> = vec![];
            if crate::data::shortcuts::can_pin(&loc) {
                let h = gtk::Button::builder().icon_name("go-home-symbolic").tooltip_text(t("Add to home screen")).css_classes(["flat", "row-menu"]).build();
                let (w2, n, l) = (win.clone(), b.name.clone(), loc.clone());
                h.connect_clicked(move |_| crate::ui::browser::pin_shortcut(&w2, &n, &l));
                trailing.push(h.upcast());
            }
            let x = gtk::Button::builder().icon_name("window-close-symbolic").tooltip_text(t("Remove bookmark")).css_classes(["flat", "row-menu"]).build();
            let l = loc.clone();
            x.connect_clicked(move |_| bookmarks::remove(&l));
            trailing.push(x.upcast());
            let l = loc.clone();
            col.append(&place_row(&icon("user-bookmarks-symbolic", 20, &["dim-label"]).upcast(), &b.name, Some(&registry::title_of(&loc.vfs)), None, None, trailing, move || open(l.clone())));
        }
    }
    let _ = glib::MainContext::default();
}

fn r2_main(row: &gtk::Box) -> Option<gtk::Box> {
    row.first_child().and_downcast::<gtk::Button>()?.child().and_downcast::<gtk::Box>()
}

fn find_texts(row: &gtk::Box) -> Option<gtk::Box> {
    let main = r2_main(row)?;
    main.first_child()?.next_sibling().and_downcast::<gtk::Box>()
}

/// The saved servers or bookmarks are encrypted and can't be opened: say so, offer to try again, and
/// only start without them when asked to.
fn unreadable_card(win: &Window) -> gtk::Box {
    let b = vbox(6);
    b.add_css_class("unreadable-card");
    b.append(&label(t("Can't open your saved servers and bookmarks"), &["strong"]));
    b.append(&label(t("They are stored encrypted on this phone, and the key that opens them is missing from the phone's secure storage or no longer matches. Nothing has been deleted or changed. Try again first; restarting the phone can help too. FilesCtrl itself still works: you can browse the phone and add servers again."), &["dim-label"]));
    let row = hbox(8);
    row.append(&flat(t("Try again"), |_| {
        rt::spawn_local(async {
            rt::thread(|| {
                servers::retry();
                bookmarks::retry();
            })
            .await;
        });
    }));
    let w = win.clone();
    row.append(&flat(t("Start without them"), move |_| {
        confirm(w.widget(), t("Start without your saved servers and bookmarks?"), t("Only do this if trying again doesn't help. What can't be opened is kept aside on this phone, not deleted, but FilesCtrl won't show it. You can then add your servers and bookmarks again."), t("Start without them"), true, || {
            servers::start_empty();
            bookmarks::start_empty();
        });
    }));
    b.append(&row);
    b
}
