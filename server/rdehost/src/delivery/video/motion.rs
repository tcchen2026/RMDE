// SPDX-License-Identifier: Apache-2.0
//! Damage alone includes cursor repaints and repeated commits of identical
//! buffers. Track a small sample of the source before considering a stream.
use super::super::{Flow, Pixels, Record, Rect, Window};
use rdproto::{
    tile::{self, PixelFormat},
    video,
    wire::Result,
};
use std::time::{Duration, Instant};

const MIN_CELLS: usize = 6;
const MAX_GAP: Duration = Duration::from_secs(4);

pub(super) struct Candidate {
    pub area: Rect,
    pub period: Duration,
}

#[derive(Default)]
pub(in crate::delivery) struct Watch {
    pub(in crate::delivery) damage_tick: Option<u64>,
    last: Option<Instant>,
    // Count bytes admitted for this window, including compressed patches.
    // A large dirty rectangle may have been almost free on the wire.
    pub(in crate::delivery) tile_bytes: u64,
    costly_gap: Option<Duration>,
    samples: Vec<Sample>,
    pass: u32,
}

impl Watch {
    /// A slow source can miss several heat ticks between pictures. Require
    /// two comparable intervals where exact tiles consumed at least a
    /// quarter of a frame interval and at least 150 ms of link capacity.
    fn sample(&mut self, now: Instant, flow: &Flow, broad: bool) -> Option<Duration> {
        let gap = self
            .last
            .replace(now)
            .map(|last| now.saturating_duration_since(last));
        let previous = self.costly_gap.take();
        let bytes = std::mem::take(&mut self.tile_bytes);
        let gap = gap?;
        let rate = flow.rate().min(flow.bandwidth());
        let costly = broad
            && !flow.typing(now)
            && (Duration::from_millis(200)..=MAX_GAP).contains(&gap)
            && bytes as f64 >= rate * (gap.as_secs_f64() / 4.0).max(0.15);
        if !costly && gap > Duration::from_millis(350) {
            self.samples.clear();
        }
        if !costly {
            return None;
        }
        self.costly_gap = Some(gap);
        let prior = previous?;
        let period = prior.max(gap);
        (period <= prior.min(gap) * 3 / 2).then_some(period)
    }
}

#[derive(Clone, Copy, Default)]
struct Sample {
    fingerprint: u64,
    pass: u32,
    changes: u8,
}

pub(super) fn candidate(
    w: &Window,
    rec: &mut Record,
    ready: &[usize],
    format: PixelFormat,
    flow: &Flow,
    now: Instant,
) -> Result<Option<Candidate>> {
    let Some(tick) = rec.motion.damage_tick.take() else {
        return Ok(None);
    };
    if ready.len() < MIN_CELLS
        || rec.native
        || w.capture_blocked
        || w.app_id.starts_with("shell:")
        || rec
            .motion
            .last
            .is_some_and(|last| now.saturating_duration_since(last) < Duration::from_millis(40))
    {
        return Ok(None);
    }
    let broad = w.focused && ready.len() * 2 >= w.tile_count();
    let slow = rec.motion.sample(now, flow, broad);
    rec.motion.samples.resize(w.tile_count(), Sample::default());
    rec.motion.pass = rec.motion.pass.wrapping_add(1);
    let pass = rec.motion.pass;
    let cols = usize::from(w.signature.width).div_ceil(64);
    let mut moving = vec![false; w.tile_count()];
    let mut count = 0;
    let hidden: Vec<_> = rec.dirty.difference(&rec.visible).copied().collect();
    for &t in ready.iter().chain(&hidden) {
        let cell = w.tile_rect(t);
        if !w.opaque(cell.offset(w.x, w.y)) {
            continue;
        }
        let fingerprint = fingerprint(w, cell)?;
        let prev = rec.motion.samples[t];
        let changes = if prev.pass != 0
            && prev.pass.wrapping_add(1) == pass
            && prev.fingerprint != fingerprint
        {
            prev.changes.saturating_add(1)
        } else {
            0
        };
        rec.motion.samples[t] = Sample {
            fingerprint,
            pass,
            changes,
        };
        if changes >= 2 && (slow.is_some() || rec.hot(t, tick)) {
            moving[t] = true;
            count += usize::from(rec.visible.contains(&t));
        }
    }
    if count < MIN_CELLS || slow.is_some() && count * 2 < w.tile_count() {
        return Ok(None);
    }
    // Another window may lie over a part. Pictures of what it hides cost far
    // less than exact cells beside a smaller video, unless that is most of it.
    let open: Vec<_> = moving.iter().enumerate().map(|(t, &moves)| moves && rec.visible.contains(&t)).collect();
    let areas = [(&moving, true), (&open, false)].into_iter().filter_map(|(moving, whole)| {
        let (a, b) = largest(moving, cols)?;
        let (a, b) = expand(moving, cols, a, b, |t| {
            (whole || rec.visible.contains(&t))
                && (rec.hot(t, tick) || slow.is_some() && rec.motion.samples[t].pass == pass)
                && !w.source_dirty.contains(&(t / cols / 2 * cols + t % cols))
                && w.opaque(w.tile_rect(t).offset(w.x, w.y))
        });
        let rect = w.tile_rect(a).union(w.tile_rect(b));
        let cells = coverage(rect, cols);
        let seen = rec.seen(&cells);
        (rect.w >= 96 && rect.h >= 64 && video::valid_size((rect.w as u16, rect.h as u16)) && seen * 2 >= cells.len())
            .then_some((rect, cells, seen))
    });
    let Some((rect, cells, _)) = areas.max_by_key(|area| area.2) else {
        return Ok(None);
    };
    // Check actual replacement/XOR cost. Flat fills and small palette changes
    // stay on the ordinary path even when they animate continuously.
    if slow.is_some() && cells.len() * 2 < w.tile_count() {
        return Ok(None);
    }
    let step = format.bytes_per_pixel(w.signature.alpha);
    let mut bytes = 0;
    for i in 0..5 {
        let t = cells[(cells.len() - 1) * i / 4];
        if !rec.base.current(w, t) {
            let (new, base) = (w.cell(w.tile_rect(t), format)?, rec.base.read());
            let old = base.pixels(w, t).map(Pixels::joined);
            bytes += tile::encode(&new, old.as_deref(), step)?.1.len();
        }
    }
    Ok(
        (bytes >= 5 * 160 && !flat_background(w, rect)?).then_some(Candidate {
            area: rect,
            period: slow.unwrap_or_default(),
        }),
    )
}

// A page of moving glyphs can change every cell despite having a largely
// uniform background. Find and verify a majority colour on a coarse grid
// without allocating a per-window histogram.
fn flat_background(w: &Window, rect: Rect) -> Result<bool> {
    let step = 2 + usize::from(w.raster().alpha);
    let mut colour = 0;
    let mut balance = 0;
    let mut total = 0;
    for y in (rect.y..rect.y + rect.h).step_by(8) {
        let pixels = row(w, y, rect.x, rect.w)?;
        for p in pixels.chunks_exact(step).step_by(8) {
            let value = u16::from_le_bytes([p[0], p[1]]);
            if balance == 0 {
                colour = value;
            }
            balance += if value == colour { 1 } else { -1 };
            total += 1;
        }
    }
    if balance * 3 < total {
        return Ok(false);
    }
    let mut matches = 0;
    for y in (rect.y..rect.y + rect.h).step_by(8) {
        let pixels = row(w, y, rect.x, rect.w)?;
        for p in pixels.chunks_exact(step).step_by(8) {
            matches += i32::from(u16::from_le_bytes([p[0], p[1]]) == colour);
        }
    }
    Ok(matches * 3 >= total * 2)
}

pub(super) fn coverage(area: Rect, cols: usize) -> Vec<usize> {
    let (left, top) = (area.x as usize / 64, area.y as usize / 32);
    let (right, bottom) = (
        left + (area.w as usize).div_ceil(64),
        top + (area.h as usize).div_ceil(32),
    );
    (top..bottom)
        .flat_map(|row| (left..right).map(move |col| row * cols + col))
        .collect()
}

fn row(w: &Window, y: i32, x: i32, width: i32) -> Result<&[u8]> {
    w.raster().raw(x, y, width as usize).ok_or_else(|| "VP8 crop bounds".into())
}

fn fingerprint(w: &Window, r: Rect) -> Result<u64> {
    let mut hash = 0x811c9dc5u64;
    let step = 2 + usize::from(w.raster().alpha);
    for y in (r.y..r.y + r.h).step_by(8) {
        let line = row(w, y, r.x, r.w)?;
        for p in line.chunks_exact(step).step_by(8) {
            hash = (hash ^ u64::from(u16::from_le_bytes([p[0], p[1]]))).wrapping_mul(0x100000001b3);
        }
    }
    Ok(hash)
}

/// A sample of what some cells show.
pub(super) fn look<'a>(w: &Window, mut cells: impl Iterator<Item = &'a usize>) -> Result<u64> {
    cells.try_fold(0u64, |hash, &t| Ok(hash.wrapping_mul(0x100000001b3) ^ fingerprint(w, w.tile_rect(t))?))
}

/// The encoder owns this crop. Never pin a compositor buffer across a job.
pub(super) fn crop(w: &Window, r: Rect) -> Result<Vec<u8>> {
    let mut pixels = Vec::with_capacity(r.w as usize * r.h as usize * 2);
    for y in r.y..r.y + r.h {
        let bytes = row(w, y, r.x, r.w)?;
        if w.raster().alpha {
            for p in bytes.chunks_exact(3) {
                pixels.extend_from_slice(&p[..2]);
            }
        } else {
            pixels.extend_from_slice(bytes);
        }
    }
    Ok(pixels)
}

// A stationary detail inside an animation should not split it into a
// video strip and expensive exact updates. Grow the moving core one
// dense row or column at a time, without crossing a static gap.
fn expand(
    mask: &[bool],
    cols: usize,
    a: usize,
    b: usize,
    eligible: impl Fn(usize) -> bool,
) -> (usize, usize) {
    let dense = |start: usize, step: usize, len: usize| {
        let mut hits = 0;
        for i in 0..len {
            let t = start + i * step;
            if !eligible(t) {
                return false;
            }
            hits += usize::from(mask[t]);
        }
        hits * 5 >= len * 3
    };
    let (mut x, mut y) = (a % cols, a / cols);
    let (mut east, mut south) = (b % cols + 1, b / cols + 1);
    loop {
        let before = (x, y, east, south);
        if x > 0 && dense(y * cols + x - 1, cols, south - y) {
            x -= 1;
        }
        if east < cols && dense(y * cols + east, cols, south - y) {
            east += 1;
        }
        if y > 0 && dense((y - 1) * cols + x, 1, east - x) {
            y -= 1;
        }
        if south < mask.len() / cols && dense(south * cols + x, 1, east - x) {
            south += 1;
        }
        if (x, y, east, south) == before {
            return (y * cols + x, (south - 1) * cols + east - 1);
        }
    }
}

// Find the largest rectangle of moving whole cells in linear time.
fn largest(mask: &[bool], cols: usize) -> Option<(usize, usize)> {
    let mut height = vec![0usize; cols + 1];
    let mut stack = Vec::with_capacity(cols);
    let mut best = MIN_CELLS - 1;
    let mut corners = None;
    for (y, row) in mask.chunks_exact(cols).enumerate() {
        stack.clear();
        for x in 0..=cols {
            if x < cols {
                height[x] = if row[x] { height[x] + 1 } else { 0 };
            }
            let mut left = x;
            while let Some(&(start, h)) = stack.last() {
                if h <= height[x] {
                    break;
                }
                stack.pop();
                left = start;
                let area = h * (x - start);
                if area > best && h >= 2 && x - start >= 2 {
                    best = area;
                    corners = Some(((y + 1 - h) * cols + start, y * cols + x - 1));
                }
            }
            if height[x] > 0 && stack.last().is_none_or(|&(_, h)| h < height[x]) {
                stack.push((left, height[x]));
            }
        }
    }
    corners
}

#[test]
fn static_gaps_exclude_sidebars_and_other_videos() {
    let grid = [".###.##", ".###.##", ".###...", "..##..."];
    let pixels: Vec<_> = grid
        .iter()
        .flat_map(|s| s.bytes().map(|c| c == b'#'))
        .collect();
    assert_eq!(largest(&pixels, 7), Some((1, 17)));
    assert_eq!(largest(&[true; 8], 8), None);
}

#[test]
fn an_interior_gap_can_expand_but_occlusion_and_cold_columns_stop_it() {
    let rows = [".####..", ".###...", ".####..", ".####.."];
    let mask: Vec<_> = rows
        .iter()
        .flat_map(|s| s.bytes().map(|c| c == b'#'))
        .collect();
    let (a, b) = largest(&mask, 7).unwrap();
    assert_eq!((a, b), (1, 24));
    assert_eq!(expand(&mask, 7, a, b, |_| true), (1, 25));
    assert_eq!(expand(&mask, 7, a, b, |t| t != 11), (1, 24));
}
