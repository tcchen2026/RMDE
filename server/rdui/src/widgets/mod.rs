// SPDX-License-Identifier: Apache-2.0
//! Widgets. Each one owns its rectangle, repaints itself only when its
//! state changed (`dirty`), and turns events into a small action enum for
//! the app. Buttons light up under the pointer, for some 30 bytes each time;
//! rows don't, since a pointer crosses many of them on its way.
mod chooser;
mod dialog;
mod editor;
mod field;
mod list;
mod menu;
mod scrollbar;
mod toolbar;

pub use chooser::{file_kind, places, resolve, ChooserAction, FileChooser};
pub use dialog::{wrap, Dialog, DialogAction};
pub use editor::{Editor, EditorAction, Find};
pub use field::{Field, FieldAction};
pub use list::{Column, List, ListAction, Row, LARGE};
pub use menu::{Menu, MenuAction, MenuItem};
pub use scrollbar::{Scrollbar, SCROLLBAR};
pub use toolbar::Toolbar;

use crate::{cell, fit, theme, width, Button as MouseButton, Canvas, Color, Event, Icon, Rect};

/// The space between neighbours, in pixels.
pub const GAP: i32 = 8;
/// A row of a list or a menu.
pub const ROW: i32 = 28;
/// A button's or a field's height, and a row of them with its margins.
pub const CONTROL: i32 = 28;
pub const TOOLS: i32 = 38;
pub const STATUS: i32 = 26;
/// The corner radius of controls and lit rows, of cards, and of dialogs.
pub const CURVE: i32 = 5;
pub const CARD: i32 = 8;
pub const PANEL: i32 = 10;

/// The title bar's height.
pub fn title_height() -> i32 {
    32
}

/// The colours of a frame or a menu: on a light ground or on the shell's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    pub ground: Color,
    pub text: Color,
    pub muted: Color,
    pub faint: Color,
    pub line: Color,
    /// Laid over what the pointer is on, and over what it presses.
    pub hover: (Color, u8),
    pub press: (Color, u8),
    /// A text field's inside, its edge and its selected text.
    pub field: Color,
    pub edge: Color,
    pub select: Color,
}

pub const LIGHT: Look = Look {
    ground: theme::CHROME,
    text: theme::TEXT,
    muted: theme::MUTED,
    faint: theme::FAINT,
    line: theme::LINE,
    hover: (theme::TEXT, 20),
    press: (theme::TEXT, 40),
    field: theme::BACKGROUND,
    edge: theme::STRONG,
    select: theme::SELECTION,
};
/// Menus and content, on white.
pub const PAPER: Look = Look { ground: theme::BACKGROUND, ..LIGHT };
pub const DARK: Look = Look {
    ground: theme::SHELL,
    text: theme::LIGHT,
    muted: theme::SHELL_MUTED,
    faint: theme::SHELL_LIT,
    line: theme::SHELL_LIT,
    hover: (theme::LIGHT, 30),
    press: (theme::LIGHT, 52),
    field: theme::SHELL_FIELD,
    edge: theme::SHELL_LIT,
    select: theme::SHELL_SELECTION,
};

/// Text centred in `r`, cut to fit.
pub fn centred(c: &mut Canvas, r: Rect, color: Color, text: &str) {
    let (cw, ch) = cell();
    let (shown, cells) = fit(text, r.w / cw);
    c.text(r.x + (r.w - cells * cw) / 2, r.y + (r.h - ch) / 2, color, shown);
}

/// `text`, cut with "…" when it takes more than `cells`.
pub fn cut(text: &str, cells: i32) -> String {
    if width(text) <= cells {
        text.into()
    } else {
        format!("{}…", fit(text, cells - 1).0)
    }
}

/// A caption button's width.
pub const CAPTION: i32 = 44;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitleAction {
    Minimize,
    Maximize,
    Close,
    Move,
}

const TITLE_BUTTONS: [TitleAction; 3] = [TitleAction::Minimize, TitleAction::Maximize, TitleAction::Close];

/// The title bar: the app's icon and title at the left, and the caption
/// buttons at the right. The window's border and shadow are the viewer's.
pub struct TitleBar {
    pub rect: Rect,
    title: String,
    icon: Option<Icon>,
    look: Look,
    active: bool,
    maximized: bool,
    /// The caption button under the pointer.
    hover: Option<usize>,
    dirty: bool,
}

impl TitleBar {
    pub fn new(title: &str) -> Self {
        Self { rect: Rect::default(), title: title.into(), icon: None, look: LIGHT, active: true, maximized: false, hover: None, dirty: true }
    }

    /// The app's icon, before the title.
    pub fn with_icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn with_look(mut self, look: Look) -> Self {
        self.look = look;
        self
    }

    pub fn set_icon(&mut self, icon: Option<Icon>) {
        self.dirty |= self.icon != icon;
        self.icon = icon;
    }

    /// The window gained or lost the keyboard focus.
    pub fn set_active(&mut self, active: bool) {
        self.dirty |= self.active != active;
        self.active = active;
    }

    pub fn set_maximized(&mut self, maximized: bool) {
        self.dirty |= self.maximized != maximized;
        self.maximized = maximized;
    }

    pub fn set_title(&mut self, title: &str) {
        if self.title != title {
            self.title = title.into();
            self.dirty = true;
        }
    }

    /// Places the bar for a window of this size; returns the room for the
    /// app under it.
    pub fn layout(&mut self, width: i32, height: i32) -> Rect {
        self.rect = Rect::new(0, 0, width, title_height());
        self.dirty = true;
        Rect::new(0, self.rect.h, width, (height - self.rect.h).max(0))
    }

    /// Between the icon and the caption buttons: the title, or an app's tabs.
    pub fn room(&self) -> Rect {
        let left = if self.icon.is_some() { 12 + 16 + GAP } else { 12 };
        Rect::new(left, 0, (self.button(0).x - GAP - left).max(0), self.rect.h)
    }

    /// Minimize, maximize and close, side by side at the right.
    fn button(&self, i: usize) -> Rect {
        Rect::new(self.rect.w - (3 - i as i32) * CAPTION, 0, CAPTION, self.rect.h)
    }

    /// True when it painted, so what shares its row must too.
    pub fn paint(&mut self, c: &mut Canvas) -> bool {
        if !std::mem::take(&mut self.dirty) {
            return false;
        }
        let r = self.rect;
        let (cw, ch) = cell();
        c.surface(r, self.look.ground);
        if let Some(icon) = self.icon {
            c.icon(12, (r.h - 16) / 2, 16, icon, self.look.text);
        }
        let ink = if self.active { self.look.text } else { self.look.muted };
        let room = self.room();
        c.text(room.x, (r.h - ch) / 2, ink, &cut(&self.title, (room.w / cw).max(0)));
        for (i, action) in TITLE_BUTTONS.iter().enumerate() {
            let b = self.button(i);
            let hover = self.hover == Some(i);
            let close = *action == TitleAction::Close;
            if hover && close {
                c.fill(b, theme::DANGER);
            } else if hover {
                c.tint(b, 0, self.look.hover.0, self.look.hover.1);
            }
            let icon = match action {
                TitleAction::Minimize => Icon::Minimize,
                TitleAction::Maximize if self.maximized => Icon::Restore,
                TitleAction::Maximize => Icon::Maximize,
                _ => Icon::Close,
            };
            c.icon(b.x + (b.w - 16) / 2, b.y + (b.h - 16) / 2, 16, icon, if hover && close { theme::LIGHT } else { ink });
        }
        true
    }

    pub fn event(&mut self, e: &Event) -> Option<TitleAction> {
        let over = |x, y| (0..TITLE_BUTTONS.len()).find(|&i| self.button(i).contains(x, y));
        let hover = match *e {
            Event::Move { x, y } => over(x, y),
            Event::Leave => None,
            Event::Focus(active) => {
                self.set_active(active);
                return None;
            }
            Event::Maximized(on) => {
                self.set_maximized(on);
                return None;
            }
            Event::Down { x, y, button: MouseButton::Left, clicks, .. } if self.rect.contains(x, y) => {
                return Some(match over(x, y) {
                    Some(i) => TITLE_BUTTONS[i],
                    None if clicks == 2 => TitleAction::Maximize,
                    None => TitleAction::Move,
                });
            }
            _ => return None,
        };
        self.dirty |= hover != self.hover;
        self.hover = hover;
        None
    }
}

/// A push button. The default one is filled with the accent.
pub struct Button {
    pub rect: Rect,
    pub label: String,
    pub default: bool,
    /// For what can't be undone: filled with red.
    pub danger: bool,
    pub focused: bool,
    hover: bool,
    pressed: bool,
    dirty: bool,
}

impl Button {
    pub fn new(label: &str, default: bool) -> Self {
        Self { rect: Rect::default(), label: label.into(), default, danger: false, focused: false, hover: false, pressed: false, dirty: true }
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
        self.dirty |= self.focused != focused;
        self.focused = focused;
    }

    pub fn invalidate(&mut self) {
        self.dirty = true;
    }

    pub fn paint(&mut self, c: &mut Canvas) {
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        let r = self.rect;
        let filled = self.danger || self.default;
        let face = match (self.danger, self.default) {
            (true, _) => theme::DANGER,
            (_, true) => theme::ACCENT,
            _ => theme::PANEL,
        };
        c.fill(r, theme::BACKGROUND);
        match (filled, self.focused) {
            (true, true) => c.bordered(r, CURVE, 2, theme::TEXT, face),
            (true, false) => c.round(r, CURVE, face),
            (false, true) => c.bordered(r, CURVE, 2, theme::ACCENT, face),
            (false, false) => c.bordered(r, CURVE, 1, theme::STRONG, face),
        }
        if self.pressed || self.hover {
            let (color, alpha) = if self.pressed { LIGHT.press } else { LIGHT.hover };
            c.tint(r, CURVE, color, alpha);
        }
        centred(c, r, if filled { theme::LIGHT } else { theme::TEXT }, &self.label);
    }

    /// True when clicked, or activated from the keyboard while focused.
    pub fn event(&mut self, e: &Event) -> bool {
        match *e {
            Event::Move { x, y } => {
                let hover = self.rect.contains(x, y);
                self.dirty |= hover != self.hover;
                self.hover = hover;
                false
            }
            Event::Leave => {
                self.dirty |= std::mem::take(&mut self.hover);
                false
            }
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

/// A line along the bottom of a window: text at the left, facts at the
/// right, and a progress bar beside them.
pub struct StatusBar {
    pub rect: Rect,
    text: String,
    right: String,
    /// From 0 to 1.
    progress: Option<f64>,
    dirty: bool,
}

impl StatusBar {
    pub fn new() -> Self {
        Self { rect: Rect::default(), text: String::new(), right: String::new(), progress: None, dirty: true }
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

    pub fn set_right(&mut self, text: &str) {
        if self.right != text {
            self.right = text.into();
            self.dirty = true;
        }
    }

    /// Shows or hides the progress bar. Repaints only when its fill moves
    /// by a pixel, so a fast job doesn't flood the link.
    pub fn set_progress(&mut self, progress: Option<f64>) {
        let progress = progress.map(|p| p.clamp(0.0, 1.0));
        let filled = |p: Option<f64>| p.map(|p| (f64::from(self.bar().w) * p) as i32);
        self.dirty |= filled(progress) != filled(self.progress);
        self.progress = progress;
    }

    /// Up to 24 cells, a quarter of the bar at most, before the facts.
    fn bar(&self) -> Rect {
        let w = (24 * cell().0).min(self.rect.w / 4);
        let right = self.rect.x + self.rect.w - 12 - width(&self.right) * cell().0;
        Rect::new(right - GAP - w, self.rect.y + (self.rect.h - 6) / 2, w, 6)
    }

    pub fn paint(&mut self, c: &mut Canvas) {
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        let (r, (cw, ch)) = (self.rect, cell());
        c.surface(r, LIGHT.ground);
        let y = r.y + (r.h - ch) / 2;
        let mut end = r.x + r.w - 12 - width(&self.right) * cw;
        c.text(end, y, theme::MUTED, &self.right);
        if let Some(progress) = self.progress {
            let bar = self.bar();
            end = bar.x;
            c.tint(bar, 3, theme::TEXT, 40);
            let filled = (f64::from(bar.w) * progress) as i32;
            if filled > 0 {
                c.round(Rect::new(bar.x, bar.y, filled.max(6), bar.h), 3, theme::ACCENT);
            }
        }
        c.text(r.x + 12, y, theme::MUTED, &cut(&self.text, ((end - r.x - 12) / cw - 2).max(0)));
    }
}

impl Default for StatusBar {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caption_buttons_light_up_and_let_go_when_the_pointer_leaves() {
        let mut bar = TitleBar::new("Title").with_icon(Icon::Folder);
        assert_eq!(bar.layout(400, 300), Rect::new(0, 32, 400, 268));
        let mut c = Canvas::new(400, 300);
        bar.paint(&mut c);
        let idle = c.raw().to_vec();
        let down = |x, clicks| Event::Down { x, y: 0, button: MouseButton::Left, clicks, mods: Default::default() };
        assert_eq!(bar.event(&Event::Move { x: 399, y: 0 }), None);
        bar.paint(&mut c);
        assert!(c.raw() != idle);
        bar.event(&Event::Leave);
        bar.paint(&mut c);
        assert!(c.raw() == idle);
        // The top right corner closes, even at the screen's edge.
        assert_eq!(bar.event(&down(399, 1)), Some(TitleAction::Close));
        assert_eq!(bar.event(&down(399 - CAPTION, 1)), Some(TitleAction::Maximize));
        assert_eq!(bar.event(&down(100, 1)), Some(TitleAction::Move));
        assert_eq!(bar.event(&down(100, 2)), Some(TitleAction::Maximize));
        bar.event(&Event::Maximized(true));
        bar.paint(&mut c);
        assert!(c.raw() != idle);
    }

    #[test]
    fn long_text_is_cut_with_an_ellipsis() {
        assert_eq!(cut("中文文件", 8), "中文文件");
        assert_eq!(cut("中文文件", 7), "中文文…");
        assert_eq!(cut("abc", 1), "…");
    }
}
