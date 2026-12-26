// SPDX-License-Identifier: Apache-2.0
//! Optional, single-stream motion delivery. Exact tiles retain priority and
//! never use decoded video as a delta, scroll or pattern source.
mod motion;
mod worker;
pub(super) use motion::Watch;

use super::{Flow, Record, Rect, Stats, Window, CONTROL, SCREEN};
use rdproto::{
    tile::PixelFormat,
    video::{self, Region, Stream},
    wire::{self, Result},
};
use std::collections::BTreeMap;
use std::os::fd::{AsFd, BorrowedFd};
use std::time::{Duration, Instant};
use worker::{Encoded, Job, Output, Worker};

const IDLE: Duration = Duration::from_millis(400);
const NORMAL_MS: u32 = 42;
const SLOW_MS: u32 = 167;

#[derive(Default)]
pub(super) struct Video {
    pub enabled: bool,
    pub errors: u64,
    generation: u32,
    active: Option<Live>,
    // An END or SCENE on the other lane must retire the preceding stream first.
    barrier: Option<(usize, u32)>,
    retry: Option<Instant>,
}

struct Live {
    key: u64,
    region: Region,
    area: Rect,
    cells: Vec<usize>,
    lane: usize,
    worker: Worker,
    changed: bool,
    /// Of the cells that show in the last picture, if others were hidden.
    look: Option<u64>,
    ending: bool,
    sent: bool,
    frame: u32,
    pending: Option<Encoded>,
    offset: usize,
    next: Instant,
    idle: Instant,
    period: Duration,
    last_picture: Option<Instant>,
    speed: i32,
    ms: u32,
    kbps: u32,
    pressure: u8,
    spare_frames: u8,
    divisor: u16,
}

impl Video {
    pub fn streaming(&self) -> bool {
        self.active.is_some()
    }
    pub fn region(&self) -> Option<serde_json::Value> {
        let v = self.active.as_ref().filter(|v| !v.ending)?;
        Some(serde_json::json!({
            "window":v.key, "rect":v.area.tuple(), "coded":v.region.coded,
            "generation":v.region.stream.generation,
        }))
    }
    pub fn lane(&self, key: u64) -> Option<usize> {
        self.active
            .as_ref()
            .filter(|v| v.key == key)
            .map(|v| v.lane)
    }

    pub fn interval(&self, key: u64) -> Option<Duration> {
        self.active
            .as_ref()
            .filter(|v| v.key == key && !v.ending)
            .map(|v| Duration::from_millis(v.ms.into()))
    }

    pub fn fd(&self) -> Option<BorrowedFd<'_>> {
        let v = self.active.as_ref()?;
        (v.worker.busy && !v.ending).then(|| v.worker.wake.as_fd())
    }

    pub fn deadline(&self) -> Option<Instant> {
        let v = self.active.as_ref()?;
        if v.pending.is_some() || v.ending || v.worker.busy {
            return None;
        }
        Some(if v.changed {
            v.next.min(v.idle)
        } else {
            v.idle
        })
    }

    pub fn ready(&self, now: Instant) -> bool {
        self.active
            .as_ref()
            .is_some_and(|v| v.pending.is_some() || v.ending)
            || self.deadline().is_some_and(|at| now >= at)
    }

    pub fn poll(&mut self, now: Instant) {
        let Some(v) = &mut self.active else { return };
        match v.worker.poll() {
            Some(Ok(Output::Picture(frame))) => {
                if !v.period.is_zero() {
                    if let Some(previous) = v.last_picture.replace(now) {
                        // Resume the ordinary repair delay when motion speeds up.
                        v.period = now.saturating_duration_since(previous).min(v.period);
                    }
                }
                v.pending = Some(frame);
                v.idle = now + v.idle_delay();
            }
            Some(Ok(Output::Sparse)) => v.ending = true,
            Some(Err(_)) => {
                self.errors += 1;
                v.ending = true;
                self.retry = Some(now + Duration::from_secs(5));
            }
            _ => {}
        }
    }

    pub fn stop(&mut self) {
        if let Some(v) = self.active.as_mut() {
            v.ending = true;
        }
    }

    pub fn reset_screen(&mut self, records: &mut BTreeMap<u64, Record>) {
        if self.barrier.is_some_and(|(lane, _)| lane == SCREEN) {
            self.barrier = None;
        }
        if self.active.as_ref().is_some_and(|v| v.lane == SCREEN) {
            self.repair(records);
        }
    }

    // Repair the whole footprint, including fragments already acknowledged and
    // cells that have returned to their pre-video values.
    fn repair(&mut self, records: &mut BTreeMap<u64, Record>) {
        let Some(v) = self.active.take() else { return };
        if let Some(r) = records
            .get_mut(&v.key)
            .filter(|r| r.epoch == v.region.stream.epoch)
        {
            r.repair.extend(v.cells.iter().copied());
            r.dirty.extend(v.cells);
            r.drop_batch();
            r.motion = Watch::default();
        }
    }

    pub fn consider(
        &mut self,
        rec: &mut Record,
        w: &Window,
        ready: &mut Vec<usize>,
        flow: &Flow,
        format: PixelFormat,
        now: Instant,
    ) -> Result<()> {
        if !self.enabled
            || self
                .active
                .as_ref()
                .is_some_and(|v| v.key != w.key || v.ending || ready.len() <= v.cells.len())
            || self.retry.is_some_and(|at| now < at)
            || self.barrier.is_some_and(|(l, seq)| seq > flow.lanes[l].ack)
            || rec.video_scene > flow.lanes[CONTROL].ack
            || rec.wait_scene > flow.lanes[CONTROL].ack
            || flow.rate() < 8_000.0
        {
            return Ok(());
        }
        let Some(motion::Candidate { area, period }) =
            motion::candidate(w, rec, ready, format, flow, now)?
        else {
            return Ok(());
        };
        if let Some(v) = &mut self.active {
            // A player can enlarge inside the same window. Only reconsider
            // when sustained motion outside the stream exceeds its size.
            // End the old chain before sampling the whole window again.
            if area.w * area.h > v.area.w * v.area.h {
                v.ending = true;
            }
            return Ok(());
        }
        let cells = motion::coverage(area, usize::from(w.signature.width).div_ceil(64));
        // A different rectangle must not reveal a stale underlying cell.
        // A new keyframe can safely supersede the entire remaining preview.
        // Hidden cells are stale like any others until they show.
        if rec.repair.iter().any(|t| rec.visible.contains(t) && cells.binary_search(t).is_err()) {
            return Ok(());
        }
        let Some(generation) = self.generation.checked_add(1) else {
            return Ok(());
        };
        let region = Region {
            stream: Stream {
                window: rec.id,
                epoch: rec.epoch,
                generation,
            },
            x: area.x as u16,
            y: area.y as u16,
            width: area.w as u16,
            height: area.h as u16,
            coded: (area.w as u16, area.h as u16),
        };
        let Ok(worker) = Worker::start(region) else {
            self.errors += 1;
            self.retry = Some(now + Duration::from_secs(5));
            return Ok(());
        };
        let mut v = Live {
            key: w.key,
            region,
            area,
            cells,
            lane: rec.lane,
            worker,
            changed: true,
            look: None,
            ending: false,
            sent: false,
            frame: 1,
            pending: None,
            offset: 0,
            next: now,
            idle: now + IDLE,
            period,
            last_picture: None,
            speed: -8,
            ms: NORMAL_MS,
            kbps: 0,
            pressure: 0,
            spare_frames: 0,
            divisor: 1,
        };
        v.submit(w, flow, now)?;
        // The client keeps its exact cache. Forgetting these sender bases
        // guarantees that the first exact repair is always a replacement.
        for t in &v.cells {
            rec.repair.remove(t);
            rec.dirty.remove(t);
            rec.base.remove(*t);
            rec.revealed.remove(t);
        }
        ready.retain(|t| rec.dirty.contains(t));
        rec.drop_batch();
        rec.probe_until = None;
        self.generation = generation;
        self.active = Some(v);
        Ok(())
    }

    pub fn prepare(
        &mut self,
        windows: &[Window],
        records: &mut BTreeMap<u64, Record>,
        flow: &mut Flow,
        now: Instant,
    ) -> Result<()> {
        let Some(v) = self.active.as_mut() else {
            return Ok(());
        };
        let Some(rec) = records
            .get_mut(&v.key)
            .filter(|r| r.epoch == v.region.stream.epoch && r.id == v.region.stream.window)
        else {
            self.active = None;
            self.barrier = Some((CONTROL, flow.lanes[CONTROL].sequence));
            return Ok(());
        };
        let w = windows
            .iter()
            .find(|w| w.key == v.key)
            .ok_or("unknown VP8 window")?;
        if v.lane == SCREEN && !flow.screen
            || w.capture_blocked
            || rec.native
            || rec.seen(&v.cells) * 2 < v.cells.len()
            || !w.opaque(v.area.offset(w.x, w.y))
                && v.cells
                    .iter()
                    .any(|&t| !w.opaque(w.tile_rect(t).offset(w.x, w.y)))
        {
            v.ending = true;
        }
        for t in &v.cells {
            v.changed |= rec.dirty.remove(t);
        }
        // Motion that only goes on under another window keeps no video going.
        let look = if v.changed && rec.seen(&v.cells) < v.cells.len() {
            Some(motion::look(w, v.cells.iter().filter(|t| rec.visible.contains(t)))?)
        } else {
            None
        };
        v.changed &= look.is_none() || look != v.look;
        rec.drop_batch();
        // A stalled transport can hold a keyframe longer than the idle timer.
        // Complete it before considering a timeout or another source image.
        if !v.worker.busy && v.pending.is_none() && now >= v.idle {
            v.ending = true;
        }
        if v.ending {
            if v.sent {
                if !v.end(rec, flow, now)? {
                    return Ok(());
                }
                self.barrier = Some((v.lane, rec.last[v.lane]));
            }
            self.repair(records);
            return Ok(());
        }

        // A screen connection can arrive several seconds after WELCOME.
        // Keep the same footprint and pacing through the handoff. The new
        // reader needs a keyframe only if the old one received any bytes.
        let promote = v.lane == CONTROL && flow.screen;
        if promote && !v.sent {
            v.lane = SCREEN;
        }
        let restart = promote && v.sent;
        if !restart && (!v.changed || v.worker.busy || v.pending.is_some() || now < v.next) {
            return Ok(());
        }
        let divisor = if v.pressure >= 4 && v.divisor < 4 {
            v.divisor * 2
        } else if v.spare_frames >= 48 && v.divisor > 1 {
            v.divisor / 2
        } else {
            v.divisor
        };
        if restart || divisor != v.divisor {
            let generation = self
                .generation
                .checked_add(1)
                .ok_or("VP8 generation wrapped")?;
            if !v.end(rec, flow, now)? {
                return Ok(());
            }
            self.barrier = Some((v.lane, rec.last[v.lane]));
            if restart {
                v.lane = SCREEN;
            }
            self.generation = generation;
            if v.restart(generation, divisor, now).is_err() {
                self.errors += 1;
                self.retry = Some(now + Duration::from_secs(5));
                self.repair(records);
                return Ok(());
            }
        }
        let cols = usize::from(w.signature.width).div_ceil(64);
        if v.cells
            .iter()
            .any(|&t| w.source_dirty.contains(&(t / cols / 2 * cols + t % cols)))
        {
            v.next = now + Duration::from_millis(16);
        } else {
            v.look = look;
            v.submit(w, flow, now)?;
        }
        Ok(())
    }

    // Called after the ordinary media pass so control and exact work can win.
    pub fn send(
        &mut self,
        records: &mut BTreeMap<u64, Record>,
        flow: &mut Flow,
        stats: &mut Stats,
        now: Instant,
    ) -> Result<()> {
        let Some(v) = &mut self.active else {
            return Ok(());
        };
        if v.ending {
            return Ok(());
        }
        let Some(frame) = &v.pending else {
            return Ok(());
        };
        let rec = records
            .get_mut(&v.key)
            .ok_or("missing VP8 delivery record")?;
        let lane = v.lane;
        if rec.lane != lane {
            // The first fragment on screen must not overtake END on control.
            if rec.last[rec.lane] > flow.lanes[rec.lane].ack {
                return Ok(());
            }
            rec.lane = lane;
        }
        let typing = flow.typing(now);
        flow.input_limited |= typing;
        let reserve = if typing { 1024 } else { 0 };
        let rate = flow.rate().min(flow.bandwidth());
        // Keep a single write short on narrow links. Before a screen lane
        // joins, even a full keyframe shares an ordered stream with input.
        let burst = if typing || lane == CONTROL {
            (rate * 0.016).ceil().max(512.0) as usize
        } else {
            usize::MAX
        };
        let mut left = flow.background_budget(now).map_or(burst, |cap| {
            burst.min(cap.saturating_sub(flow.lanes[lane].flight))
        });
        while v.offset < frame.data.len() {
            // A video fragment can be shorter than a tile. Leave room for a
            // key echo even if no input damage was ready on this pass.
            let room = (flow.tokens as usize)
                .min(flow.flight_limit().saturating_sub(flow.flight()))
                .saturating_sub(reserve)
                .min(flow.burst_bytes().saturating_sub(flow.lanes[lane].queued))
                .min(left);
            let remaining = frame.data.len() - v.offset;
            let n = room
                .saturating_sub(16 + video::HEADER)
                .min(wire::MAX_PAYLOAD - video::HEADER)
                .min(16 * 1024)
                .min(remaining);
            if n == 0 || n < 128 && n < remaining {
                break;
            }
            let payload = v.region.fragment(v.frame, &frame.data, v.offset, n)?;
            if !flow.media(lane, video::DATA, &payload, None, now)? {
                break;
            }
            v.offset += n;
            left -= 16 + payload.len();
            v.sent = true;
            stats.video_bytes += (16 + payload.len()) as u64;
            rec.last[lane] = flow.lanes[lane].sequence;
        }
        if v.offset == frame.data.len() {
            let frame = v.pending.take().unwrap();
            stats.video_frames += 1;
            stats.video_encode_us += frame.elapsed.as_micros() as u64;
            if frame.data[0] & 1 == 0 {
                stats.video_keyframes += 1;
            }
            v.offset = 0;
            v.frame = v.frame.checked_add(1).ok_or("VP8 frame sequence wrapped")?;
            v.idle = now + v.idle_delay();
            v.adapt(flow, &frame);
        }
        Ok(())
    }
}

impl Live {
    fn idle_delay(&self) -> Duration {
        IDLE.max(self.period * 3 / 2)
    }

    // Allow a slow source more bits per picture without delaying later
    // input behind a whole multi-second frame's worth of encoded data.
    fn picture_ms(&self) -> u32 {
        self.ms.max(self.period.as_millis().min(250) as u32)
    }

    fn restart(&mut self, generation: u32, divisor: u16, now: Instant) -> std::io::Result<()> {
        if self.divisor != divisor {
            self.divisor = divisor;
            self.pressure = 0;
            self.spare_frames = 0;
        }
        self.region.coded = (
            self.region.width.div_ceil(divisor),
            self.region.height.div_ceil(divisor),
        );
        self.region.stream.generation = generation;
        self.worker = Worker::start(self.region)?;
        self.frame = 1;
        self.offset = 0;
        self.pending = None;
        self.sent = false;
        self.changed = true;
        self.idle = now + IDLE;
        Ok(())
    }

    fn end(&self, rec: &mut Record, flow: &mut Flow, now: Instant) -> Result<bool> {
        if !flow.media(
            self.lane,
            video::END,
            &self.region.stream.encode(),
            None,
            now,
        )? {
            return Ok(false);
        }
        rec.last[self.lane] = flow.lanes[self.lane].sequence;
        Ok(true)
    }

    fn submit(&mut self, w: &Window, flow: &Flow, now: Instant) -> Result<()> {
        // Reserve capacity for the other windows, SSH overhead and interaction.
        let rate = flow.bandwidth().min(flow.rate());
        let fraction = if flow.typing(now) { 0.25 } else { 0.65 };
        let target = (rate * fraction * 8.0 / 1000.0) as u32;
        // About 0.35 bits per coded pixel at 24 fps, or 1.92 Mb/s for
        // 640x360. A fast link need not make a small preview expensive.
        let ceiling =
            (u32::from(self.region.coded.0) * u32::from(self.region.coded.1) / 120).max(96);
        let kbps = target.clamp(16, ceiling.min(24_000));
        if kbps.abs_diff(self.kbps) > self.kbps / 8 {
            self.kbps = kbps;
        }
        let job = Job {
            pixels: motion::crop(w, self.area)?,
            speed: self.speed,
            kbps: self.kbps,
            duration_ms: self.picture_ms(),
        };
        self.changed = false;
        self.next = now + Duration::from_millis(self.ms.into());
        if !self.worker.submit(job) {
            self.ending = true;
        }
        Ok(())
    }

    fn adapt(&mut self, flow: &Flow, frame: &Encoded) {
        let encode_ms = frame.elapsed.as_secs_f64() * 1000.0;
        let wire_ms = frame.data.len() as f64 * 1000.0 / flow.rate().max(1.0);
        // Ignore startup and keyframe spikes. Speed up the search first,
        // then reduce cadence. CBR adjusts quantization as the budget changes.
        if frame.data[0] & 1 == 0 {
            return;
        }
        let budget_ms = f64::from(self.picture_ms());
        let busy = encode_ms * 2.0 > budget_ms;
        let slow = wire_ms > budget_ms || flow.queue_ms().unwrap_or(0.0) > 120.0;
        // Doubling both dimensions adds roughly four times the pixels.
        // Small packets during a deliberate bitrate cut for typing are
        // not evidence that the larger picture will fit.
        if self.divisor > 1
            && !slow
            && !flow.input_limited
            && self.ms == NORMAL_MS
            && encode_ms * 6.0 < f64::from(self.ms)
            && wire_ms * 4.0 < f64::from(self.ms)
        {
            self.spare_frames = self.spare_frames.saturating_add(1);
        } else {
            self.spare_frames = 0;
        }
        if busy && self.speed > -16 {
            self.speed = -16;
        } else if busy || slow {
            if self.ms < SLOW_MS {
                self.ms = (self.ms + self.ms / 3).min(SLOW_MS);
            } else if self.divisor < 4 {
                self.pressure = self.pressure.saturating_add(1);
            }
        } else {
            self.pressure = self.pressure.saturating_sub(1);
            self.ms = self.ms.saturating_sub(3).max(NORMAL_MS);
        }
    }
}
