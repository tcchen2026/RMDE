// SPDX-License-Identifier: Apache-2.0
//! The shared strike of VibeOffice Mono and the draw-v1 commands on a window's
//! canonical pixels: RGB332 or RGB565, plus an A8 byte for windows with
//! alpha. The host and the client run this same code on the same strike, so
//! a command yields the same pixels on both sides (docs/NATIVE.md).
//!
//! Strike file (little-endian; written by fonts/build.py): `RDF1`, cell
//! width, cell height, baseline, pixel size (u16 each), glyph count and
//! wide-range count (u32 each); then per glyph a key (code point, plus the
//! cell count minus one in bits 24..) and a bitmap offset (u32 each), sorted
//! by code point; then the wide ranges (first and last code point); then
//! the bitmaps: one bit per pixel, rows padded to bytes, a glyph's cells wide.
#![forbid(unsafe_code)]

use rdproto::{color, draw::Op, tile::PixelFormat};
use std::sync::OnceLock;

static BYTES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/strike.rdf"));

/// The strike's version, sent in HELLO as `draw_font`.
pub const STRIKE_SHA256: &str = include_str!(concat!(env!("OUT_DIR"), "/strike.sha256"));

pub struct Strike {
    pub cell_w: usize,
    pub cell_h: usize,
    pub baseline: usize,
    index: &'static [u8],
    wide: &'static [u8],
    bitmaps: &'static [u8],
}

pub fn strike() -> &'static Strike {
    static STRIKE: OnceLock<Strike> = OnceLock::new();
    STRIKE.get_or_init(|| Strike::parse(BYTES).expect("embedded strike"))
}

fn u16_le(b: &[u8], at: usize) -> usize {
    u16::from_le_bytes([b[at], b[at + 1]]) as usize
}

fn u32_le(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

impl Strike {
    fn parse(b: &'static [u8]) -> Option<Self> {
        if b.len() < 20 || &b[..4] != b"RDF1" {
            return None;
        }
        let (count, wide) = (u32_le(b, 12) as usize, u32_le(b, 16) as usize);
        let index_end = 20 + count * 8;
        let wide_end = index_end + wide * 8;
        (b.len() >= wide_end).then(|| Self {
            cell_w: u16_le(b, 4),
            cell_h: u16_le(b, 6),
            baseline: u16_le(b, 8),
            index: &b[20..index_end],
            wide: &b[index_end..wide_end],
            bitmaps: &b[wide_end..],
        })
    }

    /// The glyph's cell count and bits, or None if the strike lacks it.
    pub fn glyph(&self, c: char) -> Option<(usize, &'static [u8])> {
        let (mut lo, mut hi) = (0, self.index.len() / 8);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let key = u32_le(self.index, mid * 8);
            match (key & 0xFF_FFFF).cmp(&(c as u32)) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => {
                    let cells = (key >> 24) as usize + 1;
                    let start = u32_le(self.index, mid * 8 + 4) as usize;
                    let size = (cells * self.cell_w).div_ceil(8) * self.cell_h;
                    return Some((cells, &self.bitmaps[start..start + size]));
                }
            }
        }
        None
    }

    /// One cell, or two for East Asian wide characters, drawn or not.
    pub fn cells(&self, c: char) -> usize {
        let c = c as u32;
        let (mut lo, mut hi) = (0, self.wide.len() / 8);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let (first, last) = (u32_le(self.wide, mid * 8), u32_le(self.wide, mid * 8 + 4));
            if c < first {
                hi = mid;
            } else if c > last {
                lo = mid + 1;
            } else {
                return 2;
            }
        }
        1
    }

    /// The text's width in cells.
    pub fn width(&self, text: &str) -> usize {
        text.chars().map(|c| self.cells(c)).sum()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
    pub fn intersect(&self, o: Rect) -> Option<Rect> {
        let (x0, y0) = (self.x.max(o.x), self.y.max(o.y));
        let (x1, y1) = ((self.x + self.w).min(o.x + o.w), (self.y + self.h).min(o.y + o.h));
        (x1 > x0 && y1 > y0).then(|| Rect::new(x0, y0, x1 - x0, y1 - y0))
    }
    pub fn union(&self, o: Rect) -> Rect {
        if self.is_empty() {
            return o;
        }
        if o.is_empty() {
            return *self;
        }
        let (x0, y0) = (self.x.min(o.x), self.y.min(o.y));
        let (x1, y1) = ((self.x + self.w).max(o.x + o.w), (self.y + self.h).max(o.y + o.h));
        Rect::new(x0, y0, x1 - x0, y1 - y0)
    }
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
}

/// A window's canonical pixels.
pub struct Surface<'a> {
    pub width: usize,
    pub height: usize,
    pub alpha: bool,
    pub format: PixelFormat,
    pub raw: &'a mut [u8],
}

impl Surface<'_> {
    fn step(&self) -> usize {
        self.format.bytes_per_pixel(self.alpha)
    }
    fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.width as i32, self.height as i32)
    }
    fn encode_color(&self, value: u16) -> u16 {
        match self.format {
            PixelFormat::Rgb332 => u16::from(color::rgb332(value)),
            PixelFormat::Rgb565 => value,
        }
    }
    fn put(&mut self, x: usize, y: usize, color: u16, alpha: u8) {
        let at = (y * self.width + x) * self.step();
        let bytes = self.format.bytes_per_pixel(false);
        self.raw[at..at + bytes].copy_from_slice(&color.to_le_bytes()[..bytes]);
        if self.alpha {
            self.raw[at + bytes] = alpha;
        }
    }

    /// Applies one command; returns the rectangle it may have changed.
    pub fn apply(&mut self, op: &Op) -> Option<Rect> {
        match op {
            Op::Fill { x, y, w, h, color, alpha } => self.fill(
                Rect::new((*x).into(), (*y).into(), (*w).into(), (*h).into()),
                *color,
                *alpha,
            ),
            Op::Copy { x, y, w, h, dx, dy } => self.copy(
                Rect::new((*x).into(), (*y).into(), (*w).into(), (*h).into()),
                (*dx).into(),
                (*dy).into(),
            ),
            Op::Text { x, y, color, alpha, text } => {
                self.text((*x).into(), (*y).into(), *color, *alpha, text)
            }
        }
    }

    pub fn fill(&mut self, r: Rect, color: u16, alpha: u8) -> Option<Rect> {
        let r = r.intersect(self.bounds())?;
        let color = self.encode_color(color);
        for y in r.y..r.y + r.h {
            for x in r.x..r.x + r.w {
                self.put(x as usize, y as usize, color, alpha);
            }
        }
        Some(r)
    }

    /// Moves `r` by (dx, dy). Parts of the source outside the window copy
    /// nothing; the destination is clipped.
    pub fn copy(&mut self, r: Rect, dx: i32, dy: i32) -> Option<Rect> {
        let bounds = self.bounds();
        let src = r.intersect(bounds)?;
        let dst = Rect::new(src.x + dx, src.y + dy, src.w, src.h).intersect(bounds)?;
        let (step, width) = (self.step(), self.width);
        let row = dst.w as usize * step;
        // Preserve overlapping source rows without staging the rectangle.
        for i in 0..dst.h {
            let y = dst.y + if dy > 0 { dst.h - 1 - i } else { i };
            let from = ((y - dy) as usize * width + (dst.x - dx) as usize) * step;
            let to = (y as usize * width + dst.x as usize) * step;
            self.raw.copy_within(from..from + row, to);
        }
        Some(dst)
    }

    /// Draws glyph bits over the pixels; (x, y) is the first cell's
    /// top-left. A character the strike lacks draws as a hollow box.
    pub fn text(&mut self, x: i32, y: i32, color: u16, alpha: u8, text: &str) -> Option<Rect> {
        let color = self.encode_color(color);
        let s = strike();
        let (cw, ch) = (s.cell_w as i32, s.cell_h as i32);
        let mut cx = x;
        let mut changed: Option<Rect> = None;
        for c in text.chars() {
            let cells = s.cells(c) as i32;
            let cell = Rect::new(cx, y, cells * cw, ch);
            if let Some(visible) = cell.intersect(self.bounds()) {
                match s.glyph(c) {
                    Some((n, bits)) => {
                        let stride = (n * s.cell_w).div_ceil(8);
                        for py in visible.y..visible.y + visible.h {
                            let gy = (py - y) as usize;
                            for px in visible.x..visible.x + visible.w {
                                let gx = (px - cx) as usize;
                                if gx < n * s.cell_w && bits[gy * stride + gx / 8] & (0x80 >> (gx % 8)) != 0 {
                                    self.put(px as usize, py as usize, color, alpha);
                                }
                            }
                        }
                    }
                    None => {
                        let inner = Rect::new(cx + 1, y + 2, cells * cw - 2, ch - 4);
                        for py in inner.y..inner.y + inner.h {
                            for px in inner.x..inner.x + inner.w {
                                let edge = px == inner.x || px == inner.x + inner.w - 1 || py == inner.y || py == inner.y + inner.h - 1;
                                if edge && visible.contains(px, py) {
                                    self.put(px as usize, py as usize, color, alpha);
                                }
                            }
                        }
                    }
                }
                changed = Some(changed.map_or(visible, |r| r.union(visible)));
            }
            cx += cells * cw;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn surface(raw: &mut [u8], w: usize, h: usize, alpha: bool) -> Surface<'_> {
        Surface { width: w, height: h, alpha, format: PixelFormat::Rgb332, raw }
    }

    #[test]
    fn the_strike_has_the_scripts_and_cell_widths() {
        let s = strike();
        assert_eq!((s.cell_w, s.cell_h), (8, 17));
        assert_eq!(STRIKE_SHA256.len(), 64);
        for c in ['A', 'z', 'ж', 'λ', 'ế', '│', '█'] {
            assert_eq!(s.glyph(c).map(|g| g.0), Some(1), "{c}");
        }
        for c in ['中', '語', '한', 'あ'] {
            assert_eq!(s.glyph(c).map(|g| g.0), Some(2), "{c}");
        }
        assert_eq!(s.glyph('ก'), None);
        assert_eq!(s.cells('😀'), 2);
        assert_eq!(s.width("ab中文"), 6);
    }

    #[test]
    fn fill_copy_and_text_are_clipped_and_exact() {
        let (w, h) = (40, 34);
        let mut raw = vec![0u8; w * h * 2];
        let mut s = surface(&mut raw, w, h, true);
        assert_eq!(s.fill(Rect::new(-5, -5, 10, 10), 0x07E0, 200), Some(Rect::new(0, 0, 5, 5)));
        assert_eq!(s.raw[0..2], [0x1C, 200]);
        // An overlapping copy behaves as if through a temporary buffer.
        assert_eq!(s.copy(Rect::new(0, 0, 5, 5), 2, 2), Some(Rect::new(2, 2, 5, 5)));
        assert_eq!(s.raw[(6 * w + 6) * 2], 0x1C);
        assert_eq!(s.raw[(1 * w + 1) * 2], 0x1C);
        assert_eq!(s.copy(Rect::new(0, 0, 5, 5), 100, 0), None);
        let changed = s.text(-4, 17, 0xFFFF, 255, "A中").unwrap();
        assert_eq!(changed, Rect::new(0, 17, 20, 17));
        assert!(s.raw.iter().step_by(2).any(|&p| p == 0xFF));
        assert_eq!(s.text(100, 0, 0xFFFF, 255, "x"), None);
    }

    #[test]
    fn commands_and_their_wire_form_give_the_same_pixels() {
        let ops = vec![
            Op::Fill { x: 0, y: 0, w: 64, h: 34, color: 0xFFFF, alpha: 255 },
            Op::Text { x: 2, y: 0, color: 0x00, alpha: 255, text: "ls -la 中文 ┌─┐".into() },
            Op::Copy { x: 0, y: 0, w: 64, h: 17, dx: 0, dy: 17 },
        ];
        let draw = rdproto::draw::Draw { window: 1, epoch: 1, ops };
        let decoded = rdproto::draw::Draw::decode(
            &draw.encode(PixelFormat::Rgb332).unwrap(), PixelFormat::Rgb332).unwrap();
        let (mut a, mut b) = (vec![7u8; 64 * 34], vec![7u8; 64 * 34]);
        for (ops, raw) in [(&draw.ops, &mut a), (&decoded.ops, &mut b)] {
            let mut s = surface(raw, 64, 34, false);
            for op in ops {
                s.apply(op);
            }
        }
        assert_eq!(a, b);
        assert_eq!(a[..64 * 17], a[64 * 17..]);
    }

    #[test]
    fn rgb565_and_alpha_survive_clipping_text_and_overlapping_copy() {
        let (w, h) = (40, 34);
        let mut raw = vec![0; w * h * 3];
        let mut surface = Surface { width: w, height: h, alpha: true,
            format: PixelFormat::Rgb565, raw: &mut raw };
        surface.fill(Rect::new(-1, -1, 6, 6), 0xABCD, 200);
        assert_eq!(&surface.raw[..3], &[0xCD, 0xAB, 200]);
        surface.copy(Rect::new(0, 0, 5, 5), 2, 2);
        let at = (6 * w + 6) * 3;
        assert_eq!(&surface.raw[at..at + 3], &[0xCD, 0xAB, 200]);
        surface.text(-4, 17, 0x1234, 100, "A中");
        assert!(surface.raw.chunks_exact(3).any(|p| p == [0x34, 0x12, 100]));
        let before = surface.raw.to_vec();
        surface.copy(Rect::new(0, 17, 30, 17), 3, 0);
        for y in 17..34 {
            assert_eq!(&surface.raw[(y * w + 3) * 3..(y * w + 33) * 3],
                &before[y * w * 3..(y * w + 30) * 3]);
        }
    }
}
