// SPDX-License-Identifier: GPL-3.0-only
//! The folder picker (FolderPicker.kt): a folder on this phone or any server, for "Save to", "Save a
//! copy", sync and extraction. It starts with the places (the last used one first), then lists
//! folders only, with a new-folder button.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::data::{bookmarks, servers};
use crate::fs::{FileEntry, FsError, Location, local, paths, registry};
use crate::i18n::{f, t};
use crate::rt;
use crate::ui::widgets::*;
use crate::ui::window::Window;

/// Folders that can be written to (not archives, read-only servers, or vaults on those).
pub fn can_write_to(loc: &Location) -> bool {
    !crate::ui::browser::read_only_vfs(&loc.vfs, 0)
}

/// "Internal storage · Documents", "My NAS · media": where a folder is, in a few words.
pub fn place_label(loc: &Location) -> String {
    let crumbs = crate::ui::browser::crumbs_for(loc, 0);
    match (crumbs.first(), crumbs.last()) {
        (Some(a), Some(b)) if crumbs.len() > 1 => format!("{} · {}", a.0, b.0),
        (Some(a), _) => a.0.clone(),
        _ => registry::title_of(&loc.vfs),
    }
}

struct Picker {
    win: Window,
    current: RefCell<Option<Location>>,
    list: gtk::Box,
    subtitle: gtk::Label,
    confirm_btn: gtk::Button,
    new_btn: gtk::Button,
    confirm: String,
    writable: bool,
    generation: std::cell::Cell<u64>,
}

/// Shows the picker starting at [start] (or the places); [on_pick] gets the chosen folder.
pub fn pick_folder(win: &Window, title: &str, confirm: &str, start: Option<Location>, writable: bool, on_pick: Rc<dyn Fn(Location)>) {
    let list = vbox(0);
    list.add_css_class("picker-list");
    let bar = BackBar::with_icon(title, None, "window-close-symbolic", t("Cancel"), None);
    let subtitle = bar.live_subtitle();
    subtitle.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    let confirm_btn = gtk::Button::builder().css_classes(["accent-button"]).hexpand(true).build();
    let new_btn = gtk::Button::builder().icon_name("folder-new-symbolic").tooltip_text(t("New folder")).css_classes(["flat"]).build();
    let p = Rc::new(Picker { win: win.clone(), current: RefCell::new(None), list: list.clone(), subtitle: subtitle.clone(), confirm_btn: confirm_btn.clone(), new_btn: new_btn.clone(), confirm: confirm.to_string(), writable, generation: std::cell::Cell::new(0) });
    let tv = adw::ToolbarView::new();
    bar.pack_end(&new_btn);
    tv.add_top_bar(&bar.hb);
    tv.set_content(Some(&gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).child(&adw::Clamp::builder().maximum_size(640).child(&list).build()).build()));
    // (Two lines when the buttons don't fit beside each other: with large text the page was wider than the screen.)
    let bottom = adw::WrapBox::builder().child_spacing(10).line_spacing(8).justify(adw::JustifyMode::Fill).justify_last_line(true).wrap_reverse(true).build();
    bottom.add_css_class("picker-bottom");
    let page = adw::NavigationPage::builder().title(title).child(&tv).build();
    let cancel = gtk::Button::builder().label(t("Cancel")).css_classes(["outline-button"]).build();
    let (pg, w2) = (page.clone(), win.clone());
    cancel.connect_clicked(move |_| close(&w2, &pg));
    bottom.append(&cancel);
    bottom.append(&confirm_btn);
    tv.add_bottom_bar(&bottom);
    let (p2, pg, w2) = (p.clone(), page.clone(), win.clone());
    confirm_btn.connect_clicked(move |_| {
        let cur = p2.current.borrow().clone();
        if let Some(l) = cur {
            close(&w2, &pg);
            on_pick(l);
        }
    });
    let p2 = p.clone();
    new_btn.connect_clicked(move |_| {
        let Some(loc) = p2.current.borrow().clone() else { return };
        let p3 = p2.clone();
        name_dialog(p2.win.widget(), t("New folder"), "", t("Create"), move |name| {
            let (loc, p4) = (loc.clone(), p3.clone());
            rt::spawn_local(async move {
                let (l2, n2) = (loc.clone(), name.clone());
                let r = rt::thread(move || registry::get(&l2.vfs).and_then(|v| v.mkdir(&paths::join(&l2.path, &n2)))).await;
                match r {
                    Ok(()) => p4.open(Some(loc.child(&name))),
                    Err(e) => info(p4.win.widget(), &f("Couldn't create {name}", &[("name", &name)]), &e.msg),
                }
            });
        });
    });
    let p2 = p.clone();
    page.connect_hidden(move |_| p2.generation.set(p2.generation.get() + 1));
    win.push(&page);
    p.open(start);
}

fn close(win: &Window, page: &adw::NavigationPage) {
    if win.nav().visible_page().as_ref() == Some(page) {
        win.nav().pop();
    } else {
        win.nav().remove(page);
    }
}

impl Picker {
    fn update_bottom(&self) {
        let cur = self.current.borrow().clone();
        let (label, ok) = match &cur {
            None => (t("Open a folder").to_string(), false),
            Some(l) if self.writable && !can_write_to(l) => (t("Read-only").to_string(), false),
            Some(_) => (self.confirm.clone(), true),
        };
        self.confirm_btn.set_label(&label);
        self.confirm_btn.set_sensitive(ok);
        self.new_btn.set_visible(cur.as_ref().map(can_write_to).unwrap_or(false));
        self.subtitle.set_label(&cur.as_ref().map(place_label).unwrap_or_else(|| t("Choose a place").into()));
    }

    fn row(self: &Rc<Self>, icon_name: &str, title: &str, meta: Option<&str>, to: Option<Location>) -> gtk::Button {
        let r = hbox(14);
        r.append(&icon(icon_name, 20, &["dim-label"]));
        let tx = vbox(2);
        tx.set_hexpand(true);
        tx.append(&gtk::Label::builder().label(title).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["file-name"]).build());
        if let Some(m) = meta {
            tx.append(&gtk::Label::builder().label(m).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["file-meta"]).build());
        }
        r.append(&tx);
        r.append(&icon("go-next-symbolic", 16, &["dim-label"]));
        let b = gtk::Button::builder().child(&r).css_classes(["flat", "place-row"]).build();
        let p = self.clone();
        b.connect_clicked(move |_| p.open(to.clone()));
        b
    }

    fn open(self: &Rc<Self>, to: Option<Location>) {
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        self.current.replace(to.clone());
        self.update_bottom();
        clear(&self.list);
        let Some(loc) = to else {
            self.places();
            return;
        };
        let up = crate::ui::browser::crumbs_for(&loc, 0);
        let parent = if up.len() > 1 { Some(up[up.len() - 2].1.clone()) } else { None };
        self.list.append(&self.row("go-up-symbolic", "..", None, parent));
        let spinner = adw::Spinner::builder().width_request(32).height_request(32).margin_top(24).build();
        self.list.append(&spinner);
        let p = self.clone();
        rt::spawn_local(async move {
            let l2 = loc.clone();
            let show_hidden = crate::data::settings::load().show_hidden;
            let r = rt::thread(move || -> Result<Vec<FileEntry>, FsError> {
                let v = registry::get(&l2.vfs)?;
                let mut l: Vec<FileEntry> = v.list(&l2.path)?.into_iter().filter(|e| e.is_dir && (show_hidden || !e.hidden())).collect();
                l.sort_by_key(|e| e.name.to_lowercase());
                Ok(l)
            })
            .await;
            if p.generation.get() != generation {
                return;
            }
            p.list.remove(&spinner);
            match r {
                Ok(dirs) if dirs.is_empty() => p.list.append(&message_view("folder-symbolic", t("No folders here. You can still save into this one, or make a new folder."), None, None)),
                Ok(dirs) => {
                    for d in dirs {
                        let b = p.row("folder-symbolic", &d.name, None, Some(d.location()));
                        p.list.append(&b);
                    }
                }
                Err(e) => {
                    if let crate::fs::ErrKind::Untrusted(u) = &e.kind {
                        let (p2, l3) = (p.clone(), loc.clone());
                        crate::ui::dialogs::trust(&p.win, u, Rc::new(move || p2.open(Some(l3.clone()))));
                    }
                    let (p2, l3) = (p.clone(), loc.clone());
                    p.list.append(&message_view("cloud-disabled-symbolic", t("Couldn't open this folder"), Some(&e.msg), Some((t("Retry"), Box::new(move || p2.open(Some(l3.clone())))))));
                }
            }
        });
    }

    fn places(self: &Rc<Self>) {
        let last = Location::from_key(&crate::data::settings::last_save_to());
        if let Some(l) = last {
            self.list.append(&section_header(t("Last used"), None));
            self.list.append(&self.row("document-open-recent-symbolic", &place_label(&l), None, Some(l.clone())));
        }
        self.list.append(&section_header(t("This phone"), None));
        for v in local::volumes() {
            let ic = if v.primary { "drive-harddisk-symbolic" } else if v.usb { "drive-harddisk-usb-symbolic" } else { "media-flash-symbolic" };
            self.list.append(&self.row(ic, &v.label, Some(&v.path), Some(Location::local(v.path.clone()))));
        }
        let srv = servers::all_plain();
        if !srv.is_empty() {
            self.list.append(&section_header(t("Network"), None));
            for s in srv {
                let meta = if s.read_only { f("{place} · read-only", &[("place", &s.host)]) } else { s.host.clone() };
                self.list.append(&self.row(s.type_.icon(), &s.title(), Some(&meta), Some(Location::new(registry::net_id(&s.id), "/"))));
            }
        }
        let marks = bookmarks::all();
        if !marks.is_empty() {
            self.list.append(&section_header(t("Bookmarks"), None));
            for b in marks {
                if let Some(l) = b.location() {
                    self.list.append(&self.row("user-bookmarks-symbolic", &b.name, Some(&registry::title_of(&l.vfs)), Some(l)));
                }
            }
        }
    }
}
