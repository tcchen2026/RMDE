// SPDX-License-Identifier: Apache-2.0
use super::*;
use smithay::{
    input::keyboard::{KeyboardTarget, KeysymHandle, ModifiersState},
    utils::{IsAlive, Rectangle},
    wayland::xwayland_shell::XWaylandShellHandler,
    xwayland::{
        xwm::{Reorder, ResizeEdge, WmWindowProperty, XwmId},
        XwmHandler,
    },
};
use std::{borrow::Cow, os::unix::net::UnixStream};

#[derive(Clone, Debug, PartialEq)]
pub enum KeyboardFocus {
    Wayland(WlSurface),
    X11(X11Surface),
}

impl IsAlive for KeyboardFocus {
    fn alive(&self) -> bool {
        self.wl_surface().is_some_and(|surface| surface.is_alive())
    }
}
impl WaylandFocus for KeyboardFocus {
    fn wl_surface(&self) -> Option<Cow<'_, WlSurface>> {
        match self {
            Self::Wayland(surface) => Some(Cow::Borrowed(surface)),
            Self::X11(window) => window.wl_surface().map(Cow::Owned),
        }
    }
}
impl KeyboardTarget<Compositor> for KeyboardFocus {
    fn enter(
        &self,
        seat: &Seat<Compositor>,
        data: &mut Compositor,
        keys: Vec<KeysymHandle<'_>>,
        serial: Serial,
    ) {
        match self {
            Self::Wayland(surface) => KeyboardTarget::enter(surface, seat, data, keys, serial),
            Self::X11(window) => KeyboardTarget::enter(window, seat, data, keys, serial),
        }
    }
    fn leave(&self, seat: &Seat<Compositor>, data: &mut Compositor, serial: Serial) {
        match self {
            Self::Wayland(surface) => KeyboardTarget::leave(surface, seat, data, serial),
            Self::X11(window) => KeyboardTarget::leave(window, seat, data, serial),
        }
    }
    fn key(
        &self,
        seat: &Seat<Compositor>,
        data: &mut Compositor,
        key: KeysymHandle<'_>,
        state: KeyState,
        serial: Serial,
        time: u32,
    ) {
        match self {
            Self::Wayland(surface) => {
                KeyboardTarget::key(surface, seat, data, key, state, serial, time)
            }
            Self::X11(window) => KeyboardTarget::key(window, seat, data, key, state, serial, time),
        }
    }
    fn modifiers(
        &self,
        seat: &Seat<Compositor>,
        data: &mut Compositor,
        modifiers: ModifiersState,
        serial: Serial,
    ) {
        match self {
            Self::Wayland(surface) => {
                KeyboardTarget::modifiers(surface, seat, data, modifiers, serial)
            }
            Self::X11(window) => KeyboardTarget::modifiers(window, seat, data, modifiers, serial),
        }
    }
}

#[derive(Clone, Debug)]
pub enum Selection {
    Text(String),
    Viewer(u64),
    X11,
}

impl Compositor {
    pub fn x11_running(&self) -> bool {
        self.xwm.is_some()
    }
    pub fn close_x11_client(&mut self, client: Client) {
        self.x11_client = None;
        let id = client.id();
        self.dh
            .backend_handle()
            .kill_client(id.clone(), DisconnectReason::ConnectionClosed);
        self.disconnected.lock().unwrap().push(id);
    }
    pub fn start_x11(
        &mut self,
        handle: calloop::LoopHandle<'static, Self>,
        socket: UnixStream,
        client: Client,
    ) -> Result<(), String> {
        self.x11_client = Some(client.clone());
        self.xwm = Some(
            X11Wm::start_wm(handle, &self.dh, socket, client.clone()).map_err(|error| {
                // Smithay may already have registered this client's XWM id.
                self.close_x11_client(client);
                error.to_string()
            })?,
        );
        self.x11_disconnected = None;
        self.forward_selection(
            SelectionTarget::Clipboard,
            Some(vec!["text/plain;charset=utf-8".into(), "text/plain".into()]),
        );
        Ok(())
    }

    fn x11_key(&self, window: &X11Surface) -> Option<u64> {
        self.managed
            .iter()
            .find_map(|(&key, m)| matches!(&m.role, Role::X11(w) if w == window).then_some(key))
    }

    pub(super) fn x11_metadata(&mut self, key: u64, window: &X11Surface) {
        let parent = window.is_transient_for().and_then(|id| {
            self.managed.iter().find_map(|(&key, m)| {
                matches!(&m.role, Role::X11(w) if w.window_id() == id).then_some(key)
            })
        });
        if let Some(w) = self.window(key) {
            w.title = window.title();
            w.app_id = window.class();
            w.parent = parent;
        }
        if !window.is_override_redirect() && !window.is_decorated() {
            self.decorations.wanted.insert(key);
        } else {
            self.decorations.wanted.remove(&key);
        }
    }

    fn unmap_x11(&mut self, window: &X11Surface) {
        let Some(key) = self.x11_key(window) else {
            return;
        };
        let focused = self.windows.iter().any(|w| w.key == key && w.focused);
        if focused || self.grab.as_ref().is_some_and(|g| g.key == key) {
            self.release_inputs();
        }
        if let Some(managed) = self.managed.remove(&key) {
            self.output.leave(&managed.root);
        }
        self.windows.retain(|w| w.key != key);
        self.snapped.remove(&key);
        self.decorations.wanted.remove(&key);
        if focused {
            self.focus_next();
        }
    }

    pub(super) fn x11_size_state(&mut self, window: &X11Surface, fullscreen: bool, enabled: bool) {
        let Some(key) = self.x11_key(window) else {
            return;
        };
        let old = self.windows.iter().find(|w| w.key == key).unwrap().bounds();
        let area = if fullscreen {
            self.viewport
        } else {
            self.content_area(key, self.work_area())
        };
        let m = self.managed.get_mut(&key).unwrap();
        let rect = if enabled {
            m.restore.get_or_insert(old);
            area
        } else {
            m.restore.take().unwrap_or(old)
        };
        if fullscreen {
            let _ = window.set_fullscreen(enabled);
        } else {
            let _ = window.set_maximized(enabled);
        }
        let w = self.window(key).unwrap();
        if fullscreen {
            w.fullscreen = enabled;
        } else {
            w.maximized = enabled;
        }
        self.place(key, rect);
        self.stack_shell();
    }

    pub(super) fn forward_selection(
        &mut self,
        target: SelectionTarget,
        types: Option<Vec<String>>,
    ) {
        if let Some(xwm) = &mut self.xwm {
            let _ = xwm.new_selection(target, types);
        }
    }

    pub(super) fn write_selection(&mut self, fd: OwnedFd, text: &str) {
        if self.writes.len() < 4
            && rustix::fs::fcntl_setfl(&fd, rustix::fs::OFlags::NONBLOCK).is_ok()
        {
            self.writes.push(ClipWrite {
                file: File::from(fd),
                data: text.as_bytes().to_vec(),
                offset: 0,
                deadline: Instant::now() + Duration::from_secs(3),
            });
        }
    }
}

impl XWaylandShellHandler for Compositor {
    fn xwayland_shell_state(&mut self) -> &mut XWaylandShellState {
        &mut self.xwayland_shell
    }
    fn surface_associated(&mut self, _: XwmId, surface: WlSurface, window: X11Surface) {
        if self.x11_key(&window).is_some() {
            return;
        }
        self.insert(surface.clone(), Role::X11(window.clone()));
        let key = self.key_for(&surface).unwrap();
        // XRes identifies the connection owner; _NET_WM_PID is client-supplied.
        self.window(key).unwrap().pid = window.get_client_pid().ok().filter(|pid| *pid > 1);
        self.x11_metadata(key, &window);
        let geo = window.geometry();
        let w = self.window(key).unwrap();
        if window.is_override_redirect() || w.parent.is_some() {
            (w.x, w.y) = (geo.loc.x, geo.loc.y);
        } else {
            let _ = window.configure(Rectangle::new((w.x, w.y).into(), geo.size));
        }
        self.rebuild(key);
    }
}

impl XwmHandler for Compositor {
    fn xwm_state(&mut self, id: XwmId) -> &mut X11Wm {
        self.xwm.as_mut().filter(|wm| wm.id() == id).expect("callback for inactive X11 WM")
    }
    fn new_window(&mut self, _: XwmId, window: X11Surface) {
        self.x11_windows.insert(window.window_id(), window);
    }
    fn new_override_redirect_window(&mut self, _: XwmId, window: X11Surface) {
        self.x11_windows.insert(window.window_id(), window);
    }
    fn map_window_request(&mut self, _: XwmId, window: X11Surface) {
        let _ = window.set_mapped(true);
    }
    fn mapped_override_redirect_window(&mut self, _: XwmId, _: X11Surface) {}
    fn unmapped_window(&mut self, _: XwmId, window: X11Surface) {
        self.unmap_x11(&window);
        if !window.is_override_redirect() {
            let _ = window.set_mapped(false);
        }
    }
    fn destroyed_window(&mut self, _: XwmId, window: X11Surface) {
        self.unmap_x11(&window);
        self.x11_windows.remove(&window.window_id());
    }
    fn configure_request(
        &mut self,
        _: XwmId,
        window: X11Surface,
        _: Option<i32>,
        _: Option<i32>,
        width: Option<u32>,
        height: Option<u32>,
        _: Option<Reorder>,
    ) {
        let mut geo = window.geometry();
        if let Some(width) = width {
            geo.size.w = width.clamp(1, 8192) as i32;
        }
        if let Some(height) = height {
            geo.size.h = height.clamp(1, 8192) as i32;
        }
        let _ = window.configure(geo);
    }
    fn configure_notify(
        &mut self,
        _: XwmId,
        window: X11Surface,
        geo: Rectangle<i32, Logical>,
        _: Option<u32>,
    ) {
        if let Some(key) = self.x11_key(&window) {
            if let Some(w) = self.window(key) {
                (w.x, w.y) = (geo.loc.x, geo.loc.y);
            }
        }
    }
    fn property_notify(&mut self, _: XwmId, window: X11Surface, _: WmWindowProperty) {
        if let Some(key) = self.x11_key(&window) {
            self.x11_metadata(key, &window);
        }
    }
    fn pong(&mut self, _: XwmId, window: X11Surface, timestamp: u32) {
        let Some(key) = self.x11_key(&window) else {
            return;
        };
        let m = self.managed.get_mut(&key).unwrap();
        if m.last_ping
            .is_some_and(|at| at.duration_since(self.start).as_millis() as u32 == timestamp)
        {
            m.pending_ping = false;
            self.window(key).unwrap().responding = true;
        }
    }
    fn maximize_request(&mut self, _: XwmId, window: X11Surface) {
        self.x11_size_state(&window, false, true);
    }
    fn unmaximize_request(&mut self, _: XwmId, window: X11Surface) {
        self.x11_size_state(&window, false, false);
    }
    fn fullscreen_request(&mut self, _: XwmId, window: X11Surface) {
        self.x11_size_state(&window, true, true);
    }
    fn unfullscreen_request(&mut self, _: XwmId, window: X11Surface) {
        self.x11_size_state(&window, true, false);
    }
    fn minimize_request(&mut self, _: XwmId, window: X11Surface) {
        if let Some(key) = self.x11_key(&window) {
            let _ = self.shell_command(key, "minimize", true);
        }
    }
    fn unminimize_request(&mut self, _: XwmId, window: X11Surface) {
        if let Some(key) = self.x11_key(&window) {
            self.focus(key);
        }
    }
    fn resize_request(&mut self, _: XwmId, window: X11Surface, _: u32, edge: ResizeEdge) {
        let Some(key) = self.x11_key(&window) else {
            return;
        };
        let Some(w) = self.windows.iter().find(|w| w.key == key && w.focused) else {
            return;
        };
        if self.buttons.is_empty() {
            return;
        }
        let edge = match edge {
            ResizeEdge::Top => xdg_toplevel::ResizeEdge::Top,
            ResizeEdge::Bottom => xdg_toplevel::ResizeEdge::Bottom,
            ResizeEdge::Left => xdg_toplevel::ResizeEdge::Left,
            ResizeEdge::Right => xdg_toplevel::ResizeEdge::Right,
            ResizeEdge::TopLeft => xdg_toplevel::ResizeEdge::TopLeft,
            ResizeEdge::TopRight => xdg_toplevel::ResizeEdge::TopRight,
            ResizeEdge::BottomLeft => xdg_toplevel::ResizeEdge::BottomLeft,
            ResizeEdge::BottomRight => xdg_toplevel::ResizeEdge::BottomRight,
        };
        self.grab = Some(Grab {
            key,
            pointer: self.mouse,
            initial: w.bounds(),
            edges: Some(edge),
        });
        self.ping(key, Instant::now(), true);
    }
    fn move_request(&mut self, _: XwmId, window: X11Surface, _: u32) {
        let Some(key) = self.x11_key(&window) else {
            return;
        };
        let Some(w) = self.windows.iter().find(|w| w.key == key && w.focused) else {
            return;
        };
        if self.buttons.is_empty() {
            return;
        }
        self.grab = Some(Grab {
            key,
            pointer: self.mouse,
            initial: w.bounds(),
            edges: None,
        });
        self.ping(key, Instant::now(), true);
    }
    fn allow_selection_access(&mut self, _: XwmId, _: SelectionTarget) -> bool {
        matches!(
            self.seat.get_keyboard().and_then(|k| k.current_focus()),
            Some(KeyboardFocus::X11(_))
        )
    }
    fn send_selection(&mut self, _: XwmId, target: SelectionTarget, mime: String, fd: OwnedFd) {
        match target {
            SelectionTarget::Clipboard => {
                let selection = data_device::current_data_device_selection_userdata(&self.seat)
                    .map(|s| (*s).clone());
                match selection {
                    Some(Selection::Text(text)) => self.write_selection(fd, &text),
                    Some(Selection::Viewer(version)) => self.viewer_read(version, fd),
                    Some(Selection::X11) => {}
                    None => {
                        let _ =
                            data_device::request_data_device_client_selection(&self.seat, mime, fd);
                    }
                }
            }
            SelectionTarget::Primary => {
                let _ = primary_selection::request_primary_client_selection(&self.seat, mime, fd);
            }
        }
    }
    fn new_selection(&mut self, _: XwmId, target: SelectionTarget, types: Vec<String>) {
        match target {
            SelectionTarget::Clipboard => {
                self.retire_viewer_selection();
                self.copied = false;
                self.clipboard_mime = super::text_mime(&types);
                self.clipboard_x11 = true;
                self.clipboard_owner = None;
                self.clipboard.clear();
                self.clipboard_version += 1;
                self.capture_clipboard = self.clipboard_mime.is_some();
                data_device::set_data_device_selection(&self.dh, &self.seat, types, Selection::X11);
            }
            SelectionTarget::Primary => primary_selection::set_primary_selection(
                &self.dh,
                &self.seat,
                types,
                Selection::X11,
            ),
        }
    }
    fn cleared_selection(&mut self, _: XwmId, target: SelectionTarget) {
        match target {
            SelectionTarget::Clipboard if self.clipboard_x11 => {
                self.clipboard_set(self.clipboard.clone())
            }
            SelectionTarget::Primary
                if primary_selection::current_primary_selection_userdata(&self.seat)
                    .is_some_and(|s| matches!(*s, Selection::X11)) =>
            {
                primary_selection::clear_primary_selection(&self.dh, &self.seat);
            }
            _ => {}
        }
    }
    fn disconnected(&mut self, _: XwmId) {
        let windows: Vec<_> = std::mem::take(&mut self.x11_windows)
            .into_values()
            .collect();
        self.x11_disconnected = Some(
            self.windows
                .iter()
                .filter(|w| {
                    matches!(
                        self.managed.get(&w.key).map(|m| &m.role),
                        Some(Role::X11(_))
                    )
                })
                .filter_map(|w| w.pid)
                .collect(),
        );
        for window in windows {
            self.unmap_x11(&window);
        }
        self.xwm = None;
        if let Some(client) = self.x11_client.take() {
            self.close_x11_client(client);
        }
        if self.clipboard_x11 {
            self.clipboard_set(self.clipboard.clone());
        }
    }
}

smithay::delegate_xwayland_shell!(Compositor);
