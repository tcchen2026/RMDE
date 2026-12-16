// SPDX-License-Identifier: Apache-2.0
//! The session ended: another login took over, or the connection failed.
//! The client never reconnects on its own.
use super::session_window::SessionWindow;
use std::rc::Rc;

pub fn show(window: &Rc<SessionWindow>, reason: &str, ssh_log: &str) {
    let host = window.host();
    let (heading, text) = if reason == "replaced_by_new_login" {
        crate::connections::takeover_notice(host)
    } else {
        // ssh's last stderr line usually names the cause ("Permission denied").
        let detail = ssh_log.lines().rev().find(|l| !l.trim().is_empty());
        (
            format!("The connection to {host} was closed."),
            [reason, detail.unwrap_or("")].join("\n").trim().to_owned(),
        )
    };
    let this = window.clone();
    super::dialog(
        Some(window.gtk_window()),
        Some(&heading),
        &text,
        None,
        &["_Reconnect", "_Close"],
        1,
        move |response| match response {
            Some(0) => this.reconnect(),
            _ => this.quit(),
        },
    );
}
