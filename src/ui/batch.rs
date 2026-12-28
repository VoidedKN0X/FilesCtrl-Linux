// SPDX-License-Identifier: GPL-3.0-only
//! Rename several at once (BatchRenameDialog.kt): find and replace, a name template with a counter,
//! and upper or lower case. The preview shows every new name; names that can't be used are marked
//! and stop the rename until they're fixed.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use adw::prelude::*;

use crate::fs::{FileEntry, paths};
use crate::i18n::{f, t};
use crate::ops::plan::{NAME, Problem, RenameCase, RenameRules, rename_plan};
use crate::ui::widgets::*;
use crate::ui::window::Window;

pub fn open(win: &Window, items: Vec<FileEntry>, taken: HashSet<String>, done: Rc<dyn Fn()>) {
    let n = items.len();
    let d = adw::AlertDialog::new(Some(&f("Rename {n} items", &[("n", &n)])), None);
    let body = vbox(8);
    let find = gtk::Entry::new();
    let replace = gtk::Entry::new();
    let match_case = gtk::CheckButton::with_label(t("Match upper and lower case"));
    wrap_check(&match_case);
    let template = gtk::Entry::builder().text(NAME).build();
    let start = gtk::Entry::builder().text("1").input_purpose(gtk::InputPurpose::Digits).build();
    body.append(&field(t("Find"), &find, None));
    body.append(&field(t("Replace with"), &replace, None));
    body.append(&match_case);
    body.append(&field(t("New name"), &template, Some(t("{name} is the name after find and replace; ### is a number with 3 digits. The extension stays."))));
    body.append(&field(t("Count from"), &start, None));
    let cases = hbox(4);
    let keep = gtk::CheckButton::with_label(t("As is"));
    let lower = gtk::CheckButton::with_label(t("lower case"));
    let upper = gtk::CheckButton::with_label(t("UPPER CASE"));
    lower.set_group(Some(&keep));
    upper.set_group(Some(&keep));
    keep.set_active(true);
    for c in [&keep, &lower, &upper] {
        cases.append(c);
    }
    // Side by side only when their words fit in the narrowest question (360 wide, 24 of margin on both sides).
    if cases.measure(gtk::Orientation::Horizontal, -1).1 > 312 {
        cases.set_orientation(gtk::Orientation::Vertical);
        for c in [&keep, &lower, &upper] {
            wrap_check(c);
        }
    }
    body.append(&cases);
    body.append(&ctrl_label(t("Preview")));
    let preview = vbox(6);
    body.append(&gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).min_content_height(180).max_content_height(260).propagate_natural_height(true).child(&preview).build());
    d.set_extra_child(Some(&body));
    d.add_responses(&[("cancel", t("Cancel")), ("ok", &f("Rename {n}", &[("n", &0)]))]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    d.set_close_response("cancel");
    let items = Rc::new(items);
    let case = Rc::new(Cell::new(RenameCase::Keep));
    let rules = {
        let (find, replace, mc, template, start, case) = (find.clone(), replace.clone(), match_case.clone(), template.clone(), start.clone(), case.clone());
        move || RenameRules {
            find: find.text().to_string(),
            replace: replace.text().to_string(),
            match_case: mc.is_active(),
            template: template.text().to_string(),
            start: start.text().chars().filter(|c| c.is_ascii_digit()).take(6).collect::<String>().parse().unwrap_or(1),
            case: case.get(),
        }
    };
    let plan = {
        let (items, taken, rules) = (items.clone(), taken.clone(), rules.clone());
        move || {
            let names: Vec<String> = items.iter().map(|e| e.name.clone()).collect();
            let dirs: Vec<bool> = items.iter().map(|e| e.is_dir).collect();
            rename_plan(&names, &dirs, &rules(), &taken, |s| paths::valid_name(s).is_none() && paths::is_safe_name(s))
        }
    };
    let refresh = {
        let (d, preview, items, plan) = (d.clone(), preview.clone(), items.clone(), plan.clone());
        move || {
            let p = plan();
            clear(&preview);
            for (i, (name, problem)) in p.iter().enumerate() {
                let r = vbox(0);
                r.append(&gtk::Label::builder().label(&items[i].name).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::Middle).css_classes(["dim-label", "caption"]).build());
                let l = gtk::Label::builder().label(format!("→ {name}")).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::Middle).build();
                if problem.is_some() {
                    l.add_css_class("error");
                }
                r.append(&l);
                if let Some(pr) = problem {
                    r.append(&label(
                        match pr {
                            Problem::Invalid => t("This name isn't allowed"),
                            Problem::Duplicate => t("Two items would get this name"),
                            Problem::Exists => t("Another file in this folder has this name"),
                        },
                        &["error", "caption"],
                    ));
                }
                preview.append(&r);
            }
            let changes = p.iter().enumerate().filter(|(i, (n, _))| *n != items[*i].name).count();
            let problems = p.iter().filter(|x| x.1.is_some()).count();
            d.set_response_label("ok", &f("Rename {n}", &[("n", &changes)]));
            d.set_response_enabled("ok", changes > 0 && problems == 0);
            // (The number in the button can make it a line longer.)
            whole_buttons(d.upcast_ref());
        }
    };
    refresh();
    for e in [&find, &replace, &template, &start] {
        let r = refresh.clone();
        e.connect_changed(move |_| r());
    }
    let r = refresh.clone();
    match_case.connect_toggled(move |_| r());
    for (b, c) in [(&keep, RenameCase::Keep), (&lower, RenameCase::Lower), (&upper, RenameCase::Upper)] {
        let (r, case) = (refresh.clone(), case.clone());
        b.connect_toggled(move |b| {
            if b.is_active() {
                case.set(c);
                r();
            }
        });
    }
    d.connect_response(None, move |_, resp| {
        if resp != "ok" {
            return;
        }
        let p = plan();
        if p.iter().any(|x| x.1.is_some()) {
            return;
        }
        let renames: Vec<(FileEntry, String)> = items.iter().cloned().zip(p.into_iter().map(|x| x.0)).collect();
        crate::ops::rename_all(renames);
        done();
    });
    d.present(Some(win.widget()));
}
