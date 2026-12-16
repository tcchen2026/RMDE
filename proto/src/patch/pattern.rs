// SPDX-License-Identifier: Apache-2.0
//! Factor repeated rectangles into definitions and placements. A definition
//! can borrow a complete rectangle from the window as it was before this patch.
use super::{pack, Patch, MAX_BYTES, WIDTH};
use crate::wire::{u16_at, Result};
use std::collections::HashMap;

pub const TAG: u8 = 9;
const EDGE: usize = 16;
const LIMIT: usize = 256;
pub type Source<'a> = dyn FnMut(usize, usize, usize, usize) -> Option<Vec<u8>> + 'a;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Row {
    Empty,
    Thin,
    Normal,
    Solid,
}

impl Patch {
    /// The caller checks each candidate against its canonical delivery base.
    pub fn patterns(
        &self,
        mut find: impl FnMut(usize, usize, usize, usize, &[u8]) -> Option<(u16, u16)>,
    ) -> Option<Vec<u8>> {
        let (bg, mut definitions) = self.header()?;
        let background = bg as u8;
        let marked = |pixel: u8| pixel != background && pixel != u8::MAX;
        // Keep vertical rules from joining every line of text into one band.
        let rows: Vec<_> = self
            .indices
            .chunks_exact(self.width)
            .map(|row| match row.iter().filter(|&&v| marked(v)).count() {
                0 => Row::Empty,
                1..=2 => Row::Thin,
                n if n == self.width => Row::Solid,
                _ => Row::Normal,
            })
            .collect();
        let mut table = HashMap::new();
        let size_at = definitions.len();
        definitions.extend_from_slice(&[0; 2]);
        let mut bands = Vec::new();
        let mut y = 0;
        while y < self.height {
            if rows[y] == Row::Empty {
                y += 1;
                continue;
            }
            let mut h = 1;
            while h < EDGE && y + h < self.height && rows[y + h] == rows[y] {
                h += 1;
            }
            let mut columns = [0u16; WIDTH];
            for row in 0..h {
                let start = (y + row) * self.width;
                for (mask, &pixel) in columns
                    .iter_mut()
                    .zip(&self.indices[start..start + self.width])
                {
                    *mask |= u16::from(marked(pixel)) << row;
                }
            }
            bands.extend_from_slice(&(y as u16).to_be_bytes());
            bands.push(h as u8);
            let count_at = bands.len();
            bands.extend_from_slice(&[0; 2]);
            let mut count = 0u16;
            let (mut x, mut right) = (0, 0);
            while x < self.width {
                if columns[x] == 0 {
                    x += 1;
                    continue;
                }
                let left = x;
                let mut active = 0u16;
                while x < self.width && x - left < EDGE && columns[x] != 0 {
                    active |= columns[x];
                    x += 1;
                }
                let top = active.trailing_zeros() as usize;
                let bottom = EDGE - active.leading_zeros() as usize;
                let (w, height) = (x - left, bottom - top);
                let size = ((w - 1) << 4 | (height - 1)) as u8;
                let mut pattern = [0u8; EDGE * EDGE + 1];
                pattern[0] = size;
                let mut len = 1;
                for row in y + top..y + bottom {
                    let start = row * self.width + left;
                    for &pixel in &self.indices[start..start + w] {
                        pattern[len] = if marked(pixel) {
                            pixel + u8::from(pixel < background)
                        } else {
                            0
                        };
                        len += 1;
                    }
                }
                let key = &pattern[..len];
                let id = if let Some(&id) = table.get(key) {
                    id
                } else {
                    if table.len() == LIMIT {
                        return None;
                    }
                    let id = table.len() as u8;
                    table.insert(key.to_vec(), id);
                    definitions.push(size);
                    let mut raw = Vec::with_capacity(w * height * self.step);
                    for &index in &key[1..] {
                        let start = 1 + index as usize * self.step;
                        raw.extend_from_slice(&definitions[start..start + self.step]);
                    }
                    if let Some((sx, sy)) = find(left, y + top, w, height, &raw) {
                        definitions.push(1);
                        definitions.extend_from_slice(&sx.to_be_bytes());
                        definitions.extend_from_slice(&sy.to_be_bytes());
                    } else {
                        definitions.push(0);
                        definitions.extend_from_slice(&key[1..]);
                    }
                    id
                };
                let gap = ((left - right) << 4) | top;
                bands.extend_from_slice(&(gap as u16).to_be_bytes());
                bands.push(id);
                count += 1;
                right = x;
            }
            bands[count_at..count_at + 2].copy_from_slice(&count.to_be_bytes());
            if definitions.len() + bands.len() > MAX_BYTES {
                return None;
            }
            y += h;
        }
        if table.is_empty() {
            return None;
        }
        definitions[size_at..size_at + 2].copy_from_slice(&(table.len() as u16).to_be_bytes());
        definitions.extend_from_slice(&bands);
        pack(&definitions)
    }
}

fn take<'a>(input: &mut &'a [u8], size: usize) -> Result<&'a [u8]> {
    let (data, rest) = input.split_at_checked(size).ok_or("short pattern data")?;
    *input = rest;
    Ok(data)
}

pub(super) fn replay(
    mut input: &[u8],
    colors: &[u8],
    width: usize,
    height: usize,
    step: usize,
    source: &mut Source<'_>,
) -> Result<Vec<u8>> {
    let count = u16_at(take(&mut input, 2)?, 0) as usize;
    if !(1..=LIMIT).contains(&count) {
        return Err("invalid pattern count".into());
    }
    let palette: HashMap<_, _> = colors
        .chunks_exact(step)
        .enumerate()
        .map(|(i, p)| (p, i as u8))
        .collect();
    let mut shapes = Vec::with_capacity(count);
    for _ in 0..count {
        let head = take(&mut input, 2)?;
        let w = (head[0] >> 4) as usize + 1;
        let h = (head[0] & 15) as usize + 1;
        let pixels = match head[1] {
            0 => {
                let indices = take(&mut input, w * h)?;
                if indices.iter().any(|&i| i as usize >= colors.len() / step) {
                    return Err("invalid pattern colour".into());
                }
                indices.to_vec()
            }
            1 => {
                let xy = take(&mut input, 4)?;
                let raw = source(u16_at(xy, 0) as usize, u16_at(xy, 2) as usize, w, h)
                    .ok_or("unavailable pattern source")?;
                if raw.len() != w * h * step {
                    return Err("short pattern source".into());
                }
                raw.chunks_exact(step)
                    .map(|color| {
                        palette
                            .get(color)
                            .copied()
                            .ok_or_else(|| "pattern source outside palette".to_owned())
                    })
                    .collect::<Result<Vec<_>>>()?
            }
            _ => return Err("unknown pattern kind".into()),
        };
        shapes.push((w, h, pixels));
    }
    let mut output = vec![0; width * height];
    let mut bottom = 0;
    while !input.is_empty() {
        let band = take(&mut input, 5)?;
        let y = u16_at(band, 0) as usize;
        let h = band[2] as usize;
        let n = u16_at(band, 3) as usize;
        if y < bottom || !(1..=EDGE).contains(&h) || y + h > height || !(1..=width).contains(&n) {
            return Err("invalid pattern band".into());
        }
        bottom = y + h;
        let mut right = 0;
        for _ in 0..n {
            let item = take(&mut input, 3)?;
            let gap = u16_at(item, 0) as usize;
            let x = right + (gap >> 4);
            let top = y + (gap & 15);
            let &(w, sh, ref pixels) = shapes.get(item[2] as usize).ok_or("unknown pattern")?;
            if x + w > width || top + sh > bottom {
                return Err("pattern outside band".into());
            }
            for (row, data) in pixels.chunks_exact(w).enumerate() {
                let start = (top + row) * width + x;
                output[start..start + w].copy_from_slice(data);
            }
            right = x + w;
        }
    }
    if bottom == 0 {
        return Err("missing pattern bands".into());
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::patch::{decode_patterns, Cell};

    #[test]
    fn patterns_repeat_across_cells_and_keep_sparse_alpha_edges_exact() {
        for step in 1..=3 {
            let mut patch = Patch::new(151, 65, step);
            let mut expected = Vec::new();
            for (x, y) in [(0, 0), (64, 0), (128, 0), (0, 32), (128, 32), (64, 64)] {
                let mut raw = Vec::new();
                for row in y..(y + 32).min(65) {
                    for col in x..(x + 64).min(151) {
                        let v = if col % 9 < 7 && row % 14 < 10 {
                            ((col % 9) * 10 + row % 14 + 1) as u8
                        } else {
                            0
                        };
                        raw.extend_from_slice(&[v, v * 2, 255 - v][..step]);
                    }
                }
                assert!(patch.add(x, y, &raw));
                expected.push(Cell { x, y, raw });
            }
            let bytes = patch.patterns(|_, _, _, _, _| None).unwrap();
            let decoded = decode_patterns(&bytes, 151, 65, step, &mut |_, _, _, _| {
                panic!("unexpected reference")
            })
            .unwrap();
            assert_eq!(decoded, expected);
            let mut old = HashMap::new();
            let borrowed = patch
                .patterns(|x, y, w, h, pixels| {
                    old.insert((x, y, w, h), pixels.to_vec());
                    Some((x as u16, y as u16))
                })
                .unwrap();
            assert!(!old.is_empty());
            assert_eq!(
                decode_patterns(&borrowed, 151, 65, step, &mut |x, y, w, h| old
                    .get(&(x, y, w, h))
                    .cloned())
                .unwrap(),
                expected
            );
            assert!(decode_patterns(&borrowed, 151, 65, step, &mut |_, _, _, _| None).is_err());
        }
    }

    #[test]
    fn reject_bad_definitions_and_out_of_order_or_overlapping_placements() {
        let palette = [0, 1];
        let good = [0, 1, 0, 0, 1, 0, 0, 1, 0, 2, 0, 0, 0, 0, 0, 0];
        let parse = |data: &[u8]| replay(data, &palette, 2, 1, 1, &mut |_, _, _, _| None);
        assert_eq!(parse(&good).unwrap(), [1, 1]);
        for n in 0..good.len() {
            assert!(parse(&good[..n]).is_err());
        }
        for (pos, bad) in [
            (1, 0),
            (2, 0x11),
            (3, 2),
            (4, 2),
            (6, 1),
            (7, 17),
            (9, 3),
            (11, 1),
            (12, 1),
            (14, 16),
        ] {
            let mut data = good;
            data[pos] = bad;
            assert!(parse(&data).is_err());
        }
        let mut overlap = good.to_vec();
        overlap.extend_from_slice(&good[5..]);
        assert!(parse(&overlap).is_err());
    }
}
