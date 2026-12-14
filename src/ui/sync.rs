// SPDX-License-Identifier: GPL-3.0-only
//! One-way folder sync (SyncScreen.kt): pick the destination, look at the dry run (what would be
//! copied, replaced and, with mirror, deleted), then sync. The sync runs as a transfer, and only
//! deletes what the confirmed dry run showed.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use adw::prelude::*;
use gtk::glib;

use crate::fs::Location;
use crate::i18n::{f, plural, t};
use crate::ops::{self, plan::SyncPlan};
use crate::rt;
use crate::ui::util;
use crate::ui::widgets::*;
use crate::ui::window::Window;

const SHOWN: usize = 200;

fn place(l: &Location) -> String {
    crate::ui::browser::display_path(l)
}

/// Starts with the destination picker; the sync page opens once a folder is chosen.
pub fn open(win: &Window, src: Location) {
    let w = win.clone();
    let s2 = src.clone();
    crate::ui::picker::pick_folder(
        win,
        t("Sync into which folder?"),
        t("Sync into this folder"),
        None,
        true,
        Rc::new(move |dest: Location| {
            if let Some(p) = ops::sync_problem(&s2, &dest) {
                w.toast(&p);
                return;
            }
            page(&w, s2.clone(), dest);
        }),
    );
}

struct St {
    dest: RefCell<Location>,
    mirror: Cell<bool>,
    plan: RefCell<Option<(SyncPlan, Location, bool)>>,
    cancel: RefCell<Option<Arc<AtomicBool>>>,
}

fn page(win: &Window, src: Location, dest: Location) {
    let st = Rc::new(St { dest: RefCell::new(dest), mirror: Cell::new(false), plan: RefCell::new(None), cancel: RefCell::new(None) });
    let col = column();
    let card = vbox(4);
    card.add_css_class("ctrl-card");
    card.append(&ctrl_label(t("From")));
    card.append(&label(&place(&src), &[]));
    let to_l = ctrl_label(t("To"));
    to_l.set_margin_top(10);
    card.append(&to_l);
    let to_row = hbox(8);
    let to_label = label(&place(&st.dest.borrow()), &[]);
    to_label.set_hexpand(true);
    to_row.append(&to_label);
    let change = gtk::Button::builder().label(t("Change")).css_classes(["flat", "accent-text"]).valign(gtk::Align::Center).build();
    to_row.append(&change);
    card.append(&to_row);
    col.append(&card);
    let g = group(None, None);
    let result = vbox(6);
    let invalidate = {
        let (st, result) = (st.clone(), result.clone());
        move || {
            if let Some(c) = st.cancel.borrow_mut().take() {
                c.store(true, Ordering::SeqCst);
            }
            st.plan.replace(None);
            clear(&result);
        }
    };
    let (st2, inv) = (st.clone(), invalidate.clone());
    let mirror = switch_row(t("Mirror: also delete"), Some(t("Delete what's in the destination but not in this folder, so both end up the same")), None, false, move |on| {
        st2.mirror.set(on);
        inv();
    });
    g.add(&mirror);
    col.append(&g);
    col.append(&label(t("One way only: nothing in this folder is ever changed. Files missing in the destination are copied; a file that has another size there, or is older by more than 2 seconds, is replaced. A newer file of the same size in the destination is left alone. Folder links aren't followed."), &["dim-label", "caption"]));
    col.append(&result);
    let buttons = hbox(12);
    buttons.set_margin_start(16);
    buttons.set_margin_end(16);
    buttons.set_margin_top(8);
    buttons.set_margin_bottom(16);
    let dry = gtk::Button::builder().label(t("Dry run")).css_classes(["outline-button"]).hexpand(true).build();
    let go = gtk::Button::builder().label(t("Sync")).css_classes(["accent-button"]).hexpand(true).sensitive(false).build();
    buttons.append(&dry);
    buttons.append(&go);
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&BackBar::new(t("Sync folder"), None, None).hb);
    tv.set_content(Some(&scrolled(&col)));
    tv.add_bottom_bar(&buttons);
    let page = adw::NavigationPage::builder().title(t("Sync folder")).tag("sync").child(&tv).build();
    // Change the destination.
    {
        let (w, st, tl, src, inv, go) = (win.clone(), st.clone(), to_label.clone(), src.clone(), invalidate.clone(), go.clone());
        change.connect_clicked(move |_| {
            let (w2, st, tl, src, inv, go) = (w.clone(), st.clone(), tl.clone(), src.clone(), inv.clone(), go.clone());
            let start = Some(st.dest.borrow().clone());
            crate::ui::picker::pick_folder(&w, t("Sync into which folder?"), t("Sync into this folder"), start, true, Rc::new(move |d: Location| {
                if let Some(p) = ops::sync_problem(&src, &d) {
                    w2.toast(&p);
                    return;
                }
                tl.set_label(&place(&d));
                st.dest.replace(d);
                inv();
                go.set_sensitive(false);
            }));
        });
    }
    let i2 = invalidate.clone();
    let g2 = go.clone();
    mirror.connect_active_notify(move |_| {
        i2();
        g2.set_sensitive(false);
    });
    // Dry run.
    {
        let (st, result, src, go, dry2) = (st.clone(), result.clone(), src.clone(), go.clone(), dry.clone());
        dry.connect_clicked(move |_| {
            if let Some(c) = st.cancel.borrow_mut().take() {
                c.store(true, Ordering::SeqCst);
            }
            st.plan.replace(None);
            go.set_sensitive(false);
            dry2.set_sensitive(false);
            clear(&result);
            let checking = label(&f("Comparing both folders… {n} folders read", &[("n", &0)]), &["mono", "dim-label"]);
            result.append(&checking);
            let pb = gtk::ProgressBar::new();
            result.append(&pb);
            let cancel = Arc::new(AtomicBool::new(false));
            st.cancel.replace(Some(cancel.clone()));
            let folders = Arc::new(AtomicU64::new(0));
            let (fo, cb, pb2) = (folders.clone(), checking.clone(), pb.clone());
            let ticking = Rc::new(Cell::new(true));
            let tk = ticking.clone();
            glib::timeout_add_local(std::time::Duration::from_millis(150), move || {
                if !tk.get() {
                    return glib::ControlFlow::Break;
                }
                pb2.pulse();
                cb.set_label(&f("Comparing both folders… {n} folders read", &[("n", &fo.load(Ordering::Relaxed))]));
                glib::ControlFlow::Continue
            });
            let (src2, dst2, mirror) = (src.clone(), st.dest.borrow().clone(), st.mirror.get());
            let (st, result, go, dry2) = (st.clone(), result.clone(), go.clone(), dry2.clone());
            rt::spawn_local(async move {
                let (s3, d3, c3) = (src2.clone(), dst2.clone(), cancel.clone());
                let r = rt::thread(move || ops::plan_sync(&s3, &d3, mirror, &mut || {
                    folders.fetch_add(1, Ordering::Relaxed);
                }, &|| c3.load(Ordering::SeqCst)))
                .await;
                ticking.set(false);
                if cancel.load(Ordering::SeqCst) {
                    return;
                }
                dry2.set_sensitive(true);
                clear(&result);
                match r {
                    Ok(p) => {
                        summary(&result, &p, mirror);
                        go.set_sensitive(!p.is_empty());
                        st.plan.replace(Some((p, dst2, mirror)));
                    }
                    Err(e) => result.append(&label(&f("Couldn't compare the folders: {error}", &[("error", &e.msg)]), &["error"])),
                }
            });
        });
    }
    // Sync.
    {
        let (w, st, src) = (win.clone(), st.clone(), src.clone());
        go.connect_clicked(move |_| {
            let cur = st.plan.borrow().clone();
            let Some((p, dest, mirror)) = cur else { return };
            if dest != *st.dest.borrow() || mirror != st.mirror.get() {
                return;
            }
            let start = {
                let (w, src, dest, p) = (w.clone(), src.clone(), dest.clone(), p.clone());
                move || {
                    ops::sync(src.clone(), dest.clone(), mirror, p.clone());
                    w.nav().pop();
                    crate::ui::transfers::open(&w);
                }
            };
            if !p.delete.is_empty() {
                let n = p.delete.len() as i64;
                confirm(w.widget(), &plural(n, "Sync and delete {n} item?", "Sync and delete {n} items?", &[]), &f("This deletes them in {folder} for good. This can't be undone.", &[("folder", &place(&dest))]), t("Sync"), true, start);
            } else {
                start();
            }
        });
    }
    let st3 = st.clone();
    page.connect_hidden(move |_| {
        if let Some(c) = st3.cancel.borrow_mut().take() {
            c.store(true, Ordering::SeqCst);
        }
    });
    win.push(&page);
}

fn summary(b: &gtk::Box, p: &SyncPlan, mirror: bool) {
    if p.is_empty() {
        b.append(&label(t("Already the same. Nothing to do."), &[]));
        return;
    }
    b.append(&label(&f("{size} to copy", &[("size", &util::size(p.bytes))]), &["heading"]));
    plan_group(b, t("New folders"), &p.create, false);
    plan_group(b, t("New files to copy"), &p.copy, false);
    plan_group(b, t("Changed files to replace"), &p.update, false);
    if mirror {
        plan_group(b, t("To delete in the destination"), &p.delete, true);
    }
    plan_group(b, if mirror { t("File in one, folder in the other: replaced") } else { t("File in one, folder in the other: left alone") }, &p.conflicts, mirror);
}

fn plan_group(b: &gtk::Box, title: &str, items: &[String], danger: bool) {
    if items.is_empty() {
        return;
    }
    let head = hbox(8);
    let tl = label(title, if danger { &["error"] } else { &[] });
    tl.set_hexpand(true);
    head.append(&tl);
    head.append(&gtk::Label::builder().label(items.len().to_string()).css_classes(["mono", "dim-label"]).build());
    let inner = vbox(2);
    inner.append(&head);
    let hint = label(t("Tap to list them"), &["dim-label", "caption"]);
    inner.append(&hint);
    let listing = vbox(2);
    listing.set_visible(false);
    for it in items.iter().take(SHOWN) {
        listing.append(&gtk::Label::builder().label(it.as_str()).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).css_classes(["mono", "dim-label"]).build());
    }
    if items.len() > SHOWN {
        listing.append(&label(&f("…and {n} more", &[("n", &(items.len() - SHOWN))]), &["mono", "dim-label"]));
    }
    inner.append(&listing);
    let btn = gtk::Button::builder().child(&inner).css_classes(["flat", "plan-group"]).build();
    btn.connect_clicked(move |_| {
        let open = !listing.is_visible();
        listing.set_visible(open);
        hint.set_visible(!open);
    });
    b.append(&btn);
}
