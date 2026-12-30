// SPDX-License-Identifier: GPL-3.0-only
//! One browser tab (BrowserScreen.kt, BrowserViewModel.kt): the folder's name and where it is, the
//! breadcrumbs, the list or grid, search (also in subfolders), selection with its bar, the speed
//! dial for new files and folders, the paste card, and every item action.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::{gio, glib};

use crate::data::{bookmarks, settings, shortcuts, vaultpw};
use crate::events::{self, Event};
use crate::fs::{self, ErrKind, FileEntry, FsError, Location, archive, crypto, local, mime, paths, registry};
use crate::i18n::{f, plural, t};
use crate::rt;
use crate::ui::widgets::*;
use crate::ui::window::Window;
use crate::ui::{actions, dialogs, util};

pub const MAX_EDIT_BYTES: u64 = 4 * 1024 * 1024;

// ---------- The clipboard ----------

thread_local! {
    static CLIP: RefCell<(Vec<FileEntry>, bool)> = const { RefCell::new((vec![], false)) };
    static CLIP_LISTENERS: RefCell<Vec<Box<dyn Fn() -> bool>>> = const { RefCell::new(vec![]) };
}

pub fn clipboard() -> (Vec<FileEntry>, bool) {
    CLIP.with(|c| c.borrow().clone())
}

pub fn set_clipboard(items: Vec<FileEntry>, cut: bool) {
    CLIP.with(|c| *c.borrow_mut() = (items, cut));
    clip_changed();
}

fn clip_changed() {
    let list = CLIP_LISTENERS.with(|l| std::mem::take(&mut *l.borrow_mut()));
    let kept: Vec<_> = list.into_iter().filter(|f| f()).collect();
    CLIP_LISTENERS.with(|l| {
        let mut cur = l.borrow_mut();
        let mut k = kept;
        k.append(&mut cur);
        *cur = k;
    });
}

fn on_clip(w: &impl IsA<gtk::Widget>, f: impl Fn() + 'static) {
    let weak = w.downgrade();
    CLIP_LISTENERS.with(|l| {
        l.borrow_mut().push(Box::new(move || {
            if weak.upgrade().is_none() {
                return false;
            }
            f();
            true
        }))
    });
}

// ---------- Sorting ----------

fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let (la, lb) = (a.to_lowercase(), b.to_lowercase());
    let (mut x, mut y) = (la.chars().peekable(), lb.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, _) => return std::cmp::Ordering::Less,
            (_, None) => return std::cmp::Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(c) = x.peek().copied().filter(|c| c.is_ascii_digit()) {
                    na.push(c);
                    x.next();
                }
                let mut nb = String::new();
                while let Some(d) = y.peek().copied().filter(|c| c.is_ascii_digit()) {
                    nb.push(d);
                    y.next();
                }
                let (ta, tb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
                let o = ta.len().cmp(&tb.len()).then(ta.cmp(tb));
                if o != std::cmp::Ordering::Equal {
                    return o;
                }
            }
            (Some(c), Some(d)) => {
                if c != d {
                    return c.cmp(&d);
                }
                x.next();
                y.next();
            }
        }
    }
}

pub fn sort_entries(list: &mut [FileEntry]) {
    let s = settings::load();
    list.sort_by(|a, b| {
        if s.folders_first && a.is_dir != b.is_dir {
            return b.is_dir.cmp(&a.is_dir);
        }
        let o = match s.sort_by.as_str() {
            "Size" => a.size.cmp(&b.size).then_with(|| natural_cmp(&a.name, &b.name)),
            "Modified" => a.modified.cmp(&b.modified).then_with(|| natural_cmp(&a.name, &b.name)),
            "Type" => a.ext().cmp(&b.ext()).then_with(|| natural_cmp(&a.name, &b.name)),
            _ => natural_cmp(&a.name, &b.name),
        };
        if s.sort_descending { o.reverse() } else { o }
    });
}

// ---------- Icons ----------

/// The easter egg's folder (FileIcon in Common.kt): one called "secret", in any case.
fn is_secret(e: &FileEntry) -> bool {
    e.is_dir && e.name.eq_ignore_ascii_case("secret")
}

pub fn kind_icon(e: &FileEntry) -> (&'static str, &'static str) {
    use mime::Kind::*;
    let k = mime::kind(e);
    let icon = match k {
        Folder => {
            if e.is_link {
                "folder-remote-symbolic"
            } else {
                "folder-symbolic"
            }
        }
        Image => "image-x-generic-symbolic",
        Video => "video-x-generic-symbolic",
        Audio => "audio-x-generic-symbolic",
        Text => "text-x-generic-symbolic",
        Code => "filesctrl-code-symbolic",
        Pdf => "x-office-document-symbolic",
        Archive => "package-x-generic-symbolic",
        Apk => "application-x-addon-symbolic",
        Document => "x-office-document-symbolic",
        Sheet => "x-office-spreadsheet-symbolic",
        Slides => "x-office-presentation-symbolic",
        Other => "text-x-generic-symbolic",
    };
    let class = match k {
        Folder => "kind-folder",
        Image => "kind-image",
        Video => "kind-video",
        Audio => "kind-audio",
        Pdf => "kind-pdf",
        Archive => "kind-archive",
        Apk => "kind-apk",
        Document => "kind-doc",
        Sheet => "kind-sheet",
        Slides => "kind-slides",
        Code => "kind-code",
        _ => "kind-other",
    };
    let icon = if is_secret(e) { "system-lock-screen-symbolic" } else { icon };
    (icon, class)
}

/// The thumbnail for [e] when it has one (photos and videos), into [pic].
fn request_thumb(e: &FileEntry, size: i32, pic: &gtk::Picture) {
    let pic = pic.clone();
    let key = format!("{}|{}|{}", e.vfs, e.path, e.modified);
    pic.set_widget_name(&key);
    crate::viewer::thumbs::request(e, size, move |tex| {
        if pic.widget_name() == key {
            if let Some(t) = tex {
                pic.set_paintable(Some(&t));
                pic.set_visible(true);
            }
        }
    });
}

// ---------- One tab ----------

pub struct Browser {
    pub win: Window,
    pub root: gtk::Box,
    loc: RefCell<Location>,
    history: RefCell<Vec<Location>>,
    entries: RefCell<Vec<FileEntry>>,
    visible: RefCell<Vec<FileEntry>>,
    loading: Cell<bool>,
    loaded_once: Cell<bool>,
    error: RefCell<Option<FsError>>,
    filter: RefCell<String>,
    search_open: Cell<bool>,
    deep: RefCell<Option<(String, Vec<FileEntry>, bool)>>,
    deep_cancel: RefCell<Option<std::sync::Arc<std::sync::atomic::AtomicBool>>>,
    selection: RefCell<HashSet<String>>,
    space: Cell<Option<fs::Space>>,
    generation: Cell<u64>,
    open_vault_on_load: Cell<bool>,
    highlight: RefCell<Vec<String>>,
    monitor: RefCell<Option<gio::FileMonitor>>,
    pub on_location: RefCell<Option<Rc<dyn Fn()>>>,
    pub pane_right: Cell<bool>,
    // Widgets.
    bar_stack: gtk::Stack,
    back_btn: gtk::Button,
    wordmark: gtk::Label,
    actions_box: gtk::Box,
    profile: gtk::Widget,
    sel_count: gtk::Label,
    sel_box: gtk::Box,
    search_entry: gtk::SearchEntry,
    subtitle: gtk::Label,
    title: gtk::Label,
    head: gtk::Box,
    /// The window is low (the phone on its side): the list needs the room of the big folder name, the path below still says it.
    low: Cell<bool>,
    pub tab_strip: gtk::Box,
    crumbs: gtk::Box,
    crumbs_sc: gtk::ScrolledWindow,
    progress: gtk::ProgressBar,
    banner: gtk::Box,
    stack: gtk::Stack,
    store: gio::ListStore,
    list: gtk::ListView,
    grid: gtk::GridView,
    deep_label: gtk::Label,
    deep_store: gio::ListStore,
    msg_box: gtk::Box,
    fab: gtk::Box,
    dial: gtk::Revealer,
    paste_bar: gtk::Box,
    paste_title: gtk::Label,
    paste_names: gtk::Label,
    paste_btn: gtk::Button,
    suppress_activate: Cell<i64>,
    bound: RefCell<Vec<(glib::WeakRef<gtk::ListItem>, bool)>>,
    bound_cards: RefCell<Vec<glib::WeakRef<gtk::ListItem>>>,
}

pub type B = Rc<Browser>;

fn boxed(e: &FileEntry) -> glib::BoxedAnyObject {
    glib::BoxedAnyObject::new(e.clone())
}

fn entry_of(o: &glib::Object) -> Option<FileEntry> {
    o.downcast_ref::<glib::BoxedAnyObject>().map(|b| b.borrow::<FileEntry>().clone())
}

impl Browser {
    pub fn new(win: &Window, start: Option<Location>) -> B {
        let start = start.unwrap_or_else(|| Location::local(local::home()));
        let root = vbox(0);
        root.add_css_class("browser");
        // Top bars: normal, selection, search.
        let bar_stack = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).build();
        let normal = hbox(4);
        normal.add_css_class("browser-top");
        let back_btn = gtk::Button::builder().icon_name("go-previous-symbolic").tooltip_text(t("Back")).css_classes(["square-button", "small"]).valign(gtk::Align::Center).build();
        normal.append(&back_btn);
        let wordmark = gtk::Label::builder().label("FilesCtrl").css_classes(["wordmark"]).hexpand(true).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).build();
        normal.append(&wordmark);
        let actions_box = hbox(2);
        normal.append(&actions_box);
        let profile = crate::ui::home::profile_button(win);
        normal.append(&profile);
        bar_stack.add_named(&normal, Some("normal"));
        let sel_box = hbox(2);
        sel_box.add_css_class("selection-bar");
        let sel_count = gtk::Label::builder().css_classes(["selection-count"]).hexpand(true).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).build();
        let selwrap = hbox(0);
        selwrap.add_css_class("browser-top");
        selwrap.add_css_class("wide");
        selwrap.append(&sel_box);
        sel_box.set_hexpand(true);
        bar_stack.add_named(&selwrap, Some("select"));
        let search_row = hbox(10);
        search_row.add_css_class("browser-top");
        search_row.add_css_class("wide");
        let search_entry = gtk::SearchEntry::builder().placeholder_text(t("Filter, or search subfolders")).hexpand(true).build();
        crate::ui::hint::fits(&search_entry);
        bar_stack.add_named(&search_row, Some("search"));
        root.append(&bar_stack);
        // The folder's name, with where it is above.
        let head = vbox(2);
        head.add_css_class("folder-head");
        let subtitle = gtk::Label::builder().xalign(0.0).css_classes(["ctrl-label"]).ellipsize(gtk::pango::EllipsizeMode::End).build();
        let title = gtk::Label::builder().xalign(0.0).css_classes(["page-title"]).ellipsize(gtk::pango::EllipsizeMode::End).build();
        head.append(&subtitle);
        head.append(&title);
        root.append(&head);
        let tab_strip = hbox(6);
        tab_strip.add_css_class("tab-strip");
        root.append(&tab_strip);
        let crumbs = hbox(0);
        let crumbs_sc = gtk::ScrolledWindow::builder().vscrollbar_policy(gtk::PolicyType::Never).hscrollbar_policy(gtk::PolicyType::External).child(&crumbs).css_classes(["crumbs"]).build();
        root.append(&crumbs_sc);
        let progress = gtk::ProgressBar::builder().css_classes(["load-progress"]).visible(false).build();
        root.append(&progress);
        let banner = hbox(12);
        banner.add_css_class("vault-banner");
        banner.set_visible(false);
        root.append(&banner);
        // The content.
        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let deep_store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let list = gtk::ListView::builder().single_click_activate(true).css_classes(["file-list"]).build();
        let grid = gtk::GridView::builder().single_click_activate(true).min_columns(2).max_columns(8).css_classes(["file-grid"]).build();
        let list_sc = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).child(&list).build();
        let grid_sc = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).child(&grid).build();
        let deep_list = gtk::ListView::builder().single_click_activate(true).css_classes(["file-list"]).build();
        let deep_label = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["mono", "dim-label", "deep-label"]).build();
        let deep_box = vbox(0);
        deep_box.append(&deep_label);
        deep_box.append(&gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).child(&deep_list).build());
        let msg_box = vbox(0);
        msg_box.set_vexpand(true);
        let stack = gtk::Stack::builder().vexpand(true).vhomogeneous(false).build();
        stack.add_named(&list_sc, Some("list"));
        stack.add_named(&grid_sc, Some("grid"));
        stack.add_named(&deep_box, Some("deep"));
        stack.add_named(&gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&msg_box).build(), Some("msg"));
        // Floating: the speed dial and the paste card.
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&stack));
        overlay.set_vexpand(true);
        let fab = vbox(12);
        fab.set_halign(gtk::Align::End);
        fab.set_valign(gtk::Align::End);
        fab.add_css_class("fab-area");
        let dial = gtk::Revealer::builder().transition_type(gtk::RevealerTransitionType::SlideUp).build();
        fab.append(&dial);
        overlay.add_overlay(&fab);
        crate::ui::room::bar(win.widget(), &fab);
        let paste_bar = hbox(10);
        paste_bar.add_css_class("paste-bar");
        paste_bar.set_valign(gtk::Align::End);
        paste_bar.set_halign(gtk::Align::Fill);
        paste_bar.set_visible(false);
        let paste_title = gtk::Label::builder().xalign(0.0).css_classes(["paste-title"]).build();
        let paste_names = gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["mono", "dim-label", "caption"]).build();
        let paste_btn = gtk::Button::builder().css_classes(["pill-button"]).child(&adw::ButtonContent::builder().icon_name("edit-paste-symbolic").label(t("Paste")).build()).build();
        overlay.add_overlay(&paste_bar);
        root.append(&overlay);
        let b = Rc::new(Browser {
            win: win.clone(),
            root,
            loc: RefCell::new(start),
            history: RefCell::new(vec![]),
            entries: RefCell::new(vec![]),
            visible: RefCell::new(vec![]),
            loading: Cell::new(false),
            loaded_once: Cell::new(false),
            error: RefCell::new(None),
            filter: RefCell::new(String::new()),
            search_open: Cell::new(false),
            deep: RefCell::new(None),
            deep_cancel: RefCell::new(None),
            selection: RefCell::new(HashSet::new()),
            space: Cell::new(None),
            generation: Cell::new(0),
            open_vault_on_load: Cell::new(false),
            highlight: RefCell::new(vec![]),
            monitor: RefCell::new(None),
            on_location: RefCell::new(None),
            pane_right: Cell::new(false),
            bar_stack,
            back_btn,
            wordmark,
            actions_box,
            profile,
            sel_count,
            sel_box,
            search_entry,
            subtitle,
            title,
            head,
            low: Cell::new(false),
            tab_strip,
            crumbs,
            crumbs_sc,
            progress,
            banner,
            stack,
            store,
            list,
            grid,
            deep_label,
            deep_store,
            msg_box,
            fab,
            dial,
            paste_bar,
            paste_title,
            paste_names,
            paste_btn,
            suppress_activate: Cell::new(0),
            bound: RefCell::new(vec![]),
            bound_cards: RefCell::new(vec![]),
        });
        b.build(&search_row, &deep_list);
        b
    }

    fn weak(self: &Rc<Self>) -> Weak<Self> {
        Rc::downgrade(self)
    }

    fn show_head(&self) {
        self.head.set_visible(!self.search_open.get() && !self.low.get());
    }

    /// Follows the window's height. (No Breakpoint: a switch takes the focus out of the search field.)
    fn follow_height(self: &Rc<Self>) {
        let layout: Rc<RefCell<Option<(gtk::gdk::Surface, glib::SignalHandlerId)>>> = Rc::default();
        let (w, l) = (self.weak(), layout.clone());
        self.root.connect_realize(move |r| {
            let Some(s) = r.native().and_then(|n| n.surface()) else { return };
            let w = w.clone();
            let set = move |height: i32| {
                let Some(b) = w.upgrade() else { return };
                let low = height > 0 && height < 480;
                if b.low.replace(low) != low {
                    let w = b.weak();
                    // (Not while the window is being laid out.)
                    glib::idle_add_local_once(move || {
                        if let Some(b) = w.upgrade() {
                            b.show_head();
                        }
                    });
                }
            };
            set(s.height());
            let id = s.connect_layout(move |_, _, height| set(height));
            *l.borrow_mut() = Some((s, id));
        });
        self.root.connect_unrealize(move |_| {
            if let Some((s, id)) = layout.borrow_mut().take() {
                s.disconnect(id);
            }
        });
    }

    fn build(self: &Rc<Self>, search_row: &gtk::Box, deep_list: &gtk::ListView) {
        self.follow_height();
        let w = self.weak();
        self.back_btn.connect_clicked(move |_| {
            if let Some(b) = w.upgrade() {
                b.back();
            }
        });
        // Selection bar.
        let w = self.weak();
        self.sel_box.append(&ink_button("window-close-symbolic", t("Clear selection"), move || {
            if let Some(b) = w.upgrade() {
                b.clear_selection();
            }
        }));
        self.sel_box.append(&self.sel_count);
        let w = self.weak();
        self.sel_box.append(&ink_button("edit-copy-symbolic", t("Copy"), move || {
            if let Some(b) = w.upgrade() {
                b.copy_selection(false);
            }
        }));
        let w = self.weak();
        let cut = ink_button("edit-cut-symbolic", t("Cut"), move || {
            if let Some(b) = w.upgrade() {
                b.copy_selection(true);
            }
        });
        cut.set_widget_name("rw");
        self.sel_box.append(&cut);
        let w = self.weak();
        let del = ink_button("user-trash-symbolic", t("Delete"), move || {
            if let Some(b) = w.upgrade() {
                let sel = b.selected();
                let b2 = b.clone();
                actions::delete(&b.win, sel, Rc::new(move || b2.clear_selection()));
            }
        });
        del.set_widget_name("rw");
        self.sel_box.append(&del);
        let w = self.weak();
        let more: Rc<RefCell<Option<gtk::Button>>> = Rc::new(RefCell::new(None));
        let m2 = more.clone();
        let mb = ink_button("view-more-symbolic", t("More"), move || {
            if let (Some(b), Some(btn)) = (w.upgrade(), m2.borrow().clone()) {
                b.selection_menu(&btn);
            }
        });
        more.replace(Some(mb.clone()));
        self.sel_box.append(&mb);
        // Search bar.
        let w = self.weak();
        search_row.append(&square_button("go-previous-symbolic", t("Close search"), move || {
            if let Some(b) = w.upgrade() {
                b.close_search();
            }
        }));
        search_row.append(&self.search_entry);
        let w = self.weak();
        let deep_btn = square_button("system-search-symbolic", t("Search subfolders"), move || {
            if let Some(b) = w.upgrade() {
                let q = b.search_entry.text().to_string();
                b.deep_search(&q);
            }
        });
        search_row.append(&deep_btn);
        let w = self.weak();
        self.search_entry.connect_search_changed(move |e| {
            if let Some(b) = w.upgrade() {
                let text = e.text().to_string();
                b.filter.replace(text.clone());
                // A changed query leaves the subfolder search (the same one, typed before Enter, doesn't).
                let same = b.deep.borrow().as_ref().map(|d| d.0 == text.trim()).unwrap_or(false);
                if b.deep.borrow().is_some() && !same {
                    b.close_deep();
                }
                b.refresh_view();
            }
        });
        let w = self.weak();
        self.search_entry.connect_activate(move |e| {
            if let Some(b) = w.upgrade() {
                b.deep_search(&e.text());
            }
        });
        let w = self.weak();
        self.search_entry.connect_stop_search(move |_| {
            if let Some(b) = w.upgrade() {
                b.close_search();
            }
        });
        // Lists.
        self.setup_list(&self.list, &self.store, false);
        self.setup_grid();
        self.setup_list(deep_list, &self.deep_store, true);
        // Speed dial.
        let dial_box = vbox(12);
        let w = self.weak();
        dial_box.append(&dial_item(t("New file"), "document-new-symbolic", move || {
            if let Some(b) = w.upgrade() {
                b.dial.set_reveal_child(false);
                b.new_item(false);
            }
        }));
        let w = self.weak();
        dial_box.append(&dial_item(t("New folder"), "folder-new-symbolic", move || {
            if let Some(b) = w.upgrade() {
                b.dial.set_reveal_child(false);
                b.new_item(true);
            }
        }));
        self.dial.set_child(Some(&dial_box));
        let fab_btn = gtk::Button::builder().icon_name("list-add-symbolic").tooltip_text(t("Create")).css_classes(["fab"]).halign(gtk::Align::End).build();
        let w = self.weak();
        fab_btn.connect_clicked(move |btn| {
            if let Some(b) = w.upgrade() {
                let open = !b.dial.reveals_child();
                b.dial.set_reveal_child(open);
                btn.set_icon_name(if open { "window-close-symbolic" } else { "list-add-symbolic" });
                btn.set_tooltip_text(Some(if open { t("Close") } else { t("Create") }));
            }
        });
        let fb = fab_btn.clone();
        self.dial.connect_reveal_child_notify(move |d| {
            if !d.reveals_child() {
                fb.set_icon_name("list-add-symbolic");
            }
        });
        self.fab.append(&fab_btn);
        // Paste card.
        let icon_w = icon("edit-copy-symbolic", 20, &["accent-icon"]);
        self.paste_bar.append(&icon_w);
        let txt = vbox(0);
        txt.set_hexpand(true);
        txt.append(&self.paste_title);
        txt.append(&self.paste_names);
        self.paste_bar.append(&txt);
        self.paste_bar.append(&flat(t("Cancel"), |_| set_clipboard(vec![], false)));
        self.paste_bar.append(&self.paste_btn);
        let w = self.weak();
        self.paste_btn.connect_clicked(move |_| {
            if let Some(b) = w.upgrade() {
                let (items, cut) = clipboard();
                b.paste_into(items, b.location(), cut, true);
            }
        });
        let w = self.weak();
        let iw = icon_w.clone();
        let update_paste = move || {
            let Some(b) = w.upgrade() else { return };
            let (items, cut) = clipboard();
            b.paste_bar.set_visible(!items.is_empty());
            iw.set_icon_name(Some(if cut { "go-jump-symbolic" } else { "edit-copy-symbolic" }));
            let n = items.len() as i64;
            b.paste_title.set_label(&if cut { plural(n, "{n} item to move", "{n} items to move", &[]) } else { plural(n, "{n} item to copy", "{n} items to copy", &[]) });
            b.paste_names.set_label(&items.iter().map(|e| e.name.clone()).collect::<Vec<_>>().join(", "));
            b.paste_btn.set_sensitive(!b.read_only());
            b.update_fab();
        };
        update_paste();
        on_clip(&self.root, update_paste);
        // Changes from operations and settings.
        let w = self.weak();
        events::on(Event::Changed(Location::local("/")), &self.root, move |e| {
            if let (Some(b), Event::Changed(l)) = (w.upgrade(), e) {
                if *l == b.location() {
                    b.load(true);
                }
            }
        });
        let w = self.weak();
        events::on(Event::Settings, &self.root, move |_| {
            if let Some(b) = w.upgrade() {
                b.refresh_view();
            }
        });
        let w = self.weak();
        events::on(Event::Bookmarks, &self.root, move |_| {
            if let Some(b) = w.upgrade() {
                b.update_header();
            }
        });
        let w = self.weak();
        events::on(Event::TaskStarted, &self.root, move |_| {
            if let Some(b) = w.upgrade() {
                b.update_header();
            }
        });
        let w = self.weak();
        events::on(Event::TaskFinished(0), &self.root, move |_| {
            if let Some(b) = w.upgrade() {
                b.update_header();
            }
        });
        let w = self.weak();
        events::on(Event::Vaults, &self.root, move |_| {
            if let Some(b) = w.upgrade() {
                // A vault being browsed was locked (timeout, app lock): back to its folder.
                let loc = b.location();
                if loc.is_vault() && !registry::vault(&loc.vfs).map(|v| v.unlocked()).unwrap_or(false) {
                    if let Some(folder) = crypto::folder_of(&loc.vfs) {
                        b.navigate(folder.parent(), false);
                    }
                }
            }
        });
        // Keys: back.
        let keys = gtk::EventControllerKey::new();
        let w = self.weak();
        keys.connect_key_pressed(move |_, key, _, state| {
            let Some(b) = w.upgrade() else { return glib::Propagation::Proceed };
            if key == gtk::gdk::Key::Escape {
                if b.has_selection() {
                    b.clear_selection();
                    return glib::Propagation::Stop;
                }
                if b.search_open.get() {
                    b.close_search();
                    return glib::Propagation::Stop;
                }
            }
            if (key == gtk::gdk::Key::Left && state.contains(gtk::gdk::ModifierType::ALT_MASK)) || key == gtk::gdk::Key::BackSpace && !b.search_open.get() {
                b.back();
                return glib::Propagation::Stop;
            }
            if key == gtk::gdk::Key::F5 {
                b.load(false);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.root.add_controller(keys);
        self.update_header();
    }

    fn setup_list(self: &Rc<Self>, view: &gtk::ListView, store: &gio::ListStore, in_search: bool) {
        let factory = gtk::SignalListItemFactory::new();
        let w = self.weak();
        factory.connect_setup(move |_, li| {
            let li = li.downcast_ref::<gtk::ListItem>().expect("list item");
            let row = hbox(14);
            row.add_css_class("file-row");
            let tile = gtk::Overlay::new();
            tile.add_css_class("file-tile");
            tile.set_size_request(40, 40);
            tile.set_valign(gtk::Align::Center);
            let img = gtk::Image::builder().pixel_size(22).halign(gtk::Align::Center).valign(gtk::Align::Center).build();
            tile.set_child(Some(&img));
            let pic = gtk::Picture::builder().content_fit(gtk::ContentFit::Cover).visible(false).css_classes(["thumb"]).build();
            tile.add_overlay(&pic);
            let link = gtk::Image::builder().icon_name("emblem-symbolic-link").pixel_size(12).halign(gtk::Align::End).valign(gtk::Align::End).css_classes(["link-badge"]).visible(false).build();
            tile.add_overlay(&link);
            row.append(&tile);
            let texts = vbox(2);
            texts.set_hexpand(true);
            texts.set_valign(gtk::Align::Center);
            let name = gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::Middle).css_classes(["file-name"]).build();
            let meta = gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["file-meta"]).build();
            texts.append(&name);
            texts.append(&meta);
            row.append(&texts);
            let menu = gtk::Button::builder().icon_name("view-more-symbolic").tooltip_text(t("Options")).css_classes(["flat", "row-menu"]).valign(gtk::Align::Center).build();
            row.append(&menu);
            li.set_child(Some(&row));
            li.set_selectable(false);
            // The list item only weakly: it holds the row, so the row's handlers holding it kept
            // every row ever made (list items are made anew as folders are opened again).
            let (w2, li2) = (w.clone(), li.downgrade());
            menu.connect_clicked(move |btn| {
                if let (Some(b), Some(e)) = (w2.upgrade(), li2.upgrade().and_then(|l| l.item()).and_then(|o| entry_of(&o))) {
                    b.item_menu(btn, &e, in_search);
                }
            });
            // Long-press (or a tap on the icon) selects.
            let (w2, li2) = (w.clone(), li.downgrade());
            crate::ui::widgets::on_hold(&row, move || li2.upgrade().and_then(|l| l.item()).and_then(|o| entry_of(&o)), move |e| {
                if let Some(b) = w2.upgrade() {
                    b.suppress_activate.set(glib::monotonic_time());
                    b.toggle(&e);
                }
            });
            let tap = gtk::GestureClick::new();
            let (w2, li2) = (w.clone(), li.downgrade());
            tap.connect_released(move |g, _, _, _| {
                if let (Some(b), Some(e)) = (w2.upgrade(), li2.upgrade().and_then(|l| l.item()).and_then(|o| entry_of(&o))) {
                    g.set_state(gtk::EventSequenceState::Claimed);
                    b.suppress_activate.set(glib::monotonic_time());
                    b.toggle(&e);
                }
            });
            tile.add_controller(tap);
        });
        let w = self.weak();

        factory.connect_bind(move |_, li| {
            let li = li.downcast_ref::<gtk::ListItem>().expect("list item");
            if let Some(b) = w.upgrade() {
                let mut bound = b.bound.borrow_mut();
                // Rows are bound again on every folder opened: keep the list to the rows that exist.
                if bound.len() > 256 {
                    bound.retain(|(w, _)| w.upgrade().is_some_and(|x| x.as_ptr() != li.as_ptr()));
                }
                bound.push((li.downgrade(), in_search));
                drop(bound);
                b.bind_row(li, in_search);
            }
        });
        view.set_factory(Some(&factory));
        view.set_model(Some(&gtk::NoSelection::new(Some(store.clone()))));
        let w = self.weak();
        let st = store.clone();
        view.connect_activate(move |v, pos| {
            let Some(b) = w.upgrade() else { return };
            if glib::monotonic_time() - b.suppress_activate.get() < 600_000 {
                return;
            }
            v.scroll_to(pos, gtk::ListScrollFlags::FOCUS, None);
            let Some(e) = st.item(pos).and_then(|o| entry_of(&o)) else { return };
            if b.has_selection() {
                b.toggle(&e);
            } else {
                b.open_entry(&e);
            }
        });
    }

    fn setup_grid(self: &Rc<Self>) {
        let factory = gtk::SignalListItemFactory::new();
        let w = self.weak();
        factory.connect_setup(move |_, li| {
            let li = li.downcast_ref::<gtk::ListItem>().expect("list item");
            let card = vbox(8);
            card.add_css_class("file-card");
            let tile = gtk::Overlay::new();
            tile.add_css_class("file-tile");
            tile.add_css_class("big");
            tile.set_size_request(80, 80);
            tile.set_halign(gtk::Align::Center);
            let img = gtk::Image::builder().pixel_size(44).halign(gtk::Align::Center).valign(gtk::Align::Center).build();
            tile.set_child(Some(&img));
            let pic = gtk::Picture::builder().content_fit(gtk::ContentFit::Cover).visible(false).css_classes(["thumb"]).build();
            tile.add_overlay(&pic);
            card.append(&tile);
            let name = gtk::Label::builder().justify(gtk::Justification::Center).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).lines(2).ellipsize(gtk::pango::EllipsizeMode::End).max_width_chars(12).css_classes(["file-name", "small"]).build();
            card.append(&name);
            let size = gtk::Label::builder().css_classes(["file-meta"]).build();
            card.append(&size);
            li.set_child(Some(&card));
            li.set_selectable(false);
            let (w2, li2) = (w.clone(), li.downgrade());
            crate::ui::widgets::on_hold(&card, move || li2.upgrade().and_then(|l| l.item()).and_then(|o| entry_of(&o)), move |e| {
                if let Some(b) = w2.upgrade() {
                    b.suppress_activate.set(glib::monotonic_time());
                    b.toggle(&e);
                }
            });
            // A right click (or two-finger tap) opens the item's menu.
            let rc = gtk::GestureClick::builder().button(3).build();
            let (w2, li2) = (w.clone(), li.downgrade());
            // The card from the gesture, not captured: the card holding a closure that holds the
            // card would keep every card ever made (list items are made anew as folders change).
            rc.connect_pressed(move |g, _, _, _| {
                if let (Some(b), Some(e), Some(c2)) = (w2.upgrade(), li2.upgrade().and_then(|l| l.item()).and_then(|o| entry_of(&o)), g.widget()) {
                    b.item_menu(&c2, &e, false);
                }
            });
            card.add_controller(rc);
        });
        let w = self.weak();

        factory.connect_bind(move |_, li| {
            let li = li.downcast_ref::<gtk::ListItem>().expect("list item");
            if let Some(b) = w.upgrade() {
                let mut bound = b.bound_cards.borrow_mut();
                if bound.len() > 256 {
                    bound.retain(|w| w.upgrade().is_some_and(|x| x.as_ptr() != li.as_ptr()));
                }
                bound.push(li.downgrade());
                drop(bound);
                b.bind_card(li);
            }
        });
        self.grid.set_factory(Some(&factory));
        self.grid.set_model(Some(&gtk::NoSelection::new(Some(self.store.clone()))));
        let w = self.weak();
        let st = self.store.clone();
        self.grid.connect_activate(move |g, pos| {
            let Some(b) = w.upgrade() else { return };
            if glib::monotonic_time() - b.suppress_activate.get() < 600_000 {
                return;
            }
            g.scroll_to(pos, gtk::ListScrollFlags::FOCUS, None);
            let Some(e) = st.item(pos).and_then(|o| entry_of(&o)) else { return };
            if b.has_selection() {
                b.toggle(&e);
            } else {
                b.open_entry(&e);
            }
        });
    }

    fn bind_row(self: &Rc<Self>, li: &gtk::ListItem, in_search: bool) {

        let Some(e) = li.item().and_then(|o| entry_of(&o)) else { return };
        let b = self;
        let Some(row) = li.child().and_downcast::<gtk::Box>() else { return };
        let tile = row.first_child().and_downcast::<gtk::Overlay>().expect("tile");
        let texts = tile.next_sibling().and_downcast::<gtk::Box>().expect("texts");
        let name = texts.first_child().and_downcast::<gtk::Label>().expect("name");
        let meta = name.next_sibling().and_downcast::<gtk::Label>().expect("meta");
        let menu = texts.next_sibling().expect("menu");
        let img = tile.child().and_downcast::<gtk::Image>().expect("img");
        let pic = img.next_sibling().and_downcast::<gtk::Picture>();
        let pic = pic.or_else(|| {
            let mut c = tile.first_child();
            while let Some(x) = c {
                if let Ok(p) = x.clone().downcast::<gtk::Picture>() {
                    return Some(p);
                }
                c = x.next_sibling();
            }
            None
        });
        let link = tile.last_child().and_downcast::<gtk::Image>();
        let selected = b.selection.borrow().contains(&e.path);
        name.set_label(&e.name);
        if e.hidden() {
            name.add_css_class("dim-label");
        } else {
            name.remove_css_class("dim-label");
        }
        let sub = if in_search {
            let rel = paths::parent(&e.path).strip_prefix(&b.location().path).unwrap_or("").trim_start_matches('/').to_string();
            if rel.is_empty() { t("in this folder").to_string() } else { f("in {path}", &[("path", &rel)]) }
        } else {
            subtitle_for(&e)
        };
        meta.set_label(&sub);
        let (ic, class) = kind_icon(&e);
        for c in tile.css_classes() {
            if c.starts_with("kind-") {
                tile.remove_css_class(&c);
            }
        }
        tile.add_css_class(class);
        if selected {
            row.add_css_class("selected");
            tile.add_css_class("selected");
            img.set_icon_name(Some("object-select-symbolic"));
        } else {
            row.remove_css_class("selected");
            tile.remove_css_class("selected");
            img.set_icon_name(Some(ic));
        }
        // Easter egg: a folder called "secret" gets a padlock that wiggles now and then.
        if !selected && is_secret(&e) {
            img.add_css_class("secret-lock");
        } else {
            img.remove_css_class("secret-lock");
        }
        if b.highlight.borrow().contains(&e.path) {
            row.add_css_class("highlight");
        } else {
            row.remove_css_class("highlight");
        }
        if let Some(l) = link {
            l.set_visible(e.is_link && !selected);
        }
        if let Some(p) = pic {
            p.set_visible(false);
            p.set_paintable(None::<&gtk::gdk::Paintable>);
            p.set_widget_name("");
            if !selected && has_thumbnail(&e) {
                request_thumb(&e, 80, &p);
            }
        }
        menu.set_visible(!b.has_selection());
    }

    fn bind_card(self: &Rc<Self>, li: &gtk::ListItem) {

        let Some(e) = li.item().and_then(|o| entry_of(&o)) else { return };
        let b = self;
        let Some(card) = li.child().and_downcast::<gtk::Box>() else { return };
        let tile = card.first_child().and_downcast::<gtk::Overlay>().expect("tile");
        let name = tile.next_sibling().and_downcast::<gtk::Label>().expect("name");
        let size = name.next_sibling().and_downcast::<gtk::Label>().expect("size");
        let img = tile.child().and_downcast::<gtk::Image>().expect("img");
        let pic = tile.last_child().and_downcast::<gtk::Picture>();
        let selected = b.selection.borrow().contains(&e.path);
        name.set_label(&e.name);
        size.set_label(&if e.is_dir { String::new() } else { util::size(e.size) });
        size.set_visible(!e.is_dir);
        let (ic, class) = kind_icon(&e);
        for c in tile.css_classes() {
            if c.starts_with("kind-") {
                tile.remove_css_class(&c);
            }
        }
        tile.add_css_class(class);
        if selected {
            card.add_css_class("selected");
            tile.add_css_class("selected");
            img.set_icon_name(Some("object-select-symbolic"));
        } else {
            card.remove_css_class("selected");
            tile.remove_css_class("selected");
            img.set_icon_name(Some(ic));
        }
        // Easter egg: a folder called "secret" gets a padlock that wiggles now and then.
        if !selected && is_secret(&e) {
            img.add_css_class("secret-lock");
        } else {
            img.remove_css_class("secret-lock");
        }
        if let Some(p) = pic {
            p.set_visible(false);
            p.set_paintable(None::<&gtk::gdk::Paintable>);
            p.set_widget_name("");
            if !selected && has_thumbnail(&e) {
                request_thumb(&e, 160, &p);
            }
        }
    }

    // ---------- State ----------

    pub fn location(&self) -> Location {
        self.loc.borrow().clone()
    }

    pub fn is_archive(&self) -> bool {
        self.location().is_archive()
    }

    /// Archives, read-only servers, and vaults inside either.
    pub fn read_only(&self) -> bool {
        read_only_vfs(&self.location().vfs, 0)
    }

    fn has_selection(&self) -> bool {
        !self.selection.borrow().is_empty()
    }

    pub fn selected(&self) -> Vec<FileEntry> {
        let sel = self.selection.borrow();
        let mut out: Vec<FileEntry> = self.visible.borrow().iter().filter(|e| sel.contains(&e.path)).cloned().collect();
        if let Some((_, res, _)) = self.deep.borrow().as_ref() {
            for e in res {
                if sel.contains(&e.path) && !out.iter().any(|x| x.path == e.path) {
                    out.push(e.clone());
                }
            }
        }
        out
    }

    pub fn crumbs(&self) -> Vec<(String, Location)> {
        crumbs_for(&self.location(), 0)
    }

    pub fn title_text(&self) -> String {
        self.crumbs().last().map(|c| c.0.clone()).unwrap_or_default()
    }

    fn toggle(self: &Rc<Self>, e: &FileEntry) {
        {
            let mut s = self.selection.borrow_mut();
            if !s.remove(&e.path) {
                s.insert(e.path.clone());
            }
        }
        self.selection_changed();
    }

    pub fn clear_selection(self: &Rc<Self>) {
        if self.selection.borrow().is_empty() {
            return;
        }
        self.selection.borrow_mut().clear();
        self.selection_changed();
    }

    fn select_all(self: &Rc<Self>) {
        let all: HashSet<String> = if let Some((_, r, _)) = self.deep.borrow().as_ref() { r.iter().map(|e| e.path.clone()).collect() } else { self.visible.borrow().iter().map(|e| e.path.clone()).collect() };
        {
            let mut s = self.selection.borrow_mut();
            if *s == all {
                s.clear();
            } else {
                *s = all;
            }
        }
        self.selection_changed();
    }

    fn selection_changed(self: &Rc<Self>) {
        self.rebind();
        self.update_header();
        self.update_fab();
    }

    /// The rows on screen show the selection again (without touching the scroll position).
    fn rebind(self: &Rc<Self>) {
        let rows: Vec<(gtk::ListItem, bool)> = {
            let mut b = self.bound.borrow_mut();
            b.retain(|(w, _)| w.upgrade().is_some());
            let mut seen = std::collections::HashSet::new();
            b.retain(|(w, _)| seen.insert(w.upgrade().map(|x| x.as_ptr() as usize).unwrap_or(0)));
            b.iter().filter_map(|(w, s)| w.upgrade().map(|x| (x, *s))).collect()
        };
        for (li, s) in rows {
            if li.item().is_some() {
                self.bind_row(&li, s);
            }
        }
        let cards: Vec<gtk::ListItem> = {
            let mut b = self.bound_cards.borrow_mut();
            b.retain(|w| w.upgrade().is_some());
            let mut seen = std::collections::HashSet::new();
            b.retain(|w| seen.insert(w.upgrade().map(|x| x.as_ptr() as usize).unwrap_or(0)));
            b.iter().filter_map(|w| w.upgrade()).collect()
        };
        for li in cards {
            if li.item().is_some() {
                self.bind_card(&li);
            }
        }
    }

    // ---------- Header ----------

    pub fn update_header(self: &Rc<Self>) {
        let n = self.selection.borrow().len();
        let ro = self.read_only();
        if n > 0 {
            self.bar_stack.set_visible_child_name("select");
            self.sel_count.set_label(&f("{n} selected", &[("n", &n)]).to_uppercase());
            let mut c = self.sel_box.first_child();
            while let Some(x) = c {
                if x.widget_name() == "rw" {
                    x.set_visible(!ro);
                }
                c = x.next_sibling();
            }
        } else if self.search_open.get() {
            self.bar_stack.set_visible_child_name("search");
        } else {
            self.bar_stack.set_visible_child_name("normal");
        }
        self.show_head();
        // Back: there is somewhere to go back to.
        self.back_btn.set_visible(!self.history.borrow().is_empty() || self.can_go_up() || self.location() != Location::local(local::home()));
        // In dual pane the right pane leaves the wordmark and profile to the left one.
        let compact = self.pane_right.get() && crate::ui::tabs::dual_on();
        self.wordmark.set_label(if compact { "" } else { "FilesCtrl" });
        self.profile.set_visible(!compact);
        if self.actions_box.first_child().is_none() {
            self.build_actions();
        }
        let loc = self.location();
        let tasks = crate::ops::tasks();
        let running = tasks.iter().filter(|t| t.state == crate::ops::State::Running).count();
        let mut c = self.actions_box.first_child();
        while let Some(x) = c {
            match x.widget_name().as_str() {
                "vault" => x.set_visible(loc.is_vault()),
                "transfers" => {
                    x.set_visible(!tasks.is_empty());
                    if let Some(badge) = x.clone().downcast::<gtk::Overlay>().ok().and_then(|o| o.last_child()).and_downcast::<gtk::Label>() {
                        badge.set_label(&running.to_string());
                        badge.set_visible(running > 0);
                    }
                }
                _ => {}
            }
            c = x.next_sibling();
        }
        // Under the name: this phone, a share's storage use or the address.
        let sub = self.subtitle_text();
        let sub = if self.read_only() && !self.is_archive() { f("{place} · read-only", &[("place", &sub)]) } else { sub };
        self.subtitle.set_label(&sub.to_uppercase());
        self.title.set_label(&self.title_text());
        self.update_crumbs();
        self.update_fab();
    }

    /// The top bar's buttons, made once: vault lock, transfers, search, sort, more.
    fn build_actions(self: &Rc<Self>) {
        let w = self.weak();
        let lockb = small_button("system-lock-screen-symbolic", t("Lock vault"), move || {
            if let Some(b) = w.upgrade() {
                b.lock_vault();
            }
        });
        lockb.set_widget_name("vault");
        self.actions_box.append(&lockb);
        let o = gtk::Overlay::new();
        o.set_widget_name("transfers");
        let w = self.weak();
        o.set_child(Some(&small_button("filesctrl-swap-symbolic", t("Transfers"), move || {
            if let Some(b) = w.upgrade() {
                crate::ui::transfers::open(&b.win);
            }
        })));
        o.add_overlay(&gtk::Label::builder().css_classes(["badge"]).halign(gtk::Align::End).valign(gtk::Align::Start).can_target(false).build());
        self.actions_box.append(&o);
        let w = self.weak();
        self.actions_box.append(&small_button("system-search-symbolic", t("Search"), move || {
            if let Some(b) = w.upgrade() {
                b.open_search();
            }
        }));
        let w = self.weak();
        let sort_btn: Rc<RefCell<Option<gtk::Button>>> = Rc::new(RefCell::new(None));
        let sb2 = sort_btn.clone();
        let sb = small_button("view-sort-ascending-symbolic", t("Sort"), move || {
            if let (Some(b), Some(btn)) = (w.upgrade(), sb2.borrow().clone()) {
                b.sort_menu(&btn);
            }
        });
        sort_btn.replace(Some(sb.clone()));
        self.actions_box.append(&sb);
        let w = self.weak();
        let more_btn: Rc<RefCell<Option<gtk::Button>>> = Rc::new(RefCell::new(None));
        let mb2 = more_btn.clone();
        let mb = small_button("view-more-symbolic", t("More"), move || {
            if let (Some(b), Some(btn)) = (w.upgrade(), mb2.borrow().clone()) {
                b.more_menu(&btn);
            }
        });
        more_btn.replace(Some(mb.clone()));
        self.actions_box.append(&mb);
    }

    fn subtitle_text(&self) -> String {
        let loc = self.location();
        if loc.is_local() {
            return t("This phone").into();
        }
        if loc.is_archive() {
            let label = registry::open_archive(&loc.vfs).map(|a| a.format_label()).filter(|l| !l.is_empty());
            return f("{place} · read-only", &[("place", &label.map(|l| f("{format} archive", &[("format", &l)])).unwrap_or_else(|| t("Archive").into()))]);
        }
        if loc.is_vault() {
            return t("Cryptomator vault").into();
        }
        if let Some(sp) = self.space.get().filter(|s| s.total > 0) {
            return f("{used} of {total} used", &[("used", &util::size(sp.total - sp.free)), ("total", &util::size(sp.total))]);
        }
        if let Some(id) = loc.server_id() {
            if let Some(s) = crate::data::servers::get_plain(id) {
                return s.host;
            }
        }
        registry::title_of(&loc.vfs)
    }

    fn update_crumbs(self: &Rc<Self>) {
        clear(&self.crumbs);
        let crumbs = self.crumbs();
        let n = crumbs.len();
        for (i, (label, loc)) in crumbs.into_iter().enumerate() {
            if i > 0 {
                self.crumbs.append(&gtk::Label::builder().label("/").css_classes(["crumb-sep"]).build());
            }
            let last = i == n - 1;
            let b = gtk::Button::builder().label(&label).css_classes(["flat", "crumb"]).build();
            if last {
                b.add_css_class("current");
            }
            let w = self.weak();
            b.connect_clicked(move |_| {
                if let Some(br) = w.upgrade() {
                    if !last {
                        br.navigate(loc.clone(), true);
                    }
                }
            });
            self.crumbs.append(&b);
        }
        let sc = self.crumbs_sc.clone();
        glib::idle_add_local_once(move || {
            let a = sc.hadjustment();
            a.set_value(a.upper());
        });
    }

    fn update_fab(&self) {
        let show = !self.has_selection() && !self.read_only() && self.error.borrow().is_none() && self.deep.borrow().is_none();
        self.fab.set_visible(show);
        if !show {
            self.dial.set_reveal_child(false);
        }
        // Everything at the bottom floats above the tab bar and the paste card.
        let pasting = !clipboard().0.is_empty();
        self.fab.set_margin_bottom(if pasting { 88 + 76 } else { 88 });
        self.msg_box.set_margin_bottom(if pasting { 76 + 76 } else { 76 });
    }

    // ---------- Navigation ----------

    pub fn navigate(self: &Rc<Self>, to: Location, add_history: bool) {
        if to == self.location() {
            self.load(false);
            return;
        }
        if add_history {
            let mut h = self.history.borrow_mut();
            h.push(self.location());
            if h.len() > 200 {
                h.remove(0);
            }
        }
        self.open_vault_on_load.set(add_history && !to.is_archive());
        self.loc.replace(to);
        self.after_move();
    }

    fn after_move(self: &Rc<Self>) {
        self.selection.borrow_mut().clear();
        self.filter.replace(String::new());
        self.highlight.borrow_mut().clear();
        if self.search_open.get() {
            self.search_open.set(false);
            self.search_entry.set_text("");
        }
        self.close_deep();
        self.space.set(None);
        // Nothing of the folder before stays under the new title while this one loads.
        self.entries.borrow_mut().clear();
        self.load(false);
        self.refresh_view();
        if let Some(f) = self.on_location.borrow().clone() {
            f();
        }
    }

    pub fn can_go_up(&self) -> bool {
        let loc = self.location();
        let Ok((root, _)) = registry::root_of(&loc) else { return false };
        loc.is_archive() || loc.is_vault() || loc.path != root
    }

    pub fn up(self: &Rc<Self>, add_history: bool) {
        let loc = self.location();
        let Ok((root, _)) = registry::root_of(&loc) else { return };
        if loc.path == root {
            let outer = archive::archive_of(&loc.vfs).or_else(|| crypto::folder_of(&loc.vfs));
            if let Some(o) = outer {
                self.navigate(o.parent(), add_history);
            }
            return;
        }
        self.navigate(loc.parent(), add_history);
    }

    /// Back: to the folder before, else up, else to the phone's storage. False at the very top.
    pub fn back(self: &Rc<Self>) -> bool {
        if self.has_selection() {
            self.clear_selection();
            return true;
        }
        if self.deep.borrow().is_some() {
            self.close_deep();
            self.refresh_view();
            return true;
        }
        if self.search_open.get() {
            self.close_search();
            return true;
        }
        let prev = self.history.borrow_mut().pop();
        if let Some(p) = prev {
            self.open_vault_on_load.set(false);
            self.loc.replace(p);
            self.after_move();
            return true;
        }
        if self.can_go_up() {
            self.up(false);
            return true;
        }
        let home = Location::local(local::home());
        if self.location() != home {
            self.navigate(home, false);
            return true;
        }
        false
    }

    // ---------- Loading ----------

    pub fn ensure_loaded(self: &Rc<Self>) {
        if !self.loaded_once.get() && !self.loading.get() {
            self.load(false);
        } else if self.error.borrow().is_some() && !self.loading.get() {
            self.load(true);
        }
    }

    pub fn load(self: &Rc<Self>, quiet: bool) {
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        let loc = self.location();
        let open_vault = self.open_vault_on_load.replace(false);
        if !quiet {
            self.loading.set(true);
            self.progress.set_visible(true);
            self.progress.pulse();
            let p = self.progress.clone();
            let w = self.weak();
            glib::timeout_add_local(std::time::Duration::from_millis(120), move || {
                match w.upgrade() {
                    Some(b) if b.loading.get() => {
                        p.pulse();
                        glib::ControlFlow::Continue
                    }
                    _ => glib::ControlFlow::Break,
                }
            });
        }
        self.error.replace(None);
        self.update_header();
        let w = self.weak();
        rt::spawn_local(async move {
            let l2 = loc.clone();
            let res = rt::thread(move || -> Result<(Vec<FileEntry>, Option<fs::Space>), FsError> {
                let v = registry::get(&l2.vfs)?;
                let list = v.list(&l2.path)?;
                let sp = if l2.is_remote() { v.space(&l2.path) } else { None };
                Ok((list, sp))
            })
            .await;
            let Some(b) = w.upgrade() else { return };
            if b.generation.get() != generation {
                return;
            }
            b.loading.set(false);
            b.loaded_once.set(true);
            b.progress.set_visible(false);
            // Out of pulse mode: a hidden bar that pulsed keeps its animation (and the frame clock,
            // 60 wake-ups a second) running until it gets a fraction.
            b.progress.set_fraction(0.0);
            match res {
                Ok((list, sp)) => {
                    let names: HashSet<String> = list.iter().map(|e| e.path.clone()).collect();
                    b.selection.borrow_mut().retain(|p| names.contains(p));
                    b.entries.replace(list);
                    b.space.set(sp);
                    if open_vault && crypto::is_vault(&b.entries.borrow()) {
                        b.open_vault(&loc);
                    }
                    b.watch();
                }
                Err(e) => {
                    b.entries.replace(vec![]);
                    b.handle_error(&e);
                    b.error.replace(Some(e));
                }
            }
            b.refresh_view();
            b.update_header();
            crate::ui::tabs::save_soon();
        });
    }

    /// Local folders reload by themselves when something changes in them.
    fn watch(self: &Rc<Self>) {
        self.monitor.replace(None);
        let loc = self.location();
        if !loc.is_local() {
            return;
        }
        let Ok(m) = gio::File::for_path(&loc.path).monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) else { return };
        m.set_rate_limit(800);
        let w = self.weak();
        let pending = Rc::new(Cell::new(false));
        m.connect_changed(move |_, _, _, _| {
            if pending.replace(true) {
                return;
            }
            let (w, p) = (w.clone(), pending.clone());
            glib::timeout_add_local_once(std::time::Duration::from_millis(500), move || {
                p.set(false);
                if let Some(b) = w.upgrade() {
                    if !b.loading.get() {
                        b.load(true);
                    }
                }
            });
        });
        self.monitor.replace(Some(m));
    }

    fn handle_error(self: &Rc<Self>, e: &FsError) {
        let loc = self.location();
        match &e.kind {
            ErrKind::Untrusted(u) => {
                let (w, u) = (self.weak(), u.clone());
                dialogs::trust(&self.win, &u, Rc::new(move || {
                    if let Some(b) = w.upgrade() {
                        b.load(false);
                    }
                }));
            }
            ErrKind::Password { wrong } => {
                let w = self.weak();
                let id = loc.vfs.clone();
                let title = f("Password for {name}", &[("name", &self.title_text())]);
                dialogs::archive_password(&self.win, &title, *wrong, Rc::new(move |pw: String| {
                    archive::set_password(&id, &pw);
                    if let Some(b) = w.upgrade() {
                        b.load(false);
                    }
                }));
            }
            ErrKind::VaultLocked => {
                if let Some(folder) = crypto::folder_of(&loc.vfs) {
                    self.prompt_vault(&crypto::id_for(&folder), None, false);
                }
            }
            _ => {}
        }
    }

    /// The list as shown: hidden files, the quick filter and the sort applied.
    pub fn refresh_view(self: &Rc<Self>) {
        let s = settings::load();
        let filter = self.filter.borrow().trim().to_lowercase();
        let mut list: Vec<FileEntry> = self.entries.borrow().iter().filter(|e| s.show_hidden || !e.hidden()).filter(|e| filter.is_empty() || e.name.to_lowercase().contains(&filter)).cloned().collect();
        sort_entries(&mut list);
        let objs: Vec<glib::BoxedAnyObject> = list.iter().map(boxed).collect();
        self.store.splice(0, self.store.n_items(), &objs);
        self.visible.replace(list);
        // The vault banner.
        let vault_here = self.error.borrow().is_none() && crypto::is_vault(&self.entries.borrow()) && self.deep.borrow().is_none();
        clear(&self.banner);
        self.banner.set_visible(vault_here);
        if vault_here {
            self.banner.append(&icon("system-lock-screen-symbolic", 20, &["accent-icon"]));
            let l = label(t("This folder is an encrypted Cryptomator vault."), &[]);
            l.set_hexpand(true);
            self.banner.append(&l);
            let w = self.weak();
            self.banner.append(&pill_button(t("Unlock"), move || {
                if let Some(b) = w.upgrade() {
                    let loc = b.location();
                    b.open_vault(&loc);
                }
            }));
        }
        // Which page.
        if self.deep.borrow().is_some() {
            self.stack.set_visible_child_name("deep");
        } else if let Some(err) = self.error.borrow().clone() {
            self.show_error(&err);
        } else if self.visible.borrow().is_empty() && self.loaded_once.get() && !self.loading.get() {
            clear(&self.msg_box);
            let filtered = !filter.is_empty();
            self.msg_box.append(&message_view("folder-symbolic", if filtered { t("No matches") } else { t("This folder is empty") }, if filtered { Some(t("Press search on the keyboard to look in subfolders too.")) } else { None }, None));
            self.stack.set_visible_child_name("msg");
        } else if s.grid {
            self.stack.set_visible_child_name("grid");
        } else {
            self.stack.set_visible_child_name("list");
        }
        // Items from "Show in folder" are scrolled to.
        let hl = self.highlight.borrow().clone();
        if let Some(first) = hl.first() {
            if let Some(i) = self.visible.borrow().iter().position(|e| &e.path == first) {
                let (l, g, grid) = (self.list.clone(), self.grid.clone(), s.grid);
                glib::idle_add_local_once(move || {
                    if grid {
                        g.scroll_to(i as u32, gtk::ListScrollFlags::FOCUS, None);
                    } else {
                        l.scroll_to(i as u32, gtk::ListScrollFlags::FOCUS, None);
                    }
                });
            }
        }
        self.update_fab();
    }

    fn show_error(self: &Rc<Self>, err: &FsError) {
        clear(&self.msg_box);
        let loc = self.location();
        let actions = hbox(12);
        actions.set_halign(gtk::Align::Center);
        let w = self.weak();
        match &err.kind {
            ErrKind::Password { .. } => actions.append(&pill_button(t("Enter password"), move || {
                if let Some(b) = w.upgrade() {
                    let e = b.error.borrow().clone();
                    if let Some(e) = e {
                        b.handle_error(&e);
                    }
                }
            })),
            ErrKind::VaultLocked => actions.append(&pill_button(t("Unlock"), move || {
                if let Some(b) = w.upgrade() {
                    if let Some(folder) = crypto::folder_of(&b.location().vfs) {
                        b.prompt_vault(&crypto::id_for(&folder), None, false);
                    }
                }
            })),
            ErrKind::Untrusted(_) => actions.append(&pill_button(t("Trust"), move || {
                if let Some(b) = w.upgrade() {
                    let e = b.error.borrow().clone();
                    if let Some(e) = e {
                        b.handle_error(&e);
                    }
                }
            })),
            _ => actions.append(&pill_button(t("Retry"), move || {
                let Some(vfs) = w.upgrade().map(|b| b.location().vfs) else { return };
                let w = w.clone();
                rt::spawn_local(async move {
                    // (The keyring may ask for its password once more, also after a "no": without it a saved password can't be
                    // read. Not on the window's thread, which would stand still until it is typed.)
                    rt::thread(move || {
                        crate::data::guard::ask_again();
                        crate::data::sealed::try_now();
                        if let Some(id) = vfs.strip_prefix(registry::NET) {
                            let _ = crate::data::servers::secret_unread(id);
                        }
                    })
                    .await;
                    if let Some(b) = w.upgrade() {
                        b.load(false);
                    }
                });
            })),
        }
        if let Some(id) = loc.server_id().map(String::from) {
            let w = self.weak();
            let eb = gtk::Button::builder().label(t("Edit server")).css_classes(["outline-button"]).build();
            eb.connect_clicked(move |_| {
                if let Some(b) = w.upgrade() {
                    crate::ui::server_edit::open(&b.win, Some(&id));
                }
            });
            actions.append(&eb);
        }
        let mv = message_view("cloud-disabled-symbolic", t("Couldn't open this folder"), Some(&err.msg), None);
        mv.append(&actions);
        self.msg_box.append(&mv);
        self.stack.set_visible_child_name("msg");
    }

    // ---------- Search ----------

    fn open_search(self: &Rc<Self>) {
        self.search_open.set(true);
        self.update_header();
        let e = self.search_entry.clone();
        glib::idle_add_local_once(move || {
            e.grab_focus();
        });
    }

    fn close_search(self: &Rc<Self>) {
        self.search_open.set(false);
        self.search_entry.set_text("");
        self.filter.replace(String::new());
        self.close_deep();
        self.refresh_view();
        self.update_header();
    }

    fn close_deep(&self) {
        if let Some(c) = self.deep_cancel.borrow_mut().take() {
            c.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        self.deep.replace(None);
        self.deep_store.remove_all();
    }

    /// Looks for [query] in this folder and every folder below it.
    fn deep_search(self: &Rc<Self>, query: &str) {
        let q = query.trim().to_string();
        if q.is_empty() {
            return;
        }
        self.close_deep();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.deep_cancel.replace(Some(cancel.clone()));
        self.deep.replace(Some((q.clone(), vec![], true)));
        self.deep_label.set_label(&f("Searching for \"{query}\" in {folder}…", &[("query", &q), ("folder", &self.title_text())]));
        self.refresh_view();
        self.update_fab();
        let loc = self.location();
        let (tx, rx) = async_channel::unbounded::<Option<Vec<FileEntry>>>();
        let show_hidden = settings::load().show_hidden;
        let ql = q.to_lowercase();
        std::thread::spawn(move || {
            let Ok(v) = registry::get(&loc.vfs) else {
                let _ = tx.send_blocking(None);
                return;
            };
            let mut todo = vec![loc.path.clone()];
            let mut batch = vec![];
            let mut found = 0;
            while let Some(dir) = todo.pop() {
                if cancel.load(std::sync::atomic::Ordering::SeqCst) || found > 5000 {
                    break;
                }
                let Ok(list) = v.list(&dir) else { continue };
                for e in list {
                    if !show_hidden && e.hidden() {
                        continue;
                    }
                    if e.name.to_lowercase().contains(&ql) {
                        batch.push(e.clone());
                        found += 1;
                    }
                    if e.is_dir && !e.is_link {
                        todo.push(e.path.clone());
                    }
                }
                if batch.len() >= 20 {
                    let _ = tx.send_blocking(Some(std::mem::take(&mut batch)));
                }
            }
            if !batch.is_empty() {
                let _ = tx.send_blocking(Some(batch));
            }
            let _ = tx.send_blocking(None);
        });
        let w = self.weak();
        rt::spawn_local(async move {
            while let Ok(m) = rx.recv().await {
                let Some(b) = w.upgrade() else { return };
                let mut d = b.deep.borrow_mut();
                let Some((query, res, searching)) = d.as_mut() else { return };
                if *query != q {
                    return;
                }
                match m {
                    Some(batch) => {
                        let objs: Vec<glib::BoxedAnyObject> = batch.iter().map(boxed).collect();
                        b.deep_store.splice(b.deep_store.n_items(), 0, &objs);
                        res.extend(batch);
                    }
                    None => {
                        *searching = false;
                        let n = res.len() as i64;
                        b.deep_label.set_label(&plural(n, "{n} result for \"{query}\" in {folder}", "{n} results for \"{query}\" in {folder}", &[("query", &q), ("folder", &b.title_text())]));
                        return;
                    }
                }
            }
        });
    }

    // ---------- Opening ----------

    pub fn open_entry(self: &Rc<Self>, e: &FileEntry) {
        let s = settings::load();
        if e.is_dir {
            self.navigate(e.location(), true);
        } else if e.name == crypto::VAULT_FILE && crypto::is_vault(&self.entries.borrow()) {
            let loc = self.location();
            self.open_vault(&loc);
        } else if mime::is_archive(e) {
            self.open_archive(e);
        } else if s.built_in_viewer && mime::is_image(e) {
            let images: Vec<FileEntry> = self.visible.borrow().iter().filter(|x| mime::is_image(x)).cloned().collect();
            let idx = images.iter().position(|x| x.path == e.path).unwrap_or(0);
            let list = if images.is_empty() { vec![e.clone()] } else { images };
            crate::viewer::image::open(&self.win, list, idx);
        } else if s.built_in_viewer && mime::is_pdf(e) {
            crate::viewer::pdf::open(&self.win, e);
        } else if s.built_in_viewer && mime::is_audio(e) {
            crate::viewer::audio::open(&self.win, e);
        } else if mime::opens_in_editor(e) && e.size < MAX_EDIT_BYTES {
            crate::viewer::editor::open(&self.win, e);
        } else {
            actions::open_external(&self.win, e, false, false);
        }
    }

    pub fn open_archive(self: &Rc<Self>, e: &FileEntry) {
        let id = archive::id_for(&e.location());
        self.navigate(Location::new(id, "/"), true);
    }

    // ---------- Vaults ----------

    fn open_vault(self: &Rc<Self>, folder: &Location) {
        let id = crypto::id_for(folder);
        let Ok(v) = registry::vault(&id) else { return };
        if v.unlocked() {
            self.navigate(Location::new(id, "/"), true);
            return;
        }
        if let Some(saved) = vaultpw::get(&id) {
            self.unlock_vault(&id, saved, false, true);
        } else {
            self.prompt_vault(&id, None, false);
        }
    }

    fn prompt_vault(self: &Rc<Self>, id: &str, message: Option<String>, wrong: bool) {
        let title = crypto::folder_of(id).map(|l| l.name()).unwrap_or_default();
        let w = self.weak();
        let id2 = id.to_string();
        dialogs::vault_unlock(&self.win, &title, wrong, message, Rc::new(move |pw: String, remember: bool| {
            if let Some(b) = w.upgrade() {
                b.unlock_vault(&id2, pw, remember, false);
            }
        }));
    }

    fn unlock_vault(self: &Rc<Self>, id: &str, pw: String, remember: bool, from_saved: bool) {
        let w = self.weak();
        let id = id.to_string();
        let busy = dialogs::busy(&self.win, t("Unlocking…"));
        rt::spawn_local(async move {
            let id2 = id.clone();
            // Ok(false): open, but the password couldn't be remembered.
            let r = rt::thread(move || -> Result<bool, FsError> {
                let v = registry::vault(&id2)?;
                v.unlock(&pw)?;
                Ok(!remember || vaultpw::save(&id2, &pw).is_ok())
            })
            .await;
            busy.force_close();
            let Some(b) = w.upgrade() else { return };
            match r {
                Ok(saved) => {
                    if !saved {
                        b.win.toast(t("This couldn't be saved. Is this phone's storage full?"));
                    }
                    if b.location().vfs == id {
                        b.load(false);
                    } else {
                        b.navigate(Location::new(id, "/"), true);
                    }
                }
                Err(e) if matches!(e.kind, ErrKind::Password { .. }) && from_saved => {
                    let _ = vaultpw::forget(&id);
                    b.prompt_vault(&id, Some(t("The saved password didn't work any more, so it was forgotten. Enter the password.").into()), false);
                }
                Err(e) if matches!(e.kind, ErrKind::Password { .. }) => b.prompt_vault(&id, None, true),
                Err(e) => b.prompt_vault(&id, Some(e.msg), false),
            }
        });
    }

    fn lock_vault(self: &Rc<Self>) {
        let loc = self.location();
        if let Ok(v) = registry::vault(&loc.vfs) {
            v.lock();
        }
        crate::viewer::thumbs::clear();
        self.win.toast(t("Vault locked"));
        if let Some(folder) = crypto::folder_of(&loc.vfs) {
            self.navigate(folder.parent(), true);
        }
    }

    // ---------- Menus ----------

    fn sort_menu(self: &Rc<Self>, anchor: &gtk::Button) {
        let s = settings::load();
        let check = |on: bool| if on { "object-select-symbolic" } else { "" };
        let mut items: Vec<Option<MenuItem>> = vec![];
        for (key, label) in [("Name", t("Name")), ("Size", t("Size")), ("Modified", t("Modified")), ("Type", t("Type"))] {
            let k = key.to_string();
            items.push(Some(item(check(s.sort_by == key), label, move || {
                let k = k.clone();
                settings::update(|s| s.sort_by = k);
            })));
        }
        items.push(None);
        items.push(Some(item(check(s.sort_descending), t("Descending"), || {
            settings::update(|s| s.sort_descending = !s.sort_descending);
        })));
        items.push(Some(item(check(s.folders_first), t("Folders first"), || {
            settings::update(|s| s.folders_first = !s.folders_first);
        })));
        popup_menu(anchor, items);
    }

    fn more_menu(self: &Rc<Self>, anchor: &gtk::Button) {
        let s = settings::load();
        let loc = self.location();
        let mut items: Vec<Option<MenuItem>> = vec![];
        let w = self.weak();
        if crate::ui::tabs::tab_count(self) < crate::ui::tabs::MAX_TABS {
            let w = w.clone();
            items.push(Some(item("tab-new-symbolic", t("New tab"), move || {
                if let Some(b) = w.upgrade() {
                    crate::ui::tabs::open_tab(&b, b.location());
                }
            })));
        }
        if crate::ui::tabs::tab_count(self) > 1 {
            let w = w.clone();
            items.push(Some(item("window-close-symbolic", t("Close this tab"), move || {
                if let Some(b) = w.upgrade() {
                    crate::ui::tabs::close_tab(&b);
                }
            })));
        }
        if crate::ui::tabs::wide() {
            items.push(Some(item("filesctrl-split-symbolic", if s.dual_pane { t("Single pane") } else { t("Dual pane") }, || {
                settings::update(|s| s.dual_pane = !s.dual_pane);
            })));
        }
        items.push(Some(item(if s.grid { "view-list-symbolic" } else { "view-grid-symbolic" }, if s.grid { t("List view") } else { t("Grid view") }, || {
            settings::update(|s| s.grid = !s.grid);
        })));
        items.push(Some(item(if s.show_hidden { "view-conceal-symbolic" } else { "view-reveal-symbolic" }, if s.show_hidden { t("Hide hidden files") } else { t("Show hidden files") }, || {
            settings::update(|s| s.show_hidden = !s.show_hidden);
        })));
        let w2 = w.clone();
        items.push(Some(item("edit-select-all-symbolic", t("Select all"), move || {
            if let Some(b) = w2.upgrade() {
                b.select_all();
            }
        })));
        let w2 = w.clone();
        items.push(Some(item("view-refresh-symbolic", t("Refresh"), move || {
            if let Some(b) = w2.upgrade() {
                b.load(false);
            }
        })));
        if loc.is_vault() && vaultpw::has(&loc.vfs) {
            let (w2, id) = (w.clone(), loc.vfs.clone());
            items.push(Some(item("dialog-password-symbolic", t("Forget saved password"), move || {
                let gone = vaultpw::forget(&id).is_ok();
                if let Some(b) = w2.upgrade() {
                    b.win.toast(if gone { t("Saved password forgotten") } else { t("This couldn't be saved. Is this phone's storage full?") });
                }
            })));
        }
        // Bookmarks and shortcuts are plain text: none inside a vault.
        if !loc.is_vault() {
            let marked = bookmarks::contains(&loc);
            let (w2, l2) = (w.clone(), loc.clone());
            items.push(Some(item(if marked { "user-bookmarks-symbolic" } else { "bookmark-new-symbolic" }, if marked { t("Remove bookmark") } else { t("Bookmark this folder") }, move || {
                let Some(b) = w2.upgrade() else { return };
                if let Err(e) = if marked { bookmarks::remove(&l2) } else { bookmarks::add(&b.title_text(), &l2) } {
                    b.win.toast(&e);
                }
            })));
            if shortcuts::can_pin(&loc) {
                let (w2, l2) = (w.clone(), loc.clone());
                items.push(Some(item("go-home-symbolic", t("Add to home screen"), move || {
                    if let Some(b) = w2.upgrade() {
                        let name = bookmarks::all().into_iter().find(|x| x.loc == l2.key()).map(|x| x.name).unwrap_or_else(|| b.title_text());
                        pin_shortcut(&b.win, &name, &l2);
                    }
                })));
            }
        }
        let w2 = w.clone();
        items.push(Some(item("insert-link-symbolic", t("Copy path"), move || {
            if let Some(b) = w2.upgrade() {
                let loc = b.location();
                copy_text(&b.root, &display_path(&loc));
                b.win.toast(t("Path copied"));
            }
        })));
        if let Some(arc) = archive::archive_of(&loc.vfs) {
            let w2 = w.clone();
            items.push(Some(item("filesctrl-unzip-symbolic", t("Extract all"), move || {
                if let Some(b) = w2.upgrade() {
                    let e = FileEntry::new(&arc.vfs, &arc.path, false, 0, 0);
                    dialogs::extract(&b.win, &e, arc.parent());
                }
            })));
        }
        if !loc.is_archive() {
            let (w2, l2) = (w.clone(), loc.clone());
            items.push(Some(item("filesctrl-sync-symbolic", t("Sync to another folder…"), move || {
                if let Some(b) = w2.upgrade() {
                    crate::ui::sync::open(&b.win, l2.clone());
                }
            })));
        }
        let (w2, l2) = (w.clone(), loc.clone());
        items.push(Some(item("filesctrl-pie-symbolic", t("Analyse storage"), move || {
            if let Some(b) = w2.upgrade() {
                crate::ui::analyser::open(&b.win, l2.clone());
            }
        })));
        let w2 = w.clone();
        items.push(Some(item("document-properties-symbolic", t("Folder properties"), move || {
            if let Some(b) = w2.upgrade() {
                let loc = b.location();
                let mut e = FileEntry::new(&loc.vfs, &loc.path, true, 0, 0);
                e.name = b.title_text();
                dialogs::properties(&b.win, e, Rc::new(|| {}));
            }
        })));
        popup_menu(anchor, items);
    }

    fn selection_menu(self: &Rc<Self>, anchor: &gtk::Button) {
        let sel = self.selected();
        let ro = self.read_only();
        let single = if sel.len() == 1 { Some(sel[0].clone()) } else { None };
        let mut items: Vec<Option<MenuItem>> = vec![];
        let w = self.weak();
        let w2 = w.clone();
        items.push(Some(item("edit-select-all-symbolic", t("Select all"), move || {
            if let Some(b) = w2.upgrade() {
                b.select_all();
            }
        })));
        if crate::ui::tabs::dual_on() {
            let other = crate::ui::tabs::other_location(self);
            let writable = other.as_ref().map(|l| !read_only_vfs(&l.vfs, 0)).unwrap_or(false);
            let w2 = w.clone();
            let mut it = item("edit-copy-symbolic", t("Copy to other pane"), move || {
                if let Some(b) = w2.upgrade() {
                    b.to_other_pane(false);
                }
            });
            it.enabled = writable;
            items.push(Some(it));
            if !ro {
                let w2 = w.clone();
                let mut it = item("go-jump-symbolic", t("Move to other pane"), move || {
                    if let Some(b) = w2.upgrade() {
                        b.to_other_pane(true);
                    }
                });
                it.enabled = writable;
                items.push(Some(it));
            }
        }
        if sel.iter().any(|e| !e.is_dir) {
            let (w2, s2) = (w.clone(), sel.clone());
            items.push(Some(item("send-to-symbolic", t("Share"), move || {
                if let Some(b) = w2.upgrade() {
                    actions::share(&b.win, &s2);
                }
            })));
        }
        if let (Some(e), false) = (single.clone(), ro) {
            let w2 = w.clone();
            items.push(Some(item("document-edit-symbolic", t("Rename"), move || {
                if let Some(b) = w2.upgrade() {
                    b.clear_selection();
                    b.rename(&e);
                }
            })));
        }
        let loc = self.location();
        if sel.len() > 1 && !ro && sel.iter().all(|e| e.parent_location() == loc) {
            let w2 = w.clone();
            items.push(Some(item("document-edit-symbolic", t("Rename all…"), move || {
                if let Some(b) = w2.upgrade() {
                    let sel = b.selected();
                    let order: Vec<String> = b.visible.borrow().iter().map(|e| e.path.clone()).collect();
                    let mut sorted = sel.clone();
                    sorted.sort_by_key(|e| order.iter().position(|p| *p == e.path).unwrap_or(usize::MAX));
                    let chosen: HashSet<String> = sel.iter().map(|e| e.name.clone()).collect();
                    let taken: HashSet<String> = b.entries.borrow().iter().map(|e| e.name.clone()).filter(|n| !chosen.contains(n)).collect();
                    let b2 = b.clone();
                    crate::ui::batch::open(&b.win, sorted, taken, Rc::new(move || b2.clear_selection()));
                }
            })));
        }
        if !ro {
            let (w2, s2) = (w.clone(), sel.clone());
            items.push(Some(item("filesctrl-zip-symbolic", t("Compress"), move || {
                if let Some(b) = w2.upgrade() {
                    b.compress(s2.clone());
                }
            })));
        }
        if let Some(e) = single.clone().filter(|e| mime::can_browse_as_archive(e) && !ro) {
            let w2 = w.clone();
            items.push(Some(item("filesctrl-unzip-symbolic", t("Extract here"), move || {
                if let Some(b) = w2.upgrade() {
                    b.clear_selection();
                    dialogs::extract(&b.win, &e, b.location());
                }
            })));
        }
        if let Some(e) = single.clone().filter(|e| !e.is_dir) {
            let w2 = w.clone();
            items.push(Some(item("document-open-symbolic", t("Open with"), move || {
                if let Some(b) = w2.upgrade() {
                    actions::open_external(&b.win, &e, true, false);
                }
            })));
        }
        let (w2, s2) = (w.clone(), sel.clone());
        items.push(Some(item("insert-link-symbolic", t("Copy path"), move || {
            if let Some(b) = w2.upgrade() {
                let text = s2.iter().map(|e| display_path(&e.location())).collect::<Vec<_>>().join("\n");
                copy_text(&b.root, &text);
                b.win.toast(&if s2.len() == 1 { t("Path copied").to_string() } else { f("{n} paths copied", &[("n", &s2.len())]) });
            }
        })));
        if let Some(e) = single.clone().filter(|e| !e.is_dir) {
            let w2 = w.clone();
            items.push(Some(item("tag-symbolic", t("Checksums"), move || {
                if let Some(b) = w2.upgrade() {
                    crate::ui::checksum::open(&b.win, &e);
                }
            })));
        }
        if let Some(e) = single {
            let w2 = w.clone();
            items.push(Some(item("document-properties-symbolic", t("Properties"), move || {
                if let Some(b) = w2.upgrade() {
                    let b2 = b.clone();
                    dialogs::properties(&b.win, e.clone(), Rc::new(move || b2.load(true)));
                }
            })));
        }
        popup_menu(anchor, items);
    }

    fn item_menu(self: &Rc<Self>, anchor: &impl IsA<gtk::Widget>, e: &FileEntry, in_search: bool) {
        let ro = read_only_vfs(&e.vfs, 0);
        let in_vault = e.vfs.starts_with(crypto::PREFIX);
        let w = self.weak();
        let mut items: Vec<Option<MenuItem>> = vec![];
        macro_rules! act {
            ($icon:expr, $label:expr, |$b:ident, $e:ident| $body:expr) => {{
                let (w2, e2) = (w.clone(), e.clone());
                items.push(Some(item($icon, $label, move || {
                    if let Some($b) = w2.upgrade() {
                        let $e = e2.clone();
                        $body;
                    }
                })));
            }};
        }
        if in_search {
            act!("folder-open-symbolic", t("Show in folder"), |b, e| b.show_in_folder(&e));
        }
        if !e.is_dir {
            act!("document-open-symbolic", t("Open with"), |b, e| actions::open_external(&b.win, &e, true, false));
            if !ro && !in_vault {
                act!("document-edit-symbolic", t("Edit with"), |b, e| actions::open_external(&b.win, &e, true, true));
            }
            if e.size < MAX_EDIT_BYTES {
                act!("text-x-generic-symbolic", t("Edit as text"), |b, e| crate::viewer::editor::open(&b.win, &e));
            }
            if mime::is_pdf(e) {
                act!("x-office-document-symbolic", t("View in FilesCtrl"), |b, e| crate::viewer::pdf::open(&b.win, &e));
            }
            if mime::is_audio(e) {
                act!("audio-x-generic-symbolic", t("Play in FilesCtrl"), |b, e| crate::viewer::audio::open(&b.win, &e));
            }
            act!("filesctrl-code-symbolic", t("View as hex"), |b, e| crate::viewer::hex::open(&b.win, &e));
            act!("send-to-symbolic", t("Share"), |b, e| actions::share(&b.win, &[e]));
        }
        act!("edit-copy-symbolic", t("Copy"), |_b, e| set_clipboard(vec![e], false));
        if !ro {
            act!("edit-cut-symbolic", t("Cut"), |_b, e| set_clipboard(vec![e], true));
            act!("document-edit-symbolic", t("Rename"), |b, e| b.rename(&e));
            {
                let (w2, e2) = (w.clone(), e.clone());
                items.push(Some(danger_item("user-trash-symbolic", t("Delete"), move || {
                    if let Some(b) = w2.upgrade() {
                        actions::delete(&b.win, vec![e2.clone()], Rc::new(|| {}));
                    }
                })));
            }
            act!("filesctrl-zip-symbolic", t("Compress"), |b, e| b.compress(vec![e]));
            if mime::can_browse_as_archive(e) {
                act!("filesctrl-unzip-symbolic", t("Extract here"), |b, e| dialogs::extract(&b.win, &e, e.parent_location()));
            }
        }
        if mime::can_browse_as_archive(e) && !mime::is_archive(e) {
            act!("package-x-generic-symbolic", t("Browse contents"), |b, e| b.open_archive(&e));
        }
        if e.is_dir && !e.vfs.starts_with(archive::PREFIX) {
            act!("tab-new-symbolic", t("Open in new tab"), |b, e| crate::ui::tabs::open_tab(&b, e.location()));
            if crate::ui::tabs::dual_on() {
                act!("filesctrl-split-symbolic", t("Open in other pane"), |b, e| crate::ui::tabs::open_in_other_pane(&b, e.location()));
            }
        }
        if e.is_dir && !in_vault {
            let marked = bookmarks::contains(&e.location());
            act!(if marked { "user-bookmarks-symbolic" } else { "bookmark-new-symbolic" }, if marked { t("Remove bookmark") } else { t("Bookmark") }, |b, e| {
                if let Err(err) = if bookmarks::contains(&e.location()) { bookmarks::remove(&e.location()) } else { bookmarks::add(&e.name, &e.location()) } {
                    b.win.toast(&err);
                }
            });
            if shortcuts::can_pin(&e.location()) {
                act!("go-home-symbolic", t("Add to home screen"), |b, e| pin_shortcut(&b.win, &e.name, &e.location()));
            }
        }
        if !e.is_dir {
            act!("tag-symbolic", t("Checksums"), |b, e| crate::ui::checksum::open(&b.win, &e));
        }
        act!("insert-link-symbolic", t("Copy path"), |b, e| {
            copy_text(&b.root, &display_path(&e.location()));
            b.win.toast(t("Path copied"));
        });
        act!("document-properties-symbolic", t("Properties"), |b, e| {
            let b2 = b.clone();
            dialogs::properties(&b.win, e, Rc::new(move || b2.load(true)));
        });
        popup_menu(anchor, items);
    }

    // ---------- Actions ----------

    fn copy_selection(self: &Rc<Self>, cut: bool) {
        let sel = self.selected();
        set_clipboard(sel, cut);
        self.clear_selection();
    }

    fn new_item(self: &Rc<Self>, folder: bool) {
        let w = self.weak();
        name_dialog(self.win.widget(), if folder { t("New folder") } else { t("New file") }, "", t("Create"), move |name| {
            let Some(b) = w.upgrade() else { return };
            let loc = b.location();
            let w2 = b.weak();
            rt::spawn_local(async move {
                let n2 = name.clone();
                let r = rt::thread(move || -> Result<(), FsError> {
                    let v = registry::get(&loc.vfs)?;
                    let p = paths::join(&loc.path, &n2);
                    if folder { v.mkdir(&p) } else { v.create_file(&p) }
                })
                .await;
                let Some(b) = w2.upgrade() else { return };
                match r {
                    Ok(()) => b.load(true),
                    Err(e) => info(b.win.widget(), &f("Couldn't create {name}", &[("name", &name)]), &e.msg),
                }
            });
        });
    }

    fn rename(self: &Rc<Self>, e: &FileEntry) {
        let w = self.weak();
        let e = e.clone();
        let initial = e.name.clone();
        name_dialog(self.win.widget(), t("Rename"), &initial, t("Rename"), move |name| {
            if name == e.name {
                return;
            }
            let Some(b) = w.upgrade() else { return };
            let e2 = e.clone();
            let w2 = b.weak();
            rt::spawn_local(async move {
                let r = rt::thread(move || -> Result<(), FsError> {
                    let v = registry::get(&e2.vfs)?;
                    v.rename(&e2.path, &paths::join(&paths::parent(&e2.path), &name))
                })
                .await;
                let Some(b) = w2.upgrade() else { return };
                match r {
                    Ok(()) => b.load(true),
                    Err(err) => info(b.win.widget(), t("Couldn't rename"), &err.msg),
                }
            });
        });
    }

    fn compress(self: &Rc<Self>, items: Vec<FileEntry>) {
        let name = if items.len() == 1 {
            let n = &items[0].name;
            match n.rfind('.') {
                Some(i) if i > 0 && !items[0].is_dir => n[..i].to_string(),
                _ => n.clone(),
            }
        } else {
            self.title_text()
        };
        let dest = self.location();
        let w = self.weak();
        dialogs::compress(&self.win, &name, Rc::new(move |name: String, format, password: Option<String>| {
            if let Some(b) = w.upgrade() {
                b.clear_selection();
                crate::ops::compress(items.clone(), dest.clone(), name, format, password);
            }
        }));
    }

    /// Pastes (or moves) [items] into [dest], asking first when names are taken.
    pub fn paste_into(self: &Rc<Self>, items: Vec<FileEntry>, dest: Location, mv: bool, from_clipboard: bool) {
        if items.is_empty() {
            return;
        }
        let w = self.weak();
        rt::spawn_local(async move {
            let (i2, d2) = (items.clone(), dest.clone());
            let clashes = rt::thread(move || -> Vec<String> {
                let Ok(dst) = registry::get(&d2.vfs) else { return vec![] };
                i2.iter().filter(|e| e.parent_location() != d2 && dst.exists(&paths::join(&d2.path, &e.name))).map(|e| e.name.clone()).collect()
            })
            .await;
            let Some(b) = w.upgrade() else { return };
            if clashes.is_empty() {
                crate::ops::paste(items, dest, mv, crate::ops::Conflict::KeepBoth);
                if from_clipboard {
                    set_clipboard(vec![], false);
                }
            } else {
                dialogs::conflicts(&b.win, &clashes, Rc::new(move |choice| {
                    crate::ops::paste(items.clone(), dest.clone(), mv, choice);
                    if from_clipboard {
                        set_clipboard(vec![], false);
                    }
                }));
            }
        });
    }

    fn to_other_pane(self: &Rc<Self>, mv: bool) {
        let Some(dest) = crate::ui::tabs::other_location(self) else { return };
        let sel = self.selected();
        self.clear_selection();
        self.paste_into(sel, dest, mv, false);
    }

    /// Search results: "Show in folder" opens the item's folder with it highlighted.
    pub fn show_in_folder(self: &Rc<Self>, e: &FileEntry) {
        self.show_items(e.parent_location(), vec![e.path.clone()]);
    }

    pub fn show_items(self: &Rc<Self>, folder: Location, items: Vec<String>) {
        self.navigate(folder, true);
        self.highlight.replace(items);
    }
}

fn subtitle_for(e: &FileEntry) -> String {
    let date = util::short_date(e.modified);
    if e.is_dir {
        date
    } else {
        [util::size(e.size), date].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(t(" · "))
    }
}

/// Whether [e] gets a picture thumbnail.
pub fn has_thumbnail(e: &FileEntry) -> bool {
    if e.vfs.starts_with(archive::PREFIX) || e.vfs.starts_with(crypto::PREFIX) {
        return false;
    }
    let k = mime::kind(e);
    if k != mime::Kind::Image && k != mime::Kind::Video {
        return false;
    }
    if e.vfs == local::ID {
        return true;
    }
    settings::load().network_thumbnails && k == mime::Kind::Image && e.size > 0 && e.size <= 25 * 1024 * 1024
}

/// Archives, read-only servers, and vaults inside either.
pub fn read_only_vfs(id: &str, depth: u32) -> bool {
    if id.starts_with(archive::PREFIX) {
        return true;
    }
    if let Some(s) = id.strip_prefix(registry::NET) {
        return crate::data::servers::get_plain(s).map(|x| x.read_only).unwrap_or(false);
    }
    if id.starts_with(crypto::PREFIX) && depth < 8 {
        return crypto::folder_of(id).map(|l| read_only_vfs(&l.vfs, depth + 1)).unwrap_or(true);
    }
    false
}

/// The breadcrumb trail: inside an archive or vault, the folders it's in come first.
pub fn crumbs_for(loc: &Location, depth: u32) -> Vec<(String, Location)> {
    let Ok((root, label)) = registry::root_of(loc) else { return vec![] };
    let mut out = vec![];
    if depth < 8 {
        if let Some(arc) = archive::archive_of(&loc.vfs) {
            out.extend(crumbs_for(&arc.parent(), depth + 1));
        }
        if let Some(fo) = crypto::folder_of(&loc.vfs) {
            out.extend(crumbs_for(&fo.parent(), depth + 1));
        }
    }
    out.push((label, Location::new(loc.vfs.clone(), root.clone())));
    let rest = loc.path.strip_prefix(&root).unwrap_or(&loc.path).trim_matches('/').to_string();
    if !rest.is_empty() {
        let mut p = root.clone();
        for part in rest.split('/') {
            p = paths::join(&p, part);
            out.push((part.to_string(), Location::new(loc.vfs.clone(), p.clone())));
        }
    }
    out
}

/// A path to show and copy: a file path on this phone, a URL on a server, the archive or vault
/// path followed by the path inside.
pub fn display_path(loc: &Location) -> String {
    if loc.is_local() {
        return loc.path.clone();
    }
    if let Some(id) = loc.server_id() {
        if let Some(s) = crate::data::servers::get_plain(id) {
            return s.url(&loc.path);
        }
    }
    if let Some(a) = archive::archive_of(&loc.vfs) {
        return format!("{}/{}", display_path(&a), loc.path.trim_start_matches('/')).trim_end_matches('/').to_string();
    }
    if let Some(v) = crypto::folder_of(&loc.vfs) {
        return format!("{}/{}", display_path(&v), loc.path.trim_start_matches('/')).trim_end_matches('/').to_string();
    }
    if let Some(uri) = loc.vfs.strip_prefix(registry::GIO) {
        return format!("{}{}", uri.trim_end_matches('/'), loc.path);
    }
    loc.path.clone()
}

pub fn pin_shortcut(win: &Window, name: &str, loc: &Location) {
    if shortcuts::pin(name, loc) {
        win.toast(&f("Asked your launcher to add {name}", &[("name", &name)]));
    } else {
        win.toast(t("Your launcher doesn't accept shortcuts from apps"));
    }
}

fn ink_button(icon_name: &str, tooltip: &str, on: impl Fn() + 'static) -> gtk::Button {
    let b = gtk::Button::builder().icon_name(icon_name).tooltip_text(tooltip).css_classes(["flat", "ink-button"]).valign(gtk::Align::Center).build();
    b.update_property(&[gtk::accessible::Property::Label(tooltip)]);
    b.connect_clicked(move |_| on());
    b
}

fn small_button(icon_name: &str, tooltip: &str, on: impl Fn() + 'static) -> gtk::Button {
    let b = gtk::Button::builder().icon_name(icon_name).tooltip_text(tooltip).css_classes(["flat", "bar-button"]).valign(gtk::Align::Center).build();
    b.update_property(&[gtk::accessible::Property::Label(tooltip)]);
    b.connect_clicked(move |_| on());
    b
}

fn dial_item(text: &str, icon_name: &str, on: impl Fn() + 'static) -> gtk::Box {
    let r = hbox(12);
    r.set_halign(gtk::Align::End);
    r.append(&gtk::Label::builder().label(text).css_classes(["dial-label"]).valign(gtk::Align::Center).build());
    let b = gtk::Button::builder().icon_name(icon_name).tooltip_text(text).css_classes(["dial-button"]).build();
    b.connect_clicked(move |_| on());
    r.append(&b);
    r
}

impl Browser {
    /// Test runs only (FILESCTRL_PAGE): selections, menus and dialogs a tap would open.
    pub fn test_hook(self: &Rc<Self>, kind: &str, arg: &str) {
        let names: Vec<String> = arg.split(',').filter(|s| !s.is_empty()).map(String::from).collect();
        let pick = |b: &Rc<Self>| -> Vec<FileEntry> { b.visible.borrow().iter().filter(|e| names.contains(&e.name)).cloned().collect() };
        match kind {
            "select" => {
                for e in pick(self) {
                    self.selection.borrow_mut().insert(e.path.clone());
                }
                self.selection_changed();
            }
            "menu" => match arg {
                "sort" => {
                    if let Some(b) = self.actions_box.last_child().and_then(|c| c.prev_sibling()).and_downcast::<gtk::Button>() {
                        self.sort_menu(&b);
                    }
                }
                "more" => {
                    if let Some(b) = self.actions_box.last_child().and_downcast::<gtk::Button>() {
                        self.more_menu(&b);
                    }
                }
                "select" => {
                    if let Some(b) = self.sel_box.last_child().and_downcast::<gtk::Button>() {
                        self.selection_menu(&b);
                    }
                }
                a if a.starts_with("item=") => {
                    let n = &a[5..];
                    if let Some(e) = self.visible.borrow().iter().find(|e| e.name == n).cloned() {
                        let anchor = self.title.clone();
                        self.item_menu(&anchor, &e, false);
                    }
                }
                _ => {}
            },
            "compress" => {
                let items = pick(self);
                self.compress(items);
            }
            "batch" => {
                let items = pick(self);
                let taken = HashSet::new();
                crate::ui::batch::open(&self.win, items, taken, Rc::new(|| {}));
            }
            "search" => {
                self.open_search();
                self.search_entry.set_text(arg);
            }
            "deep" => {
                self.open_search();
                self.search_entry.set_text(arg);
                self.deep_search(arg);
            }
            "new" => self.new_item(arg == "folder"),
            "rename" => {
                if let Some(e) = pick(self).first() {
                    self.rename(e);
                }
            }
            "copy" | "cut" => set_clipboard(pick(self), kind == "cut"),
            "tab" => crate::ui::tabs::open_tab(self, self.location()),
            "open" => {
                if let Some(e) = pick(self).first() {
                    self.open_entry(e);
                }
            }
            "unlockvault" => {
                let id = crypto::id_for(&self.location());
                self.unlock_vault(&id, arg.to_string(), false, false);
            }
            "extract" => {
                if let Some(e) = pick(self).first() {
                    dialogs::extract(&self.win, e, self.location());
                }
            }
            "zip" => {
                let items = pick(self);
                crate::ops::compress(items, self.location(), "test.7z".into(), archive::Format::SevenZ, Some("pw".into()));
            }
            "paste" => {
                let (items, cut) = clipboard();
                self.paste_into(items, self.location(), cut, true);
            }
            _ => {}
        }
    }
}
