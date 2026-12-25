// SPDX-License-Identifier: GPL-3.0-only
//! The application object, and short vibrations (feedbackd, Android's haptic feedback).

use std::cell::RefCell;


thread_local! {
    static APP: RefCell<Option<adw::Application>> = const { RefCell::new(None) };
}

pub fn set(app: &adw::Application) {
    APP.with(|a| a.replace(Some(app.clone())));
}

pub fn get() -> Option<adw::Application> {
    APP.with(|a| a.borrow().clone())
}

/// A short vibration through feedbackd (long-press). Does nothing without feedbackd.
pub fn haptic(event: &'static str) {
    crate::haptic::haptic(crate::app_id(), event);
}
