// SPDX-License-Identifier: Apache-2.0
//! The shared strike of RMDE Mono, the icons and the draw-v1 commands on a
//! window's canonical pixels: RGB332 or RGB565, plus an A8 byte for windows
//! with alpha. The host and the client run this same code on the same art,
//! in integers, so a command yields the same pixels on both sides
//! (docs/NATIVE.md).
//!
//! Strike file (little-endian; written by fonts/build.py): `RDF2`, cell
//! width, cell height, baseline, pixel size (u16 each), glyph count and
//! wide-range count (u32 each); then per glyph a key and a bitmap offset
//! (u32 each), sorted by code point; then the wide ranges (first and last
//! code point); then the bitmaps. A key is the code point, the cell count
//! minus one in bits 24 to 27, and bit 28 for 4 bits per pixel instead of 2.
//! A bitmap's rows are a glyph's cells wide, the leftmost pixel highest.
#![forbid(unsafe_code)]

mod icons;
mod sizes;

pub use icons::Icon;
pub use sizes::ICON_SIZES;
use rdproto::{color, draw::{Op, BOLD, ITALIC}, tile::PixelFormat};
use std::sync::OnceLock;

static BYTES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/strike.rdf"));
static MASKS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/icons.bin"));

/// The hash of the strike and the icons, sent in HELLO as `draw_font`.
pub const ART_SHA256: &str = include_str!(concat!(env!("OUT_DIR"), "/art.sha256"));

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
        if b.len() < 20 || &b[..4] != b"RDF2" {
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

    /// The glyph, or None if the strike lacks it.
    pub fn glyph(&self, c: char) -> Option<Glyph> {
        let (mut lo, mut hi) = (0, self.index.len() / 8);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let key = u32_le(self.index, mid * 8);
            match (key & 0xFF_FFFF).cmp(&(c as u32)) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => {
                    let width = ((key >> 24 & 15) as usize + 1) * self.cell_w;
                    let bits = if key >> 28 & 1 == 1 { 4 } else { 2 };
                    let start = u32_le(self.index, mid * 8 + 4) as usize;
                    let size = width * bits / 8 * self.cell_h;
                    return Some(Glyph { width, bits, rows: &self.bitmaps[start..start + size] });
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

/// One glyph's coverage.
#[derive(Clone, Copy)]
pub struct Glyph {
    /// In pixels: its cells' width.
    pub width: usize,
    bits: usize,
    rows: &'static [u8],
}

impl Glyph {
    /// Coverage from 0 to 255; none outside the cells.
    fn at(&self, x: i32, y: usize) -> u32 {
        let Ok(x) = usize::try_from(x) else {
            return 0;
        };
        if x >= self.width {
            return 0;
        }
        let bit = x * self.bits;
        let byte = self.rows[y * (self.width * self.bits / 8) + bit / 8];
        let value = u32::from(byte) >> (8 - self.bits - bit % 8) & ((1 << self.bits) - 1);
        value * if self.bits == 4 { 17 } else { 85 }
    }

    /// Coverage in a style. Bold widens each stroke by about half a pixel to
    /// the right. Italic leans three pixels in sixteen about the middle of
    /// the small letters. Both stay inside the glyph's cells.
    pub fn coverage(&self, x: usize, y: usize, style: u8) -> u8 {
        let slanted = |x: i32| {
            if style & ITALIC == 0 {
                return self.at(x, y);
            }
            let lean = (9 - y as i32) * 3;
            let (whole, part) = (lean.div_euclid(16), lean.rem_euclid(16) as u32);
            (self.at(x - whole, y) * (16 - part) + self.at(x - whole - 1, y) * part + 8) / 16
        };
        let mut value = slanted(x as i32);
        if style & BOLD != 0 {
            value += (slanted(x as i32 - 1) * 9 + 8) / 16;
        }
        value.min(255) as u8
    }
}

/// How much of the pixel at (x, y) from its corner a quarter disc of
/// `radius` covers, from 0 to 255: ROUND's corners, and a window's.
pub fn corner(radius: i32, x: i32, y: i32) -> u8 {
    if x >= radius || y >= radius {
        return 255;
    }
    // The centre is at (radius, radius); 8 samples each way, in 1/16 pixels.
    let (cx, cy) = ((radius - x) * 16, (radius - y) * 16);
    let r2 = (radius * 16) * (radius * 16);
    let mut hits = 0;
    for sy in 0..8 {
        for sx in 0..8 {
            let (dx, dy) = (cx - 2 * sx - 1, cy - 2 * sy - 1);
            hits += i32::from(dx * dx + dy * dy <= r2);
        }
    }
    ((hits * 255 + 32) / 64) as u8
}

impl Icon {
    /// The icon the wire's number names.
    pub fn from_wire(number: u8) -> Option<Self> {
        Self::ALL.get(usize::from(number)).copied()
    }

    /// Each part's own colour, if it has one, and its coverage from 0 to 15,
    /// two pixels to a byte.
    pub fn parts(self, size: usize) -> Option<impl Iterator<Item = (Option<u16>, &'static [u8])>> {
        const BYTES: usize = {
            let mut sum = 0;
            let mut i = 0;
            while i < ICON_SIZES.len() {
                sum += ICON_SIZES[i] * ICON_SIZES[i] / 2;
                i += 1;
            }
            sum
        };
        let index = ICON_SIZES.iter().position(|&s| s == size)?;
        let number = self as usize;
        let before: usize = icons::PARTS[..number].iter().map(|parts| parts.len()).sum();
        let parts = icons::PARTS[number];
        let smaller: usize = ICON_SIZES[..index].iter().map(|s| s * s / 2).sum();
        let bytes = size * size / 2;
        let start = before * BYTES + parts.len() * smaller;
        Some(parts.iter().enumerate().map(move |(i, (ink, _, _))| {
            let at = start + i * bytes;
            (ink.map(|[r, g, b]| color::rgb(r, g, b)), &MASKS[at..at + bytes])
        }))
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

    /// Lays `color` over a pixel at `cover` of 255. Windows with alpha hold
    /// premultiplied colour, so the same sum serves both. RGB332 has no
    /// shades to blend with, so there a pixel takes the colour or doesn't.
    fn blend(&mut self, x: usize, y: usize, color: u16, cover: u8) {
        if cover == 0 {
            return;
        }
        if cover == 255 || self.format == PixelFormat::Rgb332 {
            if cover >= 128 {
                let color = self.encode_color(color);
                self.put(x, y, color, 255);
            }
            return;
        }
        let at = (y * self.width + x) * self.step();
        let (a, rest) = (u32::from(cover), 255 - u32::from(cover));
        let mix = |old: u32, new: u32| (old * rest + new * a + 127) / 255;
        let (old, new) = (u32::from(u16::from_le_bytes([self.raw[at], self.raw[at + 1]])), u32::from(color));
        let mixed = mix(old >> 11, new >> 11) << 11 | mix(old >> 5 & 63, new >> 5 & 63) << 5 | mix(old & 31, new & 31);
        self.raw[at..at + 2].copy_from_slice(&(mixed as u16).to_le_bytes());
        if self.alpha {
            self.raw[at + 2] = mix(self.raw[at + 2].into(), 255) as u8;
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
            Op::Text { x, y, color, style, text } => {
                self.text((*x).into(), (*y).into(), *color, *style, text)
            }
            Op::Round { x, y, w, h, radius, color, alpha } => self.round(
                Rect::new((*x).into(), (*y).into(), (*w).into(), (*h).into()),
                (*radius).into(),
                *color,
                *alpha,
            ),
            Op::Icon { x, y, icon, size, color } => {
                self.icon((*x).into(), (*y).into(), Icon::from_wire(*icon)?, (*size).into(), *color)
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

    /// Tints `r` with `color` at `alpha`, with smoothed round corners.
    pub fn round(&mut self, r: Rect, radius: i32, color: u16, alpha: u8) -> Option<Rect> {
        let visible = r.intersect(self.bounds())?;
        let radius = radius.min(r.w / 2).min(r.h / 2);
        let edge = |v: i32, start: i32, size: i32| (v - start).min(start + size - 1 - v);
        for y in visible.y..visible.y + visible.h {
            for x in visible.x..visible.x + visible.w {
                let cover = u32::from(corner(radius, edge(x, r.x, r.w), edge(y, r.y, r.h)));
                self.blend(x as usize, y as usize, color, ((cover * u32::from(alpha) + 127) / 255) as u8);
            }
        }
        Some(visible)
    }

    /// Draws an icon with its corner at (x, y). Other sizes draw nothing.
    pub fn icon(&mut self, x: i32, y: i32, icon: Icon, size: usize, color: u16) -> Option<Rect> {
        let visible = Rect::new(x, y, size as i32, size as i32).intersect(self.bounds())?;
        for (own, mask) in icon.parts(size)? {
            for py in visible.y..visible.y + visible.h {
                for px in visible.x..visible.x + visible.w {
                    let i = (py - y) as usize * size + (px - x) as usize;
                    let cover = if i % 2 == 0 { mask[i / 2] >> 4 } else { mask[i / 2] & 15 };
                    self.blend(px as usize, py as usize, own.unwrap_or(color), cover * 17);
                }
            }
        }
        Some(visible)
    }

    /// Draws glyphs over the pixels; (x, y) is the first cell's top-left.
    /// A character the strike lacks draws as a hollow box.
    pub fn text(&mut self, x: i32, y: i32, color: u16, style: u8, text: &str) -> Option<Rect> {
        let s = strike();
        let (cw, ch) = (s.cell_w as i32, s.cell_h as i32);
        let mut cx = x;
        let mut changed: Option<Rect> = None;
        for c in text.chars() {
            let cells = s.cells(c) as i32;
            let cell = Rect::new(cx, y, cells * cw, ch);
            if let Some(visible) = cell.intersect(self.bounds()) {
                let glyph = s.glyph(c);
                for py in visible.y..visible.y + visible.h {
                    for px in visible.x..visible.x + visible.w {
                        let (gx, gy) = (px - cx, py - y);
                        let cover = match glyph {
                            Some(g) if gx < g.width as i32 => g.coverage(gx as usize, gy as usize, style),
                            Some(_) => 0,
                            None => {
                                let (dx, dy) = ((gx - 1).min(cells * cw - 2 - gx), (gy - 2).min(ch - 3 - gy));
                                if dx.min(dy) == 0 { 255 } else { 0 }
                            }
                        };
                        self.blend(px as usize, py as usize, color, cover);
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

    /// A window with alpha, clear or as filled.
    fn surface(raw: &mut [u8], w: usize, h: usize, format: PixelFormat) -> Surface<'_> {
        Surface { width: w, height: h, alpha: true, format, raw }
    }

    #[test]
    fn the_strike_has_the_scripts_and_cell_widths() {
        let s = strike();
        assert_eq!((s.cell_w, s.cell_h), (8, 17));
        assert_eq!(ART_SHA256.len(), 64);
        for (width, letters) in [(8, "Azжλế│█"), (16, "中語한あ")] {
            for c in letters.chars() {
                assert_eq!(s.glyph(c).map(|g| g.width), Some(width), "{c}");
            }
        }
        assert!(s.glyph('ก').is_none());
        assert_eq!(s.cells('😀'), 2);
        assert_eq!(s.width("ab中文"), 6);
    }

    #[test]
    fn styles_stay_in_the_cell_and_add_or_lean_ink() {
        let ink = |c, style| -> (u32, Vec<u8>) {
            let g = strike().glyph(c).unwrap();
            let rows: Vec<u8> = (0..17).flat_map(|y| (0..g.width).map(move |x| g.coverage(x, y, style))).collect();
            (rows.iter().map(|&v| u32::from(v)).sum(), rows)
        };
        for c in ['l', 'M', '中'] {
            let (plain, rows) = ink(c, 0);
            let (bold, _) = ink(c, BOLD);
            let (italic, leaning) = ink(c, ITALIC);
            assert!(bold > plain * 11 / 10 && bold < plain * 2, "{c}: {plain} to {bold}");
            assert!(italic.abs_diff(plain) < plain / 5 && leaning != rows, "{c}: {plain} to {italic}");
        }
        // Box drawing joins the next cell.
        assert_eq!(strike().glyph('─').unwrap().coverage(7, 9, 0), strike().glyph('─').unwrap().coverage(0, 9, 0));
    }

    #[test]
    fn fill_copy_and_text_are_clipped_and_exact() {
        for (format, green, step) in [(PixelFormat::Rgb332, &[0x1C, 200][..], 2), (PixelFormat::Rgb565, &[0xE0, 0x07, 200], 3)] {
            let (w, h) = (40, 34);
            let mut raw = vec![0u8; w * h * step];
            let mut s = surface(&mut raw, w, h, format);
            assert_eq!(s.fill(Rect::new(-5, -5, 10, 10), 0x07E0, 200), Some(Rect::new(0, 0, 5, 5)));
            let at = |x: usize, y: usize| (y * w + x) * step;
            assert_eq!(&s.raw[..step], green);
            // An overlapping copy behaves as if through a temporary buffer.
            assert_eq!(s.copy(Rect::new(0, 0, 5, 5), 2, 2), Some(Rect::new(2, 2, 5, 5)));
            assert_eq!((&s.raw[at(6, 6)..][..step], &s.raw[at(1, 1)..][..step]), (green, green));
            assert_eq!(s.copy(Rect::new(0, 0, 5, 5), 100, 0), None);
            let before = s.raw.to_vec();
            assert_eq!(s.text(-4, 17, 0xFFFF, 0, "A中"), Some(Rect::new(0, 17, 20, 17)));
            assert_eq!(s.raw[..at(0, 17)], before[..at(0, 17)]);
            assert!(s.raw[at(0, 17)..].chunks_exact(step).any(|p| p.iter().all(|&b| b == 255)));
            let text = s.raw.to_vec();
            assert_eq!(s.copy(Rect::new(0, 17, 30, 17), 3, 0), Some(Rect::new(3, 17, 30, 17)));
            for y in 17..34 {
                assert_eq!(s.raw[at(3, y)..at(33, y)], text[at(0, y)..at(30, y)]);
            }
            assert_eq!(s.text(100, 0, 0xFFFF, 0, "x"), None);
        }
    }

    #[test]
    fn covers_blend_colour_and_alpha_premultiplied() {
        let mut raw = [0; 3 * 3];
        let mut s = surface(&mut raw, 3, 1, PixelFormat::Rgb565);
        s.fill(Rect::new(1, 0, 1, 1), 0xFFFF, 255);
        for x in 0..2 {
            s.blend(x, 0, 0xF800, 128);
        }
        s.blend(2, 0, 0xF800, 0);
        // Over nothing: half red at half alpha. Over white: what red leaves.
        assert_eq!(s.raw[..3], [0, 16 << 3, 128]);
        assert_eq!(u16::from_le_bytes([s.raw[3], s.raw[4]]), 31 << 11 | 31 << 5 | 15);
        assert_eq!(s.raw[5..], [255, 0, 0, 0]);
        let mut raw = [0; 2 * 2];
        let mut low = surface(&mut raw, 2, 1, PixelFormat::Rgb332);
        low.blend(0, 0, 0xF800, 127);
        low.blend(1, 0, 0xF800, 128);
        assert_eq!(low.raw, [0, 0, 0xE0, 255], "RGB332 has no shades");
    }

    #[test]
    fn rounds_are_symmetric_and_a_big_radius_makes_a_disc() {
        let mut raw = [0; 30 * 30 * 3];
        let mut s = surface(&mut raw, 30, 30, PixelFormat::Rgb565);
        assert_eq!(s.round(Rect::new(2, 3, 21, 21), 200, 0xFFFF, 255), Some(Rect::new(2, 3, 21, 21)));
        let alpha = |x: i32, y: i32| s.raw[((y * 30 + x) * 3 + 2) as usize];
        assert_eq!([alpha(2, 3), alpha(12, 3), alpha(12, 13), alpha(1, 13)], [0, 255, 255, 0]);
        for (x, y) in (0..21).flat_map(|y| (0..21).map(move |x| (x, y))) {
            assert_eq!(alpha(2 + x, 3 + y), alpha(2 + y, 3 + x));
            assert_eq!(alpha(2 + x, 3 + y), alpha(22 - x, 3 + y));
        }
        assert_eq!((corner(6, 0, 0), corner(6, 5, 5), corner(6, 6, 0), corner(0, 0, 0)), (0, 255, 255, 255));
    }

    #[test]
    fn icons_have_every_size_and_their_own_colours() {
        for (number, &icon) in Icon::ALL.iter().enumerate() {
            assert_eq!(Icon::from_wire(number as u8), Some(icon));
            for size in ICON_SIZES {
                for (part, (_, mask)) in icon.parts(size).unwrap().enumerate() {
                    assert_eq!(mask.len(), size * size / 2);
                    assert!(mask.iter().any(|&m| m != 0), "{icon:?} part {part} is blank at {size}");
                }
            }
        }
        assert_eq!(Icon::from_wire(Icon::ALL.len() as u8), None);
        let mut raw = [0; 32 * 32 * 3];
        let mut s = surface(&mut raw, 32, 32, PixelFormat::Rgb565);
        assert_eq!(s.icon(0, 0, Icon::Folder, 17, 0), None);
        assert_eq!(s.icon(-8, 20, Icon::Folder, 24, 0), Some(Rect::new(0, 20, 16, 12)));
    }

    #[test]
    fn commands_and_their_wire_form_give_the_same_pixels() {
        let ops = vec![
            Op::Fill { x: 0, y: 0, w: 64, h: 34, color: 0xFFFF, alpha: 255 },
            Op::Text { x: 2, y: 0, color: 0x1234, style: BOLD, text: "ls -la 中文 ┌─┐".into() },
            Op::Round { x: 1, y: 1, w: 40, h: 15, radius: 4, color: 0x07E0, alpha: 90 },
            Op::Icon { x: 44, y: 0, icon: Icon::Notepad as u8, size: 16, color: 0 },
            Op::Copy { x: 0, y: 0, w: 64, h: 17, dx: 0, dy: 17 },
        ];
        let format = PixelFormat::Rgb565;
        let draw = rdproto::draw::Draw { window: 1, epoch: 1, more: false, ops };
        let decoded = rdproto::draw::Draw::decode(&draw.encode(format).unwrap(), format).unwrap();
        let (mut a, mut b) = (vec![7u8; 64 * 34 * 3], vec![7u8; 64 * 34 * 3]);
        for (ops, raw) in [(&draw.ops, &mut a), (&decoded.ops, &mut b)] {
            let mut s = surface(raw, 64, 34, format);
            for op in ops {
                s.apply(op);
            }
        }
        assert_eq!(a, b);
        assert_eq!(a[..64 * 17 * 3], a[64 * 17 * 3..]);
        let mut raw = vec![0; 64 * 34 * 3];
        assert_eq!(surface(&mut raw, 64, 34, format).apply(&Op::Icon { x: 0, y: 0, icon: 255, size: 16, color: 0 }), None);
    }
}
