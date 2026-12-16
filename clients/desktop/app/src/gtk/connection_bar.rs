// SPDX-License-Identifier: Apache-2.0
//! The mstsc-style connection bar of full screen: it drops down at the top
//! centre with pin, computer name, minimize, restore and close. Unpinned,
//! it hides when the pointer leaves and returns when the pointer touches
//! the top edge.
use gtk::{glib, prelude::*};
use gtk4 as gtk;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

/// How long the bar stays after the pointer leaves it, or after it first
/// drops down so the user sees where it lives.
const LINGER: Duration = Duration::from_millis(1500);

pub struct ConnectionBar {
    revealer: gtk::Revealer,
    pin: gtk::ToggleButton,
    hide: RefCell<Option<glib::SourceId>>,
    /// In full screen, with the bar turned on.
    active: Cell<bool>,
}

impl ConnectionBar {
    /// The buttons call `minimize`, `restore` and `close`.
    pub fn new(
        computer: &str,
        minimize: impl Fn() + 'static,
        restore: impl Fn() + 'static,
        close: impl Fn() + 'static,
    ) -> Rc<Self> {
        let bar = gtk::CenterBox::builder().width_request(360).build();
        bar.add_css_class("rde-bar");
        let button = |icon: &str, tooltip: &str| {
            let button = gtk::Button::from_icon_name(icon);
            button.set_tooltip_text(Some(tooltip));
            button.set_focus_on_click(false);
            button
        };
        let pin = gtk::ToggleButton::builder()
            .icon_name("view-pin-symbolic")
            .tooltip_text("Pin the connection bar")
            .focus_on_click(false)
            .build();
        bar.set_start_widget(Some(&pin));
        bar.set_center_widget(Some(&gtk::Label::new(Some(computer))));
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let (minimize_button, restore_button, close_button) = (
            button("window-minimize-symbolic", "Minimize"),
            button("window-restore-symbolic", "Restore down"),
            button("window-close-symbolic", "Close"),
        );
        minimize_button.connect_clicked(move |_| minimize());
        restore_button.connect_clicked(move |_| restore());
        close_button.connect_clicked(move |_| close());
        for b in [&minimize_button, &restore_button, &close_button] {
            buttons.append(b);
        }
        bar.set_end_widget(Some(&buttons));
        let revealer = gtk::Revealer::builder()
            .child(&bar)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Start)
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .build();
        // A hidden revealer still takes the pointer's events.
        revealer.connect_child_revealed_notify(|revealer| {
            if !revealer.is_child_revealed() {
                revealer.set_visible(false);
            }
        });
        let this = Rc::new(Self {
            revealer,
            pin,
            hide: RefCell::new(None),
            active: Cell::new(false),
        });
        let motion = gtk::EventControllerMotion::new();
        let entered = this.clone();
        motion.connect_enter(move |_, _, _| entered.cancel_hide());
        let left = this.clone();
        motion.connect_leave(move |_| left.hide_later());
        bar.add_controller(motion);
        let pinned = this.clone();
        this.pin.connect_toggled(move |pin| {
            if pin.is_active() {
                pinned.cancel_hide();
            } else {
                pinned.hide_later();
            }
        });
        this
    }

    pub fn widget(&self) -> &gtk::Revealer {
        &self.revealer
    }

    /// Drops the bar down; unpinned, it hides again after a moment.
    pub fn show(self: &Rc<Self>) {
        self.active.set(true);
        self.revealer.set_visible(true);
        self.revealer.set_reveal_child(true);
        self.hide_later();
    }

    /// The pointer touched the top edge.
    pub fn summon(self: &Rc<Self>) {
        if self.active.get() && !self.revealer.reveals_child() {
            self.show();
        }
    }

    /// Leaving full screen.
    pub fn remove(&self) {
        self.active.set(false);
        self.cancel_hide();
        self.revealer.set_reveal_child(false);
        self.revealer.set_visible(false);
    }

    fn hide_later(self: &Rc<Self>) {
        self.cancel_hide();
        if self.pin.is_active() {
            return;
        }
        let this = self.clone();
        let source = glib::timeout_add_local_once(LINGER, move || {
            this.hide.borrow_mut().take();
            this.revealer.set_reveal_child(false);
        });
        *self.hide.borrow_mut() = Some(source);
    }

    fn cancel_hide(&self) {
        if let Some(source) = self.hide.take() {
            source.remove();
        }
    }
}
