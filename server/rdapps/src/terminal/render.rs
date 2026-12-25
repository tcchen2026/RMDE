// SPDX-License-Identifier: Apache-2.0
//! Draws the grid: what changed since the last paint, with one COPY for
//! the rows that scrolled.
use super::{palette, tab::Listener};
use alacritty_terminal::{
    grid::Dimensions,
    index::{Column, Line, Point},
    term::{cell::Flags, search::Match, Term},
    vte::ansi::{Color, CursorShape, NamedColor},
};
use rdui::{cell, moved, widgets::title_height, Canvas, Rect, BOLD, ITALIC};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Under {
    None,
    Line,
    Double,
    /// Dots, dashes and curls, and links.
    Broken,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Cell {
    text: char,
    fg: rdui::Color,
    /// None for the window's own ground, which may be glass.
    bg: Option<rdui::Color>,
    width: u8,
    style: u8,
    under: (Under, rdui::Color),
    struck: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Cursor {
    row: usize,
    col: usize,
    cell: Cell,
    shape: CursorShape,
}

#[derive(Default)]
pub(super) struct Painter {
    /// The rows as painted, from `first` on.
    rows: Vec<Vec<Cell>>,
    first: usize,
    cursor: Option<Cursor>,
}

/// What the grid shows besides its text.
pub(super) struct Shown<'a> {
    pub focused: bool,
    /// Rows at the top that a search bar covers.
    pub first: usize,
    pub matches: &'a [Match],
}

impl Painter {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn paint(&mut self, term: &Term<Listener>, shown: &Shown, canvas: &mut Canvas) {
        let view = term.renderable_content();
        let (cw, ch) = cell();
        let (ox, oy) = origin();
        let colors = view.colors;
        let ground = colors[NamedColor::Background as usize].map(|_| palette::indexed(NamedColor::Background as usize, colors));
        if self.first != shown.first {
            self.clear();
            self.first = shown.first;
        }
        let first = shown.first;
        let line = |y: usize| Line(y as i32 - view.display_offset as i32);
        let rows: Vec<Vec<Cell>> = (first..term.screen_lines()).map(|y| {
            let matches: Vec<&Match> = shown.matches.iter().filter(|m| m.start().line <= line(y) && line(y) <= m.end().line).collect();
            (0..term.columns()).map(|x| {
                let point = Point::new(line(y), Column(x));
                let c = &term.grid()[point];
                let mut fg = palette::color(c.fg, c.flags.contains(Flags::BOLD), colors);
                let mut bg = if c.bg == Color::Named(NamedColor::Background) { ground } else { Some(palette::color(c.bg, false, colors)) };
                if c.flags.contains(Flags::DIM) {
                    fg = palette::dim(fg);
                }
                if c.flags.contains(Flags::INVERSE) {
                    (fg, bg) = (bg.unwrap_or(palette::BACKGROUND), Some(fg));
                }
                if view.selection.is_some_and(|s| s.contains(point)) {
                    bg = Some(palette::SELECTED);
                } else if matches.iter().any(|m| m.contains(&point)) {
                    bg = Some(palette::MATCH);
                }
                let under = if c.flags.intersects(Flags::DOUBLE_UNDERLINE) {
                    Under::Double
                } else if c.flags.contains(Flags::UNDERLINE) {
                    Under::Line
                } else if c.flags.intersects(Flags::ALL_UNDERLINES) || c.hyperlink().is_some() {
                    Under::Broken
                } else {
                    Under::None
                };
                Cell {
                    text: if c.flags.contains(Flags::HIDDEN) { ' ' } else { c.c },
                    fg,
                    bg,
                    width: if c.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                        0
                    } else if c.flags.contains(Flags::WIDE_CHAR) {
                        2
                    } else {
                        1
                    },
                    style: if c.flags.contains(Flags::BOLD) { BOLD } else { 0 } | if c.flags.contains(Flags::ITALIC) { ITALIC } else { 0 },
                    under: (under, c.underline_color().map_or(fg, |u| palette::color(u, false, colors))),
                    struck: c.flags.contains(Flags::STRIKEOUT),
                }
            }).collect()
        }).collect();
        let point = view.cursor.point;
        let row = usize::try_from(point.line.0 + view.display_offset as i32).ok();
        let cursor = row.filter(|&y| (first..term.screen_lines()).contains(&y) && view.cursor.shape != CursorShape::Hidden).map(|row| Cursor {
            row,
            col: point.column.0,
            cell: rows[row - first][point.column.0].clone(),
            shape: if shown.focused { view.cursor.shape } else { CursorShape::HollowBlock },
        });
        if rows == self.rows && cursor == self.cursor {
            return;
        }
        let width = term.columns() as i32 * cw;
        canvas.clip(Rect::new(ox, oy + first as i32 * ch, width, rows.len() as i32 * ch));
        if let Some(c) = &self.cursor {
            // COPY must never carry the old cursor into scrolled text.
            draw_cells(canvas, c.row, c.col, std::slice::from_ref(&c.cell));
        }
        if self.rows.first().map(Vec::len) == rows.first().map(Vec::len) {
            if let Some((from, to, count)) = moved(&self.rows, &rows) {
                let block = Rect::new(ox, oy + (first + from) as i32 * ch, width, count as i32 * ch);
                canvas.copy(block, 0, (to as i32 - from as i32) * ch);
                let block = self.rows[from..from + count].to_vec();
                self.rows[to..to + count].clone_from_slice(&block);
            }
        }
        for (y, row) in rows.iter().enumerate() {
            let old = self.rows.get(y).filter(|old| old.len() == row.len());
            let same = |x: usize| old.is_some_and(|old| old[x] == row[x]);
            let mut x = 0;
            while x < row.len() {
                if same(x) {
                    x += 1;
                    continue;
                }
                let start = if row[x].width == 0 { x.saturating_sub(1) } else { x };
                x += 1;
                while x < row.len() && !same(x) {
                    x += 1;
                }
                if x < row.len() && row[x].width == 0 {
                    x += 1;
                }
                draw_cells(canvas, first + y, start, &row[start..x]);
            }
        }
        if let Some(c) = &cursor {
            draw_cursor(canvas, c);
        }
        canvas.unclip();
        self.rows = rows;
        self.cursor = cursor;
    }
}

/// The grid's top-left corner: under the title, inside a margin.
pub(super) fn origin() -> (i32, i32) {
    (8, title_height() + 4)
}

fn draw_cursor(canvas: &mut Canvas, c: &Cursor) {
    let (cw, ch) = cell();
    let (ox, oy) = origin();
    let r = Rect::new(ox + c.col as i32 * cw, oy + c.row as i32 * ch, cw * i32::from(c.cell.width.max(1)), ch);
    match c.shape {
        CursorShape::Block => {
            canvas.fill(r, palette::CURSOR);
            canvas.styled(r.x, r.y, palette::BACKGROUND, c.cell.style, &c.cell.text.to_string());
        }
        CursorShape::Beam => canvas.fill(Rect::new(r.x, r.y, 2, ch), palette::CURSOR),
        CursorShape::Underline => canvas.fill(Rect::new(r.x, r.y + ch - 2, r.w, 2), palette::CURSOR),
        CursorShape::HollowBlock => {
            for side in [Rect::new(r.x, r.y, r.w, 1), Rect::new(r.x, r.y + ch - 1, r.w, 1),
                         Rect::new(r.x, r.y + 1, 1, ch - 2), Rect::new(r.x + r.w - 1, r.y + 1, 1, ch - 2)] {
                canvas.fill(side, palette::CURSOR);
            }
        }
        CursorShape::Hidden => {}
    }
}

/// Runs of cells for which `key` gives the same: their start and end.
fn runs<K: PartialEq>(cells: &[Cell], key: impl Fn(&Cell) -> K) -> Vec<(usize, usize)> {
    let mut runs = Vec::new();
    let mut start = 0;
    for i in 1..=cells.len() {
        if i == cells.len() || key(&cells[i]) != key(&cells[start]) {
            runs.push((start, i));
            start = i;
        }
    }
    runs
}

fn draw_cells(canvas: &mut Canvas, row: usize, column: usize, cells: &[Cell]) {
    let (cw, ch) = cell();
    let (ox, oy) = origin();
    let y = oy + row as i32 * ch;
    let span = |start: usize, end: usize| {
        let count = (end - start).max(cells[start].width as usize);
        (ox + (column + start) as i32 * cw, count as i32 * cw)
    };
    for (start, end) in runs(cells, |c| c.bg) {
        let (x, w) = span(start, end);
        match cells[start].bg {
            Some(color) => canvas.fill(Rect::new(x, y, w, ch), color),
            None => canvas.surface(Rect::new(x, y, w, ch), palette::BACKGROUND),
        }
    }
    for (start, end) in runs(cells, |c| (c.fg, c.style)) {
        let mut at = start;
        while at < end {
            if cells[at].width == 0 {
                at += 1;
                continue;
            }
            let first = at;
            let mut text = String::new();
            while at < end {
                let c = &cells[at];
                if c.width == 0 {
                    at += 1;
                    continue;
                }
                // A glyph of another width than its cells gets a run of its
                // own, so what follows stays in its column.
                let odd = rdui::width(c.text.encode_utf8(&mut [0; 4])) != i32::from(c.width);
                if odd && !text.is_empty() {
                    break;
                }
                text.push(c.text);
                at += c.width as usize;
                if odd {
                    break;
                }
            }
            canvas.styled(ox + (column + first) as i32 * cw, y, cells[first].fg, cells[first].style, &text);
        }
    }
    for (start, end) in runs(cells, |c| c.under) {
        let ((x, w), (under, color)) = (span(start, end), cells[start].under);
        match under {
            Under::None => {}
            Under::Line => canvas.fill(Rect::new(x, y + ch - 1, w, 1), color),
            Under::Double => {
                canvas.fill(Rect::new(x, y + ch - 1, w, 1), color);
                canvas.fill(Rect::new(x, y + ch - 3, w, 1), color);
            }
            Under::Broken => {
                for dash in (0..w).step_by(4) {
                    canvas.fill(Rect::new(x + dash, y + ch - 1, 2, 1), color);
                }
            }
        }
    }
    for (start, end) in runs(cells, |c| c.struck.then_some(c.fg)) {
        if cells[start].struck {
            let (x, w) = span(start, end);
            canvas.fill(Rect::new(x, y + ch / 2, w, 1), cells[start].fg);
        }
    }
}
