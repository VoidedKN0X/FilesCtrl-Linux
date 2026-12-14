// SPDX-License-Identifier: GPL-3.0-only
//! The storage analyser (AnalyserScreen.kt): adds up everything under a folder, on the phone or a
//! server, and shows where the space goes, biggest first: by sub-folder (tap one to look inside),
//! the largest files, and by file type. Only folder listings are read; folder links aren't
//! followed; nothing is changed here.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use adw::prelude::*;
use gtk::glib;

use crate::fs::{FsError, Location, Space, Vfs, paths, registry};
use crate::i18n::{f, plural, t};
use crate::ops::plan::{ScanNode, ScanTotals, keep_biggest, sort_tree};
use crate::rt;
use crate::ui::util;
use crate::ui::widgets::*;
use crate::ui::window::Window;

#[derive(Clone, Copy, PartialEq)]
enum View {
    Folders,
    Largest,
    Types,
}

struct Scan {
    root: ScanNode,
    totals: ScanTotals,
    space: Option<Space>,
}

fn walk(v: &dyn Vfs, n: &mut ScanNode, top: bool, t: &mut ScanTotals, cancel: &AtomicBool, folders: &AtomicU64, bytes: &AtomicU64) -> Result<(), FsError> {
    if cancel.load(Ordering::SeqCst) {
        return Err(FsError::cancelled());
    }
    let list = match v.list(&n.path) {
        Ok(l) => l,
        Err(e) if top => return Err(e),
        Err(_) => {
            n.unreadable += 1;
            return Ok(());
        }
    };
    let mut files = vec![];
    for e in list {
        if e.is_dir {
            if e.is_link || !paths::is_safe_name(&e.name) {
                continue;
            }
            let mut child = ScanNode { name: e.name.clone(), path: e.path.clone(), is_dir: true, ..Default::default() };
            walk(v, &mut child, false, t, cancel, folders, bytes)?;
            n.size += child.size;
            n.files += child.files;
            n.unreadable += child.unreadable;
            n.children.push(child);
        } else {
            let fnode = ScanNode { name: e.name.clone(), path: e.path.clone(), is_dir: false, size: e.size, files: 1, ..Default::default() };
            t.add_file(&fnode, &e.ext());
            n.size += fnode.size;
            n.files += 1;
            bytes.fetch_add(fnode.size, Ordering::Relaxed);
            files.push(fnode);
        }
    }
    keep_biggest(n, files);
    folders.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

struct St {
    win: Window,
    loc: Location,
    scan: RefCell<Option<Rc<Scan>>>,
    /// Folders looked into, as index paths from the root.
    stack: RefCell<Vec<Vec<usize>>>,
    view: Cell<View>,
    body: gtk::Box,
    sub: gtk::Label,
}

pub fn open(win: &Window, loc: Location) {
    let body = column();
    let sub = gtk::Label::builder().css_classes(["mono", "dim-label", "caption"]).ellipsize(gtk::pango::EllipsizeMode::Start).build();
    let title_box = vbox(0);
    title_box.append(&gtk::Label::builder().label(t("Analyse storage")).css_classes(["title"]).build());
    title_box.append(&sub);
    let hb = adw::HeaderBar::new();
    hb.set_title_widget(Some(&title_box));
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&hb);
    tv.set_content(Some(&scrolled(&body)));
    let page = adw::NavigationPage::builder().title(t("Analyse storage")).tag("analyser").child(&tv).build();
    let st = Rc::new(St { win: win.clone(), loc: loc.clone(), scan: RefCell::new(None), stack: RefCell::new(vec![vec![]]), view: Cell::new(View::Folders), body: body.clone(), sub: sub.clone() });
    sub.set_label(&crate::ui::browser::display_path(&loc));
    // Back inside the scan before leaving the page.
    let back = gtk::Button::builder().icon_name("go-previous-symbolic").tooltip_text(t("Back")).css_classes(["flat"]).build();
    let st2 = st.clone();
    let pg = page.clone();
    back.connect_clicked(move |_| {
        if st2.stack.borrow().len() > 1 {
            st2.stack.borrow_mut().pop();
            render(&st2);
        } else {
            st2.win.nav().pop();
        }
        let _ = &pg;
    });
    hb.set_show_back_button(false);
    hb.pack_start(&back);
    // Scanning.
    let scanning = vbox(6);
    scanning.append(&label(t("Adding up everything in this folder…"), &[]));
    let prog = label(&plural(0, "{n} folder, {size} so far", "{n} folders, {size} so far", &[("size", &util::size(0))]), &["mono", "dim-label"]);
    scanning.append(&prog);
    let pb = gtk::ProgressBar::new();
    scanning.append(&pb);
    body.append(&scanning);
    let cancel = Arc::new(AtomicBool::new(false));
    let folders = Arc::new(AtomicU64::new(0));
    let bytes = Arc::new(AtomicU64::new(0));
    let running = Rc::new(Cell::new(true));
    {
        let (r, fo, by) = (running.clone(), folders.clone(), bytes.clone());
        glib::timeout_add_local(std::time::Duration::from_millis(150), move || {
            if !r.get() {
                return glib::ControlFlow::Break;
            }
            pb.pulse();
            let n = fo.load(Ordering::Relaxed) as i64;
            prog.set_label(&plural(n, "{n} folder, {size} so far", "{n} folders, {size} so far", &[("size", &util::size(by.load(Ordering::Relaxed)))]));
            glib::ControlFlow::Continue
        });
    }
    let c2 = cancel.clone();
    page.connect_hidden(move |p| {
        // Gone from the stack (not just covered): stop scanning.
        if p.parent().is_none() {
            c2.store(true, Ordering::SeqCst);
        }
    });
    let c3 = cancel.clone();
    page.connect_unrealize(move |_| c3.store(true, Ordering::SeqCst));
    let st3 = st.clone();
    rt::spawn_local(async move {
        let (l2, c, fo, by) = (loc.clone(), cancel.clone(), folders.clone(), bytes.clone());
        let r = rt::thread(move || -> Result<Scan, FsError> {
            let v = registry::get(&l2.vfs)?;
            let space = v.space(&l2.path);
            let mut totals = ScanTotals::new(50);
            let mut root = ScanNode { name: paths::name(&l2.path), path: l2.path.clone(), is_dir: true, ..Default::default() };
            walk(&*v, &mut root, true, &mut totals, &c, &fo, &by)?;
            sort_tree(&mut root);
            Ok(Scan { root, totals, space })
        })
        .await;
        running.set(false);
        if cancel.load(Ordering::SeqCst) {
            return;
        }
        match r {
            Ok(s) => {
                st3.scan.replace(Some(Rc::new(s)));
                render(&st3);
            }
            Err(e) => {
                clear(&st3.body);
                st3.body.append(&label(&f("Couldn't read this folder: {error}", &[("error", &e.msg)]), &["error"]));
            }
        }
    });
    win.push(&page);
}

fn node<'a>(root: &'a ScanNode, path: &[usize]) -> &'a ScanNode {
    let mut n = root;
    for i in path {
        n = &n.children[*i];
    }
    n
}

fn show_in_folder(st: &St, path: &str, is_dir: bool) {
    let folder = if is_dir { Location::new(st.loc.vfs.clone(), path) } else { Location::new(st.loc.vfs.clone(), paths::parent(path)) };
    st.win.nav().pop_to_tag("home");
    if is_dir {
        crate::ui::tabs::open_location(folder);
    } else {
        crate::ui::tabs::show_items(folder, vec![path.to_string()]);
    }
    st.win.select_tab("files");
}

fn render(st: &Rc<St>) {
    let Some(scan) = st.scan.borrow().clone() else { return };
    let body = &st.body;
    clear(body);
    let path = st.stack.borrow().last().cloned().unwrap_or_default();
    let cur = node(&scan.root, &path);
    st.sub.set_label(&crate::ui::browser::display_path(&Location::new(st.loc.vfs.clone(), cur.path.clone())));
    let head = vbox(2);
    head.append(&gtk::Label::builder().label(util::size(cur.size)).xalign(0.0).css_classes(["page-title"]).build());
    let mut meta = plural(cur.files as i64, "{n} file", "{n} files", &[]);
    if let Some(sp) = scan.space.filter(|s| s.total > 0 && path.is_empty()) {
        meta.push_str(t(" · "));
        meta.push_str(&f("{free} free of {total}", &[("free", &util::size(sp.free)), ("total", &util::size(sp.total))]));
    }
    head.append(&label(&meta, &["mono", "dim-label"]));
    if cur.unreadable > 0 {
        head.append(&label(&plural(cur.unreadable as i64, "{n} folder couldn't be read and isn't counted", "{n} folders couldn't be read and aren't counted", &[]), &["error", "caption"]));
    }
    body.append(&head);
    // The three views.
    let seg = hbox(6);
    seg.set_homogeneous(true);
    let views = [(View::Folders, t("FOLDERS")), (View::Largest, t("LARGEST FILES")), (View::Types, t("FILE TYPES"))];
    for (v, l) in views {
        let b = gtk::ToggleButton::builder().label(l).css_classes(["chip-toggle"]).active(st.view.get() == v).build();
        let st2 = st.clone();
        b.connect_clicked(move |_| {
            st2.view.set(v);
            render(&st2);
        });
        seg.append(&b);
    }
    body.append(&gtk::ScrolledWindow::builder().vscrollbar_policy(gtk::PolicyType::Never).hscrollbar_policy(gtk::PolicyType::External).child(&seg).build());
    let list = vbox(0);
    list.add_css_class("bar-list");
    match st.view.get() {
        View::Folders => {
            for (i, n) in cur.children.iter().enumerate() {
                let sub = n.is_dir.then(|| plural(n.files as i64, "{n} file", "{n} files", &[]));
                let r = bar_row(if n.is_dir { "folder-symbolic" } else { "text-x-generic-symbolic" }, &n.name, n.size, sub.as_deref(), cur.size);
                let (st2, p2, isdir, has, np) = (st.clone(), path.clone(), n.is_dir, !n.children.is_empty() || n.other_files > 0, n.path.clone());
                let tap = gtk::GestureClick::new();
                let np2 = np.clone();
                tap.connect_released(move |_, _, _, _| {
                    if isdir && has {
                        let mut p = p2.clone();
                        p.push(i);
                        st2.stack.borrow_mut().push(p);
                        render(&st2);
                    } else {
                        show_in_folder(&st2, &np2, isdir);
                    }
                });
                r.add_controller(tap);
                let lp = gtk::GestureLongPress::new();
                let st3 = st.clone();
                lp.connect_pressed(move |g, _, _| {
                    g.set_state(gtk::EventSequenceState::Claimed);
                    show_in_folder(&st3, &np, isdir);
                });
                r.add_controller(lp);
                list.append(&r);
            }
            if cur.other_files > 0 {
                list.append(&bar_row("text-x-generic-symbolic", &plural(cur.other_files as i64, "{n} smaller file", "{n} smaller files", &[]), cur.other_bytes, None, cur.size));
            }
            if cur.children.is_empty() && cur.other_files == 0 {
                list.append(&label(t("Nothing in here"), &["dim-label"]));
            }
        }
        View::Largest => {
            for n in scan.totals.largest().iter().filter(|n| paths::is_within(&n.path, &cur.path)) {
                let r = bar_row("text-x-generic-symbolic", &n.name, n.size, Some(&paths::parent(&n.path)), scan.root.size);
                let (st2, np) = (st.clone(), n.path.clone());
                let tap = gtk::GestureClick::new();
                tap.connect_released(move |_, _, _, _| show_in_folder(&st2, &np, false));
                r.add_controller(tap);
                list.append(&r);
            }
        }
        View::Types => {
            for (ext, b, count) in scan.totals.types() {
                let name = if ext == "—" { t("No extension").to_string() } else { format!(".{ext}") };
                list.append(&bar_row("text-x-generic-symbolic", &name, b, Some(&plural(count as i64, "{n} file", "{n} files", &[])), scan.root.size));
            }
        }
    }
    body.append(&list);
    body.append(&label(if st.view.get() == View::Folders { t("Tap a folder to look inside, or a file to show it in its folder. Long-press a folder to open it. Folder links aren't followed; nothing is changed here.") } else { t("Tap a file to show it in its folder. Percentages are of everything that was added up.") }, &["dim-label", "caption"]));
}

fn bar_row(icon_name: &str, name: &str, bytes: u64, sub: Option<&str>, total: u64) -> gtk::Box {
    let frac = if total > 0 { (bytes as f64 / total as f64).clamp(0.0, 1.0) } else { 0.0 };
    let r = vbox(6);
    r.add_css_class("bar-row");
    let top = hbox(10);
    top.append(&icon(icon_name, 20, &["dim-label"]));
    let texts = vbox(0);
    texts.set_hexpand(true);
    texts.append(&gtk::Label::builder().label(name).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::Middle).build());
    if let Some(s) = sub {
        texts.append(&gtk::Label::builder().label(s).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::Start).css_classes(["mono", "dim-label", "caption"]).build());
    }
    top.append(&texts);
    let nums = vbox(0);
    nums.append(&gtk::Label::builder().label(util::size(bytes)).xalign(1.0).css_classes(["mono"]).build());
    nums.append(&gtk::Label::builder().label(format!("{:.1}%", frac * 100.0)).xalign(1.0).css_classes(["mono", "dim-label"]).build());
    top.append(&nums);
    r.append(&top);
    r.append(&progress_line(frac));
    r
}
