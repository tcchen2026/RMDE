// SPDX-License-Identifier: Apache-2.0
//! The tabs in the title bar, a button for another and one for the menu.
//! A single tab shows as the window's title.
use super::tab::News;
use rdui::widgets::{cut, CURVE, DARK, GAP};
use rdui::{cell, theme, Button, Canvas, Event, Icon, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hit {
    Tab(usize),
    Close(usize),
    New,
    Menu,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Label {
    pub title: String,
    pub news: News,
}

#[derive(Default)]
pub(super) struct Strip {
    /// The title bar's room between its icon and its buttons.
    rect: Rect,
    labels: Vec<Label>,
    active: usize,
    focused: bool,
    hover: Option<Hit>,
    pressed: Option<Hit>,
    dirty: bool,
}

const WIDE: i32 = 220;
const NARROW: i32 = 60;
const TOOL: i32 = 30;

impl Strip {
    pub fn place(&mut self, room: Rect) {
        self.rect = room;
        self.dirty = true;
    }

    pub fn invalidate(&mut self) {
        self.dirty = true;
    }

    pub fn set(&mut self, labels: Vec<Label>, active: usize, focused: bool) {
        self.dirty |= (&labels, active, focused) != (&self.labels, self.active, self.focused);
        (self.labels, self.active, self.focused) = (labels, active, focused);
    }

    fn tool(&self, hit: Hit) -> Rect {
        let right = self.rect.x + self.rect.w - if hit == Hit::New { 2 * TOOL } else { TOOL };
        Rect::new(right, 2, TOOL - 2, self.rect.h - 4)
    }

    /// The tabs in view, the active one among them.
    fn tabs(&self) -> Vec<(usize, Rect)> {
        let n = self.labels.len() as i32;
        let room = (self.rect.w - 2 * TOOL - GAP).max(1);
        let w = (room / n.max(1)).clamp(NARROW.min(room), WIDE);
        let shown = (room / w).clamp(1, n.max(1));
        let first = (self.active as i32 + 1 - shown).max(0);
        (first..(first + shown).min(n)).map(|i| (i as usize, Rect::new(self.rect.x + (i - first) * w, 3, w - 3, self.rect.h - 6))).collect()
    }

    fn close(tab: Rect) -> Rect {
        Rect::new(tab.x + tab.w - 22, tab.y + (tab.h - 20) / 2, 20, 20)
    }

    fn hit(&self, x: i32, y: i32) -> Option<Hit> {
        if let Some(tool) = [Hit::New, Hit::Menu].into_iter().find(|&t| self.tool(t).contains(x, y)) {
            return Some(tool);
        }
        if self.labels.len() < 2 {
            return None;
        }
        let (i, r) = self.tabs().into_iter().find(|(_, r)| r.contains(x, y))?;
        Some(if Self::close(r).contains(x, y) { Hit::Close(i) } else { Hit::Tab(i) })
    }

    /// Whether the pointer is on something here: the title bar leaves it alone.
    pub fn event(&mut self, e: &Event) -> (bool, Option<Hit>) {
        match *e {
            Event::Move { x, y } => {
                let hover = self.hit(x, y);
                self.dirty |= hover != self.hover;
                self.hover = hover;
                (false, None)
            }
            Event::Leave => {
                self.dirty |= self.hover.take().is_some();
                (false, None)
            }
            Event::Down { x, y, button, .. } => match (self.hit(x, y), button) {
                // A tab is chosen at once, and may be dragged with its window.
                (Some(Hit::Tab(i)), Button::Left) => (i != self.active, Some(Hit::Tab(i))),
                (Some(Hit::Tab(i) | Hit::Close(i)), Button::Middle) => (true, Some(Hit::Close(i))),
                (hit, Button::Left) => {
                    self.pressed = hit;
                    (hit.is_some(), None)
                }
                (hit, _) => (hit.is_some(), None),
            },
            Event::Up { x, y, button: Button::Left } => {
                let pressed = self.pressed.take();
                (pressed.is_some(), pressed.filter(|_| self.hit(x, y) == pressed))
            }
            _ => (false, None),
        }
    }

    /// Where the menu opens.
    pub fn menu(&self) -> (i32, i32) {
        let r = self.tool(Hit::Menu);
        (r.x, r.y + r.h + 2)
    }

    pub fn paint(&mut self, c: &mut Canvas) {
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        let (r, (cw, ch)) = (self.rect, cell());
        c.surface(r, DARK.ground);
        let y = (r.h - ch) / 2;
        let ink = |lit: bool| if lit && self.focused { DARK.text } else { DARK.muted };
        if let [one] = &self.labels[..] {
            c.text(r.x, y, ink(true), &cut(&one.title, (r.w - 2 * TOOL - GAP) / cw));
        } else {
            for (i, tab) in self.tabs() {
                let label = &self.labels[i];
                let over = matches!(self.hover, Some(Hit::Tab(at) | Hit::Close(at)) if at == i);
                if i == self.active {
                    c.tint(tab, CURVE, DARK.press.0, DARK.press.1);
                } else if over {
                    c.tint(tab, CURVE, DARK.hover.0, DARK.hover.1);
                }
                let mut x = tab.x + 10;
                match label.news {
                    News::Bell => {
                        c.icon(x - 2, (r.h - 16) / 2, 16, Icon::Bell, theme::WARNING);
                        x += 20;
                    }
                    News::Output if i != self.active => {
                        c.round(Rect::new(x, r.h / 2 - 3, 6, 6), 3, theme::ACCENT);
                        x += 14;
                    }
                    _ => {}
                }
                let closes = over || i == self.active;
                let end = tab.x + tab.w - if closes { 24 } else { 8 };
                c.text(x, y, ink(i == self.active), &cut(&label.title, ((end - x) / cw).max(1)));
                if closes {
                    let b = Self::close(tab);
                    if self.hover == Some(Hit::Close(i)) {
                        c.tint(b, 4, DARK.press.0, DARK.press.1);
                    }
                    c.icon(b.x + 2, b.y + 2, 16, Icon::Close, ink(i == self.active));
                }
            }
        }
        for (hit, icon) in [(Hit::New, Icon::Plus), (Hit::Menu, Icon::ChevronDown)] {
            let b = self.tool(hit);
            if self.hover == Some(hit) {
                c.tint(b, CURVE, DARK.hover.0, DARK.hover.1);
            }
            c.icon(b.x + (b.w - 16) / 2, b.y + (b.h - 16) / 2, 16, icon, ink(true));
        }
    }
}
