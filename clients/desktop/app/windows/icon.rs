// SPDX-License-Identifier: Apache-2.0
//! Hand-drawn RMDE mark on the same 64-unit grid as data/rdeclient.svg.
//! Windows and macOS share the rasterizer. No glyphs or font files.

const WHITE: [f32; 3] = [255.0; 3];
const MINT: [f32; 3] = [105.0, 241.0, 223.0];
/// Icon sizes Windows asks for, at 100% to 200% scaling.
pub const SIZES: [u32; 9] = [16, 20, 24, 32, 40, 48, 64, 128, 256];
/// Samples per pixel along each axis.
const SAMPLES: u32 = 4;

/// At 16 px each letter has only five columns. Keep the counters open.
fn small(x: usize, y: usize) -> Option<[f32; 3]> {
    const ROWS: [[u8; 5]; 4] = [
        [0b11110, 0b10001, 0b11110, 0b10100, 0b10011],
        [0b10001, 0b11011, 0b10101, 0b10001, 0b10001],
        [0b11110, 0b10001, 0b10001, 0b10001, 0b11110],
        [0b11111, 0b10000, 0b11110, 0b10000, 0b11111],
    ];
    let column = usize::from(x >= 9);
    let row = usize::from(y >= 9);
    let i = 2 * row + column;
    let x = x.checked_sub(2 + column * 7)?;
    let y = y.checked_sub(2 + row * 7)?;
    (x < 5 && y < 5 && ROWS[i][y] & (16 >> x) != 0).then_some(if i == 3 { MINT } else { WHITE })
}

fn mark(x: f32, y: f32) -> Option<[f32; 3]> {
    // A flat left stem and a semicircle on the right.
    let bowl = |cx: f32, cy: f32, radius: f32| {
        (x - cx).max(0.0).powi(2) + (y - cy).powi(2) <= radius * radius
    };
    if (10.0..30.0).contains(&y) {
        if (10.0..31.0).contains(&x) {
            let leg = y >= 23.0 && (18.7..25.8).contains(&(x - (y - 24.0) * 4.7 / 6.0));
            let r = x < 16.0 || leg || (bowl(22.0, 17.0, 7.0) && !bowl(22.0, 17.0, 2.0));
            return r.then_some(WHITE);
        }
        let d = (x - 44.0).abs();
        let m = d < 10.0 && (d >= 5.0 || (y >= 17.0 - d * 7.0 / 4.5 && y < 26.8 - d * 7.4 / 5.0));
        return m.then_some(WHITE);
    }
    if (34.0..54.0).contains(&y) {
        if (10.0..30.0).contains(&x) {
            let d = x < 16.0 || (bowl(20.0, 44.0, 10.0) && !bowl(20.0, 44.0, 5.0));
            return d.then_some(WHITE);
        }
        let e = (34.0..54.0).contains(&x)
            && (x < 40.0 || !(39.0..49.0).contains(&y) || (x < 51.0 && (42.0..46.0).contains(&y)));
        return e.then_some(MINT);
    }
    None
}

fn shade(x: f32, y: f32, size: u32) -> Option<[f32; 3]> {
    let (x, y) = (x * 64.0, y * 64.0);
    if (x - x.clamp(14.0, 50.0)).powi(2) + (y - y.clamp(14.0, 50.0)).powi(2) > 14.0 * 14.0 {
        return None;
    }
    let ink = if size == 16 { small((x / 4.0) as usize, (y / 4.0) as usize) } else { mark(x, y) };
    let t = ((0.6 * (x / 64.0 - 0.2) + y / 64.0) / 1.36).clamp(0.0, 1.0);
    Some(ink.unwrap_or([23.0 - 6.0 * t, 91.0 - 58.0 * t, 223.0 - 130.0 * t]))
}

/// Straight-alpha BGRA rows, top first.
pub fn draw(size: u32) -> Vec<u8> {
    let mut pixels = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let (mut color, mut covered) = ([0.0f32; 3], 0u32);
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let at = |p: u32, s: u32| (p as f32 + (s as f32 + 0.5) / SAMPLES as f32) / size as f32;
                    if let Some(c) = shade(at(x, sx), at(y, sy), size) {
                        covered += 1;
                        for i in 0..3 {
                            color[i] += c[i];
                        }
                    }
                }
            }
            let alpha = covered as f32 / (SAMPLES * SAMPLES) as f32;
            let channel = |v: f32| if covered == 0 { 0 } else { (v / covered as f32).round() as u8 };
            pixels.extend([channel(color[2]), channel(color[1]), channel(color[0]), (alpha * 255.0).round() as u8]);
        }
    }
    pixels
}

/// An .ico with a 32-bit BMP image per size.
pub fn ico() -> Vec<u8> {
    let images: Vec<Vec<u8>> = SIZES.iter().map(|&size| bitmap(size)).collect();
    let mut out = Vec::new();
    out.extend(0u16.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend((SIZES.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * SIZES.len() as u32;
    for (&size, image) in SIZES.iter().zip(&images) {
        // 256 is written as 0.
        let side = if size >= 256 { 0 } else { size as u8 };
        out.extend([side, side, 0, 0]);
        out.extend(1u16.to_le_bytes());
        out.extend(32u16.to_le_bytes());
        out.extend((image.len() as u32).to_le_bytes());
        out.extend(offset.to_le_bytes());
        offset += image.len() as u32;
    }
    for image in images {
        out.extend(image);
    }
    out
}

/// BITMAPINFOHEADER (twice the height: colour, then mask), the pixels
/// bottom-up, and an empty AND mask, since the alpha decides.
fn bitmap(size: u32) -> Vec<u8> {
    let pixels = draw(size);
    let mask_row = size.div_ceil(32) * 4;
    let mut out = Vec::new();
    for value in [40u32, size, size * 2] {
        out.extend(value.to_le_bytes());
    }
    out.extend(1u16.to_le_bytes());
    out.extend(32u16.to_le_bytes());
    for value in [0u32, size * size * 4 + mask_row * size, 0, 0, 0, 0] {
        out.extend(value.to_le_bytes());
    }
    let row = (size * 4) as usize;
    for y in (0..size as usize).rev() {
        out.extend(&pixels[y * row..(y + 1) * row]);
    }
    out.extend(std::iter::repeat_n(0u8, (mask_row * size) as usize));
    out
}
