// SPDX-License-Identifier: Apache-2.0
//! Connecting: the computer, a moving bar and Cancel, as mstsc shows them
//! until the remote desktop appears.
use gtk::{glib, prelude::*};
use gtk4 as gtk;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

pub struct Progress {
    pub(super) window: gtk::Window,
    done: Rc<Cell<bool>>,
}

/// `cancel` runs on Cancel, Escape or the window's close button.
pub fn show(computer: &str, cancel: impl Fn() + 'static) -> Progress {
    let window = gtk::Window::builder()
        .title("RMDE")
        .resizable(false)
        .build();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_top(16)
        .margin_bottom(16)
        .margin_start(16)
        .margin_end(16)
        .width_request(388)
        .build();
    let heading = gtk::Label::builder().xalign(0.0).build();
    heading.set_markup(&format!(
        "<b>Connecting to {}…</b>",
        glib::markup_escape_text(computer)
    ));
    content.append(&heading);
    content.append(
        &gtk::Label::builder()
            .label("Starting the remote session. ssh may ask for a passphrase or a password.")
            .xalign(0.0)
            .wrap(true)
            .width_chars(52)
            .max_width_chars(52)
            .build(),
    );
    let bar = gtk::ProgressBar::new();
    content.append(&bar);
    let cancel_button = gtk::Button::with_mnemonic("_Cancel");
    cancel_button.set_size_request(88, -1);
    cancel_button.set_halign(gtk::Align::End);
    cancel_button.set_margin_top(8);
    content.append(&cancel_button);
    window.set_child(Some(&content));
    let done = Rc::new(Cell::new(false));
    // 10 pulses a second, only while the dialog is open.
    let (pulsing, finished) = (bar.clone(), done.clone());
    glib::timeout_add_local(Duration::from_millis(100), move || {
        if finished.get() {
            return glib::ControlFlow::Break;
        }
        pulsing.pulse();
        glib::ControlFlow::Continue
    });
    let cancel = Rc::new(cancel);
    let (finished, run) = (done.clone(), cancel.clone());
    window.connect_close_request(move |_| {
        if !finished.replace(true) {
            run();
        }
        glib::Propagation::Proceed
    });
    let closing = window.clone();
    cancel_button.connect_clicked(move |_| {
        closing.close();
    });
    let escape = gtk::Shortcut::new(
        gtk::ShortcutTrigger::parse_string("Escape"),
        Some(gtk::NamedAction::new("window.close")),
    );
    let shortcuts = gtk::ShortcutController::new();
    shortcuts.add_shortcut(escape);
    window.add_controller(shortcuts);
    window.set_default_widget(Some(&cancel_button));
    window.present();
    Progress { window, done }
}

impl Progress {
    /// The session attached or failed; closes without calling `cancel`.
    pub fn close(self) {
        if !self.done.replace(true) {
            self.window.close();
        }
    }
}
