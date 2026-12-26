// SPDX-License-Identifier: Apache-2.0
//! Infer vertical movement from raster damage. A guess only chooses which
//! canonical rows to compare. It never authorizes a copy by itself.
use super::{cpu_time, Flow, Record, Stats, Window, SCREEN};
use rdproto::{
    draw::{self, Op},
    tile::PixelFormat,
    wire::Result,
};
use std::time::{Duration, Instant};

const RADIUS: i32 = 256;
const SAMPLES: usize = 48;

pub(super) struct Plan {
    payload: Vec<u8>,
    tiles: Vec<Change>,
}

struct Change {
    cell: usize,
    pixels: Vec<u8>,
    complete: bool,
}

impl Plan {
    /// Enqueue one DRAW on the window's existing lane. A dropped screen
    /// lane must invalidate partial destinations as well as complete ones.
    pub(super) fn send(
        self,
        window: &Window,
        rec: &mut Record,
        flow: &mut Flow,
        tick: u64,
        now: Instant,
        stats: &mut Stats,
    ) -> Result<bool> {
        let lane = rec.lane;
        let bytes = self.payload.len() + 16;
        let hot = rec.limit_hot(window) && self.tiles.iter().any(|t| rec.hot(t.cell, tick));
        if hot && flow.background_tokens < bytes as f64 {
            return Ok(false);
        }
        let cells = if lane == SCREEN {
            self.tiles.iter().map(|t| (window.key, t.cell)).collect()
        } else {
            Vec::new()
        };
        if !flow.media_cells(lane, draw::KIND, &self.payload, cells, now)? {
            return Ok(false);
        }
        if hot {
            flow.background_tokens -= bytes as f64;
        }
        for t in self.tiles {
            rec.base.insert(t.cell, t.pixels);
            rec.shown(t.cell, now);
            if t.complete {
                rec.dirty.remove(&t.cell);
                rec.revealed.remove(&t.cell);
            }
        }
        rec.last[lane] = flow.lanes[lane].sequence;
        stats.draws += 1;
        stats.draw_bytes += bytes as u64;
        Ok(true)
    }
}

/// Vote with one changed, non-solid row per sample. A flat background
/// matches too many offsets and would drown out the text.
fn displacement(
    w: &Window,
    rec: &Record,
    ready: &[usize],
    format: PixelFormat,
    deadline: Duration,
) -> Result<Option<i32>> {
    let step = format.bytes_per_pixel(w.signature.alpha);
    let cols = usize::from(w.signature.width).div_ceil(64);
    let mut votes = [0u8; 2 * RADIUS as usize + 1];
    // Shift the probe within each group and advance the starting column
    // each cycle. A fixed stride can sample only blank sidebars.
    let stride = ready.len().div_ceil(SAMPLES);
    for (i, group) in ready.chunks(stride).enumerate() {
        let t = group[(i + i / stride) % group.len()];
        if cpu_time() >= deadline {
            return Ok(None);
        }
        let Some(base) = rec.base.get(&t) else {
            continue;
        };
        let rect = w.tile_rect(t);
        let stride = rect.w as usize * step;
        let pixels = w.cell(rect, format)?;
        let Some((dy, row)) = pixels.chunks_exact(stride).enumerate().find(|(dy, row)| {
            **row != base[dy * stride..(dy + 1) * stride] && row[step..] != row[..stride - step]
        }) else {
            continue;
        };
        let y = rect.y + dy as i32;
        for cy in
            (y - RADIUS).max(0) / 32..=(y + RADIUS).min(i32::from(w.signature.height) - 1) / 32
        {
            let Some(old) = rec.base.get(&(cy as usize * cols + t % cols)) else {
                continue;
            };
            for (i, source) in old.chunks_exact(stride).enumerate() {
                let offset = y - (cy * 32 + i as i32);
                if offset.abs() <= RADIUS && source == row {
                    votes[(offset + RADIUS) as usize] += 1;
                }
            }
        }
    }
    Ok((-RADIUS..=RADIUS)
        .map(|dy| (dy, votes[(dy + RADIUS) as usize]))
        .filter(|&(_, count)| count >= 3)
        .max_by_key(|&(dy, count)| (count, -dy.abs()))
        .map(|(dy, _)| dy))
}

pub(super) fn detect(
    w: &Window,
    rec: &mut Record,
    ready: &[usize],
    format: PixelFormat,
    deadline: Duration,
    stats: &mut Stats,
) -> Result<Option<Plan>> {
    if ready.len() < 8 || rec.base.len() < 8 {
        return Ok(None);
    }
    let Some(dy) = displacement(w, rec, ready, format, deadline)? else {
        return Ok(None);
    };
    let step = format.bytes_per_pixel(w.signature.alpha);
    let cols = usize::from(w.signature.width).div_ceil(64);
    let mut ops = Vec::new();
    let mut tiles = Vec::new();
    // One growing COPY per column. Never cross a gap in ready damage.
    let mut last: Vec<Option<(usize, i32)>> = vec![None; cols];
    let mut saved = 0;
    for &t in ready {
        // At most 6 MiB of staged pixels. One more cell adds at most
        // 16 commands, so the whole DRAW fits a 4 KiB background burst.
        if ops.len() >= 256 || tiles.len() >= 1024 || cpu_time() >= deadline {
            break;
        }
        let Some(base) = rec.base.get(&t) else {
            continue;
        };
        let r = w.tile_rect(t);
        let stride = r.w as usize * step;
        let mut pixels = w.cell(r, format)?;
        stats.encoded_source_bytes += (r.w * r.h * 4) as u64;
        stats.encode_attempts += 1;
        if &pixels == base {
            rec.dirty.remove(&t);
            rec.revealed.remove(&t);
            stats.unchanged_tiles += 1;
            continue;
        }
        let mut complete = true;
        let mut copied = false;
        let col = t % cols;
        // At most two source cells intersect the shifted destination.
        let first = (r.y - dy).div_euclid(32);
        let sources = [first, first + 1].map(|cy| {
            usize::try_from(cy)
                .ok()
                .and_then(|cy| rec.base.get(&(cy * cols + col)))
        });
        for (i, row) in pixels.chunks_exact_mut(stride).enumerate() {
            let old = &base[i * stride..(i + 1) * stride];
            let src = r.y + i as i32 - dy;
            let at = (src - first * 32) as usize;
            let start = at % 32 * stride;
            let source = sources[at / 32].and_then(|cell| cell.get(start..start + stride));
            if source != Some(&*row) {
                last[col] = None;
                if row != old {
                    // Preserve the old bytes for the ordinary XOR encoder.
                    row.copy_from_slice(old);
                    complete = false;
                }
                continue;
            }
            // Bridge unchanged background between letters only if it too
            // matches the shifted pixels. Never extend into an unseen row.
            if let Some((at, next)) = last[col].as_mut().filter(|(_, next)| *next == src) {
                *next += 1;
                if row != old {
                    copied = true;
                    if let Op::Copy { y, h, .. } = &mut ops[*at] {
                        *h = src as u16 - *y + 1;
                    }
                }
                continue;
            }
            if row == old {
                continue;
            }
            copied = true;
            last[col] = Some((ops.len(), src + 1));
            ops.push(Op::Copy {
                x: r.x as u16,
                y: src as u16,
                w: r.w as u16,
                h: 1,
                dx: 0,
                dy: dy as i16,
            });
        }
        if copied {
            saved += usize::from(complete);
            tiles.push(Change {
                cell: t,
                pixels,
                complete,
            });
        }
    }
    // The headers of the tiles we can omit already pay for the DRAW.
    if saved * 33 <= 26 + ops.len() * 13 {
        return Ok(None);
    }
    if dy > 0 {
        // A downward scroll must read the lower source rows first.
        ops.reverse();
    }
    let payload = draw::Draw {
        more: false,
        window: rec.id,
        epoch: rec.epoch,
        ops,
    }
    .encode(format)?;
    Ok(Some(Plan { payload, tiles }))
}
