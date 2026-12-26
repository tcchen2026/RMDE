// SPDX-License-Identifier: Apache-2.0
//! What the viewer has of a window. That is mostly what the window shows, and
//! then a mark says so, because a small host has no room for its pixels twice.
//! Before a window's pixels change, those that the viewer has go here.
use crate::window::{Raster, Signature, Window};
use rdproto::{cells::View, tile::PixelFormat, wire::Result};
use std::{
    borrow::Cow,
    cell::{Ref, RefCell},
    rc::{Rc, Weak},
};

/// Canonical pixels of a cell: where they are, or a copy.
#[derive(Debug)]
pub struct Pixels<'a> {
    pub(crate) bytes: Cow<'a, [u8]>,
    /// The bytes from one row to the next, and those of a row.
    pub(crate) stride: usize,
    pub(crate) line: usize,
    pub(crate) rows: usize,
}

impl<'a> Pixels<'a> {
    pub fn view(&self) -> View<'_> {
        View { bytes: &self.bytes, stride: self.stride }
    }

    pub fn row(&self, y: usize) -> &[u8] {
        &self.bytes[y * self.stride..][..self.line]
    }

    pub fn rows(&self) -> impl Iterator<Item = &[u8]> {
        (0..self.rows).map(|y| self.row(y))
    }

    /// The rows one after the other.
    pub fn joined(self) -> Cow<'a, [u8]> {
        if self.stride == self.line {
            return self.bytes;
        }
        let mut all = Vec::with_capacity(self.line * self.rows);
        self.rows().for_each(|row| all.extend_from_slice(row));
        all.into()
    }
}

impl PartialEq for Pixels<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.rows().eq(other.rows())
    }
}

#[derive(Debug, Default, PartialEq)]
enum Cell {
    /// Nothing that the host knows of.
    #[default]
    Unknown,
    /// What the window shows.
    Same,
    /// These canonical bytes.
    Other(Vec<u8>),
}

#[derive(Debug)]
pub struct Shown {
    /// The window's shape when this began.
    signature: Signature,
    format: PixelFormat,
    cells: Vec<Cell>,
    /// The cells put by before a change that isn't done.
    changing: Vec<usize>,
}

impl Shown {
    /// Whether the window still has that shape. If not, nothing holds.
    fn fits(&mut self, window: &Window) -> bool {
        if self.signature != window.signature {
            self.clear();
        }
        self.signature == window.signature
    }

    fn clear(&mut self) {
        self.cells.fill_with(Cell::default);
        self.changing.clear();
    }

    /// What the window shows in a cell, unless the viewer has the same.
    pub fn news<'a>(&self, window: &'a Window, cell: usize) -> Result<Option<Pixels<'a>>> {
        if self.cells[cell] == Cell::Same {
            return Ok(None);
        }
        let new = window.pixels(cell, self.format).ok_or("window cell storage bounds")?;
        Ok((self.pixels(window, cell).as_ref() != Some(&new)).then_some(new))
    }

    fn current(&mut self, window: &Window, cell: usize) -> bool {
        let current = matches!(self.news(window, cell), Ok(None));
        if current {
            self.cells[cell] = Cell::Same;
        }
        current
    }

    pub fn has(&self, cell: usize) -> bool {
        self.cells[cell] != Cell::Unknown
    }

    /// The cells that the viewer has something of.
    pub fn known(&self) -> impl DoubleEndedIterator<Item = usize> + '_ {
        (0..self.cells.len()).filter(|&cell| self.has(cell))
    }

    /// The viewer's pixels of a cell of this window.
    pub fn pixels<'a>(&'a self, window: &'a Window, cell: usize) -> Option<Pixels<'a>> {
        match &self.cells[cell] {
            Cell::Unknown => None,
            Cell::Same => window.pixels(cell, self.format),
            Cell::Other(bytes) => {
                let r = window.tile_rect(cell);
                let line = r.w as usize * self.format.bytes_per_pixel(self.signature.alpha);
                Some(Pixels { bytes: bytes.into(), stride: line, line, rows: r.h as usize })
            }
        }
    }
}

/// The delta base of a window, for whoever sends to the viewer.
#[derive(Debug)]
pub struct Base(Rc<RefCell<Shown>>);

impl Base {
    /// Of a viewer that has nothing yet. The window tells this one from now on
    /// before its pixels change.
    pub fn new(window: &Window, format: PixelFormat) -> Self {
        let cells = std::iter::repeat_with(Cell::default).take(window.tile_count()).collect();
        let shown = Rc::new(RefCell::new(Shown { signature: window.signature.clone(), format, cells, changing: Vec::new() }));
        *window.viewer.0.borrow_mut() = Rc::downgrade(&shown);
        Self(shown)
    }

    pub fn read(&self) -> Ref<'_, Shown> {
        self.0.borrow()
    }

    /// Whether that is the window which tells this one.
    pub fn is_of(&self, window: &Window) -> bool {
        std::ptr::eq(window.viewer.0.borrow().as_ptr(), &*self.0)
    }

    pub fn has(&self, cell: usize) -> bool {
        self.read().has(cell)
    }

    pub fn len(&self) -> usize {
        self.read().known().count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether the viewer has what the window shows in a cell.
    pub fn current(&self, window: &Window, cell: usize) -> bool {
        self.0.borrow_mut().current(window, cell)
    }

    /// The viewer gets what the window shows in a cell.
    pub fn show(&self, cell: usize) {
        self.0.borrow_mut().cells[cell] = Cell::Same;
    }

    /// The viewer gets other pixels.
    pub fn insert(&self, cell: usize, pixels: Vec<u8>) {
        self.0.borrow_mut().cells[cell] = Cell::Other(pixels);
    }

    pub fn remove(&self, cell: usize) {
        self.0.borrow_mut().cells[cell] = Cell::Unknown;
    }

    pub fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    /// The bytes of pixels that the window doesn't have.
    pub fn size(&self) -> usize {
        self.read().cells.iter().map(|cell| if let Cell::Other(bytes) = cell { bytes.len() } else { 0 }).sum()
    }
}

/// What a window knows of its viewer. Without one, nothing is put by.
#[derive(Debug, Default)]
pub(crate) struct Viewer(RefCell<Weak<RefCell<Shown>>>);

impl Viewer {
    fn with(&self, window: &Window, act: impl FnOnce(&mut Shown)) {
        if let Some(shown) = self.0.borrow().upgrade() {
            let mut shown = shown.borrow_mut();
            if shown.fits(window) {
                act(&mut shown);
            }
        }
    }

    /// Has to come before pixels of these cells change.
    pub fn before(&self, window: &Window, cells: impl Iterator<Item = usize>) {
        self.with(window, |shown| for cell in cells {
            if shown.cells[cell] == Cell::Same {
                shown.put_by(cell, window.pixels(cell, shown.format));
                shown.changing.push(cell);
            }
        });
    }

    /// Damage is often larger than what changed.
    pub fn after(&self, window: &Window) {
        self.with(window, |shown| for cell in std::mem::take(&mut shown.changing) {
            shown.current(window, cell);
        });
    }

    /// The window has a new raster in the place of `old`.
    pub fn replaced(&self, window: &Window, old: &Raster) {
        self.with(window, |shown| for cell in 0..shown.cells.len() {
            if shown.cells[cell] == Cell::Same {
                let pixels = old.pixels(&window.signature, window.tile_rect(cell), shown.format);
                if pixels != window.pixels(cell, shown.format) {
                    shown.put_by(cell, pixels);
                }
            }
        });
    }
}

impl Shown {
    fn put_by(&mut self, cell: usize, pixels: Option<Pixels>) {
        self.cells[cell] = pixels.map_or(Cell::Unknown, |pixels| Cell::Other(pixels.joined().into_owned()));
    }
}
