// SPDX-License-Identifier: Apache-2.0
//! Native Mac front end for the desktop client.
mod application;
mod connection_dialog;
mod file_transfer;
mod metal;
mod view;

use crate::{cli::Options, secrets};
use objc2::{
    rc::{autoreleasepool, Retained},
    runtime::ProtocolObject,
    sel, MainThreadOnly,
};
use objc2_app_kit::*;
use objc2_foundation::{ns_string, MainThreadMarker, NSPoint, NSRect, NSSize, NSString};

fn application(
    mtm: MainThreadMarker,
    delegate: Option<&application::Delegate>,
) -> Retained<NSApplication> {
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(if delegate.is_none() {
        NSApplicationActivationPolicy::Accessory
    } else {
        NSApplicationActivationPolicy::Regular
    });
    let menu = NSMenu::new(mtm);
    if let Some(delegate) = delegate {
        app.setDelegate(Some(ProtocolObject::from_ref(delegate)));
        let items = NSMenu::initWithTitle(NSMenu::alloc(mtm), ns_string!("RMDE"));
        // Route standard actions to the current responder chain.
        unsafe {
            let center = items.addItemWithTitle_action_keyEquivalent(
                ns_string!("Connection Center"),
                Some(sel!(rmdeCenter:)),
                ns_string!("n"),
            );
            center.setTarget(Some(delegate));
            items.addItemWithTitle_action_keyEquivalent(
                ns_string!("Close Window"),
                Some(sel!(performClose:)),
                ns_string!("w"),
            );
            items.addItemWithTitle_action_keyEquivalent(
                ns_string!("Quit RMDE"),
                Some(sel!(terminate:)),
                ns_string!("q"),
            );
        }
        let item = NSMenuItem::new(mtm);
        item.setSubmenu(Some(&items));
        menu.addItem(&item);
    }
    let edit = NSMenu::initWithTitle(NSMenu::alloc(mtm), ns_string!("Edit"));
    // AppKit's field editor handles these while typing a host or password.
    unsafe {
        edit.addItemWithTitle_action_keyEquivalent(
            ns_string!("Cut"),
            Some(sel!(cut:)),
            ns_string!("x"),
        );
        edit.addItemWithTitle_action_keyEquivalent(
            ns_string!("Copy"),
            Some(sel!(copy:)),
            ns_string!("c"),
        );
        edit.addItemWithTitle_action_keyEquivalent(
            ns_string!("Paste"),
            Some(sel!(paste:)),
            ns_string!("v"),
        );
        edit.addItemWithTitle_action_keyEquivalent(
            ns_string!("Select All"),
            Some(sel!(selectAll:)),
            ns_string!("a"),
        );
    }
    let item = NSMenuItem::new(mtm);
    item.setSubmenu(Some(&edit));
    menu.addItem(&item);
    app.setMainMenu(Some(&menu));
    app.finishLaunching();
    activate(&app);
    app
}

fn activate(app: &NSApplication) {
    if objc2::available!(macos = 14.0) {
        app.activate();
    } else {
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
    }
}

fn alert(mtm: MainThreadMarker, title: &str, text: &str, buttons: &[&str]) -> Retained<NSAlert> {
    let dialog = NSAlert::new(mtm);
    dialog.setMessageText(&NSString::from_str(title));
    dialog.setInformativeText(&NSString::from_str(text));
    for title in buttons {
        dialog.addButtonWithTitle(&NSString::from_str(title));
    }
    dialog
}

fn sheet(window: &NSWindow, alert: &NSAlert, answer: impl Fn(NSModalResponse) + 'static) {
    let completion = block2::RcBlock::new(answer);
    alert.beginSheetModalForWindow_completionHandler(window, Some(&completion));
}

fn entry() -> NSRect {
    NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(320.0, 26.0))
}

fn checkbox(mtm: MainThreadMarker, title: &str, left: f64, checked: bool) -> Retained<NSButton> {
    // No target or action. The connection dialog reads the final state.
    let check = unsafe {
        NSButton::checkboxWithTitle_target_action(&NSString::from_str(title), None, None, mtm)
    };
    check.setFrame(NSRect::new(
        NSPoint::new(left, 0.0),
        NSSize::new(155.0, 24.0),
    ));
    check.setState(isize::from(checked));
    check
}

pub fn askpass(prompt: &str) -> i32 {
    let prompt = prompt.trim_end();
    let host_key = prompt.ends_with("(yes/no/[fingerprint])?") || prompt.ends_with("(yes/no)?");
    if !host_key {
        if let Some(text) = secrets::recall(prompt) {
            println!("{text}");
            return 0;
        }
    }
    autoreleasepool(|_| {
        let mtm = MainThreadMarker::new().expect("main thread");
        let _app = application(mtm, None);
        if host_key {
            // Enter must never accept an unknown host key.
            let dialog = alert(
                mtm,
                "Verify the SSH host key",
                prompt,
                &["Cancel", "Connect"],
            );
            if dialog.runModal() != NSAlertSecondButtonReturn {
                return 1;
            }
            println!("yes");
        } else {
            let dialog = alert(
                mtm,
                "RMDE sign in",
                &secrets::prompt_text(prompt),
                &["OK", "Cancel"],
            );
            let password = NSSecureTextField::initWithFrame(NSSecureTextField::alloc(mtm), entry());
            dialog.setAccessoryView(Some(&password));
            dialog.window().setInitialFirstResponder(Some(&password));
            if dialog.runModal() != NSAlertFirstButtonReturn {
                return 1;
            }
            let text = password.stringValue().to_string();
            secrets::remember(prompt, &text);
            println!("{text}");
        }
        0
    })
}

fn window(mtm: MainThreadMarker, size: NSSize, resizable: bool) -> Retained<NSWindow> {
    let mut style =
        NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Miniaturizable;
    if resizable {
        style |= NSWindowStyleMask::Resizable;
    }
    // Rust retains the window until its individual session has closed.
    unsafe {
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::default(), size),
            style,
            NSBackingStoreType::Buffered,
            false,
        );
        window.setReleasedWhenClosed(false);
        window.setTabbingMode(NSWindowTabbingMode::Disallowed);
        // The Dock menu supplies stable session names instead of transient titles.
        window.setExcludedFromWindowsMenu(true);
        window
    }
}

pub fn run(options: Options) -> Result<(), Box<dyn std::error::Error>> {
    autoreleasepool(|_| {
        let mtm = MainThreadMarker::new().expect("main thread");
        let result = application::run(mtm, options);
        if let Err(error) = &result {
            alert(mtm, "RMDE", &error.to_string(), &["OK"]).runModal();
        }
        result
    })
}
