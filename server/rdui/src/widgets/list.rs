// SPDX-License-Identifier: Apache-2.0
//! A list with columns, for files, places and apps. One row or several can
//! be selected, the header sorts, and the view scrolls with one COPY.
use super::{cut, Look, Scrollbar, CURVE, DARK, LIGHT, PAPER, ROW, SCROLLBAR};
use crate::{cell, theme, width, Button as MouseButton, Canvas, Event, Icon, Key, Mods, Rect};
use std::collections::BTreeSet;

pub struct Column {
    pub title: String,
    /// Cells; the first column takes what the others leave.
    pub width: i32,
    pub right: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub icon: Option<Icon>,
    /// Drawn over the icon's corner.
    pub mark: Option<Icon>,
    pub cells: Vec<String>,
    /// Shown paler: a hidden file, or one that was cut.
    pub faint: bool,
    /// A heading: no icon, and it can't be selected.
    pub heading: bool,
}

impl Row {
    pub fn new(icon: Icon, cells: Vec<String>) -> Self {
        Self { icon: Some(icon), cells, ..Self::default() }
    }
    pub fn heading(text: &str) -> Self {
        Self { cells: vec![text.into()], heading: true, ..Self::default() }
    }
}

pub struct List {
    pub rect: Rect,
    pub focused: bool,
    columns: Vec<Column>,
    rows: Vec<Row>,
    selected: BTreeSet<usize>,
    /// The row the keys move from, and where a range starts.
    current: Option<usize>,
    anchor: usize,
    /// Several rows can be selected.
    many: bool,
    /// The sorted column, and whether it runs down from the largest.
    sort: Option<(usize, bool)>,
    /// Shown when there are no rows.
    empty: String,
    top: usize,
    scrollbar: Scrollbar,
    /// Dragging from below the rows, or from a row's blank part, selects
    /// the rows passed.
    band: Option<usize>,
    dirty: BTreeSet<usize>,
    full: bool,
    painted_top: usize,
    /// On a frame's or the shell's ground, rather than on white.
    look: Option<Look>,
    /// A row's height, and its icon's size.
    row: i32,
    icon: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListAction {
    /// The selection changed, or its row was clicked again.
    Select(usize),
    /// Enter, or a double click.
    Activate(usize),
    /// A right click, on a row (now selected) or below the rows.
    Menu(Option<usize>),
    /// A click on a column's title.
    Sort(usize),
}

impl List {
    pub fn new(columns: Vec<Column>) -> Self {
        Self {
            rect: Rect::default(), focused: false, columns, rows: Vec::new(), selected: BTreeSet::new(),
            current: None, anchor: 0, many: false, sort: None, empty: String::new(), top: 0,
            scrollbar: Scrollbar::default(), band: None, dirty: BTreeSet::new(), full: true, painted_top: 0, look: None, row: ROW, icon: 16,
        }
    }

    /// A plain list of names.
    pub fn plain() -> Self {
        Self::new(vec![Column { title: String::new(), width: 0, right: false }])
    }

    pub fn with_many(mut self) -> Self {
        self.many = true;
        self
    }

    /// Part of the window's frame, as a side pane.
    pub fn on_frame(mut self) -> Self {
        self.look = Some(LIGHT);
        self
    }

    /// On the shell's dark surface, as the Start menu.
    pub fn on_shell(mut self) -> Self {
        self.look = Some(DARK);
        self
    }

    /// Tall rows with large icons, for apps.
    pub fn with_large_icons(mut self) -> Self {
        (self.row, self.icon) = (LARGE, 24);
        self
    }

    /// Replaces the rows, and selects the first.
    pub fn set_rows(&mut self, rows: Vec<Row>) {
        self.rows = rows;
        self.top = 0;
        self.full = true;
        self.band = None;
        self.current = None;
        self.selected.clear();
        self.set_selected(0);
    }

    pub fn set_empty(&mut self, text: &str) {
        self.empty = text.into();
        self.full = true;
    }

    pub fn set_sort(&mut self, column: usize, descending: bool) {
        self.sort = Some((column, descending));
        self.full = true;
    }

    /// The row the keys move from.
    pub fn selected(&self) -> Option<usize> {
        self.current.filter(|r| self.selected.contains(r))
    }

    pub fn selection(&self) -> &BTreeSet<usize> {
        &self.selected
    }

    /// Selects `row` alone and scrolls it into view.
    pub fn set_selected(&mut self, row: usize) {
        let row = self.usable(row, 1);
        self.pick(row.into_iter().collect(), row);
        self.reveal();
    }

    /// Selects these rows, with the first of them current.
    pub fn select(&mut self, rows: BTreeSet<usize>) {
        let first = rows.first().copied();
        self.pick(rows, first);
        self.reveal();
    }

    pub fn clear_selection(&mut self) {
        self.pick(BTreeSet::new(), self.current);
    }

    fn pick(&mut self, rows: BTreeSet<usize>, current: Option<usize>) {
        self.dirty.extend(self.selected.symmetric_difference(&rows));
        if self.current != current || (self.selected.len() > 1) != (rows.len() > 1) {
            self.dirty.extend(self.current);
            self.dirty.extend(current);
        }
        self.selected = rows;
        self.current = current;
        if let Some(current) = current {
            self.anchor = current;
        }
    }

    pub fn place(&mut self, r: Rect) {
        self.rect = r;
        self.full = true;
        let body = self.body();
        self.scrollbar.place(Rect::new(body.x + body.w, body.y, SCROLLBAR, body.h));
        self.top = self.top.min(self.last_top());
    }

    pub fn set_focused(&mut self, focused: bool) {
        if self.focused != focused {
            self.focused = focused;
            self.dirty.extend(&self.selected);
        }
    }

    /// How far the list is scrolled, to come back to.
    pub fn top(&self) -> usize {
        self.top
    }

    pub fn set_top(&mut self, top: usize) {
        self.top = top.min(self.last_top());
    }

    /// Columns without titles have no header row.
    fn header(&self) -> i32 {
        if self.columns.iter().any(|c| !c.title.is_empty()) { ROW } else { 0 }
    }

    fn body(&self) -> Rect {
        let (r, h) = (self.rect, self.header());
        Rect::new(r.x, r.y + h, r.w - SCROLLBAR, (r.h - h).max(0))
    }

    fn visible(&self) -> usize {
        (self.body().h / self.row).max(1) as usize
    }

    fn last_top(&self) -> usize {
        self.rows.len().saturating_sub(self.visible())
    }

    /// Where `row` is drawn, when it is in view.
    pub fn row_rect(&self, row: usize) -> Option<Rect> {
        let body = self.body();
        let i = row.checked_sub(self.top).filter(|&i| i < self.visible() && row < self.rows.len())?;
        Some(Rect::new(body.x, body.y + i as i32 * self.row, body.w, self.row))
    }

    fn row_at(&self, y: i32) -> usize {
        let body = self.body();
        self.top + ((y - body.y).clamp(0, body.h - 1) / self.row) as usize
    }

    /// Column x offsets and widths in pixels. A narrow list gives its last
    /// columns up to keep the names readable.
    fn layout(&self) -> Vec<(i32, i32)> {
        let cw = cell().0;
        let room = self.body().w;
        let mut shown = self.columns.len().max(1);
        let fixed = |n: usize| self.columns.iter().take(n).skip(1).map(|c| (c.width + 2) * cw).sum::<i32>();
        while shown > 1 && room - fixed(shown) < 18 * cw {
            shown -= 1;
        }
        let mut x = self.rect.x;
        self.columns.iter().enumerate().take(shown).map(|(i, c)| {
            let w = if i == 0 { room - fixed(shown) } else { (c.width + 2) * cw };
            x += w;
            (x - w, w)
        }).collect()
    }

    /// The nearest row that can be selected, looking in `step`'s direction first.
    fn usable(&self, row: usize, step: isize) -> Option<usize> {
        let row = row.min(self.rows.len().checked_sub(1)?);
        let fits = |i: &usize| !self.rows[*i].heading;
        let (mut down, mut up) = (row..self.rows.len(), (0..=row).rev());
        if step >= 0 { down.find(fits).or_else(|| up.find(fits)) } else { up.find(fits).or_else(|| down.find(fits)) }
    }

    fn reveal(&mut self) {
        let Some(row) = self.current else { return };
        let visible = self.visible();
        if row < self.top {
            self.top = row;
        } else if row >= self.top + visible {
            self.top = row + 1 - visible;
        }
    }

    /// Moves the current row, selecting it, the range to it, or nothing.
    fn go(&mut self, row: usize, step: isize, mods: Mods) -> Option<ListAction> {
        let row = self.usable(row, step)?;
        let anchor = self.anchor;
        if self.many && mods.shift {
            self.pick(self.range(anchor, row), Some(row));
            self.anchor = anchor;
        } else if self.many && mods.ctrl {
            self.pick(self.selected.clone(), Some(row));
        } else if self.selected.len() == 1 && self.selected() == Some(row) {
            return None;
        } else {
            self.pick([row].into(), Some(row));
        }
        self.reveal();
        Some(ListAction::Select(row))
    }

    fn range(&self, a: usize, b: usize) -> BTreeSet<usize> {
        (a.min(b)..=a.max(b)).filter(|&i| self.rows.get(i).is_some_and(|r| !r.heading)).collect()
    }

    fn toggle(&mut self, row: usize) {
        let mut rows = self.selected.clone();
        if !rows.remove(&row) {
            rows.insert(row);
        }
        self.pick(rows, Some(row));
    }

    pub fn event(&mut self, e: &Event) -> Option<ListAction> {
        self.scrollbar.set(self.top, self.visible(), self.rows.len());
        if let Some(top) = self.scrollbar.event(e) {
            self.top = top;
            return None;
        }
        if self.scrollbar.grabbed() {
            return None;
        }
        let body = self.body();
        let page = self.visible();
        let current = self.current.unwrap_or(0);
        // With nothing selected, the first step selects where it starts.
        let step = usize::from(!self.selected.is_empty());
        match *e {
            Event::Key { key, mods, .. } if self.focused => match key {
                Key::Up => self.go(current.saturating_sub(step.max(usize::from(mods.ctrl))), -1, mods),
                Key::Down => self.go(current + step.max(usize::from(mods.ctrl)), 1, mods),
                Key::PageUp => self.go(current.saturating_sub(page), -1, mods),
                Key::PageDown => self.go(current + page, 1, mods),
                Key::Home => self.go(0, 1, mods),
                Key::End => self.go(usize::MAX, -1, mods),
                Key::Enter => self.selected().map(ListAction::Activate),
                Key::Char(' ') if mods.ctrl && self.many => {
                    self.toggle(current);
                    Some(ListAction::Select(current))
                }
                Key::Char('a') if mods.ctrl && self.many => {
                    self.pick(self.range(0, self.rows.len()), self.current);
                    Some(ListAction::Select(current))
                }
                _ => None,
            },
            Event::Down { x, y, button: MouseButton::Left, .. } if self.rect.contains(x, y) && y < body.y => {
                self.layout().iter().position(|&(left, w)| (left..left + w).contains(&x)).map(ListAction::Sort)
            }
            Event::Down { x, y, button: MouseButton::Left, clicks, mods } if body.contains(x, y) => {
                let row = self.row_at(y);
                if row >= self.rows.len() || self.rows[row].heading {
                    if self.many {
                        if !mods.ctrl && !mods.shift {
                            self.clear_selection();
                        }
                        self.band = Some(row);
                        return Some(ListAction::Select(current));
                    }
                    return None;
                }
                if clicks == 2 && !mods.ctrl && !mods.shift {
                    return Some(ListAction::Activate(row));
                }
                if self.many && mods.ctrl {
                    self.toggle(row);
                    return Some(ListAction::Select(row));
                }
                self.go(row, 1, mods).or(Some(ListAction::Select(row)))
            }
            Event::Move { y, .. } if self.band.is_some() => {
                let from = self.band?;
                let to = self.row_at(y);
                let rows = if from >= self.rows.len() && to >= self.rows.len() { BTreeSet::new() } else { self.range(from, to) };
                if rows != self.selected {
                    let current = rows.last().copied().or(self.current);
                    self.pick(rows, current);
                    return Some(ListAction::Select(to));
                }
                None
            }
            Event::Up { button: MouseButton::Left, .. } => {
                self.band = None;
                None
            }
            Event::Down { x, y, button: MouseButton::Right, .. } if body.contains(x, y) => {
                let row = self.row_at(y);
                if row >= self.rows.len() || self.rows[row].heading {
                    self.clear_selection();
                    return Some(ListAction::Menu(None));
                }
                // On one of several selected rows, the menu is for them all.
                if !self.selected.contains(&row) {
                    self.pick([row].into(), Some(row));
                }
                Some(ListAction::Menu(Some(row)))
            }
            Event::Wheel { x, y, lines, .. } if self.rect.contains(x, y) => {
                self.top = (self.top as isize + lines as isize).clamp(0, self.last_top() as isize) as usize;
                None
            }
            _ => None,
        }
    }

    pub fn paint(&mut self, c: &mut Canvas) {
        let body = self.body();
        let visible = self.visible();
        let shift = self.top as isize - self.painted_top as isize;
        if !self.full && shift != 0 {
            if shift.unsigned_abs() < visible {
                let keep = (visible - shift.unsigned_abs()) as i32 * self.row;
                let from = if shift > 0 { body.y + shift as i32 * self.row } else { body.y };
                c.copy(Rect::new(body.x, from, body.w, keep), 0, -(shift as i32) * self.row);
                if shift > 0 {
                    self.dirty.extend(self.top + visible - shift as usize..self.top + visible);
                } else {
                    self.dirty.extend(self.top..self.top + (-shift) as usize);
                }
            } else {
                self.dirty.extend(self.top..self.top + visible);
            }
        }
        if self.full {
            self.ground(c, self.rect);
            if self.header() > 0 {
                self.paint_header(c);
            }
            self.dirty = (self.top..self.top + visible).collect();
            if self.rows.is_empty() && body.h > 3 * ROW {
                super::centred(c, Rect::new(body.x, body.y + ROW, body.w, ROW), theme::MUTED, &self.empty);
            }
        }
        for row in std::mem::take(&mut self.dirty) {
            if row >= self.top && row < self.top + visible {
                self.paint_row(c, row);
            }
        }
        self.scrollbar.set(self.top, visible, self.rows.len());
        self.scrollbar.paint(c, self.look.unwrap_or(PAPER), self.look.is_some());
        self.full = false;
        self.painted_top = self.top;
    }

    fn ground(&self, c: &mut Canvas, r: Rect) {
        match self.look {
            Some(look) => c.surface(r, look.ground),
            None => c.fill(r, theme::BACKGROUND),
        }
    }

    fn paint_header(&self, c: &mut Canvas) {
        let (r, (cw, ch)) = (self.rect, cell());
        c.fill(Rect::new(r.x, r.y + ROW - 1, r.w, 1), theme::LINE);
        let indent = if self.rows.iter().any(|r| r.icon.is_some()) { self.icon + 10 } else { 0 };
        for (i, (column, (x, w))) in self.columns.iter().zip(self.layout()).enumerate() {
            let (x, w) = if i == 0 { (x + indent, w - indent) } else { (x, w) };
            let title = cut(&column.title, w / cw - 2);
            let left = if column.right { x + w - (width(&title) + 1) * cw } else { x + cw };
            let sorted = self.sort.filter(|s| s.0 == i);
            c.text(left, r.y + (ROW - ch) / 2, if sorted.is_some() { theme::TEXT } else { theme::MUTED }, &title);
            if let Some((_, descending)) = sorted {
                let icon = if descending { Icon::ChevronDown } else { Icon::ChevronUp };
                let at = if column.right { left - 18 } else { left + width(&title) * cw + 2 };
                c.icon(at, r.y + (ROW - 16) / 2, 16, icon, theme::MUTED);
            }
        }
    }

    fn paint_row(&self, c: &mut Canvas, row: usize) {
        let (body, (cw, ch)) = (self.body(), cell());
        let r = Rect::new(body.x, body.y + (row - self.top) as i32 * self.row, body.w, self.row);
        self.ground(c, r);
        let Some(values) = self.rows.get(row) else {
            return;
        };
        let look = self.look.unwrap_or(LIGHT);
        let y = r.y + (self.row - ch) / 2;
        if values.heading {
            c.styled(r.x + 12, y, look.muted, crate::BOLD, &values.cells[0]);
            return;
        }
        let lit = Rect::new(r.x + 4, r.y + 1, r.w - 4, r.h - 2);
        if self.selected.contains(&row) {
            match (self.look, self.focused) {
                (Some(look), _) => c.tint(lit, CURVE, look.press.0, look.press.1),
                (None, true) => c.round(lit, CURVE, theme::SELECTION),
                (None, false) => c.round(lit, CURVE, theme::LINE),
            }
        }
        // The row the keys move from has an outline, unless it alone is selected.
        let others = self.selected.len() > usize::from(self.selected.contains(&row));
        if self.focused && self.look.is_none() && self.current == Some(row) && others {
            let inside = if self.selected.contains(&row) { theme::SELECTION } else { theme::BACKGROUND };
            c.bordered(lit, CURVE, 1, theme::ACCENT, inside);
        }
        let mut indent = 0;
        if let Some(icon) = values.icon {
            let y = r.y + (self.row - self.icon) / 2;
            c.icon(r.x + 12, y, self.icon, icon, look.text);
            if let Some(mark) = values.mark {
                c.icon(r.x + 12, y, self.icon, mark, look.text);
            }
            indent = self.icon + 10;
        }
        for (i, ((x, w), column)) in self.layout().into_iter().zip(&self.columns).enumerate() {
            let (x, w) = if i == 0 { (x + indent, w - indent) } else { (x, w) };
            let text = cut(values.cells.get(i).map_or("", String::as_str), w / cw - 2);
            let left = if column.right { x + w - (width(&text) + 1) * cw } else { x + cw };
            let ink = if values.faint { look.faint } else if i > 0 { look.muted } else { look.text };
            c.text(left, y, ink, &text);
        }
    }
}

/// The height of a row with a large icon.
pub const LARGE: i32 = 36;

#[cfg(test)]
mod tests {
    use super::*;

    fn list(rows: usize) -> List {
        let mut l = List::new(vec![
            Column { title: "Name".into(), width: 0, right: false },
            Column { title: "Size".into(), width: 8, right: true },
        ]).with_many();
        l.place(Rect::new(0, 0, 400, ROW * 6));
        l.set_rows((0..rows).map(|i| Row::new(Icon::File, vec![format!("file{i}.txt"), format!("{i} KB")])).collect());
        l.set_focused(true);
        l
    }

    fn key(key: Key, ctrl: bool, shift: bool) -> Event {
        Event::Key { key, mods: Mods { ctrl, shift, alt: false }, text: None }
    }

    fn down(l: &List, row: usize, ctrl: bool, shift: bool) -> Event {
        let y = l.body().y + (row - l.top) as i32 * ROW + 3;
        Event::Down { x: 60, y, button: MouseButton::Left, clicks: 1, mods: Mods { ctrl, shift, alt: false } }
    }

    #[test]
    fn keys_select_and_scroll_and_enter_activates() {
        let mut l = list(50);
        let mut c = Canvas::new(400, ROW * 6);
        l.paint(&mut c);
        let _ = c.take();
        for _ in 0..5 {
            l.event(&key(Key::Down, false, false));
        }
        assert_eq!(l.selected(), Some(5));
        l.paint(&mut c);
        let (ops, _) = c.take();
        assert_eq!(ops.iter().filter(|o| matches!(o, rdproto::draw::Op::Copy { .. })).count(), 1);
        assert_eq!(l.event(&key(Key::Enter, false, false)), Some(ListAction::Activate(5)));
        assert_eq!(l.event(&key(Key::End, false, false)), Some(ListAction::Select(49)));
        assert_eq!(l.top(), 45);
        // With nothing selected, Down starts at the current row.
        l.set_selected(0);
        l.clear_selection();
        assert_eq!(l.event(&key(Key::Down, false, false)), Some(ListAction::Select(0)));
    }

    #[test]
    fn ranges_toggles_and_bands_select_several_rows() {
        let mut l = list(4);
        let rows = |l: &List| l.selection().iter().copied().collect::<Vec<_>>();
        l.event(&down(&l, 1, false, false));
        l.event(&down(&l, 3, false, true));
        assert_eq!(rows(&l), [1, 2, 3]);
        l.event(&down(&l, 2, true, false));
        assert_eq!(rows(&l), [1, 3]);
        l.event(&key(Key::Home, false, false));
        l.event(&key(Key::Down, false, true));
        assert_eq!(rows(&l), [0, 1]);
        l.event(&key(Key::Char('a'), true, false));
        assert_eq!(rows(&l), [0, 1, 2, 3]);
        // A right click keeps a selection it lands on, and moves it otherwise.
        let right = |l: &List, row| match down(l, row, false, false) {
            Event::Down { x, y, clicks, mods, .. } => Event::Down { x, y, button: MouseButton::Right, clicks, mods },
            _ => unreachable!(),
        };
        l.event(&down(&l, 0, false, false));
        l.event(&down(&l, 1, true, false));
        assert_eq!(l.event(&right(&l, 0)), Some(ListAction::Menu(Some(0))));
        assert_eq!(rows(&l), [0, 1]);
        assert_eq!(l.event(&right(&l, 3)), Some(ListAction::Menu(Some(3))));
        assert_eq!(rows(&l), [3]);
        // Dragging up from below the rows.
        let below = ROW * 5 + 4;
        l.event(&Event::Down { x: 60, y: below, button: MouseButton::Left, clicks: 1, mods: Mods::default() });
        assert!(l.selection().is_empty());
        l.event(&Event::Move { x: 60, y: ROW * 3 + 4 });
        assert_eq!(rows(&l), [2, 3]);
        l.event(&Event::Up { x: 60, y: below, button: MouseButton::Left });
        l.event(&Event::Move { x: 60, y: ROW + 4 });
        assert_eq!(rows(&l), [2, 3]);
        let title = Event::Down { x: 380 - SCROLLBAR, y: 5, button: MouseButton::Left, clicks: 1, mods: Mods::default() };
        assert_eq!(l.event(&title), Some(ListAction::Sort(1)));
    }

    #[test]
    fn headings_are_passed_over_and_narrow_lists_drop_columns() {
        let mut l = List::plain().on_frame();
        l.place(Rect::new(0, 0, 200, ROW * 5));
        l.set_focused(true);
        l.set_rows(vec![Row::heading("Places"), Row::new(Icon::Home, vec!["Home".into()]), Row::heading("Devices"), Row::new(Icon::Drive, vec!["System".into()])]);
        assert_eq!(l.selected(), Some(1));
        l.event(&key(Key::Down, false, false));
        assert_eq!(l.selected(), Some(3));
        l.event(&key(Key::Up, false, false));
        l.event(&key(Key::Up, false, false));
        assert_eq!(l.selected(), Some(1));
        let mut wide = list(3);
        assert_eq!(wide.layout().len(), 2);
        wide.place(Rect::new(0, 0, 200, 200));
        assert_eq!(wide.layout().len(), 1);
        wide.set_rows(vec![]);
        wide.set_empty("This folder is empty");
        assert_eq!(wide.selected(), None);
        assert_eq!(wide.event(&key(Key::Down, false, false)), None);
        wide.paint(&mut Canvas::new(200, 200));
    }
}
