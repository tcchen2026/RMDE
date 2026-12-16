// SPDX-License-Identifier: Apache-2.0
use rdproto::{color, scene::{Entry, Glass}, tile::PixelFormat, wire::Result};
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
    pub glass: Glass,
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
            shadow: false,
            frame: false,
            glass: Glass::None,
        }
    }
    /// shadow-v1: every window casts a shadow except the taskbar, maximized
    /// and full-screen windows, and frames, whose window's shadow covers them.
    pub fn casts_shadow(&self) -> bool {
        !self.maximized
            && !self.fullscreen
            && !matches!(self.app_id.as_str(), "shell:taskbar" | "shell:frame" | "shell:snap")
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
    pub fn opaque_covers(&self, rect: Rect) -> bool {
        // The viewer needs the changing backdrop of every frosted region.
        if self.glass != Glass::None && rect.y < self.y + 1 + self.glass.height(self.bounds().h) {
            return false;
        }
        if !self.signature.alpha {
            self.bounds().contains(rect)
        } else {
            self.signature
                .opaque
                .iter()
                .any(|r| r.offset(self.x, self.y).contains(rect))
        }
    }
}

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

pub fn covered(windows: &[Window], index: usize, rect: Rect, viewport: Rect) -> bool {
    let Some(rect) = rect.intersection(viewport) else {
        return true;
    };
    windows[index + 1..]
        .iter()
        .any(|w| w.mapped && !w.minimized && w.opaque_covers(rect))
}
