// SPDX-License-Identifier: Apache-2.0
//! A sparse rectangle of complete replacement cells. Vertical masks
//! share repeated shapes across cell boundaries, including shaded text.
use crate::wire::{u16_at, u32_at, Result};

pub mod pattern;

pub const TAG: u8 = 8;
pub const WIDTH: usize = 1024;
pub const HEIGHT: usize = 512;
const MAX_BYTES: usize = 128 * 1024;
const TILE_HEADER: usize = 17;
const COLORS: usize = 128;

fn valid(width: usize, height: usize, step: usize) -> bool {
    (1..=WIDTH).contains(&width) && (1..=HEIGHT).contains(&height) && (1..=3).contains(&step)
}

pub struct Patch {
    width: usize,
    height: usize,
    step: usize,
    colors: Vec<[u8; 3]>,
    recent: [u8; 512],
    counts: [usize; COLORS],
    selected: Vec<u8>,
    indices: Vec<u8>,
}

impl Patch {
    pub fn new(width: usize, height: usize, step: usize) -> Self {
        assert!(valid(width, height, step));
        Self {
            width,
            height,
            step,
            colors: Vec::with_capacity(4),
            recent: [u8::MAX; 512],
            counts: [0; COLORS],
            selected: vec![0; (width.div_ceil(64) * height.div_ceil(32)).div_ceil(8)],
            indices: vec![u8::MAX; width * height],
        }
    }

    /// Skip a cell with extra colours. It can still use the ordinary codec.
    pub fn add(&mut self, x: usize, y: usize, raw: &[u8]) -> bool {
        if x >= self.width || y >= self.height || !x.is_multiple_of(64) || !y.is_multiple_of(32) {
            return false;
        }
        let cell = y / 32 * self.width.div_ceil(64) + x / 64;
        let bit = 1 << (cell % 8);
        let w = (self.width - x).min(64);
        let h = (self.height - y).min(32);
        if raw.len() != w * h * self.step || self.selected[cell / 8] & bit != 0 {
            return false;
        }
        let mut indices = [0; 2048];
        let mut counts = [0; COLORS];
        let before = self.colors.len();
        let ok = match self.step {
            1 => self.index::<1>(raw, &mut indices, &mut counts),
            2 => self.index::<2>(raw, &mut indices, &mut counts),
            3 => self.index::<3>(raw, &mut indices, &mut counts),
            _ => unreachable!(),
        };
        if !ok {
            self.colors.truncate(before);
            return false;
        }
        for (i, count) in counts.into_iter().enumerate() {
            self.counts[i] += count;
        }
        for row in 0..h {
            let start = (y + row) * self.width + x;
            self.indices[start..start + w].copy_from_slice(&indices[row * w..row * w + w]);
        }
        self.selected[cell / 8] |= bit;
        true
    }

    fn index<const N: usize>(
        &mut self,
        raw: &[u8],
        indices: &mut [u8],
        counts: &mut [usize; COLORS],
    ) -> bool {
        let mut previous = 0;
        for (pixel, idx) in raw.as_chunks::<N>().0.iter().zip(indices) {
            if self.colors.is_empty() || self.colors[previous][..N] != pixel[..] {
                let slot = pixel.iter().fold(0usize, |hash, &c| hash * 31 + c as usize)
                    % self.recent.len();
                let cached = self.recent[slot] as usize;
                previous = if cached == usize::from(u8::MAX) {
                    self.colors.len()
                } else if self.colors.get(cached).is_some_and(|p| p[..N] == pixel[..]) {
                    cached
                } else {
                    self.colors
                        .iter()
                        .position(|p| p[..N] == pixel[..])
                        .unwrap_or(self.colors.len())
                };
                self.recent[slot] = previous as u8;
                if previous == self.colors.len() {
                    if previous == COLORS {
                        return false;
                    }
                    let mut color = [0; 3];
                    color[..N].copy_from_slice(pixel);
                    self.colors.push(color);
                }
            }
            *idx = previous as u8;
            counts[previous] += 1;
        }
        true
    }

    pub fn indexed(&self) -> bool {
        self.colors.len() > 4
    }

    /// Leave space for the mask and palette in a small network burst.
    pub fn full(&self) -> bool {
        let counts = &self.counts[..self.colors.len()];
        self.indexed() && counts.iter().sum::<usize>() - counts.iter().max().unwrap() >= 6144
    }

    fn header(&self) -> Option<(usize, Vec<u8>)> {
        let background = (0..self.colors.len()).max_by_key(|&i| self.counts[i])?;
        let layers = (0..self.colors.len()).filter(|&i| i != background);
        let mut data = vec![self.colors.len() as u8];
        for i in std::iter::once(background).chain(layers) {
            data.extend_from_slice(&self.colors[i][..self.step]);
        }
        data.extend_from_slice(&self.selected);
        Some((background, data))
    }

    pub fn encode(&self) -> Option<Vec<u8>> {
        let (background, mut data) = self.header()?;
        if self.indexed() {
            self.mask(background as u8, true, &mut data);
        } else {
            for i in (0..self.colors.len()).filter(|&i| i != background) {
                self.mask(i as u8, false, &mut data);
            }
        }
        if data.len() > MAX_BYTES {
            return None;
        }
        pack(&data)
    }

    /// Align columns to the first ink row so repeated shapes at different
    /// baselines produce equal bytes in the LZ4 dictionary.
    fn mask(&self, color: u8, indexed: bool, out: &mut Vec<u8>) {
        let marked = |p| {
            if indexed {
                p != u8::MAX && p != color
            } else {
                p == color
            }
        };
        let count_at = out.len();
        out.extend_from_slice(&[0; 2]);
        let mut count = 0u16;
        let mut y = 0;
        while y < self.height {
            let mut columns = [0u16; WIDTH];
            let (mut left, mut right, mut height) = (self.width, 0, 0);
            for row in y..(y + 16).min(self.height) {
                let start = row * self.width;
                let pixels = &self.indices[start..start + self.width];
                let Some(first) = pixels.iter().position(|&p| marked(p)) else {
                    break;
                };
                let last = pixels.iter().rposition(|&p| marked(p)).unwrap();
                left = left.min(first);
                right = right.max(last + 1);
                for x in first..=last {
                    columns[x] |= u16::from(marked(pixels[x])) << height;
                }
                height += 1;
            }
            if height == 0 {
                y += 1;
                continue;
            }
            count += 1;
            for v in [left, y, right - left] {
                out.extend_from_slice(&(v as u16).to_be_bytes());
            }
            out.push(height as u8);
            for column in &columns[left..right] {
                out.push(*column as u8);
                if height > 8 {
                    out.push((column >> 8) as u8);
                }
            }
            if indexed {
                // The background moved to palette slot zero.
                for (x, &column) in columns.iter().enumerate().take(right).skip(left) {
                    let mut bits = column;
                    while bits != 0 {
                        let row = y + bits.trailing_zeros() as usize;
                        let value = self.indices[row * self.width + x];
                        out.push(value + u8::from(value < color));
                        bits &= bits - 1;
                    }
                }
            }
            y += height;
        }
        out[count_at..count_at + 2].copy_from_slice(&count.to_be_bytes());
    }
}

fn pack(data: &[u8]) -> Option<Vec<u8>> {
    let mut encoded = (data.len() as u32).to_be_bytes().to_vec();
    encoded.extend(lz4_flex::block::compress(data));
    // Incompressible masks can grow on the wire even at a legal decoded size.
    (TILE_HEADER + encoded.len() <= crate::wire::MAX_PAYLOAD).then_some(encoded)
}

#[derive(Debug, PartialEq, Eq)]
pub struct Cell {
    pub x: usize,
    pub y: usize,
    pub raw: Vec<u8>,
}

/// Validate the complete patch before exposing any replacements to the model.
pub fn decode(encoded: &[u8], width: usize, height: usize, step: usize) -> Result<Vec<Cell>> {
    decode_inner(encoded, width, height, step, None)
}

/// All borrowed shapes come from the same pre-patch window.
pub fn decode_patterns(
    encoded: &[u8],
    width: usize,
    height: usize,
    step: usize,
    source: &mut pattern::Source<'_>,
) -> Result<Vec<Cell>> {
    decode_inner(encoded, width, height, step, Some(source))
}

fn decode_inner(
    encoded: &[u8],
    width: usize,
    height: usize,
    step: usize,
    source: Option<&mut pattern::Source<'_>>,
) -> Result<Vec<Cell>> {
    if !valid(width, height, step) || encoded.len() < 5 {
        return Err("invalid patch dimensions".into());
    }
    let size = u32_at(encoded, 0) as usize;
    if !(1..=MAX_BYTES).contains(&size) {
        return Err("invalid patch length".into());
    }
    let mut data = vec![0; size];
    if lz4_flex::block::decompress_into(&encoded[4..], &mut data).ok() != Some(size) {
        return Err("invalid patch LZ4 block".into());
    }
    let count = data[0] as usize;
    let cols = width.div_ceil(64);
    let cells = cols * height.div_ceil(32);
    let header = 1 + count * step + cells.div_ceil(8);
    if !(1..=COLORS).contains(&count) || data.len() < header {
        return Err("invalid patch palette".into());
    }
    let colors = &data[1..1 + count * step];
    let selected = &data[1 + count * step..header];
    if !cells.is_multiple_of(8) && selected.last().unwrap() >> (cells % 8) != 0 {
        return Err("invalid patch bitmap".into());
    }
    let body = &data[header..];
    let indices = match source {
        Some(source) => pattern::replay(body, colors, width, height, step, source)?,
        None => masks(body, width, height, count)?,
    };
    let mut output = Vec::new();
    for cell in 0..cells {
        if selected[cell / 8] & (1 << (cell % 8)) == 0 {
            continue;
        }
        let x = (cell % cols) * 64;
        let y = (cell / cols) * 32;
        let w = (width - x).min(64);
        let h = (height - y).min(32);
        let mut raw = Vec::with_capacity(w * h * step);
        for row in y..y + h {
            for &index in &indices[row * width + x..row * width + x + w] {
                let start = index as usize * step;
                raw.extend_from_slice(&colors[start..start + step]);
            }
        }
        output.push(Cell { x, y, raw });
    }
    if output.is_empty() {
        return Err("empty patch".into());
    }
    Ok(output)
}

fn masks(mut input: &[u8], width: usize, height: usize, count: usize) -> Result<Vec<u8>> {
    let mut indices = vec![0u8; width * height];
    let indexed = count > 4;
    let layers = if indexed { 1 } else { count - 1 };
    for color in 1..=layers {
        if input.len() < 2 {
            return Err("missing patch mask".into());
        }
        let bands = u16_at(input, 0);
        input = &input[2..];
        let mut bottom = 0;
        for _ in 0..bands {
            if input.len() < 7 {
                return Err("short patch band".into());
            }
            let x = u16_at(input, 0) as usize;
            let y = u16_at(input, 2) as usize;
            let w = u16_at(input, 4) as usize;
            let h = input[6] as usize;
            let bytes = h.div_ceil(8);
            input = &input[7..];
            if w == 0
                || x + w > width
                || y < bottom
                || !(1..=16).contains(&h)
                || y + h > height
                || input.len() < bytes * w
            {
                return Err("invalid patch band".into());
            }
            bottom = y + h;
            let (columns, rest) = input.split_at(w * bytes);
            input = rest;
            for dx in 0..w {
                let column = &columns[dx * bytes..(dx + 1) * bytes];
                let mut bits = u16::from_le_bytes([column[0], column.get(1).copied().unwrap_or(0)]);
                if (bits as u32) >> h != 0 {
                    return Err("invalid patch padding".into());
                }
                while bits != 0 {
                    let row = y + bits.trailing_zeros() as usize;
                    indices[row * width + x + dx] = if indexed {
                        let (&index, rest) = input.split_first().ok_or("missing patch colour")?;
                        if index == 0 || index as usize >= count {
                            return Err("invalid patch colour".into());
                        }
                        input = rest;
                        index
                    } else {
                        color as u8
                    };
                    bits &= bits - 1;
                }
            }
        }
    }
    if !input.is_empty() {
        return Err("trailing patch data".into());
    }
    Ok(indices)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_bands_cover_shaded_edges_and_reordered_backgrounds() {
        for step in 1..=3 {
            for count in [5, 17, 70, 128] {
                let mut patch = Patch::new(135, 49, step);
                let mut expected = Vec::new();
                for (x, y) in [(0, 0), (128, 0), (0, 32), (64, 32)] {
                    let mut raw = Vec::new();
                    for row in y..(y + 32).min(49) {
                        for col in x..(x + 64).min(135) {
                            let index = if row % 18 == 17 || col % 6 > 1 {
                                count - 1
                            } else {
                                (row * 137 + col) % count
                            };
                            let v = index as u8;
                            // Different RGB565 pixels can share the lookup slot.
                            let value = if step == 1 {
                                [v, 0, 0]
                            } else {
                                [v, v.wrapping_mul(225), 31]
                            };
                            raw.extend_from_slice(&value[..step]);
                        }
                    }
                    assert!(patch.add(x, y, &raw));
                    expected.push(Cell { x, y, raw });
                }
                assert!(patch.indexed());
                let bytes = patch.encode().unwrap();
                assert_eq!(decode(&bytes, 135, 49, step).unwrap(), expected);
            }
        }
    }

    #[test]
    fn indexed_mask_needs_one_valid_nonbackground_index_per_set_bit() {
        let mut data = vec![5, 4, 7, 8, 9, 11, 1, 0, 1, 0, 0, 0, 0, 0, 1, 1, 1];
        let read = |data: &[u8]| decode(&pack(data).unwrap(), 1, 1, 1);
        assert!(read(&data).is_err());
        data.push(4);
        assert_eq!(read(&data).unwrap()[0].raw, [11]);
        for invalid in [0, 5, 255] {
            *data.last_mut().unwrap() = invalid;
            assert!(read(&data).is_err());
        }
    }

    #[test]
    fn an_incompressible_body_must_also_fit_the_wire_header() {
        let mut state = 237u32;
        let noise: Vec<u8> = (0..MAX_BYTES)
            .map(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 24) as u8
            })
            .collect();
        assert!(pack(&noise).is_none());
        assert!(pack(&noise[..8192]).is_some());
    }

    #[test]
    fn repeated_shapes_cross_cell_boundaries_without_a_font_or_fixed_baseline() {
        let (width, height) = (733, 371);
        for step in 1..=3 {
            let mut patch = Patch::new(width, height, step);
            let mut expected = Vec::new();
            let mut separate = 0;
            for y in (0..height).step_by(32) {
                for x in (0..width).step_by(64) {
                    if (x / 64 + y / 32) % 11 == 0 {
                        continue;
                    }
                    let mut raw = Vec::new();
                    for row in y..(y + 32).min(height) {
                        for col in x..(x + 64).min(width) {
                            let (dx, dy) = (col % 9, row % 19);
                            let shape = (col / 9 * 13 + row / 19 * 7) % 23;
                            let ink = dx < 7 && dy < 14 && (dx + dy * shape) % 5 < 2;
                            let value = if ink { 1 + (row / 19 % 3) as u8 } else { 0 };
                            raw.extend_from_slice(&[value * 40, 4, 255 - value][..step]);
                        }
                    }
                    separate += 33 + crate::tile::encode(&raw, None, step).unwrap().1.len();
                    assert!(patch.add(x, y, &raw));
                    expected.push(Cell { x, y, raw });
                }
            }
            let encoded = patch.encode().unwrap();
            let grouped = 33 + encoded.len();
            assert!(
                grouped * 2 < separate,
                "grouped {grouped}, separate {separate}"
            );
            assert_eq!(decode(&encoded, width, height, step).unwrap(), expected);
        }
    }

    #[test]
    fn sparse_edges_and_vertical_masks_are_exact_for_all_pixel_widths() {
        for step in 1..=3 {
            let mut patch = Patch::new(151, 66, step);
            let mut expected = Vec::new();
            for (x, y) in [(0, 0), (128, 0), (0, 32), (64, 32), (128, 64)] {
                let pixels = 64.min(151 - x) * 32.min(66 - y);
                let mut raw = Vec::new();
                for p in 0..pixels {
                    let index = if p % 11 == 0 {
                        3
                    } else {
                        (p * 17 + p / 17) % 3
                    };
                    raw.extend_from_slice(&[index as u8, 255, (index * 51) as u8][..step]);
                }
                assert!(patch.add(x, y, &raw));
                assert!(!patch.add(x, y, &raw));
                expected.push(Cell { x, y, raw });
            }
            assert!(!patch.add(0, 64, &vec![55; 129 * step]));
            let bytes = patch.encode().unwrap();
            assert_eq!(decode(&bytes, 151, 66, step).unwrap(), expected);
            assert!(decode(&bytes[..bytes.len() - 1], 151, 66, step).is_err());
        }
    }

    #[test]
    fn rejects_invalid_lengths_masks_and_padding() {
        let good = [2, 5, 7, 1, 0, 1, 0, 0, 0, 0, 0, 1, 1, 1];
        let read = |data: &[u8]| {
            let mut encoded = (data.len() as u32).to_be_bytes().to_vec();
            encoded.extend(lz4_flex::block::compress(data));
            decode(&encoded, 1, 1, 1)
        };
        assert_eq!(read(&good).unwrap()[0].raw, [7]);
        for n in 0..good.len() {
            assert!(read(&good[..n]).is_err());
        }
        for (at, value) in [
            (0, 5),
            (3, 0),
            (3, 2),
            (5, 2),
            (7, 1),
            (9, 1),
            (11, 0),
            (12, 17),
            (13, 2),
        ] {
            let mut bad = good;
            bad[at] = value;
            assert!(read(&bad).is_err());
        }
        assert!(read(&[good.as_slice(), &[0]].concat()).is_err());
        assert!(decode(&[255; 5], 1, 1, 1).is_err());
        assert!(decode(&[0; 5], 1025, 1, 1).is_err());
    }

    #[test]
    fn a_rejected_cell_cannot_leak_into_the_palette_or_masks() {
        let mut patch = Patch::new(128, 32, 1);
        let mut pixels = vec![8; 2048];
        for (i, p) in pixels[..=COLORS].iter_mut().enumerate() {
            *p = i as u8;
        }
        assert!(!patch.add(0, 0, &pixels));
        assert_eq!(patch.encode(), None);
        assert!(patch.add(64, 0, &[9; 2048]));
        let mut clean = Patch::new(128, 32, 1);
        clean.add(64, 0, &[9; 2048]);
        assert_eq!(patch.encode(), clean.encode());
    }
}
