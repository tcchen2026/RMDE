// SPDX-License-Identifier: Apache-2.0
//! A list with columns and a header: the file manager's view.
use super::{scrollbar, Icon, PAD, SCROLLBAR};
use crate::{cell, fit, theme, width, Button as MouseButton, Canvas, Color, Event, Key, Rect};
use std::collections::BTreeSet;

pub struct Column {
    pub title: String,
    /// Cells; the first column takes what the others leave.
    pub width: i32,
    pub right: bool,
}

pub struct List {
    pub rect: Rect,
    pub focused: bool,
    columns: Vec<Column>,
    rows: Vec<Vec<String>>,
    selected: Option<usize>,
    top: usize,
    dirty: BTreeSet<usize>,
    full: bool,
    painted_top: usize,
    /// Light text on the shell's dark surface.
    dark: bool,
    /// An icon before each row's first column.
    icons: Vec<Icon>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListAction {
    Select(usize),
    /// Enter, or a double click.
    Activate(usize),
    /// A right click, on a row (now selected) or below the rows.
    Menu(Option<usize>),
}

impl List {
    pub fn new(columns: Vec<Column>) -> Self {
        Self { rect: Rect::default(), focused: false, columns, rows: Vec::new(), selected: None, top: 0, dirty: BTreeSet::new(), full: true, painted_top: 0, dark: false, icons: vec![] }
    }

    pub fn set_rows(&mut self, rows: Vec<Vec<String>>) {
        self.rows = rows;
        self.selected = (!self.rows.is_empty()).then_some(0);
        self.top = 0;
        self.full = true;
    }

    /// Draws on the shell's dark surface, as the Start menu does.
    pub fn set_dark(&mut self) {
        self.dark = true;
        self.full = true;
    }

    /// Background, text, secondary text, and the selection with and
    /// without focus.
    fn colors(&self) -> [Color; 5] {
        if self.dark {
            [theme::SHELL, theme::LIGHT, theme::SHELL_MUTED, theme::SHELL_LIT, theme::SHELL_LIT]
        } else {
            [theme::BACKGROUND, theme::TEXT, theme::MUTED, theme::SELECTION, theme::LINE]
        }
    }

    /// Icons for the rows, in order, or none.
    pub fn set_icons(&mut self, icons: Vec<Icon>) {
        self.icons = icons;
        self.full = true;
    }

    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    /// Selects `row` (clamped to the rows) and scrolls it into view.
    pub fn set_selected(&mut self, row: usize) {
        self.select(row);
    }

    pub fn place(&mut self, r: Rect) {
        self.rect = r;
        self.full = true;
    }

    pub fn set_focused(&mut self, focused: bool) {
        if self.focused != focused {
            self.focused = focused;
            self.dirty.extend(self.selected);
        }
    }

    /// 27 px, room for a 16 px icon and the text.
    fn row_h() -> i32 {
        cell().1 + 10
    }

    /// Columns without titles have no header row.
    fn header(&self) -> bool {
        self.columns.iter().any(|c| !c.title.is_empty())
    }

    fn body(&self) -> Rect {
        let h = if self.header() { Self::row_h() } else { 0 };
        Rect::new(self.rect.x, self.rect.y + h, self.rect.w - SCROLLBAR, self.rect.h - h)
    }

    /// Where `row` is drawn, when it is in view.
    pub fn row_rect(&self, row: usize) -> Option<Rect> {
        let body = self.body();
        let i = row.checked_sub(self.top).filter(|&i| i < self.visible() && row < self.rows.len())?;
        Some(Rect::new(body.x, body.y + i as i32 * Self::row_h(), body.w, Self::row_h()))
    }

    fn visible(&self) -> usize {
        (self.body().h / Self::row_h()).max(1) as usize
    }

    /// Column x offsets and widths in pixels.
    fn layout(&self) -> Vec<(i32, i32)> {
        let cw = cell().0;
        let fixed: i32 = self.columns.iter().skip(1).map(|c| (c.width + 2) * cw).sum();
        let first = (self.body().w - fixed).max(4 * cw);
        let mut x = self.rect.x;
        self.columns.iter().enumerate().map(|(i, c)| {
            let w = if i == 0 { first } else { (c.width + 2) * cw };
            let out = (x, w);
            x += w;
            out
        }).collect()
    }

    fn select(&mut self, row: usize) -> Option<ListAction> {
        let row = row.min(self.rows.len().checked_sub(1)?);
        if self.selected == Some(row) {
            return None;
        }
        self.dirty.extend(self.selected);
        self.dirty.insert(row);
        self.selected = Some(row);
        let visible = self.visible();
        if row < self.top {
            self.top = row;
        } else if row >= self.top + visible {
            self.top = row + 1 - visible;
        }
        Some(ListAction::Select(row))
    }

    pub fn event(&mut self, e: &Event) -> Option<ListAction> {
        let page = self.visible();
        let current = self.selected.unwrap_or(0);
        match *e {
            Event::Key { key, .. } if self.focused => match key {
                Key::Up => self.select(current.saturating_sub(1)),
                Key::Down => self.select(current + 1),
                Key::PageUp => self.select(current.saturating_sub(page)),
                Key::PageDown => self.select(current + page),
                Key::Home => self.select(0),
                Key::End => self.select(usize::MAX),
                Key::Enter => self.selected.map(ListAction::Activate),
                _ => None,
            },
            Event::Down { x, y, button: MouseButton::Left, clicks } if self.body().contains(x, y) => {
                let row = self.top + ((y - self.body().y) / Self::row_h()) as usize;
                if row >= self.rows.len() {
                    return None;
                }
                let action = self.select(row);
                if clicks >= 2 {
                    Some(ListAction::Activate(row))
                } else {
                    action
                }
            }
            Event::Down { x, y, button: MouseButton::Right, .. } if self.body().contains(x, y) => {
                let row = self.top + ((y - self.body().y) / Self::row_h()) as usize;
                if row >= self.rows.len() {
                    return Some(ListAction::Menu(None));
                }
                self.select(row);
                Some(ListAction::Menu(Some(row)))
            }
            Event::Wheel { x, y, lines } if self.rect.contains(x, y) => {
                let max = self.rows.len().saturating_sub(self.visible());
                self.top = (self.top as isize + lines as isize * 3).clamp(0, max as isize) as usize;
                None
            }
            _ => None,
        }
    }

    pub fn paint(&mut self, c: &mut Canvas) {
        let h = Self::row_h();
        let body = self.body();
        let visible = self.visible();
        let shift = self.top as isize - self.painted_top as isize;
        if !self.full && shift != 0 {
            if shift.unsigned_abs() < visible {
                let keep = (visible - shift.unsigned_abs()) as i32 * h;
                let from = if shift > 0 { body.y + shift as i32 * h } else { body.y };
                c.copy(Rect::new(body.x, from, body.w, keep), 0, -(shift as i32) * h);
                if shift > 0 {
                    self.dirty.extend(self.top + visible - shift as usize..self.top + visible);
                } else {
                    self.dirty.extend(self.top..self.top + (-shift) as usize);
                }
            } else {
                self.full = true;
            }
        }
        if self.full {
            if self.header() {
                self.paint_header(c);
            }
            self.dirty.extend(self.top..self.top + visible);
            let bottom = body.y + visible as i32 * h;
            c.fill(Rect::new(body.x, bottom, body.w, body.y + body.h - bottom), self.colors()[0]);
        }
        for row in std::mem::take(&mut self.dirty) {
            if row >= self.top && row < self.top + visible {
                self.paint_row(c, row);
            }
        }
        if self.full || shift != 0 {
            let track = Rect::new(body.x + body.w, body.y, SCROLLBAR, body.h);
            if self.dark {
                c.fill(track, theme::SHELL);
            } else {
                scrollbar(c, track, self.top, visible, self.rows.len());
            }
        }
        self.full = false;
        self.painted_top = self.top;
    }

    fn paint_header(&self, c: &mut Canvas) {
        let h = Self::row_h();
        c.fill(Rect::new(self.rect.x, self.rect.y, self.rect.w, h), theme::BACKGROUND);
        c.fill(Rect::new(self.rect.x, self.rect.y + h - 1, self.rect.w, 1), theme::LINE);
        // Modern column headers: muted titles over one line, aligned with
        // the text below them.
        let indent = if self.icons.is_empty() { 0 } else { 16 + 2 * PAD };
        for (i, (column, (x, w))) in self.columns.iter().zip(self.layout()).enumerate() {
            let (x, w) = if i == 0 { (x + indent, w - indent) } else { (x, w) };
            cell_text(c, Rect::new(x, self.rect.y, w, h - 1), theme::MUTED, &column.title, column.right);
        }
    }

    fn paint_row(&self, c: &mut Canvas, row: usize) {
        let h = Self::row_h();
        let body = self.body();
        let r = Rect::new(body.x, body.y + (row - self.top) as i32 * h, body.w, h);
        let selected = self.selected == Some(row);
        let [background, text, muted, lit, unfocused] = self.colors();
        let fill = match (selected, self.focused) {
            (true, true) => lit,
            (true, false) => unfocused,
            _ => background,
        };
        c.fill(r, fill);
        let Some(values) = self.rows.get(row) else {
            return;
        };
        let icon = self.icons.get(row).copied();
        if let Some(icon) = icon {
            icon.paint(c, r.x + 2 * PAD, r.y + (h - 16) / 2, 16);
        }
        for (i, ((mut x, mut w), column)) in self.layout().into_iter().zip(&self.columns).enumerate() {
            if i == 0 && icon.is_some() {
                (x, w) = (x + 16 + 2 * PAD, w - 16 - 2 * PAD);
            }
            let color = if i > 0 && !(self.dark && selected) { muted } else { text };
            cell_text(c, Rect::new(x, r.y, w, h), color, values.get(i).map_or("", String::as_str), column.right);
        }
    }
}

/// One table cell: text with a cell of margin, cut with "…" when too long.
fn cell_text(c: &mut Canvas, r: Rect, color: Color, text: &str, right: bool) {
    let (cw, ch) = cell();
    let room = r.w / cw - 2;
    if room <= 0 {
        return;
    }
    let shown = if width(text) > room { format!("{}…", fit(text, room - 1).0) } else { text.to_string() };
    let x = if right { r.x + r.w - (width(&shown) + 1) * cw } else { r.x + cw };
    c.text(x, r.y + (r.h - ch) / 2, color, &shown);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_select_and_scroll_and_enter_activates() {
        let mut l = List::new(vec![
            Column { title: "Name".into(), width: 0, right: false },
            Column { title: "Size".into(), width: 8, right: true },
        ]);
        l.place(Rect::new(0, 0, 300, List::row_h() * 6));
        l.set_rows((0..50).map(|i| vec![format!("file{i}.txt"), format!("{i} KB")]).collect());
        l.set_focused(true);
        let mut c = Canvas::new(300, List::row_h() * 6);
        l.paint(&mut c);
        let _ = c.take();
        let key = |k| Event::Key { key: k, mods: Default::default(), text: None };
        for _ in 0..5 {
            l.event(&key(Key::Down));
        }
        assert_eq!(l.selected(), Some(5));
        l.paint(&mut c);
        let (ops, _) = c.take();
        assert_eq!(ops.iter().filter(|o| matches!(o, rdproto::draw::Op::Copy { .. })).count(), 1);
        assert_eq!(l.event(&key(Key::Enter)), Some(ListAction::Activate(5)));
    }
}
