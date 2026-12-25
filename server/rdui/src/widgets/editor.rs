// SPDX-License-Identifier: Apache-2.0
//! A plain-text editing area: the notepad's core. Tabs show as spaces to
//! the next multiple of 8 cells. Long lines scroll sideways or wrap.
//!
//! Painting compares what each visible row should look like with what it
//! shows. A block of rows that moved goes as one COPY, and a changed row is
//! drawn from its first changed cell, so typing costs a few dozen bytes.
use super::field::{next, prev, word_at, word_left, word_right};
use super::{Scrollbar, GAP, PAPER, SCROLLBAR};
use crate::{cell, fit, moved, theme, width, Button as MouseButton, Canvas, Color, Context, Event, Key, Mods, Rect};
use std::ops::Range;

const TAB: i32 = 8;
/// Undo steps kept.
const UNDO: usize = 1000;
/// Matches counted, so a search of a large file stays quick.
const COUNT: usize = 9999;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Pos {
    row: usize,
    /// A byte offset on a character boundary.
    at: usize,
}

/// `removed` at `pos` became `inserted`.
#[derive(Clone, Debug)]
struct Edit {
    pos: Pos,
    removed: String,
    inserted: String,
}

/// What one Undo takes back.
#[derive(Clone, Debug)]
struct Step {
    edits: Vec<Edit>,
    before: (Pos, Option<Pos>),
    after: (Pos, Option<Pos>),
}

/// What to look for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Find {
    pub needle: String,
    pub case: bool,
    /// Only whole words.
    pub word: bool,
}

impl Find {
    /// The end of a match that starts at `at`.
    fn matches(&self, line: &str, at: usize) -> Option<usize> {
        let mut end = at;
        let mut rest = line[at..].chars();
        for wanted in self.needle.chars() {
            let c = rest.next()?;
            if c != wanted && (self.case || !c.to_lowercase().eq(wanted.to_lowercase())) {
                return None;
            }
            end += c.len_utf8();
        }
        let part = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        let split = |i: usize| !(part(line[..i].chars().next_back()) && part(line[i..].chars().next()));
        (end > at && (!self.word || split(at) && split(end))).then_some(end)
    }

    /// The first match in `line` that starts at `from` or later.
    fn first(&self, line: &str, from: usize) -> Option<Range<usize>> {
        line[from..].char_indices().find_map(|(i, _)| Some(from + i..self.matches(line, from + i)?))
    }

    fn all<'a>(&'a self, line: &'a str) -> impl Iterator<Item = Range<usize>> + 'a {
        let mut from = 0;
        std::iter::from_fn(move || {
            let found = self.first(line, from)?;
            from = found.end;
            Some(found)
        })
    }
}

/// What a visible row shows. Offsets are in cells from the view's left.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
struct Look {
    /// The line's number, on its first row, if they show.
    number: usize,
    text: String,
    selected: Option<(i32, i32)>,
    matches: Vec<(i32, i32)>,
    cursor: Option<i32>,
    current: bool,
}

pub struct Editor {
    pub rect: Rect,
    pub focused: bool,
    lines: Vec<String>,
    /// With wrapping, how many rows each line takes.
    heights: Vec<u32>,
    wrap: bool,
    numbers: bool,
    cursor: Pos,
    anchor: Option<Pos>,
    /// The cell the cursor keeps when moving up and down.
    goal: Option<i32>,
    /// The first row shown, counting wrapped ones.
    top: usize,
    left: i32,
    dragging: bool,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// How many steps were done when the text was saved.
    saved: Option<usize>,
    find: Option<Find>,
    scrollbar: Scrollbar,
    /// The rows as painted; none when everything must be.
    painted: Vec<Look>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorAction {
    /// The text changed.
    Changed,
    /// Only the cursor, the selection or the view moved.
    Moved,
}

/// The cells `line[..at]` takes, with tabs expanded.
fn cells_to(line: &str, at: usize) -> i32 {
    let s = rddraw::strike();
    line[..at].chars().fold(0, |x, c| if c == '\t' { (x / TAB + 1) * TAB } else { x + s.cells(c) as i32 })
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

/// The cells `from..from + columns` of a drawn line.
fn view(text: &str, from: i32, columns: i32) -> String {
    let (skipped, cells) = fit(text, from);
    let rest = &text[skipped.len()..];
    // Half of a wide character at the left edge is a blank.
    if cells < from && !rest.is_empty() {
        let rest = &rest[next(rest, 0)..];
        return format!(" {}", fit(rest, columns - 1).0);
    }
    fit(rest, columns).0.to_owned()
}

/// Where a line's rows start, wrapped to `columns`: after a blank if there
/// is one in the row's second half. A blank that doesn't fit ends its row.
fn breaks(line: &str, columns: i32) -> Vec<usize> {
    let s = rddraw::strike();
    let mut starts = vec![0];
    let (mut x, mut start, mut blank) = (0, 0, None);
    for (i, c) in line.char_indices() {
        let w = if c == '\t' { (x / TAB + 1) * TAB - x } else { s.cells(c) as i32 };
        if x + w > columns && (c == ' ' || c == '\t') {
            if i + 1 < line.len() {
                starts.push(i + 1);
            }
            (x, start, blank) = (0, i + 1, None);
            continue;
        }
        if x + w > columns && i > start {
            let at = blank.filter(|&(_, cells)| cells * 2 > columns).map_or(i, |(b, _)| b);
            starts.push(at);
            x = cells_to(&line[at..i], i - at);
            (start, blank) = (at, None);
        }
        x += w;
        if c == ' ' || c == '\t' || s.cells(c) == 2 {
            blank = Some((i + c.len_utf8(), x));
        }
    }
    starts
}

impl Editor {
    pub fn new(text: &str) -> Self {
        let lines: Vec<String> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l).to_string()).collect();
        Self {
            rect: Rect::default(),
            focused: false,
            lines,
            heights: Vec::new(),
            wrap: false,
            numbers: false,
            cursor: Pos { row: 0, at: 0 },
            anchor: None,
            goal: None,
            top: 0,
            left: 0,
            dragging: false,
            undo: Vec::new(),
            redo: Vec::new(),
            saved: Some(0),
            find: None,
            scrollbar: Scrollbar::default(),
            painted: Vec::new(),
        }
    }

    /// The whole text, lines joined by `\n`.
    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    /// Whether the text differs from the saved one. Undoing back to it doesn't.
    pub fn modified(&self) -> bool {
        self.saved != Some(self.undo.len())
    }

    pub fn set_saved(&mut self) {
        self.saved = Some(self.undo.len());
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// The cursor's line and column, from 1, for a status bar.
    pub fn position(&self) -> (usize, usize) {
        (self.cursor.row + 1, self.lines[self.cursor.row][..self.cursor.at].chars().count() + 1)
    }

    /// The selection's characters and lines.
    pub fn selected_size(&self) -> Option<(usize, usize)> {
        let (a, b) = self.selection()?;
        Some((self.slice(a, b).chars().count(), b.row - a.row + 1))
    }

    /// The selected text if it is within one line, to search for.
    pub fn selected_word(&self) -> Option<String> {
        self.selection().filter(|(a, b)| a.row == b.row).map(|(a, b)| self.slice(a, b))
    }

    pub fn place(&mut self, r: Rect) {
        self.rect = r;
        self.scrollbar.place(Rect::new(r.x + r.w - SCROLLBAR, r.y + 2, SCROLLBAR, r.h - 4));
        self.painted.clear();
        self.measure();
    }

    pub fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
    }

    pub fn set_numbers(&mut self, numbers: bool) {
        self.numbers = numbers;
        self.painted.clear();
        self.measure();
    }

    pub fn set_wrap(&mut self, wrap: bool) {
        let first = self.line_at(self.top).0;
        self.wrap = wrap;
        self.left = 0;
        self.painted.clear();
        self.measure();
        self.top = self.row_of(first);
        self.reveal();
    }

    /// Highlights every match, or none.
    pub fn set_find(&mut self, find: Option<Find>) {
        self.find = find.filter(|f| !f.needle.is_empty());
    }

    /// Counts each line's rows again, for a new width.
    fn measure(&mut self) {
        let columns = self.columns();
        self.heights = if self.wrap { self.lines.iter().map(|l| breaks(l, columns).len() as u32).collect() } else { Vec::new() };
        self.top = self.top.min(self.last_top());
    }

    fn row_count(&self) -> usize {
        if self.wrap { self.heights.iter().map(|&h| h as usize).sum() } else { self.lines.len() }
    }

    /// The first row of a line.
    fn row_of(&self, line: usize) -> usize {
        if self.wrap { self.heights[..line].iter().map(|&h| h as usize).sum() } else { line }
    }

    /// The line a row belongs to, and which of the line's rows it is.
    fn line_at(&self, row: usize) -> (usize, usize) {
        if !self.wrap {
            return (row.min(self.lines.len() - 1), 0);
        }
        let mut left = row;
        for (line, &height) in self.heights.iter().enumerate() {
            if left < height as usize {
                return (line, left);
            }
            left -= height as usize;
        }
        let last = self.lines.len() - 1;
        (last, self.heights[last] as usize - 1)
    }

    /// The part of `line` its row `part` shows.
    fn part(&self, line: usize, part: usize) -> Range<usize> {
        let text = &self.lines[line];
        if !self.wrap {
            return 0..text.len();
        }
        let starts = breaks(text, self.columns());
        starts[part.min(starts.len() - 1)]..starts.get(part + 1).copied().unwrap_or(text.len())
    }

    /// The row and the cell in it where `pos` is.
    fn locate(&self, pos: Pos) -> (usize, i32) {
        let line = &self.lines[pos.row];
        if !self.wrap {
            return (pos.row, cells_to(line, pos.at));
        }
        let starts = breaks(line, self.columns());
        let part = starts.iter().rposition(|&s| s <= pos.at).unwrap_or(0);
        (self.row_of(pos.row) + part, cells_to(&line[starts[part]..], pos.at - starts[part]))
    }

    /// The position nearest to cell `x` of a row.
    fn place_in(&self, row: usize, x: i32) -> Pos {
        let (line, part) = self.line_at(row);
        let range = self.part(line, part);
        let text = &self.lines[line][range.clone()];
        let mut at = range.start + at_cells(text, x);
        // A wrapped row's end belongs to the next row.
        if at == range.end && range.end < self.lines[line].len() {
            at = prev(&self.lines[line], at).max(range.start);
        }
        Pos { row: line, at }
    }

    fn gutter(&self) -> i32 {
        if self.numbers { (self.lines.len().to_string().len().max(3) as i32 + 2) * cell().0 } else { 0 }
    }

    fn text_rect(&self) -> Rect {
        let left = GAP + 2 + self.gutter();
        Rect::new(self.rect.x + left, self.rect.y + 4, self.rect.w - SCROLLBAR - left, self.rect.h - 4)
    }

    fn visible_rows(&self) -> usize {
        (self.text_rect().h / cell().1).max(1) as usize
    }

    fn columns(&self) -> i32 {
        (self.text_rect().w / cell().0).max(2)
    }

    fn last_top(&self) -> usize {
        self.row_count().saturating_sub(self.visible_rows())
    }

    pub fn ime_rect(&self) -> Option<Rect> {
        let (cw, ch) = cell();
        let r = self.text_rect();
        let (row, x) = self.locate(self.cursor);
        let row = row.checked_sub(self.top)?;
        let x = x - self.left;
        (self.focused && row < self.visible_rows() && (0..=self.columns()).contains(&x))
            .then(|| Rect::new(r.x + x * cw, r.y + row as i32 * ch, 2, ch))
    }

    /// Selects the next or the previous match, wrapping around the end.
    pub fn find(&mut self, find: &Find, forward: bool) -> bool {
        if find.needle.is_empty() {
            return false;
        }
        let (start, end) = self.selection().unwrap_or((self.cursor, self.cursor));
        let n = self.lines.len();
        for i in 0..=n {
            let row = if forward { (end.row + i) % n } else { (start.row + n - i % n) % n };
            let line = &self.lines[row];
            let found = if forward {
                let from = if i == 0 { end.at } else { 0 };
                find.first(line, from).filter(|m| i < n || m.start < end.at)
            } else {
                let before = |m: &Range<usize>| if i == 0 { m.end <= start.at } else { i < n || m.end > start.at };
                find.all(line).filter(before).last()
            };
            if let Some(m) = found {
                self.anchor = Some(Pos { row, at: m.start });
                self.cursor = Pos { row, at: m.end };
                self.goal = None;
                self.reveal();
                return true;
            }
        }
        false
    }

    /// Selects the match where the selection starts, or the next one, while
    /// what to look for is being typed.
    pub fn find_here(&mut self, find: &Find) -> bool {
        if let Some((start, _)) = self.selection() {
            self.cursor = start;
        }
        self.anchor = None;
        self.find(find, true)
    }

    /// Which match is selected, from 1 (0 for none), and how many there are.
    pub fn count(&self, find: &Find) -> (usize, usize) {
        let selected = self.selection().unwrap_or((self.cursor, self.cursor)).0;
        let (mut which, mut total) = (0, 0);
        for (row, line) in self.lines.iter().enumerate() {
            for m in find.all(line) {
                total += 1;
                if (Pos { row, at: m.start }) == selected && self.anchor.is_some() {
                    which = total;
                }
                if total >= COUNT {
                    return (which, total);
                }
            }
        }
        (which, total)
    }

    /// Replaces the selected match, and selects the next one.
    pub fn replace(&mut self, find: &Find, with: &str) -> bool {
        let matched = self.selection().is_some_and(|(a, b)| a.row == b.row && find.matches(&self.lines[a.row], a.at) == Some(b.at));
        if matched {
            self.begin();
            let (a, b) = self.selection().unwrap();
            self.cursor = self.edit(a, b, with);
            self.anchor = None;
            self.finish();
        }
        self.find(find, true) || matched
    }

    /// Replaces every match in one step; returns how many there were.
    pub fn replace_all(&mut self, find: &Find, with: &str) -> usize {
        if find.needle.is_empty() {
            return 0;
        }
        self.begin();
        let mut count = 0;
        // From the end, so earlier positions stay right.
        for row in (0..self.lines.len()).rev() {
            let found: Vec<_> = find.all(&self.lines[row]).collect();
            for m in found.into_iter().rev() {
                self.edit(Pos { row, at: m.start }, Pos { row, at: m.end }, with);
                count += 1;
            }
        }
        self.cursor = self.clamp(self.cursor);
        self.anchor = None;
        self.finish();
        self.reveal();
        count
    }

    /// Goes to a line, from 1.
    pub fn go_to(&mut self, line: usize) {
        self.move_to(Pos { row: line.clamp(1, self.lines.len()) - 1, at: 0 }, false);
        self.goal = None;
        let rows = self.visible_rows();
        self.top = self.row_of(self.cursor.row).saturating_sub(rows / 3).min(self.last_top());
    }

    fn clamp(&self, pos: Pos) -> Pos {
        let row = pos.row.min(self.lines.len() - 1);
        let mut at = pos.at.min(self.lines[row].len());
        while !self.lines[row].is_char_boundary(at) {
            at -= 1;
        }
        Pos { row, at }
    }

    fn selection(&self) -> Option<(Pos, Pos)> {
        let a = self.anchor?;
        (a != self.cursor).then(|| (a.min(self.cursor), a.max(self.cursor)))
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

    /// Puts `text` in place of `a..b`; returns where it ends.
    fn replace_range(&mut self, a: Pos, b: Pos, text: &str) -> Pos {
        let tail = self.lines[b.row][b.at..].to_string();
        let mut fresh: Vec<String> = text.split('\n').map(str::to_string).collect();
        fresh[0].insert_str(0, &self.lines[a.row][..a.at]);
        let end = Pos { row: a.row + fresh.len() - 1, at: fresh.last().unwrap().len() };
        fresh.last_mut().unwrap().push_str(&tail);
        if self.wrap {
            let columns = self.columns();
            self.heights.splice(a.row..=b.row, fresh.iter().map(|l| breaks(l, columns).len() as u32));
        }
        self.lines.splice(a.row..=b.row, fresh);
        end
    }

    /// Starts an undo step; `edit` adds to it until `finish`.
    fn begin(&mut self) {
        self.undo.push(Step { edits: Vec::new(), before: (self.cursor, self.anchor), after: (self.cursor, None) });
    }

    fn edit(&mut self, a: Pos, b: Pos, text: &str) -> Pos {
        let removed = self.slice(a, b);
        let end = self.replace_range(a, b, text);
        self.undo.last_mut().expect("a step").edits.push(Edit { pos: a, removed, inserted: text.into() });
        end
    }

    /// Ends the step, joining it to the last one if both are the same
    /// typing or deleting, up to the end of a word.
    fn finish(&mut self) {
        let mut step = self.undo.pop().expect("a step");
        if step.edits.iter().all(|e| e.removed == e.inserted) {
            return;
        }
        step.after = (self.cursor, self.anchor);
        self.redo.clear();
        self.goal = None;
        if self.saved.is_some_and(|s| s > self.undo.len()) {
            self.saved = None;
        }
        let at_saved = self.saved == Some(self.undo.len());
        if let (false, Some(last), [new]) = (at_saved, self.undo.last_mut(), step.edits.as_slice()) {
            if let [old] = last.edits.as_mut_slice() {
                let plain = |s: &str| !s.contains('\n');
                let typed = new.removed.is_empty() && old.removed.is_empty() && plain(&new.inserted) && plain(&old.inserted)
                    && !old.inserted.ends_with(' ') && new.pos == Self::end_of(old.pos, &old.inserted);
                let erased = new.inserted.is_empty() && old.inserted.is_empty() && plain(&new.removed) && plain(&old.removed)
                    && new.pos.row == old.pos.row && new.pos.at + new.removed.len() == old.pos.at;
                if typed {
                    old.inserted.push_str(&new.inserted);
                } else if erased {
                    old.removed.insert_str(0, &new.removed);
                    old.pos = new.pos;
                }
                if typed || erased {
                    last.after = step.after;
                    return;
                }
            }
        }
        self.undo.push(step);
        if self.undo.len() > UNDO {
            self.undo.remove(0);
            self.saved = self.saved.and_then(|s| s.checked_sub(1));
        }
    }

    fn end_of(pos: Pos, text: &str) -> Pos {
        match text.rfind('\n') {
            None => Pos { row: pos.row, at: pos.at + text.len() },
            Some(i) => Pos { row: pos.row + text.matches('\n').count(), at: text.len() - i - 1 },
        }
    }

    fn undo_step(&mut self, redo: bool) {
        let Some(step) = (if redo { self.redo.pop() } else { self.undo.pop() }) else {
            return;
        };
        if redo {
            for e in &step.edits {
                self.replace_range(e.pos, Self::end_of(e.pos, &e.removed), &e.inserted);
            }
            (self.cursor, self.anchor) = step.after;
            self.undo.push(step);
        } else {
            for e in step.edits.iter().rev() {
                self.replace_range(e.pos, Self::end_of(e.pos, &e.inserted), &e.removed);
            }
            (self.cursor, self.anchor) = step.before;
            self.redo.push(step);
        }
        self.goal = None;
    }

    /// Types or pastes `text` over the selection.
    pub fn insert(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let (a, b) = self.selection().unwrap_or((self.cursor, self.cursor));
        self.begin();
        self.cursor = self.edit(a, b, &text);
        self.anchor = None;
        self.finish();
    }

    /// The selected lines, or the cursor's. A selection that ends at a
    /// line's start leaves that line out.
    fn chosen_lines(&self) -> (usize, usize) {
        let (a, b) = self.selection().unwrap_or((self.cursor, self.cursor));
        (a.row, if b.at == 0 && b.row > a.row { b.row - 1 } else { b.row })
    }

    /// What Tab inserts: a tab, or as many spaces as the text indents by.
    fn unit(&self) -> String {
        let blanks = |l: &String| l.len() - l.trim_start_matches(' ').len();
        let mut spaces = 0;
        for line in self.lines.iter().take(2000).filter(|l| !l.trim().is_empty()) {
            if line.starts_with('\t') {
                return "\t".into();
            }
            if blanks(line) > 1 && (spaces == 0 || blanks(line) < spaces) {
                spaces = blanks(line);
            }
        }
        if spaces == 0 { "\t".into() } else { " ".repeat(spaces.min(8)) }
    }

    fn indent(&mut self, back: bool) {
        let unit = self.unit();
        let several = self.selection().is_some_and(|(a, b)| a.row != b.row);
        if !back && !several {
            return self.insert(&unit);
        }
        let (first, last) = self.chosen_lines();
        let (cursor, anchor) = (self.cursor, self.anchor);
        self.begin();
        let mut shift = vec![0isize; last - first + 1];
        for row in first..=last {
            let start = Pos { row, at: 0 };
            let line = &self.lines[row];
            if back {
                let blanks = line.len() - line.trim_start_matches(' ').len();
                let n = if line.starts_with('\t') { 1 } else { blanks.min(unit.len().max(1)).min(if unit == "\t" { 8 } else { unit.len() }) };
                self.edit(start, Pos { row, at: n }, "");
                shift[row - first] = -(n as isize);
            } else if !line.is_empty() {
                self.edit(start, start, &unit);
                shift[row - first] = unit.len() as isize;
            }
        }
        let moved = |p: Pos| match p.row.checked_sub(first).and_then(|i| shift.get(i)) {
            Some(&by) if p.at > 0 => Pos { at: p.at.saturating_add_signed(by), ..p },
            _ => p,
        };
        (self.cursor, self.anchor) = (moved(cursor), anchor.map(moved));
        self.finish();
    }

    /// Swaps the chosen lines with the one above or below.
    fn move_lines(&mut self, down: bool) {
        let (first, last) = self.chosen_lines();
        if down && last + 1 >= self.lines.len() || !down && first == 0 {
            return;
        }
        let (from, to) = if down { (first, last + 1) } else { (first - 1, last) };
        let mut lines = self.lines[from..=to].to_vec();
        if down { lines.rotate_right(1) } else { lines.rotate_left(1) }
        let end = Pos { row: to, at: self.lines[to].len() };
        let (cursor, anchor) = (self.cursor, self.anchor);
        self.begin();
        self.edit(Pos { row: from, at: 0 }, end, &lines.join("\n"));
        let by = |p: Pos| self.clamp(Pos { row: if down { p.row + 1 } else { p.row - 1 }, ..p });
        let (cursor, anchor) = (by(cursor), anchor.map(by));
        (self.cursor, self.anchor) = (cursor, anchor);
        self.finish();
    }

    fn duplicate(&mut self) {
        let (first, last) = self.chosen_lines();
        let end = Pos { row: last, at: self.lines[last].len() };
        let text = format!("\n{}", self.lines[first..=last].join("\n"));
        let down = |p: Pos| Pos { row: p.row + last - first + 1, ..p };
        let (cursor, anchor) = (down(self.cursor), self.anchor.map(down));
        self.begin();
        self.edit(end, end, &text);
        (self.cursor, self.anchor) = (cursor, anchor);
        self.finish();
    }

    fn delete_lines(&mut self) {
        let (first, last) = self.chosen_lines();
        let end = self.lines.len() - 1;
        let (a, b) = if last < end {
            (Pos { row: first, at: 0 }, Pos { row: last + 1, at: 0 })
        } else if first > 0 {
            (Pos { row: first - 1, at: self.lines[first - 1].len() }, Pos { row: last, at: self.lines[last].len() })
        } else {
            (Pos { row: 0, at: 0 }, Pos { row: last, at: self.lines[last].len() })
        };
        self.begin();
        self.edit(a, b, "");
        self.cursor = self.clamp(Pos { row: first, at: 0 });
        self.anchor = None;
        self.finish();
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
        let (row, x) = self.locate(self.cursor);
        let goal = *self.goal.get_or_insert(x);
        let to = row.saturating_add_signed(rows).min(self.row_count() - 1);
        // Past the first or the last row, the line's end.
        let pos = if to == row && rows < 0 {
            Pos { row: 0, at: 0 }
        } else if to == row && rows > 0 {
            Pos { row: self.cursor.row, at: self.lines[self.cursor.row].len() }
        } else {
            self.place_in(to, goal)
        };
        self.move_to(pos, select);
    }

    fn point(&self, x: i32, y: i32) -> Pos {
        let ((cw, ch), r) = (cell(), self.text_rect());
        let row = self.top as i32 + (y - r.y).div_euclid(ch);
        self.place_in(row.clamp(0, self.row_count() as i32 - 1) as usize, (x - r.x).max(0) / cw + self.left)
    }

    fn step(&self, right: bool, word: bool) -> Pos {
        let (p, line) = (self.cursor, &self.lines[self.cursor.row]);
        match right {
            true if p.at < line.len() => Pos { at: if word { word_right(line, p.at) } else { next(line, p.at) }, ..p },
            true if p.row + 1 < self.lines.len() => Pos { row: p.row + 1, at: 0 },
            false if p.at > 0 => Pos { at: if word { word_left(line, p.at) } else { prev(line, p.at) }, ..p },
            false if p.row > 0 => Pos { row: p.row - 1, at: self.lines[p.row - 1].len() },
            _ => p,
        }
    }

    fn erase(&mut self, right: bool, word: bool) {
        let (a, b) = self.selection().unwrap_or_else(|| {
            let to = self.step(right, word);
            (to.min(self.cursor), to.max(self.cursor))
        });
        self.begin();
        self.cursor = self.edit(a, b, "");
        self.anchor = None;
        self.finish();
    }

    pub fn event(&mut self, e: &Event, cx: &mut Context) -> Option<EditorAction> {
        self.scrollbar.set(self.top, self.visible_rows(), self.row_count());
        if let Some(top) = self.scrollbar.event(e) {
            self.top = top;
            return Some(EditorAction::Moved);
        }
        if self.scrollbar.grabbed() {
            return None;
        }
        let state = |s: &Self| (s.undo.len(), s.redo.len(), s.undo.last().map(|u| (u.edits.len(), u.after.0)));
        let before = state(self);
        match e {
            Event::Key { key, mods, text } if self.focused => self.key(*key, *mods, text.as_deref(), cx)?,
            Event::Paste(t) | Event::Input(t) if self.focused => self.insert(t),
            Event::Down { x, y, button: MouseButton::Left, clicks, mods } if self.rect.contains(*x, *y) => {
                let pos = self.point(*x, *y);
                let line = |row: usize| if row + 1 < self.lines.len() { Pos { row: row + 1, at: 0 } } else { Pos { row, at: self.lines[row].len() } };
                if *x < self.text_rect().x - GAP && self.numbers || *clicks == 3 {
                    let end = line(pos.row);
                    self.move_to(Pos { row: pos.row, at: 0 }, false);
                    self.move_to(end, true);
                } else if *clicks == 2 {
                    let (a, b) = word_at(&self.lines[pos.row], pos.at);
                    self.move_to(Pos { at: a, ..pos }, false);
                    self.move_to(Pos { at: b, ..pos }, true);
                } else {
                    self.move_to(pos, mods.shift);
                    self.dragging = true;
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
            Event::Wheel { x, y, lines, mods } if self.rect.contains(*x, *y) => {
                if mods.shift && !self.wrap {
                    self.left = (self.left + lines * 3).max(0);
                } else {
                    self.top = (self.top as isize + *lines as isize).clamp(0, self.last_top() as isize) as usize;
                }
                return Some(EditorAction::Moved);
            }
            _ => return None,
        }
        self.reveal();
        Some(if before == state(self) { EditorAction::Moved } else { EditorAction::Changed })
    }

    fn key(&mut self, key: Key, m: Mods, text: Option<&str>, cx: &mut Context) -> Option<()> {
        let page = self.visible_rows() as isize;
        let end = Pos { row: self.lines.len() - 1, at: self.lines.last().map_or(0, String::len) };
        let mut keep_goal = false;
        match key {
            Key::Up | Key::Down if m.alt => self.move_lines(key == Key::Down),
            Key::Up | Key::Down if m.ctrl => {
                self.top = if key == Key::Up { self.top.saturating_sub(1) } else { (self.top + 1).min(self.last_top()) };
                return None;
            }
            Key::Left | Key::Right => {
                let right = key == Key::Right;
                let to = match self.selection().filter(|_| !m.shift && !m.ctrl) {
                    Some((a, b)) => if right { b } else { a },
                    None => self.step(right, m.ctrl),
                };
                self.move_to(to, m.shift);
            }
            Key::Up | Key::Down | Key::PageUp | Key::PageDown => {
                keep_goal = true;
                self.vertical(match key { Key::Up => -1, Key::Down => 1, Key::PageUp => -page, _ => page }, m.shift);
            }
            Key::Home if m.ctrl => self.move_to(Pos { row: 0, at: 0 }, m.shift),
            Key::End if m.ctrl => self.move_to(end, m.shift),
            // The first character, then the margin.
            Key::Home => {
                let (row, _) = self.locate(self.cursor);
                let (line, part) = self.line_at(row);
                let start = self.part(line, part).start;
                let text = &self.lines[line];
                let blanks = if start == 0 { text.len() - text.trim_start().len() } else { start };
                let at = if self.cursor.at == blanks { start } else { blanks };
                self.move_to(Pos { row: line, at }, m.shift);
            }
            Key::End => {
                let (row, _) = self.locate(self.cursor);
                self.move_to(self.place_in(row, i32::MAX), m.shift);
            }
            Key::Backspace => self.erase(false, m.ctrl),
            Key::Delete => self.erase(true, m.ctrl),
            Key::Enter => {
                // The next line starts under this one.
                let line = &self.lines[self.cursor.row][..self.cursor.at];
                let blanks = &line[..line.len() - line.trim_start_matches([' ', '\t']).len()];
                self.insert(&format!("\n{blanks}"));
            }
            Key::Tab if !m.ctrl => self.indent(m.shift),
            Key::Char('a') if m.ctrl => {
                self.anchor = Some(Pos { row: 0, at: 0 });
                self.cursor = end;
                return Some(());
            }
            Key::Char('c') if m.ctrl => cx.copy = self.selection().map(|(a, b)| self.slice(a, b)),
            Key::Char('x') if m.ctrl => {
                if let Some((a, b)) = self.selection() {
                    cx.copy = Some(self.slice(a, b));
                    self.erase(false, false);
                }
            }
            Key::Char('v') if m.ctrl => cx.paste = true,
            Key::Char('z') if m.ctrl => self.undo_step(m.shift),
            Key::Char('y') if m.ctrl => self.undo_step(true),
            Key::Char('d') if m.ctrl => self.duplicate(),
            Key::Char('k') if m.ctrl && m.shift => self.delete_lines(),
            _ if !m.ctrl && !m.alt => match text {
                Some(t) if !t.chars().any(char::is_control) => self.insert(t),
                _ => return None,
            },
            _ => return None,
        }
        if !keep_goal {
            self.goal = None;
        }
        Some(())
    }

    /// Scrolls so the cursor is in view.
    fn reveal(&mut self) {
        let rows = self.visible_rows();
        let (row, x) = self.locate(self.cursor);
        if row < self.top {
            self.top = row;
        } else if row >= self.top + rows {
            self.top = row + 1 - rows;
        }
        let columns = self.columns();
        if self.wrap {
            self.left = 0;
        } else if x < self.left {
            self.left = (x - columns / 4).max(0);
        } else if x >= self.left + columns {
            self.left = x - columns * 3 / 4;
        }
    }

    /// What each visible row shows.
    fn looks(&self) -> Vec<Look> {
        let columns = self.columns();
        let selection = self.selection();
        let (cursor_row, cursor_x) = self.locate(self.cursor);
        let count = self.row_count();
        let mut looks = Vec::with_capacity(self.visible_rows());
        let (mut line, mut part) = self.line_at(self.top.min(count - 1));
        let mut starts = if self.wrap { breaks(&self.lines[line], columns) } else { vec![0] };
        for row in self.top..(self.top + self.visible_rows()).min(count) {
            let text = &self.lines[line];
            let range = starts[part]..starts.get(part + 1).copied().unwrap_or(text.len());
            let segment = &text[range.clone()];
            // Cells of a byte range of the line, as this row shows them.
            let cells = |from: usize, to: usize| {
                let at = |i: usize| cells_to(segment, i.clamp(range.start, range.end) - range.start) - self.left;
                let (a, b) = (at(from).max(0), at(to).min(columns));
                (a < b).then_some((a, b))
            };
            let selected = selection.filter(|(a, b)| line >= a.row && line <= b.row).and_then(|(a, b)| {
                let from = if line == a.row { a.at } else { 0 };
                let to = if line == b.row { b.at } else { text.len() };
                // The newline counts as a cell.
                let newline = line < b.row && range.end == text.len();
                let mut span = cells(from, to);
                if newline {
                    let edge = cells_to(segment, segment.len()) - self.left;
                    let start = span.map_or(edge, |s| s.0);
                    span = (0..columns).contains(&edge).then_some((start, edge + 1)).or(span);
                }
                span
            });
            let matches = self.find.iter().flat_map(|f| f.all(text)).filter_map(|m| cells(m.start, m.end)).collect();
            let current = row == cursor_row;
            looks.push(Look {
                number: if part == 0 && self.numbers { line + 1 } else { 0 },
                text: view(&shown(segment), self.left, columns),
                selected,
                matches,
                cursor: (self.focused && current).then_some(cursor_x - self.left).filter(|x| (0..=columns).contains(x)),
                current: self.numbers && current,
            });
            part += 1;
            if part == starts.len() {
                (line, part) = (line + 1, 0);
                if self.wrap && line < self.lines.len() {
                    starts = breaks(&self.lines[line], columns);
                }
            }
        }
        looks
    }

    pub fn paint(&mut self, c: &mut Canvas) {
        let ((_, ch), r) = (cell(), self.text_rect());
        let rows = self.visible_rows();
        let mut looks = self.looks();
        looks.resize_with(rows, Look::default);
        if self.painted.len() != rows {
            c.fill(self.rect, theme::BACKGROUND);
            self.scrollbar.place(self.scrollbar.track);
            self.painted = vec![Look::default(); rows];
        } else {
            // Scrolling moves the numbers too. A new line moves only text.
            let mut block = moved(&self.painted, &looks).map(|b| (b, self.gutter()));
            if block.is_none() && self.numbers {
                let bare = |looks: &[Look]| -> Vec<Look> { looks.iter().map(|l| Look { number: 0, current: false, ..l.clone() }).collect() };
                block = moved(&bare(&self.painted), &bare(&looks)).map(|b| (b, 0));
            }
            if let Some(((from, to, count), gutter)) = block {
                let left = r.x - gutter;
                c.copy(Rect::new(left, r.y + from as i32 * ch, r.x + r.w - left, count as i32 * ch), 0, (to as i32 - from as i32) * ch);
                let kept = self.painted[from..from + count].to_vec();
                for (row, kept) in self.painted[to..to + count].iter_mut().zip(kept) {
                    let (number, current) = if gutter == 0 { (row.number, row.current) } else { (kept.number, kept.current) };
                    *row = Look { number, current, ..kept };
                }
            }
        }
        for (i, (old, new)) in self.painted.iter().zip(&looks).enumerate() {
            if old != new {
                self.paint_row(c, r.y + i as i32 * ch, old, new);
            }
        }
        self.painted = looks;
        self.scrollbar.set(self.top, rows, self.row_count());
        self.scrollbar.paint(c, PAPER, false);
    }

    fn paint_row(&self, c: &mut Canvas, y: i32, old: &Look, new: &Look) {
        let ((cw, ch), r) = (cell(), self.text_rect());
        if self.numbers && (old.number, old.current) != (new.number, new.current) {
            let gutter = Rect::new(r.x - self.gutter(), y, self.gutter(), ch);
            c.fill(gutter, theme::BACKGROUND);
            if new.number > 0 {
                let number = new.number.to_string();
                let ink = if new.current { theme::TEXT } else { theme::FAINT };
                c.text(r.x - (number.len() as i32 + 2) * cw, y, ink, &number);
            }
        }
        let Some((from, to)) = changed(old, new) else {
            return;
        };
        let columns = self.columns();
        // The cursor at the right edge takes two pixels of the margin.
        let end = if to >= columns { r.x + r.w } else { r.x + to * cw };
        c.fill(Rect::new(r.x + from * cw, y, end - r.x - from * cw, ch), theme::BACKGROUND);
        let mut mark = |(a, b): (i32, i32), color: Color| {
            let (a, b) = (a.max(from), b.min(to));
            if a < b {
                c.fill(Rect::new(r.x + a * cw, y, (b - a) * cw, ch), color);
            }
        };
        for &m in &new.matches {
            mark(m, theme::MATCH);
        }
        if let Some(s) = new.selected {
            mark(s, theme::SELECTION);
        }
        let (before, cells) = fit(&new.text, from);
        debug_assert_eq!(cells, from.min(width(&new.text)));
        c.text(r.x + from * cw, y, theme::TEXT, fit(&new.text[before.len()..], to - from).0);
        if let Some(x) = new.cursor {
            c.fill(Rect::new(r.x + x * cw, y, 2, ch), theme::TEXT);
        }
    }
}

/// The cells of a row to draw again: from the first that differs to the
/// last that either look has something in.
fn changed(old: &Look, new: &Look) -> Option<(i32, i32)> {
    let s = rddraw::strike();
    let mut from = i32::MAX;
    if old.text != new.text {
        let same = old.text.chars().zip(new.text.chars()).take_while(|(a, b)| a == b);
        from = same.map(|(c, _)| s.cells(c) as i32).sum();
    }
    let mut note = |a: Option<i32>, b: Option<i32>| {
        if a != b {
            from = from.min(a.unwrap_or(i32::MAX)).min(b.unwrap_or(i32::MAX));
        }
    };
    note(old.cursor, new.cursor);
    if old.selected != new.selected {
        let (a, b) = (old.selected.unwrap_or((i32::MAX, 0)), new.selected.unwrap_or((i32::MAX, 0)));
        // Spans that start together differ from the nearer end.
        note(Some(if a.0 == b.0 { a.1.min(b.1) } else { a.0.min(b.0) }), None);
    }
    if old.matches != new.matches {
        let first = |m: &[(i32, i32)]| m.first().map(|m| m.0);
        note(Some(first(&old.matches).unwrap_or(i32::MAX).min(first(&new.matches).unwrap_or(i32::MAX))), None);
    }
    if from == i32::MAX {
        return None;
    }
    // Don't split a wide character that both looks share.
    let mut x = 0;
    for c in new.text.chars() {
        let w = s.cells(c) as i32;
        if x + w > from {
            break;
        }
        x += w;
    }
    let from = if x < from && x + 2 > from && x < width(&new.text) { x } else { from };
    let end = |l: &Look| width(&l.text).max(l.cursor.map_or(0, |x| x + 1)).max(l.selected.map_or(0, |s| s.1));
    // When only a mark moved, the text after it stays.
    let to = if old.text == new.text && old.matches == new.matches {
        let cursors = [old.cursor, new.cursor].into_iter().flatten().max().map_or(0, |x| x + 1);
        let cursors = if old.cursor == new.cursor { 0 } else { cursors };
        let marks = match (old.selected, new.selected) {
            (a, b) if a == b => 0,
            (Some(a), Some(b)) if a.1 == b.1 => a.0.max(b.0),
            (a, b) => a.map_or(0, |s| s.1).max(b.map_or(0, |s| s.1)),
        };
        cursors.max(marks)
    } else {
        end(old).max(end(new))
    };
    // Nor one at the end.
    let mut x = 0;
    for c in new.text.chars() {
        if x >= to {
            break;
        }
        x += s.cells(c) as i32;
    }
    Some((from, to.max(x)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rdproto::draw::Op;

    fn key(key: Key) -> Event {
        Event::Key { key, mods: Mods::default(), text: None }
    }

    fn with(key: Key, ctrl: bool, shift: bool, alt: bool) -> Event {
        Event::Key { key, mods: Mods { ctrl, shift, alt }, text: None }
    }

    fn ctrl(c: char) -> Event {
        with(Key::Char(c), true, false, false)
    }

    fn typed(s: &str) -> Event {
        Event::Key { key: Key::Char(s.chars().next().unwrap()), mods: Mods::default(), text: Some(s.into()) }
    }

    fn editor(text: &str) -> Editor {
        let mut e = Editor::new(text);
        e.place(Rect::new(0, 0, 400, 17 * 10 + 4));
        e.set_focused(true);
        e
    }

    fn find(needle: &str) -> Find {
        Find { needle: needle.into(), ..Find::default() }
    }

    /// Partial painting must give what painting everything would.
    fn check(e: &mut Editor, c: &mut Canvas) {
        e.paint(c);
        let mut fresh = Canvas::new(400, 174);
        let painted = std::mem::take(&mut e.painted);
        e.paint(&mut fresh);
        assert_eq!(painted, e.painted);
        assert!(c.raw() == fresh.raw(), "partial paint differs: {:?}", e.position());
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
        assert_eq!(e.selected_size(), Some((15, 3)));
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
    }

    #[test]
    fn undo_restores_a_typed_over_selection_in_one_step_and_knows_the_saved_text() {
        let mut e = editor("one two");
        let mut cx = Context::default();
        e.event(&with(Key::End, false, true, false), &mut cx);
        e.event(&typed("x"), &mut cx);
        assert_eq!(e.text(), "x");
        e.event(&ctrl('z'), &mut cx);
        assert_eq!((e.text().as_str(), e.modified()), ("one two", false));
        assert_eq!(e.selected_word().as_deref(), Some("one two"));
        e.event(&key(Key::End), &mut cx);
        for t in ["a", "b"] {
            e.event(&typed(t), &mut cx);
        }
        e.set_saved();
        e.event(&typed("c"), &mut cx);
        assert!(e.modified());
        e.event(&ctrl('z'), &mut cx);
        assert_eq!((e.text().as_str(), e.modified()), ("one twoab", false));
        e.event(&ctrl('z'), &mut cx);
        assert_eq!((e.text().as_str(), e.modified()), ("one two", true));
        // Another edit here means the saved text can't come back.
        e.event(&typed("d"), &mut cx);
        e.event(&ctrl('z'), &mut cx);
        assert!(e.modified());
        // Backspaces join.
        for _ in 0..3 {
            e.event(&key(Key::Backspace), &mut cx);
        }
        assert_eq!(e.text(), "one ");
        e.event(&ctrl('z'), &mut cx);
        assert_eq!(e.text(), "one two");
        e.event(&with(Key::Char('z'), true, true, false), &mut cx);
        assert_eq!(e.text(), "one ");
    }

    #[test]
    fn finding_wraps_counts_and_replaces() {
        let mut e = editor("World\nhello world\nworldly");
        assert!(e.find(&find("world"), true));
        assert_eq!((e.position(), e.count(&find("world"))), ((1, 6), (1, 3)));
        assert!(e.find(&find("world"), false));
        assert_eq!(e.position(), (3, 6));
        assert!(e.find(&find("world"), true));
        assert_eq!(e.position(), (1, 6));
        let exact = Find { needle: "world".into(), case: true, word: true };
        assert_eq!(e.count(&exact), (0, 1));
        assert!(!e.find(&find("absent"), true));
        assert!(e.replace(&find("world"), "sea"));
        assert_eq!(e.text(), "sea\nhello world\nworldly");
        assert_eq!(e.position(), (2, 12), "the next match is selected");
        assert_eq!(e.replace_all(&find("WORLD"), "w"), 2);
        assert_eq!(e.text(), "sea\nhello w\nwly");
        e.event(&ctrl('z'), &mut Context::default());
        assert_eq!(e.text(), "sea\nhello world\nworldly");
        assert_eq!(e.replace_all(&find(""), "w"), 0);
        // Case folding can change a character's length.
        let mut e = editor("İstanbul straße");
        assert!(e.find(&find("STRA"), true));
        assert_eq!(e.selected_word().as_deref(), Some("stra"));
    }

    #[test]
    fn lines_indent_move_duplicate_and_go() {
        let mut e = editor("fn a() {\n    b();\n}");
        let mut cx = Context::default();
        e.go_to(2);
        e.event(&key(Key::End), &mut cx);
        e.event(&key(Key::Enter), &mut cx);
        e.event(&typed("c"), &mut cx);
        assert_eq!(e.text(), "fn a() {\n    b();\n    c\n}", "the indent carries on");
        e.event(&with(Key::Up, false, false, true), &mut cx);
        assert_eq!(e.text(), "fn a() {\n    c\n    b();\n}");
        e.event(&ctrl('d'), &mut cx);
        assert_eq!(e.text(), "fn a() {\n    c\n    c\n    b();\n}");
        assert_eq!(e.position().0, 3);
        e.event(&with(Key::Char('k'), true, true, false), &mut cx);
        assert_eq!(e.text(), "fn a() {\n    c\n    b();\n}");
        e.event(&ctrl('a'), &mut cx);
        e.event(&key(Key::Tab), &mut cx);
        assert_eq!(e.text(), "    fn a() {\n        c\n        b();\n    }");
        e.event(&with(Key::Tab, false, true, false), &mut cx);
        e.event(&with(Key::Tab, false, true, false), &mut cx);
        assert_eq!(e.text(), "fn a() {\nc\nb();\n}");
        for _ in 0..2 {
            e.event(&ctrl('z'), &mut cx);
        }
        assert_eq!(e.text(), "    fn a() {\n        c\n        b();\n    }");
        // Home goes to the first character, then the margin.
        e.go_to(2);
        e.event(&key(Key::End), &mut cx);
        e.event(&key(Key::Home), &mut cx);
        assert_eq!(e.position(), (2, 9));
        e.event(&key(Key::Home), &mut cx);
        assert_eq!(e.position(), (2, 1));
        e.go_to(4);
        e.event(&with(Key::Char('k'), true, true, false), &mut cx);
        assert_eq!(e.text(), "    fn a() {\n        c\n        b();");
    }

    #[test]
    fn tabs_and_wide_characters_map_to_cells() {
        assert_eq!(cells_to("\tx", 1), 8);
        assert_eq!(cells_to("ab\tx", 3), 8);
        assert_eq!(cells_to("中x", 3), 2);
        assert_eq!(at_cells("中文", 1), 0);
        assert_eq!(at_cells("中文", 2), 3);
        assert_eq!(shown("a\tb"), "a       b");
        assert_eq!(view("a中b", 2, 3), " b");
        assert_eq!(breaks("aaa bbb ccc", 7), [0, 8]);
        assert_eq!(breaks("aaa bbbb ccc ", 7), [0, 4, 9]);
        assert_eq!(breaks("abcdefghij", 4), [0, 4, 8]);
        assert_eq!(breaks("中文中文", 5), [0, 6]);
        assert_eq!(breaks("", 5), [0]);
    }

    #[test]
    fn wrapped_rows_scroll_and_the_cursor_walks_them() {
        let line = "word ".repeat(40);
        let mut e = editor(&format!("{line}\nlast"));
        e.set_wrap(true);
        let columns = e.columns();
        let rows = breaks(&line, columns).len();
        assert_eq!(e.row_count(), rows + 1);
        let mut cx = Context::default();
        let mut c = Canvas::new(400, 174);
        check(&mut e, &mut c);
        for _ in 0..rows {
            e.event(&key(Key::Down), &mut cx);
            check(&mut e, &mut c);
        }
        assert_eq!(e.position(), (2, 1));
        e.event(&key(Key::Up), &mut cx);
        e.event(&key(Key::End), &mut cx);
        e.event(&typed("x"), &mut cx);
        check(&mut e, &mut c);
        assert_eq!(e.row_count(), rows + 1);
        e.set_wrap(false);
        assert_eq!(e.row_count(), 2);
        check(&mut e, &mut c);
    }

    #[test]
    fn typing_scrolling_and_new_lines_cost_a_few_commands() {
        let text: Vec<String> = (0..100).map(|i| format!("line {i}")).collect();
        let mut e = editor(&text.join("\n"));
        let mut c = Canvas::new(400, 174);
        check(&mut e, &mut c);
        let _ = c.take();
        let mut cx = Context::default();
        for _ in 0..10 {
            e.event(&key(Key::Down), &mut cx);
        }
        e.paint(&mut c);
        let (ops, dirty) = c.take();
        assert_eq!(dirty, None);
        let texts = |ops: &[Op]| ops.iter().filter_map(|o| match o { Op::Text { text, .. } => Some(text.clone()), _ => None }).collect::<Vec<_>>();
        let copies = |ops: &[Op]| ops.iter().filter(|o| matches!(o, Op::Copy { .. })).count();
        assert_eq!((copies(&ops), texts(&ops)), (1, vec!["line 10".into()]), "{ops:?}");
        check(&mut e, &mut c);
        let _ = c.take();
        // Typing at a line's end draws the character and the cursor.
        e.event(&key(Key::End), &mut cx);
        check(&mut e, &mut c);
        let _ = c.take();
        e.event(&typed("x"), &mut cx);
        e.paint(&mut c);
        let (ops, _) = c.take();
        let size: usize = ops.iter().map(|op| rdproto::draw::size(op, rdproto::tile::PixelFormat::Rgb565)).sum();
        assert!(size < 40 && texts(&ops) == ["x"], "{size} bytes: {ops:?}");
        // A new line moves the rows below it.
        e.go_to(5);
        check(&mut e, &mut c);
        let _ = c.take();
        e.event(&key(Key::Enter), &mut cx);
        e.paint(&mut c);
        let (ops, _) = c.take();
        assert_eq!(copies(&ops), 1, "{ops:?}");
        assert!(texts(&ops).len() <= 2, "{ops:?}");
        check(&mut e, &mut c);
        // With numbers, the text still moves and only they are drawn again.
        e.set_numbers(true);
        check(&mut e, &mut c);
        let _ = c.take();
        e.event(&key(Key::Enter), &mut cx);
        e.paint(&mut c);
        assert_eq!(copies(&c.take().0), 1);
        check(&mut e, &mut c);
    }

    #[test]
    fn partial_paints_match_full_ones_for_marks_numbers_and_the_mouse() {
        let mut e = editor("alpha 中文 beta\n\tbeta gamma beta\n\n中中中中中中中中中中中中中中中中中中中中中中中中中中中中 end\nlast beta");
        let mut c = Canvas::new(400, 174);
        let mut cx = Context::default();
        let cw = cell().0;
        let at = |x: i32, row: i32, clicks, shift| Event::Down { x: 10 + x * cw + 1, y: 4 + row * 17 + 2,
            button: MouseButton::Left, clicks, mods: Mods { shift, ..Mods::default() } };
        check(&mut e, &mut c);
        for event in [
            at(7, 0, 1, false), Event::Move { x: 10 + 9 * cw, y: 6 }, Event::Move { x: 10 + 3 * cw, y: 40 },
            Event::Move { x: 10, y: 90 }, Event::Up { x: 0, y: 0, button: MouseButton::Left },
            at(1, 0, 2, false), at(14, 1, 1, true), at(3, 1, 3, false), key(Key::Right), key(Key::End),
            with(Key::Left, true, true, false), key(Key::Delete), ctrl('z'),
            at(2, 3, 1, false), key(Key::End), typed("!"), key(Key::Home),
            Event::Wheel { x: 50, y: 50, lines: 1, mods: Mods { shift: true, ..Mods::default() } },
            with(Key::Home, true, false, false), Event::Input("中".into()), key(Key::Backspace),
        ] {
            e.event(&event, &mut cx);
            check(&mut e, &mut c);
        }
        e.set_find(Some(find("beta")));
        check(&mut e, &mut c);
        e.find(&find("beta"), true);
        check(&mut e, &mut c);
        e.set_numbers(true);
        check(&mut e, &mut c);
        e.event(&key(Key::Down), &mut cx);
        check(&mut e, &mut c);
        // A press on a number selects the line.
        e.event(&Event::Down { x: 5, y: 8, button: MouseButton::Left, clicks: 1, mods: Mods::default() }, &mut cx);
        assert_eq!(e.selected_size().map(|s| s.1), Some(2));
        check(&mut e, &mut c);
        e.set_find(None);
        e.set_focused(false);
        check(&mut e, &mut c);
    }
}
