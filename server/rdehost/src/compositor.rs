// SPDX-License-Identifier: Apache-2.0
use crate::{
    builtin::Builtin,
    surface,
    window::{covered, Rect, Window},
};
use smithay::{
    backend::input::{Axis, AxisSource, ButtonState, KeyState},
    input::{
        dnd::{DnDGrab, DndGrabHandler, GrabType, Source},
        keyboard::{FilterResult, XkbConfig},
        pointer::{
            AxisFrame, ButtonEvent, CursorImageStatus, Focus, MotionEvent, PointerHandle,
            RelativeMotionEvent,
        },
        Seat, SeatHandler, SeatState,
    },
    output::{Mode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::{
        wayland_protocols::xdg::{
            decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecorationMode,
            shell::server::xdg_toplevel,
        },
        wayland_protocols_misc::server_decoration::server::{
            org_kde_kwin_server_decoration::{Mode as KdeMode, OrgKdeKwinServerDecoration},
            org_kde_kwin_server_decoration_manager::Mode as KdeDefaultMode,
        },
        wayland_server::{
            backend::{ClientData, ClientId, DisconnectReason},
            protocol::{wl_buffer, wl_output, wl_seat, wl_surface::WlSurface},
            Client, DisplayHandle, Resource, WEnum, Weak,
        },
    },
    utils::{Logical, Point, Serial, Transform, SERIAL_COUNTER},
    wayland::{
        buffer::BufferHandler,
        compositor::{
            self, CompositorClientState, CompositorHandler, CompositorState, SurfaceAttributes,
            TraversalAction,
        },
        cursor_shape::CursorShapeManagerState,
        fractional_scale::{
            with_fractional_scale, FractionalScaleHandler, FractionalScaleManagerState,
        },
        output::{OutputHandler, OutputManagerState},
        pointer_constraints::{
            with_pointer_constraint, PointerConstraint, PointerConstraintsHandler,
            PointerConstraintsState,
        },
        presentation::{PresentationFeedbackCachedState, PresentationState},
        relative_pointer::RelativePointerManagerState,
        selection::{
            data_device::{self, DataDeviceHandler, DataDeviceState, WaylandDndGrabHandler},
            primary_selection::{self, PrimarySelectionHandler, PrimarySelectionState},
            SelectionHandler, SelectionSource, SelectionTarget,
        },
        shell::kde::decoration::{KdeDecorationHandler, KdeDecorationState},
        shell::xdg::{
            decoration::{XdgDecorationHandler, XdgDecorationState},
            PopupSurface, PositionerState, ShellClient, ToplevelSurface, XdgShellHandler,
            XdgShellState, XdgToplevelSurfaceData,
        },
        shm::{ShmHandler, ShmState},
        viewporter::ViewporterState,
        xdg_activation::{
            XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
        },
    },
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs::File,
    io::{Read, Write},
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

mod decoration;
mod family;
mod shell;
mod x11;
use x11::{KeyboardFocus, Selection};
use smithay::{wayland::seat::WaylandFocus, xwayland::{X11Surface, X11Wm, XWaylandClientData}};
use smithay::wayland::xwayland_shell::XWaylandShellState;

#[derive(Default)]
pub struct ClientState {
    compositor: CompositorClientState,
    disconnected: Option<Arc<Mutex<Vec<ClientId>>>>,
    dead: AtomicBool,
}
impl ClientData for ClientState {
    fn initialized(&self, _: ClientId) {}
    fn disconnected(&self, id: ClientId, _: DisconnectReason) {
        if !self.dead.swap(true, Ordering::Relaxed) {
            if let Some(queue) = &self.disconnected {
                queue.lock().unwrap().push(id);
            }
        }
    }
}

#[derive(Clone)]
enum Role {
    Toplevel(ToplevelSurface),
    Popup(PopupSurface),
    X11(X11Surface),
}
struct Managed {
    root: WlSurface,
    role: Role,
    geometry: Rect,
    restore: Option<Rect>,
    last_frame: Instant,
    hidden: bool,
    pacing: crate::pacing::Pacing,
    last_ping: Option<Instant>,
    pending_ping: bool,
    input_until: Instant,
}
impl Role {
    fn is_toplevel(&self) -> bool {
        match self {
            Self::Toplevel(_) => true,
            Self::X11(window) => !window.is_override_redirect(),
            Self::Popup(_) => false,
        }
    }

    fn client(&self) -> Option<ShellClient> {
        match self {
            Self::Toplevel(top) => Some(top.client()),
            Self::Popup(popup) => Some(popup.client()),
            Self::X11(_) => None,
        }
    }
}
struct Grab {
    key: u64,
    pointer: (i32, i32),
    initial: Rect,
    edges: Option<xdg_toplevel::ResizeEdge>,
}
struct ClipRead {
    file: File,
    data: Vec<u8>,
    deadline: Instant,
    version: u64,
    tag: u64,
}
/// An advertised client copy has no bytes until a local app reads it.
struct ViewerSelection {
    version: u64,
    deadline: Option<Instant>,
    readers: Vec<OwnedFd>,
}

struct ClipWrite {
    file: File,
    data: Vec<u8>,
    offset: usize,
    deadline: Instant,
}

pub struct Compositor {
    pub(crate) pools: crate::shm::Pools,
    dh: DisplayHandle,
    compositor: CompositorState,
    shell: XdgShellState,
    xwayland_shell: XWaylandShellState,
    xwm: Option<X11Wm>,
    pub x11_disconnected: Option<Vec<u32>>,
    x11_windows: BTreeMap<u32, X11Surface>,
    x11_client: Option<Client>,
    shm: ShmState,
    seats: SeatState<Self>,
    data_device: DataDeviceState,
    primary: PrimarySelectionState,
    activation: XdgActivationState,
    seat: Seat<Self>,
    output: Output,
    pub windows: Vec<Window>,
    glass: bool,
    managed: BTreeMap<u64, Managed>,
    next_key: u64,
    pub damage: Vec<(u64, Rect)>,
    pub viewport: Rect,
    pub mouse: (i32, i32),
    pointer_input: (i32, i32),
    pub keys: BTreeSet<u16>,
    pub buttons: BTreeSet<u16>,
    pub releases: u64,
    grab: Option<Grab>,
    popup_grab: Option<u64>,
    pub viewer_attached: bool,
    pub notices: Vec<String>,
    start: Instant,
    clipboard: String,
    clipboard_owner: Option<WlSurface>,
    clipboard_mime: Option<String>,
    clipboard_x11: bool,
    capture_clipboard: bool,
    clipboard_waiters: Vec<u64>,
    clipboard_version: u64,
    viewer_selection: Option<ViewerSelection>,
    copied: bool,
    reads: Vec<ClipRead>,
    writes: Vec<ClipWrite>,
    disconnected: Arc<Mutex<Vec<ClientId>>>,
    pixels: Arc<Mutex<surface::PixelBudget>>,
    cursors: Vec<(Weak<WlSurface>, Instant)>,
    cursor_surface: Option<Weak<WlSurface>>,
    cursor_shape: serde_json::Value,
    cursor_cached: serde_json::Value,
    cursor_dirty: bool,
    cursor_focused: bool,
    /// A resize cursor, while the pointer is on a window's border.
    edge_cursor: Option<&'static str>,
    desktop_shell: shell::Shell,
    decorations: decoration::Decorations,
    kde_decorations: KdeDecorationState,
    /// Built-in apps by window key; they have no `managed` entry.
    pub builtins: BTreeMap<u64, Builtin>,
    /// The built-in window a press went to, until every button is up.
    builtin_grab: Option<u64>,
    /// The built-in window the pointer is over, to tell it when it leaves.
    builtin_hover: Option<u64>,
    /// The built-in app whose menu took the keyboard. It still counts as
    /// focused, and doesn't hear of the change.
    menu_owner: Option<u64>,
    /// Wheel movement that doesn't make a line yet, and for which window.
    wheel_rest: (u64, i32),
    /// Where maximized built-in windows return to.
    builtin_restore: BTreeMap<u64, Rect>,
    /// Windows snapped to the work area's left or right half (true), and
    /// the place they return to when dragged out.
    snapped: BTreeMap<u64, (bool, Rect)>,
    /// Events for built-in apps, delivered in order after the current one.
    builtin_events: VecDeque<(u64, rdui::Event)>,
    /// Apps the built-in ones asked to open, for the daemon.
    pub launches: Vec<Vec<String>>,
    pub file_actions: Vec<(u64, rdui::FileAction)>,
    /// zwp_text_input_v3 objects; the host is their input method (ime-v1).
    pub(crate) text_inputs: crate::text_input::TextInputs,
}

impl Compositor {
    pub fn new(
        dh: DisplayHandle,
        width: i32,
        height: i32,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let compositor = CompositorState::new::<Self>(&dh);
        let shell = XdgShellState::new::<Self>(&dh);
        let xwayland_shell = XWaylandShellState::new::<Self>(&dh);
        let shm = ShmState::new::<Self>(&dh, vec![]);
        let mut seats = SeatState::new();
        let mut seat = seats.new_wl_seat(&dh, "RemoteDE");
        seat.add_keyboard(
            XkbConfig {
                layout: "us",
                ..Default::default()
            },
            600,
            25,
        )?;
        seat.add_pointer();
        OutputManagerState::new_with_xdg_output::<Self>(&dh);
        dh.create_global::<Self, smithay::reexports::wayland_protocols::wp::text_input::zv3::server::zwp_text_input_manager_v3::ZwpTextInputManagerV3, ()>(1, ());
        let output = Output::new(
            "RemoteDE-0".into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "RemoteDE".into(),
                model: "Remote desktop".into(),
                serial_number: String::new(),
            },
        );
        let mode = Mode {
            size: (width, height).into(),
            refresh: 60000,
        };
        output.change_current_state(
            Some(mode),
            Some(Transform::Normal),
            Some(Scale::Integer(1)),
            Some((0, 0).into()),
        );
        output.set_preferred(mode);
        output.create_global::<Self>(&dh);
        XdgDecorationState::new::<Self>(&dh);
        // GTK 3 and 4 ask for server-side frames through KDE's protocol when
        // it prefers them, except windows with header bars (W8).
        let kde_decorations = KdeDecorationState::new::<Self>(&dh, KdeDefaultMode::Server);
        ViewporterState::new::<Self>(&dh);
        FractionalScaleManagerState::new::<Self>(&dh);
        PresentationState::new::<Self>(&dh, 1);
        CursorShapeManagerState::new::<Self>(&dh);
        RelativePointerManagerState::new::<Self>(&dh);
        PointerConstraintsState::new::<Self>(&dh);
        let data_device = DataDeviceState::new::<Self>(&dh);
        let primary = PrimarySelectionState::new::<Self>(&dh);
        let activation = XdgActivationState::new::<Self>(&dh);
        Ok(Self {
            pools: crate::shm::Pools::default(),
            dh,
            compositor,
            shell,
            xwayland_shell,
            xwm: None,
            x11_disconnected: None,
            x11_windows: BTreeMap::new(),
            x11_client: None,
            shm,
            seats,
            data_device,
            primary,
            activation,
            seat,
            output,
            windows: vec![],
            glass: false,
            managed: BTreeMap::new(),
            next_key: 1,
            damage: vec![],
            viewport: Rect::new(0, 0, width, height),
            mouse: (0, 0),
            pointer_input: (0, 0),
            keys: BTreeSet::new(),
            buttons: BTreeSet::new(),
            releases: 0,
            grab: None,
            popup_grab: None,
            viewer_attached: true,
            notices: crate::keymaps::take_notice().into_iter().collect(),
            start: Instant::now(),
            clipboard: String::new(),
            clipboard_owner: None,
            clipboard_mime: None,
            clipboard_x11: false,
            capture_clipboard: false,
            clipboard_waiters: vec![],
            clipboard_version: 0,
            viewer_selection: None,
            copied: false,
            reads: vec![],
            writes: vec![],
            disconnected: Arc::default(),
            pixels: Arc::default(),
            cursors: vec![],
            cursor_surface: None,
            cursor_shape: serde_json::json!({"shape":"default"}),
            cursor_cached: serde_json::json!({"shape":"default"}),
            cursor_dirty: false,
            edge_cursor: None,
            cursor_focused: false,
            desktop_shell: Default::default(),
            decorations: Default::default(),
            kde_decorations,
            builtins: BTreeMap::new(),
            builtin_grab: None,
            builtin_hover: None,
            menu_owner: None,
            wheel_rest: (0, 0),
            builtin_restore: BTreeMap::new(),
            snapped: BTreeMap::new(),
            builtin_events: VecDeque::new(),
            launches: vec![],
            file_actions: vec![],
            text_inputs: Default::default(),
        })
    }
    pub fn set_pixel_budget(&mut self, bytes: usize) {
        self.pixels.lock().unwrap().set_limit(bytes);
    }
    fn key_for(&self, surface: &WlSurface) -> Option<u64> {
        self.managed
            .iter()
            .find_map(|(&k, m)| (&m.root == surface).then_some(k))
    }
    fn root_key(&self, surface: &WlSurface) -> Option<u64> {
        let mut root = surface.clone();
        while let Some(parent) = compositor::get_parent(&root) {
            root = parent;
        }
        self.key_for(&root)
    }
    pub fn client_state(&self) -> Arc<ClientState> {
        Arc::new(ClientState {
            disconnected: Some(self.disconnected.clone()),
            ..Default::default()
        })
    }
    pub fn cleanup_clients(
        &mut self,
        display: &mut smithay::reexports::wayland_server::Display<Self>,
    ) {
        let dead = std::mem::take(&mut *self.disconnected.lock().unwrap());
        for id in dead {
            // Output overflow can kill a client without another readable socket event.
            let _ = display.backend().dispatch_single_client(self, id.clone());
            self.pools.disconnect(&id);
        }
        self.pools.reap();
    }
    fn window(&mut self, key: u64) -> Option<&mut Window> {
        self.windows.iter_mut().find(|w| w.key == key)
    }
    fn time(&self) -> u32 {
        self.start.elapsed().as_millis() as u32
    }
    fn insert(&mut self, root: WlSurface, role: Role) {
        let key = self.next_key;
        self.next_key += 1;
        let mut window = Window::new(key, 1, 1, false);
        window.mapped = false;
        // New windows cascade; the shell and frames don't count.
        let count = self.windows.iter()
            .filter(|w| !self.desktop_shell.windows.contains_key(&w.key) && !self.is_frame(w.key)).count();
        window.x = 32 + (count as i32 % 10) * 28;
        window.y = 32 + (count as i32 % 10) * 28;
        window.pid = root
            .client()
            .and_then(|c| c.get_credentials(&self.dh).ok())
            .map(|c| c.pid as u32);
        self.windows.push(window);
        self.output.enter(&root);
        self.managed.insert(
            key,
            Managed {
                root,
                role,
                geometry: Rect::new(0, 0, 0, 0),
                restore: None,
                last_frame: Instant::now() - Duration::from_secs(1),
                hidden: true,
                pacing: crate::pacing::Pacing::default(),
                last_ping: None,
                pending_ping: false,
                input_until: Instant::now(),
            },
        );
    }
    /// A client may destroy a role and keep its wl_surface. On disconnect
    /// either destructor may arrive first. Only the first removes the window.
    fn remove_managed(&mut self, key: u64) {
        let focused = self.windows.iter().any(|w| w.key == key && w.focused);
        let grabbed = self.popup_grab == Some(key);
        if grabbed { self.popup_grab = None; }
        if focused || grabbed || self.grab.as_ref().is_some_and(|g| g.key == key) {
            self.release_inputs();
        }
        self.detach_toplevel(key);
        if let Some(m) = self.managed.remove(&key) {
            self.output.leave(&m.root);
        }
        self.windows.retain(|w| w.key != key);
        self.snapped.remove(&key);
        self.decorations.wanted.remove(&key);
        if focused { self.focus_next(); }
    }
    fn focus(&mut self, key: u64) {
        if !self.shell_focusable(key) { return; }
        if !self.windows.iter().any(|w| w.key == key && w.mapped) { return; }
        self.raise_family(key);
        let mut builtins = vec![];
        for w in &mut self.windows {
            let focused = w.key == key;
            if focused != w.focused {
                w.focused = focused;
                if self.builtins.contains_key(&w.key) {
                    builtins.push((w.key, focused));
                }
            }
        }
        let active = self.active();
        for w in &self.windows {
            if let Some(Role::X11(window)) = self.managed.get(&w.key).map(|m| &m.role) {
                let _ = window.set_activated(Some(w.key) == active);
                if Some(w.key) == active {
                    if let Some(xwm) = &mut self.xwm { let _ = xwm.raise_window(window); }
                }
            }
            if let Some(Role::Toplevel(top)) = self.managed.get(&w.key).map(|m| &m.role) {
                let on = Some(w.key) == active;
                let changed = top.with_pending_state(|s| {
                    if on {
                        s.states.set(xdg_toplevel::State::Activated)
                    } else {
                        s.states.unset(xdg_toplevel::State::Activated)
                    }
                });
                if changed && top.is_initial_configure_sent() {
                    top.send_pending_configure();
                }
            }
        }
        self.stack_shell();
        // An app's menu leaves the app as it is; going anywhere else from
        // the menu is when it loses the focus.
        let owner = self.menu_window(key);
        if let Some(app) = self.menu_owner.take() {
            if app == key {
                builtins.retain(|&(k, _)| k != app);
            } else if owner != Some(app) {
                builtins.push((app, false));
            }
        }
        if let Some(app) = owner {
            builtins.retain(|&(k, _)| k != app);
            self.menu_owner = Some(app);
        }
        // A built-in window takes the keyboard from every Wayland surface.
        let root = self.managed.get(&key).map(|m| match &m.role {
            Role::X11(window) => KeyboardFocus::X11(window.clone()),
            _ => KeyboardFocus::Wayland(m.root.clone()),
        });
        self.seat
            .get_keyboard()
            .unwrap()
            .set_focus(self, root, SERIAL_COUNTER.next_serial());
        for (key, focused) in builtins {
            self.builtin_send(key, rdui::Event::Focus(focused));
        }
    }
    /// The window the user works in: the focused one, or the window whose
    /// menu (an xdg popup) has the keyboard, which stays active, as on
    /// Windows.
    fn active(&self) -> Option<u64> {
        let key = self.windows.iter().find(|w| w.focused)?.key;
        self.popup_owner(self.menu_window(key).unwrap_or(key))
    }

    /// Stop at the first toplevel. A dialog is the owner of its own menus.
    fn popup_owner(&self, mut key: u64) -> Option<u64> {
        for _ in 0..self.windows.len() {
            if !matches!(self.managed.get(&key).map(|m| &m.role), Some(Role::Popup(_))) {
                break;
            }
            key = self.windows.iter().find(|w| w.key == key)?.parent?;
        }
        Some(key)
    }
    fn rebuild(&mut self, key: u64) {
        let Some(m) = self.managed.get(&key) else {
            return;
        };
        let root = m.root.clone();
        let old = m.geometry;
        let budget = self.pixels.clone();
        let window = self.window(key).unwrap();
        let was_mapped = window.mapped;
        let was_focused = window.focused;
        let (geometry, damage) = surface::flatten(&root, window, old, &budget);
        let now_mapped = window.mapped;
        self.managed.get_mut(&key).unwrap().geometry = geometry;
        if let Some(rect) = damage {
            self.damage.push((key, rect));
            let window = self.windows.iter().find(|w| w.key == key).unwrap();
            let cells = ((rect.x + rect.w - 1) / 64 - rect.x / 64 + 1)
                * ((rect.y + rect.h - 1) / 32 - rect.y / 32 + 1);
            self.managed.get_mut(&key).unwrap().pacing.commit(
                Instant::now(),
                cells as usize,
                window.tile_count(),
            );
        }
        if was_mapped && !now_mapped {
            self.detach_toplevel(key);
        }
        self.update_metadata(key);
        if !was_mapped && now_mapped {
            // Server-side windows are fitted when their frames are added.
            // A client-drawn header has no such pass.
            if !self.decorated(key) {
                self.fit_mapped(key);
            }
            if self.managed[&key].role.is_toplevel() {
                // A child can attach its first buffer before the parent.
                self.activate_family(key);
            } else if self.shell_focusable(key) {
                self.focus(key);
            } else {
                self.stack_shell();
            }
        } else if now_mapped && (geometry.w, geometry.h) != (old.w, old.h) {
            self.position_changed_size(key);
        } else if was_mapped && !now_mapped && was_focused {
            self.release_inputs();
            self.focus_next();
        }
    }
    fn update_metadata(&mut self, key: u64) {
        let role = self.managed[&key].role.clone();
        match role {
            Role::Toplevel(top) => {
                let (title, app_id) = compositor::with_states(top.wl_surface(), |s| {
                    let attrs = s
                        .data_map
                        .get::<XdgToplevelSurfaceData>()
                        .unwrap()
                        .lock()
                        .unwrap();
                    (
                        attrs.title.clone().unwrap_or_default(),
                        attrs.app_id.clone().unwrap_or_default(),
                    )
                });
                let parent = top.parent().and_then(|s| self.key_for(&s));
                if let Some(w) = self.window(key) {
                    w.title = title;
                    w.app_id = app_id;
                    w.parent = parent;
                }
            }
            Role::Popup(popup) => {
                let parent = popup.get_parent_surface().and_then(|s| self.key_for(&s));
                let parent_position = parent
                    .and_then(|k| self.windows.iter().find(|w| w.key == k))
                    .map(|w| (w.x, w.y))
                    .unwrap_or((0, 0));
                let loc = popup.with_committed_state(|state| {
                    state.map(|s| s.geometry.loc).unwrap_or_default()
                });
                if let Some(w) = self.window(key) {
                    w.parent = parent;
                    w.x = parent_position.0.saturating_add(loc.x);
                    w.y = parent_position.1.saturating_add(loc.y);
                }
            }
            Role::X11(window) => self.x11_metadata(key, &window),
        }
    }
    fn popup_geometry(
        &self,
        popup: &PopupSurface,
        positioner: PositionerState,
    ) -> smithay::utils::Rectangle<i32, Logical> {
        let parent = popup
            .get_parent_surface()
            .and_then(|s| self.key_for(&s))
            .and_then(|key| self.windows.iter().find(|w| w.key == key));
        let (x, y) = parent.map_or((0, 0), |w| (w.x, w.y));
        let area = if parent.is_some_and(|w| w.fullscreen) { self.viewport } else { self.work_area() };
        let mut geometry = positioner.get_unconstrained_geometry(smithay::utils::Rectangle::new(
            (area.x - x, area.y - y).into(),
            (area.w, area.h).into(),
        ));
        // Some clients place menus against the whole output without
        // accounting for the parent offset or the taskbar.
        geometry.loc.x = geometry.loc.x.clamp(area.x - x, area.x - x + (area.w - geometry.size.w).max(0));
        geometry.loc.y = geometry.loc.y.clamp(area.y - y, area.y - y + (area.h - geometry.size.h).max(0));
        geometry
    }
    pub fn frames(&mut self, now: Instant) -> Option<Instant> {
        let time = self.time();
        let mut next: Option<Instant> = None;
        if self.pixels.lock().unwrap().take_freed() {
            // Released SHM cannot be read again; ask deferred windows to repaint.
            for window in self.windows.iter().filter(|w| w.capture_blocked) {
                match self.managed.get(&window.key).map(|m| &m.role) {
                    Some(Role::Toplevel(top)) => {
                        top.send_configure();
                    }
                    Some(Role::Popup(popup)) => {
                        let _ = popup.send_configure();
                    }
                    Some(Role::X11(window)) => { let _ = window.configure(window.geometry()); }
                    None => {}
                }
            }
        }
        if self.pixels.lock().unwrap().notice(now) {
            self.notices
                .push("Not enough memory to show more windows. Close some windows.".into());
        }
        let first = crate::window::scene_start(&self.windows);
        for (index, w) in self.windows.iter().enumerate() {
            let hidden = !self.viewer_attached
                || index < first
                || !w.mapped
                || w.minimized
                || covered(&self.windows, index, w.bounds(), self.viewport, true);
            let Some(m) = self.managed.get_mut(&w.key) else {
                continue;
            };
            let at = m.last_frame
                + if hidden {
                    Duration::from_secs(1)
                } else if let Some(interval) = m.pacing.video_interval {
                    interval
                } else if m.pacing.storm {
                    Duration::from_millis(100)
                } else {
                    Duration::from_nanos(16_666_667)
                };
            let mut pending = false;
            compositor::with_surface_tree_upward(
                &m.root,
                (),
                |_, _, _| TraversalAction::DoChildren(()),
                |_, s, _| {
                    pending |= !s
                        .cached_state
                        .get::<SurfaceAttributes>()
                        .current()
                        .frame_callbacks
                        .is_empty()
                        || !s
                            .cached_state
                            .get::<PresentationFeedbackCachedState>()
                            .current()
                            .callbacks
                            .is_empty();
                },
                |_, _, _| true,
            );
            // Xwayland needs a frame callback to commit a configured resize.
            // Waiting for delivery of the old pixels can stall that resize.
            let ready = hidden || !m.pacing.storm || m.pacing.delivered
                || matches!(&m.role, Role::X11(x) if {
                    let size = x.geometry().size;
                    (size.w, size.h) != (m.geometry.w, m.geometry.h)
                });
            if pending && ((now >= at && ready) || (m.hidden && !hidden)) {
                compositor::with_surface_tree_upward(
                    &m.root,
                    (),
                    |_, _, _| TraversalAction::DoChildren(()),
                    |_, s, _| {
                        for cb in s
                            .cached_state
                            .get::<SurfaceAttributes>()
                            .current()
                            .frame_callbacks
                            .drain(..)
                        {
                            cb.done(time);
                        }
                        // No physical scanout exists; never claim a presented timestamp.
                        for cb in s
                            .cached_state
                            .get::<PresentationFeedbackCachedState>()
                            .current()
                            .callbacks
                            .drain(..)
                        {
                            cb.discarded();
                        }
                    },
                    |_, _, _| true,
                );
                m.last_frame = now;
            } else if pending && ready {
                next = Some(next.map_or(at, |old| old.min(at)));
            }
            m.hidden = hidden;
        }
        self.cursors.retain(|(surface, _)| surface.upgrade().is_ok());
        for (surface, last) in &mut self.cursors {
            let Ok(surface) = surface.upgrade() else { continue };
            let at = *last + Duration::from_millis(100);
            compositor::with_surface_tree_upward(&surface, (), |_,_,_| TraversalAction::DoChildren(()), |_,states,_| {
                let mut attrs = states.cached_state.get::<SurfaceAttributes>();
                let callbacks = &mut attrs.current().frame_callbacks;
                if callbacks.is_empty() {
                    return;
                }
                if now >= at {
                    for cb in callbacks.drain(..) {
                        cb.done(time);
                    }
                    *last = now;
                } else {
                    next = Some(next.map_or(at, |old| old.min(at)));
                }
            }, |_,_,_| true);
        }
        next
    }
    pub fn viewer_repeat(&mut self, enabled: bool) {
        self.seat
            .get_keyboard()
            .unwrap()
            .change_repeat_info(if enabled { 0 } else { 25 }, 600);
    }
    pub fn repeat(&mut self, key: u16) {
        if !self.keys.contains(&key) {
            return;
        }
        let keyboard = self.seat.get_keyboard().unwrap();
        let repeats = keyboard.with_xkb_state(self, |xkb| {
            let xkb = xkb.xkb().lock().unwrap();
            // The borrowed keymap stays inside the locked XKB lifetime.
            unsafe { xkb.keymap() }.key_repeats((u32::from(key) + 8).into())
        });
        if repeats {
            self.key(key, false);
            self.key(key, true);
        }
    }
    pub fn key(&mut self, key: u16, pressed: bool) {
        if self.shell_key(key, pressed) {
            return;
        }
        let focused = self.windows.iter().find(|w| w.focused).map(|w| w.key);
        if let Some(key) = focused {
            self.input_activity(key);
        }
        let builtin = focused.filter(|k| self.builtins.contains_key(k));
        if pressed {
            self.keys.insert(key);
        } else {
            self.keys.remove(&key);
        }
        let keyboard = self.seat.get_keyboard().unwrap();
        let time = self.time();
        let event = keyboard.input::<Option<rdui::Event>, _>(
            self,
            (u32::from(key) + 8).into(),
            if pressed {
                KeyState::Pressed
            } else {
                KeyState::Released
            },
            SERIAL_COUNTER.next_serial(),
            time,
            |_, mods, handle| match builtin {
                Some(_) => FilterResult::Intercept(pressed.then(|| key_event(mods, &handle)).flatten()),
                None => FilterResult::Forward,
            },
        );
        if let (Some(key), Some(Some(event))) = (builtin, event) {
            self.builtin_send(key, event);
        }
        if !pressed {
            self.finish_alt(key);
        }
    }
    pub fn keyboard(&mut self, names: &rdproto::keyboard::Keyboard) -> Result<(), String> {
        names.validate()?;
        let keyboard = self.seat.get_keyboard().unwrap();
        let config = XkbConfig {
            layout: &names.layout,
            variant: &names.variant,
            model: &names.model,
            options: Some(names.options.clone()),
            ..Default::default()
        };
        if keyboard.set_xkb_config(self, config).is_err() {
            eprintln!("unknown XKB configuration; using us");
            keyboard
                .set_xkb_config(
                    self,
                    XkbConfig {
                        layout: "us",
                        model: "pc105",
                        options: Some(String::new()),
                        ..Default::default()
                    },
                )
                .map_err(|e| e.to_string())?;
        }
        if let Some(note) = crate::keymaps::take_notice() {
            self.notices.push(note);
        }
        Ok(())
    }
    pub fn wheel(&mut self, x: i32, y: i32, dx: i32, dy: i32) {
        self.pointer(x, y, None);
        let pointer = self.seat.get_pointer().unwrap();
        if let Some(key) = self.builtin_grab.or_else(|| {
            if pointer.is_grabbed() { None } else { self.builtin_at(x, y) }
        }) {
            let Some(w) = self.windows.iter().find(|w| w.key == key) else {
                return;
            };
            // Three lines a notch of 120, whole ones only: a touchpad sends
            // many small steps.
            let (last, rest) = self.wheel_rest;
            let rest = if last == key && rest.signum() * dy.signum() >= 0 { rest } else { 0 } + dy * 3;
            self.wheel_rest = (key, rest % 120);
            let lines = rest / 120;
            if lines != 0 {
                let (x, y, mods) = (x - w.x, y - w.y, self.mods());
                self.builtin_send(key, rdui::Event::Wheel { x, y, lines, mods });
            }
            return;
        }
        let mut frame = AxisFrame::new(self.time()).source(AxisSource::Wheel);
        for (axis, value) in [(Axis::Horizontal, dx), (Axis::Vertical, dy)] {
            if value != 0 {
                frame = frame.v120(axis, value).value(axis, f64::from(value) / 8.0);
            }
        }
        pointer.axis(self, frame);
        pointer.frame(self);
    }
    fn hit(&self, x: i32, y: i32) -> Option<(u64, WlSurface, Point<f64, Logical>)> {
        for w in crate::window::scene_windows(&self.windows).rev() {
            let Some(m) = self.managed.get(&w.key) else {
                if w.bounds().contains(Rect::new(x, y, 1, 1)) {
                    return None;
                }
                continue;
            };
            let (sx, sy) = (
                x.saturating_sub(w.x).saturating_add(m.geometry.x),
                y.saturating_sub(w.y).saturating_add(m.geometry.y),
            );
            for layer in surface::layers(&m.root).into_iter().rev() {
                if layer.hit(sx, sy) {
                    return Some((
                        w.key,
                        layer.surface,
                        Point::from((
                            w.x.saturating_sub(m.geometry.x).saturating_add(layer.x),
                            w.y.saturating_sub(m.geometry.y).saturating_add(layer.y),
                        ))
                        .to_f64(),
                    ));
                }
            }
        }
        None
    }
    /// The built-in window on top at (x, y), when the top window there is one.
    fn builtin_at(&self, x: i32, y: i32) -> Option<u64> {
        if self.hit(x, y).is_some() {
            return None;
        }
        crate::window::scene_windows(&self.windows)
            .rev()
            .find(|w| w.bounds().contains(Rect::new(x, y, 1, 1)))
            .map(|w| w.key)
            .filter(|k| self.builtins.contains_key(k))
    }
    pub fn pointer(&mut self, x: i32, y: i32, button: Option<(u16, bool)>) {
        if button.is_some_and(|(_, pressed)| pressed) {
            self.desktop_shell.dismissed_start = false;
            self.dismiss_shell_outside(x, y);
        }
        self.pointer_event(x, y, button);
        if button.is_some_and(|(_, pressed)| !pressed) {
            self.desktop_shell.dismissed_start = false;
        }
        self.preview_snap();
    }
    fn pointer_event(&mut self, x: i32, y: i32, button: Option<(u16, bool)>) {
        let old = self.mouse;
        let delta = (
            f64::from(x) - f64::from(self.pointer_input.0),
            f64::from(y) - f64::from(self.pointer_input.1),
        );
        self.pointer_input = (x, y);
        let pointer = self.seat.get_pointer().unwrap();
        let previous = self.hit(old.0, old.1);
        let target = self.hit(x, y);
        let mut constrained = false;
        let mut locked = false;
        if let Some((_, surface, origin)) = &previous {
            with_pointer_constraint(surface, &pointer, |constraint| {
                if let Some(c) = constraint.filter(|c| c.is_active()) {
                    locked = matches!(&*c, PointerConstraint::Locked(_));
                    constrained = locked
                        || target.as_ref().is_none_or(|(_, s, _)| s != surface)
                        || c.region().is_some_and(|r| {
                            !r.contains((Point::from((x, y)).to_f64() - *origin).to_i32_round())
                        });
                }
            });
        }
        let (x, y) = if constrained { old } else { (x, y) };
        self.mouse = (x, y);
        if let Some(grab) = &self.grab {
            let (dx, dy) = (x - grab.pointer.0, y - grab.pointer.1);
            let key = grab.key;
            let initial = grab.initial;
            let edges = grab.edges;
            if let Some(edges) = edges {
                let bits = edges as u32;
                let left = bits & 4 != 0;
                let right = bits & 8 != 0;
                let top = bits & 1 != 0;
                let bottom = bits & 2 != 0;
                let w = (initial.w
                    + if right {
                        dx
                    } else if left {
                        -dx
                    } else {
                        0
                    })
                .max(1);
                let h = (initial.h
                    + if bottom {
                        dy
                    } else if top {
                        -dy
                    } else {
                        0
                    })
                .max(1);
                let Some(m) = self.managed.get(&key) else {
                    // Built-in windows take their new size on release.
                    return self.builtin_pointer(x, y, button);
                };
                if let Role::Toplevel(top) = &m.role {
                    top.with_pending_state(|s| {
                        s.size = Some((w, h).into());
                        s.states.set(xdg_toplevel::State::Resizing);
                    });
                    top.send_pending_configure();
                }
                if let Role::X11(window) = &m.role {
                    let px = if left { initial.x + initial.w - w } else { initial.x };
                    let py = if top { initial.y + initial.h - h } else { initial.y };
                    let _ = window.configure(smithay::utils::Rectangle::new((px, py).into(), (w, h).into()));
                }
                if let Some(win) = self.window(key) {
                    if left {
                        win.x = initial.x + initial.w - w;
                    }
                    if top {
                        win.y = initial.y + initial.h - h;
                    }
                }
            } else if self.windows.iter().any(|w| w.key == key && w.maximized) || self.snapped.contains_key(&key) {
                // A few pixels' jitter in a click doesn't take it off its place.
                if dx.abs() + dy.abs() >= 4 {
                    self.unplace(key);
                }
            } else {
                self.move_window(key, initial.x + dx, initial.y + dy);
            }
        }
        // A client press gives Smithay an implicit grab. All buttons,
        // including the final release over a frame, taskbar or built-in
        // window, must reach that grab before the shell can handle clicks.
        let client_grab = pointer.is_grabbed();
        let zone = (!client_grab && self.grab.is_none() && self.builtin_grab.is_none() && self.popup_grab.is_none())
            .then(|| self.resize_zone(x, y))
            .flatten();
        let cursor = zone.map(|(_, edges)| decoration::edge_cursor(edges));
        if cursor != self.edge_cursor && self.grab.is_none() {
            self.edge_cursor = cursor;
            self.cursor_dirty = true;
        }
        if let (Some((key, edges)), Some((BTN_LEFT, true))) = (zone, button) {
            self.buttons.insert(BTN_LEFT);
            self.focus(key);
            if let Some(w) = self.windows.iter().find(|w| w.key == key) {
                self.grab = Some(Grab { key, pointer: (x, y), initial: w.bounds(), edges: Some(edges) });
            }
            self.snapped.remove(&key);
            return;
        }
        if !client_grab && self.grab.is_none() && (self.builtin_grab.is_some() || self.builtin_at(x, y).is_some()) {
            if self.popup_grab.is_some() && button.is_some_and(|(_, pressed)| pressed) {
                self.dismiss_popups();
            }
            // Wayland surfaces see the pointer leave.
            let pointer = self.seat.get_pointer().unwrap();
            let time = self.time();
            pointer.motion(
                self,
                None,
                &MotionEvent {
                    location: (x as f64, y as f64).into(),
                    serial: SERIAL_COUNTER.next_serial(),
                    time,
                },
            );
            pointer.frame(self);
            return self.builtin_pointer(x, y, button);
        }
        self.builtin_leave(None);
        let mut hit = self.hit(x, y);
        if let Some((key, _, _)) = &hit {
            self.input_activity(*key);
        }
        if let Some(key) = self.popup_grab {
            let client = self.managed.get(&key).map(|m| m.role.client());
            let outside = hit
                .as_ref()
                .is_none_or(|(k, _, _)| self.managed.get(k).map(|m| m.role.client()) != client);
            if outside {
                if button.is_some_and(|(_, pressed)| pressed) {
                    self.dismiss_popups();
                } else {
                    hit = None;
                }
            }
        }
        let serial = SERIAL_COUNTER.next_serial();
        let time = self.time();
        let focus = hit.as_ref().map(|(_, s, p)| (s.clone(), *p));
        if delta != (0.0, 0.0) {
            pointer.relative_motion(
                self,
                previous.as_ref().map(|(_, s, p)| (s.clone(), *p)),
                &RelativeMotionEvent {
                    delta: delta.into(),
                    delta_unaccel: delta.into(),
                    utime: u64::from(time) * 1000,
                },
            );
        }
        if !locked {
            pointer.motion(
                self,
                focus,
                &MotionEvent {
                    location: (x as f64, y as f64).into(),
                    serial,
                    time,
                },
            );
        }
        if let Some((_, surface, _)) = &hit {
            self.activate_constraint(surface, &pointer);
        }
        if button.is_some() && hit.as_ref().is_some_and(|(key, _, _)|
            matches!(self.managed.get(key).map(|m| &m.role), Some(Role::X11(_)))) {
            // Xwayland applies motion at frame, before a button uses that position.
            pointer.frame(self);
        }
        if let Some((button, pressed)) = button {
            if pressed {
                self.buttons.insert(button);
                if !client_grab {
                    if let Some((key, _, _)) = hit {
                        self.focus(key);
                    }
                }
            } else {
                self.buttons.remove(&button);
            }
            pointer.button(
                self,
                &ButtonEvent {
                    button: button.into(),
                    state: if pressed {
                        ButtonState::Pressed
                    } else {
                        ButtonState::Released
                    },
                    serial,
                    time,
                },
            );
            if !pressed && self.buttons.is_empty() {
                if let Some(grab) = self.grab.take() {
                    if let Some(Role::Toplevel(top)) = self.managed.get(&grab.key).map(|m| &m.role) {
                        top.with_pending_state(|s| {
                            s.states.unset(xdg_toplevel::State::Resizing);
                        });
                        top.send_pending_configure();
                    }
                    // Dropped at the screen's left or right edge, a window
                    // takes that half; at the top edge, it maximizes. As on Windows.
                    let (x, y) = self.mouse;
                    if grab.edges.is_some() {
                    } else if x <= 0 || x >= self.viewport.w - 1 {
                        self.snap(grab.key, x > 0);
                    } else if y <= 0 {
                        let _ = self.shell_command(grab.key, "maximize", true);
                    }
                }
            }
        }
        pointer.frame(self);
    }
    pub fn release_inputs(&mut self) {
        self.cancel_alt();
        if let Some(key) = self.active().filter(|key| self.builtins.contains_key(key)) {
            self.builtin_send(key, rdui::Event::CancelPaste);
        }
        self.grab = None;
        self.builtin_grab = None;
        self.dismiss_popups();
        for key in std::mem::take(&mut self.keys) {
            self.key(key, false);
            self.releases += 1;
        }
        for button in std::mem::take(&mut self.buttons) {
            self.pointer(self.mouse.0, self.mouse.1, Some((button, false)));
            self.releases += 1;
        }
        self.grab = None;
        self.preview_snap();
        let pointer = self.seat.get_pointer().unwrap();
        pointer.unset_grab(self, SERIAL_COUNTER.next_serial(), self.time());
        if let Some(surface) = pointer.current_focus() {
            with_pointer_constraint(&surface, &pointer, |c| {
                if let Some(c) = c {
                    c.deactivate();
                }
            });
        }
        self.pointer_input = self.mouse;
        self.seat.get_keyboard().unwrap().unset_grab(self);
        // A synthesized button release can itself open a menu.
        self.close_shell_popups();
    }
    fn begin_grab(
        &mut self,
        top: ToplevelSurface,
        seat: wl_seat::WlSeat,
        serial: Serial,
        edges: Option<xdg_toplevel::ResizeEdge>,
    ) {
        let Some(seat) = Seat::<Self>::from_resource(&seat) else {
            return;
        };
        let Some(pointer) = seat.get_pointer() else {
            return;
        };
        if !pointer.has_grab(serial) || self.buttons.is_empty() {
            return;
        }
        let Some(key) = self.key_for(top.wl_surface()) else {
            return;
        };
        if pointer
            .grab_start_data()
            .and_then(|g| g.focus)
            .is_none_or(|(s, _)| s.client() != top.wl_surface().client())
        {
            return;
        }
        self.ping(key, Instant::now(), true);
        if let Some(window) = self.windows.iter().find(|w| w.key == key) {
            self.grab = Some(Grab {
                key,
                pointer: self.mouse,
                initial: window.bounds(),
                edges,
            });
        }
        if edges.is_some() {
            self.snapped.remove(&key);
        }
    }
    /// Fullscreen covers maximization. Keep the normal bounds until both
    /// states have been cleared, including when the output changes size.
    fn size_rect(&mut self, key: u64, fullscreen: bool, enabled: bool) -> Rect {
        let room = self.content_area(key, self.work_area());
        let window = self.windows.iter().find(|w| w.key == key).unwrap();
        let old = if window.mapped {
            window.bounds()
        } else {
            let initial = Rect::new(window.x, window.y, room.w.min(800), room.h.min(600));
            decoration::fit(room, initial, &self.managed[&key].role)
        };
        let w = self.window(key).unwrap();
        if fullscreen {
            w.fullscreen = enabled;
        } else {
            w.maximized = enabled;
        }
        let full = w.fullscreen;
        let maximized = w.maximized;
        let restore = &mut self.managed.get_mut(&key).unwrap().restore;
        if full || maximized {
            restore.get_or_insert(old);
            if full { self.viewport } else { room }
        } else {
            let normal = restore.take().unwrap_or(old);
            match self.snapped.get(&key) {
                Some(&(right, _)) => self.content_area(key, half(self.work_area(), right)),
                None => normal,
            }
        }
    }

    fn size_state(&mut self, top: ToplevelSurface, fullscreen: bool, enabled: bool) {
        let Some(key) = self.key_for(top.wl_surface()) else { return };
        let rect = self.size_rect(key, fullscreen, enabled);
        let w = self.window(key).unwrap();
        (w.x, w.y) = (rect.x, rect.y);
        let state = if fullscreen {
            xdg_toplevel::State::Fullscreen
        } else {
            xdg_toplevel::State::Maximized
        };
        top.with_pending_state(|s| {
            s.size = Some((rect.w, rect.h).into());
            if enabled {
                s.states.set(state);
            } else {
                s.states.unset(state);
            }
        });
        if top.is_initial_configure_sent() {
            top.send_pending_configure();
        }
        self.stack_shell();
    }
    /// resize-v1: a new output mode. Maximized and fullscreen windows are
    /// configured to it. Fit toplevels to the new work area, leaving
    /// sizes alone whenever they fit. Popups follow their parent.
    pub fn resize(&mut self, width: i32, height: i32) {
        if (width, height) == (self.viewport.w, self.viewport.h) {
            return;
        }
        let mode = Mode {
            size: (width, height).into(),
            refresh: 60000,
        };
        // Advertise one mode, not every size this desktop ever had.
        if let Some(old) = self.output.current_mode() {
            self.output.delete_mode(old);
        }
        self.output.set_preferred(mode);
        self.output
            .change_current_state(Some(mode), None, None, None);
        self.viewport = Rect::new(0, 0, width, height);
        let work = self.work_area();
        let inside = |r: Rect| {
            (
                r.x.clamp(0, (width - r.w).max(0)),
                r.y.clamp(0, (height - r.h).max(0)),
            )
        };
        let mut moved = BTreeMap::new();
        let mut maximized = vec![];
        for w in &mut self.windows {
            if self.desktop_shell.windows.contains_key(&w.key) || self.decorations.frames.contains_key(&w.key) { continue; }
            let Some(m) = self.managed.get_mut(&w.key) else {
                if w.maximized {
                    maximized.push(w.key);
                } else {
                    (w.x, w.y) = inside(w.bounds());
                }
                continue;
            };
            let room = if self.decorations.wanted.contains(&w.key) {
                decoration::inset(work)
            } else {
                work
            };
            let fit = |r| decoration::fit(room, r, &m.role);
            if let Some(restore) = &mut m.restore {
                *restore = fit(*restore);
            }
            if let Some((_, restore)) = self.snapped.get_mut(&w.key) {
                *restore = fit(*restore);
            }
            let area = if w.fullscreen { self.viewport } else { room };
            let full = w.maximized || w.fullscreen;
            let old = w.bounds();
            let rect = if full { area } else { fit(old) };
            match &m.role {
                Role::Toplevel(top) => {
                    let resize = full || (rect.w, rect.h) != (old.w, old.h);
                    top.with_pending_state(|s| {
                        s.bounds = Some((area.w, area.h).into());
                        if resize {
                            s.size = Some((rect.w, rect.h).into());
                        }
                    });
                    if resize && top.is_initial_configure_sent() {
                        top.send_pending_configure();
                    }
                    moved.insert(w.key, (rect.x.saturating_sub(w.x), rect.y.saturating_sub(w.y)));
                    (w.x, w.y) = (rect.x, rect.y);
                }
                Role::Popup(_) => {
                    if let Some(&(dx, dy)) = w.parent.and_then(|p| moved.get(&p)) {
                        moved.insert(w.key, (dx, dy));
                        (w.x, w.y) = (w.x.saturating_add(dx), w.y.saturating_add(dy));
                    }
                }
                Role::X11(window) => {
                    let _ = window.configure(smithay::utils::Rectangle::new(
                        (rect.x, rect.y).into(), (rect.w, rect.h).into()));
                    (w.x, w.y) = (rect.x, rect.y);
                }
            }
        }
        for key in maximized {
            self.builtin_resize(key, work);
        }
        let snapped: Vec<_> = self.snapped.iter().map(|(&key, &(right, _))| (key, right)).collect();
        for (key, right) in snapped {
            if self.windows.iter().any(|w| w.key == key && !w.maximized && !w.fullscreen) {
                self.snap(key, right);
            }
        }
        self.layout_shell();
    }
    fn retire_viewer_selection(&mut self) {
        if self.viewer_selection.take().is_some() {
            // A pending paste belongs to the old copy.
            self.clipboard_waiters.clear();
        }
    }

    pub fn clipboard_set(&mut self, text: String) {
        self.install_selection(text, None);
    }

    pub fn clipboard_offer(&mut self, version: u64, available: bool) {
        if available {
            self.install_selection(String::new(), Some(version));
        } else if data_device::current_data_device_selection_userdata(&self.seat)
            .is_some_and(|s| matches!(*s, Selection::Viewer(_))) {
            self.clipboard_set(String::new());
        }
    }

    fn install_selection(&mut self, text: String, version: Option<u64>) {
        self.retire_viewer_selection();
        rdapps::files::clipboard_changed(version.is_none().then_some(text.as_str()));
        self.copied = false;
        self.clipboard_x11 = false;
        self.clipboard = text.clone();
        self.clipboard_owner = None;
        self.capture_clipboard = false;
        self.clipboard_version += 1;
        let source = if let Some(version) = version {
            self.viewer_selection = Some(ViewerSelection { version, deadline: None, readers: Vec::new() });
            Selection::Viewer(self.clipboard_version)
        } else {
            Selection::Text(text)
        };
        let types = vec!["text/plain;charset=utf-8".into(), "text/plain".into(), "UTF8_STRING".into()];
        data_device::set_data_device_selection(&self.dh, &self.seat, types.clone(), source);
        self.forward_selection(SelectionTarget::Clipboard, Some(types));
    }

    fn viewer_read(&mut self, selection: u64, fd: OwnedFd) {
        if selection != self.clipboard_version {
            return;
        }
        if let Some(copy) = &mut self.viewer_selection {
            if copy.readers.len() < 4 {
                copy.readers.push(fd);
            }
        } else {
            self.write_selection(fd, &self.clipboard.clone());
        }
    }

    pub fn clipboard_request(&mut self, now: Instant) -> Option<u64> {
        let copy = self.viewer_selection.as_mut()?;
        if copy.deadline.is_some() || (copy.readers.is_empty() && self.clipboard_waiters.is_empty()) {
            return None;
        }
        copy.deadline = Some(now + Duration::from_secs(3));
        Some(copy.version)
    }

    pub fn clipboard_supply(&mut self, version: u64, text: &str) {
        if !self.viewer_selection.as_ref().is_some_and(|c| c.version == version && c.deadline.is_some()) {
            return;
        }
        let copy = self.viewer_selection.take().unwrap();
        self.clipboard = text.to_owned();
        for fd in copy.readers {
            self.write_selection(fd, text);
        }
    }

    pub fn copied_text(&mut self) -> Option<String> {
        (std::mem::take(&mut self.copied) && !self.clipboard.is_empty()).then(|| self.clipboard.clone())
    }

    pub fn clipboard_get(&mut self, tag: u64) -> Result<Option<String>, String> {
        if self.viewer_selection.is_none() && !self.capture_clipboard && self.reads.is_empty() {
            return Ok(Some(self.clipboard.clone()));
        }
        if self.clipboard_waiters.len() >= 4 {
            return Err("clipboard request busy".into());
        }
        self.clipboard_waiters.push(tag);
        Ok(None)
    }
    fn capture_selection(&mut self) -> Result<(), String> {
        let Some(mime) = self.clipboard_mime.clone() else {
            return Ok(());
        };
        let (read, write) =
            rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).map_err(|e| e.to_string())?;
        rustix::fs::fcntl_setfl(&read, rustix::fs::OFlags::NONBLOCK).map_err(|e| e.to_string())?;
        let result = if self.clipboard_x11 {
            self.xwm.as_mut().ok_or("X11 clipboard unavailable")?
                .send_selection(SelectionTarget::Clipboard, mime, write).map_err(|e| e.to_string())
        } else {
            data_device::request_data_device_client_selection(&self.seat, mime, write).map_err(|e| e.to_string())
        };
        match result {
            Ok(()) => {
                self.reads.push(ClipRead {
                    file: File::from(read),
                    data: vec![],
                    deadline: Instant::now() + Duration::from_secs(3),
                    version: self.clipboard_version,
                    tag: 0,
                });
                Ok(())
            }
            Err(_) => Ok(()),
        }
    }
    pub fn clipboard_io(&mut self, now: Instant) -> Vec<(u64, String)> {
        if self.viewer_selection.as_ref().and_then(|c| c.deadline).is_some_and(|limit| now >= limit) {
            self.viewer_selection = None;
        }
        if self.capture_clipboard {
            self.capture_clipboard = false;
            self.reads.clear();
            let _ = self.capture_selection();
        }
        let mut replies = vec![];
        let mut buffer = [0; 8192];
        self.reads.retain_mut(|r| {
            if now >= r.deadline || r.version != self.clipboard_version {
                return false;
            }
            match r.file.read(&mut buffer) {
                Ok(0) => {
                    // Some selection owners include the C string terminator.
                    if r.data.last() == Some(&0) {
                        r.data.pop();
                    }
                    if let Ok(text) = String::from_utf8(std::mem::take(&mut r.data)) {
                        if text.len() <= 65536 && !text.contains('\0') {
                            replies.push((r.tag, text));
                        }
                    }
                    false
                }
                Ok(n) => {
                    r.data.extend_from_slice(&buffer[..n]);
                    r.data.len() <= 65537
                }
                Err(e) => {
                    e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::Interrupted
                }
            }
        });
        self.writes.retain_mut(|w| {
            if now >= w.deadline {
                return false;
            }
            match w.file.write(&w.data[w.offset..]) {
                Ok(n) => {
                    w.offset += n;
                    w.offset < w.data.len()
                }
                Err(e) => {
                    e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::Interrupted
                }
            }
        });
        if self.clipboard_owner.as_ref().is_some_and(|s| !s.is_alive()) && self.reads.is_empty() {
            let text = replies.last().map_or(&self.clipboard, |(_, text)| text);
            self.clipboard_set(text.clone());
        }
        for (_, text) in replies.drain(..) {
            self.clipboard = text;
            self.copied = true;
        }
        if self.reads.is_empty() && self.viewer_selection.is_none() {
            for tag in self.clipboard_waiters.drain(..) {
                replies.push((tag, self.clipboard.clone()));
            }
        }
        replies
    }
    pub fn clipboard_fds<'a>(&'a self, out: &mut Vec<(BorrowedFd<'a>, calloop::Interest)>) {
        out.extend(
            self.reads
                .iter()
                .map(|r| (r.file.as_fd(), calloop::Interest::READ)),
        );
        out.extend(
            self.writes
                .iter()
                .map(|w| (w.file.as_fd(), calloop::Interest::WRITE)),
        );
    }
    pub fn clipboard_deadline(&self) -> Option<Instant> {
        self.reads
            .iter()
            .map(|r| r.deadline)
            .chain(self.writes.iter().map(|w| w.deadline))
            .chain(self.viewer_selection.as_ref().and_then(|c| c.deadline))
            .min()
    }
    pub fn cancel_clipboard(&mut self) {
        self.retire_viewer_selection();
        self.copied = false;
        self.clipboard_waiters.clear();
        self.writes.clear();
    }
    pub fn delivered(&mut self, key: u64, ready: bool, video_interval: Option<Duration>) {
        if let Some(m) = self.managed.get_mut(&key) {
            m.pacing.delivered = ready;
            m.pacing.video_interval = video_interval;
        }
    }
    pub fn storm(&self, key: u64) -> bool {
        self.managed.get(&key).is_some_and(|m| m.pacing.storm)
    }
    fn pointer_grab_key(&self) -> Option<u64> {
        let pointer = self.seat.get_pointer().unwrap();
        pointer
            .grab_start_data()
            .and_then(|s| s.focus)
            .and_then(|(s, _)| self.root_key(&s))
            .or_else(|| {
                let surface = pointer.current_focus()?;
                let active = with_pointer_constraint(&surface, &pointer, |c| {
                    c.is_some_and(|c| c.is_active())
                });
                active.then(|| self.root_key(&surface)).flatten()
            })
    }
    pub fn has_grab(&self) -> bool {
        self.grab.is_some() || self.popup_grab.is_some() || self.pointer_grab_key().is_some()
    }
    fn activate_constraint(&mut self, surface: &WlSurface, pointer: &PointerHandle<Self>) {
        if !self.viewer_attached || pointer.current_focus().as_ref() != Some(surface) {
            return;
        }
        let Some((key, under, origin)) = self.hit(self.mouse.0, self.mouse.1) else {
            return;
        };
        if under != *surface || !self.windows.iter().any(|w| w.key == key && w.responding) {
            return;
        }
        let point = (Point::from(self.mouse).to_f64() - origin).to_i32_round();
        let activated = with_pointer_constraint(surface, pointer, |c| {
            if let Some(c) = c.filter(|c| !c.is_active()) {
                if c.region().is_none_or(|r| r.contains(point)) {
                    c.activate();
                    return true;
                }
            }
            false
        });
        if activated {
            self.ping(key, Instant::now(), true);
        }
    }
    fn input_activity(&mut self, key: u64) {
        let now = Instant::now();
        if let Some(m) = self.managed.get_mut(&key) {
            m.input_until = now + Duration::from_secs(5);
        }
        self.ping(key, now, false);
    }
    fn ping(&mut self, key: u64, now: Instant, force: bool) {
        let Some(m) = self.managed.get(&key) else {
            return;
        };
        if m.pending_ping
            || (!force
                && m.last_ping
                    .is_some_and(|at| now.duration_since(at) < Duration::from_secs(5)))
        {
            return;
        }
        if let Role::X11(window) = &m.role {
            let timestamp = now.duration_since(self.start).as_millis() as u32;
            if window.send_ping(timestamp).is_ok_and(|sent| sent) {
                let m = self.managed.get_mut(&key).unwrap();
                m.last_ping = Some(now);
                m.pending_ping = true;
            }
            return;
        }
        let Some(client) = m.role.client() else { return };
        if let Some(last) = self
            .managed
            .values()
            .find(|m| m.role.client().as_ref() == Some(&client) && m.pending_ping)
            .and_then(|m| m.last_ping)
        {
            let m = self.managed.get_mut(&key).unwrap();
            m.last_ping = Some(last);
            m.pending_ping = true;
            return;
        }
        if client.send_ping(SERIAL_COUNTER.next_serial()).is_ok() {
            for m in self
                .managed
                .values_mut()
                .filter(|m| m.role.client().as_ref() == Some(&client))
            {
                m.last_ping = Some(now);
                m.pending_ping = true;
            }
        }
    }
    pub fn health(&mut self, now: Instant) -> Option<Instant> {
        let mut next: Option<Instant> = None;
        let mut failed = vec![];
        let mut ping = vec![];
        for (&key, m) in &self.managed {
            let Some(last) = m.last_ping else {
                continue;
            };
            let at = last + Duration::from_secs(5);
            if m.pending_ping {
                if now >= at {
                    failed.push(key);
                } else {
                    next = Some(next.map_or(at, |old| old.min(at)));
                }
            } else if m.input_until > now {
                if now >= at {
                    ping.push(key);
                } else {
                    next = Some(next.map_or(at, |old| old.min(at)));
                }
            }
        }
        for key in failed {
            self.managed.get_mut(&key).unwrap().pending_ping = false;
            if let Some(w) = self.window(key) {
                if w.responding {
                    w.responding = false;
                    let note = format!("app not responding: pid {:?}, {}", w.pid, w.title);
                    self.notices.push(note);
                }
            }
            if self.grab.as_ref().is_some_and(|g| g.key == key)
                || self.popup_grab == Some(key)
                || self.pointer_grab_key() == Some(key)
            {
                self.release_inputs();
            }
        }
        for key in ping {
            self.ping(key, now, false);
            if self.managed[&key].pending_ping {
                let at = now + Duration::from_secs(5);
                next = Some(next.map_or(at, |old| old.min(at)));
            }
        }
        next
    }
    fn dismiss_popups(&mut self) {
        if let Some(key) = self.popup_grab {
            self.dismiss_window_popups(self.popup_owner(key).unwrap_or(key));
        }
    }

    /// A keyboard-opened or browser menu may leave the keyboard with its
    /// toplevel. Dismiss its popup stack from the top down, without touching
    /// sibling windows of the same application.
    fn dismiss_window_popups(&mut self, owner: u64) -> bool {
        // A grab may already exist before the popup has attached a buffer.
        let grabbed = self.popup_grab.take();
        let popups: Vec<_> = self.windows.iter().rev().filter_map(|w| {
            let Role::Popup(popup) = &self.managed.get(&w.key)?.role else { return None };
            (Some(w.key) == grabbed || (w.mapped && !w.minimized && self.popup_owner(w.key) == Some(owner)))
                .then(|| (w.key, popup.clone()))
        }).collect();
        for (key, popup) in &popups {
            popup.send_popup_done();
            self.window(*key).unwrap().minimized = true;
        }
        !popups.is_empty()
    }
    fn focus_next(&mut self) {
        if let Some(key) = self
            .windows
            .iter()
            .rev()
            .find(|w| {
                w.mapped
                    && !w.minimized
                    && self.shell_focusable(w.key)
                    && self.managed.get(&w.key).is_none_or(|m| m.root.is_alive())
            })
            .map(|w| w.key)
        {
            self.focus(key);
        } else {
            for window in &mut self.windows {
                window.focused = false;
            }
            self.seat
                .get_keyboard()
                .unwrap()
                .set_focus(self, None, SERIAL_COUNTER.next_serial());
        }
    }
}

/// Built-in windows (`builtin.rs`): the same list, stacking and focus as
/// Wayland windows, with the app in place of a client.
impl Compositor {
    /// Shows a started built-in app in a new, focused window.
    pub fn add_builtin(&mut self, builtin: Builtin, app_id: &str) -> u64 {
        let key = self.insert_builtin(builtin, app_id);
        self.focus(key);
        key
    }

    /// A viewer attached, one that draws glass or not. Draws every built-in
    /// window again: the commands show it whole to a viewer that has nothing
    /// yet, in a fraction of its pixels' bytes.
    pub fn viewer_glass(&mut self, enabled: bool) {
        self.glass = enabled;
        let keys: Vec<u64> = self.builtins.keys().copied().collect();
        for key in keys {
            if let Some(b) = self.builtins.get_mut(&key) {
                b.set_glass(enabled);
                let (width, height) = b.size();
                self.builtin_send(key, rdui::Event::Resize { width, height });
            }
        }
    }

    fn insert_builtin(&mut self, mut builtin: Builtin, app_id: &str) -> u64 {
        let key = self.next_key;
        self.next_key += 1;
        if self.glass {
            builtin.set_glass(true);
            builtin.repaint();
        }
        let (w, h) = builtin.size();
        let area = self.work_area();
        let mut window = Window::new(key, w as u16, h as u16, builtin.alpha());
        // New windows cascade; the shell and frames don't count.
        let count = self.windows.iter()
            .filter(|w| !self.desktop_shell.windows.contains_key(&w.key) && !self.is_frame(w.key)).count();
        window.x = 32 + (count as i32 % 10) * 28;
        window.y = 32 + (count as i32 % 10) * 28;
        (window.x, window.y) = (
            window.x.clamp(0, (area.w - w).max(0)),
            window.y.clamp(0, (area.h - h).max(0)),
        );
        window.app_id = app_id.into();
        window.deep = true;
        self.windows.push(window);
        self.builtins.insert(key, builtin);
        self.builtin_sync(key);
        self.stack_shell();
        key
    }

    fn remove_builtin(&mut self, key: u64) {
        let owner = self.menu_window(key);
        let menus: Vec<u64> = self.menus(key);
        let shell = self.desktop_shell.windows.remove(&key).is_some();
        self.builtins.remove(&key);
        self.builtin_restore.remove(&key);
        self.snapped.remove(&key);
        if self.builtin_grab == Some(key) {
            self.builtin_grab = None;
        }
        if self.grab.as_ref().is_some_and(|g| g.key == key) {
            self.grab = None;
        }
        if self.builtin_hover == Some(key) {
            self.builtin_hover = None;
        }
        if self.menu_owner == Some(key) {
            self.menu_owner = None;
        }
        let focused = self.windows.iter().any(|w| w.key == key && w.focused);
        self.windows.retain(|w| w.key != key);
        for menu in menus {
            self.remove_builtin(menu);
        }
        if focused {
            match owner.filter(|&k| self.windows.iter().any(|w| w.key == k && !w.minimized)) {
                Some(owner) => self.focus(owner),
                None => self.focus_next(),
            }
        }
        if shell { self.layout_shell(); }
    }

    /// Queues `event` for a built-in app and runs every queued event.
    pub fn builtin_send(&mut self, key: u64, event: rdui::Event) {
        self.builtin_events.push_back((key, event));
        if self.builtin_events.len() > 1 {
            // Already delivering; this one follows in order.
            return;
        }
        while let Some((key, event)) = self.builtin_events.front().cloned() {
            self.builtin_deliver(key, &event);
            self.builtin_events.pop_front();
        }
    }

    fn builtin_deliver(&mut self, key: u64, event: &rdui::Event) {
        self.builtin_event(key, event);
        let actions = std::mem::take(&mut self.desktop_shell.desktop.borrow_mut().actions);
        for action in actions { self.shell_action(action); }
    }

    fn builtin_event(&mut self, key: u64, event: &rdui::Event) {
        let Some(b) = self.builtins.get_mut(&key) else {
            return;
        };
        let outcome = match *event {
            rdui::Event::Down { x, y, button, mods, .. } => b.down(x, y, button, mods),
            ref e => b.event(e),
        };
        let Some(cx) = outcome else {
            let title = self.windows.iter().find(|w| w.key == key).map(|w| w.title.clone());
            self.notices.push(format!("built-in app failed and was closed: {}", title.unwrap_or_default()));
            return self.remove_builtin(key);
        };
        self.builtin_sync(key);
        if let Some(content) = self.framed(key) {
            return self.frame_actions(content, &cx);
        }
        if cx.close {
            return self.remove_builtin(key);
        }
        if let Some(text) = cx.copy {
            self.clipboard_set(text);
            self.copied = true;
        }
        if let Some(menu) = cx.menu {
            self.open_app_menu(key, menu);
        }
        if let Some(action) = cx.files {
            self.file_actions.push((key, action));
        }
        if cx.paste {
            match self.clipboard_get(PASTE | key) {
                Ok(Some(text)) => self.builtin_events.push_back((key, rdui::Event::Paste(text))),
                Ok(None) => {}
                Err(_) => {}
            }
        }
        if cx.minimize {
            self.minimize_family(key);
        }
        if cx.maximize {
            self.builtin_maximize(key);
        }
        if cx.start_move && !self.buttons.is_empty() {
            if let Some(w) = self.windows.iter().find(|w| w.key == key) {
                self.grab = Some(Grab {
                    key,
                    pointer: self.mouse,
                    initial: w.bounds(),
                    edges: None,
                });
                self.builtin_grab = None;
            }
        }
        for (app, arg) in cx.open {
            self.launches.push(vec![app, arg]);
        }
    }

    /// Copies what the app changed into its window and records the damage.
    fn builtin_sync(&mut self, key: u64) {
        let Some(b) = self.builtins.get_mut(&key) else {
            return;
        };
        let (w, h) = b.size();
        let (alpha, glass, solid, title) = (b.alpha(), b.glass(), b.solid(), b.title());
        let changed = b.changed.take();
        let Some(window) = self.windows.iter_mut().find(|win| win.key == key) else {
            return;
        };
        window.title = title;
        (window.glass, window.solid) = (glass, solid);
        let Some(rect) = changed.and_then(|r| r.intersection(Rect::new(0, 0, w, h))) else {
            return;
        };
        let step = 2 + usize::from(alpha);
        let stride = w as usize * step;
        if (i32::from(window.signature.width), i32::from(window.signature.height), window.pixel_alpha) != (w, h, alpha) {
            (window.signature.width, window.signature.height) = (w as u16, h as u16);
            (window.signature.alpha, window.pixel_alpha) = (alpha, alpha);
            window.stride = stride;
            window.pixels = Arc::new(b.pixels().to_vec());
        } else {
            let pixels = Arc::make_mut(&mut window.pixels);
            for y in rect.y as usize..(rect.y + rect.h) as usize {
                let row = y * stride + rect.x as usize * step..y * stride + (rect.x + rect.w) as usize * step;
                pixels[row.clone()].copy_from_slice(&b.pixels()[row]);
            }
        }
        self.damage.push((key, rect));
    }

    /// The pointer is over `key` now: the built-in window it was over
    /// hears that it left.
    fn builtin_leave(&mut self, key: Option<u64>) {
        if self.builtin_hover == key {
            return;
        }
        if let Some(old) = std::mem::replace(&mut self.builtin_hover, key) {
            self.builtin_send(old, rdui::Event::Leave);
        }
    }

    fn mods(&self) -> rdui::Mods {
        let m = self.seat.get_keyboard().unwrap().modifier_state();
        rdui::Mods { ctrl: m.ctrl, shift: m.shift, alt: m.alt }
    }

    /// The pointer over, or grabbed by, a built-in window.
    fn builtin_pointer(&mut self, x: i32, y: i32, button: Option<(u16, bool)>) {
        if let Some((button, pressed)) = button {
            if pressed {
                self.buttons.insert(button);
            } else {
                self.buttons.remove(&button);
            }
        }
        if let Some(grab) = &self.grab {
            // A built-in window's resize ends with the button.
            if self.buttons.is_empty() {
                let rect = resized(grab, self.mouse);
                let key = grab.key;
                self.grab = None;
                self.builtin_resize(key, rect);
            }
            return;
        }
        let Some(key) = self.builtin_grab.or_else(|| self.builtin_at(x, y)) else {
            return;
        };
        let Some(w) = self.windows.iter().find(|w| w.key == key) else {
            self.builtin_grab = None;
            return;
        };
        let bounds = w.bounds();
        let (wx, wy) = (x - bounds.x, y - bounds.y);
        self.builtin_leave(Some(key));
        match button {
            None => self.builtin_send(key, rdui::Event::Move { x: wx, y: wy }),
            Some((code, true)) => {
                // Borders were resize_zone's; a press here is the window's.
                // Title bars and taskbar entries raise the current dialog.
                // A click inside the app can still focus a modeless parent.
                if let Some(content) = self.framed(key) {
                    self.activate_family(content);
                } else {
                    self.focus(key);
                }
                self.builtin_grab = Some(key);
                if let Some(button) = mouse_button(code) {
                    let (clicks, mods) = (1, self.mods());
                    // Controls light up under the pointer, wherever it came from.
                    self.builtin_send(key, rdui::Event::Move { x: wx, y: wy });
                    self.builtin_send(key, rdui::Event::Down { x: wx, y: wy, button, clicks, mods });
                }
            }
            Some((code, false)) => {
                if let Some(button) = mouse_button(code) {
                    self.builtin_send(key, rdui::Event::Up { x: wx, y: wy, button });
                }
                if self.buttons.is_empty() {
                    self.builtin_grab = None;
                }
            }
        }
    }

    /// A built-in window takes `rect`: its app paints the new size, which
    /// goes as tiles under a new epoch.
    fn builtin_resize(&mut self, key: u64, rect: Rect) {
        let (min_w, min_h) = if self.desktop_shell.windows.contains_key(&key) || self.is_frame(key) { (1, 1) }
            else { crate::builtin::MIN };
        let (w, h) = (rect.w.max(min_w).min(u16::MAX.into()), rect.h.max(min_h).min(u16::MAX.into()));
        if let Some(window) = self.window(key) {
            (window.x, window.y) = (rect.x, rect.y);
        }
        self.builtin_send(key, rdui::Event::Resize { width: w, height: h });
    }

    fn builtin_maximize(&mut self, key: u64) {
        let viewport = self.work_area();
        let Some(window) = self.window(key) else {
            return;
        };
        let bounds = window.bounds();
        window.maximized = !window.maximized;
        let rect = if window.maximized {
            self.builtin_restore.insert(key, bounds);
            viewport
        } else {
            self.builtin_restore.remove(&key).unwrap_or(bounds)
        };
        let maximized = self.windows.iter().any(|w| w.key == key && w.maximized);
        self.builtin_send(key, rdui::Event::Maximized(maximized));
        self.builtin_resize(key, rect);
    }

    /// Wayland clients do not need a configure for a move, but X11
    /// clients need their root coordinates for menus and other popups.
    fn move_window(&mut self, key: u64, x: i32, y: i32) {
        let Some(w) = self.window(key) else { return };
        (w.x, w.y) = (x, y);
        let rect = w.bounds();
        if let Some(Managed { role: Role::X11(window), .. }) = self.managed.get(&key) {
            let _ = window.configure(smithay::utils::Rectangle::new(
                (x, y).into(), (rect.w, rect.h).into()));
        }
    }

    /// Moves and sizes a toplevel's content to `rect`.
    fn place(&mut self, key: u64, rect: Rect) {
        if self.builtins.contains_key(&key) {
            return self.builtin_resize(key, rect);
        }
        if let Some(Managed { role: Role::Toplevel(top), .. }) = self.managed.get(&key) {
            top.with_pending_state(|s| s.size = Some((rect.w, rect.h).into()));
            if top.is_initial_configure_sent() {
                top.send_pending_configure();
            }
        }
        if let Some(Managed { role: Role::X11(window), .. }) = self.managed.get(&key) {
            let _ = window.configure(smithay::utils::Rectangle::new(
                (rect.x, rect.y).into(), (rect.w, rect.h).into()));
        }
        if let Some(w) = self.window(key) {
            (w.x, w.y) = (rect.x, rect.y);
        }
    }

    /// Clears a window's maximized state without restoring its size, and
    /// returns where restoring would have put it.
    fn take_maximized(&mut self, key: u64) -> Option<Rect> {
        let w = self.window(key).filter(|w| w.maximized)?;
        w.maximized = false;
        match self.managed.get_mut(&key) {
            Some(m) => {
                if let Role::Toplevel(top) = &m.role {
                    top.with_pending_state(|s| {
                        s.states.unset(xdg_toplevel::State::Maximized);
                    });
                }
                if let Role::X11(window) = &m.role { let _ = window.set_maximized(false); }
                m.restore.take()
            }
            None => {
                self.builtin_send(key, rdui::Event::Maximized(false));
                self.builtin_restore.remove(&key)
            }
        }
    }

    /// Puts a toplevel in the work area's left or right half, as Windows
    /// snaps it, and remembers where it was before.
    pub(super) fn snap(&mut self, key: u64, right: bool) {
        let Some(bounds) = self.windows.iter().find(|w| w.key == key && self.app_toplevel(w) && !w.fullscreen).map(|w| w.bounds()) else {
            return;
        };
        let maximized = self.take_maximized(key);
        let restore = self.snapped.get(&key).map(|s| s.1).or(maximized).unwrap_or(bounds);
        self.snapped.insert(key, (right, restore));
        let rect = self.content_area(key, half(self.work_area(), right));
        self.place(key, rect);
    }

    /// A maximized or snapped window being dragged takes its old size back,
    /// with the pointer at the same fraction of its width, as on Windows.
    fn unplace(&mut self, key: u64) {
        let Some(&Grab { initial, pointer, .. }) = self.grab.as_ref() else {
            return;
        };
        let maximized = self.take_maximized(key);
        let Some(old) = self.snapped.remove(&key).map(|s| s.1).or(maximized) else {
            return;
        };
        let x = self.mouse.0 - (pointer.0 - initial.x) * old.w / initial.w.max(1);
        let rect = Rect::new(x, initial.y + self.mouse.1 - pointer.1, old.w, old.h);
        self.place(key, rect);
        if let Some(grab) = &mut self.grab {
            (grab.initial, grab.pointer) = (rect, self.mouse);
        }
    }

    /// A clipboard read for a built-in app's paste; false if `tag` isn't one.
    pub fn builtin_paste(&mut self, tag: u64, text: String) -> bool {
        if tag & PASTE == 0 {
            return false;
        }
        self.builtin_send(tag & !PASTE, rdui::Event::Paste(text));
        true
    }

    /// The apps' descriptors, to poll for reading.
    pub fn builtin_fds(&self) -> Vec<(u64, std::os::fd::RawFd)> {
        self.builtins.iter().flat_map(|(&k, b)| b.fds().into_iter().map(move |fd| (k, fd))).collect()
    }

    /// The earliest timer an app asked for.
    pub fn builtin_deadline(&self) -> Option<Instant> {
        self.builtins.values().filter_map(|b| b.wake_at).min()
    }

    /// Wakes the apps whose timers are due.
    pub fn builtin_timers(&mut self, now: Instant) {
        let due: Vec<_> = self
            .builtins
            .iter_mut()
            .filter(|(_, b)| b.wake_at.is_some_and(|at| at <= now))
            .map(|(&k, b)| {
                b.wake_at = None;
                k
            })
            .collect();
        for key in due {
            self.builtin_send(key, rdui::Event::Wake);
        }
    }

    /// ime-v1: the focused window's active text field, as (window key,
    /// cursor in window coordinates, purpose).
    pub fn ime(&self) -> Option<(u64, Rect, crate::text_input::Purpose)> {
        let w = self.windows.iter().find(|w| w.focused && !w.minimized)?;
        if let Some(b) = self.builtins.get(&w.key) {
            let (r, purpose) = b.ime()?;
            return Some((w.key, r, purpose));
        }
        let m = self.managed.get(&w.key)?;
        let ((x, y, width, height), purpose) = self.text_inputs.active()?;
        // Surface coordinates include client-side shadows; the window doesn't.
        let r = Rect::new(x - m.geometry.x, y - m.geometry.y, width, height);
        Some((w.key, r, purpose))
    }

    /// COMMAND `text`: the client's input method chose `text`. False when no
    /// field takes it.
    pub fn text(&mut self, text: &str) -> bool {
        let Some(key) = self.windows.iter().find(|w| w.focused).map(|w| w.key) else {
            return false;
        };
        if self.builtins.contains_key(&key) {
            if self.builtins[&key].ime().is_none() {
                return false;
            }
            self.builtin_send(key, rdui::Event::Input(text.to_owned()));
            return true;
        }
        self.text_inputs.commit(text)
    }

    /// Closing from the shell: the app answers, perhaps after asking.
    pub fn builtin_close(&mut self, key: u64) {
        self.builtin_send(key, rdui::Event::Close);
    }

    pub fn shell_command(&mut self, key: u64, operation: &str, on: bool) -> Result<(), String> {
        let window = self.windows.iter().find(|w| w.key == key && self.app_toplevel(w))
            .ok_or("The window is no longer available")?;
        let maximized = window.maximized;
        match operation {
            "activate" => self.activate_family(key),
            "minimize" => self.minimize_family(key),
            "maximize" if self.builtins.contains_key(&key) => {
                if maximized != on { self.builtin_maximize(key); }
            }
            "close" if self.builtins.contains_key(&key) => self.builtin_close(key),
            "maximize" | "close" => {
                if let Some(Managed { role: Role::X11(window), .. }) = self.managed.get(&key) {
                    let window = window.clone();
                    if operation == "close" {
                        let _ = window.close();
                        self.ping(key, Instant::now(), true);
                    }
                    else { self.x11_size_state(&window, false, on); }
                    return Ok(());
                }
                let Some(Managed { role: Role::Toplevel(top), .. }) = self.managed.get(&key) else {
                    return Err("The window is no longer available".into());
                };
                let top = top.clone();
                if operation == "close" { top.send_close(); }
                else { self.size_state(top, false, on); }
            }
            _ => return Err("Unknown window operation".into()),
        }
        Ok(())
    }
    pub fn cursor(&mut self) -> &serde_json::Value {
        let focused = self.seat.get_pointer().unwrap().current_focus().is_some();
        if self.cursor_dirty || focused != self.cursor_focused {
            self.cursor_dirty = false;
            self.cursor_focused = focused;
            self.cursor_cached = if let Some(shape) = self.edge_cursor {
                serde_json::json!({"shape": shape})
            } else if !focused {
                serde_json::json!({"shape":"default"})
            } else if let Some(surface) = &self.cursor_surface {
                surface.upgrade().map(|surface| surface::cursor(&surface))
                    .unwrap_or_else(|_| serde_json::json!({"shape":"default"}))
            } else {
                self.cursor_shape.clone()
            };
        }
        &self.cursor_cached
    }
}

/// The left or right half of `area`, where a window snaps.
fn half(area: Rect, right: bool) -> Rect {
    let w = area.w / 2;
    if right {
        Rect::new(area.x + area.w - w, area.y, w, area.h)
    } else {
        Rect::new(area.x, area.y, area.w - w, area.h)
    }
}

/// Clipboard tags for built-in apps' pastes, beside attachment ids.
const PASTE: u64 = 1 << 62;
const BTN_LEFT: u16 = 0x110;

fn mouse_button(code: u16) -> Option<rdui::Button> {
    match code {
        0x110 => Some(rdui::Button::Left),
        0x111 => Some(rdui::Button::Right),
        0x112 => Some(rdui::Button::Middle),
        _ => None,
    }
}

/// The edges a press within 4 px of a window's border resizes.
/// Where a resize grab puts the window, as the Wayland path computes it.
fn resized(grab: &Grab, mouse: (i32, i32)) -> Rect {
    let (dx, dy) = (mouse.0 - grab.pointer.0, mouse.1 - grab.pointer.1);
    let bits = grab.edges.map_or(0, |e| e as u32);
    let r = grab.initial;
    let (left, right, top, bottom) = (bits & 4 != 0, bits & 8 != 0, bits & 1 != 0, bits & 2 != 0);
    let w = r.w + if right { dx } else if left { -dx } else { 0 };
    let h = r.h + if bottom { dy } else if top { -dy } else { 0 };
    let x = if left { r.x + r.w - w } else { r.x };
    let y = if top { r.y + r.h - h } else { r.y };
    Rect::new(x, y, w.max(1), h.max(1))
}

/// A key press for a built-in app, from the session's keymap.
fn key_event(
    mods: &smithay::input::keyboard::ModifiersState,
    handle: &smithay::input::keyboard::KeysymHandle,
) -> Option<rdui::Event> {
    use rdui::Key;
    use smithay::input::keyboard::Keysym;
    let sym = handle.modified_sym();
    let key = match sym {
        Keysym::Return | Keysym::KP_Enter => Key::Enter,
        Keysym::Tab | Keysym::ISO_Left_Tab => Key::Tab,
        Keysym::BackSpace => Key::Backspace,
        Keysym::Delete | Keysym::KP_Delete => Key::Delete,
        Keysym::Escape => Key::Escape,
        Keysym::Left | Keysym::KP_Left => Key::Left,
        Keysym::Right | Keysym::KP_Right => Key::Right,
        Keysym::Up | Keysym::KP_Up => Key::Up,
        Keysym::Down | Keysym::KP_Down => Key::Down,
        Keysym::Home | Keysym::KP_Home => Key::Home,
        Keysym::End | Keysym::KP_End => Key::End,
        Keysym::Page_Up | Keysym::KP_Page_Up => Key::PageUp,
        Keysym::Page_Down | Keysym::KP_Page_Down => Key::PageDown,
        Keysym::Insert | Keysym::KP_Insert => Key::Insert,
        s if (Keysym::F1.raw()..=Keysym::F12.raw()).contains(&s.raw()) => {
            Key::F((s.raw() - Keysym::F1.raw() + 1) as u8)
        }
        _ => {
            // Shortcuts match the unshifted Latin key, as Ctrl+S does on any layout.
            let raw = handle.raw_latin_sym_or_raw_current_sym().unwrap_or(sym);
            let c = raw.key_char().or(sym.key_char()).filter(|c| !c.is_control())?;
            Key::Char(c.to_lowercase().next().unwrap_or(c))
        }
    };
    let m = rdui::Mods { ctrl: mods.ctrl, shift: mods.shift, alt: mods.alt };
    let text = sym
        .key_char()
        .filter(|c| !c.is_control() && !m.ctrl && !m.alt)
        .map(String::from);
    Some(rdui::Event::Key { key, mods: m, text })
}

impl CompositorHandler for Compositor {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor
    }
    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        if let Some(data) = client.get_data::<XWaylandClientData>() {
            &data.compositor_state
        } else {
            &client.get_data::<ClientState>().unwrap().compositor
        }
    }
    fn new_surface(&mut self, surface: &WlSurface) {
        surface::initialize(surface);
    }
    fn commit(&mut self, surface: &WlSurface) {
        if compositor::is_sync_subsurface(surface) {
            return;
        }
        let mut root = surface.clone();
        while let Some(parent) = compositor::get_parent(&root) {
            root = parent;
        }
        if self.cursor_surface.as_ref().is_some_and(|s| s.upgrade().is_ok_and(|s| s == root)) {
            self.cursor_dirty = true;
        }
        if let Some(key) = self.key_for(&root) {
            match &self.managed[&key].role {
                Role::Toplevel(top) if !top.is_initial_configure_sent() => {
                    // Decoration negotiation happens after get_toplevel.
                    // Leave room for the frame when suggesting an initial size.
                    let area = self.content_area(key, self.work_area());
                    let dialog = top.parent().is_some();
                    top.with_pending_state(|s| {
                        s.bounds = Some((area.w, area.h).into());
                        // Let the toolkit size a confirmation to its contents.
                        if !dialog {
                            s.size.get_or_insert_with(|| (area.w.min(800), area.h.min(600)).into());
                        }
                    });
                    top.send_configure();
                }
                Role::Popup(popup) if !popup.is_initial_configure_sent() => {
                    let _ = popup.send_configure();
                }
                _ => {}
            }
            let budget = self.pixels.clone();
            if surface::acquire(&root, self.window(key), &budget) {
                self.rebuild(key);
            }
        } else {
            surface::acquire(&root, None, &self.pixels);
        }
    }
    fn destroyed(&mut self, surface: &WlSurface) {
        // A cursor's child may already have lost its parent by this callback.
        if self.cursor_surface.is_some() { self.cursor_dirty = true; }
        if let Some(key) = self.key_for(surface) {
            self.remove_managed(key);
        } else if compositor::get_role(surface) == Some(compositor::SUBSURFACE_ROLE) {
            let keys: Vec<_> = self.managed.keys().copied().collect();
            for key in keys {
                self.rebuild(key);
            }
        }
    }
}
impl BufferHandler for Compositor {
    fn buffer_destroyed(&mut self, _: &wl_buffer::WlBuffer) {}
}
impl ShmHandler for Compositor {
    fn shm_state(&self) -> &ShmState {
        &self.shm
    }
}
impl OutputHandler for Compositor {}
impl smithay::wayland::tablet_manager::TabletSeatHandler for Compositor {}
impl SeatHandler for Compositor {
    type KeyboardFocus = KeyboardFocus;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;
    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seats
    }
    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&KeyboardFocus>) {
        let surface = focused.and_then(WaylandFocus::wl_surface);
        self.text_inputs.focus(surface.as_deref());
        let client = surface.and_then(|s| s.client());
        data_device::set_data_device_focus(&self.dh, seat, client.clone());
        primary_selection::set_primary_focus(&self.dh, seat, client);
    }
    fn cursor_image(&mut self, _: &Seat<Self>, status: CursorImageStatus) {
        self.cursor_dirty = true;
        self.cursor_surface = None;
        match status {
            CursorImageStatus::Surface(surface) => {
                self.cursor_surface = Some(surface.downgrade());
                if !self.cursors.iter().any(|(s, _)| s.upgrade().is_ok_and(|s| s == surface)) {
                    self.cursors.push((surface.downgrade(), Instant::now() - Duration::from_millis(100)));
                }
            }
            CursorImageStatus::Named(shape) => self.cursor_shape = serde_json::json!({"shape":shape.name()}),
            CursorImageStatus::Hidden => self.cursor_shape = serde_json::json!({"hidden":true}),
        }
    }
}
impl XdgShellHandler for Compositor {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.shell
    }
    fn new_toplevel(&mut self, top: ToplevelSurface) {
        self.insert(top.wl_surface().clone(), Role::Toplevel(top));
    }
    fn toplevel_destroyed(&mut self, top: ToplevelSurface) {
        if let Some(key) = self.key_for(top.wl_surface()) {
            self.remove_managed(key);
        }
    }
    fn popup_destroyed(&mut self, popup: PopupSurface) {
        if let Some(key) = self.key_for(popup.wl_surface()) {
            self.remove_managed(key);
        }
    }
    fn new_popup(&mut self, popup: PopupSurface, positioner: PositionerState) {
        let geometry = self.popup_geometry(&popup, positioner);
        popup.with_pending_state(|s| {
            s.geometry = geometry;
            s.positioner = positioner;
        });
        self.insert(popup.wl_surface().clone(), Role::Popup(popup));
    }
    fn grab(&mut self, popup: PopupSurface, seat: wl_seat::WlSeat, serial: Serial) {
        let Some(seat) = Seat::<Self>::from_resource(&seat) else {
            return;
        };
        let pointer = seat.get_pointer().unwrap();
        if !pointer.has_grab(serial)
            || pointer
                .grab_start_data()
                .and_then(|g| g.focus)
                .is_none_or(|(s, _)| s.client() != popup.wl_surface().client())
        {
            return;
        }
        if let Some(key) = self.key_for(popup.wl_surface()) {
            self.ping(key, Instant::now(), true);
            self.popup_grab = Some(key);
        }
    }
    fn client_pong(&mut self, client: ShellClient) {
        for w in &mut self.windows {
            let Some(m) = self.managed.get_mut(&w.key) else { continue };
            if m.role.client().as_ref() == Some(&client) {
                m.pending_ping = false;
                w.responding = true;
            }
        }
    }
    fn reposition_request(&mut self, popup: PopupSurface, positioner: PositionerState, token: u32) {
        let geometry = self.popup_geometry(&popup, positioner);
        popup.with_pending_state(|s| {
            s.geometry = geometry;
            s.positioner = positioner;
        });
        popup.send_repositioned(token);
    }
    fn move_request(&mut self, top: ToplevelSurface, seat: wl_seat::WlSeat, serial: Serial) {
        self.begin_grab(top, seat, serial, None);
    }
    fn resize_request(
        &mut self,
        top: ToplevelSurface,
        seat: wl_seat::WlSeat,
        serial: Serial,
        edges: xdg_toplevel::ResizeEdge,
    ) {
        self.begin_grab(top, seat, serial, Some(edges));
    }
    fn maximize_request(&mut self, top: ToplevelSurface) {
        self.size_state(top, false, true);
    }
    fn unmaximize_request(&mut self, top: ToplevelSurface) {
        self.size_state(top, false, false);
    }
    fn fullscreen_request(&mut self, top: ToplevelSurface, _: Option<wl_output::WlOutput>) {
        self.size_state(top, true, true);
    }
    fn unfullscreen_request(&mut self, top: ToplevelSurface) {
        self.size_state(top, true, false);
    }
    fn minimize_request(&mut self, top: ToplevelSurface) {
        if let Some(key) = self.key_for(top.wl_surface()) {
            self.minimize_family(key);
        }
    }
    fn title_changed(&mut self, top: ToplevelSurface) {
        if let Some(key) = self.key_for(top.wl_surface()) {
            self.update_metadata(key);
        }
    }
    fn app_id_changed(&mut self, top: ToplevelSurface) {
        self.title_changed(top);
    }
    fn parent_changed(&mut self, top: ToplevelSurface) {
        self.title_changed(top);
    }
}
impl XdgDecorationHandler for Compositor {
    /// The host prefers to draw frames (W8): every app then gets the kit's.
    fn new_decoration(&mut self, top: ToplevelSurface) {
        XdgDecorationHandler::request_mode(self, top, DecorationMode::ServerSide);
    }
    fn request_mode(&mut self, top: ToplevelSurface, mode: DecorationMode) {
        self.server_side(top.wl_surface(), mode == DecorationMode::ServerSide);
        top.with_pending_state(|s| s.decoration_mode = Some(mode));
        if top.is_initial_configure_sent() {
            top.send_pending_configure();
        }
    }
    fn unset_mode(&mut self, top: ToplevelSurface) {
        XdgDecorationHandler::request_mode(self, top, DecorationMode::ServerSide);
    }
}
impl FractionalScaleHandler for Compositor {
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        compositor::with_states(&surface, |s| {
            with_fractional_scale(s, |f| f.set_preferred_scale(1.0))
        });
    }
}
impl PointerConstraintsHandler for Compositor {
    fn new_constraint(&mut self, surface: &WlSurface, pointer: &PointerHandle<Self>) {
        self.activate_constraint(surface, pointer);
    }
    fn cursor_position_hint(
        &mut self,
        _: &WlSurface,
        _: &PointerHandle<Self>,
        _: Point<f64, Logical>,
    ) {
    }
}
impl XdgActivationHandler for Compositor {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.activation
    }
    fn request_activation(
        &mut self,
        token: XdgActivationToken,
        _: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        self.activation.remove_token(&token);
        if let Some(key) = self.key_for(&surface) {
            self.focus(key);
        }
    }
}
fn text_mime(types: &[String]) -> Option<String> {
    if types.iter().any(|mime| matches!(mime.as_str(), "text/uri-list" | "x-special/gnome-copied-files")) {
        return None;
    }
    ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"]
        .into_iter().find(|mime| types.iter().any(|s| s == mime)).map(str::to_owned)
}

impl SelectionHandler for Compositor {
    type SelectionUserData = Selection;
    fn new_selection(
        &mut self,
        ty: SelectionTarget,
        source: Option<SelectionSource>,
        _: Seat<Self>,
    ) {
        self.forward_selection(ty, source.as_ref().map(SelectionSource::mime_types));
        if ty == SelectionTarget::Clipboard {
            rdapps::files::clipboard_changed(None);
            self.clipboard_x11 = false;
            self.retire_viewer_selection();
            self.copied = false;
            self.clipboard_mime = source.as_ref().and_then(|s| text_mime(&s.mime_types()));
            self.clipboard_owner =
                source.and_then(|_| self.seat.get_keyboard().and_then(|k| k.current_focus()))
                    .and_then(|focus| focus.wl_surface().map(|s| s.into_owned()));
            self.clipboard.clear();
            self.clipboard_version += 1;
            // Smithay installs the selection after this callback returns.
            self.capture_clipboard = self.clipboard_mime.is_some();
        }
    }
    fn send_selection(
        &mut self,
        target: SelectionTarget,
        mime: String,
        fd: OwnedFd,
        _: Seat<Self>,
        selection: &Selection,
    ) {
        match selection {
            Selection::Text(text) => self.write_selection(fd, text),
            Selection::Viewer(version) => self.viewer_read(*version, fd),
            Selection::X11 => if let Some(xwm) = &mut self.xwm {
                let _ = xwm.send_selection(target, mime, fd);
            },
        }
    }
}
impl DataDeviceHandler for Compositor {
    fn data_device_state(&mut self) -> &mut DataDeviceState {
        &mut self.data_device
    }
}
impl PrimarySelectionHandler for Compositor {
    fn primary_selection_state(&mut self) -> &mut PrimarySelectionState {
        &mut self.primary
    }
}
impl WaylandDndGrabHandler for Compositor {
    fn dnd_requested<S: Source>(
        &mut self,
        source: S,
        _: Option<WlSurface>,
        seat: Seat<Self>,
        serial: Serial,
        kind: GrabType,
    ) {
        if let GrabType::Pointer = kind {
            if let Some(pointer) = seat.get_pointer() {
                if let Some(start) = pointer.grab_start_data() {
                    if let Some(key) = start
                        .focus
                        .as_ref()
                        .and_then(|(surface, _)| self.root_key(surface))
                    {
                        self.ping(key, Instant::now(), true);
                    }
                    pointer.set_grab(
                        self,
                        DnDGrab::new_pointer(&self.dh, start, source, seat),
                        serial,
                        Focus::Keep,
                    );
                    return;
                }
            }
        }
        source.cancel();
    }
}
impl DndGrabHandler for Compositor {}

smithay::delegate_compositor!(Compositor);
smithay::delegate_xdg_shell!(Compositor);
smithay::delegate_seat!(Compositor);
smithay::delegate_output!(Compositor);
smithay::delegate_data_device!(Compositor);
smithay::delegate_primary_selection!(Compositor);
smithay::delegate_xdg_decoration!(Compositor);

impl KdeDecorationHandler for Compositor {
    fn kde_decoration_state(&self) -> &KdeDecorationState {
        &self.kde_decorations
    }
    fn request_mode(&mut self, surface: &WlSurface, decoration: &OrgKdeKwinServerDecoration, mode: WEnum<KdeMode>) {
        let WEnum::Value(mode) = mode else { return };
        self.server_side(surface, mode == KdeMode::Server);
        decoration.mode(mode);
    }
    fn release(&mut self, _: &OrgKdeKwinServerDecoration, surface: &WlSurface) {
        self.server_side(surface, false);
    }
}
smithay::delegate_kde_decoration!(Compositor);
smithay::delegate_viewporter!(Compositor);
smithay::delegate_fractional_scale!(Compositor);
smithay::delegate_presentation!(Compositor);
smithay::delegate_xdg_activation!(Compositor);
smithay::delegate_cursor_shape!(Compositor);
smithay::delegate_relative_pointer!(Compositor);
smithay::delegate_pointer_constraints!(Compositor);

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::reexports::wayland_server::Display;

    #[test]
    fn real_xkb_keymap_matches_evdev_and_unknown_layout_falls_back_to_us() {
        let display = Display::<Compositor>::new().unwrap();
        let mut compositor = Compositor::new(display.handle(), 320, 240).unwrap();
        let keyboard = compositor.seat.get_keyboard().unwrap();
        let mut names = rdproto::keyboard::Keyboard::default();
        let symbol = |compositor: &mut Compositor| {
            let result = keyboard.input(
                compositor,
                29u32.into(),
                KeyState::Pressed,
                SERIAL_COUNTER.next_serial(),
                0,
                |_, _, sym| FilterResult::Intercept(sym.modified_sym().raw()),
            );
            keyboard.input::<(), _>(
                compositor,
                29u32.into(),
                KeyState::Released,
                SERIAL_COUNTER.next_serial(),
                0,
                |_, _, _| FilterResult::Intercept(()),
            );
            result.unwrap()
        };
        assert_eq!(symbol(&mut compositor), u32::from(b'y'));
        names.layout = "de".into();
        compositor.keyboard(&names).unwrap();
        assert_eq!(symbol(&mut compositor), u32::from(b'z'));
        names.layout = "missing_rdehost_test_layout".into();
        compositor.keyboard(&names).unwrap();
        assert_eq!(symbol(&mut compositor), u32::from(b'y'));
    }
}
