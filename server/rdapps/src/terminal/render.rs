// SPDX-License-Identifier: Apache-2.0
use super::{palette, Listener};
use alacritty_terminal::{
    grid::Dimensions,
    index::{Column, Line, Point},
    term::{cell::Flags, Term, TermMode},
    vte::ansi::{Color, NamedColor},
};
use rdui::{
    cell,
    widgets::{frame, title_height, BORDER},
    Canvas, Rect,
};
use std::hash::{DefaultHasher, Hash, Hasher};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Cell {
    text: char,
    fg: rdui::Color,
    bg: rdui::Color,
    width: u8,
    underline: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Cursor {
    row: usize,
    col: usize,
    cell: Cell,
    focused: bool,
}

#[derive(Default)]
pub(super) struct Painter {
    rows: Vec<Vec<Cell>>,
    hashes: Vec<u64>,
    cursor: Option<Cursor>,
    background: Option<rdui::Color>,
}

impl Painter {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn paint(&mut self, term: &Term<Listener>, focused: bool, canvas: &mut Canvas) {
        let view = term.renderable_content();
        let background = canvas.dark_surface().unwrap_or(palette::BACKGROUND);
        let (cw, ch) = cell();
        let (ox, oy) = origin();
        if self.background != Some(background) {
            // The window need not contain an integral number of cells.
            let (w, h) = canvas.size();
            let right = ox + term.columns() as i32 * cw;
            let bottom = oy + term.screen_lines() as i32 * ch;
            if right < w - BORDER {
                canvas.fill(Rect::new(right, oy, w - BORDER - right, h - BORDER - oy), background);
            }
            if bottom < h - BORDER {
                canvas.fill(Rect::new(ox, bottom, w - BORDER - ox, h - BORDER - bottom), background);
            }
            self.background = Some(background);
        }
        let rows: Vec<Vec<Cell>> = (0..term.screen_lines())
            .map(|y| {
                (0..term.columns())
                    .map(|x| {
                        let point =
                            Point::new(Line(y as i32 - view.display_offset as i32), Column(x));
                        let c = &term.grid()[point];
                        let mut fg = palette::color(c.fg, c.flags.contains(Flags::BOLD));
                        let mut bg = palette::color(c.bg, false);
                        if c.flags.contains(Flags::INVERSE) {
                            std::mem::swap(&mut fg, &mut bg);
                        } else if c.bg == Color::Named(NamedColor::Background) {
                            bg = background;
                        }
                        if view.selection.is_some_and(|s| s.contains(point)) {
                            bg = palette::SELECTED;
                        }
                        Cell {
                            text: if c.flags.contains(Flags::HIDDEN) {
                                ' '
                            } else {
                                c.c
                            },
                            fg,
                            bg,
                            width: if c.flags.intersects(
                                Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER,
                            ) {
                                0
                            } else if c.flags.contains(Flags::WIDE_CHAR) {
                                2
                            } else {
                                1
                            },
                            underline: c.flags.intersects(Flags::ALL_UNDERLINES),
                        }
                    })
                    .collect()
            })
            .collect();
        let point = view.cursor.point;
        let cursor = if view.display_offset == 0 && view.mode.contains(TermMode::SHOW_CURSOR) {
            let row = point.line.0 as usize;
            let col = point.column.0;
            Some(Cursor {
                row,
                col,
                cell: rows[row][col].clone(),
                focused,
            })
        } else {
            None
        };
        if rows == self.rows && cursor == self.cursor {
            return;
        }
        let hashes: Vec<_> = rows
            .iter()
            .map(|row| {
                let mut hash = DefaultHasher::new();
                row.hash(&mut hash);
                hash.finish()
            })
            .collect();
        canvas.clip(Rect::new(
            ox,
            oy,
            term.columns() as i32 * cw,
            term.screen_lines() as i32 * ch,
        ));
        if let Some(c) = &self.cursor {
            // COPY must never carry the old cursor into scrolled text.
            draw_cells(canvas, c.row, c.col, std::slice::from_ref(&c.cell));
        }
        if self.rows.len() == rows.len()
            && self.rows.first().map(Vec::len) == rows.first().map(Vec::len)
        {
            if let Some((source, destination, count)) =
                scroll(&self.hashes, &hashes).filter(|&(source, destination, count)| {
                    // Verify the one candidate before copying canonical pixels.
                    self.rows[source..source + count] == rows[destination..destination + count]
                })
            {
                canvas.copy(
                    Rect::new(
                        ox,
                        oy + source as i32 * ch,
                        term.columns() as i32 * cw,
                        count as i32 * ch,
                    ),
                    0,
                    (destination as i32 - source as i32) * ch,
                );
                let moved = self.rows[source..source + count].to_vec();
                self.rows[destination..destination + count].clone_from_slice(&moved);
            }
        }
        for (y, row) in rows.iter().enumerate() {
            let old = self.rows.get(y).filter(|old| old.len() == row.len());
            let mut x = 0;
            while x < row.len() {
                if old.is_some_and(|old| old[x] == row[x]) {
                    x += 1;
                    continue;
                }
                let start = if row[x].width == 0 {
                    x.saturating_sub(1)
                } else {
                    x
                };
                x += 1;
                while x < row.len() && !old.is_some_and(|old| old[x] == row[x]) {
                    x += 1;
                }
                if x < row.len() && row[x].width == 0 {
                    x += 1;
                }
                draw_cells(canvas, y, start, &row[start..x]);
            }
        }
        if let Some(c) = &cursor {
            let rect = Rect::new(
                ox + c.col as i32 * cw,
                oy + c.row as i32 * ch,
                cw * c.cell.width.max(1) as i32,
                ch,
            );
            if c.focused {
                canvas.fill(rect, c.cell.fg);
                let ink = if c.cell.bg == background { palette::BACKGROUND } else { c.cell.bg };
                canvas.text(rect.x, rect.y, ink, &c.cell.text.to_string());
            } else {
                frame(canvas, rect, 1, c.cell.fg);
            }
        }
        canvas.unclip();
        self.rows = rows;
        self.hashes = hashes;
        self.cursor = cursor;
    }
}

/// The grid's top-left corner: inside the window's frame, under the title.
pub(super) fn origin() -> (i32, i32) {
    (BORDER, BORDER + title_height())
}

fn draw_cells(canvas: &mut Canvas, row: usize, column: usize, cells: &[Cell]) {
    let (cw, ch) = cell();
    let (ox, oy) = origin();
    let y = oy + row as i32 * ch;
    let mut start = 0;
    while start < cells.len() {
        let mut end = start + 1;
        while end < cells.len() && cells[end].bg == cells[start].bg {
            end += 1;
        }
        let width = (end - start).max(cells[start].width as usize);
        canvas.fill(
            Rect::new(ox + (column + start) as i32 * cw, y, width as i32 * cw, ch),
            cells[start].bg,
        );
        start = end;
    }
    start = 0;
    while start < cells.len() {
        if cells[start].width == 0 {
            start += 1;
            continue;
        }
        let mut end = start;
        let mut text = String::new();
        while end < cells.len() && cells[end].fg == cells[start].fg {
            let c = &cells[end];
            if c.width == 0 {
                end += 1;
                continue;
            }
            // Unsupported wide glyphs still leave the next cell aligned.
            if !text.is_empty() && rdui::width(&c.text.to_string()) != c.width as i32 {
                break;
            }
            text.push(c.text);
            end += c.width as usize;
            if rdui::width(&c.text.to_string()) != c.width as i32 {
                break;
            }
        }
        canvas.text(
            ox + (column + start) as i32 * cw,
            y,
            cells[start].fg,
            text.trim_end_matches(' '),
        );
        start = end;
    }
    start = 0;
    while start < cells.len() {
        if !cells[start].underline {
            start += 1;
            continue;
        }
        let mut end = start + 1;
        while end < cells.len() && cells[end].underline && cells[end].fg == cells[start].fg {
            end += 1;
        }
        canvas.fill(
            Rect::new(
                ox + (column + start) as i32 * cw,
                y + ch - 1,
                (end - start).max(cells[start].width as usize) as i32 * cw,
                1,
            ),
            cells[start].fg,
        );
        start = end;
    }
}

fn scroll(old: &[u64], new: &[u64]) -> Option<(usize, usize, usize)> {
    let n = new.len() as isize;
    let mut best = None;
    for delta in -(n - 1)..n {
        if delta == 0 {
            continue;
        }
        let mut source = 0;
        let mut count = 0;
        let mut changed = false;
        for y in 0..n {
            let dest = y + delta;
            if (0..n).contains(&dest) && old[y as usize] == new[dest as usize] {
                if count == 0 {
                    source = y as usize;
                }
                count += 1;
                changed |= old[dest as usize] != new[dest as usize];
                if count >= 2 && changed && best.is_none_or(|(_, _, length)| count > length) {
                    best = Some((source, (source as isize + delta) as usize, count));
                }
            } else {
                count = 0;
                changed = false;
            }
        }
    }
    best
}
