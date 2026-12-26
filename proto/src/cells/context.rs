// SPDX-License-Identifier: Apache-2.0
//! What is around a pixel, as hashes that tell what followed it before.
use super::sheet::{Here, ABOVE, LEFT, RIGHT};

/// The pixels of a row that are foretold together.
pub(super) const PIECE: usize = 16;
const SPAN: usize = LEFT + PIECE + RIGHT;

/// A piece with what is around it: its own row first, then those above.
pub(super) struct Around {
    rows: [[u32; SPAN]; 1 + ABOVE],
    /// A bit for each pixel that differs from the one on its left.
    edges: [u32; 1 + ABOVE],
}

/// The pixels around one.
pub(super) struct Near {
    pub w: u32,
    pub n: u32,
    pub nw: u32,
    pub ne: u32,
    /// Those are one colour, and so is the second to its left. Then there are
    /// no hashes.
    pub flat: bool,
    /// A hash of these five, and one of more pixels. Where there are only two
    /// colours that takes in many, and `mid` some of them.
    pub low: u32,
    pub mid: Option<u32>,
    pub wide: u32,
}

/// Three numbers share a multiplication.
#[inline]
fn part(a: u32, b: u32, c: u32, k: u32) -> u32 {
    (a ^ b.rotate_left(11) ^ c.rotate_left(22)).wrapping_mul(k)
}

#[inline]
fn finish(h: u32) -> u32 {
    (h ^ h >> 15).wrapping_mul(0x2C1B_3C6D)
}

/// The edges that count for `mid`: those near the pixel in four rows.
const INNER: u32 = 0b11110 | 0b00_1111_1100 << 5 | 0b0011_1100 << 15 | 0b00_1100 << 23;

impl Around {
    /// Of the piece that begins with a cell's pixel (x, y).
    #[inline]
    pub fn new(here: &Here, x: usize, y: usize) -> Self {
        let mut around = Self { rows: [[0; SPAN]; 1 + ABOVE], edges: [0; 1 + ABOVE] };
        for (j, (row, edges)) in around.rows.iter_mut().zip(&mut around.edges).enumerate() {
            row.copy_from_slice(&here[ABOVE + y - j][x..x + SPAN]);
            *edges = (1..SPAN).fold(0, |edges, i| edges | u32::from(row[i] != row[i - 1]) << i);
        }
        around
    }

    /// Whether the piece and all that `Near` compares is one colour.
    #[inline]
    pub fn blank(&self, len: usize) -> bool {
        let mask = (2 << len) - 1;
        self.edges[0] >> (LEFT - 1) & mask == 0 && self.edges[1] >> LEFT & mask == 0 && self.rows[0][LEFT] == self.rows[1][LEFT]
    }

    /// Pixel x of the piece.
    #[inline]
    pub fn at(&self, x: usize) -> u32 {
        self.rows[0][LEFT + x]
    }

    #[inline]
    pub fn set(&mut self, x: usize, v: u32) {
        let i = LEFT + x;
        self.rows[0][i] = v;
        self.edges[0] = self.edges[0] & !(1 << i) | u32::from(v != self.rows[0][i - 1]) << i;
    }

    #[inline]
    pub fn near(&self, x: usize) -> Near {
        let i = LEFT + x;
        let [row, above, second, ..] = &self.rows;
        let (w, ww, n, nw, ne) = (row[i - 1], row[i - 2], above[i], above[i - 1], above[i + 1]);
        let mut near = Near { w, n, nw, ne, flat: false, low: 0, mid: None, wide: 0 };
        let Some(other) = [ww, n, nw, ne].into_iter().find(|&v| v != w) else {
            near.flat = true;
            return near;
        };
        let low = part(w, ww, 0, 0x9E37_79B1).wrapping_add(part(n, nw, ne, 0x85EB_CA77));
        near.low = finish(low);
        let more = [row[i - 3], above[i + 2], above[i - 2], second[i], second[i + 1], second[i - 1]];
        if [n, nw, ne].iter().chain(&more).any(|&v| v != w && v != other) {
            let more = part(more[0], more[1], more[2], 0xC2B2_AE3D).wrapping_add(part(more[3], more[4], more[5], 0x27D4_EB2F));
            near.wide = finish(low.wrapping_add(more));
            return near;
        }
        // Two colours say little, so take in where those of a cone of 41
        // pixels change, and which of them each row above has.
        let edges = |j: usize, count: u32| self.edges[j] >> (x + 1 + j) & ((1 << count) - 1);
        let near_edges = edges(0, 5) | edges(1, 10) << 5 | edges(2, 8) << 15 | edges(3, 6) << 23;
        let above = (1..=ABOVE).fold(0, |bits, j| bits | u32::from(self.rows[j][i] == w) << (5 + j));
        let far = edges(4, 4) | edges(5, 2) << 4 | above;
        near.mid = Some(finish(part(w, other, above & 0x1C0, 0x1656_67B1).wrapping_add((near_edges & INNER).wrapping_mul(0xD6E8_FEB9))));
        near.wide = finish(part(w, other, far, 0xC2B2_AE3D).wrapping_add(near_edges.wrapping_mul(0x27D4_EB2F)));
        near
    }
}
