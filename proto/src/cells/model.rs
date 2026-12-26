// SPDX-License-Identifier: Apache-2.0
//! The model: how likely each pixel is what something beside or before it
//! suggests. Whoever writes and whoever reads run it over the same pixels.
use super::{
    context::{Around, Near, PIECE},
    sheet::{Here, Sheet, View, ABOVE, CELL_H, CELL_W, LEFT, RIGHT, WIDTH},
    state::{State, Table, AGES, ERRORS, GRADIENTS, HASHED, KINDS, PIECE_KINDS, PIECE_ROWS, SHADES},
};
use crate::{
    range::{Bit, Coder},
    tile::PixelFormat,
};

/// A shape can reach this far left of where it began.
const BESIDE: usize = 6;

/// A cell's pixels.
pub(super) type Pixels = [[u32; CELL_W]; CELL_H];

/// Looks for what begins at a pixel of the window among the starts.
pub(super) type Find<'f> = &'f mut dyn FnMut(&Model, usize, usize) -> Option<usize>;

/// Where something begins on flat ground: a pixel of the window, in the old
/// picture or the present one.
#[derive(Clone, Copy)]
pub(super) struct Start(u32);

impl Start {
    fn new(x: usize, y: usize, old: bool) -> Self {
        Self((x | y << 13) as u32 | u32::from(old) << 26)
    }

    pub fn place(self) -> (bool, i32, i32) {
        (self.0 >> 26 == 1, (self.0 & 0x1FFF) as i32, (self.0 >> 13 & 0x1FFF) as i32)
    }
}

/// Where the likeness of a pixel is.
#[derive(Clone, Copy, Default, PartialEq)]
struct Move {
    /// Which start brought it: later ones win, and 0 is no move. The lowest
    /// bit is set for the old picture.
    born: u32,
    dx: i16,
    dy: i16,
    /// The row that it began in.
    row: u16,
}

impl Move {
    fn or_newer(self, other: Self) -> Self {
        if other.born > self.born { other } else { self }
    }
}

/// A pixel that is up next: where in the window, the moves that reach it and
/// the old pixel there.
struct Place {
    x: usize,
    y: usize,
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

/// What foretells a pixel, by its place in a list of guesses, with its value
/// and trust: a move, a newer move beside it, the wide context, what its old
/// colour became elsewhere, and the narrower contexts.
type Guesses = [Option<(u32, usize)>; 6];

pub(super) struct Model<'a> {
    pub sheet: Sheet<'a>,
    pub state: State,
    /// What the old picture's colours became.
    changes: Table<4>,
    pub starts: Vec<Start>,
    /// The move each column of the window used last.
    above: Vec<Move>,
    /// A bit for each of the last pixels whose first guess was wrong, and
    /// whether each column's last one was.
    misses: usize,
    missed: Vec<bool>,
    /// The cell before: its number, whether it was a picture, how it coded
    /// each row, and the move at the end of each.
    last: usize,
    picture: bool,
    rows: [usize; CELL_H],
    edge: [Move; CELL_H],
    /// Whether each piece of the row above was foretold.
    hits: Vec<usize>,
    /// How far off each column's last shade was, in eighths of a level.
    errors: Vec<[u8; 3]>,
}

fn change(old: u32) -> u32 {
    old.wrapping_mul(0x9E37_79B1)
}

fn mix(a: u32, b: u32) -> u32 {
    (a.rotate_left(13) ^ b).wrapping_mul(0x9E37_79B1)
}

impl<'a> Model<'a> {
    pub fn new(sheet: Sheet<'a>, mut state: State) -> Self {
        let width = sheet.shape.width;
        state.odds.steps.again();
        Self {
            sheet,
            state,
            changes: Table::new(10),
            starts: Vec::new(),
            above: vec![Move::default(); width],
            misses: 0,
            missed: vec![false; width + 1],
            last: usize::MAX - 1,
            picture: false,
            rows: [0; CELL_H],
            edge: [Move::default(); CELL_H],
            hits: vec![0; width.div_ceil(PIECE)],
            errors: vec![[0; 3]; width + 2],
        }
    }

    /// Learns from a cell of the viewer: what begins where, and its patterns
    /// too if `study` says so. False if it can't.
    pub fn learn(&mut self, cell: usize, view: View<'a>, study: bool) -> bool {
        if !self.sheet.learn(cell, view) {
            return false;
        }
        if study {
            self.sheet.enter(cell);
            for y in 0..self.sheet.h {
                self.study(y, true);
            }
        } else {
            self.sheet.known.begins(cell, |x, y| self.starts.push(Start::new(x, y, true)));
        }
        true
    }

    /// Learns the patterns of a row of the cell at hand.
    fn study(&mut self, y: usize, old: bool) {
        for x in (0..self.sheet.w).step_by(PIECE) {
            let (around, len) = (Around::new(&self.sheet.here, x, y), PIECE.min(self.sheet.w - x));
            if around.blank(len) {
                continue;
            }
            for i in 0..len {
                let (near, v) = (around.near(i), around.at(i));
                self.remember(&near, v, Start::new(self.sheet.x + x + i, self.sheet.y + y, old));
                if ![near.w, near.n, near.nw, near.ne].contains(&v) {
                    self.color(v);
                }
            }
        }
    }

    /// Learns what a pixel is among its neighbours. A wider context takes it
    /// in only if a narrower one isn't sure.
    #[inline]
    fn remember(&mut self, near: &Near, v: u32, here: Start) {
        if near.flat {
            if v != near.w {
                self.starts.push(here);
            }
            return;
        }
        let patterns = &mut self.state.patterns;
        let (wide, mid, low) = (patterns.get(near.wide), near.mid.map(|mid| patterns.get(mid)), patterns.get(near.low));
        if wide == Some((v, 7)) {
            return;
        }
        let sure = |guess: Option<(u32, usize)>| guess.is_some_and(|(value, trust)| value == v && trust > 1);
        patterns.put(near.low, v);
        let mut narrow = low;
        if let (Some(hash), Some(mid)) = (near.mid, mid) {
            if mid.is_none() && wide.is_none() && sure(low) {
                return;
            }
            patterns.put(hash, v);
            narrow = mid;
        }
        if wide.is_some() || !sure(narrow) {
            patterns.put(near.wide, v);
        }
    }

    /// Makes a colour the latest of those as green.
    fn color(&mut self, v: u32) {
        let known = &mut self.state.colors[channels(self.sheet.shape.format, v)[0] as usize];
        if known[0] != v + 1 {
            *known = [v + 1, known[0]];
        }
    }

    /// Codes a cell: `wanted` for a writer, anything for a reader.
    pub fn cell<C: Coder>(&mut self, c: &mut C, cell: usize, wanted: &Pixels, find: Find) {
        let learned = self.sheet.enter(cell);
        let (first, w) = (self.sheet.x, self.sheet.w);
        let beside = self.last.wrapping_add(1) == cell && first > 0;
        self.last = cell;
        let picture = C::WRITES && self.is_picture(wanted);
        self.picture = c.bit(&mut self.state.odds.picture[usize::from(self.picture)], picture);
        let mut before = 0;
        for (y, wanted) in wanted[..self.sheet.h].iter().enumerate() {
            let wanted = &wanted[..w];
            let (above, row) = self.sheet.here.split_at_mut(ABOVE + y);
            let (above, row) = (&above[ABOVE + y - 1][LEFT..LEFT + w], &mut row[0][LEFT..LEFT + w]);
            let known = if learned { 1 + usize::from(row == above) } else { 0 };
            let side = before << 2 | if beside { self.rows[y] } else { 3 };
            // The row above again, or the row that was here.
            let odds = &mut *self.state.odds;
            let same = c.both(&mut odds.same[known * 16 + before], &mut odds.same_beside[known * 64 + side], C::WRITES && wanted == above);
            let kept = !same && known == 1 && c.both(&mut odds.kept[before], &mut odds.kept_beside[side], C::WRITES && wanted == row);
            if same || kept {
                if same {
                    row.copy_from_slice(above);
                }
                self.missed[first..first + w].fill(false);
            } else if self.picture {
                let mut corner = [0; 3];
                for (x, &v) in wanted.iter().enumerate() {
                    self.sheet.here[ABOVE + y][LEFT + x] = self.shade(c, v, x, y, &mut corner);
                }
                // It may be text of a kind that is new here.
                self.study(y, false);
            } else {
                let mut turn = if beside { self.edge[y] } else { Move::default() };
                for (i, wanted) in wanted.chunks(PIECE).enumerate() {
                    if !self.piece(c, wanted, i * PIECE, y, side, turn) {
                        turn = self.dots(c, wanted, i * PIECE, y, learned, turn, find);
                    }
                }
            }
            self.rows[y] = usize::from(kept) | usize::from(same) << 1;
            self.edge[y] = self.above[first + w - 1];
            before = before << 2 & 15 | self.rows[y];
        }
    }

    /// Whether a cell looks like a picture: many pixels equal no neighbour,
    /// and few of those come as they did before.
    fn is_picture(&self, wanted: &Pixels) -> bool {
        let (w, h) = (self.sheet.w, self.sheet.h);
        let new = |x: usize, y: usize| wanted[y][x] != wanted[y][x - 1] && !wanted[y - 1][x - 1..=x + 1].contains(&wanted[y][x]);
        let count = (1..h).map(|y| (1..w.max(2) - 1).filter(|&x| new(x, y)).count()).sum::<usize>();
        if count * 3 <= w * h {
            return false;
        }
        let mut here: Box<Here> = Box::new([[0; WIDTH]; ABOVE + CELL_H]);
        for (row, wanted) in here[ABOVE..].iter_mut().zip(wanted) {
            row[LEFT..LEFT + CELL_W].copy_from_slice(wanted);
        }
        let (mut some, mut known) = (0, 0);
        for y in (ABOVE..h).step_by(4) {
            for x in (0..w).step_by(PIECE) {
                let around = Around::new(&here, x, y);
                for i in (0..PIECE).filter(|i| (LEFT..w.saturating_sub(RIGHT)).contains(&(x + i)) && new(x + i, y)) {
                    some += 1;
                    known += usize::from(self.state.patterns.get(around.near(i).wide).is_some_and(|guess| guess.0 == around.at(i)));
                }
            }
        }
        known * 2 <= some
    }

    /// Codes whether a piece is what its moves say, or else the row above,
    /// and then writes it.
    fn piece<C: Coder>(&mut self, c: &mut C, wanted: &[u32], x: usize, y: usize, side: usize, turn: Move) -> bool {
        let (column, line, len) = (self.sheet.x + x, self.sheet.y + y, wanted.len());
        let mut guess = [0; PIECE];
        let (mut moves, mut at) = (0, 0);
        while at < len {
            let above = &self.above[column + at..column + len];
            let m = above[0].or_newer(turn);
            let count = above.iter().take_while(|above| above.or_newer(turn) == m).count();
            let part = &mut guess[at..at + count];
            if m.born > 0 {
                self.sheet.pixels(m.born & 1 == 1, (column + at) as i32 + i32::from(m.dx), line as i32 + i32::from(m.dy), part);
                moves += count;
            } else {
                part.copy_from_slice(&self.sheet.here[ABOVE + y - 1][LEFT + x + at..][..count]);
            }
            at += count;
        }
        let row = &mut self.sheet.here[ABOVE + y][LEFT + x - 1..][..len + 1];
        let blank = guess[..len].iter().all(|&v| v == row[0]);
        let some = usize::from(moves > 0) + usize::from(moves == len);
        let place = column / PIECE;
        let hits = self.hits[place] | self.hits[place.saturating_sub(1)] << 1;
        let kind = (some * 2 + usize::from(blank)) * 4 + hits;
        let m = self.above[column + len / 2].or_newer(turn);
        let age = if m.born > 0 { line.saturating_sub(m.row.into()).min(AGES - 2) } else { AGES - 1 };
        let like = guess.as_chunks::<4>().0.iter().fold(0u32, |h, [a, b, c, d]| {
            (h.rotate_left(5) ^ a ^ b.rotate_left(7) ^ c.rotate_left(13) ^ d.rotate_left(22)).wrapping_mul(0x9E37_79B1)
        });
        let at = [
            kind,
            PIECE_KINDS + (like >> 23) as usize,
            PIECE_KINDS + PIECE_ROWS + side * PIECE_KINDS + kind,
            PIECE_KINDS + PIECE_ROWS + (64 + age) * PIECE_KINDS + kind,
        ];
        let odds = &mut *self.state.odds;
        let hit = c.blend(&mut odds.piece, at, &mut odds.piece_weights[some], 15, C::WRITES && wanted == &guess[..len]);
        self.hits[place] = usize::from(hit);
        if hit {
            row[1..].copy_from_slice(&guess[..len]);
            self.missed[column..column + len].fill(false);
            for above in &mut self.above[column..column + len] {
                *above = above.or_newer(turn);
            }
        }
        hit
    }

    /// Codes pixels one by one.
    #[allow(clippy::too_many_arguments)]
    fn dots<C: Coder>(&mut self, c: &mut C, wanted: &[u32], x: usize, y: usize, learned: bool, mut turn: Move, find: Find) -> Move {
        // The newest move just right of the pixel, and where that is.
        let (mut other, mut reach) = (Move::default(), 0);
        let mut around = Around::new(&self.sheet.here, x, y);
        for (i, &v) in wanted.iter().enumerate() {
            let (column, near) = (self.sheet.x + x + i, around.near(i));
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
            let mut moved = self.above[column].or_newer(turn);
            if moved.born == 0 {
                moved = if other.born > 0 || column == 0 { other } else { self.above[column - 1] };
            }
            let old = learned.then(|| self.sheet.here[ABOVE + y][LEFT + x + i]);
            let place = Place { x: column, y: self.sheet.y + y, moved, other, old };
            let (v, used) = self.pixel(c, v, &near, &place, find);
            self.above[column] = used;
            if turn.born > 0 || used.born > moved.born {
                turn = used;
            }
            around.set(i, v);
            self.sheet.here[ABOVE + y][LEFT + x + i] = v;
            self.remember(&near, v, Start::new(place.x, place.y, false));
            if let Some(old) = old {
                self.changes.put(change(old), v);
            }
        }
        turn
    }

    /// The pixel that a move leads to.
    #[inline]
    fn follow(&self, place: &Place, m: Move) -> u32 {
        self.sheet.pixel(m.born & 1 == 1, place.x as i32 + i32::from(m.dx), place.y as i32 + i32::from(m.dy))
    }

    /// Codes a pixel. Returns it with the move that foretold it, if any.
    #[inline]
    fn pixel<C: Coder>(&mut self, c: &mut C, v: u32, near: &Near, place: &Place, find: Find) -> (u32, Move) {
        let patterns = &self.state.patterns;
        let mut guesses: Guesses = [None; 6];
        if place.moved.born > 0 {
            guesses[0] = Some((self.follow(place, place.moved), 0));
        }
        if place.other.born > place.moved.born {
            guesses[1] = Some((self.follow(place, place.other), 0));
        }
        // Flat ground goes on being flat.
        guesses[2] = if near.flat { Some((near.w, 7)) } else { patterns.get(near.wide) };
        guesses[3] = place.old.map(|old| self.changes.get(change(old)).unwrap_or((old, 0)));
        let narrower = !near.flat && (guesses[0].is_none() || guesses[2].is_none());
        if narrower {
            guesses[4] = near.mid.and_then(|mid| patterns.get(mid));
            guesses[5] = patterns.get(near.low);
        }
        let Some(kind) = guesses.iter().position(Option::is_some) else {
            return self.begin(c, v, near, place, &mut Tried::default(), find);
        };
        let (value, trust) = guesses[kind].unwrap_or_default();
        let agree = |guess: Option<(u32, usize)>| guess.map_or(0, |g| 1 + usize::from(g.0 == value));
        let pattern = match kind {
            0 | 1 => guesses[2].or(guesses[4]).or(guesses[5]),
            2 | 3 => guesses[4].or(guesses[5]),
            4 => guesses[5],
            _ => None,
        };
        let trust = if kind < 2 { pattern.map_or(0, |p| p.1) } else { trust };
        let beside = if kind == 0 { agree(guesses[1]) } else { 0 };
        let changed = if kind == 3 { 0 } else { agree(guesses[3]) };
        let alike = usize::from(value == near.w) | if near.flat { 4 } else { usize::from(value == near.n) << 1 };
        let wide = ((kind * 3 + beside) * 3 + agree(pattern)) * 3 + [0, 1, 1, 1, 2, 2, 2, 2][trust & 7];
        let narrow = ((((kind * 3 + beside) * 3 + changed) * 3 + agree(pattern)) * 8 + trust) * 6 + alike;
        let (left, up, right) = (self.misses & 1, usize::from(self.missed[place.x]), usize::from(self.missed[place.x + 1]));
        let hash = |h: u32, more: usize| (h.wrapping_add(more as u32).wrapping_mul(0x9E37_79B1) >> 21) as usize;
        let (first, second) = if near.flat {
            (hash(near.w, 0x1000 + narrow), hash(near.w ^ value << 8, 0x2000 + (self.misses & 15) * 4 + up * 2 + right))
        } else {
            (hash(near.wide, kind), hash(near.low, (kind * 3 + beside) * 3 + agree(pattern)))
        };
        let at = [
            wide * 4 + left * 2 + up,
            KINDS + hash(0x5000, narrow * 8 + left * 4 + up * 2 + right),
            KINDS + HASHED + first,
            KINDS + 2 * HASHED + second,
        ];
        let odds = &mut *self.state.odds;
        let hit = c.blend(&mut odds.first, at, &mut odds.first_weights[kind * 2 + usize::from(near.flat)], 16, C::WRITES && v == value);
        self.misses = self.misses << 1 | usize::from(!hit);
        self.missed[place.x] = !hit;
        if hit {
            return (value, if kind == 0 { place.moved } else { Move::default() });
        }
        if !narrower && !near.flat {
            guesses[4] = near.mid.and_then(|mid| self.state.patterns.get(mid));
            guesses[5] = self.state.patterns.get(near.low);
        }
        self.second(c, v, near, place, kind, &guesses, find)
    }

    /// A pixel whose first guess was wrong.
    #[allow(clippy::too_many_arguments)]
    #[cold]
    fn second<C: Coder>(&mut self, c: &mut C, v: u32, near: &Near, place: &Place, first: usize, guesses: &Guesses, find: Find) -> (u32, Move) {
        let mut tried = Tried::default();
        tried.add(guesses[first].unwrap_or_default().0);
        for (kind, guess) in guesses.iter().enumerate().skip(first + 1) {
            let Some((value, trust)) = guess.filter(|g| !tried.has(g.0)) else { continue };
            let odds = &mut self.state.odds.later[((tried.n.min(3) * 6 + kind) * 8 + trust) * 4 + (self.misses >> 1 & 3)];
            if c.bit(odds, C::WRITES && v == value) {
                return (value, if kind == 1 { place.other } else { Move::default() });
            }
            tried.add(value);
        }
        self.begin(c, v, near, place, &mut tried, find)
    }

    /// A pixel that no guess foretold.
    fn begin<C: Coder>(&mut self, c: &mut C, v: u32, near: &Near, place: &Place, tried: &mut Tried, find: Find) -> (u32, Move) {
        // Something begins on flat ground. Often it has been seen before.
        if near.flat && tried.has(near.w) && !self.starts.is_empty() {
            let found = if C::WRITES { find(self, place.x, place.y) } else { None };
            if c.bit(&mut self.state.odds.start[usize::from(place.moved.born > 0)], found.is_some()) {
                let last = self.starts.len() - 1;
                let back = distance(c, &mut self.state.odds.distance, found.map_or(0, |k| (last - k) as u32)) as usize;
                let (old, x, y) = self.starts[last - back.min(last)].place();
                let born = (last as u32 + 1) << 1 | u32::from(old);
                let m = Move { born, dx: (x - place.x as i32) as i16, dy: (y - place.y as i32) as i16, row: place.y as u16 };
                return (self.follow(place, m), m);
            }
        }
        for (i, value) in [place.old, Some(near.w), Some(near.n), Some(near.ne), Some(near.nw)].into_iter().enumerate() {
            let Some(value) = value.filter(|&value| !tried.has(value)) else { continue };
            if c.bit(&mut self.state.odds.near[(i * 4 + (self.misses >> 1 & 3)) * 2 + usize::from(near.flat)], C::WRITES && v == value) {
                return (value, Move::default());
            }
            tried.add(value);
        }
        let v = self.known(c, v, near);
        self.color(v);
        (v, Move::default())
    }

    /// A colour seen lately by how green it is, or a surprise.
    fn known<C: Coder>(&mut self, c: &mut C, v: u32, near: &Near) -> u32 {
        let format = self.sheet.shape.format;
        let green = |v: u32| channels(format, v)[0];
        let known = C::WRITES && self.state.colors[green(v) as usize].contains(&(v + 1));
        if !c.bit(&mut self.state.odds.known[self.misses >> 1 & 7], known) {
            return self.surprise(c, v, near);
        }
        let slope = smooth(green(near.w), green(near.n), green(near.nw)) as u32;
        let keys = [1, mix(2, near.w), mix(mix(mix(mix(4, near.w), near.n), near.nw), near.ne), mix(11, slope)];
        let odds = &mut *self.state.odds;
        let bits = widths(format)[0];
        let mut node = 1;
        for (weights, i) in odds.green_weights.iter_mut().zip((0..bits).rev()) {
            let at = keys.map(|key| (mix(key, node) >> 22) as usize);
            node = node << 1 | u32::from(c.blend(&mut odds.green, at, weights, 15, green(v) >> i & 1 == 1));
        }
        let g = (node - (1 << bits)) as usize;
        let [latest, before] = self.state.colors[g];
        let other = before > 0 && c.bit(&mut odds.second[g], C::WRITES && before == v + 1);
        (if other { before } else { latest }).saturating_sub(1)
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
            let folded = c.tree(&mut self.state.odds.channels[busy][i], bits, folded as u32) as i32;
            let off = if folded & 1 == 0 { folded / 2 } else { -(folded + 1) / 2 };
            out[i] = likely + off & size - 1;
            if i == 0 {
                lead = off >> 1;
            }
        }
        self.join(c, out, v, near.w)
    }

    /// A picture's pixel, the same way with closer attention: in eighths of a
    /// level, by the gradients around it and by how far off the shades were.
    /// `corner` has that of the pixel above the last one.
    fn shade<C: Coder>(&mut self, c: &mut C, v: u32, x: usize, y: usize, corner: &mut [u8; 3]) -> u32 {
        let format = self.sheet.shape.format;
        let [second, above, row] = [2, 1, 0].map(|j| &self.sheet.here[ABOVE + y - j][LEFT + x - 2..][..4]);
        let left = row[1];
        let [w, n, nw, ne, ww, nn] = [row[1], above[2], above[1], above[3], row[0], second[2]].map(|v| channels(format, v));
        let v3 = channels(format, v);
        // The errors of the columns from the last one to the next.
        let column = self.sheet.x + x;
        let around = [self.errors[column], self.errors[column + 1], self.errors[column + 2]];
        let busy = (w[0] - nw[0]).abs() + (n[0] - nw[0]).abs() + (n[0] - ne[0]).abs() + (w[0] - ww[0]).abs() + (n[0] - nn[0]).abs();
        let busy = match busy { 0..=1 => 0, 2..=6 => 1, 7..=20 => 2, _ => 3 };
        let (mut out, mut lead, mut class) = ([0; 3], 0, 0);
        for (i, bits) in widths(format).into_iter().enumerate() {
            let size = 1 << bits;
            let slope = (w[i] + n[i]) * 2 + ne[i] - nw[i];
            let guess = (smooth(w[i], n[i], nw[i]) * 4 + slope + lead).clamp(0, (size - 1) * 8);
            let likely = guess + 4 >> 3;
            let part = guess - likely * 8;
            let [left, above, right] = around.map(|e| u32::from(e[i]));
            let level = match left + above + (right + u32::from(corner[i]) >> 1) { 0..=4 => 0, ..=8 => 1, ..=12 => 2, ..=17 => 3, ..=24 => 4, ..=34 => 5, ..=52 => 6, _ => 7 };
            let side = |v: i32| if v > likely { 2 } else { usize::from(v < likely) };
            let gradients = ((busy * 3 + i) * 3 + side(w[i])) * 3 + side(n[i]);
            let errors = GRADIENTS + ((level * 4 + class) * 3 + i) * 8 + (part + 4) as usize;
            debug_assert!(errors < GRADIENTS + ERRORS);
            let off = (v3[i] - likely + size / 2 & size - 1) - size / 2;
            let odds = &mut *self.state.odds;
            let off = away(c, &mut odds.shade, [gradients * SHADES, errors * SHADES], &mut odds.shade_weights[i], &mut odds.rest[i], off, size / 2);
            out[i] = likely + off & size - 1;
            let error = out[i] * 8 - guess;
            corner[i] = around[1][i];
            self.errors[column + 1][i] = error.unsigned_abs().min(255) as u8;
            if i == 0 {
                lead = error >> 1;
            }
            class = match off { 0 => 0, 1 => 1, -1 => 2, _ => 3 };
        }
        self.join(c, out, v, left)
    }

    fn join<C: Coder>(&mut self, c: &mut C, [g, r, b]: [i32; 3], v: u32, w: u32) -> u32 {
        let color = match self.sheet.shape.format {
            PixelFormat::Rgb565 => r << 11 | g << 5 | b,
            PixelFormat::Rgb332 => r << 5 | g << 2 | b,
        } as u32;
        if !self.sheet.shape.alpha {
            return color;
        }
        let like = c.bit(&mut self.state.odds.like, C::WRITES && v >> 16 == w >> 16);
        color | if like { w >> 16 } else { c.tree(&mut self.state.odds.alpha, 8, v >> 16) } << 16
    }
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

/// How far back a shape is, below 65535: a length, then the bits below
/// the leading one, of which the first two follow a pattern.
fn distance<C: Coder>(c: &mut C, odds: &mut [Bit; 160], v: u32) -> u32 {
    let v = v + 1;
    let bits = c.tree(&mut odds[..16], 4, 31 - v.leading_zeros());
    let mut out = 1;
    for i in (0..bits).rev() {
        let place = match bits - 1 - i {
            0 => 0,
            1 => 2 + (out & 1) as usize,
            _ => 4,
        };
        out = out << 1 | u32::from(c.bit(&mut odds[16 + bits as usize * 8 + place], v >> i & 1 == 1));
    }
    out - 1
}

/// A distance from -`most` to `most` - 1.
fn away<C: Coder>(c: &mut C, odds: &mut [Bit], at: [usize; 2], weights: &mut [[i32; 2]; SHADES], rest: &mut [Bit], off: i32, most: i32) -> i32 {
    let mut bit = |c: &mut C, i: usize, bit: bool| c.blend(odds, at.map(|at| at + i), &mut weights[i], 16, bit);
    if bit(c, 0, off == 0) {
        return 0;
    }
    let less = bit(c, 1, off < 0);
    let size = off.abs();
    let mut n = 1;
    while n < 7 && bit(c, 1 + n as usize, size > n) {
        n += 1;
    }
    if n == 7 {
        n += c.tree(rest, 5, (size - 7).max(0) as u32) as i32;
    }
    if less { -n.min(most) } else { n.min(most - 1) }
}
