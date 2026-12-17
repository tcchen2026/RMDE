// SPDX-License-Identifier: Apache-2.0
//! Widgets. Each one owns its rectangle, repaints itself only when its
//! state changed (`dirty`), and turns events into a small action enum for
//! the app. Hover shows only where Windows makes it matter, on the caption
//! buttons: anything more would cost bytes for nothing remote.
mod chooser;
mod dialog;
mod editor;
mod field;
pub mod icon;
mod list;
mod menu;

pub use chooser::{resolve, ChooserAction, FileChooser};
pub use dialog::{wrap, Dialog, DialogAction};
pub use editor::{Editor, EditorAction};
pub use field::{Field, FieldAction};
pub use icon::Icon;
pub use list::{Column, List, ListAction};
pub use menu::{Menu, MenuAction};

use crate::{cell, fit, theme, width, Button as MouseButton, Canvas, Color, Event, Rect};

/// Padding around text, in pixels.
pub const PAD: i32 = 4;

/// The height of a bar, a row or a button: one cell of text with room
/// around it (27 px with RMDE Mono's 17 px cell).
pub fn bar_height() -> i32 {
    cell().1 + 10
}

/// The title bar's height: 30 px, as Windows 10's.
pub fn title_height() -> i32 {
    rdproto::scene::TITLE_HEIGHT
}

/// A thin border drawn with four fills.
pub fn frame(c: &mut Canvas, r: Rect, thickness: i32, color: Color) {
    let t = thickness;
    c.fill(Rect::new(r.x, r.y, r.w, t), color);
    c.fill(Rect::new(r.x, r.y + r.h - t, r.w, t), color);
    c.fill(Rect::new(r.x, r.y + t, t, r.h - 2 * t), color);
    c.fill(Rect::new(r.x + r.w - t, r.y + t, t, r.h - 2 * t), color);
}

/// A dialog's frame, as a window's: a white body in the accent's
/// one-pixel border, with the heading at the top left.
pub fn window(c: &mut Canvas, r: Rect, heading: &str) {
    let (cw, ch) = cell();
    c.fill(r, theme::BACKGROUND);
    frame(c, r, BORDER, theme::ACCENT);
    let strip = Rect::new(r.x + 3 * PAD, r.y + BORDER, r.w - 6 * PAD, title_height());
    c.text(strip.x, strip.y + (strip.h - ch) / 2, theme::TEXT, fit(heading, strip.w / cw).0);
}

/// Text centred in `r`, cut to fit.
pub fn centred(c: &mut Canvas, r: Rect, color: Color, text: &str) {
    let (cw, ch) = cell();
    let (shown, cells) = fit(text, r.w / cw);
    c.text(r.x + (r.w - cells * cw) / 2, r.y + (r.h - ch) / 2, color, shown);
}

/// The window frame's visible border. Resizing takes a wider band, mostly
/// outside it, as on Windows.
pub const BORDER: i32 = 1;

/// A caption button's width, as Windows 10's.
pub const CAPTION: i32 = 46;

/// A rectangular frame with a frosted title bar. The viewer draws the
/// backdrop under the caption, keeping the foreground sharp. It has
/// the app's icon and title at the left, wide flat caption buttons with
/// thin glyphs at the right, and a one-pixel border in the accent while
/// the window is active, grey otherwise. The close button turns red under
/// the pointer, the others grey.
pub struct TitleBar {
    pub rect: Rect,
    size: (i32, i32),
    title: String,
    icon: Option<Icon>,
    active: bool,
    /// The caption button under the pointer.
    hover: Option<usize>,
    dirty: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitleAction {
    Minimize,
    Maximize,
    Close,
    Move,
}

const TITLE_BUTTONS: [TitleAction; 3] = [TitleAction::Minimize, TitleAction::Maximize, TitleAction::Close];

impl TitleBar {
    pub fn new(title: &str) -> Self {
        Self { rect: Rect::default(), size: (0, 0), title: title.into(), icon: None, active: true, hover: None, dirty: true }
    }

    /// The app's icon, before the title.
    pub fn with_icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// The window gained or lost the keyboard focus.
    pub fn set_active(&mut self, active: bool) {
        if self.active != active {
            self.active = active;
            self.dirty = true;
        }
    }

    /// Places the frame for a window of this size; returns the room for
    /// the app inside it, under the title.
    pub fn layout(&mut self, width: i32, height: i32) -> Rect {
        self.size = (width, height);
        self.rect = Rect::new(BORDER, BORDER, width - 2 * BORDER, title_height());
        self.dirty = true;
        let top = BORDER + title_height();
        Rect::new(BORDER, top, width - 2 * BORDER, height - top - BORDER)
    }

    pub fn set_title(&mut self, title: &str) {
        if self.title != title {
            self.title = title.into();
            self.dirty = true;
        }
    }

    /// Minimize, maximize and close, side by side at the right.
    fn button(&self, i: usize) -> Rect {
        let right = self.rect.x + self.rect.w;
        Rect::new(right - (3 - i as i32) * CAPTION, self.rect.y, CAPTION, self.rect.h)
    }

    pub fn paint(&mut self, c: &mut Canvas) {
        if !std::mem::take(&mut self.dirty) && c.title_bar {
            return;
        }
        let (w, h) = self.size;
        let (cw, ch) = cell();
        frame(c, Rect::new(0, 0, w, h), BORDER, if self.active { theme::ACCENT } else { theme::STRONG });
        let r = self.rect;
        c.title_bar = true;
        c.fill(r, if c.glass { rdproto::scene::TITLE_FILL } else { theme::BACKGROUND });
        let mut x = r.x + 2 * PAD;
        if let Some(icon) = self.icon {
            icon.paint(c, x, r.y + (r.h - 16) / 2, 16);
            x += 16 + 2 * PAD;
        }
        let ink = if self.active { theme::TEXT } else if c.glass { theme::SHELL_LIT } else { theme::MUTED };
        let room = (self.button(0).x - x - PAD) / cw;
        c.text(x, r.y + (r.h - ch) / 2, ink, fit(&self.title, room.max(0)).0);
        for (i, action) in TITLE_BUTTONS.iter().enumerate() {
            let b = self.button(i);
            let hover = self.hover == Some(i);
            let close = *action == TitleAction::Close;
            if hover {
                c.fill(b, if close { theme::DANGER } else { theme::LINE });
            }
            let ink = if hover && close { theme::LIGHT } else if self.active { theme::TEXT }
                else if c.glass { theme::SHELL_LIT } else { theme::STRONG };
            // Thin glyphs, 10 px: a bar, a box, a cross.
            let (gx, gy) = (b.x + (b.w - 10) / 2, b.y + (b.h - 10) / 2);
            match action {
                TitleAction::Minimize => c.fill(Rect::new(gx, gy + 5, 10, 1), ink),
                TitleAction::Maximize => frame(c, Rect::new(gx, gy, 10, 10), 1, ink),
                _ => {
                    for d in 0..10 {
                        c.fill(Rect::new(gx + d, gy + d, 1, 1), ink);
                        c.fill(Rect::new(gx + 9 - d, gy + d, 1, 1), ink);
                    }
                }
            }
        }
    }

    /// The compositor handles resize edges first. On a maximized window
    /// the painted border belongs to the caption, even at the screen corner.
    fn caption(&self) -> Rect {
        Rect::new(0, 0, self.size.0, self.rect.y + self.rect.h)
    }

    fn button_at(&self, x: i32, y: i32) -> Option<usize> {
        if !self.caption().contains(x, y) { return None; }
        let x = x.min(self.rect.x + self.rect.w - 1);
        (0..TITLE_BUTTONS.len()).find(|&i| self.button(i).contains(x, self.rect.y))
    }

    pub fn event(&mut self, e: &Event) -> Option<TitleAction> {
        match *e {
            Event::Move { x, y } => {
                let hover = self.button_at(x, y);
                if hover != self.hover {
                    self.hover = hover;
                    self.dirty = true;
                }
                None
            }
            Event::Down { x, y, button: MouseButton::Left, clicks } if self.caption().contains(x, y) => {
                Some(match self.button_at(x, y) {
                    Some(i) => TITLE_BUTTONS[i],
                    None if clicks == 2 => TitleAction::Maximize,
                    None => TitleAction::Move,
                })
            }
            _ => None,
        }
    }
}

/// A flat push button: a pale face in a grey line; the default one has an
/// accent line, the focused one a thicker one, and a pressed one fills
/// with the selection colour.
pub struct Button {
    pub rect: Rect,
    pub label: String,
    pub default: bool,
    pub focused: bool,
    pressed: bool,
    dirty: bool,
}

impl Button {
    pub fn new(label: &str, default: bool) -> Self {
        Self { rect: Rect::default(), label: label.into(), default, focused: false, pressed: false, dirty: true }
    }

    /// The width that fits the label, with two cells of margin each side.
    pub fn natural_width(&self) -> i32 {
        (width(&self.label) + 4) * cell().0
    }

    pub fn place(&mut self, r: Rect) {
        self.rect = r;
        self.dirty = true;
    }

    pub fn set_focused(&mut self, focused: bool) {
        if self.focused != focused {
            self.focused = focused;
            self.dirty = true;
        }
    }

    pub fn invalidate(&mut self) {
        self.dirty = true;
    }

    pub fn paint(&mut self, c: &mut Canvas) {
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        let r = self.rect;
        c.fill(r, if self.pressed { theme::SELECTION } else { theme::PANEL });
        let line = if self.default || self.focused || self.pressed { theme::ACCENT } else { theme::STRONG };
        frame(c, r, if self.focused { 2 } else { 1 }, line);
        centred(c, r, theme::TEXT, &self.label);
    }

    /// True when clicked, or activated from the keyboard while focused.
    pub fn event(&mut self, e: &Event) -> bool {
        match *e {
            Event::Down { x, y, button: MouseButton::Left, .. } if self.rect.contains(x, y) => {
                self.pressed = true;
                self.dirty = true;
                false
            }
            Event::Up { x, y, button: MouseButton::Left } if self.pressed => {
                self.pressed = false;
                self.dirty = true;
                self.rect.contains(x, y)
            }
            Event::Key { key: crate::Key::Enter | crate::Key::Char(' '), .. } => self.focused,
            _ => false,
        }
    }
}

/// A one-line bar of text, for status or a path.
pub struct StatusBar {
    pub rect: Rect,
    text: String,
    /// A progress bar at the right, from 0 to 1.
    progress: Option<f64>,
    dirty: bool,
}

impl StatusBar {
    pub fn new() -> Self {
        Self { rect: Rect::default(), text: String::new(), progress: None, dirty: true }
    }

    pub fn place(&mut self, r: Rect) {
        self.rect = r;
        self.dirty = true;
    }

    pub fn set(&mut self, text: &str) {
        if self.text != text {
            self.text = text.into();
            self.dirty = true;
        }
    }

    /// Shows or hides the progress bar. Repaints only when its fill moves
    /// by a pixel, so a fast job doesn't flood the link.
    pub fn set_progress(&mut self, progress: Option<f64>) {
        let progress = progress.map(|p| p.clamp(0.0, 1.0));
        let filled = |p: Option<f64>| p.map(|p| self.bar().map_or(0, |b| (f64::from(b.w - 4) * p) as i32));
        if filled(progress) != filled(self.progress) {
            self.dirty = true;
        }
        self.progress = progress;
    }

    /// Up to 24 cells, a third of the bar at most.
    fn bar(&self) -> Option<Rect> {
        self.progress?;
        let w = (24 * cell().0).min(self.rect.w / 3);
        Some(Rect::new(self.rect.x + self.rect.w - 2 * PAD - w, self.rect.y + PAD, w, self.rect.h - 2 * PAD))
    }

    pub fn paint(&mut self, c: &mut Canvas) {
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        c.fill(self.rect, theme::BACKGROUND);
        c.fill(Rect::new(self.rect.x, self.rect.y, self.rect.w, 1), theme::LINE);
        let mut room = self.rect.w - 4 * PAD;
        if let (Some(bar), Some(p)) = (self.bar(), self.progress) {
            room = bar.x - self.rect.x - 4 * PAD;
            c.fill(bar, theme::PANEL);
            frame(c, bar, 1, theme::STRONG);
            let filled = (f64::from(bar.w - 4) * p) as i32;
            c.fill(Rect::new(bar.x + 2, bar.y + 2, filled, bar.h - 4), theme::ACCENT);
        }
        let (cw, ch) = cell();
        c.text(self.rect.x + 3 * PAD, self.rect.y + (self.rect.h - ch) / 2, theme::MUTED, fit(&self.text, room / cw).0);
    }
}

impl Default for StatusBar {
    fn default() -> Self {
        Self::new()
    }
}

/// A row of flat text buttons, for the app's commands.
pub struct Toolbar {
    pub rect: Rect,
    items: Vec<String>,
    pressed: Option<usize>,
    dirty: bool,
    glass: bool,
}

impl Toolbar {
    pub fn new(items: &[&str]) -> Self {
        Self { rect: Rect::default(), items: items.iter().map(|s| s.to_string()).collect(), pressed: None, dirty: true, glass: false }
    }

    pub fn place(&mut self, r: Rect) {
        self.rect = r;
        self.dirty = true;
    }

    fn item(&self, i: usize) -> Rect {
        let cw = cell().0;
        let x = self.items[..i].iter().map(|s| (width(s) + 4) * cw).sum::<i32>();
        Rect::new(self.rect.x + x, self.rect.y, (width(&self.items[i]) + 4) * cw, self.rect.h)
    }

    pub fn paint(&mut self, c: &mut Canvas) {
        let glass = c.glass && self.rect.y == BORDER + title_height()
            && self.rect.h == rdproto::scene::TOOLBAR_HEIGHT;
        if !std::mem::take(&mut self.dirty) && self.glass == glass {
            return;
        }
        self.glass = glass;
        if glass {
            c.material = rdproto::scene::Glass::Toolbar;
        }
        c.fill(self.rect, if glass { rdproto::scene::TITLE_FILL } else { theme::BACKGROUND });
        let bottom = self.rect.y + self.rect.h;
        c.fill(Rect::new(self.rect.x, bottom - 1, self.rect.w, 1), theme::LINE);
        for i in 0..self.items.len() {
            let r = self.item(i);
            if self.pressed == Some(i) {
                let r = Rect::new(r.x, r.y + 1, r.w, r.h - 3);
                c.fill(r, theme::SELECTION);
                frame(c, r, 1, theme::ACCENT);
            }
            centred(c, r, theme::TEXT, &self.items[i]);
        }
    }

    /// The index of a clicked item.
    pub fn event(&mut self, e: &Event) -> Option<usize> {
        match *e {
            Event::Down { x, y, button: MouseButton::Left, .. } if self.rect.contains(x, y) => {
                self.pressed = (0..self.items.len()).find(|&i| self.item(i).contains(x, y));
                self.dirty = true;
                None
            }
            Event::Up { x, y, button: MouseButton::Left } => {
                let pressed = self.pressed.take()?;
                self.dirty = true;
                self.item(pressed).contains(x, y).then_some(pressed)
            }
            _ => None,
        }
    }
}

/// A vertical scroll bar's thumb for `first` of `total` rows, `visible` at
/// a time, drawn into `track`.
pub fn scrollbar(c: &mut Canvas, track: Rect, first: usize, visible: usize, total: usize) {
    c.fill(track, theme::BACKGROUND);
    if total <= visible || track.h <= 0 {
        return;
    }
    let h = ((track.h as usize * visible / total) as i32).max(cell().1 / 2);
    let y = track.y + ((track.h - h) as usize * first / (total - visible)) as i32;
    // A flat grey thumb, as Windows 10's.
    c.fill(Rect::new(track.x + 2, y, track.w - 4, h), rdproto::color::rgb(198, 199, 198));
}

/// The width of a scroll bar's track.
pub const SCROLLBAR: i32 = 8;
