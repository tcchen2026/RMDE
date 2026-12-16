// SPDX-License-Identifier: Apache-2.0
use super::metal::Renderer;
use crate::connections::{self, Connection};
use crate::macos_input::{evdev, wheel, Placement};
use crate::{secrets, termination, wake::Wake};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadOnly};
use objc2_app_kit::*;
use objc2_foundation::*;
use objc2_metal::{MTLClearColor, MTLPixelFormat};
use objc2_metal_kit::MTKView;
use rdcore::{Cursor, DesktopSize, Field, Purpose, Session, State};
use std::cell::{Cell, RefCell};
use std::sync::Arc;

pub(super) struct DesktopState {
    renderer: RefCell<Renderer>,
    placement: Cell<Option<Placement>>,
    session: Arc<Session>,
    connection: Connection,
    wake: Arc<Wake>,
    handle: Retained<NSFileHandle>,
    broker: Option<secrets::Broker>,
    logins: Cell<u32>,
    attached: Cell<bool>,
    frames: Cell<u64>,
    requested: Cell<Option<DesktopSize>>,
    failure: RefCell<Option<String>>,
    modifiers: Cell<u128>,
    wheel: Cell<(f64, f64)>,
    field: Cell<Option<Field>>,
    marked: Cell<NSRange>,
    selection: Cell<NSRange>,
    preedit: Retained<NSTextField>,
    committed: Cell<bool>,
    cursor_revision: Cell<u64>,
    cursor: RefCell<Retained<NSCursor>>,
    transfer: Cell<Option<u8>>,
    clipboard_version: Cell<Option<isize>>,
}

// AppKit owns event delivery. Both delegates and all view state stay on
// the main thread. Worker threads communicate only through the wake socket.
define_class!(
    #[unsafe(super(MTKView, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RMDEDesktopView"]
    #[ivars = DesktopState]
    pub(super) struct Desktop;

    unsafe impl NSObjectProtocol for Desktop {}

    unsafe impl NSWindowDelegate for Desktop {
        #[unsafe(method(windowWillClose:))]
        fn closing(&self, _: &NSNotification) {
            let _ = self.ivars().session.release_all();
            self.stop();
        }

        #[unsafe(method(windowDidResignKey:))]
        fn blur(&self, _: &NSNotification) {
            let state = self.ivars();
            state.modifiers.set(0);
            self.clear_input();
            let _ = state.session.release_all();
        }

        #[unsafe(method(windowDidResize:))]
        fn resized(&self, _: &NSNotification) {
            if !self.inLiveResize() { self.resize_desktop(); }
        }

        #[unsafe(method(windowDidEndLiveResize:))]
        fn resized_live(&self, _: &NSNotification) { self.resize_desktop(); }

        #[unsafe(method(windowDidChangeBackingProperties:))]
        fn changed_scale(&self, _: &NSNotification) { self.resize_desktop(); }
    }

    impl Desktop {
        #[unsafe(method(rmdeUpdate:))]
        fn notified(&self, _: &NSNotification) {
            self.ivars().wake.drain();
            self.arm();
            self.update();
        }

        #[unsafe(method(drawRect:))]
        fn paint(&self, _: NSRect) {
            let state = self.ivars();
            let result = state.renderer.borrow_mut().draw(self, &state.session, state.connection.fit);
            match result {
                Ok(Some(p)) => state.placement.set(Some(p)),
                Ok(None) => {}
                Err(error) => self.fail(error),
            }
        }

        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool { true }
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_keys(&self) -> bool { true }

        #[unsafe(method(resetCursorRects))]
        fn cursor_rects(&self) {
            self.addCursorRect_cursor(self.bounds(), &self.ivars().cursor.borrow());
        }

        #[unsafe(method(mouseMoved:))]
        fn moved(&self, event: &NSEvent) { self.motion(event, false); }
        #[unsafe(method(mouseDragged:))]
        fn dragged(&self, event: &NSEvent) { self.motion(event, true); }
        #[unsafe(method(rightMouseDragged:))]
        fn right_dragged(&self, event: &NSEvent) { self.motion(event, true); }
        #[unsafe(method(otherMouseDragged:))]
        fn other_dragged(&self, event: &NSEvent) { self.motion(event, true); }
        #[unsafe(method(mouseDown:))]
        fn left_down(&self, event: &NSEvent) { self.button(event, true); }
        #[unsafe(method(mouseUp:))]
        fn left_up(&self, event: &NSEvent) { self.button(event, false); }
        #[unsafe(method(rightMouseDown:))]
        fn right_down(&self, event: &NSEvent) { self.button(event, true); }
        #[unsafe(method(rightMouseUp:))]
        fn right_up(&self, event: &NSEvent) { self.button(event, false); }
        #[unsafe(method(otherMouseDown:))]
        fn other_down(&self, event: &NSEvent) { self.button(event, true); }
        #[unsafe(method(otherMouseUp:))]
        fn other_up(&self, event: &NSEvent) { self.button(event, false); }

        #[unsafe(method(scrollWheel:))]
        fn scrolled(&self, event: &NSEvent) {
            let Some((x,y)) = self.point(event, false) else { return };
            let state = self.ivars();
            let precise = event.hasPreciseScrollingDeltas();
            let (mut rx, mut ry) = state.wheel.get();
            let dx = wheel(event.scrollingDeltaX(), precise, &mut rx);
            let dy = wheel(event.scrollingDeltaY(), precise, &mut ry);
            state.wheel.set((rx, ry));
            if dx != 0 || dy != 0 { let _ = state.session.wheel(x, y, dx, dy); }
        }

        #[unsafe(method(flagsChanged:))]
        fn flags(&self, event: &NSEvent) {
            let state = self.ivars();
            let code = event.keyCode();
            let Some(key) = evdev(code) else { return };
            if code == 57 {
                let _ = state.session.key(key, true);
                let _ = state.session.key(key, false);
                return;
            }
            let bit = 1u128 << code;
            let mask = match code {
                54 | 55 => NSEventModifierFlags::Command,
                56 | 60 => NSEventModifierFlags::Shift,
                58 | 61 => NSEventModifierFlags::Option,
                59 | 62 => NSEventModifierFlags::Control,
                _ => return,
            };
            // A release can be the first event after regaining focus.
            let held = if event.modifierFlags().contains(mask) {
                state.modifiers.get() ^ bit
            } else {
                state.modifiers.get() & !bit
            };
            state.modifiers.set(held);
            let _ = state.session.key(key, held & bit != 0);
        }

        #[unsafe(method(keyDown:))]
        fn pressed(&self, event: &NSEvent) {
            self.offer_clipboard();
            let state = self.ivars();
            let shortcuts = NSEventModifierFlags::Control | NSEventModifierFlags::Command;
            if state.field.get().is_some() && !event.modifierFlags().intersects(shortcuts) {
                state.committed.set(false);
                let composing = self.hasMarkedText();
                self.interpretKeyEvents(&NSArray::from_slice(&[event]));
                if composing || self.hasMarkedText() || state.committed.get() { return; }
            }
            if let Some(key) = evdev(event.keyCode()) { let _ = state.session.key(key, true); }
        }

        #[unsafe(method(keyUp:))]
        fn released(&self, event: &NSEvent) {
            if let Some(key) = evdev(event.keyCode()) { let _ = self.ivars().session.key(key, false); }
        }
    }

    unsafe impl NSTextInputClient for Desktop {
        #[unsafe(method(insertText:replacementRange:))]
        fn insert_text(&self, text: &AnyObject, _: NSRange) {
            self.unmarkText();
            let state = self.ivars();
            if let Some(s) = plain_text(text) {
                if !s.is_empty() && state.field.get().is_some() {
                    state.committed.set(state.session.text(&s.to_string()).is_ok());
                }
            }
        }

        // Unhandled commands such as Return and arrows travel as physical keys.
        #[unsafe(method(doCommandBySelector:))]
        fn command(&self, _: Sel) {}

        #[unsafe(method(setMarkedText:selectedRange:replacementRange:))]
        fn marked(&self, text: &AnyObject, selection: NSRange, _: NSRange) {
            let state = self.ivars();
            let Some(text) = plain_text(text).filter(|s| s.length() != 0 && state.field.get().is_some()) else {
                self.unmarkText();
                return;
            };
            state.marked.set(NSRange::new(0, text.length()));
            state.selection.set(selection);
            state.preedit.setStringValue(&text);
            state.preedit.sizeToFit();
            self.position_preedit();
            state.preedit.setHidden(false);
        }

        #[unsafe(method(unmarkText))]
        fn unmark(&self) {
            self.ivars().marked.set(NSRange::new(0, 0));
            self.ivars().selection.set(NSRange::new(0, 0));
            self.ivars().preedit.setHidden(true);
            self.ivars().preedit.setStringValue(ns_string!(""));
        }

        #[unsafe(method(hasMarkedText))]
        fn has_marked(&self) -> bool { self.ivars().marked.get().length != 0 }

        #[unsafe(method(markedRange))]
        fn marked_range(&self) -> NSRange {
            if self.hasMarkedText() { self.ivars().marked.get() } else { NSRange::new(NSNotFound as usize, 0) }
        }

        #[unsafe(method(selectedRange))]
        fn selected_range(&self) -> NSRange { self.ivars().selection.get() }

        #[unsafe(method_id(attributedSubstringForProposedRange:actualRange:))]
        fn substring(&self, _: NSRange, _: NSRangePointer) -> Option<Retained<NSAttributedString>> { None }

        #[unsafe(method_id(validAttributesForMarkedText))]
        fn attributes(&self) -> Retained<NSArray<NSAttributedStringKey>> { NSArray::new() }

        #[unsafe(method(characterIndexForPoint:))]
        fn index(&self, _: NSPoint) -> usize { NSNotFound as usize }

        #[unsafe(method(firstRectForCharacterRange:actualRange:))]
        fn caret(&self, range: NSRange, actual: NSRangePointer) -> NSRect {
            // AppKit supplies a writable range or null.
            if !actual.is_null() { unsafe { actual.write(range) }; }
            let (Some(rect), Some(window)) = (self.caret_rect(), self.window()) else {
                return NSRect::default();
            };
            window.convertRectToScreen(self.convertRect_toView(rect, None))
        }
    }
);

fn plain_text(value: &AnyObject) -> Option<Retained<NSString>> {
    if let Some(text) = value.downcast_ref::<NSAttributedString>() {
        Some(text.string())
    } else {
        value.downcast_ref::<NSString>().map(|s| s.copy())
    }
}

impl Desktop {
    pub(super) fn new(
        mtm: MainThreadMarker,
        size: NSSize,
        renderer: Renderer,
        connection: Connection,
        session: Arc<Session>,
        wake: Arc<Wake>,
        broker: Option<secrets::Broker>,
    ) -> Retained<Self> {
        let device = renderer.device.clone();
        let preedit = NSTextField::labelWithString(ns_string!(""), mtm);
        preedit.setDrawsBackground(true);
        preedit.setHidden(true);
        let handle = NSFileHandle::initWithFileDescriptor_closeOnDealloc(
            NSFileHandle::alloc(),
            wake.fd(),
            false,
        );
        let this = Self::alloc(mtm).set_ivars(DesktopState {
            renderer: RefCell::new(renderer),
            placement: Cell::default(),
            connection,
            session,
            handle,
            wake,
            broker,
            logins: Cell::default(),
            attached: Cell::default(),
            failure: RefCell::default(),
            frames: Cell::default(),
            requested: Cell::default(),
            field: Cell::default(),
            modifiers: Cell::default(),
            wheel: Cell::default(),
            committed: Cell::default(),
            marked: Cell::new(NSRange::new(0, 0)),
            selection: Cell::new(NSRange::new(0, 0)),
            preedit,
            cursor_revision: Cell::default(),
            cursor: RefCell::new(NSCursor::arrowCursor()),
            transfer: Cell::new(None),
            clipboard_version: Cell::default(),
        });
        let frame = NSRect::new(NSPoint::default(), size);
        // MTKView's designated initializer returns an owned view.
        let view: Retained<Self> =
            unsafe { msg_send![super(this), initWithFrame: frame, device: &*device] };
        view.setColorPixelFormat(MTLPixelFormat::BGRA8Unorm);
        view.setPaused(true);
        view.setEnableSetNeedsDisplay(true);
        view.setClearColor(MTLClearColor {
            red: 0.0,
            green: 0.0,
            blue: 0.0,
            alpha: 1.0,
        });
        view.addSubview(&view.ivars().preedit);
        view
    }

    pub(super) fn listen(&self) {
        // Register on the app thread so the notification returns here.
        unsafe {
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                self,
                sel!(rmdeUpdate:),
                Some(NSFileHandleDataAvailableNotification),
                Some(&self.ivars().handle),
            );
        }
        self.arm();
    }

    fn arm(&self) {
        let modes = NSArray::from_slice(&[unsafe { NSRunLoopCommonModes }]);
        self.ivars()
            .handle
            .waitForDataInBackgroundAndNotifyForModes(Some(&modes));
    }

    pub(super) fn unlisten(&self) {
        unsafe {
            NSNotificationCenter::defaultCenter().removeObserver(self);
        }
        self.ivars().wake.notify();
    }

    pub(super) fn failure(&self) -> Option<String> {
        self.ivars().failure.take()
    }

    fn fail(&self, error: String) {
        self.ivars().failure.replace(Some(error));
        self.stop();
    }

    fn stop(&self) {
        let app = NSApplication::sharedApplication(self.mtm());
        app.stop(None);
        // stop: alone cannot wake a nextEvent call blocked in the run loop.
        if let Some(event) = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
            NSEventType::ApplicationDefined, NSPoint::default(), NSEventModifierFlags::empty(), 0.0, 0, None, 0, 0, 0) {
            app.postEvent_atStart(&event, true);
        }
    }

    fn point(&self, event: &NSEvent, clamp: bool) -> Option<(i32, i32)> {
        let local = self.convertPoint_fromView(event.locationInWindow(), None);
        let pixel = self.convertPointToBacking(local);
        self.ivars().placement.get()?.point(pixel.x, pixel.y, clamp)
    }

    fn motion(&self, event: &NSEvent, drag: bool) {
        if let Some((x, y)) = self.point(event, drag) {
            let _ = self.ivars().session.pointer_move(x, y);
        }
    }

    fn button(&self, event: &NSEvent, pressed: bool) {
        if pressed { self.offer_clipboard(); }
        let Some((x, y)) = self.point(event, !pressed) else {
            return;
        };
        let code = match event.buttonNumber() {
            0 => 272,
            1 => 273,
            2 => 274,
            _ => return,
        };
        let _ = self.ivars().session.pointer_button(x, y, code, pressed);
    }

    fn resize_desktop(&self) {
        self.setNeedsDisplay(true);
        let state = self.ivars();
        if state.connection.fit || !state.attached.get() {
            return;
        }
        let size = self.convertRectToBacking(self.bounds()).size;
        if size.width < 1.0 || size.height < 1.0 {
            return;
        }
        let target = DesktopSize::fit(size.width as u32, size.height as u32);
        let status = state.session.status();
        if status.resize
            && state.requested.get() != Some(target)
            && ((status.width, status.height) == (target.width, target.height)
                || state.session.desktop_size(target).is_ok())
        {
            state.requested.set(Some(target));
        }
    }

    /// Check the pasteboard before forwarding input, including menu clicks.
    /// The desktop does not need a polling timer while idle.
    fn offer_clipboard(&self) {
        let state = self.ivars();
        if !state.connection.clipboard || !state.attached.get() {
            return;
        }
        let board = NSPasteboard::generalPasteboard();
        let version = board.changeCount();
        if state.clipboard_version.replace(Some(version)) == Some(version) {
            return;
        }
        let types = NSArray::from_slice(&[unsafe { NSPasteboardTypeString }]);
        let available = !super::file_transfer::has_files()
            && board.availableTypeFromArray(&types).is_some();
        let _ = state.session.clipboard_changed(available);
    }

    fn clear_input(&self) {
        self.unmarkText();
        if let Some(context) = self.inputContext() {
            context.discardMarkedText();
        }
    }

    fn caret_rect(&self) -> Option<NSRect> {
        let p = self.ivars().placement.get()?;
        let rect = p.caret(self.ivars().field.get()?.rect);
        Some(self.convertRectFromBacking(NSRect::new(
            NSPoint::new(rect.0, rect.1),
            NSSize::new(rect.2, rect.3),
        )))
    }

    fn position_preedit(&self) {
        if let Some(rect) = self.caret_rect() {
            let label = &self.ivars().preedit;
            let max_x = (self.bounds().size.width - label.frame().size.width).max(0.0);
            label.setFrameOrigin(NSPoint::new(rect.origin.x.clamp(0.0, max_x), rect.origin.y));
        }
    }

    fn update(&self) {
        if termination::requested() {
            return self.stop();
        }
        let Some(window) = self.window() else { return };
        let state = self.ivars();
        let session = &state.session;
        let status = session.status();
        match status.state {
            State::Connecting => {
                if let Some(request) = session.take_connect_prompt() {
                    let prompt = connections::connect_prompt(request, &state.connection.address());
                    let mut buttons = vec!["Cancel"];
                    buttons.extend_from_slice(prompt.actions);
                    let confirm = super::alert(self.mtm(), &prompt.title, &prompt.message, &buttons);
                    let answer = confirm.runModal();
                    let button = if answer == NSAlertSecondButtonReturn {
                        Some(0)
                    } else if answer == NSAlertThirdButtonReturn {
                        Some(1)
                    } else {
                        None
                    };
                    if !connections::answer_prompt(request, session, button) {
                        self.stop();
                    }
                }
                return;
            }
            State::Closed if status.reason == "user_disconnect" => return self.stop(),
            State::Closed if status.reason == "replaced_by_new_login" => {
                let (heading, message) = connections::takeover_notice(state.connection.host());
                return self.fail(format!("{heading}\n\n{message}"));
            }
            State::Closed => {
                let log = session.ssh_log();
                let message = log.lines()
                    .rev()
                    .find(|s| !s.is_empty())
                    .unwrap_or(&status.reason);
                return self.fail(format!(
                    "Disconnected from {}.\n{message}",
                    state.connection.host()
                ));
            }
            State::Attached => {}
        }
        super::file_transfer::handle(self.mtm(), &state.connection.computer, session);
        let first = !state.attached.replace(true);
        let logins = session.lanes().logins;
        if first || logins > state.logins.get() {
            if let Some(b) = &state.broker {
                b.confirm();
            }
        }
        state.logins.set(logins);
        let percent = crate::file_transfer::percent(session);
        if state.transfer.replace(percent) != percent || first {
            let host = state.connection.host();
            let title = match percent {
                Some(n) => format!("{host} (file transfer {n}%) — RMDE"),
                None => format!("{host} — RMDE"),
            };
            window.setTitle(&NSString::from_str(&title));
        }
        if first {
            if let Some(path) = connections::path() {
                let _ = connections::remember(&path, &state.connection);
            }
            self.offer_clipboard();
            self.resize_desktop();
        }
        let field = session.field().filter(|f| f.purpose != Purpose::Password);
        if state.field.replace(field) != field {
            if field.is_none() {
                self.clear_input();
            } else if self.hasMarkedText() {
                self.position_preedit();
            }
            if let Some(context) = self.inputContext() {
                context.invalidateCharacterCoordinates();
            }
        }
        if let Some(action) = session.clipboard_action() {
            let board = NSPasteboard::generalPasteboard();
            match action {
                rdcore::ClipboardAction::Copy(text) => {
                    board.clearContents();
                    board.setString_forType(&NSString::from_str(&text), unsafe { NSPasteboardTypeString });
                    state.clipboard_version.set(Some(board.changeCount()));
                }
                rdcore::ClipboardAction::Paste(version) => {
                    self.offer_clipboard();
                    let text = if !super::file_transfer::has_files() {
                        board.stringForType(unsafe { NSPasteboardTypeString }).map(|s| s.to_string())
                    } else {
                        None
                    };
                    let _ = session.clipboard_answer(version, text.as_deref());
                }
            }
        }
        if let Some((revision, cursor, pixels)) = session.cursor(state.cursor_revision.get()) {
            state.cursor_revision.set(revision);
            state.cursor.replace(cursor_shape(cursor, pixels));
            window.invalidateCursorRectsForView(self);
        }
        if state.frames.replace(status.media_frames) != status.media_frames {
            self.setNeedsDisplay(true);
        }
    }
}

#[allow(deprecated)]
fn cursor_shape(cursor: Cursor, pixels: Option<Vec<u8>>) -> Retained<NSCursor> {
    match cursor {
        Cursor::Shape(name) => match name.as_str() {
            "text" | "vertical-text" => NSCursor::IBeamCursor(),
            "pointer" => NSCursor::pointingHandCursor(),
            "grab" => NSCursor::openHandCursor(),
            "grabbing" => NSCursor::closedHandCursor(),
            "crosshair" => NSCursor::crosshairCursor(),
            "not-allowed" => NSCursor::operationNotAllowedCursor(),
            "ew-resize" | "e-resize" | "w-resize" => NSCursor::resizeLeftRightCursor(),
            "ns-resize" | "n-resize" | "s-resize" => NSCursor::resizeUpDownCursor(),
            _ => NSCursor::arrowCursor(),
        },
        Cursor::Hidden => image_cursor(1, 1, 0, 0, &[0; 4]).unwrap_or_else(NSCursor::arrowCursor),
        Cursor::Image {
            w, h, hot_x, hot_y, ..
        } => pixels
            .and_then(|p| image_cursor(w, h, hot_x, hot_y, &p))
            .unwrap_or_else(NSCursor::arrowCursor),
    }
}

fn image_cursor(w: u32, h: u32, x: i32, y: i32, pixels: &[u8]) -> Option<Retained<NSCursor>> {
    let row = w as usize * 4;
    if pixels.len() != row * h as usize {
        return None;
    }
    // Null planes ask AppKit to own the premultiplied RGBA storage.
    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(), std::ptr::null_mut(), w as isize, h as isize,
            8, 4, true, false, NSDeviceRGBColorSpace, row as isize, 32,
        )?
    };
    let buffer = rep.bitmapData();
    if buffer.is_null() || rep.bytesPerRow() != row as isize {
        return None;
    }
    unsafe { std::ptr::copy_nonoverlapping(pixels.as_ptr(), buffer, pixels.len()) };
    let image = NSImage::initWithSize(NSImage::alloc(), NSSize::new(w.into(), h.into()));
    image.addRepresentation(&rep);
    Some(NSCursor::initWithImage_hotSpot(
        NSCursor::alloc(),
        &image,
        NSPoint::new(x.into(), y.into()),
    ))
}
