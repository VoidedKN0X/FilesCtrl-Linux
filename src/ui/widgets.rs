// SPDX-License-Identifier: GPL-3.0-only
//! The Ctrl building blocks (Ctrl.kt, Ui.kt): grouped rows, switches, choices, cards, chips,
//! dialogs and bottom sheets, on libadwaita.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use crate::i18n::t;

pub fn label(text: &str, classes: &[&str]) -> gtk::Label {
    let l = gtk::Label::builder().label(text).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).xalign(0.0).build();
    for c in classes {
        l.add_css_class(c);
    }
    l
}

pub fn vbox(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Vertical, spacing)
}

pub fn hbox(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Horizontal, spacing)
}

/// A page's scrolling column, clamped to a readable width, with room for the tab bar.
pub fn scrolled(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    let clamp = adw::Clamp::builder().maximum_size(640).child(child).build();
    gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).child(&clamp).build()
}

pub fn column() -> gtk::Box {
    let b = vbox(12);
    // Android's 20 gutter on both sides.
    b.set_margin_start(20);
    b.set_margin_end(20);
    b.set_margin_top(8);
    b.set_margin_bottom(24);
    b
}

pub fn clear(b: &gtk::Box) {
    while let Some(c) = b.first_child() {
        b.remove(&c);
        // Rebuilt content goes for good once it isn't put back (its closures hold it, release.rs).
        crate::ui::release::removed(&c);
    }
}

pub fn group(title: Option<&str>, footer: Option<&str>) -> adw::PreferencesGroup {
    let g = adw::PreferencesGroup::new();
    if let Some(t) = title {
        // CtrlSectionLabel: mono, upper case, in the muted tone.
        g.set_title(&glib::markup_escape_text(&t.to_uppercase()));
        wrap_title(g.upcast_ref());
    }
    g.add_css_class("ctrl-group");
    if let Some(f) = footer {
        let l = label(f, &["dim-label", "caption"]);
        l.set_margin_top(8);
        l.set_margin_start(6);
        l.set_margin_end(6);
        g.add(&l);
    }
    g
}

/// A row's icon in its small rounded tile (GroupRow: 36dp, 12dp corners, the raised tone).
pub fn row_tile(name: &str) -> gtk::Image {
    let i = gtk::Image::from_icon_name(name);
    i.add_css_class("row-tile");
    i.set_valign(gtk::Align::Center);
    i
}

fn row_icon(row: &adw::ActionRow, name: Option<&str>, class: Option<&str>) {
    if let Some(n) = name {
        let i = row_tile(n);
        if let Some(c) = class {
            i.add_css_class(c);
        }
        row.add_prefix(&i);
    }
}

/// A row: title, subtitle, optional icon; [on] makes it tappable (with a chevron when [chevron]).
pub fn row(title: &str, subtitle: Option<&str>, icon_name: Option<&str>) -> adw::ActionRow {
    let r = adw::ActionRow::builder().title(glib::markup_escape_text(title)).use_markup(true).build();
    r.set_title_lines(0);
    if let Some(s) = subtitle.filter(|s| !s.is_empty()) {
        r.set_subtitle(&glib::markup_escape_text(s));
        r.set_subtitle_lines(0);
    }
    row_icon(&r, icon_name, None);
    r
}

pub fn nav_row(title: &str, subtitle: Option<&str>, icon_name: Option<&str>, on: impl Fn() + 'static) -> adw::ActionRow {
    let r = row(title, subtitle, icon_name);
    r.set_activatable(true);
    r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    r.connect_activated(move |_| on());
    r
}

pub fn action_row(title: &str, subtitle: Option<&str>, icon_name: Option<&str>, on: impl Fn() + 'static) -> adw::ActionRow {
    let r = row(title, subtitle, icon_name);
    r.set_activatable(true);
    r.connect_activated(move |_| on());
    r
}

/// A switch row that only calls [on] when the user flips it (not when set from code).
pub fn switch_row(title: &str, subtitle: Option<&str>, icon_name: Option<&str>, active: bool, on: impl Fn(bool) + 'static) -> adw::SwitchRow {
    let r = adw::SwitchRow::builder().title(glib::markup_escape_text(title)).active(active).build();
    r.set_title_lines(0);
    if let Some(s) = subtitle.filter(|s| !s.is_empty()) {
        r.set_subtitle(&glib::markup_escape_text(s));
        r.set_subtitle_lines(0);
    }
    if let Some(n) = icon_name {
        r.add_prefix(&row_tile(n));
    }
    r.connect_active_notify(move |r| {
        if r.widget_name() != "quiet" {
            // A light tick when flipped, like the system switches (islandToggle).
            crate::app::haptic(if r.is_active() { crate::haptic::ON } else { crate::haptic::OFF });
            on(r.is_active());
        }
    });
    r
}

/// Up to three lines at large text, two else, then "…". A word that alone is wider than the room gets smaller letters first,
/// and breaks only when they'd be too small.
fn fit_title(l: &gtk::Label, room: i32) {
    use gtk::pango::{AttrFloat, AttrList, EllipsizeMode, WrapMode};
    l.set_attributes(None);
    if room <= 0 {
        return;
    }
    l.set_lines(if gtk::Settings::default().is_some_and(|s| s.gtk_xft_dpi() > 98304) { 3 } else { 2 });
    l.set_ellipsize(EllipsizeMode::None);
    l.set_wrap_mode(WrapMode::Word);
    let mut scale = 1.0;
    for _ in 0..3 {
        let word = l.measure(gtk::Orientation::Horizontal, -1).0;
        if word <= room {
            break;
        }
        scale = f64::max(scale * room as f64 / word as f64 * 0.98, 0.65);
        let small = AttrList::new();
        small.insert(AttrFloat::new_scale(scale));
        l.set_attributes(Some(&small));
    }
    l.set_wrap_mode(WrapMode::WordChar);
    l.set_ellipsize(EllipsizeMode::End);
}

/// The title of a top bar keeps to the room that the bar's buttons leave ([fit_title]).
fn title_fits(title: &gtk::Label, bar: &adw::HeaderBar) {
    // (The bar's own padding, and the gaps between what stands in it.)
    fn beside(l: &gtk::Label, bar: &adw::HeaderBar) -> i32 {
        fn walk(w: &gtk::Widget, title: &gtk::Widget) -> i32 {
            if w == title || !w.is_visible() {
                return 0;
            }
            if w.is::<gtk::Button>() || w.is::<gtk::MenuButton>() {
                return w.measure(gtk::Orientation::Horizontal, -1).1 + 7;
            }
            let (mut sum, mut c) = (0, w.first_child());
            while let Some(x) = c {
                sum += walk(&x, title);
                c = x.next_sibling();
            }
            sum
        }
        walk(bar.upcast_ref(), l.upcast_ref()) + 52
    }
    let b = bar.downgrade();
    let again = move |l: &gtk::Label, width: i32| {
        if let Some(b) = b.upgrade().filter(|_| width > 0) {
            fit_title(l, width - beside(l, &b));
        }
    };
    let b2 = again.clone();
    crate::ui::fit::when_sized(title, move |l, width| again(l, width));
    title.connect_label_notify(move |l| {
        if l.is_mapped() {
            b2(l, l.root().map_or(0, |r| r.width()));
        }
    });
}

/// A sub screen's top bar (CtrlBackBar): a 44 square back button with a thin edge, then the title in
/// bold on the left with an optional mono subtitle under it, and actions on the right (pack_end).
#[derive(Clone)]
pub struct BackBar {
    pub hb: adw::HeaderBar,
    pub back: gtk::Button,
    title: gtk::Label,
    pub subtitle: gtk::Label,
}

impl BackBar {
    /// [on_back]: None goes back a page (navigation.pop).
    pub fn new(title: &str, subtitle: Option<&str>, on_back: Option<Box<dyn Fn()>>) -> BackBar {
        Self::with_icon(title, subtitle, "go-previous-symbolic", t("Back"), on_back)
    }

    pub fn with_icon(title: &str, subtitle: Option<&str>, icon_name: &str, tooltip: &str, on_back: Option<Box<dyn Fn()>>) -> BackBar {
        let hb = adw::HeaderBar::builder().show_back_button(false).show_start_title_buttons(false).show_end_title_buttons(false).css_classes(["ctrl-backbar"]).build();
        hb.set_title_widget(Some(&gtk::Box::new(gtk::Orientation::Horizontal, 0)));
        let back = gtk::Button::builder().icon_name(icon_name).tooltip_text(tooltip).css_classes(["square-button"]).valign(gtk::Align::Center).build();
        match on_back {
            Some(f) => {
                back.connect_clicked(move |_| f());
            }
            None => back.set_action_name(Some("navigation.pop")),
        }
        hb.pack_start(&back);
        // A title that doesn't fit beside the buttons goes on in a second line (with large text a third) instead of being cut off.
        let lines = if gtk::Settings::default().is_some_and(|s| s.gtk_xft_dpi() > 98304) { 3 } else { 2 };
        let tl = gtk::Label::builder().label(title).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).natural_wrap_mode(gtk::NaturalWrapMode::None).lines(lines).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["back-title"]).build();
        // A long title (German "Netzwerk hinzufügen") is set a little smaller instead of being cut off.
        if title.chars().count() > 16 {
            tl.add_css_class("long");
        }
        let sl = gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["back-sub"]).build();
        let tb = vbox(0);
        tb.set_valign(gtk::Align::Center);
        tb.append(&tl);
        tb.append(&sl);
        hb.pack_start(&super::title_slot::Slot::around(&tb));
        title_fits(&tl, &hb);
        let me = BackBar { hb, back, title: tl, subtitle: sl };
        me.set_title(title);
        me.set_subtitle(subtitle.unwrap_or(""));
        me
    }

    pub fn set_title(&self, text: &str) {
        self.title.set_label(text);
        self.title.set_visible(!text.is_empty());
    }

    pub fn set_subtitle(&self, text: &str) {
        self.subtitle.set_label(text);
        self.subtitle.set_visible(!text.is_empty());
    }

    /// A subtitle that may change later (set through the label itself).
    pub fn live_subtitle(&self) -> gtk::Label {
        self.subtitle.set_visible(true);
        self.subtitle.clone()
    }

    pub fn pack_end(&self, w: &impl IsA<gtk::Widget>) {
        self.hb.pack_end(w);
    }
}

pub fn flat(text: &str, on: impl Fn(&gtk::Button) + 'static) -> gtk::Button {
    let b = gtk::Button::builder().label(text).css_classes(["flat"]).build();
    b.connect_clicked(on);
    b
}

/// A confirmation dialog (ConfirmDialog in Ui.kt).
pub fn confirm(parent: &impl IsA<gtk::Widget>, title: &str, body: &str, confirm_label: &str, danger: bool, on: impl Fn() + 'static) {
    let d = adw::AlertDialog::new(Some(title), Some(body));
    d.add_responses(&[("cancel", t("Cancel")), ("ok", confirm_label)]);
    d.set_response_appearance("ok", if danger { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested });
    d.set_default_response(Some("cancel"));
    d.connect_response(None, move |_, r| {
        if r == "ok" {
            on();
        }
    });
    d.connect_map(|d| whole_buttons(d.upcast_ref()));
    d.present(Some(parent));
    auto_respond(&d);
}

/// The buttons of a question show their whole text, on two lines when it's long in large text.
pub fn whole_buttons(w: &gtk::Widget) {
    if let Some(l) = w.downcast_ref::<gtk::Button>().and_then(|b| b.child()).and_downcast::<gtk::Label>() {
        l.set_ellipsize(gtk::pango::EllipsizeMode::None);
        l.set_wrap(true);
        l.set_justify(gtk::Justification::Center);
        // (The dialog counts with one line: the room for a second one is asked for when its width is known.)
        l.add_tick_callback(|l, _| {
            if l.width() == 0 {
                return gtk::glib::ControlFlow::Continue;
            }
            l.set_height_request(-1); // (what was asked for a longer text)
            l.set_height_request(l.measure(gtk::Orientation::Vertical, l.width()).1);
            gtk::glib::ControlFlow::Break
        });
        return;
    }
    let mut c = w.first_child();
    while let Some(ch) = c {
        whole_buttons(&ch);
        c = ch.next_sibling();
    }
}

/// Opens a link in the browser (doesn't count as leaving for the app lock).
pub fn open_uri(parent: &impl IsA<gtk::Window>, uri: &str) {
    crate::data::lock::expect_return();
    gtk::UriLauncher::new(uri).launch(Some(parent), gtk::gio::Cancellable::NONE, |_| {});
}

/// For checking flows on a device: FILESCTRL_AUTO=ok answers the next dialog with "ok" after 3 seconds.
pub fn auto_respond(d: &adw::AlertDialog) {
    if !crate::test_mode() || std::env::var("FILESCTRL_AUTO").as_deref() != Ok("ok") {
        return;
    }
    unsafe { std::env::remove_var("FILESCTRL_AUTO") };
    let d = d.clone();
    glib::timeout_add_local_once(std::time::Duration::from_secs(3), move || {
        d.emit_by_name::<()>("response", &[&"ok"]);
        d.close();
    });
}

// ---------- FilesCtrl additions ----------

/// A big message in the middle of a page (MessageView): an icon tile, a title, a body and an
/// optional button.
pub fn message_view(icon_name: &str, title: &str, body: Option<&str>, action: Option<(&str, Box<dyn Fn()>)>) -> gtk::Box {
    let b = vbox(12);
    b.set_valign(gtk::Align::Center);
    b.set_halign(gtk::Align::Center);
    b.set_vexpand(true);
    b.set_margin_top(32);
    b.set_margin_bottom(32);
    b.set_margin_start(32);
    b.set_margin_end(32);
    let tile = gtk::Box::builder().css_classes(["message-tile"]).halign(gtk::Align::Center).build();
    let i = icon(icon_name, 30, &["dim-label"]);
    i.set_hexpand(true);
    tile.append(&i);
    b.append(&tile);
    let tl = gtk::Label::builder().label(title).wrap(true).justify(gtk::Justification::Center).max_width_chars(28).css_classes(["title-3"]).build();
    tl.set_margin_top(4);
    b.append(&tl);
    if let Some(body) = body {
        b.append(&gtk::Label::builder().label(body).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).justify(gtk::Justification::Center).max_width_chars(36).css_classes(["dim-label"]).build());
    }
    if let Some((l, on)) = action {
        let btn = gtk::Button::builder().label(l).css_classes(["pill", "suggested-action"]).halign(gtk::Align::Center).build();
        btn.connect_clicked(move |_| on());
        b.append(&btn);
    }
    b
}

/// How wide a sheet asks to be: `most`, or the window where that's narrower. (Its height is measured at this width: at 480
/// on a phone the text took fewer lines than on the page, and the buttons stood on the edge of the screen.)
pub fn sheet_width(parent: &impl IsA<gtk::Widget>, most: i32) -> i32 {
    match parent.as_ref().root().map_or(0, |r| r.width()) {
        w if w > 0 => w.min(most),
        _ => most,
    }
}

/// A long heading goes over two lines (GTK's own cuts it off with "…").
fn wrap_title(w: &gtk::Widget) {
    let mut c = w.first_child();
    while let Some(ch) = c {
        match ch.downcast_ref::<gtk::Label>() {
            Some(l) if l.has_css_class("heading") => {
                l.set_ellipsize(gtk::pango::EllipsizeMode::None);
                l.set_wrap(true);
                l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            }
            Some(_) => {}
            None => wrap_title(&ch),
        }
        c = ch.next_sibling();
    }
}

/// Picks one of [options] in a bottom sheet (ChoiceSheet); the current one has a check mark.
pub fn choice_sheet<T: Clone + PartialEq + 'static>(parent: &impl IsA<gtk::Widget>, title: &str, options: Vec<(T, String)>, selected: Option<T>, on: impl Fn(T) + 'static) -> adw::Dialog {
    choice_sheet_foot(parent, title, options, selected, None, on)
}

/// The same with an explanation under the choices.
pub fn choice_sheet_foot<T: Clone + PartialEq + 'static>(parent: &impl IsA<gtk::Widget>, title: &str, options: Vec<(T, String)>, selected: Option<T>, foot: Option<&str>, on: impl Fn(T) + 'static) -> adw::Dialog {
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).margin_start(12).margin_end(12).margin_bottom(16).build();
    let d = adw::Dialog::builder().content_width(sheet_width(parent, 480)).title(title).build();
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&adw::HeaderBar::new());
    let sc = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(560).build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&list);
    if let Some(foot) = foot {
        let l = gtk::Label::builder().label(foot).wrap(true).xalign(0.0).css_classes(["dim-label", "caption"]).margin_start(18).margin_end(18).margin_bottom(16).build();
        content.append(&l);
    }
    sc.set_child(Some(&content));
    tv.set_content(Some(&sc));
    d.set_child(Some(&tv));
    let on = Rc::new(on);
    for (v, name) in options {
        let r = adw::ActionRow::builder().title(glib::markup_escape_text(&name)).activatable(true).build();
        r.set_title_lines(0);
        if selected.as_ref() == Some(&v) {
            r.add_suffix(&gtk::Image::from_icon_name("object-select-symbolic"));
        }
        let (d2, on) = (d.clone(), on.clone());
        r.connect_activated(move |_| {
            d2.close();
            on(v.clone());
        });
        list.append(&r);
    }
    d.present(Some(parent));
    d
}

/// A small, bold, spaced label above a group of things (CtrlLabel).
pub fn ctrl_label(text: &str) -> gtk::Label {
    let l = gtk::Label::builder().label(text.to_uppercase()).xalign(0.0).css_classes(["ctrl-label"]).build();
    l.set_wrap(true);
    l
}

pub fn icon(name: &str, size: i32, classes: &[&str]) -> gtk::Image {
    let i = gtk::Image::from_icon_name(name);
    i.set_pixel_size(size);
    for c in classes {
        i.add_css_class(c);
    }
    i
}

/// A square icon button (CtrlSquareButton): 44 px, a hairline border, a tooltip.
pub fn square_button(icon_name: &str, tooltip: &str, on: impl Fn() + 'static) -> gtk::Button {
    let b = gtk::Button::builder().icon_name(icon_name).tooltip_text(tooltip).css_classes(["square-button"]).valign(gtk::Align::Center).build();
    b.update_property(&[gtk::accessible::Property::Label(tooltip)]);
    b.connect_clicked(move |_| on());
    b
}

/// A full-width button with an icon and a label: [accent] for the main action, else outlined.
pub fn wide_button(icon_name: &str, text: &str, accent: bool, on: impl Fn() + 'static) -> gtk::Button {
    let content = adw::ButtonContent::builder().icon_name(icon_name).label(text).build();
    let b = gtk::Button::builder().child(&content).css_classes([if accent { "accent-button" } else { "outline-button" }]).build();
    b.connect_clicked(move |_| on());
    b
}

// ---------- FilesCtrl additions (Forms.kt) ----------

/// A filled, rounded button (PillButton).
pub fn pill_button(text: &str, on: impl Fn() + 'static) -> gtk::Button {
    let b = gtk::Button::builder().label(text).css_classes(["pill-button"]).halign(gtk::Align::Start).build();
    b.connect_clicked(move |_| on());
    b
}


// ---------- FilesCtrl additions ----------

/// One entry of a pop-up menu (CtrlDropdownMenuItem): icon, label, red when [danger].
pub struct MenuItem {
    pub icon: &'static str,
    pub label: String,
    pub danger: bool,
    pub enabled: bool,
    pub on: Rc<dyn Fn()>,
}

pub fn item(icon: &'static str, label: &str, on: impl Fn() + 'static) -> MenuItem {
    MenuItem { icon, label: label.to_string(), danger: false, enabled: true, on: Rc::new(on) }
}

pub fn danger_item(icon: &'static str, label: &str, on: impl Fn() + 'static) -> MenuItem {
    MenuItem { icon, label: label.to_string(), danger: true, enabled: true, on: Rc::new(on) }
}

/// A pop-up menu under [anchor] with [items] (None draws a separator).
pub fn popup_menu(anchor: &impl IsA<gtk::Widget>, items: Vec<Option<MenuItem>>) {
    let pop = gtk::Popover::builder().has_arrow(false).css_classes(["ctrl-menu"]).build();
    let b = vbox(0);
    let mut labels: Vec<gtk::Label> = vec![];
    for it in items {
        let Some(it) = it else {
            b.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            continue;
        };
        let row = hbox(14);
        row.append(&icon(it.icon, 18, &[]));
        let label = gtk::Label::builder().label(&it.label).xalign(0.0).hexpand(true).build();
        row.append(&label);
        labels.push(label);
        let btn = gtk::Button::builder().child(&row).css_classes(["flat", "menu-entry"]).sensitive(it.enabled).build();
        if it.danger {
            btn.add_css_class("danger");
        }
        let (p, on) = (pop.clone(), it.on.clone());
        btn.connect_clicked(move |_| {
            p.popdown();
            let on = on.clone();
            glib::idle_add_local_once(move || on());
        });
        b.append(&btn);
    }
    // Large text: a menu wider than the window gets the window's width and its longer lines wrap.
    let room = anchor.root().map(|r| r.width() - 28).unwrap_or(0);
    if room > 0 && b.measure(gtk::Orientation::Horizontal, -1).1 > room {
        labels.iter().for_each(|l| l.set_wrap(true));
        b.set_width_request(room);
    }
    pop.set_parent(anchor);
    crate::ui::menus::fill(&pop, &b);
    pop.connect_closed(|p| {
        let p = p.clone();
        glib::idle_add_local_once(move || {
            p.unparent();
            // Its buttons hold it (to close it): without their handlers it goes, with its surface.
            crate::ui::release::release(p.upcast_ref());
        });
    });
    pop.popup();
}

/// A dialog asking for a name ([NameDialog]): checks it as it's typed.
pub fn name_dialog(parent: &impl IsA<gtk::Widget>, title: &str, initial: &str, confirm_label: &str, on: impl Fn(String) + 'static) {
    let d = adw::AlertDialog::new(Some(title), None);
    let entry = gtk::Entry::builder().text(initial).activates_default(true).build();
    entry.update_property(&[gtk::accessible::Property::Label(title)]);
    let err = label("", &["error", "caption"]);
    err.set_visible(false);
    let b = vbox(6);
    b.append(&entry);
    b.append(&err);
    d.set_extra_child(Some(&b));
    d.add_responses(&[("cancel", t("Cancel")), ("ok", confirm_label)]);
    d.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    d.set_default_response(Some("ok"));
    d.set_close_response("cancel");
    let check = {
        let (d, err) = (d.clone(), err.clone());
        move |s: &str| {
            let problem = crate::fs::paths::valid_name(s);
            err.set_label(problem.unwrap_or(""));
            err.set_visible(problem.is_some() && !s.is_empty());
            d.set_response_enabled("ok", problem.is_none());
        }
    };
    check(initial);
    entry.connect_changed(move |e| check(&e.text()));
    let e2 = entry.clone();
    d.connect_response(None, move |_, r| {
        if r == "ok" {
            let s = e2.text().to_string();
            if crate::fs::paths::valid_name(&s).is_none() {
                on(s);
            }
        }
    });
    d.present(Some(parent));
    // Select the name without its extension, like Android.
    let dot = initial.rfind('.').filter(|i| *i > 0).unwrap_or(initial.len());
    let e3 = entry.clone();
    glib::idle_add_local_once(move || {
        e3.grab_focus();
        e3.select_region(0, initial_chars(&e3.text(), dot));
    });
}

fn initial_chars(s: &str, byte: usize) -> i32 {
    s[..byte.min(s.len())].chars().count() as i32
}

/// An information dialog with one button.
pub fn info(parent: &impl IsA<gtk::Widget>, title: &str, body: &str) {
    let d = adw::AlertDialog::new(Some(title), Some(body));
    d.add_response("ok", t("OK"));
    d.present(Some(parent));
}

/// A password entry with a show/hide button.
pub fn password_entry(placeholder: &str) -> gtk::PasswordEntry {
    let e = gtk::PasswordEntry::builder().show_peek_icon(true).placeholder_text(placeholder).activates_default(true).build();
    crate::ui::hint::fits(&e);
    e
}

/// A labelled text field (CtrlTextField): a caption above an entry, an optional hint below.
pub fn field(caption: &str, entry: &impl IsA<gtk::Widget>, hint: Option<&str>) -> gtk::Box {
    let b = vbox(4);
    b.append(&label(caption, &["field-caption"]));
    b.append(entry);
    if let Some(h) = hint {
        b.append(&label(h, &["field-note"]));
    }
    b
}

/// A bottom sheet (adw::Dialog) with a header bar and [child], [title] on top.
pub fn sheet(parent: &impl IsA<gtk::Widget>, title: &str, child: &impl IsA<gtk::Widget>) -> adw::Dialog {
    let d = adw::Dialog::builder().content_width(sheet_width(parent, 520)).title(title).build();
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&adw::HeaderBar::new());
    let sc = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).min_content_height(200).max_content_height(640).child(child).build();
    tv.set_content(Some(&sc));
    d.set_child(Some(&tv));
    d.present(Some(parent));
    d
}

/// The section header in lists (SectionHeader): a mono label and an optional trailing text.
pub fn section_header(text: &str, trailing: Option<&str>) -> gtk::Box {
    let b = hbox(8);
    b.add_css_class("section-header");
    let l = ctrl_label(text);
    l.set_hexpand(true);
    b.append(&l);
    if let Some(tr) = trailing {
        b.append(&gtk::Label::builder().label(tr).css_classes(["mono", "dim-label"]).build());
    }
    b
}

/// A thin progress line (CtrlProgress).
pub fn progress_line(frac: f64) -> gtk::LevelBar {
    let lb = gtk::LevelBar::builder().min_value(0.0).max_value(1.0).value(frac.clamp(0.0, 1.0)).css_classes(["share-bar"]).build();
    lb.remove_offset_value(Some(gtk::LEVEL_BAR_OFFSET_LOW));
    lb.remove_offset_value(Some(gtk::LEVEL_BAR_OFFSET_HIGH));
    lb.remove_offset_value(Some(gtk::LEVEL_BAR_OFFSET_FULL));
    lb
}

/// Copies [text] to the clipboard.
pub fn copy_text(w: &impl IsA<gtk::Widget>, text: &str) {
    w.as_ref().clipboard().set_text(text);
}

/// A tick box's words go on in a next line when they don't fit on one: a tick box that can't shrink
/// makes its page or dialog wider than the screen (large text, longer languages).
pub fn wrap_check(c: &gtk::CheckButton) {
    if let Some(l) = c.last_child().and_downcast::<gtk::Label>() {
        l.set_wrap(true);
        l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        l.set_xalign(0.0);
    }
}

/// A long press on the list item that shows [child] runs [held] for [which] (asked at the press). It listens on the item itself, so also in the space
/// between two rows, where holding used to open the row. And a press doesn't take the focus yet, only when it has counted:
/// else a file that is half in sight comes wholly into it, that move ends the long press, and letting go opens it.
pub fn on_hold<T: 'static>(child: &impl IsA<gtk::Widget>, which: impl Fn() -> Option<T> + 'static, held: impl Fn(T) + 'static) {
    let hold = gtk::GestureLongPress::new();
    let held = std::rc::Rc::new(held);
    hold.connect_pressed(move |g, _, _| {
        crate::haptic::haptic(crate::app_id(), crate::haptic::FIRM);
        g.set_state(gtk::EventSequenceState::Claimed);
        if let Some(item) = g.widget() {
            item.grab_focus();
        }
        // Not from here: [held] fills the items anew, which takes this gesture away.
        if let Some(it) = which() {
            let held = held.clone();
            glib::idle_add_local_once(move || held(it));
        }
    });
    // An item outlives what it shows (a new factory), so the gesture comes and goes with the child.
    let h = hold.clone();
    child.as_ref().connect_unrealize(move |_| {
        if let Some(item) = h.widget() {
            item.remove_controller(&h);
        }
    });
    // (Once the child is shown: the item can't be asked for while the factory is still making or filling it.)
    child.as_ref().connect_map(move |c| {
        if let (Some(item), None) = (c.parent(), hold.widget()) {
            item.set_focus_on_click(false);
            item.add_controller(hold.clone());
        }
    });
}
