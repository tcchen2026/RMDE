// SPDX-License-Identifier: Apache-2.0
use super::{alert, checkbox, entry};
use crate::connections::{Connection, PROFILES};
use crate::login::{self, Logins};
use objc2::{
    define_class, msg_send, rc::Retained, runtime::ProtocolObject, DefinedClass, MainThreadOnly,
};
use objc2_app_kit::*;
use objc2_foundation::{
    MainThreadMarker, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};
use std::cell::Cell;

struct Fields {
    logins: Logins,
    computer: Retained<NSComboBox>,
    user: Retained<NSTextField>,
    port: Retained<NSTextField>,
    identity: Retained<NSTextField>,
    command: Retained<NSTextField>,
    profile: Retained<NSPopUpButton>,
    full: Retained<NSButton>,
    fit: Retained<NSButton>,
    glass: Retained<NSButton>,
    clipboard: Retained<NSButton>,
    selected: Cell<Option<usize>>,
}

define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "RMDEConnectionDelegate"]
    #[ivars = Fields]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}
    unsafe impl NSControlTextEditingDelegate for Delegate {
        #[unsafe(method(controlTextDidChange:))]
        fn edited(&self, _: &NSNotification) {
            let fields = self.ivars();
            fields.set_user(&fields.computer.stringValue().to_string());
        }
    }
    unsafe impl NSTextFieldDelegate for Delegate {}
    unsafe impl NSComboBoxDelegate for Delegate {
        #[unsafe(method(comboBoxSelectionDidChange:))]
        fn selected(&self, _: &NSNotification) {
            let fields = self.ivars();
            let index = fields.computer.indexOfSelectedItem() as usize;
            if let Some(entry) = fields.logins.entries.get(index) {
                fields.selected.set(Some(index));
                fields.load(entry);
            }
        }
    }
);

impl Fields {
    fn set_user(&self, address: &str) {
        let user = address.rsplit_once('@').map(|(user, _)| user);
        self.user.setEnabled(user.is_none());
        self.user
            .setStringValue(&NSString::from_str(user.unwrap_or_default()));
        let hint = self.logins.user(address).unwrap_or(login::USER_HINT);
        self.user
            .setPlaceholderString(Some(&NSString::from_str(hint)));
    }

    fn load(&self, entry: &Connection) {
        let address = entry.address();
        self.computer.setStringValue(&NSString::from_str(&address));
        self.set_user(&address);
        let port = entry
            .port
            .filter(|_| address.is_empty())
            .map(|p| p.to_string())
            .unwrap_or_default();
        self.port.setStringValue(&NSString::from_str(&port));
        let identity = entry
            .identity
            .as_deref()
            .map(|p| p.to_string_lossy())
            .unwrap_or_default();
        self.identity.setStringValue(&NSString::from_str(&identity));
        self.command.setStringValue(&NSString::from_str(
            entry.remote_command.as_deref().unwrap_or_default(),
        ));
        if let Some(i) = PROFILES
            .iter()
            .position(|(value, _)| *value == entry.profile)
        {
            self.profile.selectItemAtIndex(i as isize);
        }
        self.full.setState(isize::from(entry.fullscreen));
        self.fit.setState(isize::from(entry.fit));
        self.glass.setState(isize::from(entry.glass));
        self.clipboard.setState(isize::from(entry.clipboard));
    }

    fn connection(&self) -> Result<Connection, &'static str> {
        let (mut computer, port) = login::destination(
            &self.computer.stringValue().to_string(),
            &self.port.stringValue().to_string(),
        )?;
        let user = self.user.stringValue().to_string();
        if !computer.contains('@') && !user.trim().is_empty() {
            if !login::valid_user(user.trim()) {
                return Err(login::USER_ERROR);
            }
            computer = format!("{}@{computer}", user.trim());
        }
        let text = |field: &NSTextField| {
            Some(field.stringValue().to_string().trim().to_owned()).filter(|s| !s.is_empty())
        };
        let entry = self
            .selected
            .get()
            .and_then(|i| self.logins.entries.get(i))
            .unwrap_or(&self.logins.initial);
        Ok(Connection {
            computer,
            port,
            identity: text(&self.identity).map(Into::into),
            remote_command: text(&self.command),
            profile: PROFILES[self.profile.indexOfSelectedItem() as usize % PROFILES.len()].0,
            fullscreen: self.full.state() == NSControlStateValueOn,
            fit: self.fit.state() == NSControlStateValueOn,
            glass: self.glass.state() == NSControlStateValueOn,
            clipboard: self.clipboard.state() == NSControlStateValueOn,
            ..entry.clone()
        })
    }

    fn panel(&self, mtm: MainThreadMarker, expanded: bool) -> Retained<NSView> {
        let height = if expanded { 254.0 } else { 68.0 };
        let panel = NSView::initWithFrame(
            NSView::alloc(mtm),
            NSRect::new(NSPoint::default(), NSSize::new(400.0, height)),
        );
        let row = |index: u32, name: &str, field: &NSView| {
            let y = height - f64::from(index) * 32.0 - 28.0;
            let label = NSTextField::labelWithString(&NSString::from_str(name), mtm);
            label.setFrame(NSRect::new(
                NSPoint::new(0.0, y + 4.0),
                NSSize::new(112.0, 20.0),
            ));
            field.setFrame(NSRect::new(
                NSPoint::new(114.0, y),
                NSSize::new(284.0, 26.0),
            ));
            panel.addSubview(&label);
            panel.addSubview(field);
        };
        row(0, "Computer", &self.computer);
        row(1, "User name", &self.user);
        if expanded {
            row(2, "Port", &self.port);
            row(3, "Identity file", &self.identity);
            row(4, "Remote command", &self.command);
            row(5, "Network profile", &self.profile);
            self.full.setFrameOrigin(NSPoint::new(0.0, 30.0));
            self.fit.setFrameOrigin(NSPoint::new(168.0, 30.0));
            panel.addSubview(&self.full);
            panel.addSubview(&self.fit);
            self.clipboard.setFrameSize(NSSize::new(194.0, 24.0));
            panel.addSubview(&self.clipboard);
            self.glass.setFrameSize(NSSize::new(232.0, 24.0));
            panel.addSubview(&self.glass);
        }
        panel
    }
}

pub(super) fn show(mtm: MainThreadMarker, logins: Logins) -> Option<Connection> {
    let computer = NSComboBox::initWithFrame(NSComboBox::alloc(mtm), entry());
    computer.setHasVerticalScroller(true);
    computer.setNumberOfVisibleItems(9);
    for item in &logins.entries {
        // The editable combo stores NSString values.
        unsafe { computer.addItemWithObjectValue(&NSString::from_str(&item.address())) };
    }
    let field = |placeholder: &str| {
        let control = NSTextField::initWithFrame(NSTextField::alloc(mtm), entry());
        control.setPlaceholderString(Some(&NSString::from_str(placeholder)));
        control
    };
    let profile = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), entry(), false);
    for (_, name) in PROFILES {
        profile.addItemWithTitle(&NSString::from_str(name));
    }
    let delegate = Delegate::alloc(mtm).set_ivars(Fields {
        logins,
        computer,
        profile,
        user: field(login::USER_HINT),
        port: field("Auto"),
        identity: field("SSH keys and agent"),
        command: field("rdehost SSH subsystem"),
        full: checkbox(mtm, "Full screen", 0.0, true),
        fit: checkbox(mtm, "Fit to window", 0.0, false),
        clipboard: checkbox(mtm, "Share clipboard and files", 0.0, true),
        glass: checkbox(mtm, "Enable glass effects", 204.0, false),
        selected: Cell::new(None),
    });
    let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };
    let fields = delegate.ivars();
    fields.load(&fields.logins.initial);
    // AppKit holds a weak delegate. Keep it alive throughout the modal loop.
    unsafe {
        fields
            .computer
            .setDelegate(Some(ProtocolObject::from_ref(&*delegate)))
    };
    let mut expanded = false;
    let mut message = login::ADDRESS_HINT;
    loop {
        let toggle = if expanded {
            "Hide Options"
        } else {
            "Show Options"
        };
        let dialog = alert(
            mtm,
            "RMDE Connection",
            message,
            &["Connect", "Cancel", toggle],
        );
        let panel = fields.panel(mtm, expanded);
        dialog.setAccessoryView(Some(&panel));
        dialog
            .window()
            .setInitialFirstResponder(Some(&fields.computer));
        let action = dialog.runModal();
        if action == NSAlertThirdButtonReturn {
            expanded = !expanded;
            continue;
        }
        if action != NSAlertFirstButtonReturn {
            return None;
        }
        let mut connection = match fields.connection() {
            Ok(c) => c,
            Err(error) => {
                message = error;
                continue;
            }
        };
        if fields.logins.user(&connection.computer).is_none() {
            let title = format!("Connect to {}", connection.address());
            let prompt = alert(
                mtm,
                &title,
                "Enter your SSH user name.",
                &["Connect", "Cancel"],
            );
            let user = field("User name");
            prompt.setAccessoryView(Some(&user));
            prompt.window().setInitialFirstResponder(Some(&user));
            if prompt.runModal() != NSAlertFirstButtonReturn {
                continue;
            }
            let name = user.stringValue().to_string();
            if !login::valid_user(name.trim()) {
                message = login::USER_ERROR;
                continue;
            }
            connection.computer = format!("{}@{}", name.trim(), connection.computer);
        }
        return Some(connection);
    }
}
