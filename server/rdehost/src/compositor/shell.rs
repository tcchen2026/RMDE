// SPDX-License-Identifier: Apache-2.0
use super::{Compositor, Role};
use crate::{builtin::Builtin, window::{Rect, Window}};
use rdapps::shell::{AppMenu, Confirm, Launcher, Shared, ShellAction, ShellWindow, SnapPreview, StartMenu, Switcher, Taskbar, Toast, WindowMenu};
use std::{collections::{BTreeMap, BTreeSet}, fs, io, path::{Path, PathBuf}, time::{Duration, Instant}};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Taskbar,
    Popup { x: i32, start: bool },
    /// A menu that the built-in app `owner` asked for, at (x, y).
    Menu { owner: u64, x: i32, y: i32 },
    Toast,
    /// Alt+Tab's list, open while Alt is held.
    Switcher,
    /// Where a dragged window will land, under it.
    Snap,
}

/// The space between the shell's panels and what they sit beside.
const GAP: i32 = 8;

// evdev codes of the keys the shell takes.
const ESC: u16 = 1;
const TAB: u16 = 15;
const E: u16 = 18;
const ENTER: u16 = 28;
const D: u16 = 32;
const F4: u16 = 62;
const SHIFTS: [u16; 2] = [42, 54];
const ALTS: [u16; 2] = [56, 100];
const KP_ENTER: u16 = 96;
const UP: u16 = 103;
const LEFT: u16 = 105;
const RIGHT: u16 = 106;
const DOWN: u16 = 108;
const SUPERS: [u16; 2] = [125, 126];

#[derive(Default)]
pub(super) struct Shell {
    enabled: bool,
    rtt_at: Option<Instant>,
    last_cache_notice: Option<Instant>,
    pub dismissed_start: bool,
    pub desktop: Shared,
    pub windows: BTreeMap<u64, Kind>,
    pub actions: Vec<ShellAction>,
    /// Keys whose press the shell took, so their release is its too.
    taken: BTreeSet<u16>,
    /// Some applications dismiss their menu on Alt itself, before F4 arrives.
    alt_menu: Option<u64>,
    /// An X11 menu grab needs an unmodified Escape after the last Alt release.
    x11_escape: Option<(u64, u64)>,
    /// The Windows key is down, and nothing else was pressed with it.
    super_alone: bool,
    /// The windows Windows+D minimized, bottom first, to bring back.
    hidden: Vec<u64>,
    /// Where the pinned apps are kept; none in unit tests.
    pins: Option<PathBuf>,
}

/// The apps pinned in `path`: Files and Terminal until the user pins
/// anything, and none from a file that can't be read.
fn load_pins(path: &Path) -> Vec<String> {
    match fs::read(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => vec!["builtin:files".into(), "builtin:terminal".into()],
        bytes => bytes.ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .and_then(|v| v["pinned"].as_array().map(|a| a.iter().filter_map(|p| p.as_str().map(String::from)).collect()))
            .unwrap_or_default(),
    }
}

/// Replaces the file in one step, so a crash keeps the old pins or the new.
fn save_pins(path: &Path, pinned: &[String]) -> io::Result<()> {
    if let Some(directory) = path.parent() { fs::create_dir_all(directory)?; }
    let temporary = path.with_extension("json.tmp");
    fs::write(&temporary, serde_json::to_vec_pretty(&serde_json::json!({ "pinned": pinned }))?)?;
    fs::rename(temporary, path)
}

impl Compositor {
    /// `pins` is the file that keeps the taskbar's pinned apps.
    pub fn enable_shell(&mut self, apps: Vec<Launcher>, pins: Option<PathBuf>) {
        self.desktop_shell.enabled = true;
        let mut desktop = self.desktop_shell.desktop.borrow_mut();
        desktop.apps = apps;
        desktop.pinned = pins.as_deref().map(load_pins).unwrap_or_default();
        drop(desktop);
        self.desktop_shell.pins = pins;
        self.refresh_shell(None, Instant::now());
    }

    fn ensure_taskbar(&mut self) {
        if self.desktop_shell.enabled && !self.desktop_shell.windows.values().any(|k| *k == Kind::Taskbar) {
            let app = Taskbar::new(self.desktop_shell.desktop.clone());
            self.add_shell(Box::new(app), (self.viewport.w, Taskbar::height()), Kind::Taskbar);
        }
    }

    pub fn work_area(&self) -> Rect {
        let dock = self.desktop_shell.windows.values().any(|kind| *kind == Kind::Taskbar);
        Rect::new(0, 0, self.viewport.w,
            (self.viewport.h - if dock { Taskbar::height() } else { 0 }).max(1))
    }

    /// Plan before changing the desktop. A failed HELLO must leave the
    /// current viewer and every window alone.
    pub(crate) fn cache_plan(&self, limit: usize, format: rdproto::tile::PixelFormat) -> Option<Vec<u64>> {
        let cost = |w: &Window| w.entry(1, 1).cache_bytes(format) as u64;
        let mut used: u64 = crate::window::scene_windows(&self.windows).map(cost).sum();
        let mut hide = Vec::new();
        if used <= limit as u64 {
            return Some(hide);
        }
        // Removing entries can bring other windows into the top 128.
        let visible = self.windows.iter().filter(|w| w.mapped && !w.minimized);
        used = visible.clone().map(cost).sum();
        let mut frames = BTreeMap::<u64, u64>::new();
        let mut parents = BTreeSet::new();
        for w in visible.clone() {
            if let Some(owner) = self.framed(w.key) {
                *frames.entry(owner).or_default() += cost(w);
            } else if let Some(parent) = w.parent {
                parents.insert(parent);
            }
        }
        // Bottom first. Never separate a popup from its parent.
        for w in visible {
            if !self.taskbar_window(w) || parents.contains(&w.key) || w.focused {
                continue;
            }
            hide.push(w.key);
            used -= cost(w) + frames.get(&w.key).copied().unwrap_or_default();
            if used <= limit as u64 {
                return Some(hide);
            }
        }
        None
    }

    pub(crate) fn apply_cache_plan(&mut self, hide: Vec<u64>, now: Instant) {
        if hide.is_empty() {
            return;
        }
        for key in hide {
            if let Some(w) = self.window(key) {
                w.minimized = true;
            }
        }
        self.sync_frames();
        if self.desktop_shell.last_cache_notice.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(60)) {
            self.desktop_shell.last_cache_notice = Some(now);
            self.notices.push("RMDE minimized background windows to fit the viewer cache. Restore them from the taskbar.".into());
        }
    }

    pub fn shell_catalog(&mut self, apps: Vec<Launcher>) {
        let mut desktop = self.desktop_shell.desktop.borrow_mut();
        desktop.apps = apps;
        drop(desktop);
        self.wake_shell();
    }

    pub fn refresh_shell(&mut self, rtt_ms: Option<u32>, now: Instant) {
        self.ensure_taskbar();
        let front = self.active();
        for w in &mut self.windows {
            w.active = Some(w.key) == front;
        }
        let windows = self.windows.iter().rev().filter(|w| self.taskbar_window(w));
        let active = front.map(|k| self.family_root(k));
        let mut desktop = self.desktop_shell.desktop.borrow_mut();
        let changed = windows.clone().count() != desktop.windows.len()
            || windows.clone().zip(&desktop.windows).any(|(w, s)| {
                w.key != s.key || w.title != s.title || w.app_id != s.app_id
                    || (active == Some(w.key)) != s.focused || w.minimized != s.minimized
                    || w.maximized != s.maximized || w.responding != s.responding
            });
        if changed {
            desktop.windows = windows.map(|w| ShellWindow {
                key: w.key, title: w.title.clone(), app_id: w.app_id.clone(),
                focused: active == Some(w.key), minimized: w.minimized, maximized: w.maximized,
                responding: w.responding,
            }).collect();
        }
        let rtt_changed = desktop.rtt_ms != rtt_ms && (rtt_ms.is_none()
            || self.desktop_shell.rtt_at.is_none_or(|at| now.saturating_duration_since(at) >= Duration::from_secs(1)));
        if rtt_changed {
            desktop.rtt_ms = rtt_ms;
            self.desktop_shell.rtt_at = rtt_ms.map(|_| now);
        }
        drop(desktop);
        if changed || rtt_changed { self.wake_shell(); }
    }

    fn wake_shell(&mut self) {
        let keys: Vec<_> = self.desktop_shell.windows.keys().copied().collect();
        for key in keys { self.builtin_send(key, rdui::Event::Wake); }
    }

    pub fn take_shell_actions(&mut self) -> Vec<ShellAction> {
        std::mem::take(&mut self.desktop_shell.actions)
    }

    fn add_shell(&mut self, app: Box<dyn rdui::App>, size: (i32, i32), kind: Kind) -> u64 {
        let area = self.work_area();
        let size = (size.0.min(self.viewport.w).max(1), size.1.min(area.h).max(1));
        let name = match kind {
            Kind::Taskbar => "shell:taskbar", Kind::Popup { .. } => "shell:popup", Kind::Menu { .. } => "shell:menu",
            Kind::Toast => "shell:toast", Kind::Switcher => "shell:switcher", Kind::Snap => "shell:snap",
        };
        let key = self.insert_builtin(Builtin::new(app, size.0, size.1), name);
        self.desktop_shell.windows.insert(key, kind);
        self.layout_shell();
        if matches!(kind, Kind::Popup { .. } | Kind::Menu { .. }) { self.focus(key); }
        key
    }

    /// The app that opened the menu in window `key`, if one is there.
    pub(super) fn menu_window(&self, key: u64) -> Option<u64> {
        match self.desktop_shell.windows.get(&key) {
            Some(&Kind::Menu { owner, .. }) => Some(owner),
            _ => None,
        }
    }

    /// The menus an app has open.
    pub(super) fn menus(&self, app: u64) -> Vec<u64> {
        self.desktop_shell.windows.iter()
            .filter_map(|(&key, kind)| matches!(kind, Kind::Menu { owner, .. } if *owner == app).then_some(key)).collect()
    }

    /// Opens a built-in app's menu in a window of its own, where the app's
    /// window doesn't cut it off. The answer comes back as an event.
    pub(super) fn open_app_menu(&mut self, owner: u64, request: rdui::MenuRequest) {
        self.close_menus();
        let Some(origin) = self.windows.iter().find(|w| w.key == owner).map(|w| (w.x, w.y)) else { return };
        let look = self.builtins.get(&owner).map(Builtin::look).unwrap_or_default();
        let menu = AppMenu::new(self.desktop_shell.desktop.clone(), owner, request.items, look);
        let size = menu.size();
        self.add_shell(Box::new(menu), size, Kind::Menu { owner, x: origin.0 + request.x, y: origin.1 + request.y });
    }

    /// Dismisses the apps' menus. Each tells its app.
    fn close_menus(&mut self) {
        let keys: Vec<_> = self.desktop_shell.windows.iter()
            .filter_map(|(&key, kind)| matches!(kind, Kind::Menu { .. }).then_some(key)).collect();
        for key in keys { self.builtin_send(key, rdui::Event::Close); }
    }

    pub fn shell_notice(&mut self, level: &str, text: &str) {
        let toasts: Vec<_> = self.desktop_shell.windows.iter()
            .filter_map(|(&key, kind)| (*kind == Kind::Toast).then_some(key)).collect();
        if toasts.len() >= 20 { self.remove_builtin(toasts[0]); }
        let toast = Toast::new(level, text);
        let size = toast.size();
        self.add_shell(Box::new(toast), size, Kind::Toast);
    }

    pub(super) fn shell_action(&mut self, action: ShellAction) {
        let operation = match action {
            ShellAction::Activate(key) => Some((key, "activate", false)),
            ShellAction::Minimize(key) => Some((key, "minimize", false)),
            ShellAction::Maximize(key, on) => Some((key, "maximize", on)),
            ShellAction::Close(key) => Some((key, "close", false)),
            ShellAction::StartMenu => {
                let open = self.desktop_shell.dismissed_start || self.desktop_shell.windows.values()
                    .any(|kind| matches!(kind, Kind::Popup { start: true, .. }));
                self.close_shell_popups();
                if !open {
                    let app = StartMenu::new(self.desktop_shell.desktop.clone());
                    self.add_shell(Box::new(app), StartMenu::size(), Kind::Popup { x: 0, start: true });
                }
                None
            }
            ShellAction::WindowMenu { window, x } => {
                self.close_shell_popups();
                if let Some(app) = WindowMenu::new(self.desktop_shell.desktop.clone(), window) {
                    let size = app.size();
                    self.add_shell(Box::new(app), size, Kind::Popup { x, start: false });
                }
                None
            }
            ShellAction::AppMenu { app, x } => {
                self.close_shell_popups();
                if let Some(menu) = WindowMenu::app(self.desktop_shell.desktop.clone(), &app) {
                    let size = menu.size();
                    self.add_shell(Box::new(menu), size, Kind::Popup { x, start: false });
                }
                None
            }
            ShellAction::Pin(app, on) => {
                let mut desktop = self.desktop_shell.desktop.borrow_mut();
                desktop.pinned.retain(|p| *p != app);
                if on { desktop.pinned.push(app); }
                let pinned = desktop.pinned.clone();
                drop(desktop);
                if let Some(path) = &self.desktop_shell.pins {
                    if let Err(error) = save_pins(path, &pinned) {
                        self.notices.push(format!("The taskbar couldn't be saved: {error}"));
                    }
                }
                self.wake_shell();
                None
            }
            ShellAction::ShowDesktop => {
                self.show_desktop();
                None
            }
            ShellAction::LogOff | ShellAction::Disconnect => {
                self.close_shell_popups();
                let desktop = self.desktop_shell.desktop.clone();
                let app = if action == ShellAction::Disconnect {
                    Confirm::disconnect(desktop)
                } else {
                    Confirm::new(desktop)
                };
                let size = app.size();
                let x = (self.viewport.w - size.0) / 2;
                self.add_shell(Box::new(app), size, Kind::Popup { x, start: false });
                None
            }
            ShellAction::Chosen { window, item } => {
                self.builtin_send(window, rdui::Event::Menu(item));
                None
            }
            action => { self.desktop_shell.actions.push(action); None }
        };
        if let Some((key, operation, on)) = operation {
            if let Err(error) = self.shell_command(key, operation, on) { self.notices.push(error); }
        }
    }

    pub(super) fn close_shell_popups(&mut self) {
        self.close_menus();
        let keys: Vec<_> = self.desktop_shell.windows.iter()
            .filter_map(|(&key, kind)| matches!(kind, Kind::Popup { .. }).then_some(key)).collect();
        for key in keys { self.remove_builtin(key); }
    }

    /// A press closes the menus and panels that aren't under it.
    pub(super) fn dismiss_shell_outside(&mut self, x: i32, y: i32) {
        let under = |menu: bool| self.windows.iter().any(|w| {
            w.bounds().contains(Rect::new(x, y, 1, 1)) && match self.desktop_shell.windows.get(&w.key) {
                Some(Kind::Menu { .. }) => menu,
                Some(Kind::Popup { .. }) => !menu,
                _ => false,
            }
        });
        if under(true) {
            return;
        }
        if under(false) {
            return self.close_menus();
        }
        self.desktop_shell.dismissed_start = self.desktop_shell.windows.values()
            .any(|kind| matches!(kind, Kind::Popup { start: true, .. }));
        self.close_shell_popups();
    }

    pub(super) fn shell_focusable(&self, key: u64) -> bool {
        !matches!(self.desktop_shell.windows.get(&key), Some(Kind::Taskbar | Kind::Toast | Kind::Switcher | Kind::Snap))
            && !self.is_frame(key)
            // X11 manages input to override-redirect surfaces. A transient
            // fullscreen notice must not take the keyboard from its owner.
            && !matches!(self.managed.get(&key).map(|m| &m.role), Some(Role::X11(x)) if x.is_override_redirect())
            // An ungrabbed popup handles keys through its parent. Sending
            // keyboard.leave to the parent dismisses browser context menus.
            && (self.popup_grab == Some(key)
                || !matches!(self.managed.get(&key).map(|m| &m.role), Some(Role::Popup(_))))
    }

    pub(super) fn finish_alt(&mut self, key: u16) {
        if !ALTS.contains(&key) || ALTS.iter().any(|k| self.keys.contains(k)) { return; }
        self.desktop_shell.alt_menu = None;
        if let Some((owner, menu)) = self.desktop_shell.x11_escape.take() {
            if self.keys.is_empty() && self.active() == Some(owner) && self.x11_menu(owner) == Some(menu) {
                self.key(ESC, true);
                self.key(ESC, false);
            }
        }
    }

    pub(super) fn cancel_alt(&mut self) {
        self.desktop_shell.alt_menu = None;
        self.desktop_shell.x11_escape = None;
    }

    /// Alt+Tab, Alt+F4, Windows+arrows and the Windows key, before any app
    /// sees a key; true when the key was the shell's. Tab, the arrows after the
    /// Windows key, and the keys that step or end the switcher are; Alt
    /// and the Windows key reach the app too, so no app keeps a modifier
    /// down.
    pub(super) fn shell_key(&mut self, key: u16, pressed: bool) -> bool {
        if !self.desktop_shell.enabled {
            return false;
        }
        // The Windows key alone opens or closes the Start menu.
        if SUPERS.contains(&key) {
            if pressed {
                self.desktop_shell.super_alone = true;
            } else if std::mem::take(&mut self.desktop_shell.super_alone) {
                self.shell_action(ShellAction::StartMenu);
            }
            return false;
        }
        if !pressed {
            if ALTS.contains(&key) && !ALTS.iter().any(|&k| k != key && self.keys.contains(&k)) {
                self.end_switch(true);
            }
            return self.desktop_shell.taken.remove(&key);
        }
        self.desktop_shell.super_alone = false;
        if key == F4 && self.desktop_shell.taken.contains(&key) { return true; }
        if ALTS.contains(&key) && !ALTS.iter().any(|k| self.keys.contains(k)) {
            self.desktop_shell.alt_menu = self.active().filter(|&owner| {
                self.x11_menu(owner).is_some() || self.windows.iter().any(|w| {
                    w.mapped && !w.minimized && w.parent == Some(owner)
                        && matches!(self.managed.get(&w.key).map(|m| &m.role), Some(Role::Popup(_)))
                })
            });
        } else if key != F4 && !ALTS.contains(&key) {
            self.cancel_alt();
        }
        let held = |keys: [u16; 2]| keys.iter().any(|k| self.keys.contains(k));
        let switching = self.switcher().is_some();
        // Windows+arrows place the active window, Windows+D shows the
        // desktop, and Windows+E opens Files, as on Windows.
        if held(SUPERS) && !switching && matches!(key, LEFT | RIGHT | UP | DOWN | D | E) {
            let active = self.active().filter(|&k| self.windows.iter().any(|w| w.key == k && self.app_toplevel(w)));
            match key {
                D => self.show_desktop(),
                E => self.shell_action(ShellAction::Launch("builtin:files".into())),
                _ => if let Some(window) = active {
                    self.place_by_key(window, key);
                },
            }
            self.desktop_shell.taken.insert(key);
            return true;
        }
        // Alt+F4 closes the active window, as on Windows, or an open menu;
        // over the bare desktop it asks to log off. Apps see only Alt.
        if key == F4 && held(ALTS) && !held(SUPERS) && !switching {
            let active = self.active().filter(|&k| self.windows.iter().any(|w| w.key == k && self.app_toplevel(w)));
            if self.desktop_shell.windows.values().any(|kind| matches!(kind, Kind::Popup { .. } | Kind::Menu { .. })) {
                self.close_shell_popups();
            } else if self.popup_grab.is_some() {
                self.dismiss_popups();
                self.focus_next();
            } else if let Some(window) = active {
                if let Some(menu) = self.x11_menu(window) {
                    // Never send WM_DELETE_WINDOW to an override-redirect menu.
                    self.desktop_shell.x11_escape = Some((window, menu));
                } else if !self.dismiss_window_popups(window) && self.desktop_shell.alt_menu != Some(window) {
                    if let Err(error) = self.shell_command(window, "close", false) { self.notices.push(error); }
                }
            } else if !self.windows.iter().any(|w| w.focused) {
                self.shell_action(ShellAction::LogOff);
            }
            self.desktop_shell.taken.insert(key);
            return true;
        }
        let step = match key {
            TAB if held(ALTS) => if held(SHIFTS) { -1 } else { 1 },
            LEFT | UP if switching => -1,
            RIGHT | DOWN if switching => 1,
            ESC | ENTER | KP_ENTER if switching => {
                self.end_switch(key != ESC);
                0
            }
            _ => return false,
        };
        self.desktop_shell.taken.insert(key);
        if step != 0 {
            self.step_switch(step);
        }
        true
    }

    /// Left and Right snap the window to that half, Up maximizes it, and
    /// Down puts a maximized or snapped window back, or else minimizes it.
    fn place_by_key(&mut self, window: u64, key: u16) {
        let maximized = self.windows.iter().any(|w| w.key == window && w.maximized);
        match key {
            LEFT | RIGHT => self.snap(window, key == RIGHT),
            UP => {
                let _ = self.shell_command(window, "maximize", true);
            }
            _ if maximized => {
                let _ = self.shell_command(window, "maximize", false);
            }
            _ => match self.snapped.remove(&window) {
                Some((_, rect)) => self.place(window, rect),
                None => {
                    let _ = self.shell_command(window, "minimize", true);
                }
            },
        }
    }

    /// Minimizes every window; with all of them minimized, brings back the
    /// ones it minimized, the active one on top again.
    fn show_desktop(&mut self) {
        let shown: Vec<u64> = self.windows.iter()
            .filter(|w| self.taskbar_window(w) && !w.minimized).map(|w| w.key).collect();
        if shown.is_empty() {
            for key in std::mem::take(&mut self.desktop_shell.hidden) {
                let _ = self.shell_command(key, "activate", false);
            }
            return;
        }
        // Stacking order puts the focused window last, so it comes back on top.
        let mut shown = shown;
        let active = self.active().map(|k| self.family_root(k));
        if let Some(i) = shown.iter().position(|&k| active == Some(k)) {
            let focused = shown.remove(i);
            shown.push(focused);
        }
        for &key in &shown {
            let _ = self.shell_command(key, "minimize", false);
        }
        self.desktop_shell.hidden = shown;
    }

    /// Where the window being dragged would land if dropped now: a half
    /// at a side edge, the work area at the top, as `pointer` places it.
    fn snap_target(&self) -> Option<Rect> {
        let grab = self.grab.as_ref().filter(|g| g.edges.is_none() && !self.buttons.is_empty())?;
        self.windows.iter().find(|w| w.key == grab.key && self.app_toplevel(w) && !w.fullscreen)?;
        let (x, y) = self.mouse;
        let area = self.work_area();
        if x <= 0 || x >= self.viewport.w - 1 {
            Some(super::half(area, x > 0))
        } else if y <= 0 {
            Some(area)
        } else {
            None
        }
    }

    /// Shows, moves or removes the snap preview to match the drag.
    pub(super) fn preview_snap(&mut self) {
        let target = self.snap_target();
        let shown = self.desktop_shell.windows.iter().find_map(|(&key, kind)| (*kind == Kind::Snap).then_some(key));
        match (shown, target) {
            (Some(key), None) => self.remove_builtin(key),
            (None, Some(r)) => {
                let key = self.add_shell(Box::new(SnapPreview::default()), (r.w, r.h), Kind::Snap);
                if let Some(w) = self.window(key) {
                    (w.x, w.y) = (r.x, r.y);
                }
            }
            (Some(key), Some(r)) if self.windows.iter().any(|w| w.key == key && w.bounds() != r) => {
                self.builtin_resize(key, r);
            }
            _ => {}
        }
    }

    fn switcher(&self) -> Option<u64> {
        self.desktop_shell.windows.iter().find_map(|(&key, kind)| (*kind == Kind::Switcher).then_some(key))
    }

    /// Opens the switcher on the next window, or the last one going back;
    /// once open, moves its choice.
    fn step_switch(&mut self, step: isize) {
        let count = self.desktop_shell.desktop.borrow().windows.len();
        if count == 0 {
            return;
        }
        let open = self.switcher();
        let mut desktop = self.desktop_shell.desktop.borrow_mut();
        let from = open.and(desktop.switch).unwrap_or(0) as isize;
        desktop.switch = Some((from + step).rem_euclid(count as isize) as usize);
        drop(desktop);
        match open {
            Some(key) => self.builtin_send(key, rdui::Event::Wake),
            None => {
                self.close_shell_popups();
                let size = Switcher::size(count, self.work_area().h);
                self.add_shell(Box::new(Switcher::new(self.desktop_shell.desktop.clone())), size, Kind::Switcher);
            }
        }
    }

    /// Closes the switcher, activating its choice unless cancelled.
    fn end_switch(&mut self, activate: bool) {
        let Some(key) = self.switcher() else { return };
        self.remove_builtin(key);
        let mut desktop = self.desktop_shell.desktop.borrow_mut();
        let chosen = desktop.switch.take().and_then(|i| desktop.windows.get(i)).map(|w| w.key);
        drop(desktop);
        if let Some(window) = chosen.filter(|_| activate) {
            self.shell_action(ShellAction::Activate(window));
        }
    }

    pub(super) fn stack_shell(&mut self) {
        let mut full = BTreeSet::new();
        let mut focus = self.windows.iter().find(|w| w.focused && !w.minimized).map(|w| w.key);
        for _ in 0..self.windows.len() {
            let Some(w) = focus.and_then(|key| self.windows.iter().find(|w| w.key == key)) else { break; };
            if w.fullscreen { full = self.family(w.key); break; }
            focus = w.parent;
        }
        self.windows.sort_by_key(|w| match self.desktop_shell.windows.get(&w.key) {
            None if full.contains(&w.key) => 2,
            None | Some(Kind::Snap) => 0, Some(Kind::Taskbar) => 1, Some(Kind::Toast) => 3,
            Some(Kind::Popup { .. }) => 4, Some(Kind::Menu { .. }) => 5, Some(Kind::Switcher) => 6,
        });
        self.stack_frames();
        // The snap preview goes just under the dragged window and its frame.
        let preview = self.windows.iter().position(|w| self.desktop_shell.windows.get(&w.key) == Some(&Kind::Snap));
        if let (Some(at), Some(dragged)) = (preview, self.grab.as_ref().map(|g| g.key)) {
            let preview = self.windows.remove(at);
            let under = self.windows.iter()
                .position(|w| w.key == dragged || self.framed(w.key) == Some(dragged)).unwrap_or(0);
            self.windows.insert(under, preview);
        }
    }

    pub(super) fn layout_shell(&mut self) {
        let area = self.work_area();
        let windows: Vec<_> = self.desktop_shell.windows.iter().map(|(&key, &kind)| (key, kind)).collect();
        // Keep the active window's caption out of the notification stack.
        // A click intended for its close button must not dismiss a toast.
        let title = rdui::widgets::title_height();
        let caption = self.active().and_then(|key| self.windows.iter().find(|w| w.key == key))
            .filter(|w| !w.fullscreen && self.app_toplevel(w))
            .map(|w| {
                let y = if self.decorated(w.key) { w.y - title } else { w.y };
                Rect::new(w.x, y, w.bounds().w, title)
            });
        let mut top = GAP;
        let mut overflow = vec![];
        for (key, kind) in windows.into_iter().rev() {
            let Some(w) = self.windows.iter().find(|w| w.key == key) else { continue; };
            let r = w.bounds();
            let rect = match kind {
                Kind::Taskbar => Rect::new(0, area.h, self.viewport.w, Taskbar::height()),
                Kind::Popup { x, .. } => {
                    let (width, height) = (r.w.min(area.w), r.h.min(area.h));
                    // Clear of the taskbar and the edges, when there is room.
                    let clear = |at: i32, size: i32, room: i32| at.min(room - size - GAP).max(GAP.min(room - size)).max(0);
                    Rect::new(clear(x, width, area.w), clear(area.h, height, area.h), width, height)
                }
                Kind::Menu { x, y, .. } => {
                    let (width, height) = (r.w.min(area.w), r.h.min(area.h));
                    Rect::new(x.clamp(0, area.w - width), y.clamp(0, area.h - height), width, height)
                }
                Kind::Switcher => Rect::new((area.w - r.w).max(0) / 2, (area.h - r.h).max(0) / 2, r.w, r.h),
                Kind::Snap => r,
                Kind::Toast => {
                    let mut rect = Rect::new((area.w - r.w - GAP).max(0), top, r.w, r.h);
                    if let Some(bar) = caption.filter(|bar| bar.intersection(rect).is_some()) {
                        rect.y = bar.y + bar.h + GAP;
                    }
                    if rect.y + r.h > area.h {
                        overflow.push(key);
                        continue;
                    }
                    top = rect.y + r.h + GAP;
                    rect
                }
            };
            if (r.w, r.h) != (rect.w, rect.h) { self.builtin_resize(key, rect); }
            else if let Some(w) = self.window(key) { (w.x, w.y) = (rect.x, rect.y); }
        }
        // Keep the newest notices readable when the stack fills the work area.
        for key in overflow { self.remove_builtin(key); }
        self.stack_shell();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::reexports::wayland_server::Display;
    use std::time::Instant;

    fn desktop() -> (Display<Compositor>, Compositor, u64) {
        crate::test_account::require_uid(unsafe { libc::getuid() }, unsafe { libc::geteuid() });
        let display = Display::new().unwrap();
        let mut c = Compositor::new(display.handle(), 800, 600).unwrap();
        c.enable_shell(crate::shell_catalog::Catalog::load(&[]).launchers(), None);
        let app = Builtin::new(Box::new(rdapps::notepad::Notepad::new(None)), 500, 320);
        let key = c.add_builtin(app, "builtin:notepad");
        c.refresh_shell(None, Instant::now());
        (display, c, key)
    }

    fn click(c: &mut Compositor, x: i32, y: i32, button: u16) {
        c.pointer(x, y, Some((button, true)));
        c.pointer(x, y, Some((button, false)));
    }

    /// Keeps what it is sent, and opens a menu on a right click.
    struct Probe(std::rc::Rc<std::cell::RefCell<Vec<rdui::Event>>>);

    impl rdui::App for Probe {
        fn title(&self) -> String {
            "Probe".into()
        }
        fn event(&mut self, e: &rdui::Event, cx: &mut rdui::Context) {
            if let rdui::Event::Down { x, y, button: rdui::Button::Right, .. } = *e {
                let items = ["One", "Two"].map(rdui::widgets::MenuItem::new).to_vec();
                cx.menu = Some(rdui::MenuRequest { items, x, y });
            }
            self.0.borrow_mut().push(e.clone());
        }
        fn paint(&mut self, _: &mut rdui::Canvas) {}
    }

    /// The probe's window, placed at (100, 60), and what it was sent since the last call.
    fn probe(c: &mut Compositor) -> (u64, impl Fn() -> Vec<rdui::Event>) {
        let events = std::rc::Rc::default();
        let app = Builtin::new(Box::new(Probe(std::rc::Rc::clone(&events))), 400, 300);
        let key = c.add_builtin(app, "builtin:probe");
        (c.window(key).unwrap().x, c.window(key).unwrap().y) = (100, 60);
        c.refresh_shell(None, Instant::now());
        (key, move || std::mem::take(&mut *events.borrow_mut()))
    }

    #[test]
    fn an_apps_menu_is_a_window_that_answers_once_and_leaves_it_active() {
        use rdui::Event;
        let (_display, mut c, notepad) = desktop();
        let (key, sent) = probe(&mut c);
        let menu = |c: &Compositor| c.windows.iter().find(|w| w.app_id == "shell:menu").map(|w| (w.key, w.bounds()));
        let answers = |events: Vec<Event>| -> Vec<Option<usize>> {
            assert!(!events.contains(&Event::Focus(false)), "it stays the active window");
            events.into_iter().filter_map(|e| if let Event::Menu(answer) = e { Some(answer) } else { None }).collect()
        };
        let right = 0x111;
        click(&mut c, 480, 340, right);
        let (popup, r) = menu(&c).expect("a menu");
        assert_eq!((r.x, r.y), (480, 340), "at the pointer, past the app's edge");
        assert!(r.x + r.w > 500 && r.y + r.h > 360);
        c.refresh_shell(None, Instant::now());
        assert!(c.window(key).unwrap().active && !c.window(popup).unwrap().active);
        assert_eq!(c.desktop_shell.desktop.borrow().windows[0].key, key, "it isn't on the taskbar");
        assert!(answers(sent()).is_empty());
        // The keyboard is the menu's: Down twice, then Enter.
        for code in [108, 108, 28] {
            c.key(code, true);
            c.key(code, false);
        }
        assert!(menu(&c).is_none());
        assert_eq!(answers(sent()), [Some(1)]);
        c.key(1, true);
        c.key(1, false);
        assert!(sent().iter().any(|e| matches!(e, Event::Key { key: rdui::Key::Escape, .. })), "and then the app's again");
        // Escape, a click outside, and another menu each dismiss it.
        click(&mut c, 300, 200, right);
        c.key(1, true);
        c.key(1, false);
        assert_eq!(answers(sent()), [None]);
        click(&mut c, 300, 200, right);
        click(&mut c, 320, 100, super::super::BTN_LEFT);
        assert!(menu(&c).is_none());
        assert_eq!(answers(sent()), [None]);
        click(&mut c, 300, 200, right);
        c.shell_action(ShellAction::Activate(notepad));
        assert!(menu(&c).is_none(), "another window's focus closes it");
        c.shell_action(ShellAction::Activate(key));
        sent();
        click(&mut c, 300, 200, right);
        c.remove_builtin(key);
        assert!(menu(&c).is_none(), "nor does it outlive its app");
    }

    #[test]
    fn small_wheel_steps_add_up_and_leaving_a_window_is_told_once() {
        use rdui::Event;
        let (_display, mut c, _) = desktop();
        let (_, sent) = probe(&mut c);
        let lines = |events: Vec<Event>| -> Vec<i32> {
            events.into_iter().filter_map(|e| if let Event::Wheel { lines, .. } = e { Some(lines) } else { None }).collect()
        };
        c.wheel(200, 200, 0, 120);
        assert_eq!(lines(sent()), [3]);
        for _ in 0..8 {
            c.wheel(200, 200, 0, 10);
        }
        assert_eq!(lines(sent()), [1, 1]);
        c.wheel(200, 200, 0, 30);
        c.wheel(200, 200, 0, -30);
        assert!(lines(sent()).is_empty(), "turning back starts again");
        c.wheel(200, 200, 0, -240);
        assert_eq!(lines(sent()), [-6]);
        c.pointer(210, 200, None);
        c.pointer(90, 590, None);
        c.pointer(91, 590, None);
        let events = sent();
        assert_eq!(events.iter().filter(|e| **e == Event::Leave).count(), 1);
        assert_eq!(events.last(), Some(&Event::Leave));
    }

    #[test]
    fn cache_pressure_is_planned_before_minimizing_and_restore_keeps_focus() {
        let (_display, mut c, first) = desktop();
        let format = rdproto::tile::PixelFormat::Rgb565;
        let cost = |c: &Compositor| crate::window::scene_windows(&c.windows)
            .map(|w| w.entry(1, 1).cache_bytes(format)).sum::<usize>();
        c.sync_frames();
        let budget = cost(&c);
        let app = Builtin::new(Box::new(rdapps::notepad::Notepad::new(None)), 500, 320);
        let second = c.add_builtin(app, "builtin:other");
        c.sync_frames();
        assert!(cost(&c) > budget);
        assert_eq!(c.cache_plan(1, format), None);
        assert!(!c.window(first).unwrap().minimized);
        let now = Instant::now();
        for (background, active) in [(first, second), (second, first)] {
            c.shell_action(ShellAction::Activate(active));
            c.sync_frames();
            let plan = c.cache_plan(budget, format).unwrap();
            assert_eq!(plan, [background]);
            c.apply_cache_plan(plan, now);
            assert!(cost(&c) <= budget);
            assert!(c.window(background).unwrap().minimized);
            assert!(c.window(active).unwrap().focused && !c.window(active).unwrap().minimized);
        }
        assert_eq!(c.notices.len(), 1);
    }

    #[test]
    fn dock_keeps_focus_and_buttons_minimize_restore_without_moving_it() {
        let (_display, mut c, key) = desktop();
        let bar = c.windows.iter().find(|w| w.app_id == "shell:taskbar").unwrap().key;
        let rect = c.window(bar).unwrap().bounds();
        assert_eq!(rect, Rect::new(0, 600 - Taskbar::height(), 800, Taskbar::height()));
        assert_eq!(c.windows.last().unwrap().key, bar);
        assert_eq!(c.desktop_shell.desktop.borrow().windows.len(), 1);
        let x = 9 * rdui::cell().0 + 16;
        c.pointer(x, rect.y + 10, Some((super::super::BTN_LEFT, true)));
        assert!(c.window(key).unwrap().focused);
        assert!(!c.window(bar).unwrap().focused);
        c.pointer(x, rect.y + 10, Some((super::super::BTN_LEFT, false)));
        assert!(c.window(key).unwrap().minimized);
        c.refresh_shell(None, Instant::now());
        click(&mut c, x, rect.y + 10, super::super::BTN_LEFT);
        assert!(!c.window(key).unwrap().minimized);
        assert!(c.window(key).unwrap().focused);
        c.pointer(799, 599, Some((super::super::BTN_LEFT, true)));
        c.pointer(700, 500, None);
        c.pointer(700, 500, Some((super::super::BTN_LEFT, false)));
        assert_eq!(c.window(bar).unwrap().bounds(), rect);
    }

    #[test]
    fn shell_popups_search_dismiss_and_confirm_before_logoff() {
        let (_display, mut c, key) = desktop();
        c.shell_action(ShellAction::StartMenu);
        let popup = c.windows.iter().find(|w| w.app_id == "shell:popup").unwrap().key;
        assert!(c.window(popup).unwrap().focused);
        assert!(c.window(popup).unwrap().bounds().y >= 0);
        assert!(c.text("Notepad"));
        c.key(28, true);
        c.key(28, false);
        assert_eq!(c.take_shell_actions(), [ShellAction::Launch("builtin:notepad".into())]);
        assert!(!c.builtins.contains_key(&popup));
        assert!(c.window(key).unwrap().focused);
        c.shell_action(ShellAction::StartMenu);
        click(&mut c, 799, 0, super::super::BTN_LEFT);
        assert!(!c.windows.iter().any(|w| w.app_id == "shell:popup"));
        c.shell_action(ShellAction::LogOff);
        assert!(c.take_shell_actions().is_empty());
        let confirm = c.windows.iter().find(|w| w.title == "Log Off RMDE").unwrap().key;
        assert!(c.window(confirm).unwrap().focused);
        c.key(1, true); // Escape cancels.
        c.key(1, false);
        assert!(c.take_shell_actions().is_empty());
        assert!(!c.builtins.contains_key(&confirm));
        c.shell_action(ShellAction::LogOff);
        c.key(28, true);
        c.key(28, false);
        assert_eq!(c.take_shell_actions(), [ShellAction::LogOffConfirmed]);
    }

    #[test]
    fn maximize_follows_work_area_and_toasts_do_not_take_focus_or_expire_on_rtt() {
        let (_display, mut c, key) = desktop();
        c.shell_action(ShellAction::Maximize(key, true));
        assert_eq!(c.window(key).unwrap().bounds(), c.work_area());
        c.resize(1000, 700);
        assert_eq!(c.window(key).unwrap().bounds(), c.work_area());
        let bar = c.windows.iter().find(|w| w.app_id == "shell:taskbar").unwrap();
        assert_eq!(bar.bounds(), Rect::new(0, c.work_area().h, 1000, Taskbar::height()));
        c.shell_notice("info", "One");
        c.shell_notice("warning", "Two");
        c.refresh_shell(Some(123), Instant::now());
        assert!(c.window(key).unwrap().focused);
        let toasts: Vec<_> = c.windows.iter().filter(|w| w.app_id == "shell:toast").collect();
        assert_eq!(toasts.len(), 2);
        assert!(toasts.iter().all(|w| w.y > rdui::widgets::title_height()));
        assert!(toasts.iter().all(|w| !w.focused && w.y + w.bounds().h <= c.work_area().h));
        assert!(toasts[0].bounds().intersection(toasts[1].bounds()).is_none());
        assert_eq!(c.desktop_shell.desktop.borrow().rtt_ms, Some(123));
        c.builtin_timers(Instant::now());
        assert_eq!(c.windows.iter().filter(|w| w.app_id == "shell:toast").count(), 2);
        c.refresh_shell(None, Instant::now());
        assert_eq!(c.desktop_shell.desktop.borrow().rtt_ms, None);
    }

    #[test]
    fn toast_bursts_and_smaller_desktops_keep_a_nonoverlapping_newest_stack() {
        let (_display, mut c, key) = desktop();
        for _ in 0..30 { c.shell_notice("info", "A notification\nwith two lines"); }
        let newest = c.windows.iter().filter(|w| w.app_id == "shell:toast")
            .map(|w| w.key).max().unwrap();
        for (width, height) in [(800, 600), (640, 480)] {
            c.resize(width, height);
            let toasts: Vec<_> = c.windows.iter().filter(|w| w.app_id == "shell:toast").collect();
            assert!(!toasts.is_empty() && toasts.len() < 20);
            assert!(toasts.iter().any(|w| w.key == newest));
            for (i, toast) in toasts.iter().enumerate() {
                assert!(c.work_area().contains(toast.bounds()));
                assert!(toasts[..i].iter().all(|w| w.bounds().intersection(toast.bounds()).is_none()));
            }
        }
        assert!(c.window(key).unwrap().focused);
    }

    #[test]
    fn rtt_samples_are_published_once_a_second_without_redrawing_small_changes() {
        let (_display, mut c, _) = desktop();
        let now = Instant::now();
        c.refresh_shell(Some(100), now);
        c.damage.clear();
        for ms in 1..1000 {
            c.refresh_shell(Some(100 + ms % 20), now + Duration::from_millis(ms as u64));
            assert_eq!(c.desktop_shell.desktop.borrow().rtt_ms, Some(100));
        }
        assert!(c.damage.is_empty());
        c.refresh_shell(Some(110), now + Duration::from_secs(1));
        assert_eq!(c.desktop_shell.desktop.borrow().rtt_ms, Some(110));
        assert!(c.damage.is_empty(), "small RTT changes must let the desktop idle");
        c.refresh_shell(Some(300), now + Duration::from_secs(2));
        assert_eq!(c.desktop_shell.desktop.borrow().rtt_ms, Some(300));
        assert!(!c.damage.is_empty());
        assert!(c.damage.iter().all(|(key, r)| {
            c.desktop_shell.windows.get(key) == Some(&Kind::Taskbar) && r.w < c.viewport.w
        }), "only the tray should change: {:?}", c.damage);
    }

    #[test]
    fn start_toggles_and_release_inputs_closes_even_a_held_start_press() {
        let (_display, mut c, key) = desktop();
        let y = c.viewport.h - 10;
        let popup = |c: &Compositor| c.windows.iter().any(|w| w.app_id == "shell:popup");
        click(&mut c, 20, y, super::super::BTN_LEFT);
        assert!(popup(&c));
        click(&mut c, 20, y, super::super::BTN_LEFT);
        assert!(!popup(&c));
        click(&mut c, 20, y, super::super::BTN_LEFT);
        click(&mut c, 799, 0, super::super::BTN_LEFT);
        assert!(!popup(&c));
        click(&mut c, 20, y, super::super::BTN_LEFT);
        assert!(popup(&c));
        c.shell_action(ShellAction::LogOff);
        c.release_inputs();
        assert!(!popup(&c));
        assert!(c.window(key).unwrap().focused);
        c.key(28, true);
        c.key(28, false);
        assert!(c.take_shell_actions().is_empty());
        c.pointer(20, y, Some((super::super::BTN_LEFT, true)));
        c.release_inputs();
        assert!(!popup(&c));
    }

    #[test]
    fn only_the_focused_fullscreen_window_covers_the_dock() {
        let (_display, mut c, key) = desktop();
        let bar = c.windows.iter().find(|w| w.app_id == "shell:taskbar").unwrap().key;
        c.window(key).unwrap().fullscreen = true;
        c.stack_shell();
        let above = |c: &Compositor, a, b| c.windows.iter().position(|w| w.key == a)
            > c.windows.iter().position(|w| w.key == b);
        assert!(above(&c, key, bar));
        let other = c.add_builtin(Builtin::new(Box::new(rdapps::notepad::Notepad::new(None)), 400, 300), "builtin:notepad");
        assert!(above(&c, bar, key) && above(&c, bar, other));
        c.focus(key);
        assert!(above(&c, key, bar));
        c.window(other).unwrap().parent = Some(key);
        c.focus(other);
        assert!(above(&c, other, key) && above(&c, key, bar));
        c.window(other).unwrap().parent = None;
        c.focus(key);
        c.shell_action(ShellAction::Minimize(key));
        assert!(above(&c, bar, key));
    }

    #[test]
    fn a_failed_taskbar_is_recreated_without_taking_app_focus() {
        struct FailsOnWake;
        impl rdui::App for FailsOnWake {
            fn title(&self) -> String { "Injected failure".into() }
            fn event(&mut self, event: &rdui::Event, _: &mut rdui::Context) {
                assert!(!matches!(event, rdui::Event::Wake), "injected shell failure");
            }
            fn paint(&mut self, _: &mut rdui::Canvas) {}
        }
        let (_display, mut c, key) = desktop();
        let area = c.work_area();
        let bar = c.windows.iter().find(|w| w.app_id == "shell:taskbar").unwrap().key;
        c.builtins.insert(bar, Builtin::new(Box::new(FailsOnWake), 800, Taskbar::height()));
        c.builtin_send(bar, rdui::Event::Wake);
        assert!(!c.builtins.contains_key(&bar));
        c.refresh_shell(None, Instant::now());
        let bars: Vec<_> = c.windows.iter().filter(|w| w.app_id == "shell:taskbar").collect();
        assert_eq!(bars.len(), 1);
        assert_ne!(bars[0].key, bar);
        assert_eq!(c.work_area(), area);
        assert!(c.window(key).unwrap().focused);
    }

    #[test]
    fn a_window_dropped_at_the_top_edge_maximizes() {
        let (_display, mut c, key) = desktop();
        let drag = |c: &mut Compositor, to: (i32, i32)| {
            let r = c.window(key).unwrap().bounds();
            let at = (r.x + r.w / 2, r.y + 8);
            c.pointer(at.0, at.1, Some((super::super::BTN_LEFT, true)));
            c.pointer(to.0, to.1, None);
            c.pointer(to.0, to.1, Some((super::super::BTN_LEFT, false)));
        };
        drag(&mut c, (300, 60));
        assert!(!c.window(key).unwrap().maximized);
        assert_eq!(c.window(key).unwrap().bounds().y, 52, "it moved");
        drag(&mut c, (300, 0));
        assert!(c.window(key).unwrap().maximized);
        assert_eq!(c.window(key).unwrap().bounds(), c.work_area());
    }

    #[test]
    fn windows_snap_to_halves_follow_the_desktop_and_drag_out_at_their_old_size() {
        let (_display, mut c, key) = desktop();
        let drag = |c: &mut Compositor, at: (i32, i32), to: (i32, i32)| {
            c.pointer(at.0, at.1, Some((super::super::BTN_LEFT, true)));
            c.pointer(to.0, to.1, None);
            c.pointer(to.0, to.1, Some((super::super::BTN_LEFT, false)));
        };
        // A quarter across the title bar.
        let title = |c: &mut Compositor| {
            let r = c.window(key).unwrap().bounds();
            (r.x + r.w / 4, r.y + 8)
        };
        let before = c.window(key).unwrap().bounds();
        let area = c.work_area();
        let at = title(&mut c);
        drag(&mut c, at, (0, 300));
        assert_eq!(c.window(key).unwrap().bounds(), Rect::new(0, 0, area.w / 2, area.h), "the left half");
        let at = title(&mut c);
        drag(&mut c, at, (area.w - 1, 300));
        assert_eq!(c.window(key).unwrap().bounds(), Rect::new(area.w / 2, 0, area.w / 2, area.h), "the right half");
        c.resize(1000, 700);
        let wide = c.work_area();
        assert_eq!(c.window(key).unwrap().bounds(), Rect::new(wide.w / 2, 0, wide.w / 2, wide.h), "it follows");
        c.resize(800, 600);
        // Dragged out, it has its old size, the pointer still a quarter
        // across. (Presses land apart, or two would make a double-click.)
        let r = c.window(key).unwrap().bounds();
        let from = (r.x + r.w / 4, r.y + 16);
        drag(&mut c, from, (from.0 - 100, 200));
        assert_eq!(c.window(key).unwrap().bounds(), Rect::new(from.0 - 100 - before.w / 4, 200 - 16, before.w, before.h));
        // So does a maximized window, but not for a click's jitter.
        let at = title(&mut c);
        drag(&mut c, at, (300, 0));
        assert!(c.window(key).unwrap().maximized);
        drag(&mut c, (200, 8), (202, 9));
        assert!(c.window(key).unwrap().maximized && c.window(key).unwrap().bounds() == c.work_area());
        drag(&mut c, (240, 20), (240, 120));
        assert!(!c.window(key).unwrap().maximized);
        assert_eq!(c.window(key).unwrap().bounds(), Rect::new(240 - 240 * before.w / area.w, 100, before.w, before.h));
    }

    #[test]
    fn a_preview_under_the_dragged_window_shows_where_it_will_land() {
        let (_display, mut c, key) = desktop();
        let preview = |c: &Compositor| c.windows.iter().position(|w| w.app_id == "shell:snap");
        let r = c.window(key).unwrap().bounds();
        c.pointer(r.x + r.w / 3, r.y + 8, Some((super::super::BTN_LEFT, true)));
        c.pointer(200, 200, None);
        assert!(preview(&c).is_none(), "nothing away from the edges");
        c.pointer(0, 300, None);
        let at = preview(&c).expect("the left edge shows the left half");
        let area = c.work_area();
        assert_eq!(c.windows[at].bounds(), Rect::new(0, 0, area.w - area.w / 2, area.h));
        assert_eq!(c.windows[at + 1].key, key, "just under the dragged window");
        assert!(c.windows[at].signature.alpha && !c.windows[at].floating() && !c.shell_focusable(c.windows[at].key));
        c.pointer(300, 0, None);
        let at = preview(&c).expect("the top edge shows the work area");
        assert_eq!(c.windows[at].bounds(), area);
        c.pointer(300, 0, Some((super::super::BTN_LEFT, false)));
        assert!(preview(&c).is_none() && c.window(key).unwrap().maximized, "dropped, it lands there");
    }

    #[test]
    fn maximized_caption_buttons_reach_the_top_and_right_screen_edges() {
        let (_display, mut c, key) = desktop();
        let right = c.viewport.w - 1;
        let button = super::super::BTN_LEFT;
        c.shell_command(key, "maximize", true).unwrap();
        click(&mut c, right - rdui::widgets::CAPTION - 10, 0, button);
        assert!(!c.window(key).unwrap().maximized);
        // An ordinary window still resizes from its top right corner.
        let bounds = c.window(key).unwrap().bounds();
        click(&mut c, bounds.x + bounds.w - 1, bounds.y, button);
        assert!(c.window(key).is_some());
        c.shell_command(key, "maximize", true).unwrap();
        click(&mut c, right, 0, button);
        assert!(c.window(key).is_none());
    }

    #[test]
    fn windows_arrows_snap_maximize_restore_and_minimize() {
        let (_display, mut c, key) = desktop();
        let before = c.window(key).unwrap().bounds();
        let area = c.work_area();
        let tap = |c: &mut Compositor, key: u16| { c.key(key, true); c.key(key, false); };
        c.key(SUPERS[0], true);
        tap(&mut c, RIGHT);
        assert_eq!(c.window(key).unwrap().bounds(), Rect::new(area.w / 2, 0, area.w / 2, area.h));
        assert!(c.desktop_shell.taken.is_empty() && !c.keys.contains(&RIGHT), "apps don't see the arrow");
        tap(&mut c, DOWN);
        assert_eq!(c.window(key).unwrap().bounds(), before, "back where it was");
        tap(&mut c, UP);
        assert!(c.window(key).unwrap().maximized);
        tap(&mut c, DOWN);
        assert!(!c.window(key).unwrap().maximized);
        assert_eq!(c.window(key).unwrap().bounds(), before);
        tap(&mut c, DOWN);
        assert!(c.window(key).unwrap().minimized);
        c.key(SUPERS[0], false);
        assert!(c.windows.iter().all(|w| w.app_id != "shell:popup"), "Start stays closed");
    }

    #[test]
    fn windows_d_and_the_taskbar_strip_show_the_desktop_and_windows_e_opens_files() {
        let (_display, mut c, notes) = desktop();
        let other = c.add_builtin(Builtin::new(Box::new(rdapps::notepad::Notepad::new(None)), 400, 300), "builtin:other");
        c.refresh_shell(None, Instant::now());
        c.focus(notes);
        let tap = |c: &mut Compositor, key: u16| { c.key(key, true); c.key(key, false); };
        c.key(SUPERS[0], true);
        tap(&mut c, D);
        assert!(c.window(notes).unwrap().minimized && c.window(other).unwrap().minimized);
        tap(&mut c, D);
        assert!(!c.window(notes).unwrap().minimized && !c.window(other).unwrap().minimized);
        assert!(c.window(notes).unwrap().focused, "the active window comes back on top");
        tap(&mut c, E);
        c.key(SUPERS[0], false);
        assert_eq!(c.take_shell_actions(), [ShellAction::Launch("builtin:files".into())]);
        // The strip at the taskbar's right end does the same as Windows+D.
        let strip = (c.viewport.w - 3, c.work_area().h + 10);
        click(&mut c, strip.0, strip.1, super::super::BTN_LEFT);
        assert!(c.window(notes).unwrap().minimized && c.window(other).unwrap().minimized);
        click(&mut c, strip.0, strip.1, super::super::BTN_LEFT);
        assert!(!c.window(notes).unwrap().minimized && c.window(notes).unwrap().focused);
        assert!(c.windows.iter().all(|w| w.app_id != "shell:popup") && !c.keys.contains(&E));
    }

    #[test]
    fn pins_start_with_files_and_terminal_and_are_kept_when_changed() {
        let (_display, mut c, notes) = desktop();
        let path = PathBuf::from(std::env::var_os("TMPDIR").expect("TMPDIR"))
            .join(format!("pins-{}", std::process::id())).join("rdehost/taskbar.json");
        let _ = fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
        c.enable_shell(crate::shell_catalog::Catalog::load(&[]).launchers(), Some(path.clone()));
        let pinned = |c: &Compositor| c.desktop_shell.desktop.borrow().pinned.clone();
        assert_eq!(pinned(&c), ["builtin:files", "builtin:terminal"]);
        assert!(!path.exists(), "nothing written until the user pins");
        c.shell_action(ShellAction::Pin("builtin:notepad".into(), true));
        c.shell_action(ShellAction::Pin("builtin:files".into(), false));
        assert_eq!(pinned(&c), ["builtin:terminal", "builtin:notepad"]);
        c.enable_shell(crate::shell_catalog::Catalog::load(&[]).launchers(), Some(path.clone()));
        assert_eq!(pinned(&c), ["builtin:terminal", "builtin:notepad"], "kept across restarts");
        // The pinned app's menu opens above its button.
        c.shell_action(ShellAction::AppMenu { app: "builtin:terminal".into(), x: 48 });
        assert!(c.windows.iter().any(|w| w.app_id == "shell:popup" && w.title == "Terminal"));
        assert!(c.window(notes).is_some() && c.notices.is_empty());
        fs::write(&path, "not json").unwrap();
        c.enable_shell(crate::shell_catalog::Catalog::load(&[]).launchers(), Some(path.clone()));
        assert!(pinned(&c).is_empty(), "an unreadable file pins nothing");
        let _ = fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn alt_f4_closes_the_active_window_then_a_menu_and_asks_to_log_off() {
        let (_display, mut c, notes) = desktop();
        let popup = |c: &Compositor| c.windows.iter().any(|w| w.app_id == "shell:popup");
        let tap = |c: &mut Compositor, key: u16| { c.key(key, true); c.key(key, false); };
        c.key(ALTS[0], true);
        tap(&mut c, F4);
        assert!(c.window(notes).is_none(), "the window closes");
        assert!(!c.keys.contains(&F4) && c.desktop_shell.taken.is_empty(), "apps don't see F4");
        tap(&mut c, F4);
        assert!(popup(&c), "over the bare desktop, Log off asks");
        tap(&mut c, F4);
        assert!(!popup(&c), "and Alt+F4 closes the question");
        c.key(ALTS[0], false);
        assert!(!popup(&c) && c.windows.iter().any(|w| w.app_id == "shell:taskbar"));
    }

    #[test]
    fn alt_tab_steps_through_recent_windows_and_the_windows_key_opens_start() {
        let (_display, mut c, notes) = desktop();
        let other = c.add_builtin(Builtin::new(Box::new(rdapps::notepad::Notepad::new(None)), 400, 300), "builtin:other");
        c.refresh_shell(None, Instant::now());
        assert!(c.window(other).unwrap().focused);
        let switcher = |c: &Compositor| c.windows.iter().find(|w| w.app_id == "shell:switcher").map(|w| w.key);
        let tap = |c: &mut Compositor, key: u16| { c.key(key, true); c.key(key, false); };
        c.key(ALTS[0], true);
        tap(&mut c, TAB);
        let open = switcher(&c).expect("Alt+Tab opens the switcher");
        assert!(!c.window(open).unwrap().focused && c.window(other).unwrap().focused);
        assert_eq!(c.desktop_shell.desktop.borrow().switch, Some(1), "on the window before");
        tap(&mut c, TAB);
        assert_eq!(c.desktop_shell.desktop.borrow().switch, Some(0));
        c.key(SHIFTS[0], true);
        tap(&mut c, TAB);
        c.key(SHIFTS[0], false);
        assert_eq!(c.desktop_shell.desktop.borrow().switch, Some(1), "Shift+Tab goes back");
        assert!(c.desktop_shell.taken.is_empty() && !c.keys.contains(&TAB), "apps never see Tab");
        c.key(ALTS[0], false);
        assert!(switcher(&c).is_none());
        assert!(c.window(notes).unwrap().focused, "releasing Alt switches");
        c.key(ALTS[0], true);
        tap(&mut c, TAB);
        tap(&mut c, ESC);
        c.key(ALTS[0], false);
        assert!(switcher(&c).is_none() && c.window(notes).unwrap().focused, "Escape cancels");
        tap(&mut c, SUPERS[0]);
        let start = c.windows.iter().find(|w| w.app_id == "shell:popup").map(|w| w.key).expect("Start opens");
        assert!(c.window(start).unwrap().focused);
        tap(&mut c, SUPERS[0]);
        assert!(c.windows.iter().all(|w| w.app_id != "shell:popup"), "and closes");
        c.key(SUPERS[0], true);
        tap(&mut c, 18); // E
        c.key(SUPERS[0], false);
        assert!(c.windows.iter().all(|w| w.app_id != "shell:popup"), "not after a combination");
    }
}
