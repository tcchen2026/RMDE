// SPDX-License-Identifier: Apache-2.0
use super::{rtt_color, Shared, ShellAction, ShellWindow};
use rdui::widgets::{centred, cut, CURVE, DARK};
use rdui::{cell, fit, theme, App, Button, Canvas, Context, Event, Glass, Icon, Rect};
use std::time::Duration;

/// The local time over the date, "HH:MM" and "YYYY-MM-DD", and how long
/// until the minute changes.
fn clock() -> ([String; 2], Duration) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let text = crate::local_time(now.as_secs() as i64);
    let (date, time) = text.split_once(' ').unwrap_or_default();
    ([time.into(), date.into()], Duration::from_secs(60 - (now.as_secs() % 60)))
}

/// A taskbar button: a window's, or that of a pinned app with none open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Slot {
    Window(u64),
    Pin(String),
}

/// What the pointer is on, or pressed.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    Start,
    Slot(Slot),
    Peek,
}

/// How a button looks.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Face {
    icon: Icon,
    /// The window's title; pins have none.
    label: Option<String>,
    active: bool,
    responding: bool,
    hover: bool,
    pressed: bool,
}

/// The taskbar: Start, the pinned apps, a button per window in the order
/// they first appeared, each with its icon and title, and the tray with the
/// round trip and the time over the date. A pinned app's windows take its
/// place while it has any. The active window's button is lit and marked
/// in the accent; the others have a grey mark.
pub struct Taskbar {
    desktop: Shared,
    size: (i32, i32),
    /// Window keys in first-seen order, so buttons don't jump.
    order: Vec<u64>,
    windows: Vec<ShellWindow>,
    slots: Vec<Slot>,
    hover: Option<Target>,
    pressed: Option<Target>,
    clock: [String; 2],
    rtt: Option<u32>,
    /// The buttons as painted, Start first.
    painted: Vec<(Rect, Face)>,
    full: bool,
    tray_dirty: bool,
}

/// Whether the tray shows a new round trip: only when its colour changes
/// or it moves by a quarter and by 5 ms. Each redraw is acknowledged and
/// gives a new sample, so redrawing every change would never let the
/// desktop idle; on a fast link, 1 and 2 ms are a quarter apart.
pub(super) fn rtt_moved(shown: Option<u32>, new: Option<u32>) -> bool {
    match (shown, new) {
        (Some(a), Some(b)) => {
            rtt_color(a) != rtt_color(b) || (a.abs_diff(b) * 4 >= a && a.abs_diff(b) >= 5)
        }
        (a, b) => a != b,
    }
}

/// The width of Start and of a pinned app, and a window button's widest.
const PIN: i32 = 48;
const BUTTON: i32 = 190;
/// The tray's width: the round trip, and the date under the time.
const TRAY: i32 = 188;

impl Taskbar {
    pub fn new(desktop: Shared) -> Self {
        Self {
            desktop,
            size: (0, 0),
            order: vec![],
            windows: vec![],
            slots: vec![],
            hover: None,
            pressed: None,
            clock: Default::default(),
            rtt: None,
            painted: vec![],
            full: true,
            tray_dirty: true,
        }
    }

    /// The docked height: two lines of text, for the time over the date.
    pub fn height() -> i32 {
        2 * cell().1 + 12
    }

    pub(super) fn start(&self) -> Rect {
        Rect::new(0, 0, PIN, self.size.1)
    }

    fn tray(&self) -> Rect {
        Rect::new(self.peek().x - TRAY, 0, TRAY, self.size.1)
    }

    /// The thin strip at the right end that shows the desktop.
    fn peek(&self) -> Rect {
        Rect::new(self.size.0 - 8, 0, 8, self.size.1)
    }

    pub(super) fn buttons(&self) -> Vec<(Slot, Rect)> {
        let mut x = PIN;
        let pins = self.slots.iter().filter(|s| matches!(s, Slot::Pin(_))).count() as i32;
        let windows = self.slots.len() as i32 - pins;
        let room = self.tray().x - x - pins * PIN;
        if self.slots.is_empty() || room < 0 {
            return vec![];
        }
        let w = if windows > 0 { (room / windows).min(BUTTON) } else { 0 };
        self.slots.iter().map(|slot| {
            let width = if matches!(slot, Slot::Pin(_)) { PIN } else { w };
            x += width;
            (slot.clone(), Rect::new(x - width, 0, width, self.size.1))
        }).collect()
    }

    fn target(&self, x: i32, y: i32) -> Option<Target> {
        if self.start().contains(x, y) {
            return Some(Target::Start);
        }
        if self.peek().contains(x, y) {
            return Some(Target::Peek);
        }
        self.buttons().into_iter().find(|(_, r)| r.contains(x, y)).map(|(slot, _)| Target::Slot(slot))
    }

    fn window(&self, key: u64) -> Option<&ShellWindow> {
        self.windows.iter().find(|w| w.key == key)
    }

    /// Takes the host's changes and the time.
    fn refresh(&mut self, cx: &mut Context) {
        let desktop = self.desktop.borrow();
        if desktop.windows != self.windows {
            self.order.retain(|k| desktop.windows.iter().any(|w| w.key == *k));
            for w in desktop.windows.iter().rev() {
                if !self.order.contains(&w.key) {
                    self.order.push(w.key);
                }
            }
            self.windows = desktop.windows.clone();
        }
        // The pinned apps that are installed, each in place of its windows,
        // then the other windows.
        let owner = |key: u64| {
            let window = self.windows.iter().find(|w| w.key == key)?;
            desktop.launcher(&window.app_id).filter(|l| desktop.pinned(&l.id)).map(|l| l.id.as_str())
        };
        let mut slots = vec![];
        for id in desktop.pinned.iter().filter(|id| desktop.apps.iter().any(|a| a.id == **id)) {
            let open = slots.len();
            slots.extend(self.order.iter().filter(|&&k| owner(k) == Some(id)).map(|&k| Slot::Window(k)));
            if slots.len() == open {
                slots.push(Slot::Pin(id.clone()));
            }
        }
        slots.extend(self.order.iter().filter(|&&k| owner(k).is_none()).map(|&k| Slot::Window(k)));
        self.slots = slots;
        if rtt_moved(self.rtt, desktop.rtt_ms) {
            self.rtt = desktop.rtt_ms;
            self.tray_dirty = true;
        }
        let (clock, next) = clock();
        if clock != self.clock {
            self.clock = clock;
            self.tray_dirty = true;
        }
        cx.wake_after = Some(next);
    }

    fn act(&self, action: ShellAction) {
        self.desktop.borrow_mut().actions.push(action);
    }

    /// Start and the buttons as they should look now.
    fn faces(&self) -> Vec<(Rect, Face)> {
        let desktop = self.desktop.borrow();
        let face = |target: Target, icon, window: Option<&ShellWindow>| Face {
            icon,
            label: window.map(ShellWindow::name),
            active: window.is_some_and(|w| w.focused && !w.minimized),
            responding: window.is_none_or(|w| w.responding),
            hover: self.hover.as_ref() == Some(&target),
            pressed: self.pressed.as_ref() == Some(&target),
        };
        let mut faces = vec![(self.start(), face(Target::Start, Icon::Mark, None))];
        for (slot, r) in self.buttons() {
            let (icon, window) = match &slot {
                Slot::Pin(id) => (desktop.apps.iter().find(|a| a.id == *id).map_or(Icon::App, |a| a.icon), None),
                Slot::Window(key) => match self.window(*key) {
                    Some(window) => (desktop.icon(&window.app_id), Some(window)),
                    None => continue,
                },
            };
            faces.push((r, face(Target::Slot(slot), icon, window)));
        }
        faces
    }

    fn paint_face(c: &mut Canvas, r: Rect, face: &Face) {
        let pill = Rect::new(r.x + 2, r.y + 4, r.w - 4, r.h - 8);
        let shade = match face {
            Face { pressed: true, .. } | Face { active: true, .. } => Some(DARK.press),
            Face { hover: true, .. } => Some(DARK.hover),
            _ => None,
        };
        if let Some((color, alpha)) = shade {
            c.tint(pill, CURVE + 1, color, alpha);
        }
        let ((cw, ch), y) = (cell(), r.y + (r.h - 24) / 2);
        let Some(label) = &face.label else {
            return c.icon(r.x + (r.w - 24) / 2, y, 24, face.icon, theme::LIGHT);
        };
        c.icon(r.x + 10, y, 24, face.icon, theme::LIGHT);
        let x = r.x + 42;
        let ink = if !face.responding { theme::SHELL_MUTED } else { theme::LIGHT };
        c.text(x, r.y + (r.h - ch) / 2, ink, &cut(label, ((r.x + r.w - 8 - x) / cw).max(0)));
        // Open windows are marked below, the active one wider.
        let (w, color) = if face.active { (28, theme::ACCENT) } else { (8, theme::SHELL_MUTED) };
        c.round(Rect::new(r.x + (r.w - w) / 2, r.y + r.h - 6, w, 3), 1, color);
    }

    fn paint_tray(&self, c: &mut Canvas) {
        let (r, (cw, ch)) = (self.tray(), cell());
        c.surface(r, DARK.ground);
        // The link: three bars in the round trip's colour, then milliseconds.
        let (color, text) = match self.rtt {
            None => (theme::SHELL_MUTED, "-".to_string()),
            Some(ms) => (rtt_color(ms), format!("{ms} ms")),
        };
        let base = r.y + (r.h + 12) / 2;
        for (i, bar) in [5, 8, 12].into_iter().enumerate() {
            c.fill(Rect::new(r.x + 12 + i as i32 * 5, base - bar, 3, bar), color);
        }
        c.text(r.x + 34, r.y + (r.h - ch) / 2, theme::SHELL_MUTED, fit(&text, 7).0);
        // The time over the date.
        let column = Rect::new(r.x + r.w - 11 * cw - 4, r.y + (r.h - 2 * ch) / 2, 11 * cw, ch);
        centred(c, column, theme::LIGHT, &self.clock[0]);
        centred(c, Rect::new(column.x, column.y + ch, column.w, ch), theme::SHELL_MUTED, &self.clock[1]);
    }
}

impl App for Taskbar {
    fn title(&self) -> String {
        "Taskbar".into()
    }

    fn glass(&self) -> Glass {
        Glass::Dark
    }

    fn event(&mut self, e: &Event, cx: &mut Context) {
        match *e {
            Event::Resize { width, height } => {
                self.size = (width, height);
                self.full = true;
                self.refresh(cx);
            }
            Event::Wake => self.refresh(cx),
            Event::Move { x, y } => self.hover = self.target(x, y),
            Event::Leave => self.hover = None,
            Event::Down { x, y, button: Button::Left, .. } => {
                self.pressed = self.target(x, y);
                match self.pressed {
                    Some(Target::Start) => self.act(ShellAction::StartMenu),
                    Some(Target::Peek) => self.act(ShellAction::ShowDesktop),
                    _ => {}
                }
            }
            Event::Up { x, y, button: Button::Left } => {
                let pressed = self.pressed.take();
                match pressed.filter(|p| self.target(x, y).as_ref() == Some(p)) {
                    Some(Target::Slot(Slot::Pin(id))) => self.act(ShellAction::Launch(id)),
                    Some(Target::Slot(Slot::Window(key))) => match self.window(key) {
                        // The focused window's button minimizes it.
                        Some(w) if w.focused && !w.minimized => self.act(ShellAction::Minimize(key)),
                        Some(_) => self.act(ShellAction::Activate(key)),
                        None => {}
                    },
                    _ => {}
                }
            }
            // The middle button opens another window of the app.
            Event::Down { x, y, button: Button::Middle, .. } => {
                let id = match self.target(x, y) {
                    Some(Target::Slot(Slot::Pin(id))) => Some(id),
                    Some(Target::Slot(Slot::Window(key))) => {
                        self.window(key).and_then(|w| self.desktop.borrow().launcher(&w.app_id).map(|l| l.id.clone()))
                    }
                    _ => None,
                };
                if let Some(id) = id {
                    self.act(ShellAction::Launch(id));
                }
            }
            Event::Down { x, y, button: Button::Right, .. } => {
                match self.buttons().into_iter().find(|(_, r)| r.contains(x, y)) {
                    Some((Slot::Window(window), r)) => self.act(ShellAction::WindowMenu { window, x: r.x }),
                    Some((Slot::Pin(app), r)) => self.act(ShellAction::AppMenu { app, x: r.x }),
                    None => {}
                }
            }
            _ => {}
        }
    }

    fn paint(&mut self, c: &mut Canvas) {
        if std::mem::take(&mut self.full) {
            let (w, h) = self.size;
            c.surface(Rect::new(0, 0, w, h), DARK.ground);
            // The show-desktop strip is set off by a faint line.
            c.fill(Rect::new(self.peek().x, 10, 1, h - 20), theme::SHELL_LIT);
            self.painted.clear();
            self.tray_dirty = true;
        }
        let faces = self.faces();
        for (r, _) in self.painted.iter().filter(|f| !faces.contains(f)) {
            c.surface(*r, DARK.ground);
        }
        for (r, face) in faces.iter().filter(|f| !self.painted.contains(f)) {
            Self::paint_face(c, *r, face);
        }
        self.painted = faces;
        if std::mem::take(&mut self.tray_dirty) {
            self.paint_tray(c);
        }
    }
}
