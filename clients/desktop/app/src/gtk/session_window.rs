// SPDX-License-Identifier: Apache-2.0
//! The session window: the remote desktop at 1:1 with scrollbars, or fit
//! to the window, above a status line with the window menu; or full screen
//! with the connection bar. Input goes to the remote desktop. With
//! resize-v1, the desktop follows the window's size, or the monitor's in
//! full screen. With ime-v1, the local input method composes for the
//! remote text field. With cursor-v1, the host's cursor shape is drawn
//! locally.
use super::canvas::Canvas;
use super::connection_bar::ConnectionBar;
use crate::connections::{Connection, Keys};
use gtk::{gdk, gio, glib, prelude::*};
use gtk4 as gtk;
use rdcore::{Cursor, DesktopSize, Purpose, Session, State, Status, Target};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Repaints are coalesced to at most 60 per second.
const FRAME: Duration = Duration::from_micros(16_667);
/// One desktop_size request this long after the user stops resizing.
const RESIZE_DEBOUNCE: Duration = Duration::from_millis(300);
/// The X keycode of Pause/Break: Ctrl+Alt+Break toggles full screen.
const BREAK: u32 = 119 + 8;

type GetScrollUnit =
    unsafe extern "C" fn(*mut gtk::ffi::GtkEventControllerScroll) -> gdk::ffi::GdkScrollUnit;

/// GTK 4.8 added pixel deltas. The getter has no GObject property and
/// linking it directly would prevent startup with an older libgtk-4.
fn scroll_unit_getter() -> Option<GetScrollUnit> {
    if gtk::minor_version() < 8 {
        return None;
    }
    // The signature matches GTK's header. The linked library stays loaded.
    unsafe {
        let name = c"gtk_event_controller_scroll_get_unit";
        let symbol = libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr());
        (!symbol.is_null()).then(|| std::mem::transmute::<*mut libc::c_void, GetScrollUnit>(symbol))
    }
}

/// x, y, width and height.
type Area = (i32, i32, i32, i32);

pub struct SessionWindow {
    window: gtk::Window,
    canvas: Canvas,
    scrolled: gtk::ScrolledWindow,
    status_row: gtk::Box,
    status: gtk::Label,
    menu: gtk::MenuButton,
    bar: Rc<ConnectionBar>,
    connection: Connection,
    target: Target,
    fit: Cell<bool>,
    fullscreen: Cell<bool>,
    notify: Arc<dyn Fn() + Send + Sync>,
    /// Shared with the control thread; Reconnect replaces the session.
    sessions: Arc<Mutex<Arc<Session>>>,
    main_loop: glib::MainLoop,
    state: Cell<Option<State>>,
    shown_size: Cell<(u32, u32)>,
    /// The size last asked of the host, in HELLO or a desktop_size request.
    requested: Cell<Option<DesktopSize>>,
    resize: RefCell<Option<glib::SourceId>>,
    sized: Cell<bool>,
    quitting: Cell<bool>,
    repaint: RefCell<Option<glib::SourceId>>,
    painted: Cell<Instant>,
    pointer: Cell<(i32, i32)>,
    wheel: Cell<(f64, f64)>,
    no_wheel: Cell<bool>,
    /// Ctrl+Alt+Break was pressed; its release stays local too.
    break_down: Cell<bool>,
    transfer: Cell<Option<u8>>,
    keys: gtk::EventControllerKey,
    /// ime-v1: sees keys first while a remote field takes text, except
    /// passwords; its preedit and candidates stay local.
    im: gtk::IMMulticontext,
    /// That field's purpose and cursor, in canvas coordinates.
    field: Cell<Option<(Purpose, Area)>>,
    /// cursor-v1: the revision last shown.
    cursor: Cell<u64>,
}

/// The host's cursor, drawn locally (cursor-v1). Unknown names get the
/// default; images are premultiplied RGBA, as Wayland's.
fn remote_cursor(cursor: &Cursor, rgba: Option<Vec<u8>>) -> Option<gdk::Cursor> {
    match cursor {
        Cursor::Shape(name) => gdk::Cursor::from_name(name, None),
        Cursor::Hidden => gdk::Cursor::from_name("none", None),
        Cursor::Image {
            w, h, hot_x, hot_y, ..
        } => {
            let texture = gdk::MemoryTexture::new(
                *w as i32,
                *h as i32,
                gdk::MemoryFormat::R8g8b8a8Premultiplied,
                &glib::Bytes::from_owned(rgba?),
                *w as usize * 4,
            );
            Some(gdk::Cursor::from_texture(&texture, *hot_x, *hot_y, None))
        }
    }
}

fn first_monitor() -> Option<gdk::Monitor> {
    gdk::Display::default()?
        .monitors()
        .item(0)?
        .downcast::<gdk::Monitor>()
        .ok()
}

fn monitor_scale(monitor: &gdk::Monitor) -> f64 {
    // GTK 4.14 added fractional monitor scales.
    if gtk::minor_version() >= 14 {
        monitor.property("scale")
    } else {
        f64::from(monitor.scale_factor())
    }
}

/// The monitor's size in device pixels, as a request.
fn monitor_size(monitor: &gdk::Monitor) -> DesktopSize {
    let (area, scale) = (monitor.geometry(), monitor_scale(monitor));
    DesktopSize::fit(
        (f64::from(area.width()) * scale) as u32,
        (f64::from(area.height()) * scale) as u32,
    )
}

fn status_row() -> (gtk::Box, gtk::Label, gtk::MenuButton) {
    let status = gtk::Label::builder()
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .margin_start(6)
        .margin_end(6)
        .build();
    let menu = gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .tooltip_text("Window menu")
        .focus_on_click(false)
        .build();
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    row.add_css_class("rde-status");
    // The menu button's shadow would fall on the desktop's last row.
    row.set_overflow(gtk::Overflow::Hidden);
    row.append(&status);
    row.append(&menu);
    (row, status, menu)
}

/// The window's size and HELLO's desktop size, before anything connects.
/// A window opens at 80% of the monitor: GTK 4 has no portable work area,
/// and the margin leaves room for panels. The status line isn't part of
/// the desktop. Full screen asks for the monitor's size.
pub fn initial_size(connection: &Connection) -> ((i32, i32), DesktopSize) {
    let monitor = first_monitor();
    let (width, height) = monitor.as_ref().map_or((1024, 768), |m| {
        let area = m.geometry();
        (area.width() * 4 / 5, area.height() * 4 / 5)
    });
    let size = match &monitor {
        Some(monitor) if connection.fullscreen => monitor_size(monitor),
        _ => {
            let scale = monitor.as_ref().map_or(1.0, monitor_scale);
            let (row, _, _) = status_row();
            let (_, line, _, _) = row.measure(gtk::Orientation::Vertical, -1);
            DesktopSize::fit(
                (f64::from(width) * scale) as u32,
                (f64::from((height - line).max(0)) * scale) as u32,
            )
        }
    };
    ((width, height), size)
}

impl SessionWindow {
    /// Opens on an attached session; `size` comes from `initial_size`.
    pub fn new(
        connection: Connection,
        target: Target,
        sessions: Arc<Mutex<Arc<Session>>>,
        notify: Arc<dyn Fn() + Send + Sync>,
        main_loop: &glib::MainLoop,
        (width, height): (i32, i32),
    ) -> Rc<Self> {
        let canvas = Canvas::new(connection.fit);
        canvas.set_halign(gtk::Align::Fill);
        // Classic scrollbars: overlay ones would cover the desktop.
        let scrolled = gtk::ScrolledWindow::builder()
            .child(&canvas)
            .overlay_scrolling(false)
            .vexpand(true)
            .build();
        let (status_row, status, menu) = status_row();
        let layout = gtk::Box::new(gtk::Orientation::Vertical, 0);
        layout.append(&scrolled);
        layout.append(&status_row);
        let overlay = gtk::Overlay::builder().child(&layout).build();
        let window = gtk::Window::builder()
            .title(format!("{} - RMDE", connection.computer))
            .default_width(width)
            .default_height(height)
            .child(&overlay)
            .build();
        let bar_window = window.clone();
        let restore: Rc<RefCell<Option<Rc<Self>>>> = Rc::default();
        let (restored, closed) = (restore.clone(), restore.clone());
        let bar = ConnectionBar::new(
            &connection.computer,
            move || bar_window.minimize(),
            move || {
                if let Some(this) = restored.borrow().as_ref() {
                    this.set_fullscreen(false);
                }
            },
            move || {
                if let Some(this) = closed.borrow().as_ref() {
                    this.close_request();
                }
            },
        );
        overlay.add_overlay(bar.widget());
        bar.remove();
        let im = gtk::IMMulticontext::new();
        im.set_use_preedit(false);
        im.set_client_widget(Some(&canvas));
        let this = Rc::new(Self {
            window,
            canvas,
            scrolled,
            status_row,
            status,
            menu,
            bar,
            fit: Cell::new(connection.fit),
            fullscreen: Cell::new(false),
            requested: Cell::new(target.desktop_size),
            connection,
            target,
            notify,
            sessions,
            main_loop: main_loop.clone(),
            state: Cell::new(None),
            shown_size: Cell::new((0, 0)),
            resize: RefCell::new(None),
            sized: Cell::new(false),
            quitting: Cell::new(false),
            repaint: RefCell::new(None),
            painted: Cell::new(Instant::now()),
            pointer: Cell::new((0, 0)),
            wheel: Cell::new((0.0, 0.0)),
            no_wheel: Cell::new(false),
            break_down: Cell::new(false),
            transfer: Cell::new(None),
            keys: gtk::EventControllerKey::new(),
            im,
            field: Cell::new(None),
            cursor: Cell::new(0),
        });
        *restore.borrow_mut() = Some(this.clone());
        this.set_fit(this.fit.get());
        this.connect_menu();
        this.connect_input();
        for property in ["default-width", "default-height", "maximized"] {
            let resized = this.clone();
            this.window
                .connect_notify_local(Some(property), move |_, _| resized.size_changed());
        }
        // The window manager may leave full screen on its own.
        let state = this.clone();
        this.window.connect_fullscreened_notify(move |window| {
            if window.is_fullscreen() != state.fullscreen.get() {
                state.set_fullscreen(window.is_fullscreen());
            }
        });
        let close = this.clone();
        this.window.connect_close_request(move |_| {
            close.close_request();
            glib::Propagation::Stop
        });
        if this.connection.clipboard {
            let owner = Rc::downgrade(&this);
            this.window.clipboard().connect_changed(move |clipboard| {
                if let Some(window) = owner.upgrade() {
                    window.offer_clipboard(clipboard);
                }
            });
        }
        let focus = this.clone();
        this.window.connect_is_active_notify(move |window| {
            focus.update_shortcuts();
            if window.is_active() {
                if focus.field.get().is_some() {
                    focus.im.focus_in();
                }
            } else {
                focus.focus_lost();
            }
        });
        if this.connection.fullscreen {
            this.set_fullscreen(true);
        }
        // Shown first, so a takeover dialog has a parent on screen.
        this.window.present();
        this.wake();
        this
    }

    pub fn gtk_window(&self) -> &gtk::Window {
        &self.window
    }

    /// The computer part of the destination, for messages.
    pub fn host(&self) -> &str {
        self.connection.host()
    }

    fn session(&self) -> Arc<Session> {
        self.sessions.lock().unwrap().clone()
    }

    /// Runs on the main loop after core, control or signal wakes.
    pub fn wake(self: &Rc<Self>) {
        if crate::termination::requested() {
            self.quit();
            return;
        }
        let session = self.session();
        let status = session.status();
        if status.state == State::Closed && status.reason == "user_disconnect" {
            return self.quit();
        }
        if status.state == State::Connecting {
            let this = self.clone();
            super::show_connect_prompt(&self.window, &self.connection, &session, move || this.quit());
        }
        let size = (status.width, status.height);
        let previous = self.state.replace(Some(status.state));
        let changed = previous != Some(status.state);
        let percent = crate::file_transfer::percent(&session);
        if self.transfer.replace(percent) != percent || changed || self.shown_size.replace(size) != size {
            self.show_status(&status);
        }
        // A session that closed before the window opened (a quick takeover)
        // sizes the window too.
        let first = match status.state {
            State::Attached => true,
            State::Closed => previous.is_none() && status.generation > 0,
            State::Connecting => false,
        };
        if changed && first {
            if status.resize {
                // The window may have changed while connecting.
                self.size_changed();
            } else {
                self.size_window(status.width, status.height);
            }
        }
        if changed {
            match status.state {
                State::Attached if self.connection.clipboard => self.offer_clipboard(&self.window.clipboard()),
                State::Closed if !self.quitting.get() => {
                    super::takeover::show(self, &status.reason, &session.ssh_log())
                }
                _ => {}
            }
        }
        if status.state == State::Attached {
            super::file_transfer::handle(&self.window, &self.connection.computer, &session);
        }
        if let Some(action) = session.clipboard_action() {
            let board = self.window.clipboard();
            match action {
                rdcore::ClipboardAction::Copy(text) => board.set_text(&text),
                rdcore::ClipboardAction::Paste(version) => {
                    let session = session.clone();
                    glib::MainContext::default().spawn_local(async move {
                        let text = if Self::has_text(&board) {
                            glib::future_with_timeout(Duration::from_secs(3), board.read_text_future())
                                .await.ok().and_then(Result::ok).flatten()
                        } else {
                            None
                        };
                        let _ = session.clipboard_answer(version, text.as_deref());
                    });
                }
            }
        }
        self.update_field(&session);
        self.update_cursor(&session);
        self.schedule_repaint();
    }

    fn update_cursor(&self, session: &Session) {
        if let Some((revision, cursor, rgba)) = session.cursor(self.cursor.get()) {
            self.canvas
                .set_cursor(remote_cursor(&cursor, rgba).as_ref());
            self.cursor.set(revision);
        }
    }

    /// ime-v1: gives keys to the input method only while a field that
    /// isn't a password takes text, with the cursor where the field's is.
    fn update_field(&self, session: &Session) {
        let field = session
            .field()
            .filter(|f| f.purpose != Purpose::Password)
            .and_then(|f| Some((f.purpose, self.canvas.widget_rect(f.rect)?)));
        let previous = self.field.replace(field);
        if previous == field {
            return;
        }
        let Some((purpose, (x, y, w, h))) = field else {
            self.keys.set_im_context(None::<&gtk::IMContext>);
            self.im.reset();
            self.im.focus_out();
            return;
        };
        if previous.is_none() {
            self.keys.set_im_context(Some(&self.im));
            if self.window.is_active() {
                self.im.focus_in();
            }
        }
        self.im.set_input_purpose(match purpose {
            Purpose::Number => gtk::InputPurpose::Number,
            Purpose::Email => gtk::InputPurpose::Email,
            Purpose::Url => gtk::InputPurpose::Url,
            Purpose::Terminal => gtk::InputPurpose::Terminal,
            _ => gtk::InputPurpose::FreeForm,
        });
        self.im
            .set_cursor_location(&gdk::Rectangle::new(x, y, w, h));
    }

    fn show_status(&self, status: &Status) {
        let computer = &self.connection.computer;
        self.status.set_text(&match status.state {
            State::Connecting => format!("Connecting to {computer}…"),
            State::Attached if self.transfer.get().is_some() => format!(
                "File transfer {}% · {computer}", self.transfer.get().unwrap()
            ),
            State::Attached => format!(
                "Connected to {computer} · {}×{}",
                status.width, status.height
            ),
            State::Closed => format!("Disconnected: {}", status.reason),
        });
    }

    fn connect_menu(self: &Rc<Self>) {
        let actions = gio::SimpleActionGroup::new();
        let action = |name: &str, run: fn(&Rc<Self>)| {
            let item = gio::SimpleAction::new(name, None);
            let this = self.clone();
            item.connect_activate(move |_, _| run(&this));
            actions.add_action(&item);
        };
        action("fullscreen", |this| this.set_fullscreen(true));
        action("refresh", |this| {
            let _ = this.session().refresh();
        });
        action("disconnect", |this| this.close_request());
        let fit = gio::SimpleAction::new_stateful("fit", None, &self.fit.get().to_variant());
        let this = self.clone();
        fit.connect_activate(move |action, _| {
            let fit = !this.fit.get();
            action.set_state(&fit.to_variant());
            this.set_fit(fit);
        });
        actions.add_action(&fit);
        self.window.insert_action_group("session", Some(&actions));
        let menu = gio::Menu::new();
        menu.append(Some("_Full screen"), Some("session.fullscreen"));
        menu.append(Some("Fit _session to window"), Some("session.fit"));
        menu.append(Some("_Refresh"), Some("session.refresh"));
        menu.append(Some("_Disconnect"), Some("session.disconnect"));
        self.menu.set_menu_model(Some(&menu));
    }

    fn close_request(self: &Rc<Self>) {
        if self.session().status().state == State::Closed {
            self.quit();
        } else {
            super::close::confirm(self);
        }
    }

    fn set_fullscreen(self: &Rc<Self>, on: bool) {
        self.fullscreen.set(on);
        self.status_row.set_visible(!on);
        self.canvas.set_center(on);
        if on {
            self.window.fullscreen();
            if self.connection.connection_bar {
                self.bar.show();
            }
        } else {
            self.window.unfullscreen();
            self.bar.remove();
        }
        self.update_shortcuts();
        self.size_changed();
    }

    fn set_fit(self: &Rc<Self>, fit: bool) {
        self.fit.set(fit);
        self.canvas.set_fit(fit);
        let policy = if fit {
            gtk::PolicyType::Never
        } else {
            gtk::PolicyType::Automatic
        };
        self.scrolled.set_policy(policy, policy);
        self.size_changed();
    }

    /// System key combinations go to the remote desktop per the Local
    /// Resources option, while the window has the focus.
    fn update_shortcuts(&self) {
        let Some(toplevel) = self
            .window
            .surface()
            .and_then(|s| s.downcast::<gdk::Toplevel>().ok())
        else {
            return;
        };
        let remote = self.window.is_active()
            && match self.connection.keys {
                Keys::Local => false,
                Keys::Remote => true,
                Keys::FullScreen => self.fullscreen.get(),
            };
        if remote && !toplevel.is_shortcuts_inhibited() {
            toplevel.inhibit_system_shortcuts(None::<&gdk::Event>);
        } else if !remote && toplevel.is_shortcuts_inhibited() {
            toplevel.restore_system_shortcuts();
        }
    }

    /// Without resize-v1, size the window to the desktop and the status
    /// line on the first attach, within the monitor; scrollbars cover the rest.
    fn size_window(&self, width: u32, height: u32) {
        if self.sized.replace(true) {
            return;
        }
        let scale = self.canvas.device_scale();
        let (_, status, _, _) = self.status_row.measure(gtk::Orientation::Vertical, -1);
        let (mut width, mut height) = (
            (f64::from(width) / scale).ceil() as i32,
            (f64::from(height) / scale).ceil() as i32 + status,
        );
        if let Some(monitor) = self.monitor() {
            let area = monitor.geometry();
            (width, height) = (width.min(area.width()), height.min(area.height()));
        }
        self.window.set_default_size(width, height);
    }

    fn monitor(&self) -> Option<gdk::Monitor> {
        let surface = self.window.surface()?;
        WidgetExt::display(&self.window).monitor_at_surface(&surface)
    }

    /// Restarts the debounce for one desktop_size request. *Fit session to
    /// window* keeps the desktop's size.
    fn size_changed(self: &Rc<Self>) {
        if self.fit.get() {
            return;
        }
        if let Some(source) = self.resize.take() {
            source.remove();
        }
        let this = self.clone();
        let source = glib::timeout_add_local_once(RESIZE_DEBOUNCE, move || {
            this.resize.borrow_mut().take();
            let Some(size) = this.content_size() else {
                return;
            };
            if this.requested.get() != Some(size) && this.session().desktop_size(size).is_ok() {
                this.requested.set(Some(size));
            }
        });
        *self.resize.borrow_mut() = Some(source);
    }

    /// The desktop size to ask for, in device pixels: the content area's,
    /// or the monitor's in full screen. Smaller windows get scrollbars.
    fn content_size(&self) -> Option<DesktopSize> {
        if self.fullscreen.get() {
            return self
                .monitor()
                .or_else(first_monitor)
                .map(|m| monitor_size(&m));
        }
        let (width, height) = (self.scrolled.width(), self.scrolled.height());
        let scale = self.canvas.device_scale();
        (width > 0).then(|| {
            DesktopSize::fit(
                (f64::from(width) * scale) as u32,
                (f64::from(height.max(0)) * scale) as u32,
            )
        })
    }

    fn schedule_repaint(self: &Rc<Self>) {
        if self.repaint.borrow().is_some() {
            return;
        }
        let delay = (self.painted.get() + FRAME).saturating_duration_since(Instant::now());
        let this = self.clone();
        let source = glib::timeout_add_local_once(delay, move || {
            this.repaint.borrow_mut().take();
            this.repaint();
        });
        *self.repaint.borrow_mut() = Some(source);
    }

    /// Copies the changed tiles under the core's lock, then shows them.
    fn repaint(&self) {
        self.painted.set(Instant::now());
        let changes = self.session().frame(|frame| self.canvas.changes(frame));
        if let Some(Some(changes)) = changes {
            self.canvas.apply(changes);
        }
    }

    fn connect_input(self: &Rc<Self>) {
        // Capture phase on the window: every key goes to the remote desktop,
        // before scrolling or focus keys can act locally. While the input
        // method takes keys, only those it leaves come here.
        let keys = &self.keys;
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let this = self.clone();
        keys.connect_key_pressed(move |_, _, code, state| {
            if this.menu.popover().is_some_and(|menu| menu.is_visible()) {
                return glib::Propagation::Proceed;
            }
            let combination = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK;
            if code == BREAK && state.contains(combination) {
                this.break_down.set(true);
                this.set_fullscreen(!this.fullscreen.get());
                return glib::Propagation::Stop;
            }
            this.key(code, true);
            glib::Propagation::Stop
        });
        let this = self.clone();
        keys.connect_key_released(move |_, _, code, _| {
            if code == BREAK && this.break_down.replace(false) {
                return;
            }
            this.key(code, false)
        });
        self.window.add_controller(keys.clone());
        let this = self.clone();
        self.im.connect_commit(move |_, text| {
            let _ = this.session().text(text);
        });

        let motion = gtk::EventControllerMotion::new();
        let this = self.clone();
        motion.connect_enter(move |_, x, y| this.motion(x, y));
        let this = self.clone();
        motion.connect_motion(move |_, x, y| this.motion(x, y));
        self.canvas.add_controller(motion);

        let buttons = gtk::EventControllerLegacy::new();
        let this = self.clone();
        buttons.connect_event(move |_, event| this.button(event));
        self.canvas.add_controller(buttons);

        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        let this = self.clone();
        let unit = scroll_unit_getter();
        scroll.connect_scroll(move |scroll, dx, dy| {
            // The controller is live throughout this GTK callback.
            let pixels = unit.is_some_and(|get| unsafe {
                get(scroll.as_ptr()) == gdk::ffi::GDK_SCROLL_UNIT_SURFACE
            });
            this.scroll(pixels, dx, dy)
        });
        self.canvas.add_controller(scroll);
    }

    /// Linux evdev = X/Wayland keycode - 8. The core drops repeated presses
    /// of a held key, so autorepeat never reaches the host.
    fn key(&self, code: u32, pressed: bool) {
        if let Some(evdev) = code.checked_sub(8).and_then(|c| u16::try_from(c).ok()) {
            let _ = self.session().key(evdev, pressed);
        }
    }

    fn motion(self: &Rc<Self>, x: f64, y: f64) {
        // The top edge brings back the connection bar.
        if self.fullscreen.get() && y < 1.0 {
            self.bar.summon();
        }
        let point = self.canvas.desktop_point(x, y);
        self.pointer.set(point);
        let _ = self.session().pointer_move(point.0, point.1);
    }

    /// GTK delivers the pointer's motion before each button event, so the
    /// last motion is the button's position.
    fn button(&self, event: &gdk::Event) -> glib::Propagation {
        let pressed = match event.event_type() {
            gdk::EventType::ButtonPress => true,
            gdk::EventType::ButtonRelease => false,
            _ => return glib::Propagation::Proceed,
        };
        let Some(button) = event.downcast_ref::<gdk::ButtonEvent>() else {
            return glib::Propagation::Proceed;
        };
        let code = match button.button() {
            1 => 272,
            2 => 274,
            3 => 273,
            _ => return glib::Propagation::Proceed,
        };
        let (x, y) = self.pointer.get();
        let _ = self.session().pointer_button(x, y, code, pressed);
        glib::Propagation::Stop
    }

    /// wheel-v1 takes 120 per notch; smooth (touchpad) deltas are pixels,
    /// at 15 px per notch. Without wheel-v1 the wheel scrolls the view.
    fn scroll(&self, pixels: bool, dx: f64, dy: f64) -> glib::Propagation {
        if self.no_wheel.get() {
            return glib::Propagation::Proceed;
        }
        let scale = if pixels { 8.0 } else { 120.0 };
        let (x, y) = self.wheel.get();
        let (x, y) = (x + dx * scale, y + dy * scale);
        let (sx, sy) = (x.trunc(), y.trunc());
        self.wheel.set((x - sx, y - sy));
        if sx == 0.0 && sy == 0.0 {
            return glib::Propagation::Stop;
        }
        let (px, py) = self.pointer.get();
        let clamp = |v: f64| v.clamp(-12000.0, 12000.0) as i32;
        match self.session().wheel(px, py, clamp(sx), clamp(sy)) {
            Err(error) if error == "host lacks wheel-v1" => {
                self.no_wheel.set(true);
                glib::Propagation::Proceed
            }
            _ => glib::Propagation::Stop,
        }
    }

    fn focus_lost(&self) {
        self.im.focus_out();
        let session = self.session();
        let _ = session.release_all();
    }

    fn has_text(board: &gdk::Clipboard) -> bool {
        let formats = board.formats();
        !board.is_local() && !super::file_transfer::has_files(board)
            && (formats.contains_type(String::static_type())
                || formats.contain_mime_type("text/plain;charset=utf-8")
                || formats.contain_mime_type("text/plain"))
    }

    fn offer_clipboard(&self, board: &gdk::Clipboard) {
        // Our own writes are already on the server.
        if !board.is_local() {
            let _ = self.session().clipboard_changed(Self::has_text(board));
        }
    }

    pub fn reconnect(self: &Rc<Self>) {
        let mut target = self.target.clone();
        target.desktop_size = self.content_size().or(target.desktop_size);
        match Session::connect(target.clone(), self.notify.clone()) {
            Ok(session) => {
                self.requested.set(target.desktop_size);
                let old = std::mem::replace(&mut *self.sessions.lock().unwrap(), Arc::new(session));
                old.close();
                self.state.set(None);
                self.no_wheel.set(false);
                // Also moves the control loop to the new session.
                (self.notify)();
            }
            Err(error) => super::takeover::show(self, &error.to_string(), ""),
        }
    }

    pub fn quit(&self) {
        if !self.quitting.replace(true) {
            self.window.set_visible(false);
            self.main_loop.quit();
        }
    }
}
