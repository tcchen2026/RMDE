// SPDX-License-Identifier: Apache-2.0
use super::{alert, checkbox, entry};
use crate::connections::{self, Connection, PROFILES};
use crate::display::Display;
use crate::login::{self, Logins};
use crate::wake::Wake;
use objc2::{
    define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, ProtocolObject},
    sel, DefinedClass, MainThreadOnly, Message,
};
use objc2_app_kit::*;
use objc2_foundation::{
    MainThreadMarker, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};
use std::{cell::Cell, sync::Arc};

pub(super) struct Fields {
    logins: Logins,
    window: Retained<NSWindow>,
    hint: Retained<NSTextField>,
    connect: Retained<NSButton>,
    expanded: Cell<bool>,
    closed: Cell<bool>,
    wake: Arc<Wake>,
    computer: Retained<NSComboBox>,
    user: Retained<NSTextField>,
    identity: Retained<NSTextField>,
    command: Retained<NSTextField>,
    profile: Retained<NSPopUpButton>,
    full: Retained<NSButton>,
    resolution: Retained<NSPopUpButton>,
    scale: Retained<NSPopUpButton>,
    glass: Retained<NSButton>,
    vp8: Retained<NSButton>,
    clipboard: Retained<NSButton>,
    selected: Cell<Option<usize>>,
}

define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "RMDEConnectionDelegate"]
    #[ivars = Fields]
    pub(super) struct Center;

    unsafe impl NSObjectProtocol for Center {}
    unsafe impl NSWindowDelegate for Center {
        #[unsafe(method(windowWillClose:))]
        fn closed(&self, _: &NSNotification) {
            self.ivars().closed.set(true);
            self.ivars().wake.notify();
        }
    }

    impl Center {
        #[unsafe(method(rmdeProfile:))]
        fn profile_changed(&self, sender: &NSPopUpButton) {
            let fields = self.ivars();
            fields.logins.select_profile(
                &fields.computer.stringValue().to_string(),
                sender.indexOfSelectedItem() as usize,
            );
        }

        #[unsafe(method(rmdeResolution:))]
        fn resolution_changed(&self, sender: &NSPopUpButton) {
            self.ivars().scale.setEnabled(sender.indexOfSelectedItem() == 0);
        }

        #[unsafe(method(rmdeToggleOptions:))]
        fn toggle(&self, _: &NSButton) {
            self.layout(!self.ivars().expanded.get());
        }
    }

    unsafe impl NSControlTextEditingDelegate for Center {
        #[unsafe(method(controlTextDidChange:))]
        fn edited(&self, _: &NSNotification) {
            let fields = self.ivars();
            fields.set_user(&fields.computer.stringValue().to_string());
        }
    }
    unsafe impl NSTextFieldDelegate for Center {}
    unsafe impl NSComboBoxDelegate for Center {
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
        self.profile
            .selectItemAtIndex(self.logins.profile_index(address) as isize);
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
        let identity = entry
            .identity
            .as_deref()
            .map(|p| p.to_string_lossy())
            .unwrap_or_default();
        self.identity.setStringValue(&NSString::from_str(&identity));
        self.command
            .setStringValue(&NSString::from_str(entry.command_field()));
        self.full.setState(isize::from(entry.fullscreen));
        let (resolution, scale) = entry.display.indices();
        self.resolution.selectItemAtIndex(resolution as isize);
        self.scale.selectItemAtIndex(scale as isize);
        self.scale.setEnabled(resolution == 0);
        self.glass.setState(isize::from(entry.glass));
        self.vp8.setState(isize::from(entry.vp8));
        self.clipboard.setState(isize::from(entry.clipboard));
    }

    fn connection(&self) -> Result<Connection, &'static str> {
        let login = self
            .logins
            .destination(&self.computer.stringValue().to_string())?;
        let mut computer = login.computer;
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
            port: login.port,
            configured_port: login.configured_port,
            identity: text(&self.identity).map(Into::into),
            remote_command: Some(connections::remote_command(
                &self.command.stringValue().to_string(),
            )),
            profile: login.profile,
            fullscreen: self.full.state() == NSControlStateValueOn,
            display: Display::selected(
                self.resolution.indexOfSelectedItem() as usize,
                self.scale.indexOfSelectedItem() as usize,
            ),
            glass: self.glass.state() == NSControlStateValueOn,
            vp8: self.vp8.state() == NSControlStateValueOn,
            clipboard: self.clipboard.state() == NSControlStateValueOn,
            ..entry.clone()
        })
    }

    fn panel(&self, mtm: MainThreadMarker, expanded: bool) -> Retained<NSView> {
        let height = if expanded { 360.0 } else { 68.0 };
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
            row(2, "Identity file", &self.identity);
            row(3, "Remote command", &self.command);
            row(4, "Network profile", &self.profile);
            row(5, "Resolution", &self.resolution);
            row(6, "DPI scaling", &self.scale);
            self.vp8.setFrame(NSRect::new(NSPoint::new(0.0, 104.0), NSSize::new(400.0, 24.0)));
            panel.addSubview(&self.vp8);
            let help = NSTextField::wrappingLabelWithString(
                &NSString::from_str(connections::VP8_HELP),
                mtm,
            );
            help.setFrame(NSRect::new(NSPoint::new(20.0, 62.0), NSSize::new(380.0, 38.0)));
            panel.addSubview(&help);
            self.full.setFrameOrigin(NSPoint::new(0.0, 30.0));
            panel.addSubview(&self.full);
            self.clipboard.setFrameSize(NSSize::new(194.0, 24.0));
            panel.addSubview(&self.clipboard);
            self.glass.setFrameSize(NSSize::new(196.0, 24.0));
            panel.addSubview(&self.glass);
        }
        panel
    }
}

impl Center {
    pub(super) fn new(
        mtm: MainThreadMarker,
        logins: Logins,
        target: &AnyObject,
        wake: Arc<Wake>,
    ) -> Retained<Self> {
        let window = super::window(mtm, NSSize::new(444.0, 178.0), false);
        window.setTitle(&NSString::from_str("RMDE Connection Center"));
        let hint = NSTextField::labelWithString(&NSString::from_str(login::ADDRESS_HINT), mtm);
        // The application delegate outlives this center and receives Connect.
        let connect = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str("Connect"),
                Some(target),
                Some(sel!(rmdeConnect:)),
                mtm,
            )
        };
        connect.setKeyEquivalent(&NSString::from_str("\r"));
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
        let profile =
            NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), entry(), false);
        for (_, name) in PROFILES {
            profile.addItemWithTitle(&NSString::from_str(name));
        }
        let popup = |labels: Vec<String>| {
            let list = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), entry(), false);
            for label in labels {
                list.addItemWithTitle(&NSString::from_str(&label));
            }
            list
        };
        let delegate = Self::alloc(mtm).set_ivars(Fields {
            window,
            hint,
            connect,
            wake,
            closed: Cell::new(false),
            expanded: Cell::new(false),
            logins,
            computer,
            profile,
            user: field(login::USER_HINT),
            identity: field("SSH keys and agent"),
            command: field(connections::DEFAULT_COMMAND),
            full: checkbox(mtm, "Full screen", 0.0, true),
            resolution: popup(Display::resolution_names()),
            scale: popup(Display::scale_names()),
            clipboard: checkbox(mtm, "Share clipboard and files", 0.0, true),
            vp8: checkbox(mtm, connections::VP8_LABEL, 0.0, true),
            glass: checkbox(mtm, "Enable glass effects", 204.0, false),
            selected: Cell::new(None),
        });
        let delegate: Retained<Self> = unsafe { msg_send![super(delegate), init] };
        let fields = delegate.ivars();
        fields.load(&fields.logins.initial);
        // The center owns the pop-up and implements the matching action.
        unsafe {
            fields.profile.setTarget(Some(&delegate));
            fields.profile.setAction(Some(sel!(rmdeProfile:)));
            fields.resolution.setTarget(Some(&delegate));
            fields.resolution.setAction(Some(sel!(rmdeResolution:)));
            fields
                .computer
                .setDelegate(Some(ProtocolObject::from_ref(&*delegate)))
        };
        fields
            .window
            .setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        delegate.layout(false);
        fields.window.center();
        delegate
    }

    pub(super) fn window(&self) -> &NSWindow {
        &self.ivars().window
    }

    pub(super) fn is_closed(&self) -> bool {
        self.ivars().closed.get()
    }

    fn layout(&self, expanded: bool) {
        let mtm = self.mtm();
        let f = self.ivars();
        f.expanded.set(expanded);
        let height = if expanded { 470.0 } else { 178.0 };
        let size = NSSize::new(444.0, height);
        let content =
            NSView::initWithFrame(NSView::alloc(mtm), NSRect::new(NSPoint::default(), size));
        let rect = |x, y, w, h| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        f.hint.setFrame(rect(22.0, height - 38.0, 400.0, 22.0));
        content.addSubview(&f.hint);
        let panel = f.panel(mtm, expanded);
        panel.setFrameOrigin(NSPoint::new(22.0, 62.0));
        content.addSubview(&panel);
        let toggle = if expanded {
            "Hide Options"
        } else {
            "Show Options"
        };
        let options = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(toggle),
                Some(self),
                Some(sel!(rmdeToggleOptions:)),
                mtm,
            )
        };
        options.setFrame(rect(14.0, 13.0, 142.0, 32.0));
        let cancel = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str("Cancel"),
                Some(&f.window),
                Some(sel!(performClose:)),
                mtm,
            )
        };
        cancel.setKeyEquivalent(&NSString::from_str("\u{1b}"));
        cancel.setFrame(rect(224.0, 13.0, 100.0, 32.0));
        f.connect.setFrame(rect(322.0, 13.0, 108.0, 32.0));
        content.addSubview(&options);
        content.addSubview(&cancel);
        content.addSubview(&f.connect);
        f.window.setContentSize(size);
        f.window.setContentView(Some(&content));
        f.window.setInitialFirstResponder(Some(&f.computer));
        f.window.recalculateKeyViewLoop();
        let _ = f.window.makeFirstResponder(Some(&f.computer));
    }

    pub(super) fn connection(&self) -> Option<Connection> {
        let fields = self.ivars();
        let connection = match fields.connection() {
            Ok(c) => c,
            Err(error) => {
                fields.hint.setStringValue(&NSString::from_str(error));
                return None;
            }
        };
        if fields.logins.user(&connection.computer).is_none() {
            let mtm = self.mtm();
            let title = format!("Connect to {}", connection.address());
            let prompt = alert(
                mtm,
                &title,
                "Enter your SSH user name.",
                &["Connect", "Cancel"],
            );
            let user = NSTextField::initWithFrame(NSTextField::alloc(mtm), entry());
            user.setPlaceholderString(Some(&NSString::from_str("User name")));
            prompt.setAccessoryView(Some(&user));
            prompt.window().setInitialFirstResponder(Some(&user));
            let center = self.retain();
            super::sheet(&fields.window, &prompt, move |answer| {
                if answer != NSAlertFirstButtonReturn || center.is_closed() {
                    return;
                }
                let fields = center.ivars();
                let name = user.stringValue().to_string();
                if !login::valid_user(name.trim()) {
                    fields
                        .hint
                        .setStringValue(&NSString::from_str(login::USER_ERROR));
                    return;
                }
                fields.user.setStringValue(&NSString::from_str(name.trim()));
                // The button has a fixed target and a matching rmdeConnect: selector.
                unsafe { fields.connect.performClick(None) };
            });
            return None;
        }
        Some(connection)
    }
}
