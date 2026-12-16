// SPDX-License-Identifier: Apache-2.0
//! Frost the composed backdrop while keeping canonical pixels intact.
use super::Window;
use rdproto::{color, scene, tile::PixelFormat};

pub(super) type Bounds = (i32, i32, i32, i32);
const R: usize = 6;

pub(super) fn strip(window: &Window) -> Bounds {
    let top = window.y + 1;
    (
        window.x + 1,
        top,
        window.x + window.width as i32 - 1,
        top + window.glass.height(window.height as i32),
    )
}

pub(super) fn fill(format: PixelFormat, marker: u16) -> [u8; 4] {
    let [r, g, b] = match format {
        PixelFormat::Rgb565 => color::expand(marker),
        PixelFormat::Rgb332 => color::expand332(color::rgb332(marker)),
    };
    [b, g, r, 255]
}

/// Walk forward for affected output pixels, backward for the backdrop
/// samples needed to reproduce them across overlapping glass surfaces.
pub(super) fn sample<'a>(mut area: Bounds, windows: impl Iterator<Item = &'a Window>) -> Bounds {
    let reach = 2 * R as i32;
    for window in windows.filter(|w| w.glass != scene::Glass::None) {
        let (x, y, r, b) = strip(window);
        let (left, top, right, bottom) = area;
        if x < right && y < bottom && r > left && b > top {
            area = (
                left.min(x.max(left - reach)),
                top.min(y.max(top - reach)),
                right.max(r.min(right + reach)),
                bottom.max(b.min(bottom + reach)),
            );
        }
    }
    area
}

pub(super) fn clip(area: Bounds, w: u32, h: u32) -> Bounds {
    (area.0.max(0), area.1.max(0), area.2.min(w as i32), area.3.min(h as i32))
}

/// Two separable box passes approximate a soft blur. Read one line before
/// writing it back, with a shorter, normalized kernel at each edge.
fn soften(pixels: &mut [u8], step: usize, line: &mut [[u8; 3]]) {
    let mut sum = [0u32; 3];
    for (index, pixel) in line.iter_mut().enumerate() {
        pixel.copy_from_slice(&pixels[index * step..][..3]);
        if index <= R {
            for c in 0..3 {
                sum[c] += u32::from(pixel[c]);
            }
        }
    }
    for i in 0..line.len() {
        let count = ((i + R + 1).min(line.len()) - i.saturating_sub(R)) as u32;
        for c in 0..3 {
            pixels[i * step + c] = ((sum[c] + count / 2) / count) as u8;
            if i >= R {
                sum[c] -= u32::from(line[i - R][c]);
            }
            if let Some(next) = line.get(i + R + 1) {
                sum[c] += u32::from(next[c]);
            }
        }
    }
}

pub(super) fn frost(
    out: &mut [u8],
    stride: usize,
    width: usize,
    height: usize,
    (col, row): (i32, i32),
    span: i32,
    material: scene::Glass,
) {
    let mut line = vec![[0u8; 3]; width.max(height)];
    for _ in 0..2 {
        for y in 0..height {
            soften(&mut out[y * stride..], 4, &mut line[..width]);
        }
        for x in 0..width {
            soften(&mut out[x * 4..], stride, &mut line[..height]);
        }
    }
    // Keep the reflection anchored to the window, even for a clipped
    // readback. Lift the tint only over dark backdrops for legibility.
    for y in 0..height {
        let t = row + y as i32;
        if t >= scene::TITLE_HEIGHT {
            // A light command strip and a near-black reading surface.
            let (weight, tint) = if material == scene::Glass::Dark {
                (44, [13, 8, 6])
            } else {
                (94, [255, 249, 240])
            };
            for pixel in out[y * stride..][..width * 4].chunks_exact_mut(4) {
                for (channel, base) in pixel.iter_mut().zip(tint) {
                    *channel = ((i32::from(*channel) * weight + base * (256 - weight) + 128) >> 8) as u8;
                }
            }
            continue;
        }
        let rim = match t {
            0 => 136,
            1 => 24,
            2 => 10,
            _ => 0,
        };
        for (x, p) in out[y * stride..][..width * 4]
            .chunks_exact_mut(4)
            .enumerate()
        {
            let luma = (i32::from(p[0]) + 2 * i32::from(p[1]) + i32::from(p[2])) / 4;
            let opacity = 100 - 2 * t / 3 + (112 - luma).max(0) * 3 / 8;
            let u = (col + x as i32) * 256 / span;
            let dx = u - (72 - 2 * t);
            let falloff = (16384 - dx * dx).max(0) >> 6;
            let bounce = (u - 160).max(0) * (t + 4) / 88;
            let light = rim + bounce + (((82 - 2 * t) * falloff * falloff) >> 16);
            for (channel, tint) in p.iter_mut().zip([255, 244, 221]) {
                let base = (i32::from(*channel) * (256 - opacity) + tint * opacity + 128) >> 8;
                *channel = ((base * (256 - light) + 255 * light + 128) >> 8) as u8;
            }
        }
    }
}
