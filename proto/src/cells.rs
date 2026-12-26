// SPDX-License-Identifier: Apache-2.0
//! WINDOW_TILE encoding 8: many cells in one packet. Every pixel is guessed
//! from its neighbours, from what followed the same neighbours before and
//! from shapes seen earlier, and an adaptive range coder makes a right guess
//! cost next to nothing.
//!
//! A packet starts from nothing but pixels that the viewer already has, so
//! losing one never spoils another. Encoder and decoder run one model over a
//! `Coder`: where that writes, `bit` returns what it was given, and where it
//! reads, what the packet says. docs/WINDOW_PROTOCOL.md has the format.
use crate::{tile::PixelFormat, wire::Result};
use std::ops::Range;

pub const TAG: u8 = 8;
/// The most cells a packet writes, and the most it learns from.
pub const MAX_CELLS: usize = 1024;
const CELL_W: usize = 64;
const CELL_H: usize = 32;
const AREA: usize = CELL_W * CELL_H;

/// A window's size and pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    pub width: usize,
    pub height: usize,
    pub format: PixelFormat,
    pub alpha: bool,
}

/// A cell's pixels in rows of 64, each a canonical pixel's bytes as one
/// little-endian number with the alpha at bit 16.
type Pixels = Box<[u32; AREA]>;

impl Shape {
    fn cols(&self) -> usize {
        self.width.div_ceil(CELL_W)
    }

    pub fn cells(&self) -> usize {
        self.cols() * self.height.div_ceil(CELL_H)
    }

    /// Where a cell is and its size.
    fn place(&self, cell: usize) -> (usize, usize, usize, usize) {
        let (x, y) = (cell % self.cols() * CELL_W, cell / self.cols() * CELL_H);
        (x, y, CELL_W.min(self.width - x), CELL_H.min(self.height - y))
    }

    fn bytes(&self, cell: usize) -> usize {
        let (_, _, w, h) = self.place(cell);
        w * h * self.format.bytes_per_pixel(self.alpha)
    }

    /// A pixel from its canonical bytes.
    #[inline]
    pub fn pixel(&self, p: &[u8]) -> u32 {
        let (color, rest) = match self.format {
            PixelFormat::Rgb332 => (u32::from(p[0]), &p[1..]),
            PixelFormat::Rgb565 => (u32::from(p[0]) | u32::from(p[1]) << 8, &p[2..]),
        };
        if self.alpha { color | u32::from(rest[0]) << 16 } else { color }
    }

    fn unpack(&self, cell: usize, raw: &[u8]) -> Pixels {
        let (_, _, w, h) = self.place(cell);
        let step = self.format.bytes_per_pixel(self.alpha);
        let mut out = Box::new([0; AREA]);
        for (row, raw) in out.chunks_exact_mut(CELL_W).zip(raw.chunks_exact(w * step)).take(h) {
            for (v, p) in row.iter_mut().zip(raw.chunks_exact(step)) {
                *v = self.pixel(p);
            }
        }
        out
    }
}

/// The odds that a bit is set, from -32768 for never to 32767 for always,
/// and how many bits they come from. Zero is even odds, so the many that a
/// packet never uses cost nothing to make.
type Bit = [i16; 2];

const STEPS: usize = 64;
/// How far a bit moves its odds, in 65536: much at first, then less.
const RATES: [i32; STEPS] = {
    let mut rates = [0; STEPS];
    let mut n = 0;
    while n < STEPS {
        rates[n] = 0x20000 / (2 * n as i32 + 3);
        n += 1;
    }
    rates
};

/// The odds in 65536.
#[inline]
fn odds(bit: &Bit) -> u32 {
    (i32::from(bit[0]) + 0x8000).clamp(32, 0xFFFF - 32) as u32
}

#[inline]
fn learn([odds, seen]: &mut Bit, bit: bool) {
    let goal = if bit { 0x7FFF } else { -0x8000 };
    let now = i32::from(*odds);
    *odds = (now + ((goal - now) * RATES[*seen as usize % STEPS] >> 16)) as i16;
    *seen += i16::from(*seen < STEPS as i16 - 1);
}

/// How far to trust a narrow context by the bits it has seen, in 16.
const WEIGHTS: [u32; STEPS] = {
    let mut weights = [0; STEPS];
    let mut n = 0;
    while n < STEPS {
        weights[n] = 14 * n as u32 / (n as u32 + 8);
        n += 1;
    }
    weights
};

trait Coder {
    const WRITES: bool;
    fn code(&mut self, odds: u32, bit: bool) -> bool;

    #[inline]
    fn bit(&mut self, p: &mut Bit, bit: bool) -> bool {
        let bit = self.code(odds(p), bit);
        learn(p, bit);
        bit
    }

    /// Codes with a wide context until the narrow one knows more.
    #[inline]
    fn both(&mut self, wide: &mut Bit, narrow: &mut Bit, bit: bool) -> bool {
        let weight = WEIGHTS[narrow[1] as usize % STEPS];
        let bit = self.code((odds(wide) * (16 - weight) + odds(narrow) * weight) >> 4, bit);
        learn(wide, bit);
        learn(narrow, bit);
        bit
    }

    /// `bits` bits, the odds of each following from those before it.
    #[inline]
    fn tree(&mut self, odds: &mut [Bit], bits: u32, v: u32) -> u32 {
        let mut node = 1;
        for i in (0..bits).rev() {
            node = node << 1 | usize::from(self.bit(&mut odds[node], v >> i & 1 == 1));
        }
        node as u32 - (1 << bits)
    }

    /// How far back a shape is, below 65535: a length, then the bits below
    /// the leading one, of which the first two follow a pattern.
    fn distance(&mut self, odds: &mut [Bit; 160], v: u32) -> u32 {
        let v = v + 1;
        let bits = self.tree(&mut odds[..16], 4, 31 - v.leading_zeros());
        let mut out = 1;
        for i in (0..bits).rev() {
            let place = match bits - 1 - i {
                0 => 0,
                1 => 2 + (out & 1) as usize,
                _ => 4,
            };
            out = out << 1 | u32::from(self.bit(&mut odds[16 + bits as usize * 8 + place], v >> i & 1 == 1));
        }
        out - 1
    }

    /// The next cell's number, as a step from the last one's.
    fn step(&mut self, odds: &mut [Bit; 40], last: &mut i32, cell: usize) -> usize {
        let step = cell as i32 - *last;
        let back = self.bit(&mut odds[0], step < 0);
        let v = step.unsigned_abs();
        let length = 31 - v.max(1).leading_zeros();
        let mut n = 0;
        while n < 16 && self.bit(&mut odds[1 + n as usize], n < length) {
            n += 1;
        }
        let mut out = 1;
        for i in (0..n).rev() {
            out = out << 1 | i32::from(self.bit(&mut odds[20 + i as usize], v >> i & 1 == 1));
        }
        *last += if back { -out } else { out };
        *last as usize
    }
}

const TOP: u32 = 1 << 24;

/// A range coder with carries. Its first byte would always be zero, so it
/// leaves that out, and zeros at the end too.
struct Writer {
    out: Vec<u8>,
    at: Mark,
}

#[derive(Clone, Copy)]
struct Mark {
    len: usize,
    low: u64,
    range: u32,
    /// The last byte, which a carry can still change, and how many 0xFF
    /// bytes follow it.
    held: Option<u8>,
    full: usize,
}

impl Writer {
    fn new() -> Self {
        Self { out: Vec::new(), at: Mark { len: 0, low: 0, range: u32::MAX, held: None, full: 0 } }
    }

    fn mark(&self) -> Mark {
        Mark { len: self.out.len(), ..self.at }
    }

    fn back(&mut self, to: Mark) {
        self.out.truncate(to.len);
        self.at = to;
    }

    #[cold]
    fn shift(&mut self) {
        let m = &mut self.at;
        if m.low < 0xFF00_0000 || m.low > u64::from(u32::MAX) {
            let carry = (m.low >> 32) as u8;
            self.out.extend(m.held.map(|held| held.wrapping_add(carry)));
            self.out.extend(std::iter::repeat_n(0xFFu8.wrapping_add(carry), std::mem::take(&mut m.full)));
            m.held = Some((m.low >> 24) as u8);
        } else {
            m.full += 1;
        }
        m.low = (m.low & 0x00FF_FFFF) << 8;
    }

    /// The bytes so far, with the most that `finish` adds.
    fn size(&self) -> usize {
        self.out.len() + self.at.full + 5
    }

    fn finish(mut self) -> Vec<u8> {
        // The roundest number that is left in the range.
        let m = &mut self.at;
        let end = |bits: u32| (m.low + (1 << bits) - 1) >> bits << bits;
        m.low = [24, 16, 8, 0].map(end).into_iter().find(|end| end - m.low < u64::from(m.range)).unwrap();
        for _ in 0..5 {
            self.shift();
        }
        let len = self.out.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
        self.out.truncate(len);
        self.out
    }
}

impl Coder for Writer {
    const WRITES: bool = true;
    #[inline]
    fn code(&mut self, odds: u32, bit: bool) -> bool {
        let bound = (self.at.range >> 16) * odds;
        if bit {
            self.at.range = bound;
        } else {
            self.at.low += u64::from(bound);
            self.at.range -= bound;
        }
        while self.at.range < TOP {
            self.at.range <<= 8;
            self.shift();
        }
        bit
    }
}

struct Reader<'a> {
    input: &'a [u8],
    at: usize,
    code: u32,
    range: u32,
}

impl<'a> Reader<'a> {
    fn new(input: &'a [u8]) -> Self {
        let mut reader = Self { input, at: 0, code: 0, range: u32::MAX };
        (0..4).for_each(|_| reader.shift());
        reader
    }

    fn shift(&mut self) {
        self.code = self.code << 8 | u32::from(self.input.get(self.at).copied().unwrap_or(0));
        self.at += 1;
    }
}

impl Coder for Reader<'_> {
    const WRITES: bool = false;
    #[inline]
    fn code(&mut self, odds: u32, _: bool) -> bool {
        let bound = (self.range >> 16) * odds;
        let bit = self.code < bound;
        if bit {
            self.range = bound;
        } else {
            self.code -= bound;
            self.range -= bound;
        }
        while self.range < TOP {
            self.range <<= 8;
            self.shift();
        }
        bit
    }
}

/// The pictures a packet works with, each row with room around it for the
/// neighbours of its ends. A pixel that the packet knows nothing of is 0.
struct Sheet {
    shape: Shape,
    /// The first cell, and the first one after the rows it covers.
    first: usize,
    end: usize,
    stride: usize,
    /// The old pixels it learned from, and which cells those are.
    old: Vec<u32>,
    learned: Vec<bool>,
    /// What the viewer has with the packet applied so far, and which cells
    /// that changed.
    now: Vec<u32>,
    written: Vec<bool>,
}

const LEFT: usize = 4;
const RIGHT: usize = 3;
const ABOVE: usize = 3;

impl Sheet {
    fn new(shape: Shape, rows: &Range<usize>) -> Self {
        let (first, end) = (rows.start * shape.cols(), rows.end * shape.cols());
        let stride = LEFT + shape.width + RIGHT;
        let size = stride * (ABOVE + shape.height.min(rows.end * CELL_H) - rows.start * CELL_H);
        let cells = vec![false; end - first];
        Self { shape, first, end, stride, old: vec![0; size], learned: cells.clone(), now: vec![0; size], written: cells }
    }

    /// The index of a cell's first pixel, and its size.
    fn place(&self, cell: usize) -> (usize, usize, usize) {
        let (x, y, w, h) = self.shape.place(cell);
        ((ABOVE + y - self.first / self.shape.cols() * CELL_H) * self.stride + LEFT + x, w, h)
    }

    /// Marks a cell in a list, unless it lies elsewhere or was marked.
    fn mark(&mut self, cell: usize, old: bool) -> bool {
        let marks = if old { &mut self.learned } else { &mut self.written };
        (self.first..self.end).contains(&cell) && !std::mem::replace(&mut marks[cell - self.first], true)
    }

    /// The rows around a piece as the viewer has them now.
    #[inline]
    fn rows(&self, at: usize) -> Rows {
        let mut rows = [[0; LEFT + PIECE + RIGHT]; 4];
        for (n, row) in rows.iter_mut().enumerate() {
            let from = &self.now[at - n * self.stride - LEFT..];
            let len = row.len().min(from.len());
            row[..len].copy_from_slice(&from[..len]);
        }
        rows
    }

    /// A cell's canonical bytes as the viewer has them now.
    fn pack(&self, cell: usize) -> Vec<u8> {
        let (first, w, h) = self.place(cell);
        let mut out = Vec::with_capacity(self.shape.bytes(cell));
        for row in (0..h).map(|y| &self.now[first + y * self.stride..][..w]) {
            match (self.shape.format, self.shape.alpha) {
                (PixelFormat::Rgb332, false) => out.extend(row.iter().map(|&v| v as u8)),
                (PixelFormat::Rgb565, false) => out.extend(row.iter().flat_map(|&v| (v as u16).to_le_bytes())),
                (PixelFormat::Rgb332, true) => out.extend(row.iter().flat_map(|&v| [v as u8, (v >> 16) as u8])),
                (PixelFormat::Rgb565, true) => out.extend(row.iter().flat_map(|&v| [v as u8, (v >> 8) as u8, (v >> 16) as u8])),
            }
        }
        out
    }

    /// The pixel that a move leads to.
    #[inline]
    fn follow(&self, at: usize, m: Move) -> u32 {
        let picture = if m.born & 1 == 1 { &self.old } else { &self.now };
        picture.get(at.wrapping_add_signed(m.by as isize)).copied().unwrap_or(0)
    }
}

/// Where the likeness of a pixel is.
#[derive(Clone, Copy, Default)]
struct Move {
    /// Which start brought it: later ones win, and 0 is no move. The lowest
    /// bit is set for the old picture.
    born: u32,
    by: i32,
}

/// A pixel that is up next: its index, the moves that reach it and the old
/// pixel there.
struct Place {
    at: usize,
    moved: Move,
    /// The newest move of a column just right of it.
    other: Move,
    old: Option<u32>,
}

/// The values that a pixel turned out not to have.
#[derive(Default)]
struct Tried {
    values: [u32; 11],
    n: usize,
}

impl Tried {
    fn has(&self, v: u32) -> bool {
        self.values[..self.n].contains(&v)
    }

    fn add(&mut self, v: u32) {
        self.values[self.n] = v;
        self.n += 1;
    }
}

/// Four rows of pixels from LEFT before a piece to RIGHT after it: its own,
/// and those one, two and three above.
type Rows = [[u32; LEFT + PIECE + RIGHT]; 4];

/// The pixels around one.
struct Near {
    w: u32,
    n: u32,
    nw: u32,
    ne: u32,
    /// Those are one colour, and so is the second to its left.
    flat: bool,
    /// Hashes of 16, 10 and 5 neighbours, unless it is flat there.
    hashes: [u32; 3],
}

impl Near {
    /// Of the pixel LEFT after `x` in the first of four rows, each one above
    /// the last.
    #[inline]
    fn new<const N: usize>([row, above, second, third]: [&[u32; N]; 4], x: usize) -> Self {
        let (w, ww, n, nw, ne) = (row[x + 3], row[x + 2], above[x + 4], above[x + 3], above[x + 5]);
        let mut near = Self { w, n, nw, ne, flat: w == ww && w == n && n == nw && n == ne, hashes: [0; 3] };
        if near.flat {
            return near;
        }
        // Two or three of them share a multiplication.
        let part = |a: u32, b: u32, c: u32, k: u32| (a ^ b.rotate_left(11) ^ c.rotate_left(22)).wrapping_mul(k);
        let low = part(w, ww, 0, 0x9E37_79B1).wrapping_add(part(n, nw, ne, 0x85EB_CA77));
        let mid = low.wrapping_add(part(row[x + 1], above[x + 6], second[x + 4], 0xC2B2_AE3D))
            .wrapping_add(part(second[x + 5], second[x + 3], 0, 0x27D4_EB2F));
        let high = mid.wrapping_add(part(row[x], above[x + 7], above[x + 2], 0x1656_67B1))
            .wrapping_add(part(second[x + 6], above[x + 1], third[x + 4], 0xD6E8_FEB9));
        near.hashes = [high, mid, low].map(|h| (h ^ h >> 15).wrapping_mul(0x2C1B_3C6D));
        near
    }
}

/// What came after each hash: 24 bits of pixel, 5 more of the hash and 3
/// bits of trust, 0 for none.
struct Table {
    slots: Vec<u32>,
    shift: u32,
}

impl Table {
    fn new(bits: u32) -> Self {
        Self { slots: vec![0; 1 << bits], shift: 32 - bits }
    }

    #[inline]
    fn get(&self, hash: u32) -> Option<(u32, usize)> {
        let slot = self.slots[(hash >> self.shift) as usize];
        (slot >> 29 != 0 && slot >> 24 & 31 == hash >> 3 & 31).then_some((slot & 0xFF_FFFF, (slot >> 29) as usize))
    }

    #[inline]
    fn put(&mut self, hash: u32, value: u32) {
        let (slot, tag) = (&mut self.slots[(hash >> self.shift) as usize], hash >> 3 & 31);
        let trust = *slot >> 29;
        *slot = match trust {
            1.. if *slot & 0x1FFF_FFFF == tag << 24 | value => *slot + (u32::from(trust < 7) << 29),
            3.. if *slot >> 24 & 31 == tag => *slot & 0x1FFF_FFFF | trust / 2 << 29,
            _ => 1 << 29 | tag << 24 | value,
        };
    }
}

/// How many patterns the largest table holds, as a power of two.
const SMALL: u32 = 11;
const LARGE: u32 = 16;
/// How many of the latest colours have a rank.
const RANKS: usize = 256;
/// The pixels of a row that are foretold together.
const PIECE: usize = 16;
/// A shape can reach this far left of where it began.
const BESIDE: usize = 6;

/// Every adaptive bit, by what it decides.
struct Odds {
    step: [Bit; 40],
    picture: [Bit; 2],
    same: [Bit; 3 * 16],
    same_beside: [Bit; 3 * 64],
    kept: [Bit; 16],
    kept_beside: [Bit; 64],
    piece: [Bit; 6],
    piece_beside: [Bit; 6 * 4],
    first: [Bit; 6 * 3 * 3 * 3 * 2],
    first_near: Vec<Bit>,
    later: [Bit; 4 * 6 * 8 * 4],
    start: [Bit; 2],
    distance: [Bit; 160],
    near: [Bit; 5 * 4 * 2],
    ranked: [Bit; 8],
    rank: [Bit; RANKS],
    like: Bit,
    alpha: [Bit; 256],
    channels: [[[Bit; 64]; 3]; 5],
    /// Made for the first picture.
    shade: Vec<Bit>,
}

const SHADES: usize = 48;

impl Odds {
    fn new() -> Self {
        let even = Bit::default();
        Self {
            step: [even; 40], picture: [even; 2], same: [even; 3 * 16], same_beside: [even; 3 * 64], kept: [even; 16], kept_beside: [even; 64],
            piece: [even; 6], piece_beside: [even; 6 * 4], first: [even; 6 * 3 * 3 * 3 * 2], first_near: vec![even; 6 * 3 * 3 * 3 * 8 * 6 * 4], later: [even; 4 * 6 * 8 * 4],
            start: [even; 2], distance: [even; 160], near: [even; 5 * 4 * 2], ranked: [even; 8], rank: [even; RANKS], like: even,
            alpha: [even; 256], channels: [[[even; 64]; 3]; 5], shade: Vec::new(),
        }
    }
}

struct Model {
    sheet: Sheet,
    tables: [Table; 3],
    /// What the old picture's colours became.
    changes: Table,
    /// Where something begins on flat ground: twice the index, and one more
    /// for the old picture.
    starts: Vec<u32>,
    /// The move each column used last.
    above: Vec<Move>,
    /// The latest colours that weren't their neighbours'.
    ranks: [u32; RANKS],
    /// A bit for each of the last pixels whose first guess was wrong.
    misses: usize,
    /// The cell before: its number, whether it was a picture, how it coded
    /// each row, and the move at the end of each.
    last: usize,
    picture: bool,
    rows: [usize; CELL_H],
    edge: [Move; CELL_H],
    /// Whether each piece of the row above was foretold.
    hits: Vec<usize>,
    odds: Box<Odds>,
}

impl Model {
    fn new(sheet: Sheet, bits: u32) -> Self {
        let shape = sheet.shape;
        Self {
            sheet,
            tables: [Table::new(bits), Table::new(bits - 1), Table::new(bits - 3)],
            changes: Table::new(10),
            starts: Vec::new(),
            above: vec![Move::default(); shape.width],
            ranks: [0; RANKS],
            misses: 0,
            last: usize::MAX - 1,
            picture: false,
            rows: [0; CELL_H],
            edge: [Move::default(); CELL_H],
            hits: vec![0; shape.width.div_ceil(PIECE)],
            odds: Box::new(Odds::new()),
        }
    }

    /// Learns from pixels that the viewer already has.
    fn learn(&mut self, cell: usize, pixels: &[u32; AREA]) {
        let (first, w, h) = self.sheet.place(cell);
        let stride = self.sheet.stride;
        for (y, row) in pixels.chunks_exact(CELL_W).take(h).enumerate() {
            let at = first + y * stride;
            self.sheet.old[at..at + w].copy_from_slice(&row[..w]);
            self.sheet.now[at..at + w].copy_from_slice(&row[..w]);
            if y > 0 && row == &pixels[(y - 1) * CELL_W..][..CELL_W] {
                continue;
            }
            for (i, piece) in row[..w].chunks(PIECE).enumerate() {
                let at = at + i * PIECE;
                let rows = self.sheet.rows(at);
                let ground = rows[0][LEFT - 1];
                // Nothing to learn from blank ground.
                let same = |row: &[u32]| row.iter().fold(0, |odd, v| odd | v ^ ground) == 0;
                if same(piece) && rows[0][LEFT - 2] == ground && same(&rows[1][LEFT - 1..=LEFT + piece.len()]) {
                    continue;
                }
                for (x, &v) in piece.iter().enumerate() {
                    let near = Near::new(rows.each_ref(), x);
                    self.remember(&near, v, at + x, 1);
                    if ![near.w, near.n, near.nw, near.ne].contains(&v) {
                        self.rank(v);
                    }
                }
            }
        }
    }

    /// Learns what a pixel is among its neighbours.
    #[inline]
    fn remember(&mut self, near: &Near, v: u32, at: usize, old: u32) {
        if near.flat {
            if v != near.w {
                self.starts.push((at as u32) << 1 | old);
            }
        } else if self.tables[0].get(near.hashes[0]) != Some((v, 7)) {
            // Nothing is new about what the widest table knows for certain.
            for (table, hash) in self.tables.iter_mut().zip(near.hashes) {
                table.put(hash, v);
            }
        }
    }

    /// Makes a colour the latest.
    fn rank(&mut self, v: u32) {
        let at = self.ranks.iter().position(|&r| r == v).unwrap_or(RANKS - 1);
        self.ranks.copy_within(..at, 1);
        self.ranks[0] = v;
    }

    /// Codes a cell: `pixels` for a writer, anything for a reader. `find`
    /// looks for what begins at an index among the starts.
    fn cell<C: Coder>(&mut self, c: &mut C, cell: usize, pixels: &[u32; AREA], find: &mut dyn FnMut(&Self, usize) -> Option<usize>) {
        let (first, w, h) = self.sheet.place(cell);
        let stride = self.sheet.stride;
        let learned = self.sheet.learned[cell - self.sheet.first];
        let beside = self.last.wrapping_add(1) == cell && !cell.is_multiple_of(self.sheet.shape.cols());
        self.last = cell;
        let picture = C::WRITES && self.is_picture(pixels, w, h);
        self.picture = c.bit(&mut self.odds.picture[usize::from(self.picture)], picture);
        if self.picture && self.odds.shade.is_empty() {
            self.odds.shade = vec![Bit::default(); 8 * 5 * 3 * 9 * SHADES];
        }
        let mut before = 0;
        for y in 0..h {
            let at = first + y * stride;
            let wanted = &pixels[y * CELL_W..][..w];
            let (above, row) = self.sheet.now.split_at_mut(at);
            let (above, row) = (&above[at - stride..][..w], &mut row[..w]);
            let old = &self.sheet.old[at..at + w];
            let known = if learned { 1 + usize::from(old == above) } else { 0 };
            let side = before << 2 | if beside { self.rows[y] } else { 3 };
            // The row above again, or the row that was here.
            let odds = &mut *self.odds;
            let same = c.both(&mut odds.same[known * 16 + before], &mut odds.same_beside[known * 64 + side], C::WRITES && wanted == above);
            let kept = !same && known == 1 && c.both(&mut odds.kept[before], &mut odds.kept_beside[side], C::WRITES && wanted == old);
            if same {
                row.copy_from_slice(above);
            } else if kept {
                row.copy_from_slice(old);
            } else if self.picture {
                for (x, &v) in wanted.iter().enumerate() {
                    self.sheet.now[at + x] = self.shade(c, v, at + x);
                }
            } else {
                let turn = if beside { self.edge[y] } else { Move::default() };
                self.line(c, wanted, at, learned, turn, find);
            }
            self.rows[y] = usize::from(kept) | usize::from(same) << 1;
            self.edge[y] = self.above[column(at + w - 1, stride)];
            before = before << 2 & 15 | self.rows[y];
        }
    }

    /// Whether a cell looks like a picture: many pixels equal no neighbour,
    /// and few of those come as they did before.
    fn is_picture(&self, pixels: &[u32; AREA], w: usize, h: usize) -> bool {
        let rows = &pixels.as_chunks::<CELL_W>().0[..h];
        let new = |y: usize, x: usize| rows[y][x] != rows[y][x - 1] && !rows[y - 1][x - 1..=x + 1].contains(&rows[y][x]);
        let count = (1..h).map(|y| (1..w.max(2) - 1).filter(|&x| new(y, x)).count()).sum::<usize>();
        if count * 3 <= w * h {
            return false;
        }
        let (mut some, mut known) = (0, 0);
        for y in (ABOVE..h).step_by(4) {
            for x in (LEFT..w.saturating_sub(RIGHT)).filter(|&x| new(y, x)) {
                let near = Near::new([&rows[y], &rows[y - 1], &rows[y - 2], &rows[y - 3]], x - LEFT);
                some += 1;
                known += usize::from(self.tables[0].get(near.hashes[0]).is_some_and(|guess| guess.0 == rows[y][x]));
            }
        }
        known * 2 <= some
    }

    /// Codes a row of a cell, in pieces that turn out as foretold and the
    /// pixels of those that don't.
    fn line<C: Coder>(&mut self, c: &mut C, wanted: &[u32], at: usize, learned: bool, mut turn: Move, find: &mut dyn FnMut(&Self, usize) -> Option<usize>) {
        let first = column(at, self.sheet.stride);
        for (i, wanted) in wanted.chunks(PIECE).enumerate() {
            let x = i * PIECE;
            if !self.piece(c, wanted, at + x, first + x, turn) {
                turn = self.dots(c, wanted, at + x, first + x, learned, turn, find);
            }
        }
    }

    /// Codes whether a piece is what its moves say, or else the row above,
    /// and then writes it.
    fn piece<C: Coder>(&mut self, c: &mut C, wanted: &[u32], at: usize, first: usize, turn: Move) -> bool {
        let mut guess = [0; PIECE];
        let ground = self.sheet.now[at - 1];
        let (mut moves, mut blank) = (0, true);
        for (i, v) in guess[..wanted.len()].iter_mut().enumerate() {
            let above = self.above[first + i];
            let m = if turn.born > above.born { turn } else { above };
            *v = if m.born > 0 { self.sheet.follow(at + i, m) } else { self.sheet.now[at + i - self.sheet.stride] };
            moves += usize::from(m.born > 0);
            blank &= *v == ground;
        }
        let guess = &guess[..wanted.len()];
        let some = usize::from(moves > 0) + usize::from(moves == wanted.len());
        let place = first / PIECE;
        let hits = self.hits[place] | self.hits[place.saturating_sub(1)] << 1;
        let context = (some * 2 + usize::from(blank)) * 4 + hits;
        let hit = c.both(&mut self.odds.piece[some * 2 + usize::from(blank)], &mut self.odds.piece_beside[context], C::WRITES && wanted == guess);
        self.hits[place] = usize::from(hit);
        if hit {
            self.sheet.now[at..at + guess.len()].copy_from_slice(guess);
            for m in self.above[first..first + guess.len()].iter_mut().filter(|m| turn.born > m.born) {
                *m = turn;
            }
        }
        hit
    }

    /// Codes pixels one by one.
    #[allow(clippy::too_many_arguments)]
    fn dots<C: Coder>(&mut self, c: &mut C, wanted: &[u32], at: usize, first: usize, learned: bool, mut turn: Move,
        find: &mut dyn FnMut(&Self, usize) -> Option<usize>) -> Move {
        // The newest move just right of the pixel, and where that is.
        let (mut other, mut reach) = (Move::default(), 0);
        let mut rows = self.sheet.rows(at);
        for (x, &v) in wanted.iter().enumerate() {
            let (at, column) = (at + x, first + x);
            let near = Near::new(rows.each_ref(), x);
            if reach <= column {
                other = Move::default();
                for (i, m) in self.above[column + 1..].iter().take(BESIDE).enumerate() {
                    if m.born > other.born {
                        (other, reach) = (*m, column + 1 + i);
                    }
                }
            } else if let Some(m) = self.above.get(column + BESIDE).filter(|m| m.born > other.born) {
                (other, reach) = (*m, column + BESIDE);
            }
            let mut moved = self.above[column];
            if turn.born > moved.born {
                moved = turn;
            }
            if moved.born == 0 {
                moved = if other.born > 0 || column == 0 { other } else { self.above[column - 1] };
            }
            let place = Place { at, moved, other, old: learned.then(|| self.sheet.old[at]) };
            let (v, used) = self.pixel(c, v, &near, &place, find);
            self.above[column] = used;
            if turn.born > 0 || used.born > moved.born {
                turn = used;
            }
            rows[0][LEFT + x] = v;
            self.sheet.now[at] = v;
            self.remember(&near, v, at, 0);
            if let Some(old) = place.old {
                self.changes.put(old.wrapping_mul(0x9E37_79B1), v);
            }
        }
        turn
    }

    /// Codes a pixel. Returns it with the move that foretold it, if any.
    #[inline]
    fn pixel<C: Coder>(&mut self, c: &mut C, v: u32, near: &Near, place: &Place, find: &mut dyn FnMut(&Self, usize) -> Option<usize>) -> (u32, Move) {
        // By a move, a newer move beside it, the widest table, what the old
        // colour became elsewhere, and the narrower tables: value and trust.
        let mut guesses = [None; 6];
        if place.moved.born > 0 {
            guesses[0] = Some((self.sheet.follow(place.at, place.moved), 0));
        }
        if place.other.born > place.moved.born {
            guesses[1] = Some((self.sheet.follow(place.at, place.other), 0));
        }
        // Flat ground goes on being flat.
        guesses[2] = if near.flat { Some((near.w, 7)) } else { self.tables[0].get(near.hashes[0]) };
        guesses[3] = place.old.map(|old| self.changes.get(old.wrapping_mul(0x9E37_79B1)).unwrap_or((old, 0)));
        let narrower = !near.flat && (guesses[0].is_none() || guesses[2].is_none());
        if narrower {
            guesses[4] = self.tables[1].get(near.hashes[1]);
            guesses[5] = self.tables[2].get(near.hashes[2]);
        }
        let Some(kind) = guesses.iter().position(Option::is_some) else {
            return self.begin(c, v, near, place, &mut Tried::default(), find);
        };
        let (value, trust) = guesses[kind].unwrap_or_default();
        let agree = |guess: Option<(u32, usize)>| guess.map_or(0, |g| 1 + usize::from(g.0 == value));
        let table = match kind {
            0 | 1 => guesses[2].or(guesses[4]).or(guesses[5]),
            2 | 3 => guesses[4].or(guesses[5]),
            4 => guesses[5],
            _ => None,
        };
        let trust = if kind < 2 { table.map_or(0, |t| t.1) } else { trust };
        let beside = if kind == 0 { agree(guesses[1]) } else { 0 };
        let changed = if kind == 3 { 0 } else { agree(guesses[3]) };
        let alike = usize::from(value == near.w) | if near.flat { 4 } else { usize::from(value == near.n) << 1 };
        let wide = ((kind * 3 + beside) * 3 + agree(table)) * 3 + [0, 1, 1, 1, 2, 2, 2, 2][trust & 7];
        let narrow = ((((kind * 3 + beside) * 3 + changed) * 3 + agree(table)) * 8 + trust) * 6 + alike;
        let odds = &mut *self.odds;
        let hit = c.both(&mut odds.first[wide * 2 + (self.misses & 1)], &mut odds.first_near[narrow * 4 + (self.misses & 3)], C::WRITES && v == value);
        self.misses = self.misses << 1 | usize::from(!hit);
        if hit {
            return (value, if kind == 0 { place.moved } else { Move::default() });
        }
        if !narrower && !near.flat {
            guesses[4] = self.tables[1].get(near.hashes[1]);
            guesses[5] = self.tables[2].get(near.hashes[2]);
        }
        self.second(c, v, near, place, kind, &guesses, find)
    }

    /// A pixel whose first guess was wrong.
    #[allow(clippy::too_many_arguments)]
    #[cold]
    fn second<C: Coder>(&mut self, c: &mut C, v: u32, near: &Near, place: &Place, first: usize, guesses: &[Option<(u32, usize)>; 6],
        find: &mut dyn FnMut(&Self, usize) -> Option<usize>) -> (u32, Move) {
        let mut tried = Tried::default();
        tried.add(guesses[first].unwrap_or_default().0);
        for (kind, guess) in guesses.iter().enumerate().skip(first + 1) {
            let Some((value, trust)) = guess.filter(|g| !tried.has(g.0)) else { continue };
            let odds = &mut self.odds.later[((tried.n.min(3) * 6 + kind) * 8 + trust) * 4 + (self.misses >> 1 & 3)];
            if c.bit(odds, C::WRITES && v == value) {
                return (value, if kind == 1 { place.other } else { Move::default() });
            }
            tried.add(value);
        }
        self.begin(c, v, near, place, &mut tried, find)
    }

    /// A pixel that no guess foretold.
    fn begin<C: Coder>(&mut self, c: &mut C, v: u32, near: &Near, place: &Place, tried: &mut Tried,
        find: &mut dyn FnMut(&Self, usize) -> Option<usize>) -> (u32, Move) {
        // Something begins on flat ground. Often it has been seen before.
        if near.flat && tried.has(near.w) && !self.starts.is_empty() {
            let found = if C::WRITES { find(self, place.at) } else { None };
            if c.bit(&mut self.odds.start[usize::from(place.moved.born > 0)], found.is_some()) {
                let last = self.starts.len() - 1;
                let back = c.distance(&mut self.odds.distance, found.map_or(0, |k| (last - k) as u32)) as usize;
                let from = self.starts[last - back.min(last)];
                let m = Move { born: (last as u32 + 1) << 1 | from & 1, by: (from >> 1) as i32 - place.at as i32 };
                return (self.sheet.follow(place.at, m), m);
            }
        }
        for (i, value) in [place.old, Some(near.w), Some(near.n), Some(near.ne), Some(near.nw)].into_iter().enumerate() {
            let Some(value) = value.filter(|&value| !tried.has(value)) else { continue };
            if c.bit(&mut self.odds.near[(i * 4 + (self.misses >> 1 & 3)) * 2 + usize::from(near.flat)], C::WRITES && v == value) {
                return (value, Move::default());
            }
            tried.add(value);
        }
        let rank = if C::WRITES { self.ranks.iter().position(|&r| r == v) } else { None };
        let v = if c.bit(&mut self.odds.ranked[self.misses >> 1 & 7], rank.is_some()) {
            self.ranks[c.tree(&mut self.odds.rank, 8, rank.unwrap_or(0) as u32) as usize]
        } else {
            self.surprise(c, v, near)
        };
        self.rank(v);
        (v, Move::default())
    }

    /// A colour not seen lately, as its distance from the likely one.
    fn surprise<C: Coder>(&mut self, c: &mut C, v: u32, near: &Near) -> u32 {
        let format = self.sheet.shape.format;
        let [w, n, nw, v3] = [near.w, near.n, near.nw, v].map(|v| channels(format, v));
        let busy = match (w[0] - nw[0]).abs() + (n[0] - nw[0]).abs() { 0 => 0, 1..=2 => 1, 3..=5 => 2, 6..=11 => 3, _ => 4 };
        let (mut out, mut lead) = ([0; 3], 0);
        for (i, bits) in widths(format).into_iter().enumerate() {
            let size = 1 << bits;
            let likely = (smooth(w[i], n[i], nw[i]) + lead).clamp(0, size - 1);
            // 0, -1, 1, -2, 2 and so on, around the ends.
            let off = v3[i] - likely & size - 1;
            let folded = if off < size / 2 { off * 2 } else { (size - off) * 2 - 1 };
            let folded = c.tree(&mut self.odds.channels[busy][i], bits, folded as u32) as i32;
            let off = if folded & 1 == 0 { folded / 2 } else { -(folded + 1) / 2 };
            out[i] = likely + off & size - 1;
            if i == 0 {
                lead = off >> 1;
            }
        }
        self.join(c, format, out, v, near.w)
    }

    /// A picture's pixel, the same way with closer attention.
    fn shade<C: Coder>(&mut self, c: &mut C, v: u32, at: usize) -> u32 {
        let format = self.sheet.shape.format;
        let stride = self.sheet.stride;
        let near = [at - 1, at - stride, at - stride - 1, at - stride + 1, at - 2, at - 2 * stride].map(|i| self.sheet.now[i]);
        let [w, n, nw, ne, ww, nn] = near.map(|v| channels(format, v));
        let v3 = channels(format, v);
        let busy = (w[0] - nw[0]).abs() + (n[0] - nw[0]).abs() + (n[0] - ne[0]).abs() + (w[0] - ww[0]).abs() + (n[0] - nn[0]).abs();
        let busy = match busy { 0 => 0, 1 => 1, 2..=3 => 2, 4..=6 => 3, 7..=11 => 4, 12..=20 => 5, 21..=40 => 6, _ => 7 };
        let (mut out, mut lead, mut class) = ([0; 3], 0, 0);
        for (i, bits) in widths(format).into_iter().enumerate() {
            let size = 1 << bits;
            let slope = (w[i] + n[i]) * 2 + ne[i] - nw[i] + 2 >> 2;
            let likely = ((slope + smooth(w[i], n[i], nw[i]) + 1 >> 1) + lead).clamp(0, size - 1);
            let sign = |v: i32| if v > likely { 2 } else { usize::from(v < likely) };
            let context = (((busy * 5 + class) * 3 + i) * 3 + sign(w[i])) * 3 + sign(n[i]);
            let off = (v3[i] - likely + size / 2 & size - 1) - size / 2;
            let off = away(c, &mut self.odds.shade[context * SHADES..][..SHADES], off, size / 2);
            out[i] = likely + off & size - 1;
            if i == 0 {
                lead = off >> 1;
            }
            class = match off { 0 => 0, 1 => 1, -1 => 2, 2.. => 3, _ => 4 };
        }
        self.join(c, format, out, v, near[0])
    }

    fn join<C: Coder>(&mut self, c: &mut C, format: PixelFormat, [g, r, b]: [i32; 3], v: u32, w: u32) -> u32 {
        let color = match format {
            PixelFormat::Rgb565 => r << 11 | g << 5 | b,
            PixelFormat::Rgb332 => r << 5 | g << 2 | b,
        } as u32;
        if !self.sheet.shape.alpha {
            return color;
        }
        let like = c.bit(&mut self.odds.like, C::WRITES && v >> 16 == w >> 16);
        color | if like { w >> 16 } else { c.tree(&mut self.odds.alpha, 8, v >> 16) } << 16
    }
}

/// The column that an index lies in.
fn column(at: usize, stride: usize) -> usize {
    at % stride - LEFT
}

/// Green, red and blue, and their bits.
fn channels(format: PixelFormat, v: u32) -> [i32; 3] {
    match format {
        PixelFormat::Rgb565 => [v >> 5 & 63, v >> 11 & 31, v & 31],
        PixelFormat::Rgb332 => [v >> 2 & 7, v >> 5 & 7, v & 3],
    }.map(|v| v as i32)
}

fn widths(format: PixelFormat) -> [u32; 3] {
    match format {
        PixelFormat::Rgb565 => [6, 5, 5],
        PixelFormat::Rgb332 => [3, 3, 2],
    }
}

/// What a flat or evenly sloping surface would have next.
fn smooth(w: i32, n: i32, nw: i32) -> i32 {
    (w + n - nw).clamp(w.min(n), w.max(n))
}

/// A distance from -`most` to `most` - 1.
fn away<C: Coder>(c: &mut C, odds: &mut [Bit], off: i32, most: i32) -> i32 {
    if c.bit(&mut odds[0], off == 0) {
        return 0;
    }
    let less = c.bit(&mut odds[1], off < 0);
    let size = off.abs();
    let mut n = 1;
    while n < 7 && c.bit(&mut odds[1 + n as usize], size > n) {
        n += 1;
    }
    if n == 7 {
        n += c.tree(&mut odds[16..], 5, (size - 7).max(0) as u32) as i32;
    }
    if less { -n.min(most) } else { n.min(most - 1) }
}

/// Where an encoder finds shapes again: chains of starts by what follows.
struct Finder {
    heads: Vec<u32>,
    links: Vec<u32>,
    /// The new picture from two pixels left of the cell at hand to ROWS
    /// below it.
    ahead: Vec<u32>,
    first: usize,
}

const HEADS: usize = 4096;
/// The rows a shape's key covers, and those that count when choosing one.
const KEY: usize = 4;
const ROWS: usize = 24;
/// The columns that count: two to the left of a start, and more on.
const WIDE: usize = 10;
/// How many to look at.
const TRIES: usize = 128;
const AHEAD: usize = CELL_W + WIDE;

impl Finder {
    fn new(old: &Model) -> Self {
        let mut finder = Self { heads: vec![0; HEADS], links: Vec::new(), ahead: vec![0; AHEAD * (CELL_H + ROWS)], first: 0 };
        for &start in &old.starts {
            finder.add(&old.sheet.old, old.sheet.stride, start as usize / 2 - 2);
        }
        finder
    }

    fn key(picture: &[u32], stride: usize, at: usize) -> usize {
        let rows = (0..KEY).filter_map(|j| picture.get(at + j * stride..at + j * stride + 8));
        rows.flatten().fold(0u32, |h, v| (h.rotate_left(5) ^ v).wrapping_mul(0x9E37_79B1)) as usize % HEADS
    }

    fn add(&mut self, picture: &[u32], stride: usize, at: usize) {
        let key = Self::key(picture, stride, at);
        self.links.push(self.heads[key]);
        self.heads[key] = self.links.len() as u32;
    }

    /// Goes on to the cell whose first pixel is at `first`.
    fn enter(&mut self, first: usize, (x, y): (usize, usize), picture: Picture) {
        self.first = first;
        for (j, row) in self.ahead.chunks_exact_mut(AHEAD).enumerate() {
            picture(x as i32 - 2, (y + j) as i32, row);
        }
    }

    /// Where a pixel of the cell is in `ahead`, two to the left.
    fn place(&self, model: &Model, at: usize) -> usize {
        let (x, y) = ((at - self.first) % model.sheet.stride, (at - self.first) / model.sheet.stride);
        y * AHEAD + x
    }

    /// Takes in what began in this cell since the last time.
    fn follow(&mut self, model: &Model) {
        let ahead = std::mem::take(&mut self.ahead);
        for &start in &model.starts[self.links.len()..] {
            self.add(&ahead, AHEAD, self.place(model, start as usize / 2));
        }
        self.ahead = ahead;
    }

    /// The start that stays like a pixel's surroundings for the most rows,
    /// or the latest of those.
    fn find(&mut self, model: &Model, at: usize) -> Option<usize> {
        self.follow(model);
        let here = self.place(model, at);
        let mut best = (KEY - 1, None);
        let mut next = self.heads[Self::key(&self.ahead, AHEAD, here)] as usize;
        for _ in 0..TRIES {
            let Some(k) = next.checked_sub(1).filter(|k| model.starts.len() - k < 0xFFFF) else { break };
            let start = model.starts[k] as usize;
            let picture = if start & 1 == 1 { &model.sheet.old } else { &model.sheet.now };
            let rows = (0..ROWS).take_while(|j| {
                let (there, here) = (start / 2 - 2 + j * model.sheet.stride, here + j * AHEAD);
                picture.get(there..there + WIDE) == Some(&self.ahead[here..here + WIDE])
            }).count();
            if rows > best.0 {
                best = (rows, Some(k));
            }
            if rows == ROWS {
                break;
            }
            next = self.links[k] as usize;
        }
        best.1
    }
}

/// Fills in the new picture's pixels from (x, y) on to the right, as
/// `Shape::pixel` gives them, with 0 outside the window.
pub type Picture<'a> = &'a dyn Fn(i32, i32, &mut [u32]);

/// Writes one packet.
pub struct Encoder<'a> {
    model: Model,
    out: Writer,
    finder: Finder,
    picture: Picture<'a>,
    bits: u32,
    rows: Range<usize>,
    count: usize,
    last: i32,
    mark: Mark,
}

impl<'a> Encoder<'a> {
    /// For some of `cells`. `old` are those to learn from, with the bytes
    /// that the viewer has of them.
    pub fn new(shape: Shape, cells: &[usize], old: &[(usize, &[u8])], picture: Picture<'a>) -> Self {
        assert!(!cells.is_empty() && old.len() <= MAX_CELLS);
        let row = |cell: usize| cell / shape.cols();
        let rows = cells.iter().copied().chain(old.iter().map(|o| o.0)).map(row);
        let (first, last) = rows.fold((usize::MAX, 0), |(a, b), row| (a.min(row), b.max(row)));
        let bits = (usize::BITS - ((cells.len() + old.len()) * AREA).leading_zeros()).clamp(SMALL, LARGE);
        let rows = first..last + 1;
        let mut model = Model::new(Sheet::new(shape, &rows), bits);
        let mut out = Writer::new();
        let mut last = -1;
        for &(cell, raw) in old {
            assert!(model.sheet.mark(cell, true));
            out.bit(&mut model.odds.step[39], true);
            out.step(&mut model.odds.step, &mut last, cell);
            model.learn(cell, &shape.unpack(cell, raw));
        }
        if old.len() < MAX_CELLS {
            out.bit(&mut model.odds.step[39], false);
        }
        let (finder, mark) = (Finder::new(&model), out.mark());
        Self { model, out, finder, picture, bits, rows, count: 0, last: -1, mark }
    }

    /// Adds a cell's new bytes and returns the most that the packet can be
    /// long now.
    pub fn add(&mut self, cell: usize, raw: &[u8]) -> usize {
        assert!(self.count < MAX_CELLS && self.model.sheet.mark(cell, false));
        self.mark = self.out.mark();
        self.out.step(&mut self.model.odds.step, &mut self.last, cell);
        let shape = self.model.sheet.shape;
        let (x, y, ..) = shape.place(cell);
        self.finder.enter(self.model.sheet.place(cell).0, (x, y), self.picture);
        self.model.cell(&mut self.out, cell, &shape.unpack(cell, raw), &mut |model, at| self.finder.find(model, at));
        self.finder.follow(&self.model);
        self.count += 1;
        2 + self.out.size()
    }

    /// Takes the last cell back. Nothing but `finish` may follow.
    pub fn undo(&mut self) {
        self.out.back(self.mark);
        self.count -= 1;
    }

    /// The packet, unless it has no cells, and the rows of cells it is about.
    pub fn finish(self) -> Option<(Vec<u8>, Range<usize>)> {
        let head = self.count.checked_sub(1)? as u16 | ((self.bits - SMALL) as u16) << 10;
        let mut out = head.to_be_bytes().to_vec();
        out.extend(self.out.finish());
        Some((out, self.rows))
    }
}

/// The cells of a packet about these rows of cells, with their new bytes.
/// `old` gives the bytes that a cell has now, if they are valid.
pub fn decode(data: &[u8], shape: Shape, rows: Range<usize>, mut old: impl FnMut(usize) -> Option<Vec<u8>>) -> Result<Vec<(usize, Vec<u8>)>> {
    let (head, body) = data.split_first_chunk().ok_or("short cells")?;
    let head = u16::from_be_bytes(*head);
    let (count, bits) = (usize::from(head & 0x3FF), SMALL + u32::from(head >> 10));
    if bits > LARGE || rows.is_empty() || rows.end > shape.height.div_ceil(CELL_H) {
        return Err("invalid cells header".into());
    }
    let mut c = Reader::new(body);
    let mut model = Model::new(Sheet::new(shape, &rows), bits);
    let mut last = -1;
    for learned in 0..=MAX_CELLS {
        if learned == MAX_CELLS || !c.bit(&mut model.odds.step[39], false) {
            break;
        }
        let cell = c.step(&mut model.odds.step, &mut last, 0);
        if !model.sheet.mark(cell, true) {
            return Err("invalid cell to learn from".into());
        }
        let raw = old(cell).filter(|raw| raw.len() == shape.bytes(cell)).ok_or("unknown cell to learn from")?;
        model.learn(cell, &shape.unpack(cell, &raw));
    }
    let mut out = Vec::with_capacity(count + 1);
    last = -1;
    for _ in 0..=count {
        let cell = c.step(&mut model.odds.step, &mut last, 0);
        if !model.sheet.mark(cell, false) {
            return Err("invalid cell".into());
        }
        model.cell(&mut c, cell, &[0; AREA], &mut |_, _| None);
        out.push((cell, model.sheet.pack(cell)));
    }
    if c.at < body.len() {
        return Err("bytes after the last cell".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A window with its pixels as bytes, and what a viewer has of it.
    struct Screen {
        shape: Shape,
        raw: Vec<u8>,
        viewer: Vec<Option<Vec<u8>>>,
    }

    impl Screen {
        fn new(shape: Shape, color: impl Fn(usize, usize) -> u32) -> Self {
            let mut screen = Self { shape, raw: Vec::new(), viewer: vec![None; shape.cells()] };
            screen.paint(color);
            screen
        }

        fn paint(&mut self, color: impl Fn(usize, usize) -> u32) {
            self.raw.clear();
            for v in (0..self.shape.height).flat_map(|y| (0..self.shape.width).map(move |x| (x, y))).map(|(x, y)| color(x, y)) {
                let [low, high, alpha, _] = v.to_le_bytes();
                self.raw.push(low);
                self.raw.extend((self.shape.format == PixelFormat::Rgb565).then_some(high));
                self.raw.extend(self.shape.alpha.then_some(alpha));
            }
        }

        fn cell(&self, cell: usize) -> Vec<u8> {
            let (x, y, w, h) = self.shape.place(cell);
            let step = self.shape.format.bytes_per_pixel(self.shape.alpha);
            (y..y + h).flat_map(|y| &self.raw[(y * self.shape.width + x) * step..][..w * step]).copied().collect()
        }

        /// Sends the cells that differ, in packets of up to `limit` bytes
        /// and from the middle on, since any order must do.
        fn send(&mut self, limit: usize) -> Vec<Vec<u8>> {
            let mut left: Vec<_> = (0..self.shape.cells()).filter(|&t| self.viewer[t].as_ref() != Some(&self.cell(t))).collect();
            let middle = left.len() / 2;
            left.rotate_left(middle);
            let step = self.shape.format.bytes_per_pixel(self.shape.alpha);
            let picture = |x: i32, y: i32, out: &mut [u32]| {
                for (x, v) in (x..).zip(out) {
                    let inside = (0..self.shape.width as i32).contains(&x) && (0..self.shape.height as i32).contains(&y);
                    *v = if inside { self.shape.pixel(&self.raw[(y as usize * self.shape.width + x as usize) * step..]) } else { 0 };
                }
            };
            let mut packets = Vec::new();
            while !left.is_empty() {
                let old: Vec<_> = (0..self.shape.cells()).filter_map(|t| Some((t, self.viewer[t].as_deref()?))).collect();
                let mut encoder = Encoder::new(self.shape, &left, &old, &picture);
                let mut sent = 0;
                for &cell in &left {
                    if encoder.add(cell, &self.cell(cell)) > limit && sent > 0 {
                        encoder.undo();
                        break;
                    }
                    sent += 1;
                }
                let (packet, rows) = encoder.finish().unwrap();
                let cells = decode(&packet, self.shape, rows, |t| self.viewer[t].clone()).unwrap();
                assert_eq!(cells.iter().map(|c| c.0).collect::<Vec<_>>(), left[..sent]);
                for (cell, raw) in cells {
                    assert_eq!(raw, self.cell(cell), "cell {cell}");
                    self.viewer[cell] = Some(raw);
                }
                left.drain(..sent);
                packets.push(packet);
            }
            packets
        }
    }

    fn noise(x: usize, y: usize) -> u32 {
        ((x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA77)).wrapping_mul(0xC2B2_AE3D) >> 7
    }

    /// Letters of 6 by 10 on a grid, smoothed at their edges.
    fn text(page: usize) -> impl Fn(usize, usize) -> u32 {
        move |x, y| {
            let letter = noise(x / 8 + page * 977, y / 14) as usize % 20;
            let (x, y) = (x % 8, y % 14);
            if letter < 4 || x >= 6 || y >= 10 {
                return 0xFFFF;
            }
            match noise(x + letter * 8, y + letter) % 8 { 0..=3 => 0xFFFF, 4 => 0x8C51, 5 => 0x4A49, _ => 0x18E3 }
        }
    }

    #[test]
    fn pixels_of_every_kind_and_size_survive() {
        for (format, mask) in [(PixelFormat::Rgb565, 0xFFFF), (PixelFormat::Rgb332, 0xFF)] {
            for alpha in [false, true] {
                for (width, height) in [(1, 1), (64, 32), (65, 33), (200, 100)] {
                    let solid = |v: u32| if alpha { v | 0xFF_0000 } else { v };
                    let mut screen = Screen::new(Shape { width, height, format, alpha }, |x, y| solid(text(0)(x, y) & mask));
                    screen.send(usize::MAX);
                    screen.paint(|x, y| solid(((x / 3) << 11 | (x + y) / 5 << 5 | y / 7) as u32 & mask));
                    screen.send(300);
                    screen.paint(|x, y| noise(x, y) & if alpha { 0xFF_0000 | mask } else { mask });
                    screen.send(1);
                    // Only what changed goes again.
                    let (cx, cy) = (width / 2, height / 2);
                    screen.paint(|x, y| if (x, y) == (cx, cy) { solid(0x55) } else { noise(x, y) & if alpha { 0xFF_0000 | mask } else { mask } });
                    let packets = screen.send(usize::MAX);
                    assert!(packets.len() == 1 && packets[0].len() < 300, "{format:?} {alpha} {width}x{height}: {} bytes", packets[0].len());
                }
            }
        }
    }

    /// Text beside a slope with some noise in it.
    fn page(page: usize) -> impl Fn(usize, usize) -> u32 {
        move |x, y| if x < 70 { text(page)(x, y) } else { (x as u32 / 5) << 11 | (x + y + page) as u32 / 3 % 64 << 5 | noise(x, y) % 3 }
    }

    /// server/tests/reference/test_protocol.py reads the same packets with a
    /// decoder of its own. Both change when the format does.
    #[test]
    fn the_format_stays_as_it_is() {
        let mut packets = Vec::new();
        for (format, alpha) in [(PixelFormat::Rgb565, false), (PixelFormat::Rgb332, true)] {
            let color = |n: usize| move |x: usize, y: usize| match (format, alpha) {
                (PixelFormat::Rgb565, _) => page(n)(x, y),
                _ => page(n)(x, y) & 0xFF | if y < 9 { x as u32 * 2 } else { 200 } << 16,
            };
            let mut screen = Screen::new(Shape { width: 131, height: 45, format, alpha }, color(0));
            packets.extend(screen.send(usize::MAX));
            screen.paint(color(1));
            packets.extend(screen.send(700));
        }
        let hex = |packet: &Vec<u8>| packet.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(packets.iter().map(hex).collect::<Vec<_>>(), include_str!("cells.hex").lines().collect::<Vec<_>>());
    }

    #[test]
    fn letters_seen_before_cost_a_few_bytes_each() {
        let shape = Shape { width: 1024, height: 448, format: PixelFormat::Rgb565, alpha: false };
        let mut screen = Screen::new(shape, text(1));
        let first: usize = screen.send(8192).iter().map(Vec::len).sum();
        screen.paint(text(2));
        let second: usize = screen.send(8192).iter().map(Vec::len).sum();
        // 32 lines of 128 letters, a fifth of them blank.
        assert!(first < 11000, "{first}");
        assert!(second < 9000, "{second}");
        // Blank cells are nearly free.
        screen.paint(|_, _| 0xFFFF);
        let blank: usize = screen.send(8192).iter().map(Vec::len).sum();
        assert!(blank < 120, "{blank}");
    }

    #[test]
    fn broken_packets_are_refused_without_harm() {
        let shape = Shape { width: 130, height: 70, format: PixelFormat::Rgb565, alpha: false };
        let mut screen = Screen::new(shape, text(3));
        screen.send(usize::MAX);
        let viewer = screen.viewer.clone();
        let have = |t: usize| viewer[t].clone();
        screen.paint(text(4));
        let packet = screen.send(usize::MAX).remove(0);
        assert_eq!(decode(&packet, shape, 0..3, have).unwrap().len(), 9);
        for high in [6 << 2, 0x80, 3] {
            let mut bad = packet.clone();
            bad[0] = high;
            assert!(decode(&bad, shape, 0..3, have).is_err(), "{high}");
        }
        assert!(decode(&packet[..1], shape, 0..3, have).is_err());
        assert!(decode(&[&packet[..], &[1; 6]].concat(), shape, 0..3, have).is_err());
        assert!(decode(&packet, shape, 0..3, |_| None).unwrap_err().contains("learn from"));
        assert!(decode(&packet, shape, 0..3, |t| have(t).map(|raw| raw[1..].to_vec())).is_err());
        for rows in [0..0, 0..2, 1..3, 0..4] {
            assert!(decode(&packet, shape, rows.clone(), have).is_err(), "{rows:?}");
        }
        // Anything else decodes to some pixels or fails, but never panics.
        for seed in 0..400 {
            let mut bad = packet.clone();
            for k in 0..=seed % 5 {
                let at = noise(seed, k) as usize % bad.len();
                bad[at] = noise(k, seed) as u8;
            }
            let _ = decode(&bad, shape, 0..3, have);
        }
    }

    #[test]
    fn carries_reach_back_through_full_bytes() {
        // Likely bits push `low` up against carries again and again.
        let mut out = Writer::new();
        let bits: Vec<_> = (0..40_000).map(|i| noise(i, i / 7) % 97 == 0).collect();
        let mut odds = [Bit::default(); 3];
        for (i, &bit) in bits.iter().enumerate() {
            out.bit(&mut odds[i % 3], bit);
        }
        let out = out.finish();
        let mut reader = Reader::new(&out);
        let mut odds = [Bit::default(); 3];
        for (i, &bit) in bits.iter().enumerate() {
            assert_eq!(reader.bit(&mut odds[i % 3], false), bit, "{i}");
        }
        assert!(reader.at >= out.len() && reader.at <= out.len() + 5);
    }
}
