// SPDX-License-Identifier: Apache-2.0
use rdproto::{color, scene::{Entry, Glass, RADIUS}, tile::PixelFormat, wire::Result};
use std::{collections::BTreeSet, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }
    pub fn intersection(self, other: Self) -> Option<Self> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let r =
            (i64::from(self.x) + i64::from(self.w)).min(i64::from(other.x) + i64::from(other.w));
        let b =
            (i64::from(self.y) + i64::from(self.h)).min(i64::from(other.y) + i64::from(other.h));
        (i64::from(x) < r && i64::from(y) < b)
            .then(|| Self::new(x, y, (r - i64::from(x)) as i32, (b - i64::from(y)) as i32))
    }
    pub fn contains(self, other: Self) -> bool {
        self.intersection(other) == Some(other)
    }
    pub fn offset(self, x: i32, y: i32) -> Self {
        Self::new(
            self.x.saturating_add(x),
            self.y.saturating_add(y),
            self.w,
            self.h,
        )
    }
    pub fn union(self, other: Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let r =
            (i64::from(self.x) + i64::from(self.w)).max(i64::from(other.x) + i64::from(other.w));
        let b =
            (i64::from(self.y) + i64::from(self.h)).max(i64::from(other.y) + i64::from(other.h));
        Self::new(
            x,
            y,
            (r - i64::from(x)).min(i64::from(i32::MAX)) as i32,
            (b - i64::from(y)).min(i64::from(i32::MAX)) as i32,
        )
    }
    pub fn tuple(self) -> (i32, i32, i32, i32) {
        (self.x, self.y, self.w, self.h)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signature {
    pub incarnation: u64,
    pub width: u16,
    pub height: u16,
    pub alpha: bool,
    pub opaque: Vec<Rect>,
}

#[derive(Clone, Debug)]
pub struct Window {
    pub key: u64,
    pub signature: Signature,
    pub x: i32,
    pub y: i32,
    pub pixels: Arc<Vec<u8>>,
    pub(crate) capture: Option<Arc<crate::surface::PixelCharge>>,
    pub(crate) capture_blocked: bool,
    pub stride: usize,
    pub offset: usize,
    pub pixel_alpha: bool,
    /// What the viewer shows behind the window's translucent pixels.
    pub glass: Glass,
    /// With glass, the parts that hide what is below.
    pub solid: Vec<Rect>,
    /// A built-in window: RGB565 in every profile.
    pub deep: bool,
    /// The window the user works in, or the one whose menu is open.
    pub active: bool,
    pub source_dirty: BTreeSet<usize>,
    pub title: String,
    pub app_id: String,
    pub parent: Option<u64>,
    pub focused: bool,
    pub minimized: bool,
    pub maximized: bool,
    pub fullscreen: bool,
    pub mapped: bool,
    pub pid: Option<u32>,
    pub responding: bool,
}

impl Window {
    pub fn new(key: u64, width: u16, height: u16, alpha: bool) -> Self {
        Self {
            key,
            signature: Signature {
                incarnation: key,
                width,
                height,
                alpha,
                opaque: Vec::new(),
            },
            x: 0,
            y: 0,
            pixels: Arc::new(vec![
                0;
                usize::from(width)
                    * usize::from(height)
                    * (2 + usize::from(alpha))
            ]),
            capture: None,
            capture_blocked: false,
            stride: usize::from(width) * (2 + usize::from(alpha)),
            offset: 0,
            pixel_alpha: alpha,
            glass: Glass::None,
            solid: Vec::new(),
            deep: false,
            active: false,
            source_dirty: BTreeSet::new(),
            title: String::new(),
            app_id: String::new(),
            parent: None,
            focused: false,
            minimized: false,
            maximized: false,
            fullscreen: false,
            mapped: true,
            pid: None,
            responding: true,
        }
    }
    pub fn bounds(&self) -> Rect {
        Rect::new(
            self.x,
            self.y,
            self.signature.width.into(),
            self.signature.height.into(),
        )
    }
    pub fn tile_count(&self) -> usize {
        usize::from(self.signature.width).div_ceil(64)
            * usize::from(self.signature.height).div_ceil(32)
    }
    pub fn tile_rect(&self, tile: usize) -> Rect {
        let cols = usize::from(self.signature.width).div_ceil(64);
        let x = (tile % cols * 64) as i32;
        let y = (tile / cols * 32) as i32;
        Rect::new(
            x,
            y,
            64.min(i32::from(self.signature.width) - x),
            32.min(i32::from(self.signature.height) - y),
        )
    }
    pub fn entry(&self, id: u32, epoch: u32) -> Entry {
        Entry {
            id,
            epoch,
            x: self.x,
            y: self.y,
            width: self.signature.width,
            height: self.signature.height,
            alpha: self.signature.alpha,
            deep: self.deep,
            ..Entry::default()
        }
    }
    /// The format this window's pixels travel in.
    pub fn format(&self, profile: PixelFormat) -> PixelFormat {
        if self.deep { PixelFormat::Rgb565 } else { profile }
    }
    pub fn is_frame(&self) -> bool {
        self.app_id == "shell:frame"
    }
    /// chrome-v1: the viewer rounds and shades every window except the
    /// taskbar, maximized and full-screen ones, those with a shape of their
    /// own, and frames, which join the window they frame.
    pub fn floating(&self) -> bool {
        !self.maximized && !self.fullscreen && !self.is_frame()
            && !matches!(self.app_id.as_str(), "shell:taskbar" | "shell:snap")
            && (self.deep || !self.shaped())
    }
    /// Whether an app's pixels leave an edge of the window clear, as those of
    /// a popup with a tail or a shadow of its own do.
    fn shaped(&self) -> bool {
        if !self.signature.alpha || !self.pixel_alpha {
            return false;
        }
        let (right, bottom) = (usize::from(self.signature.width) - 1, usize::from(self.signature.height) - 1);
        let clear = |x: usize, y: usize| {
            self.pixels.get(self.offset + y * self.stride + x * 3 + 2).is_some_and(|&alpha| alpha < 64)
        };
        (1..4).any(|i| {
            let (x, y) = (right * i / 4, bottom * i / 4);
            clear(x, 0) || clear(x, bottom) || clear(0, y) || clear(right, y)
        })
    }
    /// Fills in the pixels from (x, y) on to the right as numbers, and 0
    /// outside the window.
    pub(crate) fn row(&self, x: i32, y: i32, format: PixelFormat, out: &mut [u32]) {
        out.fill(0);
        let row = Rect::new(x, y, out.len() as i32, 1);
        let Some(r) = row.intersection(Rect::new(0, 0, self.signature.width.into(), self.signature.height.into())) else { return };
        let step = 2 + usize::from(self.pixel_alpha);
        let start = self.offset + r.y as usize * self.stride + r.x as usize * step;
        let Some(pixels) = self.pixels.get(start..start + r.w as usize * step) else { return };
        for (v, p) in out[(r.x - x) as usize..].iter_mut().zip(pixels.chunks_exact(step)) {
            let color = u16::from_le_bytes([p[0], p[1]]);
            *v = match format {
                PixelFormat::Rgb332 => color::rgb332(color).into(),
                PixelFormat::Rgb565 => color.into(),
            };
            if self.signature.alpha {
                *v |= u32::from(if self.pixel_alpha { p[2] } else { 255 }) << 16;
            }
        }
    }
    pub fn cell(&self, r: Rect, format: PixelFormat) -> Result<Vec<u8>> {
        let step = 2 + usize::from(self.pixel_alpha);
        let full = Rect::new(
            0,
            0,
            self.signature.width.into(),
            self.signature.height.into(),
        );
        if r.w <= 0 || r.h <= 0 || r.w > 64 || r.h > 32 || !full.contains(r) {
            return Err("window cell bounds".into());
        }
        let mut out = Vec::with_capacity(
            r.w as usize * r.h as usize * format.bytes_per_pixel(self.signature.alpha),
        );
        for y in r.y..r.y + r.h {
            let start = (y as usize)
                .checked_mul(self.stride)
                .and_then(|n| n.checked_add(self.offset))
                .and_then(|n| n.checked_add(r.x as usize * step));
            let row = start
                .and_then(|start| {
                    start
                        .checked_add(r.w as usize * step)
                        .and_then(|end| self.pixels.get(start..end))
                })
                .ok_or("window cell storage bounds")?;
            if format == PixelFormat::Rgb565 && self.pixel_alpha == self.signature.alpha
                && (!self.signature.alpha || self.signature.opaque.is_empty())
            {
                out.extend_from_slice(row);
                continue;
            }
            for (x, p) in row.chunks_exact(step).enumerate() {
                match format {
                    PixelFormat::Rgb332 => out.push(color::rgb332(u16::from_le_bytes([p[0], p[1]]))),
                    PixelFormat::Rgb565 => out.extend_from_slice(&p[..2]),
                }
                if self.signature.alpha {
                    let opaque = self
                        .signature
                        .opaque
                        .iter()
                        .any(|o| o.contains(Rect::new(r.x + x as i32, y, 1, 1)));
                    out.push(if self.pixel_alpha && !opaque {
                        p[2]
                    } else {
                        255
                    });
                }
            }
        }
        Ok(out)
    }
    /// Whether all of the window's own pixels in `rect` are opaque.
    pub fn opaque(&self, rect: Rect) -> bool {
        let r = rect.offset(-self.x, -self.y);
        if self.signature.alpha {
            self.signature.opaque.iter().any(|o| o.contains(r))
        } else {
            Rect::new(0, 0, self.bounds().w, self.bounds().h).contains(r)
        }
    }
    /// Whether nothing behind the window shows in `rect`. A viewer with
    /// chrome-v1 draws floating windows with `round` corners.
    pub fn covers(&self, rect: Rect, round: bool) -> bool {
        let r = rect.offset(-self.x, -self.y);
        if self.glass != Glass::None {
            // The frosted parts show what lies some way under the solid ones.
            return self.solid.iter().any(|s| {
                Rect::new(s.x + FROST_REACH, s.y + FROST_REACH, s.w - 2 * FROST_REACH, s.h - 2 * FROST_REACH).contains(r)
            });
        }
        let (w, h) = (self.bounds().w, self.bounds().h);
        // A frame's lower corners and a framed window's upper ones aren't
        // round, but few cells are lost.
        let corner = |&(x, y): &(i32, i32)| Rect::new(x, y, RADIUS, RADIUS).intersection(r).is_some();
        if round && (self.floating() || self.is_frame())
            && [(0, 0), (w - RADIUS, 0), (0, h - RADIUS), (w - RADIUS, h - RADIUS)].iter().any(corner)
        {
            return false;
        }
        self.opaque(rect)
    }
}

/// How far the viewer's frosted glass gathers its colours from.
const FROST_REACH: i32 = 64;

pub fn scene_start(windows: &[Window]) -> usize {
    windows
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, w)| w.mapped && !w.minimized)
        .nth(127)
        .map_or(0, |(index, _)| index)
}

pub fn scene_windows(windows: &[Window]) -> impl DoubleEndedIterator<Item = &Window> {
    windows[scene_start(windows)..]
        .iter()
        .filter(|w| w.mapped && !w.minimized)
}

pub fn covered(windows: &[Window], index: usize, rect: Rect, viewport: Rect, round: bool) -> bool {
    let Some(rect) = rect.intersection(viewport) else {
        return true;
    };
    windows[index + 1..]
        .iter()
        .any(|w| w.mapped && !w.minimized && w.covers(rect, round))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_popup_with_a_tail_has_its_own_shape() {
        let mut w = Window::new(1, 64, 40, true);
        assert!(!w.floating(), "nothing drawn yet");
        std::sync::Arc::make_mut(&mut w.pixels).fill(255);
        assert!(w.floating());
        // Ten clear rows above, but for the tail in the middle.
        for (i, pixel) in std::sync::Arc::make_mut(&mut w.pixels)[..10 * 64 * 3].chunks_exact_mut(3).enumerate() {
            pixel.fill(if (28..36).contains(&(i % 64)) { 255 } else { 0 });
        }
        assert!(!w.floating());
        w.deep = true;
        assert!(w.floating(), "a built-in window may be clear anywhere");
    }

    #[test]
    fn round_corners_and_glass_leave_what_shows_behind_them() {
        let mut w = Window::new(1, 640, 320, false);
        (w.x, w.y) = (100, 50);
        let cell = |x: i32, y: i32| Rect::new(100 + x, 50 + y, 64, 32);
        assert!(!w.covers(cell(0, 0), true) && !w.covers(cell(576, 288), true));
        assert!(w.covers(cell(64, 0), true) && w.covers(cell(0, 32), true));
        assert!(w.covers(cell(0, 0), false) && w.opaque(cell(0, 0)));
        w.maximized = true;
        assert!(w.covers(cell(0, 0), true));
        assert!(!w.covers(cell(600, 0), true), "past its edge");
        w.glass = Glass::Light;
        assert!(!w.covers(cell(128, 128), true));
        w.solid = vec![Rect::new(0, 40, 640, 280)];
        assert!(w.covers(cell(64, 128), true) && !w.covers(cell(64, 64), true));
        assert!(!w.covers(cell(0, 128), true), "the frost beside it gathers from here");
    }

    #[test]
    fn built_in_windows_keep_their_colours_in_every_profile() {
        let mut w = Window::new(1, 2, 1, false);
        std::sync::Arc::make_mut(&mut w.pixels).copy_from_slice(&[0x34, 0x12, 0x78, 0x56]);
        let r = Rect::new(0, 0, 2, 1);
        assert_eq!(w.cell(r, w.format(PixelFormat::Rgb332)).unwrap().len(), 2);
        w.deep = true;
        assert_eq!(w.cell(r, w.format(PixelFormat::Rgb332)).unwrap(), [0x34, 0x12, 0x78, 0x56]);
        assert_eq!(w.entry(1, 1).cache_bytes(PixelFormat::Rgb332), 2 * 6);
    }
}
