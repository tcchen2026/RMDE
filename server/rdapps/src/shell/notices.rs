// SPDX-License-Identifier: Apache-2.0
//! What the desktop says by itself: toasts, where a window will land, the
//! Alt+Tab list and the questions about the session.
use super::{Shared, ShellAction, ShellWindow};
use rdproto::scene::RADIUS;
use rdui::widgets::{cut, wrap, Dialog, DialogAction, CURVE, DARK};
use rdui::{cell, theme, width, App, Canvas, Context, Event, Glass, Icon, Rect};
use std::time::{Duration, Instant};

/// A notice for 5 s, with the level's sign at the left. A click closes it.
pub struct Toast {
    level: String,
    lines: Vec<String>,
    size: (i32, i32),
    painted: bool,
    /// When it closes; set once it is shown.
    pub(super) until: Option<Instant>,
}

/// A toast's widest line, in cells.
const TOAST: i32 = 44;

impl Toast {
    pub fn new(level: &str, text: &str) -> Self {
        let lines = wrap(text, TOAST);
        let (cw, ch) = cell();
        let cells = lines.iter().map(|l| width(l)).max().unwrap_or(0);
        let size = (cells * cw + 14 + 24 + 12 + 18, (lines.len() as i32 * ch).max(24) + 28);
        Self { level: level.into(), lines, size, painted: false, until: None }
    }

    /// The window the host opens.
    pub fn size(&self) -> (i32, i32) {
        self.size
    }
}

impl App for Toast {
    fn title(&self) -> String {
        "Notice".into()
    }

    fn glass(&self) -> Glass {
        Glass::Dark
    }

    fn event(&mut self, e: &Event, cx: &mut Context) {
        match e {
            Event::Resize { .. } | Event::Wake => {
                self.painted &= !matches!(e, Event::Resize { .. });
                let until = *self.until.get_or_insert_with(|| Instant::now() + Duration::from_secs(5));
                match until.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) {
                    Some(left) => cx.wake_after = Some(left),
                    None => cx.close = true,
                }
            }
            Event::Down { .. } => cx.close = true,
            _ => {}
        }
    }

    fn paint(&mut self, c: &mut Canvas) {
        if std::mem::replace(&mut self.painted, true) {
            return;
        }
        let ((w, h), ch) = (self.size, cell().1);
        c.surface(Rect::new(0, 0, w, h), DARK.ground);
        let (icon, color) = match self.level.as_str() {
            "error" => (Icon::Error, theme::DANGER),
            "warning" => (Icon::Warning, theme::WARNING),
            _ => (Icon::Info, theme::ACCENT),
        };
        c.icon(14, (h - 24) / 2, 24, icon, color);
        let top = (h - self.lines.len() as i32 * ch) / 2;
        for (i, line) in self.lines.iter().enumerate() {
            c.text(14 + 24 + 12, top + i as i32 * ch, theme::LIGHT, line);
        }
    }
}

/// Where a dragged window will land: a pane of the accent under the window.
/// One command, so it costs a few bytes whatever its size.
#[derive(Default)]
pub struct SnapPreview {
    painted: bool,
}

impl App for SnapPreview {
    fn title(&self) -> String {
        "Snap".into()
    }

    fn alpha(&self) -> bool {
        true
    }

    fn event(&mut self, e: &Event, _: &mut Context) {
        if let Event::Resize { .. } = e {
            self.painted = false;
        }
    }

    fn paint(&mut self, c: &mut Canvas) {
        if std::mem::replace(&mut self.painted, true) {
            return;
        }
        let (w, h) = c.size();
        c.tint(Rect::new(8, 8, w - 16, h - 16), RADIUS, theme::ACCENT, 104);
    }
}

/// Alt+Tab's list: every window, most recent first, with its icon and
/// title; the host's choice (`Desktop::switch`) is lit. The host steps it
/// while Alt is held, so it never takes the keyboard.
pub struct Switcher {
    desktop: Shared,
    size: (i32, i32),
    shown: Option<(Vec<ShellWindow>, usize, usize)>,
}

/// The switcher's width, a row's height, and the space around the rows.
const SWITCHER: i32 = 440;
const ROW: i32 = 40;
pub(super) const EDGE: i32 = 8;

impl Switcher {
    pub fn new(desktop: Shared) -> Self {
        Self { desktop, size: (0, 0), shown: None }
    }

    /// The window the host opens: a row per window, as many as `height`
    /// holds.
    pub fn size(windows: usize, height: i32) -> (i32, i32) {
        let rows = (windows as i32).clamp(1, ((height - 2 * EDGE) / ROW).max(1));
        (SWITCHER, rows * ROW + 2 * EDGE)
    }

    pub(super) fn row(i: usize) -> Rect {
        Rect::new(EDGE, EDGE + i as i32 * ROW, SWITCHER - 2 * EDGE, ROW)
    }

    fn paint_row(&self, c: &mut Canvas, r: Rect, window: &ShellWindow, lit: bool) {
        let (cw, ch) = cell();
        if lit {
            c.tint(r, CURVE + 1, DARK.press.0, DARK.press.1);
            c.round(Rect::new(r.x, r.y + 12, 3, r.h - 24), 1, theme::ACCENT);
        }
        c.icon(r.x + 12, r.y + (r.h - 24) / 2, 24, self.desktop.borrow().icon(&window.app_id), theme::LIGHT);
        let ink = if window.minimized { theme::SHELL_MUTED } else { theme::LIGHT };
        c.text(r.x + 48, r.y + (r.h - ch) / 2, ink, &cut(&window.name(), (r.w - 60) / cw));
    }
}

impl App for Switcher {
    fn title(&self) -> String {
        "Switch windows".into()
    }

    fn glass(&self) -> Glass {
        Glass::Dark
    }

    fn event(&mut self, e: &Event, _: &mut Context) {
        if let Event::Resize { width, height } = *e {
            self.size = (width, height);
            self.shown = None;
        }
    }

    fn paint(&mut self, c: &mut Canvas) {
        let desktop = self.desktop.borrow();
        let (windows, chosen) = (desktop.windows.clone(), desktop.switch.unwrap_or(0));
        drop(desktop);
        let (w, h) = self.size;
        // Rows scroll so the choice stays in view.
        let rows = ((h - 2 * EDGE) / ROW).max(1) as usize;
        let first = (chosen + 1).saturating_sub(rows);
        let state = (windows, chosen, first);
        if self.shown.as_ref() == Some(&state) {
            return;
        }
        // A step along the list repaints two rows.
        let old = self.shown.as_ref().filter(|(windows, _, top)| *windows == state.0 && *top == first).map(|s| s.1);
        if old.is_none() {
            c.surface(Rect::new(0, 0, w, h), DARK.ground);
        }
        for (i, window) in state.0.iter().enumerate().skip(first).take(rows) {
            let r = Self::row(i - first);
            if old.is_none() || old == Some(i) || i == chosen {
                if old.is_some() {
                    c.surface(r, DARK.ground);
                }
                self.paint_row(c, r, window, i == chosen);
            }
        }
        self.shown = Some(state);
    }
}

/// Confirm a session action without conflating disconnect and logoff.
pub struct Confirm {
    desktop: Shared,
    dialog: Dialog,
    title: &'static str,
    action: ShellAction,
}

/// A question's width, in cells.
const QUESTION: i32 = 54;

impl Confirm {
    pub fn new(desktop: Shared) -> Self {
        let text = "Logging off closes all applications and ends your desktop. Unsaved work will be lost.";
        let mut confirm = Self::prompt(desktop, "Log Off RMDE", text, "Log Off", ShellAction::LogOffConfirmed);
        confirm.dialog = confirm.dialog.with_danger();
        confirm
    }

    pub fn disconnect(desktop: Shared) -> Self {
        let text = "Your desktop and applications will keep running in the background. Reconnect to continue where you left off.";
        Self::prompt(desktop, "Disconnect from RMDE?", text, "Disconnect", ShellAction::DisconnectConfirmed)
    }

    fn prompt(desktop: Shared, title: &'static str, message: &str, button: &str, action: ShellAction) -> Self {
        let dialog = Dialog::new(title, message, None, &[button, "Cancel"]).as_window(QUESTION);
        Self { desktop, dialog, title, action }
    }

    /// The window the host opens: the dialog's own size.
    pub fn size(&self) -> (i32, i32) {
        (self.dialog.rect.w, self.dialog.rect.h)
    }
}

impl App for Confirm {
    fn title(&self) -> String {
        self.title.into()
    }

    fn event(&mut self, e: &Event, cx: &mut Context) {
        if let Event::Resize { width, height } = *e {
            return self.dialog.layout(Rect::new(0, 0, width, height));
        }
        match self.dialog.event(e, cx) {
            Some(DialogAction::Answer(0, _)) => {
                self.desktop.borrow_mut().actions.push(self.action.clone());
                cx.close = true;
            }
            Some(_) => cx.close = true,
            None if *e == Event::Close => cx.close = true,
            None => {}
        }
    }

    fn paint(&mut self, c: &mut Canvas) {
        self.dialog.paint(c);
    }
}
