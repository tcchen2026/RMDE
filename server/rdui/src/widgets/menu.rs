// SPDX-License-Identifier: Apache-2.0
//! A context menu: a column of commands over the window, for a right click
//! or Shift+F10. Up and Down move, Enter or a click chooses, Escape or a
//! click elsewhere closes it. The app paints it last and sends it events
//! first, and repaints what it covered once it closes.
use super::{bar_height, PAD};
use crate::{cell, fit, theme, width, Canvas, Event, Key, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuAction {
    Chosen(usize),
    Dismiss,
}

struct Item {
    label: String,
    shortcut: String,
}

pub struct Menu {
    pub rect: Rect,
    items: Vec<Item>,
    hover: Option<usize>,
    painted: Option<usize>,
    dirty: bool,
    dark: bool,
}

/// A separator's height.
const RULE: i32 = 2 * PAD + 1;

impl Menu {
    /// `items` are (label, shortcut); a label "-" is a separator.
    pub fn new(items: &[(&str, &str)]) -> Self {
        let items = items.iter().map(|(l, s)| Item { label: l.to_string(), shortcut: s.to_string() }).collect();
        Self { rect: Rect::default(), items, hover: None, painted: None, dirty: true, dark: false }
    }

    /// The shell's colours: charcoal, as Windows 10's dark menus.
    pub fn set_dark(&mut self) {
        self.dark = true;
        self.dirty = true;
    }

    fn separator(&self, i: usize) -> bool {
        self.items[i].label == "-"
    }

    fn height(&self, i: usize) -> i32 {
        if self.separator(i) {
            RULE
        } else {
            bar_height()
        }
    }

    /// Opens with its corner at (x, y), moved to stay inside `window`.
    pub fn open_at(&mut self, x: i32, y: i32, window: Rect) {
        let cw = cell().0;
        let cells = self.items.iter().map(|i| width(&i.label) + if i.shortcut.is_empty() { 0 } else { 4 + width(&i.shortcut) }).max().unwrap_or(0);
        // Three cells before a label and two after it, inside the border.
        let w = ((cells + 5) * cw + 2).max(16 * cw).min(window.w);
        let h = ((0..self.items.len()).map(|i| self.height(i)).sum::<i32>() + 2 * PAD).min(window.h);
        let x = x.min(window.x + window.w - w).max(window.x);
        let y = y.min(window.y + window.h - h).max(window.y);
        self.rect = Rect::new(x, y, w, h);
        self.hover = None;
        self.dirty = true;
    }

    fn row_rect(&self, i: usize) -> Rect {
        let y = self.rect.y + PAD + (0..i).map(|j| self.height(j)).sum::<i32>();
        Rect::new(self.rect.x + 1, y, self.rect.w - 2, self.height(i))
    }

    fn row_at(&self, x: i32, y: i32) -> Option<usize> {
        (0..self.items.len()).find(|&i| !self.separator(i) && self.row_rect(i).contains(x, y) && self.rect.contains(x, y))
    }

    /// The next item from `hover` in `step`'s direction, past separators.
    fn step(&self, step: isize) -> Option<usize> {
        let n = self.items.len() as isize;
        let start = self.hover.map_or(if step > 0 { -1 } else { n }, |h| h as isize);
        (1..=n).map(|k| (start + k * step).rem_euclid(n) as usize).find(|&i| !self.separator(i))
    }

    pub fn event(&mut self, e: &Event) -> Option<MenuAction> {
        match *e {
            Event::Key { key: Key::Escape, .. } => Some(MenuAction::Dismiss),
            Event::Key { key: Key::Up, .. } => {
                self.hover = self.step(-1);
                None
            }
            Event::Key { key: Key::Down, .. } => {
                self.hover = self.step(1);
                None
            }
            Event::Key { key: Key::Enter, .. } => self.hover.map(MenuAction::Chosen),
            Event::Move { x, y } => {
                self.hover = self.row_at(x, y);
                None
            }
            Event::Down { x, y, .. } if !self.rect.contains(x, y) => Some(MenuAction::Dismiss),
            Event::Down { x, y, .. } => self.row_at(x, y).map(MenuAction::Chosen),
            _ => None,
        }
    }

    pub fn paint(&mut self, c: &mut Canvas) {
        let full = std::mem::take(&mut self.dirty);
        // Background, line, text, shortcut, and the lit row.
        let [ground, line, ink, muted, lit_row] = if self.dark {
            [theme::SHELL, theme::SHELL_LIT, theme::LIGHT, theme::SHELL_MUTED, theme::SHELL_LIT]
        } else {
            [theme::BACKGROUND, theme::LINE, theme::TEXT, theme::MUTED, theme::SELECTION]
        };
        if full {
            c.fill(self.rect, ground);
            super::frame(c, self.rect, 1, line);
        }
        for i in 0..self.items.len() {
            let lit = self.hover == Some(i);
            if !full && !lit && self.painted != Some(i) {
                continue;
            }
            let r = self.row_rect(i);
            if self.separator(i) {
                c.fill(Rect::new(r.x + PAD, r.y + PAD, r.w - 2 * PAD, 1), line);
                continue;
            }
            c.fill(r, if lit { lit_row } else { ground });
            let (cw, ch) = cell();
            let y = r.y + (r.h - ch) / 2;
            let item = &self.items[i];
            c.text(r.x + 3 * cw, y, ink, fit(&item.label, r.w / cw - 5).0);
            if !item.shortcut.is_empty() {
                let sx = r.x + r.w - (width(&item.shortcut) + 2) * cw;
                c.text(sx, y, muted, &item.shortcut);
            }
        }
        self.painted = self.hover;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Button, Mods};

    #[test]
    fn keys_skip_separators_and_clicks_choose_or_dismiss() {
        let mut m = Menu::new(&[("Open", "Enter"), ("-", ""), ("Rename", "F2"), ("Delete", "Del")]);
        m.open_at(600, 380, Rect::new(0, 0, 640, 400));
        // Moved inside the window.
        assert!(m.rect.x + m.rect.w <= 640 && m.rect.y + m.rect.h <= 400);
        let mut c = Canvas::new(640, 400);
        m.paint(&mut c);
        let key = |key| Event::Key { key, mods: Mods::default(), text: None };
        m.event(&key(Key::Down));
        m.event(&key(Key::Down));
        assert_eq!(m.event(&key(Key::Enter)), Some(MenuAction::Chosen(2)));
        m.event(&key(Key::Up));
        m.event(&key(Key::Up));
        assert_eq!(m.hover, Some(3));
        m.paint(&mut c);
        let r = m.row_rect(0);
        assert_eq!(m.event(&Event::Move { x: r.x + 5, y: r.y + 5 }), None);
        assert_eq!(m.hover, Some(0));
        let separator = m.row_rect(1);
        let down = |x, y| Event::Down { x, y, button: Button::Left, clicks: 1 };
        assert_eq!(m.event(&down(separator.x + 5, separator.y + 2)), None);
        assert_eq!(m.event(&down(r.x + 5, r.y + 5)), Some(MenuAction::Chosen(0)));
        assert_eq!(m.event(&down(0, 0)), Some(MenuAction::Dismiss));
        assert_eq!(m.event(&key(Key::Escape)), Some(MenuAction::Dismiss));
    }
}
