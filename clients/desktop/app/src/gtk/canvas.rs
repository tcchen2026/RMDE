// SPDX-License-Identifier: Apache-2.0
//! The remote desktop as a grid of tile textures: a repaint copies and
//! uploads only the tiles whose pixels changed. 1:1 is in device pixels, so
//! a HiDPI screen shows the desktop unscaled. Fit scales it into the
//! widget, letterboxed.
use gtk::{gdk, glib, graphene, prelude::*, subclass::prelude::*};
use gtk4 as gtk;
use rdcore::Frame;

/// 64 KB per tile, 135 tiles at 1920x1080. A typed character usually
/// changes one tile; the core composes in 64x64 blocks.
const TILE: u32 = 128;

#[derive(Default)]
pub struct Tiles {
    width: u32,
    height: u32,
    /// Row-major. A tile's bytes back its texture, `4 * width` per row.
    tiles: Vec<Option<(glib::Bytes, gdk::Texture)>>,
}

/// Tiles copied under the core's lock; `apply` makes them textures.
pub struct Changes {
    width: u32,
    height: u32,
    tiles: Vec<(usize, Vec<u8>)>,
}

/// A tile's origin and size.
fn tile(width: u32, height: u32, index: usize) -> (u32, u32, usize, usize) {
    let cols = width.div_ceil(TILE) as usize;
    let (x, y) = ((index % cols) as u32 * TILE, (index / cols) as u32 * TILE);
    (
        x,
        y,
        TILE.min(width - x) as usize,
        TILE.min(height - y) as usize,
    )
}

mod imp {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[derive(Default)]
    pub struct Canvas {
        pub tiles: RefCell<Tiles>,
        pub fit: Cell<bool>,
        pub center: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Canvas {
        const NAME: &'static str = "RdeclientCanvas";
        type Type = super::Canvas;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Canvas {}

    impl WidgetImpl for Canvas {
        /// 1:1 needs the desktop's size in logical pixels; fit may shrink.
        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let tiles = self.tiles.borrow();
            let length = match orientation {
                gtk::Orientation::Horizontal => tiles.width,
                _ => tiles.height,
            };
            let natural = (f64::from(length) / self.obj().device_scale()).ceil() as i32;
            (if self.fit.get() { 0 } else { natural }, natural, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let Some((scale, left, top)) = self.obj().placement() else {
                return;
            };
            let tiles = self.tiles.borrow();
            snapshot.save();
            snapshot.translate(&graphene::Point::new(left as f32, top as f32));
            snapshot.scale(scale as f32, scale as f32);
            for (index, entry) in tiles.tiles.iter().enumerate() {
                let Some((_, texture)) = entry else {
                    continue;
                };
                let (x, y, width, height) = tile(tiles.width, tiles.height, index);
                let bounds = graphene::Rect::new(x as f32, y as f32, width as f32, height as f32);
                snapshot.append_texture(texture, &bounds);
            }
            snapshot.restore();
        }
    }
}

glib::wrapper! {
    pub struct Canvas(ObjectSubclass<imp::Canvas>)
        @extends gtk::Widget,
        @implements gtk::Buildable, gtk::ConstraintTarget;
}

impl Canvas {
    pub fn new(fit: bool) -> Self {
        let canvas: Self = glib::Object::new();
        canvas.imp().fit.set(fit);
        // A new scale changes the logical size of 1:1.
        canvas.connect_scale_factor_notify(|canvas| canvas.queue_resize());
        canvas
    }

    /// Device pixels per logical pixel; fractional on some Wayland screens.
    pub fn device_scale(&self) -> f64 {
        if gtk::minor_version() >= 12 {
            if let Some(surface) = self.native().and_then(|native| native.surface()) {
                return surface.property("scale");
            }
        }
        f64::from(self.scale_factor())
    }

    pub fn desktop_size(&self) -> (u32, u32) {
        let tiles = self.imp().tiles.borrow();
        (tiles.width, tiles.height)
    }

    pub fn set_fit(&self, fit: bool) {
        self.imp().fit.set(fit);
        self.queue_resize();
    }

    /// Centres a desktop smaller than the widget, as full screen does.
    pub fn set_center(&self, center: bool) {
        self.imp().center.set(center);
        self.queue_draw();
    }

    /// Logical pixels per desktop pixel, and the desktop's offset.
    fn placement(&self) -> Option<(f64, f64, f64)> {
        let imp = self.imp();
        let (width, height) = self.desktop_size();
        if width == 0 {
            return None;
        }
        let (dw, dh) = (f64::from(width), f64::from(height));
        let (w, h) = (f64::from(self.width()), f64::from(self.height()));
        let device = self.device_scale();
        let fit = imp.fit.get();
        let scale = if fit {
            (w / dw).min(h / dh)
        } else {
            1.0 / device
        };
        // Whole device pixels keep 1:1 exact.
        let offset = |space: f64, length: f64| {
            if fit || imp.center.get() {
                (((space - length * scale) / 2.0).max(0.0) * device).floor() / device
            } else {
                0.0
            }
        };
        Some((scale, offset(w, dw), offset(h, dh)))
    }

    /// Widget to desktop coordinates.
    pub fn desktop_point(&self, x: f64, y: f64) -> (i32, i32) {
        let Some((scale, left, top)) = self.placement() else {
            return (0, 0);
        };
        (
            ((x - left) / scale).floor() as i32,
            ((y - top) / scale).floor() as i32,
        )
    }

    /// Desktop to widget coordinates, for the input method's cursor.
    pub fn widget_rect(&self, (x, y, w, h): (i32, i32, i32, i32)) -> Option<(i32, i32, i32, i32)> {
        let (scale, left, top) = self.placement()?;
        let at = |v: i32, offset: f64| (offset + f64::from(v) * scale).floor() as i32;
        let length = |v: i32| ((f64::from(v) * scale).ceil() as i32).max(1);
        Some((at(x, left), at(y, top), length(w), length(h)))
    }

    /// Runs under the core's lock, so it only copies: the tiles in the
    /// dirty rectangle whose pixels differ from the shown ones.
    pub fn changes(&self, frame: &Frame) -> Option<Changes> {
        let dirty = frame.dirty?;
        let tiles = self.imp().tiles.borrow();
        let resized = (tiles.width, tiles.height) != (frame.width, frame.height);
        let cols = frame.width.div_ceil(TILE);
        let (columns, rows) = if resized {
            (0..cols, 0..frame.height.div_ceil(TILE))
        } else if dirty.width == 0 || dirty.height == 0 {
            return None;
        } else {
            (
                dirty.x / TILE..(dirty.x + dirty.width).div_ceil(TILE),
                dirty.y / TILE..(dirty.y + dirty.height).div_ceil(TILE),
            )
        };
        let mut changed = Vec::new();
        for row in rows {
            for col in columns.clone() {
                let index = (row * cols + col) as usize;
                let (x, y, width, height) = tile(frame.width, frame.height, index);
                let line = width * 4;
                let source = |r: usize| {
                    let start = (y as usize + r) * frame.stride + x as usize * 4;
                    &frame.bgra[start..start + line]
                };
                let shown = if resized {
                    None
                } else {
                    tiles.tiles[index].as_ref()
                };
                if shown.is_some_and(|(bytes, _)| {
                    (0..height).all(|r| bytes[r * line..(r + 1) * line] == *source(r))
                }) {
                    continue;
                }
                let mut pixels = Vec::with_capacity(line * height);
                for r in 0..height {
                    pixels.extend_from_slice(source(r));
                }
                changed.push((index, pixels));
            }
        }
        Some(Changes {
            width: frame.width,
            height: frame.height,
            tiles: changed,
        })
    }

    pub fn apply(&self, changes: Changes) {
        let mut tiles = self.imp().tiles.borrow_mut();
        let resized = (tiles.width, tiles.height) != (changes.width, changes.height);
        if resized {
            let count = changes.width.div_ceil(TILE) * changes.height.div_ceil(TILE);
            *tiles = Tiles {
                width: changes.width,
                height: changes.height,
                tiles: vec![None; count as usize],
            };
        }
        for (index, pixels) in changes.tiles {
            let (_, _, width, height) = tile(changes.width, changes.height, index);
            let bytes = glib::Bytes::from_owned(pixels);
            let texture = gdk::MemoryTexture::new(
                width as i32,
                height as i32,
                gdk::MemoryFormat::B8g8r8a8Premultiplied,
                &bytes,
                width * 4,
            );
            tiles.tiles[index] = Some((bytes, texture.upcast()));
        }
        drop(tiles);
        if resized {
            self.queue_resize();
        }
        self.queue_draw();
    }
}
