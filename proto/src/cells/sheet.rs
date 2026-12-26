// SPDX-License-Identifier: Apache-2.0
//! The pixels that a packet works with. They stay where they are: what the
//! viewer had in its window, and new cells in the bytes they came in. Only
//! the cell at hand is spread out, with some of what is around it.
use crate::tile::PixelFormat;
use std::{borrow::Cow, ops::Range};

pub(super) const CELL_W: usize = 64;
pub(super) const CELL_H: usize = 32;
/// How far around a pixel its contexts look.
pub(super) const LEFT: usize = 6;
pub(super) const RIGHT: usize = 5;
pub(super) const ABOVE: usize = 5;

/// A window's size and pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    pub width: usize,
    pub height: usize,
    pub format: PixelFormat,
    pub alpha: bool,
}

impl Shape {
    pub(super) fn cols(&self) -> usize {
        self.width.div_ceil(CELL_W)
    }

    pub fn cells(&self) -> usize {
        self.cols() * self.height.div_ceil(CELL_H)
    }

    /// Where a cell is and its size.
    pub(super) fn place(&self, cell: usize) -> (usize, usize, usize, usize) {
        let (x, y) = (cell % self.cols() * CELL_W, cell / self.cols() * CELL_H);
        (x, y, CELL_W.min(self.width - x), CELL_H.min(self.height - y))
    }

    /// What two cells must have in common for one to have the other's bytes.
    pub fn kind(&self, cell: usize) -> (usize, usize, PixelFormat, bool) {
        let (_, _, w, h) = self.place(cell);
        (w, h, self.format, self.alpha)
    }

    pub(super) fn step(&self) -> usize {
        self.format.bytes_per_pixel(self.alpha)
    }

    /// Pixels from their canonical bytes, and how many there were: the colour,
    /// and from bit 16 on how much one lacks to be opaque.
    #[inline]
    pub(super) fn read(&self, bytes: &[u8], out: &mut [u32]) -> usize {
        match (self.format, self.alpha) {
            (PixelFormat::Rgb332, false) => spread(out, bytes.as_chunks().0, |[c]| c.into()),
            (PixelFormat::Rgb565, false) => spread(out, bytes.as_chunks().0, |c| u16::from_le_bytes(c).into()),
            (PixelFormat::Rgb332, true) => spread(out, bytes.as_chunks().0, |[c, a]| u32::from_le_bytes([c, 0, !a, 0])),
            (PixelFormat::Rgb565, true) => spread(out, bytes.as_chunks().0, |[low, high, a]| u32::from_le_bytes([low, high, !a, 0])),
        }
    }

    pub(super) fn write(&self, pixels: &[u32], out: &mut Vec<u8>) {
        let pixels = pixels.iter().map(|v| v.to_le_bytes());
        match (self.format, self.alpha) {
            (PixelFormat::Rgb332, false) => out.extend(pixels.map(|p| p[0])),
            (PixelFormat::Rgb565, false) => out.extend(pixels.flat_map(|p| [p[0], p[1]])),
            (PixelFormat::Rgb332, true) => out.extend(pixels.flat_map(|p| [p[0], !p[2]])),
            (PixelFormat::Rgb565, true) => out.extend(pixels.flat_map(|p| [p[0], p[1], !p[2]])),
        }
    }
}

#[inline]
fn spread<const N: usize>(out: &mut [u32], bytes: &[[u8; N]], pixel: impl Fn([u8; N]) -> u32) -> usize {
    for (v, &p) in out.iter_mut().zip(bytes) {
        *v = pixel(p);
    }
    out.len().min(bytes.len())
}

/// Canonical bytes where they are: of a cell, or of a window from a cell on.
/// The rows start `stride` bytes apart.
#[derive(Clone, Copy, Debug)]
pub struct View<'a> {
    pub bytes: &'a [u8],
    pub stride: usize,
}

/// The new bytes of a cell, with rows that start `stride` bytes apart.
struct Done<'a> {
    cell: usize,
    bytes: Cow<'a, [u8]>,
    stride: usize,
}

/// What a packet knows of a cell.
#[derive(Clone, Copy, Default)]
struct Cell<'a> {
    /// The viewer's pixels, if the packet learned from them.
    old: Option<View<'a>>,
    /// Which of the new cells it is, plus 1.
    new: u16,
}

/// The cells in some rows of them. A pixel that the packet knows nothing of
/// is 0, and so is one outside the window.
pub(super) struct Known<'a> {
    shape: Shape,
    first: usize,
    cells: Vec<Cell<'a>>,
    done: Vec<Done<'a>>,
}

impl Known<'_> {
    /// The bytes from a pixel on, in the old picture or the present one, and
    /// how many pixels there are to the end of its row in that cell.
    #[inline]
    fn from(&self, old: bool, x: i32, y: i32) -> Option<(View<'_>, usize)> {
        let (x, y, width) = (x as u32 as usize, y as u32 as usize, self.shape.width);
        if x >= width || y >= self.shape.height {
            return None;
        }
        let cell = self.cells.get((y / CELL_H * self.shape.cols() + x / CELL_W).wrapping_sub(self.first))?;
        let (left, count, step) = (x % CELL_W, (CELL_W - x % CELL_W).min(width - x), self.shape.step());
        let View { bytes, stride } = if old || cell.new == 0 { cell.old? } else {
            let done = &self.done[usize::from(cell.new) - 1];
            View { bytes: &done.bytes, stride: done.stride }
        };
        Some((View { bytes: bytes.get(y % CELL_H * stride + left * step..)?, stride }, count))
    }

    /// The bytes of up to `count` pixels from (x, y) on, which end with the
    /// cell. There are none where nothing is known.
    #[inline]
    pub fn row(&self, old: bool, x: i32, y: i32, count: usize) -> &[u8] {
        self.from(old, x, y).map_or(&[], |(view, most)| &view.bytes[..count.min(most) * self.shape.step()])
    }

    /// The bytes of a cell from pixel (x, y) on, how far apart its rows are, and
    /// how many of its columns and rows there are from there on.
    #[inline]
    pub fn cell(&self, old: bool, x: i32, y: i32) -> Option<(View<'_>, usize, usize)> {
        let (view, columns) = self.from(old, x, y)?;
        let y = y as usize;
        Some((view, columns, (CELL_H - y % CELL_H).min(self.shape.height - y)))
    }

    /// Reads the pixels from (x, y) on into the first columns of `out`.
    fn block(&self, x: i32, y: i32, width: usize, out: &mut [[u32; WIDTH]]) {
        for rows in split(y, out.len(), CELL_H) {
            for columns in split(x, width, CELL_W) {
                let from = self.from(false, x + columns.start as i32, y + rows.start as i32);
                for (i, line) in out[rows.clone()].iter_mut().enumerate() {
                    let line = &mut line[columns.clone()];
                    let read = from.map_or(0, |(view, count)| {
                        let bytes = view.bytes.get(i * view.stride..).unwrap_or(&[]);
                        self.shape.read(&bytes[..bytes.len().min(count * self.shape.step())], line)
                    });
                    line[read..].fill(0);
                }
            }
        }
    }
}

/// Splits `count` columns or rows from `start` on where cells of that size meet.
pub(super) fn split(start: i32, count: usize, size: usize) -> impl Iterator<Item = Range<usize>> {
    let mut end = 0;
    std::iter::from_fn(move || {
        let from = end;
        end += (size - (start + from as i32).rem_euclid(size as i32) as usize).min(count - from);
        (from < count).then_some(from..end)
    })
}

/// A row of the cell at hand with LEFT pixels before it and RIGHT after it.
pub(super) const WIDTH: usize = LEFT + CELL_W + RIGHT;
const HEIGHT: usize = ABOVE + CELL_H;
/// The rows of the cell, below ABOVE others.
pub(super) type Here = [[u32; WIDTH]; HEIGHT];

pub(super) struct Sheet<'a> {
    pub shape: Shape,
    pub known: Known<'a>,
    /// The cell at hand: where it is, its size, and its pixels as far as the
    /// viewer has them, or else its old ones.
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
    pub here: Box<Here>,
}

/// The most bytes of a cell's row with two pixels before it and one after.
const ROW: usize = (2 + CELL_W + 1) * 3;

impl Known<'_> {
    /// Finds what begins on flat ground in the cell that was learned last: its
    /// pixels that differ from the one on their left where that one, the one
    /// before it and the three above are equal.
    pub fn begins(&self, cell: usize, mut found: impl FnMut(usize, usize)) {
        let (x0, y0, w, h) = self.shape.place(cell);
        let step = self.shape.step();
        let row = |y: i32| {
            let mut bytes = [0; ROW];
            if self.shape.alpha {
                // What isn't known counts as black.
                bytes.chunks_exact_mut(step).for_each(|pixel| pixel[step - 1] = 255);
            }
            for part in split(x0 as i32 - 2, 2 + w + 1, CELL_W) {
                let from = self.row(true, x0 as i32 - 2 + part.start as i32, y, part.len());
                bytes[part.start * step..][..from.len()].copy_from_slice(from);
            }
            bytes
        };
        let mut above = row(y0 as i32 - 1);
        let mut edges_above = self.edges(&above, w);
        for y in y0..y0 + h {
            let row = row(y as i32);
            if row == above {
                continue;
            }
            let edges = self.edges(&row, w);
            // Bit x + 1 is that of pixel x, so the lowest is the one before.
            let mut some = edges & !(edges << 1) & !edges_above & !(edges_above >> 1) & ((1 << w) - 1) << 1;
            while some != 0 {
                let x = some.trailing_zeros() as usize - 1;
                some &= some - 1;
                let left = (1 + x) * step..(2 + x) * step;
                if row[left.clone()] == above[left] {
                    found(x0 + x, y);
                }
            }
            (above, edges_above) = (row, edges);
        }
    }

    /// A bit for each pixel of such a row but the first that differs from the
    /// one before it.
    #[inline]
    fn edges(&self, row: &[u8; ROW], w: usize) -> u128 {
        match self.shape.step() {
            1 => edges(row, w + 2, |a: [u8; 1], b| a != b),
            2 => edges(row, w + 2, |a: [u8; 2], b| u16::from_ne_bytes(a) != u16::from_ne_bytes(b)),
            _ => edges(row, w + 2, |a: [u8; 3], b| a != b),
        }
    }
}

/// A bit for each of `count` pixels that differs from the one before it, where
/// the first has one before it.
#[inline]
fn edges<const N: usize>(bytes: &[u8], count: usize, differ: impl Fn([u8; N], [u8; N]) -> bool) -> u128 {
    let mut flags = [0u8; CELL_W + 8];
    for (flag, pair) in flags.iter_mut().zip(bytes.as_chunks::<N>().0[..=count].windows(2)) {
        *flag = differ(pair[1], pair[0]).into();
    }
    // Gathers the lowest bit of eight bytes at a time.
    let bits = flags.as_chunks().0.iter().map(|eight| u64::from_le_bytes(*eight).wrapping_mul(0x0102_0408_1020_4080) >> 56);
    bits.enumerate().fold(0, |all, (i, bits)| all | u128::from(bits) << (i * 8))
}

impl<'a> Sheet<'a> {
    pub fn new(shape: Shape, rows: &Range<usize>) -> Self {
        let first = rows.start * shape.cols();
        let known = Known { shape, first, cells: vec![Cell::default(); rows.end * shape.cols() - first], done: Vec::new() };
        Self { shape, known, x: 0, y: 0, w: 0, h: 0, here: Box::new([[0; WIDTH]; HEIGHT]) }
    }

    /// Takes a cell's old pixels in, unless it lies elsewhere or has them.
    pub fn learn(&mut self, cell: usize, view: View<'a>) -> bool {
        let Some(known) = self.known.cells.get_mut(cell.wrapping_sub(self.known.first)).filter(|known| known.old.is_none()) else {
            return false;
        };
        known.old = Some(view);
        true
    }

    /// Whether a cell is one of these and has no new pixels yet.
    pub fn takes(&self, cell: usize) -> bool {
        self.known.cells.get(cell.wrapping_sub(self.known.first)).is_some_and(|known| known.new == 0)
    }

    /// Goes on to a cell and says whether its old pixels are known.
    pub fn enter(&mut self, cell: usize) -> bool {
        (self.x, self.y, self.w, self.h) = self.shape.place(cell);
        let rows = &mut self.here[..ABOVE + self.h];
        self.known.block(self.x as i32 - LEFT as i32, self.y as i32 - ABOVE as i32, LEFT + self.w + RIGHT, rows);
        self.known.cells[cell - self.known.first].old.is_some()
    }

    /// The bytes that the cell at hand shows now.
    pub fn shows(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.w * self.h * self.shape.step());
        for row in &self.here[ABOVE..ABOVE + self.h] {
            self.shape.write(&row[LEFT..LEFT + self.w], &mut bytes);
        }
        bytes
    }

    /// Has the new bytes of the cell at hand and goes on.
    pub fn leave(&mut self, cell: usize, bytes: Cow<'a, [u8]>, stride: usize) {
        self.known.done.push(Done { cell, bytes, stride });
        self.known.cells[cell - self.known.first].new = self.known.done.len() as u16;
        // Nothing is at hand.
        (self.w, self.h) = (0, 0);
    }

    /// The new cells with their bytes.
    pub fn done(self) -> impl Iterator<Item = (usize, Cow<'a, [u8]>)> {
        self.known.done.into_iter().map(|done| (done.cell, done.bytes))
    }

    /// A pixel of the old picture or the present one.
    #[inline]
    pub fn pixel(&self, old: bool, x: i32, y: i32) -> u32 {
        let (dx, dy) = ((x - self.x as i32) as u32 as usize, (y - self.y as i32) as u32 as usize);
        if !old && dx < self.w && dy < self.h {
            return self.here[ABOVE + dy][LEFT + dx];
        }
        let mut out = [0];
        self.shape.read(self.known.row(old, x, y, 1), &mut out);
        out[0]
    }

    /// The pixels of a row from (x, y) on.
    #[inline]
    pub fn pixels(&self, old: bool, x: i32, y: i32, out: &mut [u32]) {
        let (dx, dy) = (x - self.x as i32, (y - self.y as i32) as u32 as usize);
        if !old && dy < self.h && dx < self.w as i32 && dx + out.len() as i32 > 0 {
            for (x, v) in (x..).zip(out) {
                *v = self.pixel(old, x, y);
            }
            return;
        }
        for part in split(x, out.len(), CELL_W) {
            let bytes = self.known.row(old, x + part.start as i32, y, part.len());
            let read = self.shape.read(bytes, &mut out[part.clone()]);
            out[part][read..].fill(0);
        }
    }
}
