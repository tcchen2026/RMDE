// SPDX-License-Identifier: Apache-2.0
//! Askpass: a password or passphrase, typed into a masked field.
use gtk::prelude::*;
use gtk4 as gtk;

pub fn show(prompt: &str, answer: impl Fn(Option<String>) + 'static) {
    let entry = gtk::PasswordEntry::builder()
        .activates_default(true)
        .build();
    let text = entry.clone();
    super::dialog(
        None,
        None,
        &crate::secrets::prompt_text(prompt),
        Some(entry.upcast_ref()),
        &["_OK", "_Cancel"],
        0,
        move |response| answer((response == Some(0)).then(|| text.text().into())),
    );
}
