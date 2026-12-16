// SPDX-License-Identifier: Apache-2.0
//! The connection failed before the desktop appeared: the cause, with ssh's
//! messages under Details.
use gtk::prelude::*;
use gtk4 as gtk;

pub fn show(host: &str, reason: &str, ssh_log: &str, done: impl Fn() + 'static) {
    // ssh's last stderr line usually names the cause ("Connection refused").
    let cause = ssh_log
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or(reason);
    let log = gtk::TextView::builder()
        .editable(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::WordChar)
        .build();
    log.buffer()
        .set_text(format!("{reason}\n\n{}", ssh_log.trim_end()).trim_end());
    let scrolled = gtk::ScrolledWindow::builder()
        .child(&log)
        .min_content_height(140)
        .build();
    let details = gtk::Expander::builder()
        .label("_Details")
        .use_underline(true)
        .child(&scrolled)
        .build();
    super::dialog(
        None,
        Some(&format!("RMDE can't connect to {host}.")),
        cause.trim(),
        Some(details.upcast_ref()),
        &["_OK"],
        0,
        move |_| done(),
    );
}
