// SPDX-License-Identifier: GPL-3.0-only
//! The two tabs on the floating glass tab bar (MainActivity.kt): Files (the browser's panes and
//! tabs) and Places. The profile picture at the top right opens You (Settings and About).

use std::rc::Rc;

use adw::prelude::*;

use crate::i18n::t;
use crate::ui::window::Window;

thread_local! {
    static STACK: std::cell::RefCell<Option<adw::ViewStack>> = const { std::cell::RefCell::new(None) };
}

/// The profile picture (ProfileButton): a person on a square tile, with the accent badge while the
/// app lock is on.
pub fn profile_button(win: &Window) -> gtk::Widget {
    let b = gtk::Button::builder().icon_name("avatar-default-symbolic").css_classes(["profile-button"]).tooltip_text(t("You")).valign(gtk::Align::Center).build();
    let w = win.clone();
    b.connect_clicked(move |_| w.push(&crate::ui::you::page(&w)));
    let o = gtk::Overlay::new();
    o.set_child(Some(&b));
    let badge = gtk::Box::builder().css_classes(["profile-badge"]).halign(gtk::Align::End).valign(gtk::Align::Start).can_target(false).visible(crate::data::lock::enabled()).build();
    o.add_overlay(&badge);
    let bd = badge.clone();
    crate::events::on(crate::events::Event::Lock, &o, move |_| bd.set_visible(crate::data::lock::enabled()));
    o.set_valign(gtk::Align::Center);
    o.upcast()
}

/// The floating tab bar (CtrlBottomBar): a pill only as wide as its tabs, centred, in the see-through
/// bar tone (unblurred, as on Android) with a thin edge and a soft shadow. The selected tab is a soft pill of a deeper accent tone
/// with its icon and name; the others show just their icon.
fn tab_bar(stack: &adw::ViewStack, tabs: &[(&'static str, &'static str, &'static str)]) -> gtk::Box {
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    bar.add_css_class("ctrl-tabbar");
    bar.set_halign(gtk::Align::Center);
    bar.set_valign(gtk::Align::End);
    let mut parts: Vec<(&'static str, gtk::Button, gtk::Image, gtk::Label)> = vec![];
    for (name, title, icon_name) in tabs {
        let img = gtk::Image::from_icon_name(icon_name);
        let label = gtk::Label::builder().label(*title).css_classes(["ctrl-tab-label"]).build();
        let inner = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        inner.set_halign(gtk::Align::Center);
        inner.append(&img);
        inner.append(&label);
        let b = gtk::Button::builder().child(&inner).css_classes(["ctrl-tab"]).tooltip_text(*title).build();
        b.update_property(&[gtk::accessible::Property::Label(title)]);
        let (st, n) = (stack.clone(), *name);
        b.connect_clicked(move |_| {
            if st.visible_child_name().as_deref() != Some(n) {
                crate::app::haptic(crate::haptic::TOUCH);
            } else if let Some(page) = st.visible_child() {
                // The tab you are on: back to the top of its list.
                to_top(&page);
            }
            st.set_visible_child_name(n);
        });
        bar.append(&b);
        parts.push((name, b, img, label));
    }
    let update = move |st: &adw::ViewStack| {
        let cur = st.visible_child_name();
        for (name, b, img, label) in &parts {
            let sel = cur.as_deref() == Some(*name);
            if sel {
                b.add_css_class("selected");
            } else {
                b.remove_css_class("selected");
            }
            img.set_pixel_size(if sel { 18 } else { 20 });
            label.set_visible(sel);
            b.set_has_tooltip(!sel);
        }
    };
    update(stack);
    stack.connect_visible_child_name_notify(update);
    bar
}

pub fn select_tab(name: &str) {
    STACK.with(|s| {
        if let Some(st) = s.borrow().as_ref() {
            st.set_visible_child_name(name);
        }
    });
}

pub fn current_tab() -> Option<String> {
    STACK.with(|s| s.borrow().as_ref().and_then(|st| st.visible_child_name()).map(|n| n.to_string()))
}

pub fn page(win: &Window) -> adw::NavigationPage {
    // (Each tab as high as it needs to be, not as the highest of them: with the keyboard open there is little height.)
    let stack = adw::ViewStack::builder().vhomogeneous(false).build();
    let files = crate::ui::tabs::files_view(win);
    stack.add_titled_with_icon(&files, Some("files"), t("Files"), "folder-symbolic");
    let places = crate::ui::places::view(win);
    stack.add_titled_with_icon(&places, Some("places"), t("Places"), "drive-harddisk-symbolic");
    let bar = tab_bar(&stack, &[("files", t("Files"), "folder-symbolic"), ("places", t("Places"), "drive-harddisk-symbolic")]);
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&stack));
    // It floats over the page in its 42% bar tone, unblurred: Android FilesCtrl's screens aren't an
    // islandSource, so its islandBar is the plain see-through fill (Island.kt).
    overlay.add_overlay(&bar);
    crate::ui::room::bar(win.widget(), &bar);
    // Wide windows (landscape, tablets): two panes when dual pane is on.
    let wide = adw::Breakpoint::new(adw::BreakpointCondition::new_length(adw::BreakpointConditionLengthType::MinWidth, 600.0, adw::LengthUnit::Sp));
    wide.connect_apply(|_| crate::ui::tabs::set_wide(true));
    wide.connect_unapply(|_| crate::ui::tabs::set_wide(false));
    win.widget().add_breakpoint(wide);
    STACK.with(|s| s.replace(Some(stack.clone())));
    // Places shows the current state whenever it's opened.
    stack.connect_visible_child_name_notify(|s| {
        if s.visible_child_name().as_deref() == Some("places") {
            crate::ui::places::refresh();
        }
    });
    // For checking screens on a device: FILESCTRL_TAB=places, FILESCTRL_PAGE=you|settings|…
    if let Some(tab) = crate::test_mode().then(|| std::env::var("FILESCTRL_TAB").ok()).flatten() {
        stack.set_visible_child_name(&tab);
    }
    // FILESCTRL_TEST_FRAMES=12: after 12 s, scrolls the visible list for 4 s and prints the frame times.
    #[cfg(feature = "testhooks")]
    if crate::test_mode() {
        crate::ui::frametest::schedule(&stack, "FILESCTRL_TEST_FRAMES");
    }
    if let Some(p) = crate::test_mode().then(|| std::env::var("FILESCTRL_PAGE").ok()).flatten() {
        unsafe { std::env::remove_var("FILESCTRL_PAGE") };
        // Steps separated by ";" run one after another, 1.2 s apart.
        let steps: Rc<std::cell::RefCell<Vec<String>>> = Rc::new(std::cell::RefCell::new(p.split(';').map(String::from).rev().collect()));
        let w = win.clone();
        gtk::glib::timeout_add_local(std::time::Duration::from_millis(1200), move || {
            let unlock_next = steps.borrow().last().map(|s| s.starts_with("unlock:")).unwrap_or(false);
            if crate::data::lock::enabled() && crate::data::lock::is_locked() && !unlock_next {
                return gtk::glib::ControlFlow::Continue;
            }
            let next = steps.borrow_mut().pop();
            match next {
                Some(step) => {
                    crate::ui::you::open_named(&w, &step);
                    gtk::glib::ControlFlow::Continue
                }
                None => gtk::glib::ControlFlow::Break,
            }
        });
    }
    // FILESCTRL_TEST_SOAK=<secs> (test builds): every few seconds the next tab or screen, round and
    // round, for long runs (soak.rs); the files are the synthetic ones in $HOME/soak.
    #[cfg(feature = "testhooks")]
    if crate::test_mode() {
        let d = gtk::glib::home_dir().join("soak");
        let d = d.to_string_lossy();
        let names: Vec<(&'static str, String)> = vec![
            ("places", "places".into()),
            ("files", format!("loc:local|{d}")),
            ("you", "you".into()),
            ("settings", "settings:end".into()),
            ("transfers", "transfers".into()),
            ("server-new", "server-new".into()),
            ("view", format!("view:{d}/photo.jpg")),
            ("pdf", format!("pdf:{d}/doc.pdf")),
            ("edit", format!("edit:{d}/notes.txt")),
            ("hex", format!("hex:{d}/notes.txt")),
            ("audio", format!("audio:{d}/tone.ogg")),
            ("props", format!("props:{d}/photo.jpg")),
            ("checksum", format!("checksum:{d}/notes.txt")),
            ("analyse", "analyse".into()),
            ("sync", "sync".into()),
            ("picker", "picker".into()),
            ("menu", "menu:more".into()),
        ];
        let steps = names
            .into_iter()
            .map(|(n, target)| {
                let w = win.clone();
                let f: Rc<dyn Fn()> = Rc::new(move || {
                    crate::ui::you::open_named(&w, &target);
                    // A menu closes again after a moment, as a tap elsewhere would.
                    if target.starts_with("menu:") {
                        let win = w.widget().downgrade();
                        gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(1500), move || {
                            fn close(w: &gtk::Widget) {
                                if let Some(p) = w.downcast_ref::<gtk::Popover>() {
                                    p.popdown();
                                }
                                let mut c = w.first_child();
                                while let Some(x) = c {
                                    close(&x);
                                    c = x.next_sibling();
                                }
                            }
                            if let Some(win) = win.upgrade() {
                                close(win.upcast_ref());
                            }
                        });
                    }
                });
                (n, f)
            })
            .collect();
        crate::ui::soak::start(win.widget(), "FILESCTRL_TEST_SOAK", "FILESCTRL_TEST_FONT", steps);
    }
    adw::NavigationPage::builder().title("FilesCtrl").tag("home").child(&overlay).build()
}

/// Scrolls the tab's main list back to its top (a tap on the tab that is already open): the first
/// scrolled list on screen under `page` that isn't at its top. Animated over a quarter of a second;
/// at once when animations are off or the way is long. At the top already: nothing happens.
fn to_top(page: &gtk::Widget) {
    use adw::prelude::*;
    let mut queue = std::collections::VecDeque::from([page.clone()]);
    while let Some(w) = queue.pop_front() {
        if !w.is_mapped() {
            continue;
        }
        if let Some(sc) = w.downcast_ref::<gtk::ScrolledWindow>() {
            let adj = sc.vadjustment();
            let from = adj.value();
            if from > adj.lower() {
                let animate = gtk::Settings::default().is_none_or(|s| s.is_gtk_enable_animations()) && from - adj.lower() < 20.0 * adj.page_size().max(1.0);
                if animate {
                    let (a2, to) = (adj.clone(), adj.lower());
                    let target = adw::CallbackAnimationTarget::new(move |v| a2.set_value(v));
                    adw::TimedAnimation::builder().widget(sc).value_from(from).value_to(to).duration(250).easing(adw::Easing::EaseOutCubic).target(&target).build().play();
                } else {
                    adj.set_value(adj.lower());
                }
                return;
            }
        }
        let mut c = w.first_child();
        while let Some(x) = c {
            c = x.next_sibling();
            queue.push_back(x);
        }
    }
}
