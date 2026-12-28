// SPDX-License-Identifier: Apache-2.0
use crate::shown::{Pixels, Viewer};
use rdproto::{color, scene::{Entry, Glass, RADIUS}, tile::PixelFormat, wire::Result};
use std::{borrow::Cow, collections::BTreeSet, ops::{Deref, DerefMut}, sync::Arc};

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

impl Signature {
    pub fn cells(&self) -> usize {
        usize::from(self.width).div_ceil(64) * usize::from(self.height).div_ceil(32)
    }
}

/// Where a window's pixels are: RGB565, with A8 after it if `alpha`.
#[derive(Clone, Debug, Default)]
pub struct Raster {
    /// Its own, or those of its surface.
    pub pixels: Arc<Vec<u8>>,
    /// From one row to the next, and where the window begins.
    pub stride: usize,
    pub offset: usize,
    pub alpha: bool,
    /// Whether its alpha is 255 wherever the window is opaque.
    pub solid: bool,
}

impl Raster {
    /// A blank buffer for a window of this size.
    pub fn own(width: u16, height: u16, alpha: bool) -> Self {
        let stride = usize::from(width) * (2 + usize::from(alpha));
        Self { pixels: Arc::new(vec![0; usize::from(height) * stride]), stride, offset: 0, alpha, solid: false }
    }

    fn step(&self) -> usize {
        2 + usize::from(self.alpha)
    }

    /// Some pixels of a row from (x, y) on, as they are.
    pub fn raw(&self, x: i32, y: i32, count: usize) -> Option<&[u8]> {
        let start = (y as usize).checked_mul(self.stride)?.checked_add(self.offset)?.checked_add(x as usize * self.step())?;
        self.pixels.get(start..start.checked_add(count * self.step())?)
    }

    /// Whether they are the canonical bytes of a window of this shape.
    fn canonical(&self, shape: &Signature, format: PixelFormat) -> bool {
        format == PixelFormat::Rgb565 && self.alpha == shape.alpha && (!shape.alpha || self.solid || shape.opaque.is_empty())
    }

    /// Reads the canonical bytes of some pixels of a row from (x, y) on. None
    /// if there are no such pixels.
    fn read(&self, shape: &Signature, x: i32, y: i32, format: PixelFormat, out: &mut [u8]) -> Option<()> {
        let to = format.bytes_per_pixel(shape.alpha);
        let pixels = self.raw(x, y, out.len() / to)?;
        if self.canonical(shape, format) {
            out.copy_from_slice(pixels);
            return Some(());
        }
        // In the low profile nearly all come this way, so this loop is tight.
        if format == PixelFormat::Rgb332 && !self.alpha && !shape.alpha {
            for (out, &pixel) in out.iter_mut().zip(pixels.as_chunks().0) {
                *out = color::rgb332(u16::from_le_bytes(pixel));
            }
            return Some(());
        }
        for ((x, p), out) in (x..).zip(pixels.chunks_exact(self.step())).zip(out.chunks_exact_mut(to)) {
            match format {
                PixelFormat::Rgb332 => out[0] = color::rgb332(u16::from_le_bytes([p[0], p[1]])),
                PixelFormat::Rgb565 => out[..2].copy_from_slice(&p[..2]),
            }
            if shape.alpha {
                let solid = !self.alpha || shape.opaque.iter().any(|o| o.contains(Rect::new(x, y, 1, 1)));
                out[to - 1] = if solid { 255 } else { p[2] };
            }
        }
        Some(())
    }

    /// The canonical pixels of a cell.
    pub(crate) fn pixels(&self, shape: &Signature, r: Rect, format: PixelFormat) -> Option<Pixels<'_>> {
        let (line, rows) = (r.w as usize * format.bytes_per_pixel(shape.alpha), r.h as usize);
        if self.canonical(shape, format) {
            self.raw(r.x, r.y + r.h - 1, r.w as usize)?;
            let start = r.y as usize * self.stride + self.offset + r.x as usize * self.step();
            let bytes = &self.pixels[start..][..(rows - 1) * self.stride + line];
            return Some(Pixels { bytes: Cow::Borrowed(bytes), stride: self.stride, line, rows });
        }
        let mut bytes = vec![0; line * rows];
        for (y, row) in (r.y..).zip(bytes.chunks_exact_mut(line)) {
            self.read(shape, r.x, y, format, row)?;
        }
        Some(Pixels { bytes: Cow::Owned(bytes), stride: line, line, rows })
    }

    fn is(&self, other: &Self) -> bool {
        let shape = |r: &Self| (r.stride, r.offset, r.alpha, r.solid);
        Arc::ptr_eq(&self.pixels, &other.pixels) && shape(self) == shape(other)
    }
}

#[derive(Debug)]
pub struct Window {
    pub key: u64,
    pub signature: Signature,
    pub x: i32,
    pub y: i32,
    /// Its pixels, which change by `show`, `release` and `change` only: the
    /// viewer has to keep its own.
    raster: Raster,
    released: bool,
    pub(crate) viewer: Viewer,
    pub(crate) capture: Option<Arc<crate::surface::PixelCharge>>,
    pub(crate) capture_blocked: bool,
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
            raster: Raster::own(width, height, alpha),
            released: false,
            viewer: Viewer::default(),
            capture: None,
            capture_blocked: false,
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
        self.signature.cells()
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
        if !self.signature.alpha || !self.raster.alpha {
            return false;
        }
        let (right, bottom) = (usize::from(self.signature.width) - 1, usize::from(self.signature.height) - 1);
        let clear = |x: usize, y: usize| {
            self.raster.raw(x as i32, y as i32, 1).is_some_and(|pixel| pixel[2] < 64)
        };
        (1..4).any(|i| {
            let (x, y) = (right * i / 4, bottom * i / 4);
            clear(x, 0) || clear(x, bottom) || clear(0, y) || clear(right, y)
        })
    }
    /// The cells that a part of the window is in.
    pub fn cells(&self, part: Rect) -> impl Iterator<Item = usize> {
        let (width, height) = (i32::from(self.signature.width), i32::from(self.signature.height));
        let r = part.intersection(Rect::new(0, 0, width, height)).unwrap_or(Rect::new(0, 0, 0, 0));
        let (left, right) = (r.x as usize / 64, ((r.x + r.w) as usize).div_ceil(64));
        let (top, bottom) = (r.y as usize / 32, ((r.y + r.h) as usize).div_ceil(32));
        let cols = (width as usize).div_ceil(64);
        (top..bottom).flat_map(move |y| (left..right).map(move |x| y * cols + x))
    }

    pub fn raster(&self) -> &Raster {
        &self.raster
    }

    /// Takes these pixels, now that `signature` is that of the window.
    pub fn show(&mut self, raster: Raster) {
        let mut old = std::mem::replace(&mut self.raster, raster);
        let released = std::mem::take(&mut self.released);
        if released {
            // The surface gave back its buffer, possibly with another crop.
            // Damaged cells were saved before the write. For every other
            // cell the old mapping still reads the viewer's pixels.
            old.pixels = self.raster.pixels.clone();
        }
        if !old.is(&self.raster) {
            self.viewer.replaced(self, &old);
        }
        if released {
            self.viewer.after(self);
        }
    }

    /// Gives its pixels back to the surface, which only changes these parts of
    /// its buffer before `show` has them again.
    pub(crate) fn release(&mut self, parts: &[Rect]) {
        let Raster { stride, offset, .. } = self.raster;
        let (x, y) = ((offset % stride / self.raster.step()) as i32, (offset / stride) as i32);
        self.viewer.before(self, parts.iter().flat_map(|part| self.cells(part.offset(-x, -y))));
        self.raster.pixels = Arc::default();
        self.released = true;
    }

    /// Lends out its own pixels, of which these parts may change.
    pub fn change(&mut self, parts: &[Rect]) -> Change<'_> {
        self.viewer.before(self, parts.iter().flat_map(|part| self.cells(*part)));
        Change(self)
    }

    /// The canonical pixels of a cell.
    pub(crate) fn pixels(&self, cell: usize, format: PixelFormat) -> Option<Pixels<'_>> {
        self.raster.pixels(&self.signature, self.tile_rect(cell), format)
    }

    /// Fills in the canonical bytes of the pixels from (x, y) on to the right,
    /// and zeros outside the window.
    pub(crate) fn row(&self, x: i32, y: i32, format: PixelFormat, out: &mut [u8]) {
        out.fill(0);
        let size = format.bytes_per_pixel(self.signature.alpha);
        let row = Rect::new(x, y, (out.len() / size) as i32, 1);
        let Some(r) = row.intersection(Rect::new(0, 0, self.signature.width.into(), self.signature.height.into())) else { return };
        self.raster.read(&self.signature, r.x, r.y, format, &mut out[(r.x - x) as usize * size..][..r.w as usize * size]);
    }
    pub fn cell(&self, r: Rect, format: PixelFormat) -> Result<Vec<u8>> {
        let full = Rect::new(0, 0, self.signature.width.into(), self.signature.height.into());
        if r.w <= 0 || r.h <= 0 || r.w > 64 || r.h > 32 || !full.contains(r) {
            return Err("window cell bounds".into());
        }
        Ok(self.raster.pixels(&self.signature, r, format).ok_or("window cell storage bounds")?.joined().into_owned())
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

/// A window's own pixels while they change.
pub struct Change<'a>(&'a mut Window);

impl Deref for Change<'_> {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.0.raster.pixels
    }
}

impl DerefMut for Change<'_> {
    fn deref_mut(&mut self) -> &mut [u8] {
        Arc::make_mut(&mut self.0.raster.pixels).as_mut_slice()
    }
}

impl Drop for Change<'_> {
    fn drop(&mut self) {
        self.0.viewer.after(self.0);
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
        let whole = [Rect::new(0, 0, 64, 40)];
        w.change(&whole).fill(255);
        assert!(w.floating());
        // Ten clear rows above, but for the tail in the middle.
        for (i, pixel) in w.change(&whole)[..10 * 64 * 3].chunks_exact_mut(3).enumerate() {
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
        let r = Rect::new(0, 0, 2, 1);
        w.change(&[r]).copy_from_slice(&[0x34, 0x12, 0x78, 0x56]);
        assert_eq!(w.cell(r, w.format(PixelFormat::Rgb332)).unwrap().len(), 2);
        w.deep = true;
        assert_eq!(w.cell(r, w.format(PixelFormat::Rgb332)).unwrap(), [0x34, 0x12, 0x78, 0x56]);
        assert_eq!(w.entry(1, 1).cache_bytes(PixelFormat::Rgb332), 2 * 6);
    }
}
