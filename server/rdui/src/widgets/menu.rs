// SPDX-License-Identifier: Apache-2.0
//! A menu: a column of commands. Up and Down move, Enter or a click
//! chooses, Escape or a click elsewhere closes it. The host opens an app's
//! menus in windows of their own (`Context::menu`).
use super::{cut, Look, CURVE, DARK, PAPER, ROW};
use crate::{cell, width, Canvas, Event, Icon, Key, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuAction {
    Chosen(usize),
    Dismiss,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MenuItem {
    /// Empty for a separator.
    pub label: String,
    /// Its keys, at the right.
    pub keys: String,
    pub icon: Option<Icon>,
    /// A setting that is on.
    pub on: bool,
    pub disabled: bool,
}

impl MenuItem {
    pub fn new(label: &str) -> Self {
        Self { label: label.into(), ..Self::default() }
    }
    pub fn separator() -> Self {
        Self::default()
    }
    pub fn keys(mut self, keys: &str) -> Self {
        self.keys = keys.into();
        self
    }
    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }
    pub fn on(mut self, on: bool) -> Self {
        self.on = on;
        self
    }
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.disabled = !enabled;
        self
    }
    fn usable(&self) -> bool {
        !self.label.is_empty() && !self.disabled
    }
}

pub struct Menu {
    pub rect: Rect,
    items: Vec<MenuItem>,
    look: Look,
    /// The first item shown, when they don't all fit.
    first: usize,
    hover: Option<usize>,
    painted: Option<usize>,
    dirty: bool,
}

/// A separator's height, and the space above and below the items.
const RULE: i32 = 9;
const EDGE: i32 = 5;

impl Menu {
    pub fn new(items: Vec<MenuItem>) -> Self {
        Self { rect: Rect::default(), items, look: PAPER, first: 0, hover: None, painted: None, dirty: true }
    }

    /// The shell's colours.
    pub fn set_dark(&mut self) {
        self.look = DARK;
        self.dirty = true;
    }

    fn height(&self, i: usize) -> i32 {
        if self.items[i].label.is_empty() { RULE } else { ROW }
    }

    /// Icons and ticks share a column, if any item has one.
    fn indent(&self) -> i32 {
        if self.items.iter().any(|i| i.icon.is_some() || i.on) { 38 } else { 14 }
    }

    /// The size that shows every item.
    pub fn natural_size(&self) -> (i32, i32) {
        let cw = cell().0;
        let cells = self.items.iter().map(|i| width(&i.label) + if i.keys.is_empty() { 0 } else { 4 + width(&i.keys) }).max().unwrap_or(0);
        let h = (0..self.items.len()).map(|i| self.height(i)).sum::<i32>();
        ((cells * cw + self.indent() + 18).max(150), h + 2 * EDGE)
    }

    pub fn place(&mut self, r: Rect) {
        self.rect = r;
        self.dirty = true;
    }

    /// Opens with its corner at (x, y), moved to stay inside `window`.
    pub fn open_at(&mut self, x: i32, y: i32, window: Rect) {
        let (w, h) = self.natural_size();
        let (w, h) = (w.min(window.w), h.min(window.h));
        let x = x.min(window.x + window.w - w).max(window.x);
        let y = y.min(window.y + window.h - h).max(window.y);
        self.hover = None;
        self.first = 0;
        self.place(Rect::new(x, y, w, h));
    }

    /// The items in view, with their rows.
    fn rows(&self) -> Vec<(usize, Rect)> {
        let bottom = self.rect.y + self.rect.h - EDGE;
        let mut y = self.rect.y + EDGE;
        (self.first..self.items.len()).map_while(|i| {
            let r = Rect::new(self.rect.x, y, self.rect.w, self.height(i));
            y += r.h;
            (y <= bottom).then_some((i, r))
        }).collect()
    }

    fn row_at(&self, x: i32, y: i32) -> Option<usize> {
        self.rows().into_iter().find(|(_, r)| r.contains(x, y)).map(|(i, _)| i).filter(|&i| self.items[i].usable())
    }

    /// Lights the next usable item in `step`'s direction, in view.
    fn step(&mut self, step: isize) {
        let n = self.items.len() as isize;
        let start = self.hover.map_or(if step > 0 { -1 } else { n }, |h| h as isize);
        let to = (1..=n).map(|k| (start + k * step).rem_euclid(n) as usize).find(|&i| self.items[i].usable());
        self.hover = to;
        while let Some(to) = to {
            let rows = self.rows();
            if to < self.first {
                self.first = to;
            } else if rows.last().is_some_and(|&(last, _)| to > last) && self.first < to {
                self.first += 1;
            } else {
                break;
            }
            self.dirty = true;
        }
    }

    pub fn event(&mut self, e: &Event) -> Option<MenuAction> {
        match *e {
            Event::Key { key: Key::Escape, .. } => return Some(MenuAction::Dismiss),
            Event::Key { key: Key::Up, .. } => self.step(-1),
            Event::Key { key: Key::Down, .. } => self.step(1),
            Event::Key { key: Key::Enter, .. } => return self.hover.map(MenuAction::Chosen),
            Event::Move { x, y } => self.hover = self.row_at(x, y),
            Event::Leave => self.hover = None,
            Event::Wheel { lines, .. } => {
                let fits = self.rows().last().is_none_or(|&(last, _)| last + 1 == self.items.len());
                if lines < 0 && self.first > 0 {
                    self.first -= 1;
                } else if lines > 0 && !fits {
                    self.first += 1;
                } else {
                    return None;
                }
                self.hover = None;
                self.dirty = true;
            }
            Event::Down { x, y, .. } if !self.rect.contains(x, y) => return Some(MenuAction::Dismiss),
            Event::Down { x, y, .. } => return self.row_at(x, y).map(MenuAction::Chosen),
            _ => {}
        }
        None
    }

    pub fn paint(&mut self, c: &mut Canvas) {
        let full = std::mem::take(&mut self.dirty);
        let (look, (cw, ch)) = (self.look, cell());
        if full {
            c.surface(self.rect, look.ground);
        }
        for (i, r) in self.rows() {
            let lit = self.hover == Some(i);
            if !full && !lit && self.painted != Some(i) {
                continue;
            }
            let item = &self.items[i];
            if item.label.is_empty() {
                c.fill(Rect::new(r.x + 12, r.y + RULE / 2, r.w - 24, 1), look.line);
                continue;
            }
            if !full {
                c.surface(r, look.ground);
            }
            if lit {
                c.tint(Rect::new(r.x + EDGE, r.y, r.w - 2 * EDGE, r.h), CURVE, look.hover.0, look.hover.1);
            }
            let (ink, muted) = if item.disabled { (look.faint, look.faint) } else { (look.text, look.muted) };
            let icon = if item.on { Some(Icon::Check) } else { item.icon };
            if let Some(icon) = icon {
                c.icon(r.x + 14, r.y + (r.h - 16) / 2, 16, icon, ink);
            }
            let y = r.y + (r.h - ch) / 2;
            let keys = r.x + r.w - 16 - width(&item.keys) * cw;
            let x = r.x + self.indent();
            c.text(x, y, ink, &cut(&item.label, ((keys - x) / cw).max(0)));
            c.text(keys, y, muted, &item.keys);
        }
        self.painted = self.hover;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Button, Mods};

    fn key(key: Key) -> Event {
        Event::Key { key, mods: Mods::default(), text: None }
    }

    #[test]
    fn keys_skip_separators_and_disabled_items_and_clicks_choose_or_dismiss() {
        let mut m = Menu::new(vec![
            MenuItem::new("Open").keys("Enter"), MenuItem::separator(), MenuItem::new("Paste").enabled(false),
            MenuItem::new("Rename").keys("F2").icon(Icon::Rename), MenuItem::new("Hidden files").on(true),
        ]);
        m.open_at(600, 380, Rect::new(0, 0, 640, 400));
        // Moved inside the window.
        assert!(m.rect.x + m.rect.w <= 640 && m.rect.y + m.rect.h <= 400);
        let mut c = Canvas::new(640, 400);
        m.paint(&mut c);
        m.event(&key(Key::Down));
        m.event(&key(Key::Down));
        assert_eq!(m.event(&key(Key::Enter)), Some(MenuAction::Chosen(3)));
        m.event(&key(Key::Up));
        m.event(&key(Key::Up));
        assert_eq!(m.hover, Some(4));
        m.paint(&mut c);
        let rows = m.rows();
        let down = |r: Rect| Event::Down { x: r.x + 5, y: r.y + 2, button: Button::Left, clicks: 1, mods: Mods::default() };
        assert_eq!(m.event(&Event::Move { x: rows[0].1.x + 5, y: rows[0].1.y + 5 }), None);
        assert_eq!(m.hover, Some(0));
        assert_eq!(m.event(&down(rows[1].1)), None);
        assert_eq!(m.event(&down(rows[2].1)), None, "disabled");
        assert_eq!(m.event(&down(rows[0].1)), Some(MenuAction::Chosen(0)));
        assert_eq!(m.event(&down(Rect::default())), Some(MenuAction::Dismiss));
        assert_eq!(m.event(&key(Key::Escape)), Some(MenuAction::Dismiss));
    }

    #[test]
    fn a_long_menu_scrolls_to_the_chosen_item() {
        let mut m = Menu::new((0..40).map(|i| MenuItem::new(&format!("Item {i}"))).collect());
        m.open_at(0, 0, Rect::new(0, 0, 300, 200));
        assert_eq!(m.rect.h, 200);
        m.event(&key(Key::Up));
        assert_eq!(m.hover, Some(39));
        assert_eq!(m.rows().last().unwrap().0, 39);
        m.event(&key(Key::Down));
        assert_eq!((m.hover, m.first), (Some(0), 0));
        m.event(&Event::Wheel { x: 5, y: 5, lines: 1, mods: Mods::default() });
        assert_eq!(m.first, 1);
    }
}
