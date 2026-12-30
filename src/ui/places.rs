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
    /// The cards and drives have been asked for (the first time waits for gvfs's services).
    static DRIVES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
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

/// The Pulse hero ring (CtrlHeroRing): one ring showing the used share in the accent, a sweep from the
/// accent to a lighter tint and back, over a blurred copy of itself for a soft glow (glow.rs), with the free
/// space inside. 236 by 236 with an 18 wide stroke, filling up over 0.9 s.
fn ring(frac: f64, free: &str) -> gtk::Overlay {
    const SIZE: i32 = 236;
    const STROKE: f64 = 18.0;
    let area = gtk::DrawingArea::builder().content_width(SIZE).content_height(SIZE).halign(gtk::Align::Center).build();
    let shown = Rc::new(std::cell::Cell::new(0.0f64));
    let target = frac.clamp(0.0, 1.0);
    let sh = shown.clone();
    area.set_draw_func(move |_, cr, w, h| {
        let pal = crate::theme::palette();
        let size = w.min(h) as f64;
        let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
        let r = size / 2.0 - (STROKE / 2.0 + 8.0);
        let set = |c: crate::theme::Rgb, a: f64| cr.set_source_rgba(c.0 as f64, c.1 as f64, c.2 as f64, a);
        set(pal.ring_track, 1.0);
        cr.set_line_width(STROKE);
        cr.arc(cx, cy, r, 0.0, std::f64::consts::TAU);
        let _ = cr.stroke();
        let sweep = sh.get() * std::f64::consts::TAU;
        if sweep <= 0.0 {
            return;
        }
        let start = -std::f64::consts::FRAC_PI_2;
        let light = pal.accent.lerp(crate::theme::Rgb(1.0, 1.0, 1.0), 0.45);
        // Drawn in short pieces so the colour runs along the ring: accent, lighter halfway round, accent.
        let draw = |width: f64, alpha: f64| {
            cr.set_line_width(width);
            cr.set_line_cap(gtk::cairo::LineCap::Round);
            let n = ((sweep / std::f64::consts::TAU) * 120.0).ceil().max(1.0) as usize;
            for i in 0..n {
                let a0 = start + sweep * i as f64 / n as f64;
                let a1 = start + sweep * (i + 1) as f64 / n as f64;
                let pos = ((a0 + a1) / 2.0 - start) / std::f64::consts::TAU;
                let f = 1.0 - (pos * 2.0 - 1.0).abs();
                set(pal.accent.lerp(light, f as f32), alpha);
                if i > 0 && i + 1 < n {
                    cr.set_line_cap(gtk::cairo::LineCap::Butt);
                } else {
                    cr.set_line_cap(gtk::cairo::LineCap::Round);
                }
                cr.arc(cx, cy, r, a0, a1 + 0.002);
                let _ = cr.stroke();
            }
        };
        draw(STROKE, 1.0);
    });
    // The glow: a copy of the ring at 55% (35% in light) under it, blurred 14 (glow.rs).
    let sg = shown.clone();
    let glow = crate::ui::glow::Glow::new(&crate::ui::flat::Flat::new(&area), 14.0, move |cr, w, h| {
        let sweep = sg.get() * std::f64::consts::TAU;
        if sweep <= 0.0 {
            return;
        }
        let pal = crate::theme::palette();
        let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
        let r = w.min(h) as f64 / 2.0 - (STROKE / 2.0 + 8.0);
        let start = -std::f64::consts::FRAC_PI_2;
        let light = pal.accent.lerp(crate::theme::Rgb(1.0, 1.0, 1.0), 0.45);
        let alpha = if pal.dark { 0.55 } else { 0.35 };
        cr.set_line_width(STROKE);
        let n = ((sweep / std::f64::consts::TAU) * 120.0).ceil().max(1.0) as usize;
        for i in 0..n {
            let a0 = start + sweep * i as f64 / n as f64;
            let a1 = start + sweep * (i + 1) as f64 / n as f64;
            let f = 1.0 - (((a0 + a1) / 2.0 - start) / std::f64::consts::TAU * 2.0 - 1.0).abs();
            let c = pal.accent.lerp(light, f as f32);
            cr.set_source_rgba(c.0 as f64, c.1 as f64, c.2 as f64, alpha);
            cr.set_line_cap(if i > 0 && i + 1 < n { gtk::cairo::LineCap::Butt } else { gtk::cairo::LineCap::Round });
            cr.arc(cx, cy, r, a0, a1 + 0.002);
            let _ = cr.stroke();
        }
    });
    // Fills up like the Android ring (tween 900 ms), once it's on screen. (A tick callback added to a
    // hidden ring would keep the frame clock running at 60 Hz without ever being called.)
    let started = std::rc::Rc::new(std::cell::Cell::new(false));
    area.connect_map(move |a| {
        if started.replace(true) {
            return;
        }
        let a2 = a.clone();
        let shown = shown.clone();
        let begin = std::time::Instant::now();
        a.add_tick_callback(move |_, _| {
            let p = (begin.elapsed().as_secs_f64() / 0.9).min(1.0);
            let eased = 1.0 - (1.0 - p).powi(3);
            shown.set(target * eased);
            a2.queue_draw();
            if p >= 1.0 { gtk::glib::ControlFlow::Break } else { gtk::glib::ControlFlow::Continue }
        });
    });
    let o = gtk::Overlay::new();
    o.set_child(Some(&glow));
    let (num, unit) = match free.rsplit_once(' ') {
        Some((n, u)) => (n.to_string(), u.to_string()),
        None => (free.to_string(), String::new()),
    };
    let b = hbox(0);
    b.set_halign(gtk::Align::Center);
    b.set_valign(gtk::Align::Center);
    b.append(&gtk::Label::builder().label(&num).css_classes(["big-number"]).build());
    if !unit.is_empty() {
        b.append(&gtk::Label::builder().label(format!(" {unit}")).css_classes(["big-unit"]).valign(gtk::Align::End).build());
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
    let hb = adw::HeaderBar::builder().show_title(false).show_end_title_buttons(false).show_start_title_buttons(false).css_classes(["places-top"]).build();
    hb.pack_start(&gtk::Label::builder().label("FilesCtrl").css_classes(["wordmark"]).build());
    hb.pack_end(&crate::ui::home::profile_button(win));
    tv.add_top_bar(&hb);
    tv.set_content(Some(&sc));
    let w = win.clone();
    let c2 = col.clone();
    let shown = Rc::new(std::cell::Cell::new(false));
    let sh = shown.clone();
    // Built when the tab is first shown, not with the window.
    let build: Rc<dyn Fn()> = Rc::new(move || {
        if sh.get() {
            build(&w, &c2)
        }
    });
    REFRESH.with(|r| r.replace(Some(build.clone())));
    let b2 = build.clone();
    events::on(Event::Servers, &col, move |_| b2());
    let b2 = build.clone();
    events::on(Event::Bookmarks, &col, move |_| b2());
    // The ring is drawn in the palette's colours: draw it again when they change.
    let b2 = Rc::downgrade(&build);
    crate::theme::on_change(move || {
        if let Some(b) = b2.upgrade() {
            b();
        }
    });
    // The page first, then the cards and drives, and from then on their coming and going.
    let b2 = Rc::downgrade(&build);
    let c2 = col.clone();
    col.connect_map(move |_| {
        if shown.replace(true) {
            return;
        }
        if let Some(b) = b2.upgrade() {
            b();
        }
        let (b2, c2) = (b2.clone(), c2.clone());
        glib::timeout_add_local_once(std::time::Duration::from_millis(120), move || {
            DRIVES.with(|d| d.set(true));
            let vm = gio::VolumeMonitor::get();
            let again = move || {
                if let Some(b) = b2.upgrade() {
                    b();
                }
            };
            let a2 = again.clone();
            vm.connect_mount_added(move |_, _| a2());
            vm.connect_mount_removed(move |_, _| again());
            if let Some(slot) = drives_slot(&c2) {
                fill_drives(&slot);
            }
        });
    });
    tv.upcast()
}

const DRIVES_SLOT: &str = "drives";

fn drives_slot(col: &gtk::Box) -> Option<gtk::Box> {
    let mut c = col.first_child();
    while let Some(x) = c {
        if x.widget_name() == DRIVES_SLOT {
            return x.downcast().ok();
        }
        c = x.next_sibling();
    }
    None
}

/// SD cards, USB drives, and phones or cameras gvfs mounted (nothing until they have been asked for).
fn fill_drives(col: &gtk::Box) {
    clear(col);
    if !DRIVES.with(|d| d.get()) {
        return;
    }
    let cur = current();
    let vols = local::volumes();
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
                        tx.append(&gtk::Label::builder().label(f("{free} free of {total}", &[("free", &util::size(s.free)), ("total", &util::size(s.total))])).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["file-meta"]).build());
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
}

fn build(win: &Window, col: &gtk::Box) {
    clear(col);
    let title = vbox(2);
    title.add_css_class("tab-head");
    title.append(&gtk::Label::builder().label(t("This phone").to_uppercase()).xalign(0.0).css_classes(["ctrl-label"]).build());
    title.append(&gtk::Label::builder().label(t("Places")).xalign(0.0).css_classes(["tab-title"]).build());
    col.append(&title);
    let cur = current();
    // The hero: this phone's main storage, free space as the big number.
    {
        let primary = local::primary();
        // CtrlHeroCard: no box, the label row over the ring.
        let card = vbox(14);
        card.add_css_class("hero-card");
        let top = hbox(8);
        let l = gtk::Label::builder().label(format!("{} · {}", t("Storage"), primary.label)).xalign(0.0).hexpand(true).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["ctrl-label", "strong"]).build();
        top.append(&l);
        let trailing = gtk::Label::builder().css_classes(["ctrl-label", "strong"]).build();
        top.append(&trailing);
        card.append(&top);
        let ring_slot = vbox(0);
        card.append(&ring_slot);
        let meta = gtk::Label::builder().wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).justify(gtk::Justification::Center).css_classes(["mono", "dim-label", "ring-meta"]).build();
        card.append(&meta);
        let is_open = cur.as_ref().map(|c| c.is_local() && crate::fs::paths::is_within(&c.path, &primary.path)).unwrap_or(false);
        let path = primary.path.clone();
        let (rs, tr, me) = (ring_slot.clone(), trailing.clone(), meta.clone());
        rt::spawn_local(async move {
            let sp = rt::thread(move || local::statvfs(&path)).await.filter(|s| s.total > 0);
            let free = sp.map(|s| util::size(s.free)).unwrap_or_else(|| "—".into());
            rs.append(&ring(sp.map(|s| 1.0 - s.free as f64 / s.total as f64).unwrap_or(0.0), &free));
            tr.set_label(&if is_open { t("Open").to_string() } else { sp.map(|s| f("{n}% used", &[("n", &used_percent(s))])).unwrap_or_default() });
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
    let slot = vbox(0);
    slot.set_widget_name(DRIVES_SLOT);
    col.append(&slot);
    fill_drives(&slot);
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
        let meta = if s.is_plain_http() {
            f("{place} · {note}", &[("place", &s.host), ("note", &t("Not encrypted (HTTP)"))])
        } else if s.is_plain_ftp() {
            f("{place} · {note}", &[("place", &s.host), ("note", &t("Not encrypted (FTP)"))])
        } else { s.host.clone() };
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
    tx.set_valign(gtk::Align::Center);
    tx.append(&gtk::Label::builder().label(t("Add network")).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["file-name", "strong"]).build());
    tx.append(&gtk::Label::builder().label(t("NFS, SMB, SFTP, FTP or WebDAV")).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["file-meta"]).build());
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
            let (w2, l) = (win.clone(), loc.clone());
            x.connect_clicked(move |_| {
                if let Err(e) = bookmarks::remove(&l) {
                    w2.toast(&e);
                }
            });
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
    let silent = crate::data::sealed::silent();
    b.append(&label(if silent { t("This phone's keyring isn't answering, and it keeps the key that opens them. Nothing is lost: they come back by themselves when the keyring answers. Files on this phone work as usual.") } else { t("They are stored encrypted on this phone, and the key that opens them is missing from the phone's secure storage or no longer matches. Nothing has been deleted or changed. Try again first; restarting the phone can help too. Files on this phone work as usual.") }, &["dim-label"]));
    let row = hbox(8);
    row.append(&flat(t("Try again"), |_| {
        rt::spawn_local(async {
            rt::thread(|| {
                crate::data::sealed::try_now();
                servers::retry();
                bookmarks::retry();
            })
            .await;
        });
    }));
    let w = win.clone();
    let without = flat(t("Start without them"), move |_| {
        let w2 = w.clone();
        confirm(w.widget(), t("Start without your saved servers and bookmarks?"), t("Only do this if trying again doesn't help. What can't be opened is kept aside on this phone, not deleted, but FilesCtrl won't show it. You can then add your servers and bookmarks again."), t("Start without them"), true, move || {
            if !(servers::start_empty() & bookmarks::start_empty()) {
                w2.toast(t("This couldn't be set aside, so nothing has changed. Is this phone's storage full?"));
            }
        });
    });
    // (Not while the keyring is only silent: they may be back in a moment.)
    without.set_visible(!silent);
    row.append(&without);
    b.append(&row);
    b
}
