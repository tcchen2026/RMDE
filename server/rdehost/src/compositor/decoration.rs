// SPDX-License-Identifier: Apache-2.0
//! Server-side frames (W8): a toplevel that asks for them, through
//! xdg-decoration (Qt) or KDE's protocol (GTK windows without header bars),
//! gets the kit's frame, the one the built-in apps draw. The frame is four
//! thin built-in windows stacked just under the window: the title bar on
//! top, and the three other sides, so no hidden pixels are kept or sent.
//! They follow the window's place, size, focus and title; the title moves
//! the window, the border resizes it, and the buttons act on it.
use super::{Compositor, Role};
use crate::{builtin::Builtin, window::Rect};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::ResizeEdge;
use rdui::widgets::{title_height, TitleAction, TitleBar, BORDER};
use rdui::{theme, App, Canvas, Context, Event};
use smithay::reexports::wayland_server::{protocol::wl_surface::WlSurface, Resource, Weak};
use std::{cell::RefCell, collections::{BTreeMap, BTreeSet}, rc::Rc};

#[derive(Default)]
pub(super) struct Decorations {
    /// Toplevels in server-side mode.
    pub wanted: BTreeSet<u64>,
    /// Surfaces that asked for server-side mode before their window
    /// existed (GTK asks as it creates the surface).
    pub early: Vec<Weak<WlSurface>>,
    /// Frame piece window key to its piece.
    pub frames: BTreeMap<u64, Piece>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Side {
    Top,
    Left,
    Right,
    Bottom,
}

pub(super) struct Piece {
    pub content: u64,
    side: Side,
    /// The framed window's title, and whether it has the focus.
    state: Rc<RefCell<(String, bool)>>,
}

/// A piece's app: the kit's title bar on top, a flat border elsewhere.
struct PieceApp {
    bar: Option<TitleBar>,
    size: (i32, i32),
    state: Rc<RefCell<(String, bool)>>,
    dirty: bool,
}

impl App for PieceApp {
    fn title(&self) -> String {
        String::new()
    }

    fn event(&mut self, e: &Event, cx: &mut Context) {
        match *e {
            Event::Resize { width, height } => {
                self.size = (width, height);
                if let Some(bar) = &mut self.bar {
                    bar.layout(width, height);
                }
                self.dirty = true;
            }
            Event::Wake => {
                let (title, active) = &*self.state.borrow();
                if let Some(bar) = &mut self.bar {
                    bar.set_title(title);
                    bar.set_active(*active);
                }
                self.dirty = true;
            }
            _ => match self.bar.as_mut().and_then(|bar| bar.event(e)) {
                Some(TitleAction::Move) => cx.start_move = true,
                Some(TitleAction::Minimize) => cx.minimize = true,
                Some(TitleAction::Maximize) => cx.maximize = true,
                Some(TitleAction::Close) => cx.close = true,
                None => {}
            },
        }
    }

    fn paint(&mut self, c: &mut Canvas) {
        match &mut self.bar {
            Some(bar) => bar.paint(c),
            None if std::mem::take(&mut self.dirty) => {
                let color = if self.state.borrow().1 { theme::ACCENT } else { theme::STRONG };
                c.fill(rdui::Rect::new(0, 0, self.size.0, self.size.1), color);
            }
            None => {}
        }
    }
}

/// Where a piece goes around `content`. The top piece reaches a border's
/// depth under the window, so the title bar draws its frame unchanged.
fn piece(side: Side, c: Rect) -> Rect {
    let top = BORDER + title_height();
    match side {
        Side::Top => Rect::new(c.x - BORDER, c.y - top, c.w + 2 * BORDER, top + BORDER),
        Side::Left => Rect::new(c.x - BORDER, c.y, BORDER, c.h),
        Side::Right => Rect::new(c.x + c.w, c.y, BORDER, c.h),
        Side::Bottom => Rect::new(c.x - BORDER, c.y + c.h, c.w + 2 * BORDER, BORDER),
    }
}

/// The room inside a frame that fills `area`.
pub(super) fn inset(area: Rect) -> Rect {
    let top = BORDER + title_height();
    Rect::new(area.x + BORDER, area.y + top, (area.w - 2 * BORDER).max(1), (area.h - top - BORDER).max(1))
}

/// The caller reserves any server-side frame before fitting the content.
/// Respect the app's minimum size and keep its top right corner reachable.
pub(super) fn fit(room: Rect, mut content: Rect, role: &Role) -> Rect {
    if !role.is_toplevel() { return content; }
    if content.w > room.w || content.h > room.h {
        let min = match role {
            Role::Toplevel(top) => smithay::wayland::compositor::with_states(top.wl_surface(), |s| {
                use smithay::wayland::shell::xdg::SurfaceCachedState;
                s.cached_state.get::<SurfaceCachedState>().current().min_size
            }),
            Role::X11(window) => window.min_size().unwrap_or_default(),
            Role::Popup(_) => return content,
        };
        content.w = content.w.min(room.w.max(min.w));
        content.h = content.h.min(room.h.max(min.h));
    }
    position(room, content)
}

fn position(room: Rect, mut content: Rect) -> Rect {
    content.x = content.x.max(room.x).min(room.x + room.w - content.w);
    content.y = content.y.clamp(room.y, room.y + (room.h - content.h).max(0));
    content
}

/// The frame around `content`: the border on every side, the title bar on top.
pub(super) fn outer(content: Rect) -> Rect {
    let top = BORDER + title_height();
    Rect::new(content.x - BORDER, content.y - top, content.w + 2 * BORDER, content.h + top + BORDER)
}

/// How far resizing reaches outside a window's outline, and inside it.
const BAND_OUT: i32 = 6;
const BAND_IN: i32 = 4;
/// Near a corner, how far along each edge the corner's grab reaches.
const CORNER: i32 = 16;

/// The edges a pointer at (x, y) would drag, in the band around `outline`.
fn band(o: Rect, x: i32, y: i32) -> Option<ResizeEdge> {
    let inside = |v: i32, a: i32, b: i32| (a - BAND_OUT..b + BAND_OUT).contains(&v);
    if !inside(x, o.x, o.x + o.w) || !inside(y, o.y, o.y + o.h) {
        return None;
    }
    let (top, bottom) = (y < o.y + BAND_IN, y >= o.y + o.h - BAND_IN);
    let (left, right) = (x < o.x + BAND_IN, x >= o.x + o.w - BAND_IN);
    if !(top || bottom || left || right) {
        return None;
    }
    // On an edge near a corner, the corner's grab.
    let (sides, ends) = (left || right, top || bottom);
    let top = top || sides && y < o.y + CORNER;
    let bottom = bottom || sides && y >= o.y + o.h - CORNER;
    let left = left || ends && x < o.x + CORNER;
    let right = right || ends && x >= o.x + o.w - CORNER;
    let bits = u32::from(top) | u32::from(bottom) << 1 | u32::from(left) << 2 | u32::from(right) << 3;
    ResizeEdge::try_from(bits).ok()
}

/// The cursor that shows what dragging an edge does.
pub(super) fn edge_cursor(edges: ResizeEdge) -> &'static str {
    match edges as u32 {
        1 => "n-resize",
        2 => "s-resize",
        4 => "w-resize",
        8 => "e-resize",
        5 => "nw-resize",
        9 => "ne-resize",
        6 => "sw-resize",
        _ => "se-resize",
    }
}

impl Compositor {
    /// The window whose border the pointer is on, and its edges: a band
    /// mostly outside the one-pixel frame, as on Windows. The topmost
    /// window there decides; the shell's windows, maximized and full-screen
    /// ones aren't resized.
    pub(super) fn resize_zone(&self, x: i32, y: i32) -> Option<(u64, ResizeEdge)> {
        for w in crate::window::scene_windows(&self.windows).rev() {
            let target = self.framed(w.key).unwrap_or(w.key);
            let resizable = self.windows.iter().find(|t| t.key == target)
                .filter(|t| self.app_toplevel(t) && !t.maximized && !t.fullscreen);
            let outline = resizable.map(|t| if self.decorated(t.key) { outer(t.bounds()) } else { t.bounds() });
            if let Some(edges) = outline.and_then(|o| band(o, x, y)) {
                return Some((target, edges));
            }
            if w.bounds().contains(Rect::new(x, y, 1, 1)) {
                return None;
            }
        }
        None
    }

    /// Whether the host draws this window's frame.
    pub fn decorated(&self, key: u64) -> bool {
        self.decorations.wanted.contains(&key)
    }

    pub(super) fn is_frame(&self, key: u64) -> bool {
        self.decorations.frames.contains_key(&key)
    }

    pub(super) fn framed(&self, frame: u64) -> Option<u64> {
        self.decorations.frames.get(&frame).map(|f| f.content)
    }

    /// Records a surface's mode: by window when it has one, else until it does.
    pub(super) fn server_side(&mut self, surface: &WlSurface, on: bool) {
        match self.key_for(surface) {
            Some(key) => self.set_decorated(key, on),
            None => {
                self.decorations.early.retain(|w| w.upgrade().is_ok_and(|s| s != *surface));
                if on {
                    self.decorations.early.push(surface.downgrade());
                }
            }
        }
    }

    /// A maximized window that gains or loses its frame takes the new room.
    fn set_decorated(&mut self, key: u64, on: bool) {
        let changed = if on { self.decorations.wanted.insert(key) } else { self.decorations.wanted.remove(&key) };
        let maximized = self.windows.iter().any(|w| w.key == key && w.maximized && !w.fullscreen);
        if let (true, true, Some(super::Role::Toplevel(top))) = (changed, maximized, self.managed.get(&key).map(|m| m.role.clone())) {
            self.size_state(top, false, true);
        }
    }

    /// The room `area` leaves for a window, inside its frame if it has one.
    pub(super) fn content_area(&self, key: u64, area: Rect) -> Rect {
        if self.decorated(key) { inset(area) } else { area }
    }

    /// Only adjust newly mapped windows or newly added frames. A later
    /// commit must not undo a user's drag or repeat a refused configure.
    pub(super) fn fit_mapped(&mut self, key: u64) {
        let Some(w) = self.windows.iter().find(|w| w.key == key) else { return };
        if w.fullscreen || w.maximized { return; }
        let Some(m) = self.managed.get(&key) else { return };
        let bounds = w.bounds();
        let rect = fit(self.content_area(key, self.work_area()), bounds, &m.role);
        if (rect.w, rect.h) != (bounds.w, bounds.h) {
            self.place(key, rect);
        } else if rect != bounds {
            self.move_window(key, rect.x, rect.y);
        }
    }

    /// Applications can change their minimum size after the initial map.
    /// Position the size they actually committed without asking them to
    /// shrink again or fighting an interactive drag.
    pub(super) fn position_changed_size(&mut self, key: u64) {
        if self.grab.as_ref().is_some_and(|g| g.key == key) { return; }
        let Some(w) = self.windows.iter().find(|w| w.key == key && self.app_toplevel(w)) else { return };
        if w.fullscreen { return; }
        let bounds = w.bounds();
        let rect = position(self.content_area(key, self.work_area()), bounds);
        if rect != bounds {
            self.move_window(key, rect.x, rect.y);
        }
    }

    /// Adds, moves, retitles and removes frames to match their windows.
    pub fn sync_frames(&mut self) {
        if !self.decorations.early.is_empty() {
            let early: Vec<WlSurface> = std::mem::take(&mut self.decorations.early).iter().filter_map(|w| w.upgrade().ok()).collect();
            for surface in early {
                match self.key_for(&surface) {
                    Some(key) => self.set_decorated(key, true),
                    None => self.decorations.early.push(surface.downgrade()),
                }
            }
        }
        let alive: BTreeSet<u64> = self.windows.iter().map(|w| w.key).collect();
        self.decorations.wanted.retain(|key| alive.contains(key));
        let stale: Vec<u64> = self
            .decorations
            .frames
            .iter()
            .filter(|(_, f)| !self.decorations.wanted.contains(&f.content))
            .map(|(&key, _)| key)
            .collect();
        for key in stale {
            self.decorations.frames.remove(&key);
            self.remove_builtin(key);
        }
        let framed: BTreeSet<u64> = self.decorations.frames.values().map(|f| f.content).collect();
        let missing: Vec<_> = self.windows
            .iter()
            .filter(|w| w.mapped && self.decorated(w.key) && !framed.contains(&w.key))
            .map(|w| w.key)
            .collect();
        for content in missing {
            self.fit_mapped(content);
            for side in [Side::Top, Side::Left, Side::Right, Side::Bottom] {
                let state = Rc::new(RefCell::new((String::new(), false)));
                let bar = (side == Side::Top).then(|| TitleBar::new(""));
                let app = PieceApp { bar, size: (1, 1), state: state.clone(), dirty: true };
                let key = self.insert_builtin(Builtin::new(Box::new(app), 1, 1), "shell:frame");
                self.decorations.frames.insert(key, Piece { content, side, state });
            }
        }
        let pieces: Vec<(u64, u64, Side)> = self.decorations.frames.iter().map(|(&k, p)| (k, p.content, p.side)).collect();
        let focus = self.active();
        for (key, content, side) in pieces {
            let Some(w) = self.windows.iter().find(|w| w.key == content) else { continue };
            let (hidden, rect, title, active) = (!w.mapped || w.minimized || w.fullscreen, piece(side, w.bounds()), w.title.clone(), focus == Some(content));
            let Some(frame) = self.window(key) else { continue };
            frame.minimized = hidden;
            let size = (frame.bounds().w, frame.bounds().h);
            if hidden {
                continue;
            }
            if size != (rect.w, rect.h) {
                self.builtin_resize(key, rect);
            } else if let Some(frame) = self.window(key) {
                (frame.x, frame.y) = (rect.x, rect.y);
            }
            let state = &self.decorations.frames[&key].state;
            if *state.borrow() != (title.clone(), active) {
                *state.borrow_mut() = (title, active);
                self.builtin_send(key, Event::Wake);
            }
        }
        self.stack_frames();
    }

    /// Puts each frame just under the window it frames.
    pub(super) fn stack_frames(&mut self) {
        let frames: Vec<(u64, u64)> = self.decorations.frames.iter().map(|(&k, f)| (k, f.content)).collect();
        for (key, content) in frames {
            let Some(from) = self.windows.iter().position(|w| w.key == key) else { continue };
            let frame = self.windows.remove(from);
            let at = self.windows.iter().position(|w| w.key == content).unwrap_or(self.windows.len());
            self.windows.insert(at, frame);
        }
    }

    /// A frame's title bar or buttons, applied to the window it frames.
    pub(super) fn frame_actions(&mut self, content: u64, cx: &Context) {
        let maximized = self.windows.iter().any(|w| w.key == content && w.maximized);
        let operation = if cx.close {
            Some(("close", false))
        } else if cx.minimize {
            Some(("minimize", false))
        } else if cx.maximize {
            Some(("maximize", !maximized))
        } else {
            None
        };
        if let Some((operation, on)) = operation {
            if let Err(error) = self.shell_command(content, operation, on) {
                self.notices.push(error);
            }
        }
        if cx.start_move && !self.buttons.is_empty() {
            if let Some(w) = self.windows.iter().find(|w| w.key == content) {
                self.grab = Some(super::Grab { key: content, pointer: self.mouse, initial: w.bounds(), edges: None });
                self.builtin_grab = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::reexports::wayland_server::Display;
    use std::time::Instant;

    #[test]
    fn a_frame_wraps_its_window_follows_it_and_acts_on_it() {
        crate::test_account::require_uid(unsafe { libc::getuid() }, unsafe { libc::geteuid() });
        let display: Display<Compositor> = Display::new().unwrap();
        let mut c = Compositor::new(display.handle(), 800, 600).unwrap();
        c.enable_shell(crate::shell_catalog::Catalog::load(&[]).launchers(), None);
        // Frame bookkeeping is the same for any window; a built-in stands in
        // for a Wayland toplevel that asked for server-side decorations.
        let app = Builtin::new(Box::new(rdapps::notepad::Notepad::new(None)), 400, 300);
        let key = c.add_builtin(app, "builtin:notepad");
        c.decorations.wanted.insert(key);
        c.sync_frames();
        let pieces = |c: &Compositor| -> Vec<(u64, Side)> { c.decorations.frames.iter().map(|(&k, p)| (k, p.side)).collect() };
        assert_eq!(pieces(&c).len(), 4);
        let frame = pieces(&c).into_iter().find(|p| p.1 == Side::Top).unwrap().0;
        let fits = |c: &mut Compositor| {
            let content = c.window(key).unwrap().bounds();
            pieces(c).into_iter().all(|(k, side)| c.window(k).unwrap().bounds() == piece(side, content))
        };
        assert!(fits(&mut c));
        let original = c.window(frame).unwrap().pixels.clone();
        assert_eq!(c.window(frame).unwrap().glass, rdproto::scene::Glass::None);
        c.viewer_glass(true);
        assert_eq!(c.window(key).unwrap().glass, rdproto::scene::Glass::Toolbar);
        for (id, side) in pieces(&c) {
            assert_eq!(c.window(id).unwrap().glass == rdproto::scene::Glass::Title, side == Side::Top);
        }
        let top = c.window(frame).unwrap();
        assert_ne!(top.pixels, original);
        assert!(!top.opaque_covers(top.bounds()));
        let body = c.window(key).unwrap();
        let r = body.bounds();
        assert!(!body.opaque_covers(Rect::new(r.x, r.y + 32, 64, 32)));
        assert!(body.opaque_covers(Rect::new(r.x, r.y + 64, 64, 32)));
        c.viewer_glass(false);
        assert!(c.window(key).unwrap().opaque_covers(Rect::new(r.x, r.y + 32, 64, 32)));
        let top = c.window(frame).unwrap();
        assert!(top.opaque_covers(top.bounds()));
        assert_eq!(top.pixels, original);
        let at = |c: &Compositor, k| c.windows.iter().position(|w| w.key == k).unwrap();
        assert!(pieces(&c).iter().all(|&(k, _)| at(&c, k) < at(&c, key)), "the frame sits under its window");
        assert_eq!(at(&c, key) - 4, pieces(&c).iter().map(|&(k, _)| at(&c, k)).min().unwrap());
        c.refresh_shell(None, Instant::now());
        assert_eq!(c.desktop_shell.desktop.borrow().windows.len(), 1, "frames aren't on the taskbar");
        assert!(!c.shell_focusable(frame));
        assert_eq!(c.content_area(key, Rect::new(0, 0, 800, 560)), inset(Rect::new(0, 0, 800, 560)));

        // It follows a move, and hides while its window is minimized.
        c.window(key).unwrap().x += 30;
        c.sync_frames();
        assert!(fits(&mut c));
        c.shell_command(key, "minimize", false).unwrap();
        c.sync_frames();
        assert!(pieces(&c).iter().all(|&(k, _)| c.windows.iter().any(|w| w.key == k && w.minimized)));
        c.shell_command(key, "activate", false).unwrap();
        c.sync_frames();
        assert!(!c.window(frame).unwrap().minimized);

        // Its close button closes the window (Notepad has nothing to save),
        // and the frame goes with it.
        let r = c.window(frame).unwrap().bounds();
        // Its middle: the top-right corner resizes.
        let close = (r.x + r.w - rdui::widgets::CAPTION / 2, r.y + r.h / 2);
        // The left piece's edge resizes the window, not the piece.
        let left = c.windows.iter().find(|w| pieces(&c).contains(&(w.key, Side::Left))).unwrap().bounds();
        c.pointer(left.x + 1, left.y + 20, Some((0x110, true)));
        assert_eq!(c.grab.as_ref().map(|g| g.key), Some(key));
        c.pointer(left.x + 1, left.y + 20, Some((0x110, false)));
        c.sync_frames();
        c.pointer(close.0, close.1, Some((0x110, true)));
        c.pointer(close.0, close.1, Some((0x110, false)));
        assert!(c.windows.iter().all(|w| w.key != key), "the window closed");
        c.sync_frames();
        assert!(c.windows.iter().all(|w| w.app_id != "shell:frame") && c.decorations.frames.is_empty());
    }
}
