// SPDX-License-Identifier: GPL-3.0-only
//! The tabs: Files and Places (placeholder while the browser is built).

use adw::prelude::*;

use crate::ui::window::Window;

pub fn page(_win: &Window) -> adw::NavigationPage {
    adw::NavigationPage::builder().title("FilesCtrl").tag("home").child(&gtk::Label::new(Some("FilesCtrl"))).build()
}
