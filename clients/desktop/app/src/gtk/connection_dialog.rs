// SPDX-License-Identifier: Apache-2.0
//! The connection dialog, as mstsc's: a compact view with the computer and
//! the user name it implies, and Show Options with five tabs.
// ComboBoxText is deprecated in GTK 4.10 but is still the only editable
// combo box, which is what mstsc's Computer field is.
#![allow(deprecated)]
use crate::connections::{self, Connection, Keys, PROFILES};
use crate::display::Display;
use crate::login::{self, Logins};
use gtk::{gio, glib, prelude::*};
use gtk4 as gtk;
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

struct Fields {
    logins: Logins,
    computer: gtk::EntryBuffer,
    combos: [gtk::ComboBoxText; 2],
    user_label: gtk::Label,
    user: gtk::Entry,
    identity: gtk::Entry,
    full_screen: gtk::CheckButton,
    window: gtk::CheckButton,
    resolution: gtk::DropDown,
    scale: gtk::DropDown,
    glass: gtk::CheckButton,
    vp8: gtk::CheckButton,
    bar: gtk::CheckButton,
    keys: gtk::DropDown,
    clipboard: gtk::CheckButton,
    speed: gtk::DropDown,
    remote_command: gtk::Entry,
    /// Set while the fields are filled in, so the user name and the
    /// computer don't rewrite each other.
    syncing: Cell<bool>,
}

impl Fields {
    fn load(&self, c: &Connection) {
        self.computer.set_text(c.address());
        self.identity.set_text(
            &c.identity
                .as_ref()
                .map_or(String::new(), |p| p.to_string_lossy().into()),
        );
        self.full_screen.set_active(c.fullscreen);
        self.window.set_active(!c.fullscreen);
        let (resolution, scale) = c.display.indices();
        self.resolution.set_selected(resolution as u32);
        self.scale.set_selected(scale as u32);
        self.scale.set_sensitive(resolution == 0);
        self.glass.set_active(c.glass);
        self.vp8.set_active(c.vp8);
        self.bar.set_active(c.connection_bar);
        let keys = Keys::ALL.iter().position(|k| k.0 == c.keys).unwrap_or(0);
        self.keys.set_selected(keys as u32);
        self.clipboard.set_active(c.clipboard);
        self.update_profile();
        self.remote_command.set_text(c.command_field());
    }

    fn update_profile(&self) {
        let syncing = self.syncing.replace(true);
        self.speed
            .set_selected(self.logins.profile_index(&self.computer.text()) as u32);
        self.syncing.set(syncing);
    }

    fn connection(&self) -> Result<Connection, String> {
        let login = self.logins.destination(&self.computer.text())?;
        let text =
            |entry: &gtk::Entry| Some(entry.text().trim().to_owned()).filter(|t| !t.is_empty());
        Ok(Connection {
            identity: text(&self.identity).map(PathBuf::from),
            remote_command: Some(connections::remote_command(&self.remote_command.text())),
            fullscreen: self.full_screen.is_active(),
            display: Display::selected(self.resolution.selected() as usize, self.scale.selected() as usize),
            glass: self.glass.is_active(),
            vp8: self.vp8.is_active(),
            connection_bar: self.bar.is_active(),
            keys: Keys::ALL[self.keys.selected() as usize % Keys::ALL.len()].0,
            clipboard: self.clipboard.is_active(),
            ..login
        })
    }

    /// The computer changed: show the user name it implies.
    fn computer_changed(&self) {
        self.update_profile();
        let computer = self.computer.text();
        self.user_label
            .set_text(self.logins.user(&computer).unwrap_or(login::USER_HINT));
        if !self.syncing.replace(true) {
            let user = computer.rsplit_once('@').map_or("", |(user, _)| user);
            if self.user.text() != user {
                self.user.set_text(user);
            }
            self.syncing.set(false);
        }
    }

    /// The user name changed on the General tab: rewrite the computer.
    fn user_changed(&self) {
        if self.syncing.replace(true) {
            return;
        }
        let computer = self.computer.text();
        let host = computer
            .rsplit_once('@')
            .map_or(computer.as_str(), |(_, host)| host);
        let user = self.user.text();
        let computer = if user.is_empty() {
            host.to_owned()
        } else {
            format!("{user}@{host}")
        };
        self.computer.set_text(&computer);
        self.syncing.set(false);
    }
}

fn grid() -> gtk::Grid {
    gtk::Grid::builder()
        .row_spacing(6)
        .column_spacing(12)
        .build()
}

fn label(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .use_underline(true)
        .xalign(0.0)
        .build()
}

/// Small grey text. Lines are broken by hand: wrapping labels make GTK
/// measure the fixed-size dialog for heights it can't have.
fn note(text: &str) -> gtk::Label {
    let note = gtk::Label::builder().label(text).xalign(0.0).build();
    note.add_css_class("rde-note");
    note
}

/// A titled group, like a Windows fieldset.
fn group(title: &str, child: &impl IsA<gtk::Widget>) -> gtk::Frame {
    let frame = gtk::Frame::new(Some(title));
    frame.add_css_class("rde-group");
    child.set_margin_top(6);
    child.set_margin_bottom(8);
    child.set_margin_start(10);
    child.set_margin_end(10);
    frame.set_child(Some(child));
    frame
}

fn column(children: &[&gtk::Widget]) -> gtk::Box {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 4);
    for child in children {
        column.append(*child);
    }
    column
}

fn page(groups: &[gtk::Frame]) -> gtk::Box {
    let page = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_top(10)
        .margin_bottom(10)
        .margin_start(12)
        .margin_end(12)
        .height_request(250)
        .build();
    for group in groups {
        page.append(group);
    }
    page
}

/// The editable Computer field, listing the recent computers.
fn computer_combo(buffer: &gtk::EntryBuffer, recent: &[Connection]) -> gtk::ComboBoxText {
    let combo = gtk::ComboBoxText::with_entry();
    combo.set_hexpand(true);
    for connection in recent {
        combo.append_text(&connection.address());
    }
    let entry = combo.child().and_downcast::<gtk::Entry>().unwrap();
    entry.set_buffer(buffer);
    entry.set_activates_default(true);
    combo
}

/// Shows the dialog. Connect hands over the validated connection; closing
/// the dialog calls `cancel`.
pub fn show(
    logins: Logins,
    connect: impl Fn(Connection) + 'static,
    cancel: impl Fn() + 'static,
) -> gtk::Window {
    let window = gtk::Window::builder()
        .title("RMDE Connection")
        .resizable(false)
        .build();
    let computer = gtk::EntryBuffer::new(None::<&str>);
    let combos = [
        computer_combo(&computer, &logins.entries),
        computer_combo(&computer, &logins.entries),
    ];
    let speed_names: Vec<&str> = PROFILES.iter().map(|s| s.1).collect();
    let key_names: Vec<&str> = Keys::ALL.iter().map(|k| k.2).collect();
    let dropdown = |names: Vec<String>| {
        let items: Vec<_> = names.iter().map(String::as_str).collect();
        let control = gtk::DropDown::from_strings(&items);
        control.set_hexpand(true);
        control
    };
    let full_screen = gtk::CheckButton::with_mnemonic("_Full screen (fit)");
    let fields = Rc::new(Fields {
        logins,
        computer,
        combos,
        user_label: label(""),
        user: gtk::Entry::builder()
            .hexpand(true)
            .placeholder_text("From SSH config or ask when connecting")
            .build(),
        identity: gtk::Entry::builder()
            .hexpand(true)
            .placeholder_text("Your SSH keys and agent")
            .build(),
        window: gtk::CheckButton::builder()
            .label("_Window (1:1)")
            .use_underline(true)
            .group(&full_screen)
            .build(),
        full_screen,
        resolution: dropdown(Display::resolution_names()),
        scale: dropdown(Display::scale_names()),
        vp8: gtk::CheckButton::with_mnemonic(&connections::VP8_LABEL.replace("VP8", "_VP8")),
        glass: gtk::CheckButton::with_mnemonic("Enable glass effec_ts"),
        bar: gtk::CheckButton::with_mnemonic(
            "Show the connection _bar in full screen",
        ),
        keys: gtk::DropDown::from_strings(&key_names),
        clipboard: gtk::CheckButton::with_mnemonic("C_lipboard and files"),
        speed: gtk::DropDown::from_strings(&speed_names),
        remote_command: gtk::Entry::builder()
            .placeholder_text(connections::DEFAULT_COMMAND)
            .hexpand(true)
            .build(),
        syncing: Cell::new(false),
    });
    let scale = fields.scale.clone();
    fields.resolution.connect_selected_notify(move |choice| {
        scale.set_sensitive(choice.selected() == 0);
    });
    fields.load(&fields.logins.initial);
    fields.computer_changed();
    let f = fields.clone();
    fields
        .computer
        .connect_notify_local(Some("text"), move |_, _| f.computer_changed());
    let f = fields.clone();
    fields.user.connect_changed(move |_| f.user_changed());
    let f = fields.clone();
    fields.speed.connect_selected_notify(move |speed| {
        if !f.syncing.get() {
            f.logins
                .select_profile(&f.computer.text(), speed.selected() as usize);
        }
    });
    for combo in &fields.combos {
        let f = fields.clone();
        combo.connect_changed(move |combo| {
            if let Some(entry) = combo
                .active()
                .and_then(|i| f.logins.entries.get(i as usize))
            {
                f.load(entry);
            }
        });
    }

    let banner = gtk::Box::new(gtk::Orientation::Vertical, 0);
    banner.add_css_class("rde-banner");
    let title = label("RMDE");
    title.add_css_class("rde-title");
    banner.append(&title);
    let subtitle = label("Remote desktop over SSH");
    subtitle.add_css_class("rde-subtitle");
    banner.append(&subtitle);

    // The compact view.
    let compact = grid();
    compact.set_margin_top(14);
    compact.set_margin_bottom(14);
    compact.set_margin_start(16);
    compact.set_margin_end(16);
    let computer_label = label("Co_mputer:");
    computer_label.set_mnemonic_widget(fields.combos[0].child().as_ref());
    compact.attach(&computer_label, 0, 0, 1, 1);
    compact.attach(&fields.combos[0], 1, 0, 1, 1);
    compact.attach(&label("User name:"), 0, 1, 1, 1);
    compact.attach(&fields.user_label, 1, 1, 1, 1);
    compact.attach(&note(login::ADDRESS_HINT), 1, 2, 1, 1);

    // Show Options: the tabs.
    let general = grid();
    let browse = gtk::Button::with_mnemonic("Bro_wse…");
    general.attach(&label("Computer:"), 0, 0, 1, 1);
    general.attach(&fields.combos[1], 1, 0, 2, 1);
    general.attach(&label("User name:"), 0, 1, 1, 1);
    general.attach(&fields.user, 1, 1, 2, 1);
    general.attach(&label("Identity file:"), 0, 2, 1, 1);
    general.attach(&fields.identity, 1, 2, 1, 1);
    general.attach(&browse, 2, 2, 1, 1);
    general.attach(
        &note("Leave this blank to use your SSH keys and agent.\nSSH will ask for a password if needed."),
        1,
        3,
        2,
        1,
    );
    let display = grid();
    let resolution = label("Resolution:");
    resolution.set_mnemonic_widget(Some(&fields.resolution));
    display.attach(&resolution, 0, 0, 1, 1);
    display.attach(&fields.resolution, 1, 0, 1, 1);
    let scale = label("DPI _scaling:");
    scale.set_mnemonic_widget(Some(&fields.scale));
    display.attach(&scale, 0, 1, 1, 1);
    display.attach(&fields.scale, 1, 1, 1, 1);
    let view = grid();
    view.attach(&fields.full_screen, 0, 0, 1, 1);
    view.attach(&fields.window, 1, 0, 1, 1);
    view.attach(&fields.bar, 0, 1, 2, 1);
    view.attach(&fields.glass, 0, 2, 2, 1);
    let keys = grid();
    keys.attach(
        &label("Apply key combinations (Alt+Tab, Super):"),
        0,
        0,
        1,
        1,
    );
    keys.attach(&fields.keys, 0, 1, 1, 1);
    let speed = grid();
    speed.attach(&label("Connection speed:"), 0, 0, 1, 1);
    fields.speed.set_hexpand(true);
    speed.attach(&fields.speed, 1, 0, 1, 1);
    speed.attach(
        &note("A setting is a ceiling; RMDE always adapts below it."),
        0,
        1,
        2,
        1,
    );
    speed.attach(&fields.vp8, 0, 2, 2, 1);
    speed.attach(&note(connections::VP8_HELP), 0, 3, 2, 1);
    let advanced = grid();
    advanced.attach(&label("Remote command:"), 0, 0, 1, 1);
    advanced.attach(&fields.remote_command, 1, 0, 1, 1);
    let tabs = gtk::Notebook::builder()
        .margin_top(10)
        .margin_start(16)
        .margin_end(16)
        .margin_bottom(10)
        .visible(false)
        .build();
    for (name, content) in [
        ("_General", page(&[group("Logon settings", &general)])),
        (
            "_Display",
            page(&[
                group("Remote desktop", &display),
                group("View", &view),
            ]),
        ),
        (
            "Local _Resources",
            page(&[
                group("Keyboard", &keys),
                group(
                    "Local devices and resources",
                    &column(&[fields.clipboard.upcast_ref()]),
                ),
            ]),
        ),
        (
            "_Experience",
            // Reconnection joins this tab when stall reconnect exists.
            page(&[group("Performance", &speed)]),
        ),
        ("_Advanced", page(&[group("Connection", &advanced)])),
    ] {
        tabs.append_page(&content, Some(&gtk::Label::with_mnemonic(name)));
    }

    let options = gtk::Button::with_mnemonic("Show _Options ▾");
    let connect_button = gtk::Button::with_mnemonic("_Connect");
    connect_button.add_css_class("suggested-action");
    connect_button.set_size_request(88, -1);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.add_css_class("rde-buttons");
    let spacer = gtk::Box::builder().hexpand(true).build();
    buttons.append(&options);
    buttons.append(&spacer);
    buttons.append(&connect_button);

    let layout = gtk::Box::new(gtk::Orientation::Vertical, 0);
    layout.set_width_request(500);
    for child in [
        banner.upcast_ref::<gtk::Widget>(),
        compact.upcast_ref(),
        tabs.upcast_ref(),
        buttons.upcast_ref(),
    ] {
        layout.append(child);
    }
    window.set_child(Some(&layout));
    window.set_default_widget(Some(&connect_button));

    let (shown, hidden) = (tabs.clone(), compact.clone());
    options.connect_clicked(move |button| {
        let show = !shown.is_visible();
        shown.set_visible(show);
        hidden.set_visible(!show);
        button.set_label(if show {
            "Hide _Options ▴"
        } else {
            "Show _Options ▾"
        });
    });
    let (parent, identity) = (window.clone(), fields.identity.clone());
    browse.connect_clicked(move |_| {
        // Read the selection directly. FileChooserDialog also registers
        // the identity path in the desktop's recent documents.
        let chooser = gtk::Dialog::with_buttons(
            Some("Identity file"),
            Some(&parent),
            gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
            &[
                ("_Cancel", gtk::ResponseType::Cancel),
                ("_Open", gtk::ResponseType::Accept),
            ],
        );
        let files = gtk::FileChooserWidget::new(gtk::FileChooserAction::Open);
        files.set_vexpand(true);
        chooser.content_area().append(&files);
        chooser.set_default_size(720, 480);
        chooser.set_default_response(gtk::ResponseType::Accept);
        if let Some(home) = std::env::var_os("HOME") {
            let folder = gio::File::for_path(PathBuf::from(home).join(".ssh"));
            let _ = files.set_current_folder(Some(&folder));
        }
        let identity = identity.clone();
        chooser.connect_response(move |dialog, response| {
            if response == gtk::ResponseType::Accept {
                let Some(file) = files.file() else { return };
                let Some(path) = file.path() else { return };
                if path.is_dir() {
                    let _ = files.set_current_folder(Some(&file));
                    return;
                }
                identity.set_text(&path.to_string_lossy());
            }
            dialog.destroy();
        });
        chooser.present();
    });
    let (parent, f) = (window.clone(), fields.clone());
    let connect = Rc::new(connect);
    connect_button.connect_clicked(move |_| match f.connection() {
        Ok(connection) if f.logins.user(&connection.computer).is_none() => {
            let field = gtk::Entry::builder().activates_default(true).build();
            let (name, f, connect, owner) =
                (field.clone(), f.clone(), connect.clone(), parent.clone());
            super::dialog(
                Some(&parent),
                Some(&format!("Connect to {}", connection.address())),
                "Enter your SSH user name.",
                Some(field.upcast_ref()),
                &["_Connect", "_Cancel"],
                0,
                move |answer| {
                    if answer != Some(0) {
                        return;
                    }
                    let user = name.text();
                    if !login::valid_user(user.trim()) {
                        super::dialog(
                            Some(&owner),
                            None,
                            login::USER_ERROR,
                            None,
                            &["_OK"],
                            0,
                            |_| {},
                        );
                        return;
                    }
                    let mut login = connection.clone();
                    login.computer = format!("{}@{}", user.trim(), login.computer);
                    f.load(&login);
                    connect(login);
                },
            );
        }
        Ok(connection) => connect(connection),
        Err(message) => super::dialog(Some(&parent), None, &message, None, &["_OK"], 0, |_| {}),
    });
    window.connect_close_request(move |_| {
        cancel();
        glib::Propagation::Proceed
    });
    let escape = gtk::Shortcut::new(
        gtk::ShortcutTrigger::parse_string("Escape"),
        Some(gtk::NamedAction::new("window.close")),
    );
    let shortcuts = gtk::ShortcutController::new();
    shortcuts.add_shortcut(escape);
    window.add_controller(shortcuts);
    if let Some(entry) = fields.combos[0].child() {
        entry.grab_focus();
    }
    window.present();
    window
}
