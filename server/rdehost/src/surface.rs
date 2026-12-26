// SPDX-License-Identifier: Apache-2.0
use crate::window::{Raster, Rect, Signature, Window};
use rdproto::color;
use smithay::{
    reexports::wayland_server::{
        backend::ObjectId,
        protocol::{wl_shm, wl_surface::WlSurface},
        Resource,
    },
    utils::{Logical, Rectangle, Size, Transform},
    wayland::{
        compositor::{
            self, BufferAssignment, Damage, RectangleKind, RegionAttributes, SubsurfaceCachedState,
            SurfaceAttributes, TraversalAction,
        },
        shell::xdg::SurfaceCachedState,
        shm::with_buffer_contents,
        viewporter::{ensure_viewport_valid, ViewportCachedState},
    },
};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Debug)]
pub(crate) struct PixelBudget {
    used: usize,
    limit: usize,
    blocked: bool,
    freed: bool,
    notice: Option<Instant>,
}
impl Default for PixelBudget {
    fn default() -> Self {
        Self {
            used: 0,
            limit: crate::config::pixel_budget(),
            blocked: false,
            freed: false,
            notice: None,
        }
    }
}
impl PixelBudget {
    pub(crate) fn set_limit(&mut self, limit: usize) {
        self.limit = limit;
    }
    pub(crate) fn take_freed(&mut self) -> bool {
        std::mem::take(&mut self.freed)
    }
    pub(crate) fn notice(&mut self, now: Instant) -> bool {
        let blocked = std::mem::take(&mut self.blocked);
        if blocked
            && self
                .notice
                .is_none_or(|last| now.duration_since(last) >= Duration::from_secs(60))
        {
            self.notice = Some(now);
            true
        } else {
            false
        }
    }
}

#[derive(Debug)]
pub(crate) struct PixelCharge {
    budget: Arc<Mutex<PixelBudget>>,
    bytes: usize,
}
impl PixelCharge {
    fn reserve(budget: &Arc<Mutex<PixelBudget>>, bytes: usize) -> Option<Arc<Self>> {
        {
            let mut usage = budget.lock().unwrap();
            if bytes > usage.limit.saturating_sub(usage.used) {
                usage.blocked = true;
                return None;
            }
            usage.used += bytes;
        }
        Some(Arc::new(Self {
            budget: budget.clone(),
            bytes,
        }))
    }
}
impl Drop for PixelCharge {
    fn drop(&mut self) {
        let mut budget = self.budget.lock().unwrap();
        budget.used -= self.bytes;
        budget.freed = true;
    }
}

#[derive(Clone, Default)]
pub struct Image {
    pixels: Arc<Vec<u8>>,
    charge: Option<Arc<PixelCharge>>,
    width: usize,
    height: usize,
    /// Its pixels have no alpha. If `seen`, then only because all that the app
    /// has drawn is opaque.
    xrgb: bool,
    seen: bool,
    cursor: bool,
    scale: i32,
    transform: Transform,
    src: (f64, f64, f64, f64),
    size: (i32, i32),
    opaque: Option<RegionAttributes>,
    input: Option<RegionAttributes>,
    dirty: Vec<Rect>,
    missed: bool,
}

type SurfaceImage = Mutex<Arc<Image>>;
type TreeLayout = Mutex<Vec<(ObjectId, Rect)>>;

pub fn initialize(surface: &WlSurface) {
    compositor::with_states(surface, |s| {
        s.data_map
            .insert_if_missing(|| SurfaceImage::new(Arc::new(Image::default())));
        s.data_map.insert_if_missing(TreeLayout::default);
    });
}

pub(crate) fn acquire(
    root: &WlSurface,
    mut window: Option<&mut Window>,
    budget: &Arc<Mutex<PixelBudget>>,
) -> bool {
    let managed = window.is_some();
    let (has_role, cursor) = compositor::with_states(root, |s| (s.role.is_some(),
        s.role == Some("cursor_image")));
    let mut captured = true;
    let mut surfaces = 0;
    compositor::with_surface_tree_upward(
        root,
        (),
        |_, _, _| TraversalAction::DoChildren(()),
        |_, _, _| surfaces += 1,
        |_, _, _| true,
    );
    compositor::with_surface_tree_upward(
        root,
        (),
        |_, _, _| TraversalAction::DoChildren(()),
        |surface, states, _| {
            let Some(storage) = states.data_map.get::<SurfaceImage>() else {
                return;
            };
            let mut storage = storage.lock().unwrap();
            let image = Arc::make_mut(&mut storage);
            let mut cached = states.cached_state.get::<SurfaceAttributes>();
            let attrs = cached.current();
            let damage = std::mem::take(&mut attrs.damage);
            let old_mapping = image.mapping();
            let (source, destination) = {
                let mut viewport = states.cached_state.get::<ViewportCachedState>();
                let vp = viewport.current();
                (vp.src, vp.size())
            };
            let update_size = |image: &mut Image| -> Result<(), &'static str> {
                image.scale = attrs.buffer_scale.max(1);
                image.transform = attrs.buffer_transform.into();
                let transformed = image
                    .transform
                    .transform_size((image.width as i32, image.height as i32).into());
                let logical: Size<i32, Logical> = transformed / image.scale;
                if !ensure_viewport_valid(states, logical) {
                    return Err("invalid viewport");
                }
                image.src = source
                    .map(|r| (r.loc.x, r.loc.y, r.size.w, r.size.h))
                    .unwrap_or((0.0, 0.0, logical.w as f64, logical.h as f64));
                image.size = destination
                    .map(|s| (s.w, s.h))
                    .unwrap_or_else(|| (image.src.2 as i32, image.src.3 as i32));
                if image.size.0 <= 0 || image.size.1 <= 0 {
                    return Err("empty viewport");
                }
                Ok(())
            };
            match attrs.buffer.take() {
                Some(BufferAssignment::Removed) => {
                    *image = Image::default();
                    return;
                }
                Some(BufferAssignment::NewBuffer(buffer)) => {
                    if !has_role || states.role.is_none() {
                        buffer.release();
                        return;
                    }
                    let result = with_buffer_contents(
                        &buffer,
                        |ptr, len, spec| -> Result<(), &'static str> {
                            if spec.width <= 0
                                || spec.height <= 0
                                || spec.width > 8192
                                || spec.height > 8192
                                || spec.stride < spec.width * 4
                                || spec.offset < 0
                            {
                                return Err("invalid SHM dimensions");
                            }
                            let (width, height, stride, offset) = (
                                spec.width as usize,
                                spec.height as usize,
                                spec.stride as usize,
                                spec.offset as usize,
                            );
                            let end = (height - 1)
                                .checked_mul(stride)
                                .and_then(|n| n.checked_add(width * 4))
                                .and_then(|n| n.checked_add(offset));
                            if end.is_none_or(|n| n > len) {
                                return Err("SHM bounds");
                            }
                            if !matches!(
                                spec.format,
                                wl_shm::Format::Argb8888 | wl_shm::Format::Xrgb8888
                            ) {
                                return Err("unsupported SHM format");
                            }
                            let full = Rect::new(0, 0, width as i32, height as i32);
                            let plain = attrs.buffer_scale == 1
                                && attrs.buffer_transform == Transform::Normal.into()
                                && source.is_none_or(|r| {
                                    r.loc.x == 0.0
                                        && r.loc.y == 0.0
                                        && r.size.w == width as f64
                                        && r.size.h == height as f64
                                })
                                && destination
                                    .is_none_or(|s| s.w == width as i32 && s.h == height as i32);
                            let mut next = Image { width, height, ..Image::default() };
                            update_size(&mut next)?;
                            let mapping = next.mapping();
                            let same = (image.width, image.height, image.cursor) == (width, height, cursor)
                                && !image.pixels.is_empty();
                            let mut rects: Vec<_> = if same && !image.missed {
                                damage
                                    .iter()
                                    .filter_map(|d| match d {
                                        Damage::Buffer(r) => {
                                            Rect::new(r.loc.x, r.loc.y, r.size.w, r.size.h)
                                                .intersection(full)
                                        }
                                        Damage::Surface(r) => mapping.to_buffer(Rect::new(
                                            r.loc.x, r.loc.y, r.size.w, r.size.h,
                                        )),
                                    })
                                    .collect()
                            } else {
                                vec![full]
                            };
                            // Toolkits send alpha for windows that have none. Some say so,
                            // others just don't show any. Once a window does, it keeps it
                            // for as long as it has this size.
                            let solid = if plain && !cursor { opaque_parts(&attrs.opaque_region, full) } else { vec![] };
                            let declared = spec.format == wl_shm::Format::Xrgb8888 || solid.iter().any(|r| r.contains(full));
                            let shows_none = |parts: &[Rect]| parts.iter().all(|r| (r.y..r.y + r.h).all(|y| {
                                let first = offset + y as usize * stride + r.x as usize * 4 + 3;
                                // Smithay guards this mapping until the buffer is released.
                                (0..r.w as usize).fold(255, |all, x| all & unsafe { ptr.add(first + x * 4).read() }) == 255
                            }));
                            let xrgb = declared || !cursor && if same && (image.seen || !image.xrgb) {
                                image.seen && shows_none(&rects)
                            } else {
                                shows_none(&[full])
                            };
                            let step = if cursor { 4 } else if xrgb { 2 } else { 3 };
                            let bytes = width * height * step;
                            let resized = !same || image.xrgb != xrgb;
                            if resized {
                                rects = vec![full];
                            }
                            let shared = window
                                .as_ref()
                                .is_some_and(|w| Arc::ptr_eq(&w.raster().pixels, &image.pixels));
                            let direct = surfaces == 1 && plain;
                            if resized || (shared && !direct) {
                                let Some(charge) = PixelCharge::reserve(budget, bytes) else {
                                    image.missed = true;
                                    captured = false;
                                    return Ok(());
                                };
                                image.charge = Some(charge);
                                image.pixels = Arc::new(if resized {
                                    vec![0; bytes]
                                } else {
                                    image.pixels.as_ref().clone()
                                });
                            }
                            image.width = width;
                            image.height = height;
                            image.xrgb = xrgb;
                            image.seen = xrgb && !declared;
                            image.cursor = cursor;
                            image.missed = false;
                            update_size(image)?;
                            // Release the shared window view before an in-place update.
                            if let Some(window) = window.as_deref_mut().filter(|w| Arc::ptr_eq(&w.raster().pixels, &image.pixels)) {
                                window.release(&rects);
                                window.capture = None;
                            }
                            let pixels = Arc::make_mut(&mut image.pixels);
                            for rect in rects {
                                for y in rect.y as usize..(rect.y + rect.h) as usize {
                                    for x in rect.x as usize..(rect.x + rect.w) as usize {
                                        let src = offset + y * stride + x * 4;
                                        let dst = (y * width + x) * step;
                                        // Smithay guards this mapping until the buffer is released.
                                        let p = unsafe {
                                            ptr.add(src).cast::<[u8; 4]>().read_unaligned()
                                        };
                                        if cursor {
                                            pixels[dst..dst+4].copy_from_slice(&[p[0],p[1],p[2],if xrgb {255} else {p[3]}]);
                                        } else {
                                            pixels[dst..dst + 2].copy_from_slice(&color::rgb(p[2], p[1], p[0]).to_le_bytes());
                                        }
                                        if !xrgb && !cursor {
                                            pixels[dst + 2] = p[3];
                                        }
                                    }
                                }
                                if !xrgb {
                                    solidify(pixels, width, &solid, rect);
                                }
                                if let Some(dirty) = mapping.to_surface(rect) {
                                    image.dirty.push(dirty);
                                }
                            }
                            Ok(())
                        },
                    );
                    buffer.release();
                    if !matches!(result, Ok(Ok(()))) {
                        surface.post_error(wl_surface_error(), "cannot read SHM buffer");
                        *image = Image::default();
                        return;
                    }
                }
                None => {
                    if image.missed {
                        captured = false;
                        return;
                    }
                    if image.pixels.is_empty() {
                        return;
                    }
                    if update_size(image).is_err() {
                        return;
                    }
                }
            }
            if image.missed {
                return;
            }
            let region_key = |r: &Option<RegionAttributes>| {
                r.as_ref().map(|r| {
                    r.rects
                        .iter()
                        .map(|(kind, rect)| (matches!(kind, RectangleKind::Add), *rect))
                        .collect::<Vec<_>>()
                })
            };
            let changed = old_mapping != image.mapping()
                || region_key(&image.opaque) != region_key(&attrs.opaque_region);
            image.opaque = attrs.opaque_region.clone();
            image.input = attrs.input_region.clone();
            if changed {
                let full = Rect::new(0, 0, image.size.0, image.size.1);
                image.dirty.push(full);
                if image.plain() && !image.xrgb && !image.cursor {
                    let (solid, width) = (opaque_parts(&image.opaque, full), image.width);
                    solidify(Arc::make_mut(&mut image.pixels), width, &solid, full);
                }
            }
        },
        |_, _, _| true,
    );
    if !managed {
        clear_damage(root);
    }
    if let Some(window) = window {
        window.capture_blocked = !captured;
    }
    captured
        || compositor::with_states(root, |states| {
            states
                .data_map
                .get::<SurfaceImage>()
                .unwrap()
                .lock()
                .unwrap()
                .pixels
                .is_empty()
        })
}

/// The parts of a surface that it says are opaque, within `bounds`.
fn opaque_parts(region: &Option<RegionAttributes>, bounds: Rect) -> Vec<Rect> {
    let mut parts: Vec<Rect> = vec![];
    for (kind, r) in region.iter().flat_map(|region| &region.rects) {
        let rect = Rect::new(r.loc.x, r.loc.y, r.size.w, r.size.h);
        match kind {
            RectangleKind::Add => parts.extend(rect.intersection(bounds)),
            RectangleKind::Subtract => parts.retain(|part| part.intersection(rect).is_none()),
        }
    }
    parts
}

/// Has the alpha of what is opaque say so, in `part` of an image. Then the
/// viewer can have the very bytes.
fn solidify(pixels: &mut Vec<u8>, width: usize, solid: &[Rect], part: Rect) {
    for r in solid.iter().filter_map(|r| r.intersection(part)) {
        for row in pixels.chunks_exact_mut(width * 3).skip(r.y as usize).take(r.h as usize) {
            row[r.x as usize * 3..][..r.w as usize * 3].iter_mut().skip(2).step_by(3).for_each(|alpha| *alpha = 255);
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Mapping {
    width: usize,
    height: usize,
    scale: i32,
    transform: Transform,
    src: (f64, f64, f64, f64),
    size: (i32, i32),
}
impl Image {
    /// Whether its pixels are the surface's, one for one.
    fn plain(&self) -> bool {
        self.scale == 1
            && self.transform == Transform::Normal
            && self.src == (0.0, 0.0, self.width as f64, self.height as f64)
            && self.size == (self.width as i32, self.height as i32)
    }
    fn mapping(&self) -> Mapping {
        Mapping {
            width: self.width,
            height: self.height,
            scale: self.scale,
            transform: self.transform,
            src: self.src,
            size: self.size,
        }
    }
}
impl Mapping {
    fn inverse(&self) -> Transform {
        match self.transform {
            Transform::_90 => Transform::_270,
            Transform::_270 => Transform::_90,
            other => other,
        }
    }
    fn buffer_size(&self) -> Size<f64, Logical> {
        (self.width as f64, self.height as f64).into()
    }
    fn round_out(r: Rectangle<f64, Logical>) -> Rect {
        let x = r.loc.x.floor() as i32;
        let y = r.loc.y.floor() as i32;
        Rect::new(
            x,
            y,
            (r.loc.x + r.size.w).ceil() as i32 - x,
            (r.loc.y + r.size.h).ceil() as i32 - y,
        )
    }
    fn to_buffer(self, rect: Rect) -> Option<Rect> {
        let rect = rect.intersection(Rect::new(0, 0, self.size.0, self.size.1))?;
        let sx = self.src.2 * self.scale as f64 / self.size.0 as f64;
        let sy = self.src.3 * self.scale as f64 / self.size.1 as f64;
        let r = Rectangle::new(
            (
                self.src.0 * self.scale as f64 + rect.x as f64 * sx,
                self.src.1 * self.scale as f64 + rect.y as f64 * sy,
            )
                .into(),
            (rect.w as f64 * sx, rect.h as f64 * sy).into(),
        );
        Self::round_out(
            self.inverse()
                .transform_rect_in(r, &self.transform.transform_size(self.buffer_size())),
        )
        .intersection(Rect::new(0, 0, self.width as i32, self.height as i32))
    }
    fn to_surface(self, rect: Rect) -> Option<Rect> {
        let r = self.transform.transform_rect_in(
            Rectangle::new(
                (rect.x as f64, rect.y as f64).into(),
                (rect.w as f64, rect.h as f64).into(),
            ),
            &self.buffer_size(),
        );
        let sx = self.size.0 as f64 / (self.src.2 * self.scale as f64);
        let sy = self.size.1 as f64 / (self.src.3 * self.scale as f64);
        Self::round_out(Rectangle::new(
            (
                (r.loc.x - self.src.0 * self.scale as f64) * sx,
                (r.loc.y - self.src.1 * self.scale as f64) * sy,
            )
                .into(),
            (r.size.w * sx, r.size.h * sy).into(),
        ))
        .intersection(Rect::new(0, 0, self.size.0, self.size.1))
    }
    fn pixel(self, x: i32, y: i32) -> (usize, usize) {
        let px = ((self.src.0 + (x as f64 + 0.5) * self.src.2 / self.size.0 as f64)
            * self.scale as f64)
            .floor();
        let py = ((self.src.1 + (y as f64 + 0.5) * self.src.3 / self.size.1 as f64)
            * self.scale as f64)
            .floor();
        let r = self.inverse().transform_rect_in(
            Rectangle::new((px, py).into(), (1.0, 1.0).into()),
            &self.transform.transform_size(self.buffer_size()),
        );
        (
            r.loc.x.clamp(0.0, self.width as f64 - 1.0) as usize,
            r.loc.y.clamp(0.0, self.height as f64 - 1.0) as usize,
        )
    }
}

fn wl_surface_error() -> u32 {
    2
}

#[derive(Clone)]
pub struct Layer {
    pub surface: WlSurface,
    pub x: i32,
    pub y: i32,
    image: Arc<Image>,
}

pub fn layers(root: &WlSurface) -> Vec<Layer> {
    let mut out = vec![];
    compositor::with_surface_tree_upward(
        root,
        (0i32, 0i32),
        |_, states, &(x, y)| {
            let Some(image) = states.data_map.get::<SurfaceImage>() else {
                return TraversalAction::SkipChildren;
            };
            if image.lock().unwrap().pixels.is_empty() {
                return TraversalAction::SkipChildren;
            }
            let offset = if states.role == Some("subsurface") {
                states
                    .cached_state
                    .get::<SubsurfaceCachedState>()
                    .current()
                    .location
            } else {
                (0, 0).into()
            };
            TraversalAction::DoChildren((x.saturating_add(offset.x), y.saturating_add(offset.y)))
        },
        |surface, states, &(x, y)| {
            if let Some(image) = states.data_map.get::<SurfaceImage>() {
                let image = image.lock().unwrap().clone();
                if !image.pixels.is_empty() {
                    let offset = if states.role == Some("subsurface") {
                        states
                            .cached_state
                            .get::<SubsurfaceCachedState>()
                            .current()
                            .location
                    } else {
                        (0, 0).into()
                    };
                    out.push(Layer {
                        surface: surface.clone(),
                        x: x.saturating_add(offset.x),
                        y: y.saturating_add(offset.y),
                        image,
                    });
                }
            }
        },
        |_, _, _| true,
    );
    out
}

impl Layer {
    fn bounds(&self) -> Rect {
        Rect::new(self.x, self.y, self.image.size.0, self.image.size.1)
    }
    pub fn hit(&self, x: i32, y: i32) -> bool {
        self.bounds().contains(Rect::new(x, y, 1, 1))
            && self
                .image
                .input
                .as_ref()
                .is_none_or(|r| r.contains((x - self.x, y - self.y)))
    }
    fn pixel(&self, x: i32, y: i32) -> [u8; 4] {
        let image = &self.image;
        let (bx, by) = image.mapping().pixel(x - self.x, y - self.y);
        if image.cursor {
            let start = (by * image.width + bx) * 4;
            return image.pixels[start..start+4].try_into().unwrap();
        }
        let step = if image.xrgb { 2 } else { 3 };
        let p = &image.pixels[(by * image.width + bx) * step..];
        let a = if image.xrgb
            || image
                .opaque
                .as_ref()
                .is_some_and(|r| r.contains((x - self.x, y - self.y)))
        {
            255
        } else {
            p[2]
        };
        let [r, g, b] = color::expand(u16::from_le_bytes([p[0], p[1]]));
        [b.min(a), g.min(a), r.min(a), a]
    }
    fn opaque(&self) -> Vec<Rect> {
        if self.image.xrgb {
            return vec![self.bounds()];
        }
        let own = Rect::new(0, 0, self.image.size.0, self.image.size.1);
        opaque_parts(&self.image.opaque, own).into_iter().map(|r| r.offset(self.x, self.y)).collect()
    }
}

/// Read only our owned copy; Wayland's buffer has already been released.
pub fn cursor(root: &WlSurface) -> serde_json::Value {
    use serde_json::json;
    use sha2::{Digest, Sha256};
    let layers = layers(root);
    let Some(bounds) = layers.iter().map(Layer::bounds).reduce(|a,b| a.union(b)) else {
        return json!({"hidden":true});
    };
    let scale = f64::from(bounds.w.max(bounds.h)) / f64::from(rdproto::cursor::MAX_SIDE);
    let scale = scale.max(1.0);
    let (w,h) = ((f64::from(bounds.w)/scale).ceil() as usize,
                 (f64::from(bounds.h)/scale).ceil() as usize);
    let mut rgba = vec![0;w*h*4];
    for y in 0..h {
        for x in 0..w {
            let (sx,sy) = (bounds.x + (x as f64*scale) as i32, bounds.y + (y as f64*scale) as i32);
            let mut pixel = [0u8;4];
            for layer in &layers {
                if !layer.bounds().contains(Rect::new(sx,sy,1,1)) { continue; }
                let p = layer.pixel(sx,sy);
                for c in 0..4 {
                    pixel[c] = (u32::from(p[c]) + (u32::from(pixel[c]) * (255-u32::from(p[3]))+127)/255).min(255) as u8;
                }
            }
            rgba[(y*w+x)*4..(y*w+x+1)*4].copy_from_slice(&[pixel[2],pixel[1],pixel[0],pixel[3]]);
        }
    }
    let hotspot = compositor::with_states(root, |states| {
        states.data_map.get::<smithay::input::pointer::CursorImageSurfaceData>()
            .map(|data| data.lock().unwrap().hotspot).unwrap_or_default()
    });
    let hot_x = ((f64::from(hotspot.x)-f64::from(bounds.x))/scale).clamp(0.0,w as f64-1.0) as i32;
    let hot_y = ((f64::from(hotspot.y)-f64::from(bounds.y))/scale).clamp(0.0,h as f64-1.0) as i32;
    let hash = format!("{:x}",Sha256::digest(&rgba));
    json!({"image":{"hash":hash,"w":w,"h":h,"hot_x":hot_x,"hot_y":hot_y,
        "rgba":crate::daemon::base64(&rgba)}})
}

pub(crate) fn flatten(
    root: &WlSurface,
    window: &mut Window,
    old_geometry: Rect,
    budget: &Arc<Mutex<PixelBudget>>,
) -> (Rect, Option<Rect>) {
    let layers = layers(root);
    if layers.is_empty() {
        window.mapped = false;
        window.show(Raster::default());
        window.capture = None;
        return (old_geometry, None);
    }
    let topology: Vec<_> = layers
        .iter()
        .map(|layer| (layer.surface.id(), layer.bounds()))
        .collect();
    let topology_changed = compositor::with_states(root, |states| {
        *states.data_map.get::<TreeLayout>().unwrap().lock().unwrap() != topology
    });
    let bounds = layers
        .iter()
        .map(Layer::bounds)
        .reduce(|a, b| a.union(b))
        .unwrap();
    let geometry = compositor::with_states(root, |s| {
        s.cached_state
            .get::<SurfaceCachedState>()
            .current()
            .geometry
    })
    .and_then(|r| Rect::new(r.loc.x, r.loc.y, r.size.w, r.size.h).intersection(bounds))
    .unwrap_or(bounds);
    if geometry.w <= 0
        || geometry.h <= 0
        || geometry.w > 8192
        || geometry.h > 8192
        || geometry.x.checked_add(geometry.w).is_none()
        || geometry.y.checked_add(geometry.h).is_none()
    {
        root.post_error(
            wl_surface_error(),
            "surface geometry exceeds supported bounds",
        );
        window.mapped = false;
        window.show(Raster::default());
        return (old_geometry, None);
    }
    let opaque: Vec<_> = layers
        .iter()
        .flat_map(Layer::opaque)
        .filter_map(|r| r.intersection(geometry))
        .map(|r| r.offset(geometry.x.saturating_neg(), geometry.y.saturating_neg()))
        .collect();
    let alpha = !opaque
        .iter()
        .any(|r| r.contains(Rect::new(0, 0, geometry.w, geometry.h)));
    let full = topology_changed
        || geometry != old_geometry
        || !window.mapped
        || window.signature.alpha != alpha
        || window.signature.opaque != opaque;
    let damage = if full {
        Some(geometry)
    } else {
        layers
            .iter()
            .flat_map(|l| l.image.dirty.iter().map(|r| r.offset(l.x, l.y)))
            .filter_map(|r| r.intersection(geometry))
            .reduce(|a, b| a.union(b))
    };
    let direct = layers.len() == 1 && layers[0].image.plain();
    let part = damage.map(|r| r.offset(geometry.x.saturating_neg(), geometry.y.saturating_neg()));
    let (width, height) = (geometry.w as u16, geometry.h as u16);
    let signature = Signature { incarnation: window.signature.incarnation, width, height, alpha, opaque };
    if direct {
        let layer = &layers[0];
        let image = &layer.image;
        let step = if image.xrgb { 2 } else { 3 };
        window.signature = signature;
        window.capture = image.charge.clone();
        window.show(Raster {
            pixels: image.pixels.clone(),
            stride: image.width * step,
            offset: ((geometry.y - layer.y) as usize * image.width + (geometry.x - layer.x) as usize) * step,
            alpha: !image.xrgb,
            solid: true,
        });
    } else if let (Some(damage), Some(part)) = (damage, part) {
        let raster = window.raster();
        let stride = geometry.w as usize * (2 + usize::from(alpha));
        let bytes = geometry.h as usize * stride;
        if (raster.pixels.len(), raster.stride, raster.alpha) == (bytes, stride, alpha) && Arc::strong_count(&raster.pixels) == 1 {
            window.signature = signature;
            compose(&layers, geometry, damage, alpha, &mut window.change(&[part]));
        } else {
            let Some(charge) = PixelCharge::reserve(budget, bytes) else {
                window.capture_blocked = true;
                return (old_geometry, None);
            };
            let mut raster = Raster { solid: true, ..Raster::own(width, height, alpha) };
            compose(&layers, geometry, damage, alpha, Arc::make_mut(&mut raster.pixels).as_mut_slice());
            window.signature = signature;
            window.capture = Some(charge);
            window.show(raster);
        }
    }
    window.mapped = true;
    compositor::with_states(root, |states| {
        *states.data_map.get::<TreeLayout>().unwrap().lock().unwrap() = topology;
    });
    drop(layers);
    clear_damage(root);
    (geometry, part)
}

/// Lays the surfaces over each other in a part of the window.
fn compose(layers: &[Layer], geometry: Rect, damage: Rect, alpha: bool, pixels: &mut [u8]) {
    let step = 2 + usize::from(alpha);
    for y in damage.y..damage.y + damage.h {
        for x in damage.x..damage.x + damage.w {
            let mut pixel = [0u8; 4];
            for layer in layers {
                if !layer.bounds().contains(Rect::new(x, y, 1, 1)) {
                    continue;
                }
                let p = layer.pixel(x, y);
                let a = u32::from(p[3]);
                for c in 0..4 {
                    pixel[c] = (u32::from(p[c])
                        + ((u32::from(pixel[c]) * (255 - a) + 127) / 255))
                        .min(255) as u8;
                }
            }
            let offset = ((y - geometry.y) as usize * geometry.w as usize
                + (x - geometry.x) as usize)
                * step;
            pixels[offset..offset + 2].copy_from_slice(&color::rgb(pixel[2], pixel[1], pixel[0]).to_le_bytes());
            if alpha {
                pixels[offset + 2] = pixel[3];
            }
        }
    }
}

fn clear_damage(root: &WlSurface) {
    compositor::with_surface_tree_upward(
        root,
        (),
        |_, _, _| TraversalAction::DoChildren(()),
        |_, states, _| {
            if let Some(image) = states.data_map.get::<SurfaceImage>() {
                Arc::make_mut(&mut image.lock().unwrap()).dirty.clear();
            }
        },
        |_, _, _| true,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round2_budget_notices_are_limited_and_allocations_release_their_charge() {
        let budget = Arc::new(Mutex::new(PixelBudget {
            limit: 64,
            ..Default::default()
        }));
        let image = PixelCharge::reserve(&budget, 48).unwrap();
        let flattened = PixelCharge::reserve(&budget, 16).unwrap();
        let now = Instant::now();
        for second in 0..=60 {
            assert!(PixelCharge::reserve(&budget, 1).is_none());
            assert_eq!(
                budget
                    .lock()
                    .unwrap()
                    .notice(now + Duration::from_secs(second)),
                second == 0 || second == 60
            );
        }
        drop((image, flattened));
        assert_eq!(budget.lock().unwrap().used, 0);
        assert!(PixelCharge::reserve(&budget, 64).is_some());
    }

    #[test]
    fn pixel_centers_and_damage_agree_for_every_buffer_transform() {
        let transforms = [
            Transform::Normal,
            Transform::_90,
            Transform::_180,
            Transform::_270,
            Transform::Flipped,
            Transform::Flipped90,
            Transform::Flipped180,
            Transform::Flipped270,
        ];
        for transform in transforms {
            let size: Size<i32, Logical> = transform.transform_size((5, 3).into());
            let mapping = Mapping {
                width: 5,
                height: 3,
                scale: 1,
                transform,
                src: (0.0, 0.0, size.w as f64, size.h as f64),
                size: (size.w, size.h),
            };
            let mut seen = std::collections::BTreeSet::new();
            for y in 0..size.h {
                for x in 0..size.w {
                    let (bx, by) = mapping.pixel(x, y);
                    assert!(
                        seen.insert((bx, by)),
                        "{transform:?}: repeated buffer pixel"
                    );
                    let surface = Rect::new(x, y, 1, 1);
                    let buffer = Rect::new(bx as i32, by as i32, 1, 1);
                    assert_eq!(mapping.to_buffer(surface), Some(buffer), "{transform:?}");
                    assert_eq!(mapping.to_surface(buffer), Some(surface), "{transform:?}");
                }
            }
            assert_eq!(seen.len(), 15);
        }
    }

    #[test]
    fn viewport_crop_scale_and_damage_bounds() {
        let mapping = Mapping {
            width: 40,
            height: 20,
            scale: 2,
            transform: Transform::Normal,
            src: (2.0, 1.0, 8.0, 4.0),
            size: (16, 8),
        };
        assert_eq!(mapping.pixel(0, 0), (4, 2));
        assert_eq!(mapping.pixel(15, 7), (19, 9));
        assert_eq!(
            mapping.to_buffer(Rect::new(3, 2, 4, 3)),
            Some(Rect::new(7, 4, 4, 3))
        );
        assert_eq!(
            mapping.to_surface(Rect::new(7, 4, 4, 3)),
            Some(Rect::new(3, 2, 4, 3))
        );
        assert_eq!(
            mapping.to_buffer(Rect::new(-100, -100, 500, 500)),
            Some(Rect::new(4, 2, 16, 8))
        );
        assert_eq!(mapping.to_surface(Rect::new(0, 0, 1, 1)), None);
    }
}
