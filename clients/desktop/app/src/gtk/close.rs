// SPDX-License-Identifier: Apache-2.0
//! Closing the window asks first, as mstsc does; the desktop keeps running.
use super::session_window::SessionWindow;
use std::rc::Rc;

pub fn confirm(window: &Rc<SessionWindow>) {
    let this = window.clone();
    super::dialog(
        Some(window.gtk_window()),
        Some("Disconnect from RMDE?"),
        crate::connections::DISCONNECT_MESSAGE,
        None,
        &["_Disconnect", "_Cancel"],
        0,
        move |response| {
            if response == Some(0) {
                this.quit();
            }
        },
    );
}
