// SPDX-License-Identifier: Apache-2.0
//! What packets have taught both sides: which pixel followed what, the latest
//! colours, and the odds of every decision.
use super::sheet::Shape;
use crate::{
    range::{Bit, Steps},
    tile::PixelFormat,
};

/// What came after each hash: a pixel's bytes, then 5 bits of the hash and 3
/// of trust, 0 for none. One of 3 bytes has no place for alpha.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Table<const N: usize> {
    slots: Vec<[u8; N]>,
    shift: u32,
}

impl<const N: usize> Table<N> {
    pub fn new(bits: u32) -> Self {
        Self { slots: vec![[0; N]; 1 << bits], shift: 32 - bits }
    }

    #[inline]
    fn slot(&self, hash: u32) -> usize {
        (hash >> self.shift) as usize
    }

    /// The pixel that a hash leads to, and its trust.
    #[inline]
    pub fn get(&self, hash: u32) -> Option<(u32, usize)> {
        let slot = self.slots[self.slot(hash)];
        let rest = slot[N - 1];
        let mut pixel = [0; 4];
        pixel[..N - 1].copy_from_slice(&slot[..N - 1]);
        (rest >> 5 != 0 && u32::from(rest & 31) == hash >> 3 & 31).then_some((u32::from_le_bytes(pixel), usize::from(rest >> 5)))
    }

    #[inline]
    pub fn put(&mut self, hash: u32, pixel: u32) {
        let place = self.slot(hash);
        let slot = &mut self.slots[place];
        let bytes = pixel.to_le_bytes();
        if bytes[N - 1] != 0 {
            return;
        }
        let tag = (hash >> 3 & 31) as u8;
        let (trust, same) = (slot[N - 1] >> 5, slot[N - 1] & 31 == tag);
        match trust {
            1.. if same && slot[..N - 1] == bytes[..N - 1] => slot[N - 1] = trust.min(6) + 1 << 5 | tag,
            3.. if same => slot[N - 1] = trust / 2 << 5 | tag,
            2.. if !same => slot[N - 1] -= 1 << 5,
            _ => {
                slot[..N - 1].copy_from_slice(&bytes[..N - 1]);
                slot[N - 1] = 1 << 5 | tag;
            }
        }
    }
}

/// The sizes of the lists of odds. A first guess has contexts by its kind and
/// by three hashes, a piece by its kind and by what is foretold, by the rows
/// above and by the age of its move, and a shade by the gradients around it
/// and by how far off the last ones were.
pub(super) const KINDS: usize = 6 * 3 * 3 * 3 * 4;
pub(super) const HASHED: usize = 1 << 11;
pub(super) const PIECE_KINDS: usize = 3 * 2 * 4;
pub(super) const PIECE_ROWS: usize = 1 << 9;
pub(super) const AGES: usize = 42;
pub(super) const GREENS: usize = 1 << 10;
pub(super) const GRADIENTS: usize = 4 * 3 * 3 * 3;
pub(super) const ERRORS: usize = 8 * 4 * 3 * 8;
/// The bits of a shade.
pub(super) const SHADES: usize = 8;

/// Every adaptive bit, by what it decides, and the weights of those blended.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Odds {
    pub more: Bit,
    pub steps: Steps,
    pub picture: [Bit; 2],
    pub same: [Bit; 3 * 16],
    pub same_beside: [Bit; 3 * 64],
    pub kept: [Bit; 16],
    pub kept_beside: [Bit; 64],
    pub piece: Vec<Bit>,
    pub piece_weights: [[i32; 4]; 3],
    pub first: Vec<Bit>,
    pub first_weights: [[i32; 4]; 12],
    pub later: [Bit; 4 * 6 * 8 * 4],
    pub start: [Bit; 2],
    pub distance: [Bit; 160],
    pub near: [Bit; 5 * 4 * 2],
    pub known: [Bit; 8],
    pub second: [Bit; 64],
    pub green: Vec<Bit>,
    pub green_weights: [[i32; 4]; 6],
    pub like: Bit,
    pub alpha: [Bit; 256],
    pub channels: [[[Bit; 64]; 3]; 5],
    pub shade: Vec<Bit>,
    pub shade_weights: [[[i32; 2]; SHADES]; 3],
    pub rest: [[Bit; 32]; 3],
}

impl Odds {
    fn new() -> Self {
        let even = Bit::default();
        Self {
            more: even,
            steps: Steps::default(),
            picture: [even; 2],
            same: [even; 3 * 16],
            same_beside: [even; 3 * 64],
            kept: [even; 16],
            kept_beside: [even; 64],
            piece: vec![even; PIECE_KINDS + PIECE_ROWS + 64 * PIECE_KINDS + AGES * PIECE_KINDS],
            piece_weights: [[20_000; 4]; 3],
            first: vec![even; KINDS + 3 * HASHED],
            first_weights: [[23_000; 4]; 12],
            later: [even; 4 * 6 * 8 * 4],
            start: [even; 2],
            distance: [even; 160],
            near: [even; 5 * 4 * 2],
            known: [even; 8],
            second: [even; 64],
            green: vec![even; GREENS],
            green_weights: [[30_000; 4]; 6],
            like: even,
            alpha: [even; 256],
            channels: [[[even; 64]; 3]; 5],
            shade: vec![even; (GRADIENTS + ERRORS) * SHADES],
            shade_weights: [[[36_000; 2]; SHADES]; 3],
            rest: [[even; 32]; 3],
        }
    }
}

/// How many patterns a state holds, as a power of two.
pub(super) const SMALL: u32 = 11;
pub(super) const LARGE: u32 = 18;

/// What a packet leaves to the next one that uses its slot.
#[derive(Clone, PartialEq, Eq)]
pub struct State {
    pub(super) format: PixelFormat,
    pub(super) bits: u32,
    /// No packet has used it yet.
    pub(super) fresh: bool,
    pub(super) patterns: Table<3>,
    /// The latest two colours of each green, plus 1.
    pub(super) colors: [[u32; 2]; 64],
    pub(super) odds: Box<Odds>,
}

impl State {
    /// With room for 2^`bits` patterns, which take 3 bytes each.
    pub fn new(format: PixelFormat, bits: u32) -> Self {
        let bits = bits.clamp(SMALL, LARGE);
        Self { format, bits, fresh: true, patterns: Table::new(bits), colors: [[0; 2]; 64], odds: Box::new(Odds::new()) }
    }

    /// Whether a window's packets can go on from it.
    pub fn suits(&self, shape: Shape) -> bool {
        self.format == shape.format
    }
}

/// Without its long lists.
impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.debug_struct("State").field("bits", &self.bits).field("fresh", &self.fresh).finish_non_exhaustive()
    }
}
