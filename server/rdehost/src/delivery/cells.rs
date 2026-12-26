// SPDX-License-Identifier: Apache-2.0
//! Raster damage. Many cells share a packet that codes them closely and goes
//! on from what an earlier one taught. Where the link outruns the processor,
//! each goes by itself and cheaply.
use super::{cpu_time, taught::Taught, Flow, Pixels, Record, Shown, Stats, Window, CONTROL, SCREEN};
use crate::window::Rect;
use rdproto::{
    cells::{Encoder, Shape, MAX_CELLS, MAX_LEARNED, TAG},
    tile::{self, PixelFormat},
    wire::{self, Result},
};
use std::cell::OnceCell;
use std::time::{Duration, Instant};

/// The most bytes of one packet: more would only appear later.
const PACKET: usize = 24 * 1024;
/// With more than this to send, a packet waits until it can be this long.
const FEW: usize = 8;
const WORTH: usize = 4096;
/// What a frame's headers take.
const HEADERS: usize = 16 + 17;
/// The longest that a packet may take to learn from cells.
const LEARN_TIME: f64 = 0.002;
/// How many cells show what coding is worth, and how long that holds.
const SOME: usize = 16;
const HOLDS: Duration = Duration::from_secs(2);

/// An average over cells. New ones soon count more than old ones.
struct Mean {
    sum: f64,
    cells: f64,
}

impl Mean {
    fn new(each: f64) -> Self {
        Self { sum: each, cells: 1.0 }
    }

    fn add(&mut self, sum: f64, cells: usize) {
        self.sum = self.sum * 0.75 + sum;
        self.cells = self.cells * 0.75 + cells as f64;
    }

    fn each(&self) -> f64 {
        self.sum / self.cells
    }
}

/// What learning from a cell costs this processor, in seconds: just what
/// begins where, or its patterns too. It counts as a slow one until that is
/// known, which it never is in tests.
pub(super) struct Pace([Mean; 2]);

impl Default for Pace {
    fn default() -> Self {
        Self([1e-4, 1e-3].map(|cost| Mean::new(if cfg!(debug_assertions) { 1e-5 } else { cost })))
    }
}

/// What it takes to code a window's cells closely, and what that saves.
pub(super) struct Worth {
    seconds: Mean,
    bytes: Mean,
    looked: Option<Instant>,
}

impl Default for Worth {
    fn default() -> Self {
        Self { seconds: Mean::new(2e-6), bytes: Mean::new(256.0), looked: None }
    }
}

impl Worth {
    /// Whether the link would carry those bytes sooner. Looks again now and
    /// then, because pictures differ from text and noise from both.
    fn hurried(&self, rate: f64, now: Instant) -> bool {
        self.seconds.each() * rate > self.bytes.each() && self.looked.is_some_and(|at| now.saturating_duration_since(at) < HOLDS)
    }

    /// Whether it saved anything lately.
    pub fn some(&self) -> bool {
        self.bytes.each() > 0.0
    }
}

pub(super) struct Pass<'a> {
    pub window: &'a Window,
    pub format: PixelFormat,
    pub flow: &'a mut Flow,
    pub stats: &'a mut Stats,
    pub pace: &'a mut Pace,
    pub taught: &'a mut Taught,
    pub now: Instant,
    pub deadline: Duration,
    pub pointer: Option<usize>,
    /// The flight that the screen lane may reach while the user types.
    pub budget: Option<usize>,
}

impl Pass<'_> {
    /// Sends cells in this order, `background` ones within their own small
    /// budget. False leaves the rest to the next pacing tick.
    pub fn send(&mut self, rec: &mut Record, mut cells: &[usize], background: bool) -> Result<bool> {
        while !cells.is_empty() {
            if cpu_time() >= self.deadline || !self.flow.open(rec.lane) {
                return Ok(false);
            }
            let mut room = self.flow.room(rec.lane).min(PACKET);
            if let Some(budget) = self.budget {
                room = room.min(budget.saturating_sub(self.flow.lanes[SCREEN].flight));
                if room == 0 {
                    return Ok(false);
                }
            }
            if background {
                if self.flow.background_tokens < 1024.0 {
                    return Ok(true);
                }
                room = room.min(self.flow.background_tokens as usize);
            }
            if cells.len() > FEW && rec.worth.hurried(self.flow.rate(), self.now) {
                if !self.single(rec, cells[0], background)? {
                    return Ok(false);
                }
                cells = &cells[1..];
                continue;
            }
            if room < HEADERS || cells.len() > FEW && room < WORTH.min(self.flow.burst_bytes() / 2) && !background {
                return Ok(false);
            }
            match self.packet(rec, &cells[..cells.len().min(MAX_CELLS)], room - HEADERS, background)? {
                0 => return Ok(background),
                n => cells = &cells[n..],
            }
        }
        Ok(true)
    }

    /// Codes cells until there is no room and returns how many are done. The
    /// last one can take a bit more than that.
    fn packet(&mut self, rec: &mut Record, cells: &[usize], room: usize, background: bool) -> Result<usize> {
        let (w, format) = (self.window, self.format);
        let shape = Shape {
            width: w.signature.width.into(),
            height: w.signature.height.into(),
            format,
            alpha: w.signature.alpha,
        };
        let picture = |x: i32, y: i32, out: &mut [u8]| w.row(x, y, format, out);
        let base = rec.base.read();
        let old = OnceCell::new();
        let mut encoder = None;
        let mut same = Vec::new();
        let (mut raw, mut learned) = (0, Duration::ZERO);
        let mut done = 0;
        for &cell in cells {
            if done > 0 && cpu_time() >= self.deadline {
                break;
            }
            let rect = w.tile_rect(cell);
            self.stats.encoded_source_bytes += (rect.w * rect.h * 4) as u64;
            self.stats.encode_attempts += 1;
            done += 1;
            let Some(new) = base.news(w, cell)? else {
                same.push(cell);
                continue;
            };
            let (_, encoder) = encoder.get_or_insert_with(|| {
                let began = cpu_time();
                let (slot, state, study) = self.taught.take(rec, shape, self.flow);
                let pace = &mut self.pace.0[usize::from(study)];
                let old = old.get_or_init(|| known(&base, w, cells, (LEARN_TIME / pace.each()) as usize));
                let views: Vec<_> = old.iter().map(|(cell, pixels)| (*cell, pixels.view())).collect();
                let encoder = Encoder::new(shape, cells, &views, slot, state, study, &picture);
                learned = cpu_time();
                measure(pace, learned - began, old.len());
                (slot, encoder)
            });
            raw += new.line * new.rows;
            let size = encoder.add(cell, new.bytes, new.stride);
            // The next one is likely to take what these did.
            if size + size / encoder.count() > room {
                break;
            }
        }
        self.stats.unchanged_tiles += same.len() as u64;
        let packet = encoder.map(|(slot, encoder)| (slot, encoder.finish()));
        let coding = cpu_time() - learned;
        // What some of them would take by themselves.
        let mut alone = 0.0;
        if let Some((_, packet)) = packet.as_ref().filter(|_| cells.len() > FEW) {
            let some = packet.cells.iter().step_by(packet.cells.len().div_ceil(SOME));
            let count = some.len();
            for &cell in some {
                let (new, old) = (w.cell(w.tile_rect(cell), format)?, base.pixels(w, cell).map(Pixels::joined));
                let step = format.bytes_per_pixel(w.signature.alpha);
                alone += (HEADERS + tile::encode(&new, old.as_deref(), step)?.1.len()) as f64;
            }
            alone *= packet.cells.len() as f64 / count as f64;
        }
        drop(old);
        drop(base);
        for cell in same {
            rec.base.show(cell);
            rec.dirty.remove(&cell);
            rec.revealed.remove(&cell);
        }
        let Some((slot, packet)) = packet else {
            return Ok(done);
        };
        let (body, fresh) = (packet.body, packet.cells);
        // A key's echo says nothing about a page.
        if cells.len() > FEW {
            rec.worth.bytes.add(alone - (HEADERS + body.len()) as f64, fresh.len());
            measure(&mut rec.worth.seconds, coding, fresh.len());
            rec.worth.looked = Some(self.now);
        }
        let top = packet.rows.start as i32 * 32;
        let rect = Rect::new(0, top, shape.width as i32, (packet.rows.end as i32 * 32).min(shape.height as i32) - top);
        let payload = rec.tile_payload(rect, TAG, &body);
        let n = 16 + payload.len();
        let marks = if rec.lane == CONTROL { Vec::new() } else { fresh.iter().map(|&cell| (w.key, cell)).collect() };
        // Noise gains nothing from company, and there must be credit for it all.
        if body.len() >= raw || !self.flow.overdraw(rec.lane, wire::WINDOW_TILE, &payload, marks, self.now)? {
            for cell in fresh {
                if !self.single(rec, cell, background)? {
                    return Ok(cells.iter().position(|c| *c == cell).unwrap_or(0));
                }
            }
            return Ok(done);
        }
        self.taught.give(slot, packet.state, rec, self.flow);
        if background {
            self.flow.background_tokens -= n as f64;
        }
        let priority = fresh.iter().any(|&cell| self.pointer == Some(cell));
        // A jump to the pointer must not rewind the ordinary scan.
        if let Some(&last) = cells[..done].last().filter(|&&last| self.pointer != Some(last)) {
            rec.cursor = (last + 1) % w.tile_count();
        }
        if fresh.len() > 4 {
            rec.follow_scroll(self.flow, self.now);
        }
        for cell in fresh {
            rec.commit_cell(cell, self.now, self.stats);
        }
        self.record(rec, n, priority);
        Ok(done)
    }

    /// Admits one cell by itself. Only an admitted update moves its base.
    fn single(&mut self, rec: &mut Record, cell: usize, background: bool) -> Result<bool> {
        let w = self.window;
        let rect = w.tile_rect(cell);
        self.stats.encoded_source_bytes += (rect.w * rect.h * 4) as u64;
        self.stats.encode_attempts += 1;
        let base = rec.base.read();
        let new = base.news(w, cell)?.map(|new| {
            let old = base.pixels(w, cell).map(Pixels::joined);
            tile::encode(&new.joined(), old.as_deref(), self.format.bytes_per_pixel(w.signature.alpha))
        });
        drop(base);
        if let Some((tag, data)) = new.transpose()? {
            let payload = rec.tile_payload(rect, tag, &data);
            let n = 16 + payload.len();
            if background && n as f64 > self.flow.background_tokens {
                return Ok(true);
            }
            if !self.flow.media(rec.lane, wire::WINDOW_TILE, &payload, Some((w.key, cell)), self.now)? {
                return Ok(false);
            }
            if background {
                self.flow.background_tokens -= n as f64;
            }
            rec.commit_cell(cell, self.now, self.stats);
            self.record(rec, n, self.pointer == Some(cell));
        } else {
            rec.base.show(cell);
            rec.dirty.remove(&cell);
            rec.revealed.remove(&cell);
            self.stats.unchanged_tiles += 1;
        }
        if self.pointer != Some(cell) || rec.cursor == cell {
            rec.cursor = (cell + 1) % w.tile_count();
        }
        Ok(true)
    }

    fn record(&mut self, rec: &mut Record, n: usize, priority: bool) {
        rec.pointer_served = priority;
        rec.last[rec.lane] = self.flow.lanes[rec.lane].sequence;
        self.stats.window_tiles += 1;
        self.stats.window_tile_bytes += n as u64;
        rec.motion.tile_bytes += n as u64;
    }
}

/// The viewer's pixels to learn from, for this many cells at most: those
/// that change, then those nearest to the first of them.
fn known<'r>(base: &'r Shown, w: &'r Window, cells: &[usize], most: usize) -> Vec<(usize, Pixels<'r>)> {
    let most = most.clamp(1, MAX_LEARNED);
    let mut old: Vec<_> = cells.iter().copied().filter(|&cell| base.has(cell)).take(most).collect();
    let changing: std::collections::BTreeSet<_> = cells.iter().copied().collect();
    let first = cells[0];
    let more = most.min(32 + 4 * cells.len()).saturating_sub(old.len());
    let before = base.known().rev().skip_while(|&cell| cell >= first);
    let after = base.known().skip_while(|&cell| cell < first);
    let mut near: Vec<_> = before.take(more).chain(after.take(more + cells.len())).filter(|cell| !changing.contains(cell)).collect();
    near.sort_by_key(|cell| cell.abs_diff(first));
    old.extend(near.into_iter().take(more));
    // Steps from one to the next cost nothing in this order.
    old.sort_unstable();
    old.into_iter().filter_map(|cell| Some((cell, base.pixels(w, cell)?))).collect()
}

/// An unoptimized build would say nothing about the processor.
fn measure(cost: &mut Mean, time: Duration, cells: usize) {
    if cells > 0 && !cfg!(debug_assertions) {
        cost.add(time.as_secs_f64(), cells);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_go_by_themselves_where_the_link_outruns_the_processor_or_nothing_is_saved() {
        let now = Instant::now();
        let mut worth = Worth::default();
        assert!(!worth.hurried(1e9, now), "nothing is known yet");
        worth.looked = Some(now);
        for (seconds, bytes, rate, hurried) in [
            (2e-5, 256.0, 1e6, false), (2e-4, 256.0, 1e6, false), (2e-4, 256.0, 1e7, true), (1e-3, 256.0, 128e3, false),
            (1e-3, 256.0, 1e6, true), (1e-3, 2400.0, 1e6, false), (2e-5, -10.0, 1e3, true),
        ] {
            (worth.seconds, worth.bytes) = (Mean::new(seconds), Mean::new(bytes));
            assert_eq!(worth.hurried(rate, now), hurried, "{seconds} {bytes} {rate}");
        }
        assert!(!worth.hurried(1e6, now + Duration::from_secs(3)), "it looks again");
    }

    #[test]
    fn a_large_sample_soon_outweighs_a_guess() {
        let mut mean = Mean::new(1e-3);
        for cells in [2, 8, 30, 100] {
            mean.add(8e-6 * cells as f64, cells);
        }
        assert!((8e-6..2e-5).contains(&mean.each()), "{}", mean.each());
    }
}
