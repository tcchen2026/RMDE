// SPDX-License-Identifier: Apache-2.0
//! Composes the desktop from the windows' pixels: the wallpaper, then
//! bottom to top each window's shadow, frosted backdrop, pixels and round
//! corners. Everything here is the viewer's own drawing. It costs the link
//! nothing and leaves the canonical pixels alone.
//!
//! Integers only, and anchored to the desktop's grid, so painting a part
//! gives the pixels that painting everything would.
use rdproto::scene::{Glass, RADIUS};
use std::sync::OnceLock;

/// (left, top, right, bottom), exclusive.
pub(super) type Bounds = (i32, i32, i32, i32);

/// A floating window's shape: the outline of the window with its frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Chrome {
    pub outline: Bounds,
    /// The active window's shadow is deeper.
    pub active: bool,
    /// The lowest entry of the shape draws the shadow, under them all.
    pub base: bool,
}

pub(super) trait Layer {
    fn bounds(&self) -> Bounds;
    fn alpha(&self) -> bool;
    fn glass(&self) -> Glass;
    fn chrome(&self) -> Option<Chrome>;
    /// Premultiplied BGRA rows, as wide as the bounds.
    fn pixels(&self) -> &[u8];
    /// What replaces some of the pixels for now: a video.
    fn overlay(&self, _out: &mut Target, _area: Bounds) {}

    /// The desktop this layer may change.
    fn footprint(&self) -> Bounds {
        let bounds = self.bounds();
        match self.chrome() {
            Some(chrome) if chrome.base => {
                let (l, t, r, b) = chrome.outline;
                let (left, top, right, bottom) = SHADOW_REACH;
                union(bounds, (l - left, t - top, r + right, b + bottom))
            }
            _ => bounds,
        }
    }
}

/// Where pixels go: rows `stride` bytes apart, the first at (x, y).
pub(super) struct Target<'a> {
    pub out: &'a mut [u8],
    pub x: i32,
    pub y: i32,
    pub stride: usize,
}

impl Target<'_> {
    pub fn at(&self, x: i32, y: i32) -> usize {
        (y - self.y) as usize * self.stride + (x - self.x) as usize * 4
    }
}

pub(super) fn intersect(a: Bounds, b: Bounds) -> Option<Bounds> {
    let r = (a.0.max(b.0), a.1.max(b.1), a.2.min(b.2), a.3.min(b.3));
    (r.0 < r.2 && r.1 < r.3).then_some(r)
}

pub(super) fn union(a: Bounds, b: Bounds) -> Bounds {
    (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3))
}

fn contains(a: Bounds, b: Bounds) -> bool {
    a.0 <= b.0 && a.1 <= b.1 && a.2 >= b.2 && a.3 >= b.3
}

/// A pixel of `old` with `new` over it at `cover` of 255.
fn mix(old: u8, new: u8, cover: u32) -> u8 {
    ((u32::from(old) * (255 - cover) + u32::from(new) * cover + 127) / 255) as u8
}

/// Colours known on a coarse grid of squares, and smooth between their
/// centres. Values are in 1/16 of a level, dithered to whole ones, so a
/// slow gradient shows no bands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Field {
    /// log2 of the squares' side.
    shift: u32,
    /// The first column and row, in squares from the desktop's corner.
    left: i32,
    top: i32,
    columns: i32,
    cells: Vec<[i32; 3]>,
}

const DITHER: [[i32; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

impl Field {
    fn rows(&self) -> i32 {
        self.cells.len() as i32 / self.columns
    }

    /// Writes opaque BGRA over `area`.
    fn paint(&self, target: &mut Target, area: Bounds) {
        let (left, top, right, bottom) = area;
        let unit = 2 << self.shift;
        // A pixel's centre between two squares' centres, in half pixels.
        let split = |v: i32, first: i32, count: i32| {
            let u = 2 * v + 1 - (1 << self.shift);
            let i = u.div_euclid(unit) - first;
            (i.clamp(0, count - 1), (i + 1).clamp(0, count - 1), u.rem_euclid(unit))
        };
        let scale = 2 * (self.shift + 1);
        let across: Vec<_> = (left..right).map(|x| split(x, self.left, self.columns)).collect();
        let mut line = vec![[0i32; 3]; self.columns as usize];
        for y in top..bottom {
            let (above, below, part) = split(y, self.top, self.rows());
            let row = |i: i32| &self.cells[(i * self.columns) as usize..][..self.columns as usize];
            for ((out, a), b) in line.iter_mut().zip(row(above)).zip(row(below)) {
                for c in 0..3 {
                    out[c] = a[c] * (unit - part) + b[c] * part;
                }
            }
            let at = target.at(left, y);
            let out = &mut target.out[at..at + (right - left) as usize * 4];
            for ((pixel, &(a, b, part)), x) in out.chunks_exact_mut(4).zip(&across).zip(left..) {
                let (a, b) = (line[a as usize], line[b as usize]);
                let dither = (2 * DITHER[(y & 3) as usize][(x & 3) as usize] + 1) << (scale - 1);
                for c in 0..3 {
                    let value = a[c] * (unit - part) + b[c] * part;
                    pixel[c] = ((value + dither) >> (scale + 4)).clamp(0, 255) as u8;
                }
                pixel[3] = 255;
            }
        }
    }
}

/// The desktop behind every window: a night sky, deep blue with a violet
/// and a teal glow. Defined by where a point lies across the canvas, so it
/// looks alike at every size.
pub(super) fn wallpaper(width: i32, height: i32) -> Field {
    const SHIFT: u32 = 5;
    // Centre and radius in 1/1024 of the canvas, strength of 256, colour.
    const GLOWS: [(i64, i64, i64, i64, [i64; 3]); 4] = [
        (870, 60, 760, 190, [178, 74, 96]),
        (140, 980, 800, 200, [140, 122, 18]),
        (560, 560, 620, 120, [150, 84, 36]),
        (1010, 1010, 480, 120, [120, 52, 80]),
    ];
    let count = |size: i32| (size + (1 << SHIFT) - 1) >> SHIFT;
    let (columns, rows) = (count(width), count(height));
    let mut cells = Vec::with_capacity((columns * rows) as usize);
    for row in 0..rows {
        for column in 0..columns {
            let place = |i: i32, size: i32| (i64::from(2 * i + 1) << (SHIFT - 1)) * 1024 / i64::from(size.max(1));
            let (u, v) = (place(column, width), place(row, height));
            // From near black at the top to a deep blue at the bottom.
            let mut color = [44 + 34 * v / 1024, 24 + 16 * v / 1024, 14 + 4 * v / 1024].map(|c| c * 16);
            for (x, y, radius, strength, glow) in GLOWS {
                let near = 65536 - ((u - x) * (u - x) + (v - y) * (v - y)) * 65536 / (radius * radius);
                if near <= 0 {
                    continue;
                }
                let weight = (near * near >> 16) * strength >> 8;
                for (c, glow) in color.iter_mut().zip(glow) {
                    *c += (glow * 16 - *c) * weight >> 16;
                }
            }
            cells.push(color.map(|c| c as i32));
        }
    }
    Field { shift: SHIFT, left: 0, top: 0, columns, cells }
}

/// The frosted backdrop: its pixels' averages on 8 px squares, two passes
/// of a seven-square box each way, then a tint. Interpolation smooths it.
const FROST: u32 = 3;
const SPREAD: i32 = 3;
/// How far from a pixel the backdrop still changes it, whole squares in.
pub(super) const REACH: i32 = 64;

fn blur(cells: &mut [[i32; 3]], start: usize, step: usize, count: usize, line: &mut Vec<[i32; 3]>) {
    line.clear();
    line.extend((0..count).map(|i| cells[start + i * step]));
    let mut sum = [0; 3];
    for value in line.iter().take(SPREAD as usize) {
        for c in 0..3 {
            sum[c] += value[c];
        }
    }
    let spread = SPREAD as usize;
    for i in 0..count {
        if let Some(next) = line.get(i + spread) {
            for c in 0..3 {
                sum[c] += next[c];
            }
        }
        if i > spread {
            for c in 0..3 {
                sum[c] -= line[i - spread - 1][c];
            }
        }
        let n = ((i + spread + 1).min(count) - i.saturating_sub(spread)) as i32;
        cells[start + i * step] = sum.map(|v| (v + n / 2) / n);
    }
}

/// Livelier colour and an even brightness, so text stays readable over
/// whatever is behind. Bright backdrops weigh less on a dark surface, and
/// dark ones less on a light surface.
fn tint(cell: [i32; 3], glass: Glass) -> [i32; 3] {
    let luma = (cell[0] * 19 + cell[1] * 183 + cell[2] * 54) >> 8;
    let (surface, weight) = match glass {
        Glass::Dark => ([36, 28, 22], 100 - (luma * 52 >> 12)),
        _ => ([251, 247, 243], 40 + (luma * 32 >> 12)),
    };
    let mut out = [0; 3];
    for c in 0..3 {
        let vivid = luma + ((cell[c] - luma) * 7 >> 2);
        out[c] = surface[c] * 16 + ((vivid - surface[c] * 16) * weight >> 8);
    }
    out
}

/// Frosts `area`, which holds what lies below the window.
fn frost(target: &mut Target, area: Bounds, glass: Glass) {
    let (left, top, right, bottom) = area;
    let (first, last) = (left >> FROST, (right - 1) >> FROST);
    let (above, below) = (top >> FROST, (bottom - 1) >> FROST);
    let (columns, rows) = ((last - first + 1) as usize, (below - above + 1) as usize);
    let mut cells = vec![[0i32; 3]; columns * rows];
    for y in top..bottom {
        let row = &mut cells[((y >> FROST) - above) as usize * columns..][..columns];
        let at = target.at(left, y);
        for (pixel, x) in target.out[at..at + (right - left) as usize * 4].chunks_exact(4).zip(left..) {
            let sum = &mut row[((x >> FROST) - first) as usize];
            for c in 0..3 {
                sum[c] += i32::from(pixel[c]);
            }
        }
    }
    let inside = |i: i32, start: i32, end: i32| ((i + 1) << FROST).min(end) - (i << FROST).max(start);
    for row in 0..rows {
        let high = inside(above + row as i32, top, bottom);
        for column in 0..columns {
            let n = high * inside(first + column as i32, left, right);
            cells[row * columns + column] = cells[row * columns + column].map(|v| (v * 16 + n / 2) / n);
        }
    }
    let mut line = Vec::with_capacity(columns.max(rows));
    for _ in 0..2 {
        for row in 0..rows {
            blur(&mut cells, row * columns, 1, columns, &mut line);
        }
        for column in 0..columns {
            blur(&mut cells, column, columns, rows, &mut line);
        }
    }
    for cell in &mut cells {
        *cell = tint(*cell, glass);
    }
    Field { shift: FROST, left: first, top: above, columns: columns as i32, cells }.paint(target, area);
}

/// The shadow's two layers: how far each reaches, how far it falls, and its
/// strength of 256. First the active window's.
const SHADOWS: [[(i32, i32, i32); 2]; 2] = [[(8, 2, 44), (32, 14, 100)], [(8, 2, 40), (18, 6, 56)]];
/// The furthest a shadow goes: left, top, right, bottom.
const SHADOW_REACH: Bounds = (32, 18, 32, 46);
/// The hairline around a window, and its strength: a mid grey shows on
/// light and on dark.
const HAIRLINE: ([u8; 3], u32) = ([150, 136, 128], 112);

/// How far a pixel `distance` past an edge is across it, from 0 to 256:
/// softly over `reach` either side.
fn across(distance: i32, reach: i32) -> i32 {
    // In half pixels.
    let (t, whole) = (i64::from((2 * (distance + reach) + 1).clamp(0, 4 * reach)), 4 * i64::from(reach));
    ((3 * whole - 2 * t) * t * t * 256 / (whole * whole * whole)) as i32
}

/// Coverage of the corner pixels of a disc of `RADIUS`, and of the next
/// larger one for the hairline outside it.
fn corners() -> &'static [Vec<u8>; 2] {
    static CORNERS: OnceLock<[Vec<u8>; 2]> = OnceLock::new();
    CORNERS.get_or_init(|| {
        [RADIUS, RADIUS + 1].map(|radius| {
            (0..radius * radius).map(|i| rddraw::corner(radius, i % radius, i / radius)).collect()
        })
    })
}

/// How much of the pixel the rounded `outline`, grown by `grow` (0 or 1)
/// pixels, covers.
fn cover(outline: Bounds, grow: i32, x: i32, y: i32) -> u32 {
    let (l, t, r, b) = outline;
    let dx = (x - l + grow).min(r - 1 + grow - x);
    let dy = (y - t + grow).min(b - 1 + grow - y);
    let radius = RADIUS + grow;
    if dx < 0 || dy < 0 {
        0
    } else if dx >= radius || dy >= radius {
        255
    } else {
        corners()[grow as usize][(dy * radius + dx) as usize].into()
    }
}

/// The shadow and the hairline around a window, on what lies below it.
fn surround(target: &mut Target, area: Bounds, chrome: Chrome) {
    let (l, t, r, b) = chrome.outline;
    let (left, top, right, bottom) = SHADOW_REACH;
    let Some((x0, y0, x1, y1)) = intersect(area, (l - left, t - top, r + right, b + bottom)) else {
        return;
    };
    let layers = SHADOWS[usize::from(!chrome.active)];
    // A blurred rectangle is the product of its two profiles.
    let profile = |range: std::ops::Range<i32>, a: i32, b: i32, down: bool| -> Vec<[i32; 2]> {
        range.map(|v| layers.map(|(reach, fall, _)| {
            let v = if down { v - fall } else { v };
            across(v - a, reach) - across(v - b, reach)
        })).collect()
    };
    let (columns, rows) = (profile(x0..x1, l, r, false), profile(y0..y1, t, b, true));
    for (y, row) in (y0..y1).zip(&rows) {
        let mut x = x0;
        while x < x1 {
            // Skip what the window will cover.
            if (t + RADIUS..b - RADIUS).contains(&y) && x >= l && x < r {
                x = r;
                continue;
            }
            if (t..b).contains(&y) && x >= l + RADIUS && x < r - RADIUS {
                x = r - RADIUS;
                continue;
            }
            let column = columns[(x - x0) as usize];
            let mut clear = 256;
            for (i, (_, _, strength)) in layers.iter().enumerate() {
                clear -= clear * (column[i] * row[i] * strength >> 16) >> 8;
            }
            let at = target.at(x, y);
            let pixel = &mut target.out[at..at + 3];
            for value in pixel.iter_mut() {
                *value = ((i32::from(*value) * clear + 128) >> 8) as u8;
            }
            let line = cover(chrome.outline, 1, x, y) - cover(chrome.outline, 0, x, y);
            if line > 0 {
                for (value, ink) in pixel.iter_mut().zip(HAIRLINE.0) {
                    *value = mix(*value, ink, line * HAIRLINE.1 / 255);
                }
            }
            x += 1;
        }
    }
}

/// The parts of `area` in a corner of `outline`.
fn corner_areas(outline: Bounds, area: Bounds) -> impl Iterator<Item = Bounds> {
    let (l, t, r, b) = outline;
    [(l, t), (r - RADIUS, t), (l, b - RADIUS), (r - RADIUS, b - RADIUS)].into_iter()
        .filter_map(move |(x, y)| intersect(area, (x, y, x + RADIUS, y + RADIUS)))
}

/// The area whose backdrop, or whose frosted surfaces, `area` reaches
/// through `layers`: from the top down for what painting `area` reads, from
/// the bottom up for what a change in it alters.
pub(super) fn reach<'a, L: Layer + 'a>(mut area: Bounds, layers: impl Iterator<Item = &'a L>) -> Bounds {
    for layer in layers.filter(|l| l.glass() != Glass::None) {
        let bounds = layer.bounds();
        if let Some((l, t, r, b)) = intersect(area, bounds) {
            let around = intersect(bounds, (l - REACH, t - REACH, r + REACH, b + REACH));
            area = union(area, around.unwrap_or(area));
        }
    }
    area
}

/// Whether `layer` hides everything below it in `area`.
fn hides(layer: &impl Layer, area: Bounds) -> bool {
    !layer.alpha() && contains(layer.bounds(), area)
        && layer.chrome().is_none_or(|c| corner_areas(c.outline, area).next().is_none())
}

/// Composes `area` of the desktop from `layers`, bottom to top.
pub(super) fn paint<L: Layer>(layers: &[&L], wallpaper: &Field, target: &mut Target, area: Bounds) {
    let start = layers.iter().rposition(|&layer| hides(layer, area));
    if start.is_none() {
        wallpaper.paint(target, area);
    }
    let mut corners: Vec<(usize, [u8; 3], u32)> = Vec::new();
    for &layer in &layers[start.unwrap_or(0)..] {
        let chrome = layer.chrome();
        if let Some(chrome) = chrome.filter(|c| c.base) {
            surround(target, area, chrome);
        }
        let bounds = layer.bounds();
        let Some(visible) = intersect(area, bounds) else {
            continue;
        };
        // What shows outside the round corners once the window is drawn.
        corners.clear();
        if let Some(chrome) = chrome {
            for (l, t, r, b) in corner_areas(chrome.outline, visible) {
                for (x, y) in (t..b).flat_map(|y| (l..r).map(move |x| (x, y))) {
                    let cover = cover(chrome.outline, 0, x, y);
                    if cover < 255 {
                        let at = target.at(x, y);
                        corners.push((at, target.out[at..at + 3].try_into().unwrap(), cover));
                    }
                }
            }
        }
        if layer.glass() != Glass::None {
            frost(target, visible, layer.glass());
        }
        let width = (bounds.2 - bounds.0) as usize;
        let (l, t, r, b) = visible;
        for y in t..b {
            let source = ((y - bounds.1) as usize * width + (l - bounds.0) as usize) * 4;
            let source = &layer.pixels()[source..source + (r - l) as usize * 4];
            let at = target.at(l, y);
            let out = &mut target.out[at..at + source.len()];
            if layer.alpha() {
                for (out, source) in out.chunks_exact_mut(4).zip(source.chunks_exact(4)) {
                    blend(out, source);
                }
            } else {
                out.copy_from_slice(source);
            }
        }
        layer.overlay(target, visible);
        for &(at, below, cover) in &corners {
            for (out, below) in target.out[at..at + 3].iter_mut().zip(below) {
                *out = mix(below, *out, cover);
            }
        }
    }
}

/// Premultiplied source over an opaque pixel.
pub(super) fn blend(dest: &mut [u8], source: &[u8]) {
    let alpha = u32::from(source[3]);
    if alpha == 255 {
        dest.copy_from_slice(source);
    } else if alpha != 0 {
        for channel in 0..3 {
            let v = u32::from(dest[channel]) * (255 - alpha) + 128;
            dest[channel] = (u32::from(source[channel]) + ((v + (v >> 8)) >> 8)).min(255) as u8;
        }
    }
}
