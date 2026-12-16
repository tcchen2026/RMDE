// SPDX-License-Identifier: Apache-2.0
//! After the session window closes: the host could use BBR (job B1).
use gtk::prelude::*;
use gtk4 as gtk;

/// `done` gets whether the user hid the advice for 30 days.
pub fn show(host: &str, congestion: &str, done: impl Fn(bool) + 'static) {
    let hide = gtk::CheckButton::with_mnemonic("_Don't show this again for 30 days");
    let text = format!(
        "{host} uses TCP {congestion}; with BBR, typing stays quick while other \
         windows stream. Ask its administrator to turn it on: see the RMDE README."
    );
    let check = hide.clone();
    super::dialog(
        None,
        Some("This connection can be faster."),
        &text,
        Some(hide.upcast_ref()),
        &["_OK"],
        0,
        move |_| done(check.is_active()),
    );
}
