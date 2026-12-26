// SPDX-License-Identifier: Apache-2.0
//! Cells that the viewer keeps, so that windows can go back to them without
//! their pixels: another tab, the page before, a menu that opens again. It
//! keeps what stayed for a while. This side remembers just a digest of each.
use super::{cpu_time, Flow, Record, Stats, Window, CONTROL, SCREEN};
use crate::{shown::Pixels, window::Rect};
use rdproto::{
    history::{self, KEEP, MAX_CELLS, RECALL, SLOTS},
    tile::PixelFormat,
    wire::{self, Result},
};
use std::collections::{hash_map::RandomState, BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::BuildHasher;
use std::time::{Duration, Instant};

/// How long a cell must stay to be kept, and how many of them make a packet.
const STILL: Duration = Duration::from_millis(500);
const ENOUGH: usize = 16;
/// When to try again if something is in the way.
const LATER: Duration = Duration::from_millis(100);
/// With fewer cells to send, looking for them isn't worth it.
const MANY: usize = 8;
/// The processor time of one look, in a build that is optimized or not.
const TIME: Duration = Duration::from_millis(if cfg!(debug_assertions) { 100 } else { 3 });

/// A cell's shape and pixels in 128 bits. The keys are random, so no app can
/// make two cells that share them.
type Digest = [u64; 2];

/// A packet that keeps cells and isn't acknowledged yet.
struct Sent {
    lane: usize,
    sequence: u32,
    window: (u32, u32),
    /// The slot of the first cell. The others follow it.
    first: usize,
    /// None if the viewer may keep other pixels.
    cells: Vec<(usize, Option<Digest>)>,
}

pub(super) struct History {
    keys: [RandomState; 2],
    /// What the viewer has in each slot, and where a digest is.
    slots: Vec<Option<Digest>>,
    places: HashMap<Digest, usize>,
    /// The slot to fill next. The oldest go first.
    next: usize,
    sent: Vec<Sent>,
    /// The last packet on each lane that read slots.
    read: [u32; 2],
}

impl Default for History {
    fn default() -> Self {
        Self { keys: Default::default(), slots: vec![None; SLOTS], places: HashMap::new(), next: 0, sent: Vec::new(), read: [0; 2] }
    }
}

/// What the history has to know about a window's cells.
#[derive(Default)]
pub(super) struct Watch {
    /// When the viewer got the cells that it may not have kept.
    changed: BTreeMap<usize, Instant>,
    /// When to look at them.
    pub due: Option<Instant>,
    /// Cells to send that the viewer hasn't kept.
    unknown: BTreeSet<usize>,
}

impl Watch {
    pub fn shown(&mut self, cell: usize, now: Instant) {
        self.changed.insert(cell, now);
        self.due.get_or_insert(now + STILL);
    }

    pub fn damaged(&mut self, cell: usize) {
        self.unknown.remove(&cell);
    }
}

impl History {
    fn digest(&self, rect: Rect, format: PixelFormat, alpha: bool, pixels: &[u8]) -> Digest {
        self.keys.each_ref().map(|key| key.hash_one((rect.w, rect.h, format.name(), alpha, pixels)))
    }

    fn fill(&mut self, slot: usize, digest: Option<Digest>) {
        if let Some(old) = std::mem::replace(&mut self.slots[slot], digest) {
            if self.places.get(&old) == Some(&slot) {
                self.places.remove(&old);
            }
        }
        if let Some(digest) = digest {
            self.places.insert(digest, slot);
        }
    }

    pub fn clear(&mut self) {
        self.slots.fill(None);
        self.places.clear();
        self.sent.iter_mut().flat_map(|sent| &mut sent.cells).for_each(|cell| cell.1 = None);
    }

    /// Counts slots as filled once their packet has arrived.
    pub fn settle(&mut self, flow: &Flow) {
        while let Some(i) = self.sent.iter().position(|sent| sent.sequence <= flow.lanes[sent.lane].ack) {
            let sent = self.sent.remove(i);
            for (i, (_, digest)) in sent.cells.into_iter().enumerate() {
                self.fill((sent.first + i) % SLOTS, digest);
            }
        }
    }

    /// The screen lane is gone, with what it carried.
    pub fn screen_reset(&mut self) {
        self.sent.retain(|sent| sent.lane != SCREEN);
        self.read[SCREEN] = 0;
    }

    /// A SCENE can overtake the screen lane. The viewer then drops what that
    /// has for windows and epochs that are gone.
    pub fn scene(&mut self, exists: impl Fn((u32, u32)) -> bool) {
        self.sent.retain(|sent| sent.lane != SCREEN || exists(sent.window));
    }

    /// New pixels of these cells can overtake their packet on the other lane.
    pub fn overtake(&mut self, rec: &Record, cells: &[usize]) {
        for sent in self.sent.iter_mut().filter(|sent| sent.window == (rec.id, rec.epoch) && sent.lane != rec.lane) {
            for cell in cells {
                if let Ok(i) = sent.cells.binary_search_by_key(cell, |c| c.0) {
                    sent.cells[i].1 = None;
                }
            }
        }
    }

    /// Shows the cells again that the viewer has kept, and leaves the others
    /// in `cells`. False means that the lane has no room for that now.
    #[allow(clippy::too_many_arguments)]
    pub fn recall(&mut self, w: &Window, rec: &mut Record, cells: &mut Vec<usize>, format: PixelFormat, flow: &mut Flow, stats: &mut Stats,
        tick: u64, now: Instant) -> Result<bool> {
        if rec.native || self.places.is_empty() || cells.len() <= MANY {
            return Ok(true);
        }
        let deadline = cpu_time() + TIME;
        let mut found = Vec::new();
        for &cell in cells.iter() {
            if rec.watch.unknown.contains(&cell) {
                continue;
            }
            // What keeps changing never stayed.
            if rec.hot(cell, tick) {
                rec.watch.unknown.insert(cell);
                continue;
            }
            if cpu_time() >= deadline {
                break;
            }
            let rect = w.tile_rect(cell);
            let pixels = w.cell(rect, format)?;
            match self.places.get(&self.digest(rect, format, w.signature.alpha, &pixels)) {
                Some(&slot) => found.push((cell, slot)),
                None => _ = rec.watch.unknown.insert(cell),
            }
        }
        for pairs in found.chunks(MAX_CELLS) {
            let payload = rec.tile_payload(rows(w, pairs), RECALL, &history::encode(pairs));
            let marks = pairs.iter().map(|&(cell, _)| (w.key, cell)).collect();
            if !flow.media_cells(rec.lane, wire::WINDOW_TILE, &payload, marks, now)? {
                return Ok(false);
            }
            rec.last[rec.lane] = flow.lanes[rec.lane].sequence;
            self.read[rec.lane] = rec.last[rec.lane];
            stats.window_tiles += 1;
            stats.window_tile_bytes += 16 + payload.len() as u64;
            stats.recalled_cells += pairs.len() as u64;
            for &(cell, _) in pairs {
                rec.commit_cell(cell, now, stats);
                rec.watch.changed.remove(&cell);
            }
        }
        // The rest waits until it was looked up.
        cells.retain(|cell| rec.watch.unknown.contains(cell));
        Ok(true)
    }

    /// Has the viewer keep the cells of a window that stayed for a while.
    pub fn keep(&mut self, w: &Window, rec: &mut Record, format: PixelFormat, flow: &mut Flow, stats: &mut Stats, now: Instant) -> Result<()> {
        if rec.watch.due.is_none_or(|due| now < due) {
            return Ok(());
        }
        let lane = if flow.screen { SCREEN } else { CONTROL };
        // The viewer must have those pixels, and no packet may still have to
        // read or fill the slots that go.
        let idle = |last: [u32; 2]| (0..2).all(|lane| last[lane] <= flow.lanes[lane].ack);
        let filling: usize = self.sent.iter().map(|sent| sent.cells.len()).sum();
        if !idle(rec.last) || !idle(self.read) || filling + MAX_CELLS > SLOTS {
            rec.watch.due = Some(now + LATER);
            return Ok(());
        }
        let deadline = cpu_time() + TIME;
        let (mut fresh, mut new) = (Vec::new(), HashSet::new());
        let (mut done, mut due) = (Vec::new(), None);
        for (&cell, &at) in &rec.watch.changed {
            if now < at + STILL {
                due = Some(due.map_or(at + STILL, |due: Instant| due.min(at + STILL)));
                continue;
            }
            if fresh.len() == MAX_CELLS || cpu_time() >= deadline {
                due = Some(now);
                break;
            }
            // One colour costs less than looking for it.
            let base = rec.base.read();
            let pixels = base.pixels(w, cell).map(Pixels::joined).filter(|pixels| {
                let step = format.bytes_per_pixel(w.signature.alpha);
                pixels[step..] != pixels[..pixels.len() - step]
            });
            let digest = pixels.map(|pixels| self.digest(w.tile_rect(cell), format, w.signature.alpha, &pixels));
            match digest.filter(|digest| !self.places.contains_key(digest) && new.insert(*digest)) {
                Some(digest) => fresh.push((cell, digest)),
                None => done.push(cell),
            }
        }
        for cell in done {
            rec.watch.changed.remove(&cell);
        }
        rec.watch.due = due;
        if fresh.len() < ENOUGH.min(w.tile_count().div_ceil(2)) {
            return Ok(());
        }
        let first = self.next;
        let pairs: Vec<_> = fresh.iter().zip(0..).map(|(&(cell, _), i)| (cell, (first + i) % SLOTS)).collect();
        let payload = rec.tile_payload(rows(w, &pairs), KEEP, &history::encode(&pairs));
        if !flow.media_cells(lane, wire::WINDOW_TILE, &payload, Vec::new(), now)? {
            rec.watch.due = Some(now + LATER);
            return Ok(());
        }
        for (cell, slot) in pairs {
            self.fill(slot, None);
            rec.watch.changed.remove(&cell);
        }
        stats.window_tiles += 1;
        stats.window_tile_bytes += 16 + payload.len() as u64;
        stats.kept_cells += fresh.len() as u64;
        self.next = (first + fresh.len()) % SLOTS;
        self.sent.push(Sent {
            lane,
            sequence: flow.lanes[lane].sequence,
            window: (rec.id, rec.epoch),
            first,
            cells: fresh.into_iter().map(|(cell, digest)| (cell, Some(digest))).collect(),
        });
        Ok(())
    }
}

/// The rows of a window that some cells are in.
fn rows(w: &Window, pairs: &[(usize, usize)]) -> Rect {
    let top = |pair: &(usize, usize)| w.tile_rect(pair.0).y;
    let (first, last) = (top(&pairs[0]), top(&pairs[pairs.len() - 1]));
    Rect::new(0, first, w.signature.width.into(), (last + 32).min(w.signature.height.into()) - first)
}
