// SPDX-License-Identifier: Apache-2.0
//! Native Mac front end for the desktop client.
mod connection_dialog;
mod file_transfer;
mod metal;
mod view;

use crate::{bbr, cli::Options, connections, control, secrets, termination, wake::Wake};
use objc2::{
    rc::{autoreleasepool, Retained},
    runtime::ProtocolObject,
    sel, MainThreadOnly,
};
use objc2_app_kit::*;
use objc2_foundation::{ns_string, MainThreadMarker, NSPoint, NSRect, NSSize, NSString};
use rdcore::{DesktopSize, Session};
use std::sync::{Arc, Mutex};

fn application(mtm: MainThreadMarker, helper: bool) -> Retained<NSApplication> {
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(if helper {
        NSApplicationActivationPolicy::Accessory
    } else {
        NSApplicationActivationPolicy::Regular
    });
    let menu = NSMenu::new(mtm);
    if !helper {
        let items = NSMenu::initWithTitle(NSMenu::alloc(mtm), ns_string!("RMDE"));
        // Route standard actions to the current responder chain.
        unsafe {
            items.addItemWithTitle_action_keyEquivalent(
                ns_string!("Disconnect"),
                Some(sel!(performClose:)),
                ns_string!("w"),
            );
            items.addItemWithTitle_action_keyEquivalent(
                ns_string!("Quit RMDE"),
                Some(sel!(performClose:)),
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
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    app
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
        let _app = application(mtm, true);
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

pub fn run(options: Options) -> Result<(), Box<dyn std::error::Error>> {
    autoreleasepool(|_| {
        let mtm = MainThreadMarker::new().expect("main thread");
        let app = application(mtm, false);
        let result = connect(mtm, &app, options);
        if let Err(error) = &result {
            alert(mtm, "RMDE", &error.to_string(), &["OK"]).runModal();
        }
        result
    })
}

fn connect(
    mtm: MainThreadMarker,
    app: &NSApplication,
    mut options: Options,
) -> Result<(), Box<dyn std::error::Error>> {
    if options.connection.computer.is_empty() {
        let logins = crate::login::Logins::load(
            connections::path().as_deref(),
            options.ssh.ssh_config.as_deref(),
            options.connection,
        );
        let Some(connection) = connection_dialog::show(mtm, logins) else {
            return Ok(());
        };
        options.connection = connection;
    }
    let connection = &options.connection;
    let screen = NSScreen::mainScreen(mtm).ok_or("No display available")?;
    let area = screen.visibleFrame().size;
    let initial = NSSize::new((area.width * 0.8).round(), (area.height * 0.8).round());
    let window = unsafe {
        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable
            | NSWindowStyleMask::Resizable;
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::default(), initial),
            style,
            NSBackingStoreType::Buffered,
            false,
        );
        // Rust owns the window until the session has stopped.
        window.setReleasedWhenClosed(false);
        window
    };
    let renderer = metal::Renderer::new()?;
    let wake = Arc::new(Wake::new()?);
    termination::install(wake.notify_fd())?;
    let control_wake = Arc::new(Wake::new()?);
    let server = options
        .control_file
        .map(|path| control::Server::create(&path, control_wake.clone()))
        .transpose()?;
    let ui = wake.clone();
    let controller = server.as_ref().map(|_| control_wake.clone());
    let notify = Arc::new(move || {
        ui.notify();
        if let Some(wake) = &controller {
            wake.notify();
        }
    });
    let mut target = connection.target(&options.ssh)?;
    let size = if connection.fullscreen {
        screen.frame().size
    } else {
        initial
    };
    let scale = screen.backingScaleFactor();
    target.desktop_size = Some(DesktopSize::fit(
        (size.width * scale) as u32,
        (size.height * scale) as u32,
    ));
    target.askpass = Some(std::env::current_exe()?);
    let broker = secrets::Broker::start().ok();
    if let Some(broker) = &broker {
        target.askpass_env = broker.env();
    }
    let session = Arc::new(Session::connect(target, notify)?);
    let view = view::Desktop::new(
        mtm,
        initial,
        renderer,
        connection.clone(),
        session.clone(),
        wake.clone(),
        broker,
    );
    window.setTitle(&NSString::from_str(&format!(
        "Connecting to {}…",
        connection.host()
    )));
    window.setContentView(Some(&view));
    window.setDelegate(Some(ProtocolObject::from_ref(&*view)));
    window.setAcceptsMouseMovedEvents(true);
    window.center();
    window.makeKeyAndOrderFront(None);
    window.makeFirstResponder(Some(&view));
    if connection.fullscreen {
        window.toggleFullScreen(None);
    }
    let thread = server.map(|server| {
        let sessions = Mutex::new(session.clone());
        let ui = wake.clone();
        std::thread::spawn(move || {
            let result = server.run(&sessions, false);
            termination::request();
            ui.notify();
            result
        })
    });
    view.listen();
    wake.notify();
    app.run();
    view.unlisten();
    let closed_by_user = !termination::requested();
    window.setDelegate(None);
    window.orderOut(None);
    termination::request();
    control_wake.notify();
    session.close();
    if let Some(thread) = thread {
        thread.join().map_err(|_| "Control thread failed")??;
    }
    if let Some(error) = view.failure() {
        return Err(error.into());
    }
    if closed_by_user && session.status().reason != "user_disconnect" {
        if let (Some(path), Some(congestion)) = (bbr::path(), session.tcp_congestion()) {
            let host = connection.host();
            if bbr::due(&path, host, &congestion, bbr::now()) {
                let text = format!("{host} uses TCP {congestion}. BBR on the server may help when typing while other windows update.");
                let advice = alert(mtm, "Connection performance", &text, &["OK"]);
                advice.setShowsSuppressionButton(true);
                if let Some(hide) = advice.suppressionButton() {
                    hide.setTitle(ns_string!("Don't show this again for 30 days"));
                    advice.runModal();
                    if hide.state() == NSControlStateValueOn {
                        let _ = bbr::hide(&path, host, bbr::now());
                    }
                }
            }
        }
    }
    Ok(())
}
