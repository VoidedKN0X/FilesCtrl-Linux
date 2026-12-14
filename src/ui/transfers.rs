// SPDX-License-Identifier: GPL-3.0-only
//! The transfers list (TransfersSheet.kt): every running or recently finished operation with its
//! progress, and Pause/Resume, Cancel and Try again; "Clear finished" tidies up.

use adw::prelude::*;

use crate::events::{self, Event};
use crate::i18n::t;
use crate::ops::{self, State, TaskView};
use crate::ui::util;
use crate::ui::widgets::*;
use crate::ui::window::Window;

pub fn open(win: &Window) {
    let body = vbox(12);
    body.set_margin_start(16);
    body.set_margin_end(16);
    body.set_margin_bottom(20);
    let list = vbox(10);
    body.append(&list);
    let clear_btn = gtk::Button::builder().label(t("Clear finished")).css_classes(["outline-button"]).build();
    clear_btn.connect_clicked(|_| ops::clear_finished());
    body.append(&clear_btn);
    let (l2, c2) = (list.clone(), clear_btn.clone());
    let refresh = move || fill(&l2, &c2);
    refresh();
    let d = sheet(win.widget(), t("Transfers"), &body);
    for e in [Event::Tasks, Event::TaskStarted, Event::TaskFinished(0)] {
        let r = refresh.clone();
        events::on(e, &list, move |_| r());
    }
    let _ = d;
}

fn fill(list: &gtk::Box, clear_btn: &gtk::Button) {
    clear(list);
    let tasks = ops::tasks();
    clear_btn.set_visible(tasks.iter().any(|t| t.state != State::Running));
    if tasks.is_empty() {
        let l = label(t("Nothing running. Copies, moves and other operations show up here."), &["dim-label"]);
        l.set_margin_top(12);
        l.set_margin_bottom(12);
        list.append(&l);
        return;
    }
    for task in tasks {
        list.append(&card(&task));
    }
}

fn card(task: &TaskView) -> gtk::Box {
    let c = vbox(6);
    c.add_css_class("ctrl-card");
    let title = gtk::Label::builder().label(&task.title).xalign(0.0).wrap(true).css_classes(["heading"]).build();
    c.append(&title);
    let detail = task.detail.clone();
    let sizes = if task.bytes_total > 0 {
        format!("{} / {}", util::size(task.bytes_done), util::size(task.bytes_total))
    } else if task.files_total > 0 {
        format!("{} / {}", task.files_done, task.files_total)
    } else {
        String::new()
    };
    let meta = gtk::Label::builder().label(if sizes.is_empty() { detail.clone() } else { format!("{detail}{}{sizes}", t(" · ")) }).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::Middle).css_classes(["mono", "dim-label"]).build();
    c.append(&meta);
    if task.state == State::Running {
        let pb = gtk::ProgressBar::builder().css_classes(["task-progress"]).build();
        match task.progress() {
            Some(p) => pb.set_fraction(p),
            None => pb.pulse(),
        }
        c.append(&pb);
    }
    if let Some(err) = &task.error {
        c.append(&label(err, &["error"]));
    }
    if !task.warnings.is_empty() {
        let ex = gtk::Expander::builder().label(task.warnings[0].as_str()).build();
        let wl = vbox(2);
        for w in task.warnings.iter().skip(1).take(200) {
            wl.append(&label(w, &["dim-label", "caption"]));
        }
        if task.warnings.len() > 1 {
            ex.set_child(Some(&wl));
            c.append(&ex);
        } else {
            c.append(&label(&task.warnings[0], &["dim-label", "caption"]));
        }
    }
    let row = hbox(8);
    row.set_halign(gtk::Align::End);
    let id = task.id;
    if task.state == State::Running {
        if task.pausable {
            if task.paused {
                row.append(&flat(t("Resume"), move |_| ops::resume(id)));
            } else {
                row.append(&flat(t("Pause"), move |_| ops::pause(id)));
            }
        }
        row.append(&flat(t("Cancel"), move |_| ops::cancel(id)));
    }
    if task.can_retry {
        row.append(&pill_button(t("Try again"), move || ops::retry(id)));
    }
    if row.first_child().is_some() {
        c.append(&row);
    }
    c
}
