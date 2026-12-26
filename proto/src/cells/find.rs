// SPDX-License-Identifier: Apache-2.0
//! Where an encoder finds shapes again: chains of starts by what follows.
use super::{
    model::{Model, Start},
    sheet::{split, Known, Sheet, View, CELL_H, CELL_W},
};

/// Fills in canonical bytes of the new picture from pixel (x, y) on, and
/// zeros outside of the window.
pub type Picture<'a> = &'a dyn Fn(i32, i32, &mut [u8]);

const HEADS: usize = 4096;
/// A key covers this many pixels of four rows, from two pixels to the left of
/// a start. Shapes are alike if as many columns of those rows are.
const KEY: usize = 8;
const WIDE: usize = 8;
const KEY_ROWS: usize = 4;
/// How far down likeness counts, and how far on for the shapes that follow,
/// by blocks of up to 12 rows.
const ROWS: usize = 24;
const TALL: usize = 12;
const FAR: usize = 96;
const BLOCK: usize = 8;
/// How many starts to look at.
const TRIES: usize = 128;
/// The row that tells first whether a start is worth more.
const PROBE: usize = 2;
const AHEAD: usize = CELL_W + WIDE + FAR;
/// The most bytes of a pixel.
const STEP: usize = 3;

pub(super) struct Finder<'a> {
    heads: Vec<u32>,
    links: Vec<u32>,
    picture: Picture<'a>,
    step: usize,
    /// Where the cell at hand begins.
    x: usize,
    y: usize,
    /// The new picture from two pixels to the left of a cell on and to ROWS
    /// below it, and where that begins: the last one with something to find.
    ahead: Vec<u8>,
    seen: Option<(usize, usize)>,
}

impl<'a> Finder<'a> {
    pub fn new(old: &Model, picture: Picture<'a>) -> Self {
        let step = old.sheet.shape.step();
        let mut finder = Self {
            heads: vec![0; HEADS],
            links: Vec::with_capacity(old.starts.len() + 256),
            picture,
            step,
            x: 0,
            y: 0,
            ahead: vec![0; AHEAD * (CELL_H + ROWS) * step],
            seen: None,
        };
        for start in &old.starts {
            let (_, x, y) = start.place();
            finder.add(Key::old(&old.sheet.known, x - 2, y, step));
        }
        finder
    }

    fn add(&mut self, key: Key) {
        self.links.push(std::mem::replace(&mut self.heads[key.head()], self.links.len() as u32 + 1));
    }

    /// Goes on to another cell.
    pub fn enter(&mut self, sheet: &Sheet, cell: usize) {
        (self.x, self.y, ..) = sheet.shape.place(cell);
    }

    fn look(&mut self) {
        let here = Some((self.x, self.y));
        let before = std::mem::replace(&mut self.seen, here);
        if before == here {
            return;
        }
        // One cell on, most of it is the same.
        let beside = before.is_some_and(|(x, y)| (x + CELL_W, y) == (self.x, self.y));
        let first = if beside { AHEAD - CELL_W } else { 0 };
        for (row, y) in self.ahead.chunks_exact_mut(AHEAD * self.step).zip(self.y as i32..) {
            row.copy_within((AHEAD - first) * self.step.., 0);
            (self.picture)((self.x + first) as i32 - 2, y, &mut row[first * self.step..]);
        }
    }

    /// Where two pixels to the left of a pixel of the cell are in `ahead`.
    fn place(&self, x: usize, y: usize) -> usize {
        ((y - self.y) * AHEAD + x - self.x) * self.step
    }

    fn key_ahead(&self, at: usize) -> Key {
        let mut key = Key::default();
        for row in 0..KEY_ROWS {
            key.bytes(&self.ahead[at + row * AHEAD * self.step..][..KEY * self.step]);
        }
        key
    }

    /// Takes in what began in this cell since the last time.
    pub fn follow(&mut self, starts: &[Start]) {
        if self.links.len() == starts.len() {
            return;
        }
        self.look();
        for start in &starts[self.links.len()..] {
            let (_, x, y) = start.place();
            let key = self.key_ahead(self.place(x as usize, y as usize));
            self.add(key);
        }
    }

    /// The start with the most pixels like those from (x, y) on, in its own
    /// shape and in those that follow, or the latest of the best.
    pub fn find(&mut self, model: &Model, x: usize, y: usize) -> Option<usize> {
        self.look();
        self.follow(&model.starts);
        let (step, line) = (self.step, AHEAD * self.step);
        let here = self.place(x, y);
        let blocks = (CELL_W + FAR - (x - self.x)).min(FAR) / BLOCK;
        let (mut best, mut far, mut found) = (0, WIDE, None);
        let mut next = self.heads[self.key_ahead(here).head()] as usize;
        for _ in 0..TRIES {
            let Some(k) = next.checked_sub(1).filter(|k| model.starts.len() - k < 0xFFFF) else { break };
            next = self.links[k] as usize;
            let (old, sx, sy) = model.starts[k].place();
            // What this cell shows is known ahead.
            let inside = !old && (self.x as i32..(self.x + CELL_W) as i32).contains(&sx) && (self.y as i32..(self.y + CELL_H) as i32).contains(&sy);
            let from = inside.then(|| self.place(sx as usize, sy as usize));
            // How many rows are alike in some columns.
            let alike = |column: usize, count: usize, rows: std::ops::Range<usize>| {
                let want = &self.ahead[here + column * step..];
                match from {
                    Some(from) => rows.take_while(|row| self.ahead.get(from + column * step + row * line..).is_some_and(|have| have.starts_with(&want[row * line..][..count * step]))).count(),
                    None => alike(&model.sheet.known, old, sx - 2 + column as i32, sy, want, line, count, rows, step),
                }
            };
            // It must reach as far as the best one in a row at least.
            if alike(0, far, PROBE..PROBE + 1) == 0 {
                continue;
            }
            let rows = alike(0, WIDE, 0..ROWS);
            if rows < KEY_ROWS {
                continue;
            }
            let tall = rows.min(TALL);
            let more = (0..blocks).take_while(|i| alike(WIDE + i * BLOCK, BLOCK, 0..tall) == tall).count();
            let pixels = rows * WIDE + more * BLOCK * tall;
            if pixels > best {
                (best, far, found) = (pixels, WIDE + more * BLOCK, Some(k));
            }
            if pixels == ROWS * WIDE + FAR * TALL {
                break;
            }
        }
        found
    }
}

/// How many rows from the first of `rows` on have the bytes of `want`, whose
/// rows are `line` bytes apart, in `count` pixels from column x on.
#[allow(clippy::too_many_arguments)]
fn alike(known: &Known, old: bool, x: i32, y: i32, want: &[u8], line: usize, count: usize, rows: std::ops::Range<usize>, step: usize) -> usize {
    let mut row = rows.start;
    while row < rows.end {
        let Some((view, columns, more)) = known.cell(old, x, y + row as i32) else { break };
        let first = columns.min(count);
        // The rest is in the next cell.
        let rest = if first < count { known.cell(old, x + first as i32, y + row as i32) } else { None };
        if first < count && rest.is_none_or(|rest| rest.1 < count - first) {
            break;
        }
        for i in 0..more.min(rows.end - row) {
            let want = &want[row * line..][..count * step];
            let same = |view: View, want: &[u8]| view.bytes.get(i * view.stride..).is_some_and(|have| have.starts_with(want));
            if !same(view, &want[..first * step]) || rest.is_some_and(|rest| !same(rest.0, &want[first * step..])) {
                return row - rows.start;
            }
            row += 1;
        }
    }
    row - rows.start
}

/// A hash of some pixels' bytes.
#[derive(Default)]
struct Key(u32);

impl Key {
    fn bytes(&mut self, bytes: &[u8]) {
        for word in bytes.as_chunks().0 {
            self.0 = (self.0.rotate_left(5) ^ u32::from_le_bytes(*word)).wrapping_mul(0x9E37_79B1);
        }
    }

    /// Of the old picture's pixels from (x, y) on.
    fn old(known: &Known, x: i32, y: i32, step: usize) -> Self {
        let mut key = Self::default();
        if let Some((view, ..)) = known.cell(true, x, y).filter(|&(_, columns, rows)| columns >= KEY && rows >= KEY_ROWS) {
            for row in view.bytes.chunks(view.stride).take(KEY_ROWS) {
                key.bytes(&row[..KEY * step]);
            }
            return key;
        }
        for y in y..y + KEY_ROWS as i32 {
            let mut row = [0; KEY * STEP];
            for part in split(x, KEY, CELL_W) {
                let have = known.row(true, x + part.start as i32, y, part.len());
                row[part.start * step..][..have.len()].copy_from_slice(have);
            }
            key.bytes(&row[..KEY * step]);
        }
        key
    }

    fn head(&self) -> usize {
        (self.0 ^ self.0 >> 15) as usize % HEADS
    }
}
