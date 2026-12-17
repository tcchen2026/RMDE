// SPDX-License-Identifier: Apache-2.0
//! Batch raster damage without including obscured or unread cells.
use super::{cpu_time, Flow, Record, Stats, Window, MIN_BACKGROUND_BURST, SCREEN};
use crate::window::Rect;
use rdproto::{
    patch::{pattern, Patch, HEIGHT, TAG, WIDTH},
    tile::{self, PixelFormat},
    wire::{self, Result},
};
use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hasher};
use std::time::{Duration, Instant};

type Change = (usize, Vec<u8>);
const SLOTS: usize = 1024;
const MIN_CELLS: usize = 8;
const SMALL_BODY: usize = 8192 - 33;

/// A collision or stale hint costs a literal. Only an exact match permits a copy.
fn matches(window: &Window, rec: &Record, rect: Rect, step: usize, pixels: &[u8]) -> bool {
    if rect.x + rect.w > i32::from(window.signature.width)
        || rect.y + rect.h > i32::from(window.signature.height)
    {
        return false;
    }
    let cols = usize::from(window.signature.width).div_ceil(64);
    let mut at = 0;
    for y in rect.y as usize..(rect.y + rect.h) as usize {
        let mut x = rect.x as usize;
        let end = x + rect.w as usize;
        while x < end {
            let t = y / 32 * cols + x / 64;
            let Some(base) = rec.base.get(&t) else {
                return false;
            };
            let stride = (usize::from(window.signature.width) - x / 64 * 64).min(64);
            let start = (y % 32 * stride + x % 64) * step;
            let n = (end - x).min(64 - x % 64);
            if base.get(start..start + n * step) != Some(&pixels[at..at + n * step]) {
                return false;
            }
            at += n * step;
            x += n;
        }
    }
    true
}

pub(super) struct Pass<'a> {
    pub window: &'a Window,
    pub format: PixelFormat,
    pub flow: &'a mut Flow,
    pub stats: &'a mut Stats,
    pub tick: u64,
    pub now: Instant,
    pub deadline: Duration,
    pub pointer: Option<usize>,
}

impl Pass<'_> {
    /// Admit a single exact cell. Only an admitted update advances the
    /// canonical base, whether selected by the pointer or the normal pass.
    pub fn send_cell(&mut self, rec: &mut Record, cell: usize, background: bool) -> Result<bool> {
        if background && self.flow.background_tokens < 64.0 {
            return Ok(true);
        }
        let w = self.window;
        let rect = w.tile_rect(cell);
        let pixels = w.cell(rect, self.format)?;
        self.stats.encoded_source_bytes += (rect.w * rect.h * 4) as u64;
        self.stats.encode_attempts += 1;
        self.send_pixels(rec, cell, pixels, background)
    }

    fn send_pixels(
        &mut self,
        rec: &mut Record,
        cell: usize,
        pixels: Vec<u8>,
        background: bool,
    ) -> Result<bool> {
        let w = self.window;
        let rect = w.tile_rect(cell);
        let old = rec.base.get(&cell);
        if old == Some(&pixels) {
            rec.dirty.remove(&cell);
            rec.revealed.remove(&cell);
            self.stats.unchanged_tiles += 1;
        } else {
            let step = self.format.bytes_per_pixel(w.signature.alpha);
            let (tag, data) = tile::encode(&pixels, old.map(Vec::as_slice), step)?;
            let payload = rec.tile_payload(rect, tag, &data);
            let n = 16 + payload.len();
            if background && n as f64 > self.flow.background_tokens {
                return Ok(true);
            }
            if !self.flow.media(
                rec.lane,
                wire::WINDOW_TILE,
                &payload,
                Some((w.key, cell)),
                self.now,
            )? {
                return Ok(false);
            }
            if background {
                self.flow.background_tokens -= n as f64;
            }
            rec.commit_cell(cell, pixels, self.stats);
            self.record_packet(rec, n, self.pointer == Some(cell));
        }
        if self.pointer != Some(cell) || rec.cursor == cell {
            rec.cursor = (cell + 1) % w.tile_count();
        }
        Ok(true)
    }

    fn record_packet(&mut self, rec: &mut Record, n: usize, priority: bool) {
        rec.pointer_served = priority;
        rec.last[rec.lane] = self.flow.lanes[rec.lane].sequence;
        self.stats.window_tiles += 1;
        self.stats.window_tile_bytes += n as u64;
        rec.motion.tile_bytes += n as u64;
    }

    /// False defers the remaining damage until the next pacing tick.
    pub fn send(&mut self, rec: &mut Record, ready: &[usize]) -> Result<bool> {
        if cpu_time() >= self.deadline {
            return Ok(false);
        }
        let w = self.window;
        let limit_hot = rec.limit_hot(w);
        let mut point = self
            .pointer
            .filter(|t| ready.binary_search(t).is_ok() && !(limit_hot && rec.hot(*t, self.tick)));
        let cols = usize::from(w.signature.width).div_ceil(WIDTH);
        let group_id = |cell| {
            let r = w.tile_rect(cell);
            r.y as usize / HEIGHT * cols + r.x as usize / WIDTH
        };
        let priority = point.map(group_id);
        let mut groups = BTreeMap::<_, Vec<usize>>::new();
        for &cell in ready {
            // Keep the two budgets separate. Within a budget, visit the
            // pointed patch first and resume the ordinary scan after it.
            let id = group_id(cell);
            groups
                .entry((
                    limit_hot && rec.hot(cell, self.tick),
                    Some(id) != priority,
                    id.wrapping_sub(rec.patch_cursor),
                ))
                .or_default()
                .push(cell);
        }
        rec.try_patch = false;
        let pending = rec.dirty.len();
        let step = self.format.bytes_per_pixel(w.signature.alpha);
        'groups: for group in groups.values_mut().filter(|g| g.len() >= MIN_CELLS) {
            if !self.flow.open(rec.lane) || cpu_time() >= self.deadline {
                // A slow CPU must be able to fall back to individual cells.
                rec.try_patch = !self.flow.open(rec.lane) || rec.dirty.len() < pending;
                break;
            }
            if let Some(t) = point.filter(|t| rec.dirty.contains(t)) {
                if let Ok(i) = group.binary_search(&t) {
                    // Keep the pointed cell in the first part of a split patch.
                    group[..=i].rotate_right(1);
                } else {
                    if !self.send_cell(rec, t, false)? || !self.flow.open(rec.lane) {
                        rec.try_patch = true;
                        return Ok(false);
                    }
                    point = None;
                }
            }
            let rect = group
                .iter()
                .map(|&cell| w.tile_rect(cell))
                .reduce(Rect::union)
                .unwrap();
            let mut patch = Patch::new(rect.w as usize, rect.h as usize, step);
            let mut changes = Vec::new();
            let mut misses = 0;
            for &cell in group.iter() {
                if cpu_time() >= self.deadline {
                    rec.try_patch = rec.dirty.len() < pending;
                    break;
                }
                let r = w.tile_rect(cell);
                let pixels = w.cell(r, self.format)?;
                self.stats.encode_attempts += 1;
                self.stats.encoded_source_bytes += (r.w * r.h * 4) as u64;
                if rec.base.get(&cell) == Some(&pixels) {
                    rec.dirty.remove(&cell);
                    rec.revealed.remove(&cell);
                    self.stats.unchanged_tiles += 1;
                } else if patch.add((r.x - rect.x) as usize, (r.y - rect.y) as usize, &pixels) {
                    changes.push((cell, pixels));
                } else if point == Some(cell) {
                    if !self.send_pixels(rec, cell, pixels, false)? || !self.flow.open(rec.lane) {
                        rec.try_patch = true;
                        return Ok(false);
                    }
                    point = None;
                } else {
                    misses += 1;
                    if misses >= 4 && misses > changes.len() {
                        continue 'groups;
                    }
                }
            }
            if changes.len() < MIN_CELLS || (ready.len() < 24 && !patch.indexed()) {
                continue;
            }

            // A dense patch with only a few repeats can still be smaller
            // as masks. Compare the encoded bodies before committing either.
            let masks = patch
                .encode()
                .filter(|body| body.len() <= SMALL_BODY || !patch.full());
            let mut hints = Vec::new();
            let mut choice = masks.map(|data| (TAG, data));
            if choice.as_ref().is_none_or(|(_, bytes)| bytes.len() >= 512) {
                let shapes = patch.patterns(|x, y, width, height, pixels| {
                    if width * height <= 4 {
                        return None;
                    }
                    let mut hash = DefaultHasher::new();
                    hash.write(pixels);
                    let slot = hash.finish() as usize % SLOTS;
                    let xy = ((rect.x as u32 + x as u32) << 16) | (rect.y as u32 + y as u32);
                    hints.push((slot, xy));
                    let &old = rec.origins.get(slot)?;
                    let (sx, sy) = ((old >> 16) as u16, old as u16);
                    let source =
                        Rect::new(i32::from(sx), i32::from(sy), width as i32, height as i32);
                    matches(w, rec, source, step, pixels).then_some((sx, sy))
                });
                if let Some(bytes) = shapes.filter(|data| {
                    data.len() <= SMALL_BODY
                        && choice.as_ref().is_none_or(|(_, m)| data.len() < m.len())
                }) {
                    choice = Some((pattern::TAG, bytes));
                }
            }
            if let Some((tag, body)) = choice {
                if !self.queue(rec, rect, changes, tag, body, &hints)? {
                    return Ok(false);
                }
            } else if patch.full() && !self.split(rec, rect, changes, step)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// An irregular or cold region may have too many distinct shapes.
    /// Partition the staged pixels without rereading the application.
    fn split(
        &mut self,
        rec: &mut Record,
        rect: Rect,
        changes: Vec<Change>,
        step: usize,
    ) -> Result<bool> {
        let mut changes = changes.into_iter();
        let pending = rec.dirty.len();
        while changes.len() >= MIN_CELLS {
            let mut part = Patch::new(rect.w as usize, rect.h as usize, step);
            let mut batch = Vec::new();
            for (cell, pixels) in changes.by_ref() {
                let r = self.window.tile_rect(cell);
                if !part.add((r.x - rect.x) as usize, (r.y - rect.y) as usize, &pixels) {
                    return Err("inconsistent patch partition".into());
                }
                batch.push((cell, pixels));
                if batch.len() >= MIN_CELLS && part.full() {
                    break;
                }
            }
            if let Some(body) = part.encode() {
                if !self.queue(rec, rect, batch, TAG, body, &[])? {
                    return Ok(false);
                }
            }
            if cpu_time() >= self.deadline {
                rec.try_patch = rec.dirty.len() < pending;
                break;
            }
        }
        Ok(true)
    }

    fn queue(
        &mut self,
        rec: &mut Record,
        rect: Rect,
        changes: Vec<Change>,
        tag: u8,
        body: Vec<u8>,
        hints: &[(usize, u32)],
    ) -> Result<bool> {
        let hot = rec.limit_hot(self.window) && rec.hot(changes[0].0, self.tick);
        let cost = (33 + body.len()) as f64;
        if hot && cost > self.flow.background_tokens {
            // Larger frames can exceed the entire background bucket. In
            // that case keep making progress with individual cells.
            if cost <= MIN_BACKGROUND_BURST {
                rec.try_patch = true;
                return Ok(false);
            }
            return Ok(true);
        }
        let payload = rec.tile_payload(rect, tag, &body);
        let cells = if rec.lane == SCREEN {
            changes
                .iter()
                .map(|(cell, _)| (self.window.key, *cell))
                .collect()
        } else {
            Vec::new()
        };
        if !self
            .flow
            .media_cells(rec.lane, wire::WINDOW_TILE, &payload, cells, self.now)?
        {
            if body.len() <= SMALL_BODY {
                rec.try_patch = true;
                return Ok(false);
            }
            return Ok(true);
        }
        if !hints.is_empty() {
            if rec.origins.is_empty() {
                rec.origins.resize(SLOTS, u32::MAX);
            }
            for &(slot, xy) in hints {
                rec.origins[slot] = xy;
            }
        }
        if hot {
            self.flow.background_tokens -= cost;
        }
        let cols = usize::from(self.window.signature.width).div_ceil(WIDTH);
        let group = rect.y as usize / HEIGHT * cols + rect.x as usize / WIDTH;
        let mut priority = false;
        for (cell, pixels) in changes {
            rec.commit_cell(cell, pixels, self.stats);
            priority |= self.pointer == Some(cell);
        }
        // A jump to the pointer must not rewind the ordinary scan.
        if !priority || group == rec.patch_cursor {
            let rows = usize::from(self.window.signature.height).div_ceil(HEIGHT);
            rec.patch_cursor = (group + 1) % (cols * rows);
        }
        self.record_packet(rec, 16 + payload.len(), priority);
        rec.follow_scroll(self.flow, self.now);
        Ok(true)
    }
}
