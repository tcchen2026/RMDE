// SPDX-License-Identifier: Apache-2.0
//! One AppKit run loop, one connection center and independent desktop windows.
use super::{alert, connection_dialog::Center, metal::Renderer, view::Desktop};
use crate::{
    bbr,
    cli::Options,
    connections::{self, Connection},
    control,
    login::Logins,
    secrets, termination,
    wake::Wake,
};
use objc2::{
    define_class, msg_send, rc::Retained, runtime::ProtocolObject, sel, AnyThread, DefinedClass,
    MainThreadOnly,
};
use objc2_app_kit::*;
use objc2_foundation::*;
use rdcore::{Session, Target};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::JoinHandle,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(super) struct AppState {
    defaults: Connection,
    ssh: Target,
    center: RefCell<Option<Retained<Center>>>,
    // IDs never move to another window, even if the Dock menu stays open.
    windows: RefCell<BTreeMap<isize, DesktopWindow>>,
    next_id: Cell<isize>,
    control_file: RefCell<Option<PathBuf>>,
    controlled: bool,
    wake: Arc<Wake>,
    handle: Retained<NSFileHandle>,
    closing: Cell<bool>,
    workers: RefCell<Vec<JoinHandle<()>>>,
}

struct DesktopWindow {
    window: Retained<NSWindow>,
    view: Retained<Desktop>,
    controller: Option<Controller>,
    pending: Arc<AtomicBool>,
}

struct Controller {
    stopped: Arc<AtomicBool>,
    wake: Arc<Wake>,
    thread: JoinHandle<std::io::Result<()>>,
}

define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "RMDEApplicationDelegate"]
    #[ivars = AppState]
    pub(super) struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSApplicationDelegate for Delegate {
        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn terminate_after_close(&self, _: &NSApplication) -> bool { false }

        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn reopen(&self, _: &NSApplication, visible: bool) -> bool {
            if !visible || self.ivars().windows.borrow().is_empty() {
                self.show_center();
                false
            } else {
                true
            }
        }

        #[unsafe(method_id(applicationDockMenu:))]
        fn dock_menu(&self, _: &NSApplication) -> Option<Retained<NSMenu>> {
            let menu = NSMenu::new(self.mtm());
            menu.setAutoenablesItems(false);
            // AppKit keeps these targets weak. The delegate lives for the entire run loop.
            unsafe {
                let center = menu.addItemWithTitle_action_keyEquivalent(
                    ns_string!("Connection Center"), Some(sel!(rmdeCenter:)), ns_string!(""));
                center.setTarget(Some(self));
                let mut first = true;
                for (&id, desktop) in self.ivars().windows.borrow().iter() {
                    if desktop.ended() { continue; }
                    if first {
                        menu.addItem(&NSMenuItem::separatorItem(self.mtm()));
                        first = false;
                    }
                    let title = NSString::from_str(&desktop.view.connection().address());
                    let item = menu.addItemWithTitle_action_keyEquivalent(
                        &title, Some(sel!(rmdeSelect:)), ns_string!(""));
                    item.setTarget(Some(self));
                    item.setTag(id);
                    item.setState(isize::from(desktop.window.isMainWindow()));
                }
            }
            Some(menu)
        }

        #[unsafe(method(applicationWillTerminate:))]
        fn terminate(&self, _: &NSNotification) {
            self.shutdown();
        }
    }

    impl Delegate {
        #[unsafe(method(rmdeCenter:))]
        fn new_connection(&self, _: &NSMenuItem) {
            self.show_center();
        }

        #[unsafe(method(rmdeSelect:))]
        fn select(&self, sender: &NSMenuItem) {
            let window = self.ivars().windows.borrow().get(&sender.tag())
                .filter(|d| !d.ended()).map(|d| d.window.clone());
            if let Some(window) = window {
                front(&window);
            }
        }

        #[unsafe(method(rmdeConnect:))]
        fn connect(&self, _: &NSButton) {
            let center = self.ivars().center.borrow().clone();
            let Some(center) = center.filter(|c| !c.is_closed()) else { return };
            let Some(connection) = center.connection() else { return };
            match self.open(connection) {
                Ok(()) => center.window().close(),
                Err(e) => {
                    let notice = alert(self.mtm(), "RMDE", &e.to_string(), &["OK"]);
                    notice.beginSheetModalForWindow_completionHandler(center.window(), None);
                }
            }
        }

        #[unsafe(method(rmdeUpdate:))]
        fn notified(&self, _: &NSNotification) {
            self.ivars().wake.drain();
            self.update();
            if !self.ivars().closing.get() {
                self.arm();
            }
        }
    }
);

fn front(window: &NSWindow) {
    super::activate(&NSApplication::sharedApplication(window.mtm()));
    if window.isMiniaturized() {
        window.deminiaturize(None);
    }
    window.makeKeyAndOrderFront(None);
}

impl Delegate {
    fn show_center(&self) {
        let state = self.ivars();
        if state.closing.get() {
            return;
        }
        let existing = state.center.borrow().clone();
        if let Some(center) = existing.filter(|c| !c.is_closed()) {
            return front(center.window());
        }
        let logins = Logins::load(
            connections::path().as_deref(),
            state.ssh.ssh_config.as_deref(),
            state.defaults.clone(),
        );
        let center = Center::new(self.mtm(), logins, self, state.wake.clone());
        state.center.replace(Some(center.clone()));
        front(center.window());
    }

    fn open(&self, connection: Connection) -> Result<()> {
        let state = self.ivars();
        let id = state
            .next_id
            .get()
            .checked_add(1)
            .ok_or("Too many windows.")?;
        let mtm = self.mtm();
        let screen = NSScreen::mainScreen(mtm).ok_or("No display available")?;
        let area = screen.visibleFrame().size;
        let size = screen.frame().size;
        let scale = screen.backingScaleFactor();
        let desktop = connection.display.desktop(
            (size.width * scale).round() as u32,
            (size.height * scale).round() as u32,
            scale,
        );
        let initial = NSSize::new(
            (f64::from(desktop.width) / scale).min((area.width * 0.9).floor()),
            (f64::from(desktop.height) / scale).min((area.height * 0.9).floor()),
        );
        let window = super::window(mtm, initial, true);
        let renderer = Renderer::new()?;
        let mut target = connection.target(&state.ssh)?;
        target.desktop_size = Some(desktop);
        target.askpass = Some(std::env::current_exe()?);
        let broker = secrets::Broker::start().ok();
        if let Some(broker) = &broker {
            target.askpass_env = broker.env();
        }

        // A command-line controller stays with the first desktop. Switching
        // the key window must never redirect control input or credentials.
        let control = state
            .control_file
            .borrow()
            .as_ref()
            .map(|path| {
                let wake = Arc::new(Wake::new()?);
                control::Server::create(path, wake.clone()).map(|server| (server, wake))
            })
            .transpose()?;
        let ui = state.wake.clone();
        let listener = control.as_ref().map(|(_, wake)| wake.clone());
        let pending = Arc::new(AtomicBool::new(true));
        let changed = pending.clone();
        let session = Arc::new(Session::connect(
            target,
            Arc::new(move || {
                if !changed.swap(true, Ordering::AcqRel) {
                    ui.notify();
                }
                if let Some(wake) = &listener {
                    wake.notify();
                }
            }),
        )?);
        let controller = control.map(|(server, wake)| {
            state.control_file.take();
            let stopped = Arc::new(AtomicBool::new(false));
            let done = stopped.clone();
            let ui = state.wake.clone();
            let sessions = Mutex::new(session.clone());
            let thread = std::thread::spawn(move || {
                let result = server.run_until(&sessions, false, || done.load(Ordering::Acquire));
                done.store(true, Ordering::Release);
                ui.notify();
                result
            });
            Controller {
                stopped,
                wake,
                thread,
            }
        });
        let view = Desktop::new(
            mtm,
            initial,
            renderer,
            connection.clone(),
            session,
            state.wake.clone(),
            broker,
        );
        window.setTitle(&NSString::from_str(&format!(
            "Connecting to {}…",
            connection.address()
        )));
        let scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            NSRect::new(NSPoint::default(), initial),
        );
        scroll.setBackgroundColor(&NSColor::blackColor());
        scroll.setAutohidesScrollers(true);
        // Wheel input belongs to the remote application. Keep local scrollbars accessible.
        scroll.setScrollerStyle(NSScrollerStyle::Legacy);
        scroll.setHasVerticalScroller(true);
        scroll.setHasHorizontalScroller(true);
        scroll.setDocumentView(Some(&view));
        window.setContentView(Some(&scroll));
        window.setDelegate(Some(ProtocolObject::from_ref(&*view)));
        window.setAcceptsMouseMovedEvents(true);
        window.center();
        state.next_id.set(id);
        state.windows.borrow_mut().insert(
            id,
            DesktopWindow {
                window: window.clone(),
                view: view.clone(),
                controller,
                pending,
            },
        );
        front(&window);
        window.makeFirstResponder(Some(&view));
        if connection.fullscreen {
            window.toggleFullScreen(None);
        }
        state.wake.notify();
        Ok(())
    }

    fn arm(&self) {
        let modes = NSArray::from_slice(&[unsafe { NSRunLoopCommonModes }]);
        self.ivars()
            .handle
            .waitForDataInBackgroundAndNotifyForModes(Some(&modes));
    }

    fn update(&self) {
        let state = self.ivars();
        if state.closing.get() {
            return;
        }
        if state
            .center
            .borrow()
            .as_ref()
            .is_some_and(|c| c.is_closed())
        {
            state.center.take();
        }
        // Never hold a collection borrow across an AppKit callback or a sheet.
        let views: Vec<_> = state
            .windows
            .borrow()
            .iter()
            .filter_map(|(&id, w)| {
                let ended = w.ended();
                (ended || w.pending.swap(false, Ordering::AcqRel))
                    .then(|| (id, w.view.clone(), ended))
            })
            .collect();
        for (id, view, ended) in views {
            if !ended && !termination::requested() {
                view.update();
            }
            if ended || view.closing_session() {
                let closed = state.windows.borrow_mut().remove(&id);
                if let Some(desktop) = closed {
                    desktop.finish(state, !termination::requested());
                }
            }
        }
        state
            .workers
            .borrow_mut()
            .retain(|thread| !thread.is_finished());
        if termination::requested()
            || (state.controlled
                && state.center.borrow().is_none()
                && state.windows.borrow().is_empty())
        {
            let app = NSApplication::sharedApplication(self.mtm());
            self.shutdown();
            app.stop(None);
            // stop: does not wake an event loop blocked in nextEvent.
            if let Some(event) = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
                NSEventType::ApplicationDefined, NSPoint::default(), NSEventModifierFlags::empty(), 0.0, 0, None, 0, 0, 0) {
                app.postEvent_atStart(&event, true);
            }
        }
    }

    fn shutdown(&self) {
        let state = self.ivars();
        if state.closing.replace(true) {
            return;
        }
        termination::request();
        unsafe { NSNotificationCenter::defaultCenter().removeObserver(self) };
        state.wake.notify();
        let center = state.center.take();
        if let Some(center) = center {
            center.window().close();
        }
        for desktop in state.windows.take().into_values() {
            desktop.finish(state, false);
        }
        for worker in state.workers.take() {
            let _ = worker.join();
        }
    }
}

impl DesktopWindow {
    fn ended(&self) -> bool {
        self.view.closing_session() || self.ended_by_controller()
    }

    fn finish(self, app: &AppState, interactive: bool) {
        let show_advice = interactive
            && !self.ended_by_controller()
            && app.windows.borrow().is_empty()
            && app.center.borrow().is_none()
            && self.view.session().status().state == rdcore::State::Attached;
        self.window.setDelegate(None);
        if let Some(sheet) = self.window.attachedSheet() {
            self.window
                .endSheet_returnCode(&sheet, NSModalResponseCancel);
        }
        self.window.setContentView(None);
        if self.window.isVisible() || self.window.isMiniaturized() {
            self.window.close();
        }
        let session = self.view.session().clone();
        let congestion = session.tcp_congestion();
        // A slow SSH shutdown must not stop input to the other desktops.
        app.workers.borrow_mut().push(std::thread::spawn(move || {
            if let Some(control) = &self.controller {
                control.stopped.store(true, Ordering::Release);
                control.wake.notify();
            }
            session.close();
            if let Some(control) = self.controller {
                if let Ok(Err(error)) = control.thread.join() {
                    eprintln!("RMDE control connection failed: {error}");
                }
            }
        }));
        if show_advice {
            let mtm = self.view.mtm();
            if let (Some(path), Some(congestion)) = (bbr::path(), congestion) {
                let host = self.view.connection().host();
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
    }

    fn ended_by_controller(&self) -> bool {
        self.controller
            .as_ref()
            .is_some_and(|c| c.stopped.load(Ordering::Acquire))
    }
}

pub(super) fn run(mtm: MainThreadMarker, options: Options) -> Result<()> {
    let wake = Arc::new(Wake::new()?);
    termination::install(wake.notify_fd())?;
    let handle = NSFileHandle::initWithFileDescriptor_closeOnDealloc(
        NSFileHandle::alloc(),
        wake.fd(),
        false,
    );
    let mut defaults = options.connection.clone();
    if !defaults.computer.is_empty() {
        defaults = Connection::default();
    }
    let delegate = Delegate::alloc(mtm).set_ivars(AppState {
        defaults,
        ssh: options.ssh,
        controlled: options.control_file.is_some(),
        control_file: RefCell::new(options.control_file),
        center: RefCell::default(),
        windows: RefCell::default(),
        next_id: Cell::new(0),
        wake,
        handle,
        closing: Cell::default(),
        workers: RefCell::default(),
    });
    let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };
    let app = super::application(mtm, Some(&delegate));
    let state = delegate.ivars();
    if options.connection.computer.is_empty() {
        delegate.show_center();
    } else {
        delegate.open(options.connection)?;
    }
    unsafe {
        NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
            &delegate,
            sel!(rmdeUpdate:),
            Some(NSFileHandleDataAvailableNotification),
            Some(&state.handle),
        );
    }
    delegate.arm();
    state.wake.notify();
    app.run();
    delegate.shutdown();
    app.setDelegate(None);
    Ok(())
}
