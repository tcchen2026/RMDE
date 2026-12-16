// SPDX-License-Identifier: Apache-2.0
//! A plain-text editing area: the notepad's core. Lines don't wrap; the
//! view scrolls both ways. Tabs show as spaces to the next multiple of 8
//! cells. Scrolling moves the visible lines with one COPY and paints only
//! the lines that came into view.
use super::field::{next, prev};
use super::{scrollbar, PAD, SCROLLBAR};
use crate::{cell, theme, Button as MouseButton, Canvas, Context, Event, Key, Mods, Rect};
use std::collections::BTreeSet;

const TAB: i32 = 8;
/// Undo steps kept.
const UNDO: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Pos {
    row: usize,
    /// A byte offset on a character boundary.
    at: usize,
}

#[derive(Clone, Debug)]
enum Edit {
    Insert { pos: Pos, text: String },
    Delete { pos: Pos, text: String },
}

pub struct Editor {
    pub rect: Rect,
    pub focused: bool,
    lines: Vec<String>,
    cursor: Pos,
    anchor: Option<Pos>,
    /// The cell the cursor keeps when moving up and down.
    goal: Option<i32>,
    top: usize,
    left: i32,
    dragging: bool,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    modified: bool,
    /// Rows to repaint; everything if `full`.
    rows: BTreeSet<usize>,
    full: bool,
    painted_top: usize,
    painted_left: i32,
    /// The cursor and selection as last painted, to repaint only rows
    /// whose look changed.
    painted_cursor: Option<Pos>,
    painted_selection: Option<(Pos, Pos)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorAction {
    /// The text changed.
    Changed,
    /// Only the cursor or selection moved.
    Moved,
}

/// The cells `line[..at]` takes, with tabs expanded.
fn cells_to(line: &str, at: usize) -> i32 {
    let s = rddraw::strike();
    let mut x = 0;
    for c in line[..at].chars() {
        x = if c == '\t' { (x / TAB + 1) * TAB } else { x + s.cells(c) as i32 };
    }
    x
}

/// The byte offset of the character at cell `x`, rounding to the nearer edge.
fn at_cells(line: &str, target: i32) -> usize {
    let s = rddraw::strike();
    let mut x = 0;
    for (i, c) in line.char_indices() {
        let next = if c == '\t' { (x / TAB + 1) * TAB } else { x + s.cells(c) as i32 };
        if target < next {
            return if target - x <= next - target { i } else { i + c.len_utf8() };
        }
        x = next;
    }
    line.len()
}

/// The part of `row` a selection covers: byte offsets, `None` for to the end
/// of the line and its newline.
fn selected(selection: Option<(Pos, Pos)>, row: usize) -> Option<(usize, Option<usize>)> {
    let (a, b) = selection?;
    (row >= a.row && row <= b.row).then(|| (if row == a.row { a.at } else { 0 }, (row == b.row).then_some(b.at)))
}

/// The line as drawn: tabs become spaces, control characters a middle dot.
pub(super) fn shown(line: &str) -> String {
    let s = rddraw::strike();
    let mut out = String::with_capacity(line.len());
    let mut x = 0;
    for c in line.chars() {
        if c == '\t' {
            let n = (x / TAB + 1) * TAB - x;
            out.extend(std::iter::repeat_n(' ', n as usize));
            x += n;
        } else {
            out.push(if c.is_control() { '·' } else { c });
            x += s.cells(c) as i32;
        }
    }
    out
}

impl Editor {
    pub fn new(text: &str) -> Self {
        let lines: Vec<String> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l).to_string()).collect();
        Self {
            rect: Rect::default(),
            focused: false,
            lines,
            cursor: Pos { row: 0, at: 0 },
            anchor: None,
            goal: None,
            top: 0,
            left: 0,
            dragging: false,
            undo: Vec::new(),
            redo: Vec::new(),
            modified: false,
            rows: BTreeSet::new(),
            full: true,
            painted_top: 0,
            painted_left: 0,
            painted_cursor: None,
            painted_selection: None,
        }
    }

    /// The whole text, lines joined by `\n`.
    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    pub fn modified(&self) -> bool {
        self.modified
    }

    pub fn set_saved(&mut self) {
        self.modified = false;
    }

    /// The cursor's line and column, from 1, for a status bar.
    pub fn position(&self) -> (usize, usize) {
        (self.cursor.row + 1, self.lines[self.cursor.row][..self.cursor.at].chars().count() + 1)
    }

    pub fn place(&mut self, r: Rect) {
        self.rect = r;
        self.full = true;
    }

    pub fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
    }

    fn text_rect(&self) -> Rect {
        Rect::new(self.rect.x + PAD, self.rect.y, self.rect.w - SCROLLBAR - PAD, self.rect.h)
    }

    fn visible_rows(&self) -> usize {
        (self.text_rect().h / cell().1).max(1) as usize
    }

    fn columns(&self) -> i32 {
        (self.text_rect().w / cell().0).max(1)
    }

    pub fn ime_rect(&self) -> Option<Rect> {
        let (cw, ch) = cell();
        let r = self.text_rect();
        let row = self.cursor.row.checked_sub(self.top)?;
        let x = r.x + (cells_to(&self.lines[self.cursor.row], self.cursor.at) - self.left) * cw;
        (self.focused && row < self.visible_rows()).then(|| Rect::new(x, r.y + row as i32 * ch, 2, ch))
    }

    /// Selects the next match of `needle` after the cursor, wrapping
    /// around the end. Matches don't span lines.
    pub fn find_next(&mut self, needle: &str) -> bool {
        if needle.is_empty() || needle.contains('\n') {
            return false;
        }
        let start = self.cursor;
        let n = self.lines.len();
        for i in 0..=n {
            let row = (start.row + i) % n;
            let line = &self.lines[row];
            let found = match i {
                0 => line[start.at..].find(needle).map(|at| at + start.at),
                _ if i == n => line[..start.at].find(needle),
                _ => line.find(needle),
            };
            if let Some(at) = found {
                self.anchor = Some(Pos { row, at });
                self.cursor = Pos { row, at: at + needle.len() };
                self.goal = None;
                self.reveal();
                return true;
            }
        }
        false
    }

    fn selection(&self) -> Option<(Pos, Pos)> {
        let a = self.anchor?;
        (a != self.cursor).then(|| (a.min(self.cursor), a.max(self.cursor)))
    }

    fn selected_text(&self) -> Option<String> {
        let (a, b) = self.selection()?;
        Some(self.slice(a, b))
    }

    fn slice(&self, a: Pos, b: Pos) -> String {
        if a.row == b.row {
            return self.lines[a.row][a.at..b.at].to_string();
        }
        let mut out = self.lines[a.row][a.at..].to_string();
        for row in a.row + 1..b.row {
            out.push('\n');
            out.push_str(&self.lines[row]);
        }
        out.push('\n');
        out.push_str(&self.lines[b.row][..b.at]);
        out
    }

    /// Inserts without recording undo; returns the end position.
    fn raw_insert(&mut self, pos: Pos, text: &str) -> Pos {
        let tail = self.lines[pos.row].split_off(pos.at);
        let mut parts = text.split('\n');
        self.lines[pos.row].push_str(parts.next().unwrap_or(""));
        let mut row = pos.row;
        for part in parts {
            row += 1;
            self.lines.insert(row, part.to_string());
        }
        let at = self.lines[row].len();
        self.lines[row].push_str(&tail);
        if row == pos.row {
            self.rows.insert(row);
        } else {
            self.full = true;
        }
        Pos { row, at }
    }

    fn raw_delete(&mut self, a: Pos, b: Pos) -> String {
        let text = self.slice(a, b);
        let tail = self.lines[b.row][b.at..].to_string();
        self.lines.drain(a.row + 1..=b.row);
        self.lines[a.row].truncate(a.at);
        self.lines[a.row].push_str(&tail);
        if a.row == b.row {
            self.rows.insert(a.row);
        } else {
            self.full = true;
        }
        text
    }

    fn end_of(pos: Pos, text: &str) -> Pos {
        match text.rfind('\n') {
            None => Pos { row: pos.row, at: pos.at + text.len() },
            Some(i) => Pos { row: pos.row + text.matches('\n').count(), at: text.len() - i - 1 },
        }
    }

    fn record(&mut self, edit: Edit) {
        // Typing merges into one undo step.
        if let (Some(Edit::Insert { pos, text }), Edit::Insert { pos: p, text: t }) = (self.undo.last_mut(), &edit) {
            if !t.contains('\n') && !text.contains('\n') && !text.ends_with(' ') && Self::end_of(*pos, text) == *p {
                text.push_str(t);
                self.redo.clear();
                return;
            }
        }
        self.undo.push(edit);
        if self.undo.len() > UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn delete_selection(&mut self) -> bool {
        let Some((a, b)) = self.selection() else {
            return false;
        };
        let text = self.raw_delete(a, b);
        self.record(Edit::Delete { pos: a, text });
        self.cursor = a;
        self.anchor = None;
        true
    }

    pub fn insert(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        self.delete_selection();
        let pos = self.cursor;
        self.cursor = self.raw_insert(pos, &text);
        self.record(Edit::Insert { pos, text });
        self.modified = true;
        self.goal = None;
    }

    fn undo_step(&mut self, redo: bool) {
        let (from, to) = if redo { (&mut self.redo, &mut self.undo) } else { (&mut self.undo, &mut self.redo) };
        let Some(edit) = from.pop() else {
            return;
        };
        to.push(edit.clone());
        let insert = matches!(edit, Edit::Insert { .. }) == redo;
        let (pos, text) = match edit {
            Edit::Insert { pos, text } | Edit::Delete { pos, text } => (pos, text),
        };
        if insert {
            self.cursor = self.raw_insert(pos, &text);
        } else {
            let end = Self::end_of(pos, &text);
            self.raw_delete(pos, end);
            self.cursor = pos;
        }
        self.anchor = None;
        self.modified = true;
    }

    fn move_to(&mut self, pos: Pos, select: bool) {
        match (select, self.anchor) {
            (true, None) => self.anchor = Some(self.cursor),
            (false, Some(_)) => self.anchor = None,
            _ => {}
        }
        self.cursor = pos;
    }

    fn vertical(&mut self, rows: isize, select: bool) {
        let line = &self.lines[self.cursor.row];
        let goal = *self.goal.get_or_insert_with(|| cells_to(line, self.cursor.at));
        let row = (self.cursor.row as isize + rows).clamp(0, self.lines.len() as isize - 1) as usize;
        let at = at_cells(&self.lines[row], goal);
        self.move_to(Pos { row, at }, select);
    }

    fn point(&self, x: i32, y: i32) -> Pos {
        let (cw, ch) = cell();
        let r = self.text_rect();
        let row = (self.top + ((y - r.y).max(0) / ch) as usize).min(self.lines.len() - 1);
        let at = at_cells(&self.lines[row], (x - r.x).max(0) / cw + self.left);
        Pos { row, at }
    }

    pub fn event(&mut self, e: &Event, cx: &mut Context) -> Option<EditorAction> {
        let before = (self.lines.len(), self.modified, self.undo.len(), self.redo.len());
        match e {
            Event::Key { key, mods, text } if self.focused => self.key(*key, *mods, text.as_deref(), cx)?,
            Event::Paste(t) | Event::Input(t) if self.focused => self.insert(t),
            Event::Down { x, y, button: MouseButton::Left, clicks } if self.rect.contains(*x, *y) => {
                if *x >= self.text_rect().x + self.text_rect().w {
                    let rows = self.visible_rows() as isize;
                    self.vertical(if *y < self.rect.y + self.rect.h / 2 { -rows } else { rows }, false);
                } else {
                    let pos = self.point(*x, *y);
                    if *clicks >= 2 {
                        self.move_to(Pos { row: pos.row, at: 0 }, false);
                        self.move_to(Pos { row: pos.row, at: self.lines[pos.row].len() }, true);
                    } else {
                        self.move_to(pos, false);
                        self.dragging = true;
                    }
                }
                self.goal = None;
            }
            Event::Move { x, y } if self.dragging => {
                let pos = self.point(*x, *y);
                self.move_to(pos, true);
            }
            Event::Up { button: MouseButton::Left, .. } if self.dragging => {
                self.dragging = false;
                return None;
            }
            Event::Wheel { x, y, lines } if self.rect.contains(*x, *y) => {
                let max = self.lines.len().saturating_sub(self.visible_rows());
                self.top = (self.top as isize + *lines as isize * 3).clamp(0, max as isize) as usize;
                return Some(EditorAction::Moved);
            }
            _ => return None,
        }
        self.reveal();
        let after = (self.lines.len(), self.modified, self.undo.len(), self.redo.len());
        Some(if before == after { EditorAction::Moved } else { EditorAction::Changed })
    }

    fn key(&mut self, key: Key, m: Mods, text: Option<&str>, cx: &mut Context) -> Option<()> {
        let row_len = self.lines[self.cursor.row].len();
        let page = self.visible_rows() as isize;
        match key {
            Key::Left => {
                let pos = if self.cursor.at > 0 {
                    Pos { at: prev(&self.lines[self.cursor.row], self.cursor.at), ..self.cursor }
                } else if self.cursor.row > 0 {
                    Pos { row: self.cursor.row - 1, at: self.lines[self.cursor.row - 1].len() }
                } else {
                    self.cursor
                };
                self.move_to(pos, m.shift);
                self.goal = None;
            }
            Key::Right => {
                let pos = if self.cursor.at < row_len {
                    Pos { at: next(&self.lines[self.cursor.row], self.cursor.at), ..self.cursor }
                } else if self.cursor.row + 1 < self.lines.len() {
                    Pos { row: self.cursor.row + 1, at: 0 }
                } else {
                    self.cursor
                };
                self.move_to(pos, m.shift);
                self.goal = None;
            }
            Key::Up => self.vertical(-1, m.shift),
            Key::Down => self.vertical(1, m.shift),
            Key::PageUp => self.vertical(-page, m.shift),
            Key::PageDown => self.vertical(page, m.shift),
            Key::Home if m.ctrl => self.move_to(Pos { row: 0, at: 0 }, m.shift),
            Key::End if m.ctrl => {
                let row = self.lines.len() - 1;
                self.move_to(Pos { row, at: self.lines[row].len() }, m.shift)
            }
            Key::Home => self.move_to(Pos { at: 0, ..self.cursor }, m.shift),
            Key::End => self.move_to(Pos { at: row_len, ..self.cursor }, m.shift),
            Key::Backspace => {
                if !self.delete_selection() {
                    self.anchor = None;
                    self.key(Key::Left, Mods { shift: true, ..Mods::default() }, None, cx);
                    self.delete_selection();
                }
                self.modified = true;
            }
            Key::Delete => {
                if !self.delete_selection() {
                    self.anchor = None;
                    self.key(Key::Right, Mods { shift: true, ..Mods::default() }, None, cx);
                    self.delete_selection();
                }
                self.modified = true;
            }
            Key::Enter => self.insert("\n"),
            Key::Tab if !m.ctrl => self.insert("\t"),
            Key::Char('a') if m.ctrl => {
                let row = self.lines.len() - 1;
                self.move_to(Pos { row: 0, at: 0 }, false);
                self.move_to(Pos { row, at: self.lines[row].len() }, true);
            }
            Key::Char('c') if m.ctrl => cx.copy = self.selected_text(),
            Key::Char('x') if m.ctrl => {
                cx.copy = self.selected_text();
                if self.delete_selection() {
                    self.modified = true;
                }
            }
            Key::Char('v') if m.ctrl => cx.paste = true,
            Key::Char('z') if m.ctrl => self.undo_step(false),
            Key::Char('y') if m.ctrl => self.undo_step(true),
            _ if !m.ctrl && !m.alt => match text {
                Some(t) if !t.chars().any(char::is_control) => self.insert(t),
                _ => return None,
            },
            _ => return None,
        }
        Some(())
    }

    /// Scrolls so the cursor is in view.
    fn reveal(&mut self) {
        let rows = self.visible_rows();
        if self.cursor.row < self.top {
            self.top = self.cursor.row;
        } else if self.cursor.row >= self.top + rows {
            self.top = self.cursor.row + 1 - rows;
        }
        let x = cells_to(&self.lines[self.cursor.row], self.cursor.at);
        let columns = self.columns();
        if x < self.left {
            self.left = (x - columns / 4).max(0);
        } else if x >= self.left + columns {
            self.left = x - columns * 3 / 4;
        }
    }

    pub fn paint(&mut self, c: &mut Canvas) {
        let (_, ch) = cell();
        let rows = self.visible_rows();
        let r = self.text_rect();
        if self.left != self.painted_left {
            self.full = true;
        }
        let shift = self.top as isize - self.painted_top as isize;
        if !self.full && shift != 0 {
            if shift.unsigned_abs() < rows {
                // Move what stays visible, then paint what came into view.
                let keep = (rows - shift.unsigned_abs()) as i32 * ch;
                let dy = -(shift as i32) * ch;
                let from = if shift > 0 { r.y + shift as i32 * ch } else { r.y };
                c.copy(Rect::new(r.x, from, r.w, keep), 0, dy);
                let fresh: Vec<usize> = if shift > 0 {
                    (self.top + rows - shift as usize..self.top + rows).collect()
                } else {
                    (self.top..self.top + (-shift) as usize).collect()
                };
                self.rows.extend(fresh);
            } else {
                self.full = true;
            }
        }
        let cursor = self.focused.then_some(self.cursor);
        if cursor != self.painted_cursor {
            self.rows.extend(self.painted_cursor.map(|p| p.row));
            self.rows.extend(cursor.map(|p| p.row));
        }
        let selection = self.selection();
        if selection != self.painted_selection {
            let old = self.painted_selection;
            self.rows.extend((self.top..self.top + rows).filter(|&row| selected(old, row) != selected(selection, row)));
        }
        let todo: Vec<usize> = if self.full {
            (self.top..self.top + rows).collect()
        } else {
            std::mem::take(&mut self.rows).into_iter().filter(|&row| row >= self.top && row < self.top + rows).collect()
        };
        for row in todo {
            self.paint_row(c, row);
        }
        if self.full || shift != 0 {
            let track = Rect::new(r.x + r.w, r.y, SCROLLBAR, self.rect.h);
            scrollbar(c, track, self.top, rows, self.lines.len());
            // The left margin, and pixels below the last whole row.
            c.fill(Rect::new(self.rect.x, r.y, PAD, r.h), theme::BACKGROUND);
            let bottom = r.y + rows as i32 * ch;
            c.fill(Rect::new(r.x, bottom, r.w, r.y + r.h - bottom), theme::BACKGROUND);
        }
        self.full = false;
        self.rows.clear();
        self.painted_top = self.top;
        self.painted_left = self.left;
        self.painted_cursor = cursor;
        self.painted_selection = selection;
    }

    fn paint_row(&mut self, c: &mut Canvas, row: usize) {
        let (cw, ch) = cell();
        let r = self.text_rect();
        let y = r.y + (row - self.top) as i32 * ch;
        let line_rect = Rect::new(r.x, y, r.w, ch);
        c.fill(line_rect, theme::BACKGROUND);
        let Some(line) = self.lines.get(row) else {
            return;
        };
        c.clip(line_rect);
        if let Some((from, to)) = selected(self.selection(), row) {
            let from = cells_to(line, from);
            let to = to.map_or(cells_to(line, line.len()) + 1, |at| cells_to(line, at));
            c.fill(Rect::new(r.x + (from - self.left) * cw, y, (to - from) * cw, ch), theme::SELECTION);
        }
        c.text(r.x - self.left * cw, y, theme::TEXT, &shown(line));
        c.unclip();
        if self.focused && row == self.cursor.row {
            if let Some(cursor) = self.ime_rect() {
                c.fill(cursor, theme::TEXT);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: Key) -> Event {
        Event::Key { key, mods: Mods::default(), text: None }
    }

    fn ctrl(c: char) -> Event {
        Event::Key { key: Key::Char(c), mods: Mods { ctrl: true, ..Mods::default() }, text: None }
    }

    fn typed(s: &str) -> Event {
        Event::Key { key: Key::Char(s.chars().next().unwrap()), mods: Mods::default(), text: Some(s.into()) }
    }

    fn editor(text: &str) -> Editor {
        let mut e = Editor::new(text);
        e.place(Rect::new(0, 0, 400, 17 * 10));
        e.set_focused(true);
        e
    }

    #[test]
    fn editing_selection_clipboard_and_undo() {
        let mut e = editor("hello\nworld");
        let mut cx = Context::default();
        e.event(&key(Key::End), &mut cx);
        e.event(&typed("!"), &mut cx);
        e.event(&key(Key::Enter), &mut cx);
        e.event(&Event::Input("中文".into()), &mut cx);
        assert_eq!(e.text(), "hello!\n中文\nworld");
        assert_eq!(e.position(), (2, 3));
        e.event(&ctrl('a'), &mut cx);
        e.event(&ctrl('c'), &mut cx);
        assert_eq!(cx.copy.as_deref(), Some("hello!\n中文\nworld"));
        e.event(&key(Key::Backspace), &mut cx);
        assert_eq!(e.text(), "");
        e.event(&ctrl('z'), &mut cx);
        assert_eq!(e.text(), "hello!\n中文\nworld");
        e.event(&ctrl('z'), &mut cx);
        e.event(&ctrl('z'), &mut cx);
        assert_eq!(e.text(), "hello!\nworld");
        e.event(&ctrl('y'), &mut cx);
        assert_eq!(e.text(), "hello!\n\nworld");
        assert!(e.modified());
        assert!(e.find_next("world"));
        assert_eq!(e.selected_text().as_deref(), Some("world"));
        assert!(e.find_next("hel"));
        assert_eq!(e.position(), (1, 4));
        assert!(!e.find_next("absent"));
    }

    #[test]
    fn tabs_and_wide_characters_map_to_cells() {
        assert_eq!(cells_to("\tx", 1), 8);
        assert_eq!(cells_to("ab\tx", 3), 8);
        assert_eq!(cells_to("中x", 3), 2);
        assert_eq!(at_cells("中文", 1), 0);
        assert_eq!(at_cells("中文", 2), 3);
        assert_eq!(shown("a\tb"), "a       b");
    }

    #[test]
    fn scrolling_down_one_line_is_one_copy_and_one_line_of_text() {
        let text: Vec<String> = (0..100).map(|i| format!("line {i}")).collect();
        let mut e = editor(&text.join("\n"));
        let mut c = Canvas::new(400, 170);
        e.paint(&mut c);
        let _ = c.take();
        let mut cx = Context::default();
        for _ in 0..10 {
            e.event(&key(Key::Down), &mut cx);
        }
        e.paint(&mut c);
        let (ops, dirty) = c.take();
        assert_eq!(dirty, None);
        let copies = ops.iter().filter(|o| matches!(o, rdproto::draw::Op::Copy { .. })).count();
        let texts: Vec<_> = ops.iter().filter_map(|o| match o {
            rdproto::draw::Op::Text { text, .. } => Some(text.as_str()),
            _ => None,
        }).collect();
        assert_eq!(copies, 1, "{ops:?}");
        assert_eq!(texts, ["line 10"]);
    }
}
