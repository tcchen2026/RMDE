// SPDX-License-Identifier: Apache-2.0
//! WINDOW_TILE encoding 8: many cells in one packet. Every pixel is guessed
//! from its neighbours, from what followed the same neighbours before and
//! from shapes seen earlier, and an adaptive range coder makes a right guess
//! cost next to nothing.
//!
//! A packet can start from nothing but pixels that the viewer already has, or
//! go on with what the last one in its slot has taught. Encoder and decoder
//! run one model over a `Coder`. docs/WINDOW_PROTOCOL.md has the format.
use crate::{
    range::{Coder, Reader, Writer},
    wire::Result,
};
use std::{borrow::Cow, ops::Range};

mod context;
mod find;
mod model;
mod sheet;
mod state;

use find::Finder;
use model::{Model, Pixels};
use sheet::{Sheet, CELL_H, CELL_W};
use state::SMALL;
pub use {find::Picture, sheet::{Shape, View}, state::State};

pub const TAG: u8 = 8;
/// The most cells a packet writes, and the most it learns from.
pub const MAX_CELLS: usize = 256;
pub const MAX_LEARNED: usize = 1024;
/// How many states a viewer holds, and the slot of a packet that leaves none.
pub const SLOTS: usize = 7;
pub const NO_SLOT: usize = 7;

/// A packet's first two bytes: how many cells it writes less 1, how large
/// its state is, whether it goes on from the one in its slot, whether that
/// learns the patterns of the old pixels too, and the slot.
struct Header {
    count: usize,
    bits: u32,
    goes_on: bool,
    study: bool,
    slot: usize,
}

impl Header {
    fn pack(&self) -> [u8; 2] {
        let flags = u16::from(self.goes_on) << 11 | u16::from(self.study) << 12;
        ((self.count - 1) as u16 | ((self.bits - SMALL) as u16) << 8 | flags | (self.slot as u16) << 13).to_be_bytes()
    }

    fn parse(data: &[u8]) -> Result<(Self, &[u8])> {
        let (head, body) = data.split_first_chunk().ok_or("short cells")?;
        let head = u16::from_be_bytes(*head);
        let field = |at: u32, bits: u32| usize::from(head >> at) & ((1 << bits) - 1);
        let (goes_on, study) = (field(11, 1) == 1, field(12, 1) == 1);
        Ok((Self { count: field(0, 8) + 1, bits: SMALL + field(8, 3) as u32, goes_on, study, slot: field(13, 3) }, body))
    }
}

/// Writes one packet.
pub struct Encoder<'a> {
    model: Model<'a>,
    out: Writer,
    finder: Finder<'a>,
    header: Header,
    rows: Range<usize>,
    wanted: Box<Pixels>,
}

/// A packet, the rows of cells it is about, those that it writes, and what
/// the next one in its slot can go on from.
pub struct Packet {
    pub body: Vec<u8>,
    pub rows: Range<usize>,
    pub cells: Vec<usize>,
    pub state: State,
}

impl<'a> Encoder<'a> {
    /// For some of `cells`. `old` are those to learn from, with what the
    /// viewer has of them. It learns their patterns too if `study` says so,
    /// which helps if other pixels than this window's taught the state.
    pub fn new(shape: Shape, cells: &[usize], old: &[(usize, View<'a>)], slot: usize, state: State, study: bool, picture: Picture<'a>) -> Self {
        assert!(!cells.is_empty() && old.len() <= MAX_LEARNED && slot <= NO_SLOT && state.suits(shape));
        let row = |cell: usize| cell / shape.cols();
        let rows = cells.iter().copied().chain(old.iter().map(|o| o.0)).map(row);
        let (first, last) = rows.fold((usize::MAX, 0), |(a, b), row| (a.min(row), b.max(row)));
        let rows = first..last + 1;
        let header = Header { count: 0, bits: state.bits, goes_on: !state.fresh, study, slot };
        let mut model = Model::new(Sheet::new(shape, &rows), state);
        let mut out = Writer::new();
        for &(cell, view) in old {
            out.bit(&mut model.state.odds.more, true);
            model.state.odds.steps.next(&mut out, cell);
            assert!(model.learn(cell, view, study));
        }
        if old.len() < MAX_LEARNED {
            out.bit(&mut model.state.odds.more, false);
        }
        model.state.odds.steps.again();
        Self { finder: Finder::new(&model, picture), model, out, header, rows, wanted: Box::new([[0; CELL_W]; CELL_H]) }
    }

    /// Adds a cell with its new canonical bytes, whose rows start `stride`
    /// apart, and returns the most that the packet can be long now.
    pub fn add(&mut self, cell: usize, bytes: impl Into<Cow<'a, [u8]>>, stride: usize) -> usize {
        assert!(self.header.count < MAX_CELLS && self.model.sheet.takes(cell));
        self.model.state.odds.steps.next(&mut self.out, cell);
        let (shape, bytes) = (self.model.sheet.shape, bytes.into());
        let (.., w, h) = shape.place(cell);
        for (row, bytes) in self.wanted.iter_mut().zip(bytes.chunks(stride)).take(h) {
            shape.read(&bytes[..w * shape.step()], row);
        }
        self.finder.enter(&self.model.sheet, cell);
        self.model.cell(&mut self.out, cell, &self.wanted, &mut |model, x, y| self.finder.find(model, x, y));
        self.finder.follow(&self.model.starts);
        self.model.sheet.leave(cell, bytes, stride);
        self.header.count += 1;
        2 + self.out.size()
    }

    /// How many cells it has.
    pub fn count(&self) -> usize {
        self.header.count
    }

    /// The packet. It needs a cell.
    pub fn finish(self) -> Packet {
        let mut body = self.header.pack().to_vec();
        body.extend(self.out.finish());
        let Model { sheet, state, .. } = self.model;
        let cells = sheet.done().map(|(cell, _)| cell).collect();
        Packet { body, rows: self.rows, cells, state: State { fresh: false, ..state } }
    }
}

/// The cells of a packet about these rows of cells, with their new bytes.
/// `slots` are the viewer's states: the packet uses and replaces one, and
/// leaves nothing in its place if it is invalid. `old` finds the pixels that
/// a cell has now, if they are valid.
pub fn decode<'a>(data: &[u8], shape: Shape, rows: Range<usize>, slots: &mut [Option<State>; SLOTS],
    old: impl Fn(usize) -> Option<View<'a>>) -> Result<Vec<(usize, Vec<u8>)>> {
    let (header, body) = Header::parse(data)?;
    let last = slots.get_mut(header.slot).and_then(Option::take);
    if rows.is_empty() || rows.end > shape.height.div_ceil(CELL_H) || shape.width.max(shape.height) > 8192 {
        return Err("invalid cells header".into());
    }
    let state = if header.goes_on {
        last.filter(|last| last.bits == header.bits && last.suits(shape)).ok_or("cells that go on from nothing")?
    } else {
        State::new(shape.format, header.bits)
    };
    let mut c = Reader::new(body);
    let mut model = Model::new(Sheet::new(shape, &rows), state);
    for learned in 0..=MAX_LEARNED {
        if learned == MAX_LEARNED || !c.bit(&mut model.state.odds.more, false) {
            break;
        }
        let cell = model.state.odds.steps.next(&mut c, 0);
        if !(rows.start * shape.cols()..rows.end * shape.cols()).contains(&cell) {
            return Err("invalid cell to learn from".into());
        }
        if !model.learn(cell, old(cell).ok_or("unknown cell to learn from")?, header.study) {
            return Err("a cell to learn from twice".into());
        }
    }
    model.state.odds.steps.again();
    for _ in 0..header.count {
        let cell = model.state.odds.steps.next(&mut c, 0);
        if !model.sheet.takes(cell) {
            return Err("invalid cell".into());
        }
        model.cell(&mut c, cell, &[[0; CELL_W]; CELL_H], &mut |_, _, _| None);
        let bytes = model.sheet.shows();
        model.sheet.leave(cell, bytes.into(), shape.kind(cell).0 * shape.step());
    }
    if !c.done() {
        return Err("bytes after the last cell".into());
    }
    if let Some(slot) = slots.get_mut(header.slot) {
        *slot = Some(State { fresh: false, ..model.state });
    }
    Ok(model.sheet.done().map(|(cell, bytes)| (cell, bytes.into_owned())).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tile::PixelFormat;

    /// A window with its pixels as bytes, what a viewer has of it, and the
    /// state that both should have.
    struct Screen {
        shape: Shape,
        raw: Vec<u8>,
        viewer: Vec<Option<Vec<u8>>>,
        state: Option<State>,
        slots: [Option<State>; SLOTS],
    }

    fn view(shape: Shape, cell: usize, bytes: &[u8]) -> View<'_> {
        View { bytes, stride: shape.place(cell).2 * shape.step() }
    }

    impl Screen {
        fn new(shape: Shape, color: impl Fn(usize, usize) -> u32) -> Self {
            let mut screen = Self { shape, raw: Vec::new(), viewer: vec![None; shape.cells()], state: None, slots: Default::default() };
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
            let step = self.shape.step();
            (y..y + h).flat_map(|y| &self.raw[(y * self.shape.width + x) * step..][..w * step]).copied().collect()
        }

        /// Sends the cells that differ, in packets that end once they have
        /// `limit` bytes, and from the middle on, since any order must do.
        fn send(&mut self, limit: usize) -> Vec<Vec<u8>> {
            let shape = self.shape;
            let mut left: Vec<_> = (0..shape.cells()).filter(|&t| self.viewer[t].as_ref() != Some(&self.cell(t))).collect();
            let middle = left.len() / 2;
            left.rotate_left(middle);
            let step = shape.step();
            let picture = |x: i32, y: i32, out: &mut [u8]| {
                for (x, p) in (x..).zip(out.chunks_exact_mut(step)) {
                    let inside = (0..shape.width as i32).contains(&x) && (0..shape.height as i32).contains(&y);
                    if inside { p.copy_from_slice(&self.raw[(y as usize * shape.width + x as usize) * step..][..step]) } else { p.fill(0) }
                }
            };
            let mut packets = Vec::new();
            while !left.is_empty() {
                let old: Vec<_> = (0..shape.cells()).filter_map(|t| Some((t, view(shape, t, self.viewer[t].as_deref()?)))).collect();
                let state = self.state.take().unwrap_or_else(|| State::new(shape.format, 16));
                let study = state.fresh;
                let mut encoder = Encoder::new(shape, &left[..left.len().min(MAX_CELLS)], &old, 2, state, study, &picture);
                for &cell in left.iter().take(MAX_CELLS) {
                    let (x, y, ..) = shape.place(cell);
                    let start = (y * shape.width + x) * step;
                    if encoder.add(cell, &self.raw[start..], shape.width * step) >= limit {
                        break;
                    }
                }
                let packet = encoder.finish();
                let cells = decode(&packet.body, shape, packet.rows, &mut self.slots, |t| Some(view(shape, t, self.viewer[t].as_deref()?))).unwrap();
                assert!(self.slots[2].as_ref() == Some(&packet.state), "the two learned different things");
                self.state = Some(packet.state);
                assert_eq!(cells.iter().map(|c| c.0).collect::<Vec<_>>(), packet.cells);
                assert_eq!(packet.cells, left[..cells.len()]);
                left.drain(..cells.len());
                for (cell, raw) in cells {
                    assert_eq!(raw, self.cell(cell), "cell {cell}");
                    self.viewer[cell] = Some(raw);
                }
                packets.push(packet.body);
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
        assert!(first < 9000, "{first}");
        assert!(second < 7600, "{second}");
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
        let (viewer, slots) = (screen.viewer.clone(), screen.slots.clone());
        let have = |t: usize| Some(view(shape, t, viewer[t].as_deref()?));
        screen.paint(text(4));
        let packet = screen.send(usize::MAX).remove(0);
        let read = |packet: &[u8], rows: Range<usize>| decode(packet, shape, rows, &mut slots.clone(), have);
        assert_eq!(read(&packet, 0..3).unwrap().len(), 9);
        // Another number of cells, size of the state, start or slot.
        for (byte, bits) in [(1, 1), (0, 1), (0, 8), (0, 0x20)] {
            let mut bad = packet.clone();
            bad[byte] ^= bits;
            assert!(read(&bad, 0..3).is_err(), "{byte} {bits}");
        }
        assert!(read(&packet[..1], 0..3).is_err());
        assert!(read(&[&packet[..], &[1; 6]].concat(), 0..3).is_err());
        assert!(decode(&packet, shape, 0..3, &mut slots.clone(), |_| None).unwrap_err().contains("learn from"));
        for rows in [0..0, 0..2, 1..3, 0..4] {
            assert!(read(&packet, rows.clone()).is_err(), "{rows:?}");
        }
        // It needs what the last one left, for pixels of that format.
        let other = State { fresh: false, ..State::new(PixelFormat::Rgb332, 16) };
        for state in [None, Some(other)] {
            let mut slots: [_; SLOTS] = Default::default();
            slots[2] = state;
            assert!(decode(&packet, shape, 0..3, &mut slots, have).unwrap_err().contains("go on from nothing"));
            assert!(slots[2].is_none());
        }
        // Anything else decodes to some pixels or fails, but never panics.
        // What that leaves can't make the next one panic either.
        let mut left = slots.clone();
        for seed in 0..400 {
            let mut bad = packet.clone();
            for k in 0..=seed % 5 {
                let at = noise(seed, k) as usize % bad.len();
                bad[at] = noise(k, seed) as u8;
            }
            if decode(&bad, shape, 0..3, &mut left, have).is_err() {
                left = slots.clone();
            }
        }
    }

    #[test]
    fn dense_shaded_text_counts_as_text_once_it_repeats() {
        let shape = Shape { width: 319, height: 223, format: PixelFormat::Rgb565, alpha: false };
        // Letters whose pixels all differ, moved over by some pixels.
        let shaded = |shift: usize| move |x: usize, y: usize| {
            let (x, y) = ((x + shift) % 10, y % 15);
            if x < 6 && y < 11 { (1 + x * 97 + y * 6151) as u32 & 0xFFFF } else { 0 }
        };
        let mut screen = Screen::new(shape, shaded(0));
        let first: usize = screen.send(usize::MAX).iter().map(Vec::len).sum();
        assert!(first < 700, "{first}");
        for shift in [2, 5, 1, 7] {
            screen.paint(shaded(shift));
            let moved: usize = screen.send(usize::MAX).iter().map(Vec::len).sum();
            assert!(moved < 250, "{shift}: {moved}");
        }
    }
}
