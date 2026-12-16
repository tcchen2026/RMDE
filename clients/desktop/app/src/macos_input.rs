// SPDX-License-Identifier: Apache-2.0
//! Shared geometry for Metal, AppKit events and the input method's caret.
use rdcore::{Frame, Rect};

#[derive(Clone, Copy, Debug)]
pub struct Placement {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
    pub scale: f64,
}

impl Placement {
    /// Work in backing pixels. Keep the entire desktop reachable while
    /// waiting for a resize, or if a small server caps the desktop size.
    pub fn new(screen: (u32, u32), drawable: (f64, f64), fit: bool) -> Option<Self> {
        let (w, h) = (f64::from(screen.0), f64::from(screen.1));
        let (dw, dh) = drawable;
        if w == 0.0 || h == 0.0 || dw < 1.0 || dh < 1.0 || !dw.is_finite() || !dh.is_finite() {
            return None;
        }
        let scale = (dw / w).min(dh / h);
        let scale = if fit { scale } else { scale.min(1.0) };
        Some(Self {
            left: ((dw - w * scale) / 2.0).floor().max(0.0),
            top: ((dh - h * scale) / 2.0).floor().max(0.0),
            width: w * scale,
            height: h * scale,
            scale,
        })
    }

    pub fn point(self, x: f64, y: f64, drag: bool) -> Option<(i32, i32)> {
        let (x, y) = (x - self.left, y - self.top);
        if !x.is_finite()
            || !y.is_finite()
            || (!drag && (x < 0.0 || y < 0.0 || x >= self.width || y >= self.height))
        {
            return None;
        }
        let axis = |p: f64, size: f64| {
            (p / self.scale)
                .floor()
                .clamp(0.0, (size / self.scale).round() - 1.0) as i32
        };
        Some((axis(x, self.width), axis(y, self.height)))
    }

    pub fn caret(self, (x, y, w, h): (i32, i32, i32, i32)) -> (f64, f64, f64, f64) {
        (
            self.left + f64::from(x) * self.scale,
            self.top + f64::from(y) * self.scale,
            f64::from(w.max(1)) * self.scale,
            f64::from(h.max(1)) * self.scale,
        )
    }
}

/// A new texture needs every pixel, even if the last update was tiny.
pub fn upload(
    frame: &Frame<'_>,
    texture: (u32, u32),
    bytes: &mut Vec<u8>,
) -> Option<(Rect, usize)> {
    let rect = if texture == (frame.width, frame.height) {
        frame.dirty?
    } else {
        Rect {
            x: 0,
            y: 0,
            width: frame.width,
            height: frame.height,
        }
    };
    if rect.width == 0 || rect.height == 0 {
        return None;
    }
    let width = rect.width as usize * 4;
    let pitch = width.next_multiple_of(256);
    bytes.resize(pitch * rect.height as usize, 0);
    for (y, row) in bytes.chunks_exact_mut(pitch).enumerate() {
        let start = (rect.y as usize + y) * frame.stride + rect.x as usize * 4;
        row[..width].copy_from_slice(&frame.bgra[start..start + width]);
    }
    Some((rect, pitch))
}

/// macOS virtual key codes, indexed by physical key position.
pub fn evdev(code: u16) -> Option<u16> {
    const KEYS: [u16; 128] = [
        30, 31, 32, 33, 35, 34, 44, 45, 46, 47, 86, 48, 16, 17, 18, 19, 21, 20, 2, 3, 4, 5, 7, 6,
        13, 10, 8, 12, 9, 11, 27, 24, 22, 26, 23, 25, 28, 38, 36, 40, 37, 39, 43, 51, 53, 49, 50,
        52, 15, 57, 41, 14, 0, 1, 126, 125, 42, 58, 56, 29, 54, 100, 97, 0, 183, 83, 0, 55, 0, 78,
        0, 69, 115, 114, 113, 98, 96, 0, 74, 184, 185, 117, 82, 79, 80, 81, 75, 76, 77, 71, 186,
        72, 73, 124, 89, 121, 63, 64, 65, 61, 66, 67, 0, 87, 0, 99, 187, 70, 0, 68, 0, 88, 0, 119,
        110, 102, 104, 111, 62, 107, 60, 109, 59, 105, 106, 108, 103, 0,
    ];
    KEYS.get(code as usize).copied().filter(|&key| key != 0)
}

pub fn wheel(delta: f64, precise: bool, remainder: &mut f64) -> i32 {
    if !delta.is_finite() {
        return 0;
    }
    let value = *remainder - delta * if precise { 8.0 } else { 120.0 };
    *remainder = value.fract();
    value.clamp(-12000.0, 12000.0) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centered_pixels_and_letterbox_hit_testing() {
        let p = Placement::new((320, 200), (1537.0, 960.0), false).unwrap();
        assert_eq!(
            (p.left, p.top, p.width, p.height),
            (608.0, 380.0, 320.0, 200.0)
        );
        assert_eq!(p.point(708.0, 430.0, false), Some((100, 50)));
        assert_eq!(p.point(928.0, 380.0, false), None);
        assert_eq!(p.point(9999.0, -100.0, true), Some((319, 0)));
        assert_eq!(p.point(f64::NAN, 0.0, true), None);
        let p = Placement::new((320, 200), (1000.0, 500.0), true).unwrap();
        assert_eq!(p.point(500.0, 250.0, false), Some((160, 100)));
        assert_eq!(p.caret((160, 100, 0, 12)), (500.0, 250.0, 2.5, 30.0));
        assert_eq!(p.point(99.0, 0.0, false), None);
        assert!(Placement::new((0, 200), (1.0, 2.0), true).is_none());
    }

    #[test]
    fn texture_resize_and_dirty_rows_respect_both_strides() {
        let bgra: Vec<u8> = (0..96).collect();
        let mut f = Frame {
            bgra: &bgra,
            width: 5,
            height: 4,
            stride: 24,
            dirty: Some(Rect {
                x: 2,
                y: 1,
                width: 3,
                height: 2,
            }),
            media_frames: 1,
            media_sequences: &Default::default(),
        };
        let mut packed = Vec::new();
        let (r, pitch) = upload(&f, (0, 0), &mut packed).unwrap();
        assert_eq!((r.width, r.height, pitch), (5, 4, 256));
        assert_eq!(&packed[768..788], &bgra[72..92]);
        assert_eq!(
            upload(&f, (5, 4), &mut packed),
            Some((f.dirty.unwrap(), 256))
        );
        assert_eq!(&packed[..12], &bgra[32..44]);
        assert_eq!(&packed[256..268], &bgra[56..68]);
        f.dirty = None;
        assert!(upload(&f, (5, 4), &mut packed).is_none());
        f.dirty = Some(Rect {
            x: 0,
            y: 0,
            width: 0,
            height: 2,
        });
        assert!(upload(&f, (5, 4), &mut packed).is_none());
    }

    #[test]
    fn keyboard_and_trackpad_use_protocol_units() {
        assert_eq!(
            [0, 36, 55, 62, 76, 123, 126].map(evdev),
            [30, 28, 125, 97, 96, 105, 103].map(Some)
        );
        assert_eq!(evdev(65535), None);
        let mut rem = 0.0;
        assert_eq!(wheel(-1.0, false, &mut rem), 120);
        assert_eq!(wheel(0.0625, true, &mut rem), 0);
        assert_eq!(wheel(f64::NAN, true, &mut rem), 0);
        assert_eq!(wheel(0.0625, true, &mut rem), -1);
    }
}
