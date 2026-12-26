//! Defines the Row type which makes up lines in the grid.

use std::cell::OnceCell;
use std::cmp::{max, min};
use std::ops::{Index, IndexMut, Range, RangeFrom, RangeFull, RangeTo, RangeToInclusive};
use std::{ptr, slice};

#[cfg(feature = "serde")]
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::grid::GridCell;
use crate::index::Column;
use crate::term::cell::{Flags, Packed, ResetDiscriminant};

/// A row in the grid.
///
/// Most rows are in history, where nobody looks at them. Those are packed: they have no cells
/// until someone reads or writes them.
#[derive(Default, Clone, Debug)]
pub struct Row<T> {
    inner: OnceCell<Vec<T>>,

    /// The same cells in less room, and how to get them back from there.
    packed: Option<(Packed, fn(&Packed, usize) -> Vec<T>)>,

    /// Number of columns.
    len: usize,

    /// Maximum number of occupied entries.
    ///
    /// This is the upper bound on the number of elements in the row, which have been modified
    /// since the last reset. All cells after this point are guaranteed to be equal.
    pub(crate) occ: usize,
}

impl<T: PartialEq> PartialEq for Row<T> {
    fn eq(&self, other: &Self) -> bool {
        self.cells() == other.cells()
    }
}

impl<T: Default> Row<T> {
    /// Create a new terminal row.
    ///
    /// Ideally the `template` should be `Copy` in all performance sensitive scenarios.
    pub fn new(columns: usize) -> Row<T> {
        debug_assert!(columns >= 1);

        let mut inner: Vec<T> = Vec::with_capacity(columns);

        // This is a slightly optimized version of `std::vec::Vec::resize`.
        unsafe {
            let mut ptr = inner.as_mut_ptr();

            for _ in 1..columns {
                ptr::write(ptr, T::default());
                ptr = ptr.offset(1);
            }
            ptr::write(ptr, T::default());

            inner.set_len(columns);
        }

        Row::from_vec(inner, 0)
    }

    /// Create a row like [`Row::new`] that has no cells before someone uses it.
    pub fn blank(columns: usize) -> Row<T> {
        let unpack = |_: &Packed, columns| (0..columns).map(|_| T::default()).collect();
        Row { inner: OnceCell::new(), packed: Some((Packed::default(), unpack)), len: columns, occ: 0 }
    }

    /// Increase the number of columns in the row.
    #[inline]
    pub fn grow(&mut self, columns: usize) {
        if self.len >= columns {
            return;
        }

        // What isn't packed is blank.
        self.len = columns;
        if let Some(inner) = self.inner.get_mut() {
            // The last reset may have coloured the cells there are.
            self.occ = inner.len();
            inner.resize_with(columns, T::default);
        }
    }

    /// Reduce the number of columns in the row.
    ///
    /// This will return all non-empty cells that were removed.
    pub fn shrink(&mut self, columns: usize) -> Option<Vec<T>>
    where
        T: GridCell,
    {
        if self.len <= columns {
            return None;
        }

        // Only blank cells go.
        if self.inner.get().is_none() && self.occ <= columns {
            self.len = columns;
            return None;
        }

        // Split off cells for a new row.
        let mut new_row = self.cells_mut().split_off(columns);
        self.len = columns;
        let index = new_row.iter().rposition(|c| !c.is_empty()).map_or(0, |i| i + 1);
        new_row.truncate(index);

        self.occ = min(self.occ, columns);

        if new_row.is_empty() { None } else { Some(new_row) }
    }

    /// Reset all cells in the row to the `template` cell.
    #[inline]
    pub fn reset<D>(&mut self, template: &T)
    where
        T: ResetDiscriminant<D> + GridCell,
        D: PartialEq,
    {
        debug_assert!(self.len > 0);

        // Nobody needs the old cells.
        if self.inner.get().is_none() {
            *self = Row::blank(self.len);
            if T::default().discriminant() == template.discriminant() {
                return;
            }
        }

        // Mark all cells as dirty if template cell changed.
        let len = self.len;
        if self.cells()[len - 1].discriminant() != template.discriminant() {
            self.occ = len;
        }

        // Reset every dirty cell in the row.
        let occ = self.occ;
        for item in &mut self.cells_mut()[0..occ] {
            item.reset(template);
        }

        self.occ = 0;
    }
}

#[allow(clippy::len_without_is_empty)]
impl<T> Row<T> {
    #[inline]
    pub fn from_vec(vec: Vec<T>, occ: usize) -> Row<T> {
        Row { len: vec.len(), inner: OnceCell::from(vec), packed: None, occ }
    }

    #[inline]
    fn cells(&self) -> &Vec<T> {
        self.inner.get_or_init(|| match &self.packed {
            Some((packed, unpack)) => unpack(packed, self.len),
            None => Vec::new(),
        })
    }

    #[inline]
    fn cells_mut(&mut self) -> &mut Vec<T> {
        self.cells();
        if self.packed.is_some() {
            self.packed = None;
        }
        self.inner.get_mut().unwrap()
    }

    /// Hold the cells in less room until someone needs them.
    ///
    /// This returns a row that has them still. Cells that can't be packed stay here.
    pub fn pack(&mut self) -> Option<Row<T>>
    where
        T: GridCell,
    {
        let occ = self.occ;
        if self.packed.is_none() {
            let (packed, occ) = T::pack(self.inner.get()?, occ)?;
            self.packed = Some((packed, T::unpack));
            self.occ = occ;
        }
        self.inner.take().map(|cells| Row::from_vec(cells, occ))
    }

    /// Check if the row has no cells now.
    pub fn is_packed(&self) -> bool {
        self.inner.get().is_none()
    }

    /// Check if the next row goes on with this one.
    #[inline]
    pub(crate) fn is_wrapped(&self) -> bool
    where
        T: GridCell,
    {
        // The last cell says so, unless it was blank when the row was packed.
        let blank = self.len == 0 || self.inner.get().is_none() && self.occ < self.len;
        !blank && self.cells()[self.len - 1].flags().contains(Flags::WRAPLINE)
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn last(&self) -> Option<&T> {
        self.cells().last()
    }

    #[inline]
    pub fn last_mut(&mut self) -> Option<&mut T> {
        self.occ = self.len;
        self.cells_mut().last_mut()
    }

    #[inline]
    pub fn append(&mut self, vec: &mut Vec<T>)
    where
        T: GridCell,
    {
        self.occ += vec.len();
        self.cells_mut().append(vec);
        self.len = self.cells().len();
    }

    #[inline]
    pub fn append_front(&mut self, mut vec: Vec<T>) {
        self.occ += vec.len();

        vec.append(self.cells_mut());
        self.len = vec.len();
        self.inner = OnceCell::from(vec);
    }

    /// Check if all cells in the row are empty.
    #[inline]
    pub fn is_clear(&self) -> bool
    where
        T: GridCell,
    {
        self.cells().iter().all(GridCell::is_empty)
    }

    #[inline]
    pub fn front_split_off(&mut self, at: usize) -> Vec<T> {
        self.occ = self.occ.saturating_sub(at);

        let mut split = self.cells_mut().split_off(at);
        std::mem::swap(&mut split, self.cells_mut());
        self.len = self.cells().len();
        split
    }
}

impl<'a, T> IntoIterator for &'a Row<T> {
    type IntoIter = slice::Iter<'a, T>;
    type Item = &'a T;

    #[inline]
    fn into_iter(self) -> slice::Iter<'a, T> {
        self.cells().iter()
    }
}

impl<'a, T> IntoIterator for &'a mut Row<T> {
    type IntoIter = slice::IterMut<'a, T>;
    type Item = &'a mut T;

    #[inline]
    fn into_iter(self) -> slice::IterMut<'a, T> {
        self.occ = self.len();
        self.cells_mut().iter_mut()
    }
}

impl<T> Index<Column> for Row<T> {
    type Output = T;

    #[inline]
    fn index(&self, index: Column) -> &T {
        &self.cells()[index.0]
    }
}

impl<T> IndexMut<Column> for Row<T> {
    #[inline]
    fn index_mut(&mut self, index: Column) -> &mut T {
        self.occ = max(self.occ, *index + 1);
        &mut self.cells_mut()[index.0]
    }
}

impl<T> Index<Range<Column>> for Row<T> {
    type Output = [T];

    #[inline]
    fn index(&self, index: Range<Column>) -> &[T] {
        &self.cells()[(index.start.0)..(index.end.0)]
    }
}

impl<T> IndexMut<Range<Column>> for Row<T> {
    #[inline]
    fn index_mut(&mut self, index: Range<Column>) -> &mut [T] {
        self.occ = max(self.occ, *index.end);
        &mut self.cells_mut()[(index.start.0)..(index.end.0)]
    }
}

impl<T> Index<RangeTo<Column>> for Row<T> {
    type Output = [T];

    #[inline]
    fn index(&self, index: RangeTo<Column>) -> &[T] {
        &self.cells()[..(index.end.0)]
    }
}

impl<T> IndexMut<RangeTo<Column>> for Row<T> {
    #[inline]
    fn index_mut(&mut self, index: RangeTo<Column>) -> &mut [T] {
        self.occ = max(self.occ, *index.end);
        &mut self.cells_mut()[..(index.end.0)]
    }
}

impl<T> Index<RangeFrom<Column>> for Row<T> {
    type Output = [T];

    #[inline]
    fn index(&self, index: RangeFrom<Column>) -> &[T] {
        &self.cells()[(index.start.0)..]
    }
}

impl<T> IndexMut<RangeFrom<Column>> for Row<T> {
    #[inline]
    fn index_mut(&mut self, index: RangeFrom<Column>) -> &mut [T] {
        self.occ = self.len();
        &mut self.cells_mut()[(index.start.0)..]
    }
}

impl<T> Index<RangeFull> for Row<T> {
    type Output = [T];

    #[inline]
    fn index(&self, _: RangeFull) -> &[T] {
        &self.cells()[..]
    }
}

impl<T> IndexMut<RangeFull> for Row<T> {
    #[inline]
    fn index_mut(&mut self, _: RangeFull) -> &mut [T] {
        self.occ = self.len();
        &mut self.cells_mut()[..]
    }
}

impl<T> Index<RangeToInclusive<Column>> for Row<T> {
    type Output = [T];

    #[inline]
    fn index(&self, index: RangeToInclusive<Column>) -> &[T] {
        &self.cells()[..=(index.end.0)]
    }
}

impl<T> IndexMut<RangeToInclusive<Column>> for Row<T> {
    #[inline]
    fn index_mut(&mut self, index: RangeToInclusive<Column>) -> &mut [T] {
        self.occ = max(self.occ, *index.end + 1);
        &mut self.cells_mut()[..=(index.end.0)]
    }
}

#[cfg(feature = "serde")]
#[derive(Serialize, Deserialize)]
#[serde(rename = "Row")]
struct Cells<V> {
    inner: V,
    occ: usize,
}

#[cfg(feature = "serde")]
impl<T: Serialize> Serialize for Row<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Cells { inner: self.cells(), occ: self.occ }.serialize(serializer)
    }
}

#[cfg(feature = "serde")]
impl<'de, T: Deserialize<'de>> Deserialize<'de> for Row<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Cells::deserialize(deserializer).map(|Cells { inner, occ }| Row::from_vec(inner, occ))
    }
}
