// SPDX-License-Identifier: Apache-2.0
use crate::wire::Result;

const PALETTE: u8 = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PixelFormat {
    #[default]
    Rgb332,
    Rgb565,
}

impl PixelFormat {
    pub fn name(self) -> &'static str {
        match self {
            Self::Rgb332 => "RGB332",
            Self::Rgb565 => "RGB565",
        }
    }

    pub fn bytes_per_pixel(self, alpha: bool) -> usize {
        match self {
            Self::Rgb332 => 1 + usize::from(alpha),
            Self::Rgb565 => 2 + usize::from(alpha),
        }
    }
}

fn check_pixels(size: usize, step: usize) -> Result<()> {
    if size == 0 || !(1..=3).contains(&step) || !size.is_multiple_of(step) || size / step > 2048 {
        return Err("invalid palette cell size".into());
    }
    Ok(())
}

fn bits(count: usize) -> usize {
    match count {
        1 => 0,
        2 => 1,
        3..=4 => 2,
        _ => 4,
    }
}

/// Indices are tightly packed across rows. A palette entry includes alpha
/// when present, so XOR values work exactly like replacement pixels.
fn indexed<const N: usize>(raw: &[u8]) -> Option<(u8, Vec<u8>)> {
    let mut colors = [[0u8; N]; 16];
    let mut count = 0;
    let mut indices = [0u8; 2048];
    for (pixel, index) in raw.as_chunks::<N>().0.iter().zip(&mut indices) {
        let n = colors[..count]
            .iter()
            .position(|c| c == pixel)
            .unwrap_or(count);
        if n == count {
            *colors.get_mut(n)? = *pixel;
            count += 1;
        }
        *index = n as u8;
    }
    let width = bits(count);
    let mut data = Vec::with_capacity(1 + N * count + (raw.len() / N * width).div_ceil(8));
    data.push(count as u8);
    for color in &colors[..count] {
        data.extend_from_slice(color);
    }
    if width == 0 {
        return Some((PALETTE, data));
    }
    let start = data.len();
    for group in indices[..raw.len() / N].chunks(8 / width) {
        let mut byte = 0;
        for (i, &v) in group.iter().enumerate() {
            byte |= v << (8 - (i + 1) * width);
        }
        data.push(byte);
    }
    let packed = lz4_flex::block::compress(&data[start..]);
    if packed.len() < data.len() - start {
        data.truncate(start);
        data.extend_from_slice(&packed);
        Some((PALETTE | 1, data))
    } else {
        Some((PALETTE, data))
    }
}

/// Compare raw, LZ4 and indexed representations of both the replacement
/// and its XOR mask. The pixel width includes alpha.
pub fn encode(raw: &[u8], base: Option<&[u8]>, step: usize) -> Result<(u8, Vec<u8>)> {
    check_pixels(raw.len(), step)?;
    let compress = |raw: &[u8], flag: u8| {
        if raw.len() > step + 1 && raw[step..] == raw[..raw.len() - step] {
            let mut data = vec![1];
            data.extend_from_slice(&raw[..step]);
            return (flag | PALETTE, data);
        }
        let compressed = lz4_flex::block::compress(raw);
        let indexed = match step {
            1 => indexed::<1>(raw),
            2 => indexed::<2>(raw),
            3 => indexed::<3>(raw),
            _ => unreachable!(),
        };
        if let Some((tag, data)) = indexed {
            if data.len() < compressed.len().min(raw.len()) {
                return (flag | tag, data);
            }
        }
        if compressed.len() < raw.len() {
            (flag | 1, compressed)
        } else {
            (flag, raw.to_vec())
        }
    };
    let replacement = compress(raw, 0);
    let Some(base) = base else {
        return Ok(replacement);
    };
    let mut delta = raw.to_vec();
    xor(&mut delta, base)?;
    let encoded = compress(&delta, 2);
    Ok(if encoded.1.len() < replacement.1.len() {
        encoded
    } else {
        replacement
    })
}

pub fn xor(raw: &mut [u8], base: &[u8]) -> Result<()> {
    if raw.len() != base.len() {
        return Err("XOR base size mismatch".into());
    }
    for (byte, old) in raw.iter_mut().zip(base) {
        *byte ^= old;
    }
    Ok(())
}

pub(crate) fn unpack(compressed: bool, encoded: &[u8], size: usize) -> Result<Vec<u8>> {
    if compressed {
        let mut output = vec![0; size];
        let actual = lz4_flex::block::decompress_into(encoded, &mut output)
            .map_err(|e| format!("invalid LZ4 block: {e}"))?;
        if actual != size {
            return Err("LZ4 decoded size mismatch".into());
        }
        Ok(output)
    } else {
        if encoded.len() != size {
            return Err("raw tile size mismatch".into());
        }
        Ok(encoded.to_vec())
    }
}

pub fn decode(
    format: u8,
    encoded: &[u8],
    size: usize,
    base: Option<&[u8]>,
    step: usize,
) -> Result<Vec<u8>> {
    if format > 7 || size == 0 || size > 6144 {
        return Err("invalid tile format or decoded size".into());
    }
    if format & 2 != 0 && base.map(|b| b.len()) != Some(size) {
        return Err("XOR tile has no canonical base".into());
    }
    let compressed = format & 1 != 0;
    let mut raw = if format & PALETTE == 0 {
        unpack(compressed, encoded, size)?
    } else {
        check_pixels(size, step)?;
        let (&count, data) = encoded.split_first().ok_or("missing palette")?;
        let count = usize::from(count);
        if !(1..=16).contains(&count) || data.len() < count * step {
            return Err("invalid tile palette".into());
        }
        let (colors, data) = data.split_at(count * step);
        let width = bits(count);
        let pixels = size / step;
        if width == 0 {
            if compressed || !data.is_empty() {
                return Err("invalid solid tile".into());
            }
            colors.repeat(pixels)
        } else {
            let indices = unpack(compressed, data, (pixels * width).div_ceil(8))?;
            let mut raw = Vec::with_capacity(size);
            for i in 0..pixels {
                let bit = i * width;
                let index = (indices[bit / 8] >> (8 - width - bit % 8)) & ((1 << width) - 1);
                let at = usize::from(index) * step;
                raw.extend_from_slice(colors.get(at..at + step).ok_or("invalid palette index")?);
            }
            raw
        }
    };
    if format & 2 != 0 {
        xor(&mut raw, base.unwrap())?;
    }
    Ok(raw)
}

pub fn expand(raw: &[u8], alpha: bool, format: PixelFormat) -> Vec<u8> {
    let step = format.bytes_per_pixel(alpha);
    let mut bgra = vec![0; raw.len() / step * 4];
    expand_into(raw, alpha, format, &mut bgra);
    bgra
}

/// Write directly to the viewer cache. A scroll can span thousands of rows.
pub fn expand_into(raw: &[u8], alpha: bool, format: PixelFormat, bgra: &mut [u8]) {
    let step = format.bytes_per_pixel(alpha);
    assert_eq!(bgra.len(), raw.len() / step * 4);
    for (pixel, out) in raw.chunks_exact(step).zip(bgra.chunks_exact_mut(4)) {
        let [r, g, b] = match format {
            PixelFormat::Rgb332 => crate::color::expand332(pixel[0]),
            PixelFormat::Rgb565 => crate::color::expand(u16::from_le_bytes([pixel[0], pixel[1]])),
        };
        let a = if alpha { pixel[step - 1] } else { 255 };
        out.copy_from_slice(&[b.min(a), g.min(a), r.min(a), a]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palettes_round_trip_edge_cells_and_never_increase_tile_size() {
        let mut state = 17u32;
        for step in 1..=3 {
            for count in [1, 2, 3, 4, 5, 16, 17, 256] {
                for pixels in [1, 7, 49, 2016, 2048] {
                    let mut raw = Vec::new();
                    let mut base = Vec::new();
                    for _ in 0..pixels {
                        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                        let n = ((state >> 16) % count) as u8;
                        raw.extend_from_slice(&[n, !n, n.wrapping_mul(3)][..step]);
                        base.extend_from_slice(&state.to_le_bytes()[..step]);
                    }
                    for previous in [None, Some(base.as_slice())] {
                        let (tag, data) = encode(&raw, previous, step).unwrap();
                        assert!(data.len() <= raw.len().min(lz4_flex::block::compress(&raw).len()));
                        if let Some(base) = previous {
                            let mut delta = raw.clone();
                            xor(&mut delta, base).unwrap();
                            assert!(data.len() <= lz4_flex::block::compress(&delta).len());
                        }
                        assert_eq!(decode(tag, &data, raw.len(), previous, step).unwrap(), raw);
                    }
                    if count <= 16 && pixels == 2048 {
                        let (tag, _) = encode(&raw, None, step).unwrap();
                        assert_eq!(tag & PALETTE, PALETTE);
                    }
                }
            }
        }
    }

    #[test]
    fn compressed_palette_delta_uses_the_complete_canonical_pixel() {
        let base: Vec<u8> = (0..2048u32)
            .flat_map(|i| {
                let c = i.wrapping_mul(0x9e3779b9);
                [c as u8, (c >> 16) as u8, (c >> 24) as u8]
            })
            .collect();
        let mut raw = base.clone();
        for pixel in raw.chunks_exact_mut(3).step_by(3) {
            pixel[2] ^= 0x55;
        }
        let (tag, data) = encode(&raw, Some(&base), 3).unwrap();
        assert_eq!(tag, PALETTE | 3);
        assert_eq!(decode(tag, &data, raw.len(), Some(&base), 3).unwrap(), raw);
        assert!(decode(tag, &data, raw.len(), None, 3).is_err());
        for end in 0..data.len() {
            assert!(decode(tag, &data[..end], raw.len(), Some(&base), 3).is_err());
        }
    }

    #[test]
    fn palette_indices_are_msb_first_and_bounded() {
        let palette = |bytes: &[u8]| decode(PALETTE, bytes, 6, None, 1);
        assert_eq!(
            palette(&[3, 10, 20, 30, 0x1a, 0x40]).unwrap(),
            [10, 20, 30, 30, 20, 10]
        );
        for invalid in [
            &[][..],
            &[0],
            &[17],
            &[1],
            &[1, 2, 3],
            &[2, 1, 2],
            &[3, 1, 2, 3, 0x30, 0],
            &[3, 1, 2, 3, 0, 0, 0],
        ] {
            assert!(palette(invalid).is_err());
        }
        assert!(decode(5, &[1, 2], 6, None, 1).is_err());
        assert!(decode(8, &[1, 2], 6, None, 1).is_err());
        for step in [0, 1, 2, 4] {
            assert!(encode(&[0; 2049], None, step).is_err());
            assert!(decode(4, &[1, 1], 2049, None, step).is_err());
        }
    }

    #[test]
    fn largest_alpha_cell_round_trips_and_rejects_wrong_sizes() {
        let raw = [0xFF, 0xFF, 128].repeat(64 * 32);
        assert_eq!(raw.len(), 6144);
        let (format, bytes) = encode(&raw, None, 3).unwrap();
        assert_eq!(format, PALETTE);
        assert_eq!(bytes, [1, 0xff, 0xff, 128]);
        assert_eq!(decode(format, &bytes, 6144, None, 3).unwrap(), raw);
        assert_eq!(
            expand(&raw, true, PixelFormat::Rgb565),
            [128; 4].repeat(64 * 32)
        );
        for size in [0, 4096, 6143, 6145] {
            assert!(decode(format, &bytes, size, None, 3).is_err());
        }
        assert!(encode(&[0; 6145], None, 3).is_err());
        assert!(decode(2, &raw, 6144, None, 3).is_err());
        assert!(decode(2, &raw, 6144, Some(&raw[..4096]), 3).is_err());
    }
}
