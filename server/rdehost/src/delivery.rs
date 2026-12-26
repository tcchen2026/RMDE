// SPDX-License-Identifier: Apache-2.0
use crate::{
    pacing::{Adaptive, Sent},
    window::{covered, scene_start, scene_windows, Rect, Signature, Window},
};
use rdproto::{
    draw,
    scene::{self, Entry},
    tile,
    wire::{self, Result},
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{self, Write};
use std::time::{Duration, Instant};

mod cells;
mod history;
mod scroll;
mod taught;
mod video;

fn cpu_time() -> Duration {
    let time = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

struct InFlight {
    sequence: u32,
    /// The order across lanes, for the estimator's rounds.
    order: u32,
    bytes: usize,
    queued_at: Instant,
    sent: Option<Sent>,
    app_limited: bool,
    /// The cells it wrote, resent as replacements if a screen lane drops it.
    cells: Vec<(u64, usize)>,
}

/// The control lane: the attachment's own connection (lanes-v1).
pub const CONTROL: usize = 0;
/// The active screen lane, when one is connected.
pub const SCREEN: usize = 1;
/// With a screen lane, interactive frames may use this much flight on the
/// control lane even when bulk frames on the screen lane fill the limit.
const CONTROL_FLIGHT: usize = 32 * 1024;
// A busy cell can stay hot indefinitely. Its allowance must fit the
// largest raw RGB565 + alpha cell, including both headers.
const MIN_BACKGROUND_BURST: f64 = (16 + 17 + 64 * 32 * 3) as f64;

/// One connection's outbound queue and media sequence.
#[derive(Default)]
pub struct Lane {
    out: VecDeque<Vec<u8>>,
    offset: usize,
    pub queued: usize,
    cursor_queued: usize,
    pub flight: usize,
    pub sequence: u32,
    pub ack: u32,
    pub sent_sequence: u32,
    inflight: VecDeque<InFlight>,
}

impl Lane {
    /// Keep adjacent frames in one write without copying their payloads.
    fn write_pending(&self, output: &mut impl Write, mut limit: usize) -> io::Result<usize> {
        let mut parts = [io::IoSlice::new(&[]); 32];
        let mut count = 0;
        for (index, frame) in self.out.iter().take(parts.len()).enumerate() {
            let offset = if index == 0 { self.offset } else { 0 };
            let n = (frame.len() - offset).min(limit);
            parts[index] = io::IoSlice::new(&frame[offset..offset + n]);
            count += 1;
            limit -= n;
            if limit == 0 {
                break;
            }
        }
        if count == 1 {
            output.write(&parts[0])
        } else {
            output.write_vectored(&parts[..count])
        }
    }

    fn push(&mut self, bytes: Vec<u8>) {
        self.queued += bytes.len();
        if bytes[5] == rdproto::cursor::KIND {
            self.cursor_queued += bytes.len();
        }
        self.out.push_back(bytes);
    }
    /// When the oldest unacknowledged frame was queued.
    pub fn oldest(&self) -> Option<Instant> {
        self.inflight.front().map(|f| f.queued_at)
    }
}

/// Pacing and admission for an attachment: one estimator and one token
/// bucket over all of its lanes.
pub struct Flow {
    pub lanes: [Lane; 2],
    /// A screen lane is attached; without one, all media goes on control.
    pub screen: bool,
    order: u32,
    sent_order: u32,
    pub credit: usize,
    pacing: Option<Adaptive>,
    pub app_limited: bool,
    input_until: Option<Instant>,
    input_limited: bool,
    pub cap: u32,
    pub tokens: f64,
    pub background_tokens: f64,
    send_tokens: f64,
    token_time: Instant,
    rx_time: Instant,
    pub command_tokens: f64,
    pub message_tokens: f64,
    pub bytes_sent: u64,
    pub max_queue: usize,
    pub max_flight: usize,
}

impl Flow {
    pub fn new(cap: u32, credit: usize, now: Instant) -> Self {
        let tokens = (f64::from(cap) * 0.064).max(8192.0);
        Self {
            lanes: Default::default(),
            screen: false,
            order: 0,
            sent_order: 0,
            credit,
            pacing: None,
            app_limited: false,
            input_until: None,
            input_limited: false,
            cap,
            tokens,
            background_tokens: (tokens * 0.1).max(MIN_BACKGROUND_BURST),
            send_tokens: tokens,
            token_time: now,
            rx_time: now,
            command_tokens: 2000.0,
            message_tokens: 8000.0,
            bytes_sent: 0,
            max_queue: 0,
            max_flight: 0,
        }
    }
    pub fn adaptive(cap: u32, credit: usize, now: Instant) -> Self {
        let mut flow = Self::new(cap, credit, now);
        flow.pacing = Some(Adaptive::new(cap));
        flow.clamp_tokens();
        flow
    }
    pub fn queued(&self) -> usize {
        self.lanes.iter().map(|l| l.queued).sum()
    }
    pub fn flight(&self) -> usize {
        self.lanes.iter().map(|l| l.flight).sum()
    }
    pub fn rate(&self) -> f64 {
        self.pacing.as_ref().map_or(self.cap.into(), Adaptive::rate)
    }
    pub fn bandwidth(&self) -> f64 {
        self.pacing
            .as_ref()
            .map_or(self.cap.into(), Adaptive::bandwidth)
    }
    pub fn queue_ms(&self) -> Option<f64> {
        let pacing = self.pacing.as_ref()?;
        Some(pacing.latest_rtt()?.saturating_sub(pacing.min_rtt()?).as_secs_f64() * 1000.0)
    }
    pub fn min_rtt(&self) -> Option<Duration> {
        self.pacing.as_ref().and_then(Adaptive::min_rtt)
    }
    pub fn min_rtt_ms(&self) -> Option<f64> {
        self.min_rtt().map(|rtt| rtt.as_secs_f64() * 1000.0)
    }
    pub fn latest_rtt_ms(&self) -> Option<u32> {
        self.pacing.as_ref().and_then(Adaptive::latest_rtt)
            .map(|rtt| rtt.as_millis().min(u32::MAX.into()) as u32)
    }
    pub fn flight_limit(&self) -> usize {
        self.pacing
            .as_ref()
            .map_or(self.credit, |p| p.flight_limit(self.credit))
    }
    pub fn media_interval(&self) -> Duration {
        let busy = self.tokens < 4096.0 || self.flight() >= self.burst_bytes();
        Duration::from_millis(if self.pacing.is_some() && busy { 40 } else { 16 })
    }
    /// Keep bulk updates in other windows from filling the shared link
    /// between keystrokes. Continue delivering their newest pixels.
    pub fn prioritize_input(&mut self, now: Instant) {
        let rtt = self.min_rtt().unwrap_or(Duration::from_millis(250));
        let hold = (2 * rtt).clamp(Duration::from_millis(500), Duration::from_secs(1));
        self.input_until = Some(now + hold);
    }

    pub fn typing(&self, now: Instant) -> bool {
        self.input_until.is_some_and(|until| now < until)
    }

    fn background_budget(&self, now: Instant) -> Option<usize> {
        if !self.screen || !self.typing(now) {
            return None;
        }
        // Half a bandwidth-delay product, with room for a complete cell.
        let bytes = self.bandwidth() * self.min_rtt()?.as_secs_f64() * 0.5;
        Some((bytes as usize).max(8192))
    }

    fn screen_available_for_scroll(&self, now: Instant) -> bool {
        let lane = &self.lanes[SCREEN];
        if lane.flight == 0 {
            return true;
        }
        // A small repaint from another window can already be on the wire.
        // Keep the scroll together unless bytes are queued or an ACK is late.
        lane.queued == 0 && lane.flight <= 1024
            && lane.oldest().zip(self.min_rtt()).is_some_and(|(sent, rtt)| {
                now.saturating_duration_since(sent) <= rtt
            })
    }
    pub fn receive(&mut self, kind: u8, now: Instant) -> Result<()> {
        let dt = now.saturating_duration_since(self.rx_time).as_secs_f64();
        self.rx_time = now;
        self.command_tokens = (self.command_tokens + dt * 1000.0).min(2000.0);
        self.message_tokens = (self.message_tokens + dt * 4000.0).min(8000.0);
        if self.message_tokens < 1.0 {
            return Err("message rate limit".into());
        }
        self.message_tokens -= 1.0;
        if kind == wire::COMMAND {
            if self.command_tokens < 1.0 {
                return Err("input rate limit".into());
            }
            self.command_tokens -= 1.0;
        }
        Ok(())
    }
    pub fn refill(&mut self, now: Instant) {
        let flight = self.flight();
        if let Some(pacing) = &mut self.pacing {
            pacing.tick(flight, self.sent_order, now);
        }
        let dt = now.saturating_duration_since(self.token_time).as_secs_f64();
        self.token_time = now;
        let burst = self.burst_bytes() as f64;
        let rate = self.rate();
        self.tokens = (self.tokens + dt.min(1.0) * rate).min(burst);
        self.background_tokens = (self.background_tokens + dt.min(1.0) * rate * 0.1)
            .min((burst * 0.1).max(MIN_BACKGROUND_BURST));
        self.send_tokens = (self.send_tokens + dt * rate).min(burst);
    }
    pub fn burst_bytes(&self) -> usize {
        let burst = (self.rate() * 0.064).ceil() as usize;
        // A quiet desktop can save up to 16 KiB at low rates. Keep
        // the actual refill rate and the configured 64 ms budget unchanged.
        let reserve = if self.app_limited && self.pacing.is_some() {
            ((f64::from(self.cap) * 0.064).ceil() as usize).min(16 * 1024)
        } else {
            0
        };
        burst.max(reserve).max(8192)
    }
    pub fn budget(&mut self, cap: u32) {
        self.cap = cap;
        if let Some(pacing) = &mut self.pacing {
            pacing.ceiling(cap);
        }
        self.clamp_tokens();
        self.background_tokens = 0.0;
    }
    fn clamp_tokens(&mut self) {
        let burst = self.burst_bytes() as f64;
        self.tokens = self.tokens.min(burst);
        self.send_tokens = self.send_tokens.min(burst);
        self.background_tokens = self.background_tokens.min((burst * 0.1).max(MIN_BACKGROUND_BURST));
    }
    /// A control message (not media) on the control lane.
    pub fn enqueue(&mut self, bytes: Vec<u8>) -> Result<()> {
        let lane = &self.lanes[CONTROL];
        if lane.queued - lane.cursor_queued + bytes.len() > self.burst_bytes() * 2 {
            return Err("outbound control cap".into());
        }
        self.push(CONTROL, bytes);
        Ok(())
    }
    /// A single final notice follows any pending control frames, even at the cap.
    pub fn finish_control(&mut self, notice: Vec<u8>) {
        self.lanes[SCREEN] = Lane::default();
        self.push(CONTROL, notice);
    }
    /// One cursor image can exceed the ordinary control allowance.
    pub fn cursor(&mut self, value: Value) -> Result<bool> {
        if self.lanes[CONTROL].cursor_queued != 0 {
            return Ok(false);
        }
        self.push(CONTROL, wire::message(rdproto::cursor::KIND, 0, value)?);
        Ok(true)
    }
    pub fn management_reply(&mut self, bytes: Vec<u8>) -> Result<()> {
        if !self.lanes[CONTROL].out.is_empty() || bytes.len() > wire::MAX_PAYLOAD + 16 {
            return Err("invalid management reply".into());
        }
        self.push(CONTROL, bytes);
        Ok(())
    }
    fn push(&mut self, lane: usize, bytes: Vec<u8>) {
        self.lanes[lane].push(bytes);
        self.max_queue = self.max_queue.max(self.queued());
    }
    /// Whether a media pass could send anything: room under the limit, or
    /// the control lane's own allowance while the screen lane is full.
    pub fn has_room(&self) -> bool {
        self.flight() < self.flight_limit()
            || (self.screen && self.lanes[CONTROL].flight < CONTROL_FLIGHT)
    }
    /// The longest media frame that `lane` takes now.
    fn room(&self, lane: usize) -> usize {
        let mut flight = self.flight_limit().saturating_sub(self.flight());
        if lane == CONTROL && self.screen {
            flight = flight.max(CONTROL_FLIGHT.saturating_sub(self.lanes[CONTROL].flight));
        }
        (self.tokens.max(0.0) as usize).min(self.burst_bytes().saturating_sub(self.lanes[lane].queued)).min(flight)
    }
    /// Whether a pass may encode another cell for `lane`; `media` then
    /// decides whether it fits.
    pub fn open(&self, lane: usize) -> bool {
        let room = self.flight() < self.flight_limit()
            || (lane == CONTROL && self.screen && self.lanes[CONTROL].flight < CONTROL_FLIGHT);
        self.tokens >= 64.0 && self.lanes[lane].queued < self.burst_bytes() && room
    }
    /// Whether `n` more media bytes may go on `lane` now.
    fn admits(&self, lane: usize, n: usize) -> bool {
        n as f64 <= self.tokens && self.lanes[lane].queued + n <= self.burst_bytes() && self.fits(lane, n, self.flight_limit())
    }
    /// Whether n more bytes keep those on the way within a limit. The screen
    /// lane can't take control's own part.
    fn fits(&self, lane: usize, n: usize, limit: usize) -> bool {
        self.flight() + n <= limit
            || (lane == CONTROL && self.screen && self.lanes[CONTROL].flight + n <= CONTROL_FLIGHT)
    }
    /// Queues a media frame on `lane`, or returns false when pacing doesn't
    /// admit it now.
    pub fn media(
        &mut self,
        lane: usize,
        kind: u8,
        payload: &[u8],
        cell: Option<(u64, usize)>,
        now: Instant,
    ) -> Result<bool> {
        self.media_cells(lane, kind, payload, cell.into_iter().collect(), now)
    }
    /// A frame that writes several cells (DRAW or a sparse patch).
    pub fn media_cells(
        &mut self,
        lane: usize,
        kind: u8,
        payload: &[u8],
        cells: Vec<(u64, usize)>,
        now: Instant,
    ) -> Result<bool> {
        Ok(self.admits(lane, 16 + payload.len()) && self.overdraw(lane, kind, payload, cells, now)?)
    }
    /// A frame that had room when it was begun and may have outgrown it a
    /// bit. The next one waits longer for that.
    fn overdraw(&mut self, lane: usize, kind: u8, payload: &[u8], cells: Vec<(u64, usize)>, now: Instant) -> Result<bool> {
        let n = 16 + payload.len();
        if !self.fits(lane, n, self.credit) {
            return Ok(false);
        }
        let l = &mut self.lanes[lane];
        let seq = l.sequence.checked_add(1).ok_or("media sequence wrapped")?;
        let order = self.order.checked_add(1).ok_or("media order wrapped")?;
        let frame = wire::frame(kind, seq, payload)?;
        l.sequence = seq;
        l.flight += n;
        l.inflight.push_back(InFlight {
            sequence: seq,
            order,
            bytes: n,
            queued_at: now,
            sent: None,
            app_limited: self.input_limited,
            cells,
        });
        self.order = order;
        self.push(lane, frame);
        self.tokens -= n as f64;
        self.max_flight = self.max_flight.max(self.flight());
        Ok(true)
    }
    pub fn applied(&mut self, lane: usize, sequence: u32, now: Instant) -> Result<()> {
        let l = &self.lanes[lane];
        if sequence < l.ack || sequence > l.sent_sequence {
            return Err("invalid application ACK".into());
        }
        if sequence == l.ack {
            return Ok(());
        }
        self.refill(now);
        let l = &mut self.lanes[lane];
        l.ack = sequence;
        let mut bytes = 0;
        let mut newest = None;
        while l.inflight.front().is_some_and(|f| f.sequence <= sequence) {
            let frame = l.inflight.pop_front().unwrap();
            bytes += frame.bytes;
            newest = Some(frame);
        }
        l.flight -= bytes;
        let newest = newest.unwrap();
        // The interval and source-gap marker belong to the same sent frame.
        let app_limited = newest.app_limited;
        let limit = self.flight_limit();
        let flight = self.flight();
        if let Some(pacing) = &mut self.pacing {
            let sent = newest.sent.unwrap();
            let ordered = self.lanes.iter().all(|lane| {
                lane.inflight.front().and_then(|f| f.sent).is_none_or(|oldest| oldest.at >= sent.at)
            });
            pacing.applied(
                newest.order,
                self.sent_order,
                bytes,
                sent,
                now,
                app_limited,
                ordered,
            );
            pacing.ack_aggregation(bytes, now, limit);
            pacing.tick(flight, self.sent_order, now);
            self.clamp_tokens();
        }
        Ok(())
    }
    /// The control lane's APPLIED deadline; screen lanes are switched or
    /// closed instead (lanes-v1).
    pub fn timeout_at(&self) -> Option<Instant> {
        self.lanes[CONTROL]
            .oldest()
            .map(|at| at + Duration::from_secs(10))
    }
    pub fn timed_out(&self, now: Instant) -> bool {
        self.timeout_at().is_some_and(|at| now > at)
    }
    /// Drops screen lane `closed`'s queue and flight, for a switch or a
    /// closed lane, and returns the cells whose newest update may not have
    /// arrived. LANE goes on control first, so the client stops applying
    /// that lane before any replacement can reach it.
    pub fn reset_screen(&mut self, closed: u32, screen: bool) -> Vec<(u64, usize)> {
        let notice = wire::message(wire::LANE, 0, json!({ "closed": closed }));
        self.push(CONTROL, notice.expect("LANE fits RDH1"));
        let lane = std::mem::take(&mut self.lanes[SCREEN]);
        self.screen = screen;
        lane.inflight.into_iter().flat_map(|f| f.cells).collect()
    }
    pub fn flush(&mut self, lane: usize, output: &mut impl Write, paced: bool) -> io::Result<()> {
        self.flush_with_clock(lane, output, paced, Instant::now)
    }
    fn flush_with_clock(
        &mut self,
        lane: usize,
        output: &mut impl Write,
        paced: bool,
        mut now: impl FnMut() -> Instant,
    ) -> io::Result<()> {
        let mut remaining = if paced {
            self.send_tokens as usize
        } else {
            self.lanes[lane].queued
        };
        while remaining > 0 && self.lanes[lane].queued > 0 {
            let mut count = match self.lanes[lane].write_pending(output, remaining) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            self.bytes_sent += count as u64;
            remaining -= count;
            if paced {
                self.send_tokens -= count as f64;
            }
            while count > 0 {
                let l = &mut self.lanes[lane];
                let frame = l.out.front().unwrap();
                let n = count.min(frame.len() - l.offset);
                l.offset += n;
                l.queued -= n;
                count -= n;
                if frame[5] == rdproto::cursor::KIND {
                    l.cursor_queued -= n;
                }
                if l.offset < frame.len() {
                    break;
                }
                if matches!(
                    frame[5],
                    wire::SCENE | wire::WINDOW_TILE | rdproto::draw::KIND | rdproto::video::DATA | rdproto::video::END
                ) {
                    let in_flight = self.lanes.iter().any(|l| l.sent_sequence > l.ack);
                    let lane_in_flight = self.lanes[lane].sent_sequence > self.lanes[lane].ack;
                    let l = &mut self.lanes[lane];
                    l.sent_sequence = wire::u32_at(l.out.front().unwrap(), 8);
                    let index = (l.sent_sequence - l.ack - 1) as usize;
                    self.sent_order = self.sent_order.max(l.inflight[index].order);
                    if let Some(pacing) = &mut self.pacing {
                        l.inflight[index].sent = Some(pacing.sent_on_lane(now(), in_flight, lane, lane_in_flight));
                        l.inflight[index].app_limited |=
                            self.app_limited || self.input_limited || pacing.probing();
                    }
                }
                let l = &mut self.lanes[lane];
                l.out.pop_front();
                l.offset = 0;
            }
        }
        Ok(())
    }
    pub fn writable(&self) -> bool {
        self.send_tokens >= 1.0
    }
}

#[cfg(test)]
mod flow_tests {
    use super::*;

    #[test]
    fn a_cumulative_ack_uses_its_sampled_frames_source_gap_marker() {
        let start = Instant::now();
        let mut flow = Flow::adaptive(10_000_000, 4 * 1024 * 1024, start);
        flow.screen = true;
        let known = flow.bandwidth();
        assert!(flow.media(SCREEN, wire::WINDOW_TILE, &[0; 2032], None, start).unwrap());
        flow.flush_with_clock(SCREEN, &mut Vec::new(), false, || start).unwrap();
        flow.app_limited = true;
        let later = start + Duration::from_millis(400);
        flow.refill(later);
        assert!(flow.media(SCREEN, wire::WINDOW_TILE, &[0; 112], None, later).unwrap());
        flow.flush_with_clock(SCREEN, &mut Vec::new(), false, || later).unwrap();
        // The reader coalesces the old busy frame and the source-limited tail.
        flow.applied(SCREEN, 2, later + Duration::from_millis(300)).unwrap();
        assert_eq!(flow.bandwidth(), known);
    }

    struct Link {
        start: Instant,
        ms: u64,
        capacity: u32,
        rtt: Duration,
        batch_ms: u64,
        flow: Flow,
        parser: wire::Parser,
        acks: VecDeque<(Instant, u32, usize)>,
        wire_at: Instant,
        received: usize,
    }

    impl Link {
        fn new(capacity: u32, rtt_ms: u64, batch_ms: u64) -> Self {
            let start = Instant::now();
            Self {
                start,
                ms: 0,
                capacity,
                rtt: Duration::from_millis(rtt_ms),
                batch_ms,
                flow: Flow::adaptive(10_000_000, 4 * 1024 * 1024, start),
                parser: wire::Parser::default(),
                acks: VecDeque::new(),
                wire_at: start,
                received: 0,
            }
        }

        fn step(&mut self) {
            let now = self.start + Duration::from_millis(self.ms);
            if self.ms.is_multiple_of(self.batch_ms.max(1)) {
                while self.acks.front().is_some_and(|&(at, _, _)| at <= now) {
                    let (_, sequence, size) = self.acks.pop_front().unwrap();
                    self.flow.applied(CONTROL, sequence, now).unwrap();
                    self.received += size;
                }
            }
            self.flow.refill(now);
            if self.ms.is_multiple_of(40) {
                if self.flow.lanes[CONTROL].sequence == 0 {
                    assert!(self
                        .flow
                        .media(CONTROL, wire::SCENE, &[0; 8], None, now)
                        .unwrap());
                }
                while self
                    .flow
                    .media(CONTROL, wire::WINDOW_TILE, &[0; 2032], None, now)
                    .unwrap()
                {}
            }
            let mut bytes = Vec::new();
            self.flow
                .flush_with_clock(CONTROL, &mut bytes, true, || now)
                .unwrap();
            let mut input = bytes.as_slice();
            while let Some(packet) = self.parser.feed(&mut input).unwrap() {
                let size = 16 + packet.payload.len();
                self.wire_at = self.wire_at.max(now)
                    + Duration::from_secs_f64(size as f64 / f64::from(self.capacity));
                self.acks
                    .push_back((self.wire_at + self.rtt, packet.seq, size));
            }
            assert!(self.flow.flight() <= self.flow.credit);
            self.ms += 1;
        }

        fn run(&mut self, milliseconds: u64) {
            for _ in 0..milliseconds {
                self.step();
            }
        }
    }

    #[derive(Default)]
    struct ShortWriter {
        available: usize,
        bytes: Vec<u8>,
        batches: usize,
    }
    impl Write for ShortWriter {
        fn write_vectored(&mut self, parts: &[io::IoSlice<'_>]) -> io::Result<usize> {
            if self.available == 0 {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            self.batches += 1;
            let mut total = 0;
            for part in parts {
                total += self.write(part)?;
                if self.available == 0 {
                    break;
                }
            }
            Ok(total)
        }

        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.available == 0 {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            let count = bytes.len().min(self.available);
            self.bytes.extend_from_slice(&bytes[..count]);
            self.available -= count;
            Ok(count)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn takeover_notice_follows_a_partial_frame_without_waiting_for_credit() {
        let now = Instant::now();
        let mut flow = Flow::adaptive(128_000, 32768, now);
        assert!(flow.media(CONTROL, wire::SCENE, &[0; 8], None, now).unwrap());
        let mut expected = flow.lanes[CONTROL].out[0].clone();
        let mut writer = ShortWriter { available: 10, ..Default::default() };
        flow.flush(CONTROL, &mut writer, true).unwrap();
        assert_eq!(writer.bytes, expected[..10]);
        let notice = wire::message(wire::REVOKED, 0, json!({"reason":"replaced_by_new_login"})).unwrap();
        expected.extend_from_slice(&notice);
        flow.finish_control(notice);
        flow.send_tokens = 0.0;
        writer.available = expected.len();
        flow.flush(CONTROL, &mut writer, false).unwrap();
        assert_eq!(writer.bytes, expected);
        assert_eq!(flow.queued(), 0);
    }

    #[test]
    fn short_batch_writes_keep_cursor_accounting_and_individual_ack_boundaries() {
        let now = Instant::now();
        let mut flow = Flow::adaptive(1_000_000, 64 * 1024, now);
        assert!(flow.media(CONTROL, wire::SCENE, &[0; 8], None, now).unwrap());
        assert!(flow.cursor(json!({"shape":"default"})).unwrap());
        let cursor = flow.lanes[CONTROL].cursor_queued;
        assert!(flow.media(CONTROL, wire::WINDOW_TILE, &[1; 44], None, now).unwrap());
        let expected: Vec<_> = flow.lanes[CONTROL].out.iter().flatten().copied().collect();
        let mut writer = ShortWriter { available: 24 + cursor - 2, ..Default::default() };
        flow.flush(CONTROL, &mut writer, true).unwrap();
        assert_eq!(writer.batches, 1);
        assert_eq!(flow.lanes[CONTROL].cursor_queued, 2);
        assert_eq!(flow.lanes[CONTROL].sent_sequence, 1);
        assert!(flow.applied(CONTROL, 2, now).is_err());
        writer.available = 100;
        flow.send_tokens = 17.0;
        flow.flush(CONTROL, &mut writer, true).unwrap();
        assert_eq!(flow.lanes[CONTROL].cursor_queued, 0);
        assert_eq!(flow.lanes[CONTROL].sent_sequence, 1);
        assert_eq!(flow.queued(), 45);
        assert_eq!(flow.send_tokens, 0.0);
        flow.flush(CONTROL, &mut writer, false).unwrap();
        assert_eq!(writer.bytes, expected);
        assert_eq!(writer.batches, 2);
        assert_eq!(flow.queued(), 0);
        assert_eq!(flow.lanes[CONTROL].sent_sequence, 2);
    }

    #[test]
    fn input_limited_packets_keep_their_marker_even_if_the_queue_drains_later() {
        let start = Instant::now();
        let mut flow = Flow::adaptive(1_000_000, 64 * 1024, start);
        flow.screen = true;
        let mut stream = WindowStream::new(wire::CACHE_BYTES);
        let mut window = Window::new(1, 256, 64, false);
        let send = |w: &Window, stream: &mut WindowStream, flow: &mut Flow, at| {
            stream.media(std::slice::from_ref(w), w.bounds(), (0, 0), 1, flow, at).unwrap();
        };
        send(&window, &mut stream, &mut flow, start);
        for lane in [CONTROL, SCREEN] {
            flow.flush_with_clock(lane, &mut Vec::new(), true, || start).unwrap();
            flow.applied(lane, flow.lanes[lane].sequence, start + Duration::from_millis(300)).unwrap();
        }
        let now = start + Duration::from_secs(1);
        flow.prioritize_input(now);
        std::sync::Arc::make_mut(&mut window.pixels).fill(255);
        stream.pixels_changed(&window, window.bounds(), 1);
        send(&window, &mut stream, &mut flow, now);
        assert!(stream.records[&1].dirty.is_empty());
        assert!(flow.input_limited);
        let later = now + Duration::from_secs(2);
        send(&window, &mut stream, &mut flow, later);
        assert!(!flow.input_limited);
        flow.flush_with_clock(SCREEN, &mut Vec::new(), true, || later).unwrap();
        let queue = &flow.lanes[SCREEN].inflight;
        assert!(!queue.is_empty() && queue.iter().all(|f| f.app_limited));
    }

    #[test]
    fn idle_reserve_is_earned_at_the_link_rate_and_expires_under_load() {
        let now = Instant::now();
        let mut flow = Flow::adaptive(1_000_000, 64 * 1024, now);
        assert_eq!(flow.burst_bytes(), 8192);
        flow.app_limited = true;
        flow.refill(now + Duration::from_millis(10));
        assert_eq!(flow.tokens, 8192.0 + 1280.0);
        flow.refill(now + Duration::from_secs(1));
        assert_eq!(flow.tokens, 16384.0);
        assert_eq!(flow.send_tokens, flow.tokens);
        flow.app_limited = false;
        flow.refill(now + Duration::from_secs(2));
        assert_eq!(flow.tokens, 8192.0);
        flow.app_limited = true;
        flow.budget(64_000);
        assert_eq!(flow.burst_bytes(), 8192);
    }

    #[test]
    fn rtt_starts_at_the_last_written_byte_and_applied_is_cumulative() {
        let start = Instant::now();
        let mut flow = Flow::adaptive(10_000_000, 4 * 1024 * 1024, start);
        for _ in 0..2 {
            assert!(flow
                .media(CONTROL, wire::SCENE, &[0; 8], None, start)
                .unwrap());
        }
        let mut writer = ShortWriter {
            available: 23,
            ..Default::default()
        };
        let at = |ms| start + Duration::from_millis(ms);
        flow.flush_with_clock(CONTROL, &mut writer, true, || at(100))
            .unwrap();
        assert_eq!(flow.lanes[CONTROL].sent_sequence, 0);
        assert!(flow.applied(CONTROL, 1, at(150)).is_err());
        assert_eq!(flow.flight(), 48);
        writer.available = 1;
        flow.flush_with_clock(CONTROL, &mut writer, true, || at(200))
            .unwrap();
        assert_eq!(flow.lanes[CONTROL].sent_sequence, 1);
        assert!(flow.applied(CONTROL, 2, at(250)).is_err());
        flow.applied(CONTROL, 1, at(500)).unwrap();
        assert_eq!(flow.min_rtt_ms(), Some(300.0));
        assert_eq!(flow.flight(), 24);
        assert_eq!(flow.timeout_at(), Some(start + Duration::from_secs(10)));

        assert!(flow
            .media(CONTROL, wire::SCENE, &[0; 8], None, at(500))
            .unwrap());
        writer.available = 48;
        flow.flush_with_clock(CONTROL, &mut writer, true, || at(550))
            .unwrap();
        flow.applied(CONTROL, 3, at(850)).unwrap();
        assert_eq!(flow.min_rtt_ms(), Some(300.0));
        assert_eq!(flow.flight(), 0);
        assert!(flow.lanes[CONTROL].inflight.is_empty());
        assert_eq!(flow.timeout_at(), None);
        let rate = flow.rate();
        flow.applied(CONTROL, 3, at(900)).unwrap();
        assert_eq!(flow.rate(), rate);
        assert!(flow.applied(CONTROL, 2, at(900)).is_err());
        assert!(flow.applied(CONTROL, 4, at(900)).is_err());
    }

    #[test]
    fn adaptive_admission_bounds_initial_flight_and_uses_the_estimated_rate() {
        let start = Instant::now();
        let mut flow = Flow::adaptive(10_000_000, 4 * 1024 * 1024, start);
        assert_eq!(flow.rate(), 128_000.0);
        assert_eq!(flow.flight_limit(), 64 * 1024);
        for pass in 0..20 {
            let now = start + Duration::from_millis(pass * 40);
            flow.refill(now);
            while flow
                .media(CONTROL, wire::WINDOW_TILE, &[0; 2032], None, now)
                .unwrap()
            {}
            flow.flush_with_clock(CONTROL, &mut Vec::new(), true, || now)
                .unwrap();
        }
        assert_eq!(flow.flight(), 64 * 1024);
        assert_eq!(flow.lanes[CONTROL].sequence, 32);
        assert!(flow.max_queue <= flow.burst_bytes());
        assert_eq!(flow.queued(), 0);
        let now = start + Duration::from_secs(1);
        flow.applied(CONTROL, flow.lanes[CONTROL].sequence, now)
            .unwrap();
        assert_eq!(flow.flight(), 0);
        assert_eq!(flow.rate(), 256_000.0);
        flow.tokens = 0.0;
        flow.send_tokens = 0.0;
        flow.refill(now + Duration::from_millis(10));
        assert_eq!(flow.tokens, 2560.0);
        assert_eq!(flow.send_tokens, 2560.0);
        flow.budget(64_000);
        assert!(flow.rate() <= 64_000.0);
        assert!(flow.tokens <= flow.burst_bytes() as f64);
    }

    #[test]
    fn a_full_screen_lane_leaves_control_its_allowance() {
        let now = Instant::now();
        let mut flow = Flow::new(10_000_000, 65536, now);
        flow.tokens = 1e9;
        while flow
            .media(CONTROL, wire::WINDOW_TILE, &[0; 2032], None, now)
            .unwrap()
        {}
        // Without a screen lane, a full flight stops everything.
        assert!(!flow.has_room() && !flow.open(CONTROL));
        flow.flush(CONTROL, &mut Vec::new(), false).unwrap();
        flow.applied(CONTROL, flow.lanes[CONTROL].sequence, now)
            .unwrap();
        flow.screen = true;
        while flow
            .media(SCREEN, wire::WINDOW_TILE, &[0; 2032], None, now)
            .unwrap()
        {}
        assert!(!flow.open(SCREEN));
        assert!(flow.has_room() && flow.open(CONTROL));
        while flow
            .media(CONTROL, wire::WINDOW_TILE, &[0; 2032], None, now)
            .unwrap()
        {}
        assert_eq!(flow.lanes[CONTROL].flight, CONTROL_FLIGHT);
        assert!(!flow.has_room());
        // Dropping the screen lane queues LANE on control, ahead of anything new.
        flow.flush(CONTROL, &mut Vec::new(), false).unwrap();
        assert_eq!(flow.reset_screen(1, false), []);
        let mut bytes = vec![];
        flow.flush(CONTROL, &mut bytes, false).unwrap();
        let packet = wire::Parser::default()
            .feed(&mut bytes.as_slice())
            .unwrap()
            .unwrap();
        assert_eq!(packet.kind, wire::LANE);
        assert_eq!(wire::object(&packet.payload).unwrap()["closed"], 1);
        assert_eq!((flow.lanes[SCREEN].flight, flow.screen), (0, false));
    }

    #[test]
    fn unnegotiated_flow_keeps_fixed_rate_credit_and_cadence() {
        let start = Instant::now();
        let mut flow = Flow::new(1_000_000, 65536, start);
        assert!(flow
            .media(CONTROL, wire::SCENE, &[0; 8], None, start)
            .unwrap());
        flow.flush_with_clock(CONTROL, &mut Vec::new(), true, || start)
            .unwrap();
        flow.applied(CONTROL, 1, start + Duration::from_secs(1))
            .unwrap();
        assert_eq!(flow.rate(), 1_000_000.0);
        assert_eq!(flow.flight_limit(), 65536);
        assert_eq!(flow.burst_bytes(), 64000);
        assert_eq!(flow.min_rtt_ms(), None);
        assert_eq!(flow.media_interval(), Duration::from_millis(16));
        flow.budget(128_000);
        assert_eq!(flow.rate(), 128_000.0);
        assert_eq!(flow.burst_bytes(), 8192);
    }

    #[test]
    fn paced_writes_and_synthetic_applied_fill_fixed_links_within_ten_rtts() {
        for (capacity, rtt_ms) in [
            (128_000, 300),
            (250_000, 300),
            (1_000_000, 100),
            (1_000_000, 300),
        ] {
            let start = Instant::now();
            let rtt = Duration::from_millis(rtt_ms);
            let mut flow = Flow::adaptive(10_000_000, 4 * 1024 * 1024, start);
            let mut parser = wire::Parser::default();
            let mut acks = VecDeque::new();
            let mut wire_at = start;
            let mut received = 0;
            for ms in 0..=rtt_ms * 10 {
                let now = start + Duration::from_millis(ms);
                while acks.front().is_some_and(|&(at, _, _)| at <= now) {
                    let (at, sequence, size) = acks.pop_front().unwrap();
                    flow.applied(CONTROL, sequence, at).unwrap();
                    if ms > rtt_ms * 8 {
                        received += size;
                    }
                }
                flow.refill(now);
                if ms % 40 == 0 {
                    if flow.lanes[CONTROL].sequence == 0 {
                        assert!(flow
                            .media(CONTROL, wire::SCENE, &[0; 8], None, now)
                            .unwrap());
                    }
                    while flow
                        .media(CONTROL, wire::WINDOW_TILE, &[0; 2032], None, now)
                        .unwrap()
                    {}
                }
                let mut bytes = Vec::new();
                flow.flush_with_clock(CONTROL, &mut bytes, true, || now)
                    .unwrap();
                let mut input = bytes.as_slice();
                while let Some(packet) = parser.feed(&mut input).unwrap() {
                    let size = 16 + packet.payload.len();
                    wire_at = wire_at.max(now)
                        + Duration::from_secs_f64(size as f64 / f64::from(capacity));
                    acks.push_back((wire_at + rtt, packet.seq, size));
                }
                assert!(flow.flight() <= flow.credit);
            }
            let throughput = received as f64 / (rtt * 2).as_secs_f64();
            assert!(
                (f64::from(capacity) * 0.75..=f64::from(capacity) * 1.26).contains(&flow.rate()),
                "{capacity} B/s, {rtt_ms} ms: rate={}, throughput={throughput}",
                flow.rate()
            );
            // The observation interval can cut through one transport cell.
            assert!(
                (received + 2048) as f64 >= f64::from(capacity) * (rtt * 2).as_secs_f64() * 0.8,
                "{capacity} B/s, {rtt_ms} ms: throughput={throughput}"
            );
        }
    }

    #[test]
    fn bunched_applieds_bound_estimates_and_report_ack_clock_limits() {
        for rtt_ms in [100, 300] {
            for batch_ms in [40, 200] {
                let mut link = Link::new(1_000_000, rtt_ms, batch_ms);
                link.run(60_000);
                let mut max_flight = 0;
                let mut max_extra = 0;
                let mut low = f64::MAX;
                let mut high: f64 = 0.0;
                let received = link.received;
                for _ in 0..10_000 {
                    link.step();
                    let estimate = link.flow.pacing.as_ref().unwrap().bandwidth();
                    low = low.min(estimate);
                    high = high.max(estimate);
                    max_flight = max_flight.max(link.flow.flight());
                    max_extra = max_extra.max(link.flow.pacing.as_ref().unwrap().extra_acked());
                }
                let throughput = (link.received - received) as f64 / 10.0;
                eprintln!("bunched rtt={rtt_ms} batch={batch_ms}: estimate={low}..{high}, flight={max_flight}, extra={max_extra}, throughput={throughput}");
                assert!(high <= 1_250_000.0);
                assert!(max_flight <= 2 * 1_000_000 * rtt_ms as usize / 1000 + max_extra);
                // At 200 ms the ACK clock can need more than two base BDPs.
                if batch_ms == 40 {
                    assert!(low >= 800_000.0);
                }
            }
        }
    }

    #[test]
    fn link_slowdown_backs_off_and_a_faster_link_is_probed_again() {
        let mut link = Link::new(250_000, 300, 0);
        link.run(10_000);
        let before = link.flow.rate();
        link.rtt += Duration::from_millis(60);
        link.run(1000);
        assert!(link.flow.rate() < before);
        link.rtt -= Duration::from_millis(60);
        link.capacity = 1_000_000;
        link.run(60_000);
        let estimate = link.flow.pacing.as_ref().unwrap().bandwidth();
        assert!((800_000.0..=1_250_000.0).contains(&estimate), "{estimate}");
        link.flow.budget(32_000);
        link.run(30_000);
        assert!(link.flow.rate() <= 32_000.0);
        assert!(
            link.flow.flight_limit()
                <= 16 * 1024 + link.flow.pacing.as_ref().unwrap().extra_acked()
        );
    }

    #[test]
    fn probe_rtt_drains_a_standing_queue_on_the_serialized_link() {
        let mut link = Link::new(1_000_000, 100, 0);
        let mut pacing = Adaptive::new(10_000_000);
        // Seed a path learned while 400 ms of queue hid its 100 ms base RTT.
        for seq in 1..=5 {
            let at = link.start - Duration::from_millis((6 - seq) * 500);
            let sent = pacing.sent(at, false);
            pacing.applied(
                seq as u32,
                seq as u32,
                500_000,
                sent,
                at + Duration::from_millis(500),
                false,
                true,
            );
        }
        link.flow.pacing = Some(pacing);
        link.wire_at = link.start + Duration::from_millis(400);
        // Finite periodic repaints keep the estimate but do not advance ProbeBW.
        link.flow.app_limited = true;
        let mut first_probe = None;
        let mut flight_at_probe = 0;
        let mut drained_at = None;
        let mut restored_at = None;
        let mut last_improvement = 0;
        let mut minimum = link.flow.min_rtt_ms().unwrap();
        let mut queued_rtt = minimum;
        for _ in 0..15_000 {
            link.step();
            if link.flow.pacing.as_ref().unwrap().probing() {
                if first_probe.is_none() {
                    flight_at_probe = link.flow.flight();
                }
                first_probe.get_or_insert(link.ms);
                if link.flow.flight() <= 16 * 1024 {
                    drained_at.get_or_insert(link.ms);
                }
            }
            let next = link.flow.min_rtt_ms().unwrap();
            if first_probe.is_none() && next < minimum {
                last_improvement = link.ms;
                queued_rtt = next;
            }
            minimum = next;
            if next <= 103.0 {
                restored_at.get_or_insert(link.ms);
            }
        }
        eprintln!("standing queue: last improvement={last_improvement}, probe={first_probe:?}, drained={drained_at:?}, base restored={restored_at:?}, queued RTT={queued_rtt}");
        let first_probe = first_probe.expect("expired RTT must be probed");
        assert!(first_probe <= last_improvement + 10_001);
        let drained_at = drained_at.expect("flight must drain before holding ProbeRTT");
        let drain_bound = (flight_at_probe as u64).div_ceil(1000) + 100;
        assert!(drained_at <= first_probe + drain_bound);
        assert!(restored_at.is_some_and(|ms| ms <= drained_at + 100 + 40 + 3));
    }
}

pub struct Record {
    pub id: u32,
    pub epoch: u32,
    signature: Signature,
    pub dirty: BTreeSet<usize>,
    pub visible: BTreeSet<usize>,
    revealed: BTreeSet<usize>,
    pub base: BTreeMap<usize, Vec<u8>>,
    worth: cells::Worth,
    watch: history::Watch,
    heat: BTreeMap<usize, (u64, u8)>,
    cursor: usize,
    /// If the last packet used pointer priority, give queued work a turn.
    pointer_served: bool,
    /// The lane this window's frames use (lanes-v1). It moves only when
    /// nothing it sent on the other lane is unacknowledged, so each cell's
    /// updates arrive in order.
    pub lane: usize,
    /// The last frame this window sent on each lane.
    pub last: [u32; 2],
    /// draw-v1: a built-in window's commands since every cell was in sync;
    /// sent as DRAW, or dropped for tiles.
    pub batch: Option<Vec<draw::Op>>,
    /// The cells that parts of the batch already sent wrote. The viewer has
    /// neither their old pixels nor all of the new.
    partial: BTreeSet<usize>,
    // Look for motion once per damage batch, not on every pacing tick.
    check_scroll: bool,
    // A small repaint can be the first part of the next scroll.
    scroll_until: Option<Instant>,
    /// A reused ID must be present again before either lane sends its pixels.
    wait_scene: u32,
    // Video starts only after the client knows this window and epoch.
    video_scene: u32,
    probe_until: Option<Instant>,
    motion: video::Watch,
    /// Cells still covered by a frozen preview after VP8_END or lane loss.
    repair: BTreeSet<usize>,
    native: bool,
}

impl Record {
    fn tile_payload(&self, rect: Rect, tag: u8, data: &[u8]) -> Vec<u8> {
        let mut payload = Vec::with_capacity(17 + data.len());
        payload.extend_from_slice(&self.id.to_be_bytes());
        payload.extend_from_slice(&self.epoch.to_be_bytes());
        for v in [rect.x, rect.y, rect.w, rect.h] {
            payload.extend_from_slice(&(v as u16).to_be_bytes());
        }
        payload.push(tag);
        payload.extend_from_slice(data);
        payload
    }

    fn commit_cell(&mut self, cell: usize, pixels: Vec<u8>, now: Instant, stats: &mut Stats) {
        self.base.insert(cell, pixels);
        self.shown(cell, now);
        self.repair.remove(&cell);
        self.dirty.remove(&cell);
        if self.revealed.remove(&cell) {
            stats.revealed_tiles_sent += 1;
        }
    }

    /// The viewer gets new pixels of a cell. It keeps none of a built-in
    /// window, whose commands are small.
    fn shown(&mut self, cell: usize, now: Instant) {
        if !self.native {
            self.watch.shown(cell, now);
        }
    }

    /// The window's changes go as tiles.
    fn drop_batch(&mut self) {
        self.batch = None;
        self.partial.clear();
    }

    fn follow_scroll(&mut self, flow: &Flow, now: Instant) {
        if self.lane == SCREEN {
            self.scroll_until = flow.min_rtt().map(|rtt| now + 2 * rtt + flow.media_interval());
        }
    }

    fn hot(&self, t: usize, tick: u64) -> bool {
        self.heat.get(&t).is_some_and(|&(last, count)| count >= 3 && tick.saturating_sub(last) <= 1)
    }

    // Keep background activity and shared-lane repaints in check. Repeated
    // input such as keyboard scrolling is foreground work on the screen lane.
    fn limit_hot(&self, w: &Window) -> bool {
        !w.focused || self.lane != SCREEN
    }

    fn new(window: &Window, id: u32, epoch: u32) -> Self {
        Self {
            id,
            epoch,
            signature: window.signature.clone(),
            dirty: (0..window.tile_count()).collect(),
            visible: BTreeSet::new(),
            revealed: BTreeSet::new(),
            base: BTreeMap::new(),
            worth: cells::Worth::default(),
            watch: history::Watch::default(),
            heat: BTreeMap::new(),
            cursor: 0,
            pointer_served: false,
            lane: CONTROL,
            last: [0; 2],
            batch: None,
            partial: BTreeSet::new(),
            check_scroll: false,
            scroll_until: None,
            wait_scene: 0,
            video_scene: 0,
            probe_until: None,
            motion: video::Watch::default(),
            repair: BTreeSet::new(),
            native: window.deep,
        }
    }
}

#[derive(Default)]
pub struct Stats {
    pub scene_messages: u64,
    pub window_tiles: u64,
    pub window_tile_bytes: u64,
    pub encoded_source_bytes: u64,
    pub hidden_candidates_skipped: u64,
    pub source_not_ready: u64,
    pub visibility_rebuilds: u64,
    pub revealed_tiles_sent: u64,
    pub unchanged_tiles: u64,
    pub encode_attempts: u64,
    pub kept_cells: u64,
    pub recalled_cells: u64,
    pub draws: u64,
    pub draw_bytes: u64,
    pub video_frames: u64,
    pub video_keyframes: u64,
    pub video_bytes: u64,
    pub video_encode_us: u64,
}

/// What the visible cells and the scene depend on.
#[derive(Debug, PartialEq)]
struct Shape {
    key: u64,
    signature: Signature,
    x: i32,
    y: i32,
    floating: bool,
    active: bool,
    glass: scene::Glass,
    solid: Vec<Rect>,
}

impl Shape {
    fn new(w: &Window) -> Self {
        Self {
            key: w.key, signature: w.signature.clone(), x: w.x, y: w.y,
            floating: w.floating(), active: w.active, glass: w.glass, solid: w.solid.clone(),
        }
    }

    fn matches(&self, w: &Window) -> bool {
        (self.key, self.x, self.y, self.floating, self.active, self.glass) == (w.key, w.x, w.y, w.floating(), w.active, w.glass)
            && self.signature == w.signature && self.solid == w.solid
    }
}

pub struct WindowStream {
    pub records: BTreeMap<u64, Record>,
    pub pixel_format: tile::PixelFormat,
    identities: BTreeMap<u64, (u32, u32)>,
    highest_sent_id: u32,
    /// draw-v1 was negotiated.
    pub draw: bool,
    /// chrome-v1 was negotiated.
    pub chrome: bool,
    /// Commands that draw windows from nothing, for windows that have no
    /// record yet.
    openings: BTreeMap<u64, Vec<draw::Op>>,
    next_id: u32,
    pub revision: u32,
    sent_scene: Option<Vec<Entry>>,
    shapes: Vec<Shape>,
    /// The desktop that visibility was computed for; resize-v1 changes it.
    viewport: Rect,
    rotate: usize,
    pub(crate) cache_limit: usize,
    pub stats: Stats,
    pace: cells::Pace,
    taught: taught::Taught,
    history: history::History,
    video: video::Video,
}

impl WindowStream {
    pub fn enable_video(&mut self) {
        self.video.enabled = true;
    }
    // A window that was already repainting before attachment can be
    // throttled to one frame per full lossless refresh. Give it a bounded
    // sample window at the ordinary storm cadence to establish actual motion.
    pub fn probe_motion(&self, r: &Record, now: Instant) -> bool {
        self.video.enabled && !r.native && r.visible.len() >= 6
            && r.probe_until.is_some_and(|until| now < until)
            && !self.video.streaming()
    }
    pub fn video_interval(&self, key: u64) -> Option<Duration> {
        self.video.interval(key)
    }
    pub fn foreground_interval(&self, flow: &Flow, now: Instant) -> Duration {
        // A glyph arriving just after a video pass should not have to wait
        // for the next video fragment. Keep ordinary desktop batching intact.
        Duration::from_millis(if self.video.streaming() && flow.typing(now) { 4 } else { 16 })
    }
    pub fn video_fd(&self) -> Option<std::os::fd::BorrowedFd<'_>> {
        self.video.fd()
    }
    /// When a pass is due though no window changes.
    pub fn deadline(&self) -> Option<Instant> {
        self.records.values().filter_map(|r| r.watch.due).chain(self.video.deadline()).min()
    }
    pub fn poll_video(&mut self, now: Instant) {
        self.video.poll(now);
    }
    fn same_shapes(&self, windows: &[Window]) -> bool {
        let mut shapes = self.shapes.iter();
        scene_windows(windows).all(|w| shapes.next().is_some_and(|s| s.matches(w))) && shapes.next().is_none()
    }
    pub fn has_work(&self, windows: &[Window], viewport: Rect) -> bool {
        let now = Instant::now();
        self.sent_scene.is_none()
            || self.video.ready(now)
            || !self.same_shapes(windows)
            || viewport != self.viewport
            || self
                .records
                .values()
                .any(|r| !r.dirty.is_disjoint(&r.visible) || r.watch.due.is_some_and(|due| due <= now))
    }
    pub fn new(cache_limit: usize) -> Self {
        Self {
            records: BTreeMap::new(),
            pixel_format: tile::PixelFormat::Rgb332,
            identities: BTreeMap::new(),
            highest_sent_id: 0,
            draw: false,
            chrome: false,
            openings: BTreeMap::new(),
            next_id: 1,
            revision: 0,
            sent_scene: None,
            shapes: Vec::new(),
            viewport: Rect::new(0, 0, 0, 0),
            rotate: 0,
            cache_limit,
            stats: Stats::default(),
            pace: cells::Pace::default(),
            taught: taught::Taught::default(),
            history: history::History::default(),
            video: video::Video::default(),
        }
    }
    pub fn pixels_changed(&mut self, window: &Window, rect: Rect, tick: u64) {
        let Some(rec) = self.records.get_mut(&window.key) else {
            return;
        };
        let Some(r) = rect.intersection(Rect::new(
            0,
            0,
            window.signature.width.into(),
            window.signature.height.into(),
        )) else {
            return;
        };
        let cols = usize::from(window.signature.width).div_ceil(64);
        rec.check_scroll = true;
        rec.motion.damage_tick = self.video.enabled.then_some(tick);
        if rec.pointer_served && rec.dirty.is_disjoint(&rec.visible) {
            rec.pointer_served = false;
        }
        for y in r.y / 32..=(r.y + r.h - 1) / 32 {
            for x in r.x / 64..=(r.x + r.w - 1) / 64 {
                let t = y as usize * cols + x as usize;
                rec.dirty.insert(t);
                rec.watch.damaged(t);
                let (last, count) = rec.heat.get(&t).copied().unwrap_or((u64::MAX - 1, 0));
                if tick != last {
                    rec.heat.insert(
                        t,
                        (
                            tick,
                            if tick == last + 1 {
                                (count + 1).min(15)
                            } else {
                                1
                            },
                        ),
                    );
                }
            }
        }
    }
    fn identify(&mut self, windows: &[Window]) -> Result<()> {
        self.identities.retain(|key, _| windows.iter().any(|w| w.key == *key));
        for window in windows {
            if !self.identities.contains_key(&window.key) {
                let id = self.next_id;
                self.next_id = id.checked_add(1).ok_or("window ID wrapped")?;
                self.identities.insert(window.key, (id, 0));
            }
        }
        Ok(())
    }
    /// The screen lane was dropped: `cells` go again as replacements.
    pub fn screen_reset(&mut self, cells: &[(u64, usize)]) {
        self.video.reset_screen(&mut self.records);
        self.history.screen_reset();
        self.taught.screen_reset();
        for r in self.records.values_mut() {
            r.last[SCREEN] = 0;
            r.scroll_until = None;
        }
        for &(key, t) in cells {
            if let Some(r) = self.records.get_mut(&key) {
                r.dirty.insert(t);
                r.base.remove(&t);
                r.drop_batch();
            }
        }
    }
    /// A built-in window's drawing since the last pass (draw-v1). Commands
    /// extend its batch while every other cell is in sync, or start one
    /// that needs nothing if they begin by filling the window. Drawing
    /// without a command, or a batch over 64 KiB (a hidden window that
    /// keeps drawing), sends tiles instead.
    pub fn drawn(&mut self, window: &Window, mut ops: Vec<draw::Op>, unrecorded: bool) {
        if !self.draw || unrecorded {
            self.openings.remove(&window.key);
            if let Some(rec) = self.records.get_mut(&window.key) {
                rec.drop_batch();
            }
            return;
        }
        if ops.is_empty() {
            return;
        }
        let opening = ops.iter().rposition(|op| fills(op, &window.signature));
        ops.drain(..opening.unwrap_or(0));
        // A window that is new, or that changed its shape, gets a new record
        // when the scene does.
        let Some(rec) = self.records.get_mut(&window.key).filter(|r| r.signature == window.signature) else {
            let batch = self.openings.entry(window.key).or_default();
            if opening.is_some() {
                batch.clear();
            }
            if opening.is_some() || !batch.is_empty() {
                batch.extend(ops);
            }
            if batch_size(batch) > MAX_BATCH {
                self.openings.remove(&window.key);
            }
            return;
        };
        match rec.batch.as_mut().filter(|_| opening.is_none()) {
            Some(batch) => batch.extend(ops),
            None if opening.is_some() || rec.dirty.is_empty() => rec.batch = Some(ops),
            None => return,
        }
        if rec.batch.as_ref().is_some_and(|b| batch_size(b) > MAX_BATCH) {
            rec.drop_batch();
        }
    }
    /// True when everything the window sent has been written out.
    pub fn written(r: &Record, flow: &Flow) -> bool {
        (0..2).all(|l| r.last[l] <= flow.lanes[l].sent_sequence)
    }
    pub fn refresh(&mut self) {
        self.video.stop();
        self.history.clear();
        self.taught.clear();
        for r in self.records.values_mut() {
            r.motion = video::Watch::default();
            r.dirty.extend(
                0..usize::from(r.signature.width).div_ceil(64)
                    * usize::from(r.signature.height).div_ceil(32),
            );
            r.base.clear();
            r.drop_batch();
        }
    }
    fn sync_scene(
        &mut self,
        windows: &[Window],
        viewport: Rect,
        flow: &mut Flow,
        now: Instant,
    ) -> Result<bool> {
        let mut entries = Vec::new();
        self.identify(windows)?;
        let shown = scene_windows(windows).count();
        for (index, w) in scene_windows(windows).enumerate() {
            let (id, epoch) = if let Some(r) = self.records.get(&w.key) {
                (
                    r.id,
                    if r.signature == w.signature {
                        r.epoch
                    } else {
                        r.epoch.checked_add(1).ok_or("window epoch wrapped")?
                    },
                )
            } else {
                let (id, epoch) = self.identities[&w.key];
                (id, epoch.checked_add(1).ok_or("window epoch wrapped")?)
            };
            let mut entry = w.entry(id, epoch);
            entry.glass = w.glass;
            if self.chrome {
                // A frame sits just under its window, so never on top.
                entry.frame = w.is_frame() && index + 1 < shown;
                entry.floating = w.floating();
                entry.active = w.active && !entry.frame;
            }
            entries.push(entry);
        }
        scene::validate(&entries, self.cache_limit, self.pixel_format)?;
        let keys: BTreeSet<_> = scene_windows(windows).map(|w| w.key).collect();
        self.records.retain(|key, _| keys.contains(key));
        self.openings.retain(|key, _| windows.iter().any(|w| w.key == *key));
        for (w, e) in scene_windows(windows).zip(&entries) {
            if !self
                .records
                .get(&w.key)
                .is_some_and(|r| r.signature == w.signature)
            {
                let wait_scene = self.records.get(&w.key).map_or(
                    e.id <= self.highest_sent_id,
                    |r| r.wait_scene > flow.lanes[CONTROL].ack,
                );
                let mut record = Record::new(w, e.id, e.epoch);
                if wait_scene { record.wait_scene = u32::MAX; }
                record.batch = self.openings.remove(&w.key).filter(|ops| ops.first().is_some_and(|op| fills(op, &w.signature)));
                self.records.insert(w.key, record);
                self.identities.insert(w.key, (e.id, e.epoch));
            }
        }
        if self.sent_scene.as_ref() != Some(&entries) {
            let revision = self
                .revision
                .checked_add(1)
                .ok_or("scene revision wrapped")?;
            let payload = scene::encode(revision, &entries, self.cache_limit, self.pixel_format)?;
            if !flow.media(CONTROL, wire::SCENE, &payload, None, now)? {
                return Ok(false);
            }
            self.highest_sent_id = self.highest_sent_id.max(entries.iter().map(|e| e.id).max().unwrap_or(0));
            for record in self.records.values_mut().filter(|r| r.wait_scene == u32::MAX) {
                record.wait_scene = flow.lanes[CONTROL].sequence;
            }
            for record in self.records.values_mut().filter(|r| r.video_scene == 0) {
                record.video_scene = flow.lanes[CONTROL].sequence;
                if self.video.enabled {
                    record.probe_until = Some(now + Duration::from_secs(3));
                }
            }
            let exists = |window| self.records.values().any(|r| (r.id, r.epoch) == window);
            self.history.scene(exists);
            self.taught.scene(exists);
            self.sent_scene = Some(entries);
            self.revision = revision;
            self.stats.scene_messages += 1;
        }
        if !self.same_shapes(windows) || viewport != self.viewport {
            for (index, w) in windows
                .iter()
                .enumerate()
                .skip(scene_start(windows))
                .filter(|(_, w)| w.mapped && !w.minimized)
            {
                let r = self.records.get_mut(&w.key).unwrap();
                let visible: BTreeSet<_> = (0..w.tile_count())
                    .filter(|&t| {
                        !covered(windows, index, w.tile_rect(t).offset(w.x, w.y), viewport, self.chrome)
                    })
                    .collect();
                r.revealed.extend(visible.difference(&r.visible));
                r.revealed.retain(|t| visible.contains(t));
                r.visible = visible;
            }
            self.shapes = scene_windows(windows).map(Shape::new).collect();
            self.viewport = viewport;
            self.stats.visibility_rebuilds += 1;
        }
        Ok(true)
    }
    pub fn media(
        &mut self,
        windows: &[Window],
        viewport: Rect,
        mouse: (i32, i32),
        tick: u64,
        flow: &mut Flow,
        now: Instant,
    ) -> Result<()> {
        flow.input_limited = false;
        self.history.settle(flow);
        self.taught.settle(flow);
        if !self.sync_scene(windows, viewport, flow, now)? {
            return Ok(());
        }
        self.video.poll(now);
        self.video.prepare(windows, &mut self.records, flow, now)?;
        self.exact_media(windows, mouse, tick, flow, now)?;
        for w in scene_windows(windows) {
            let rec = self.records.get_mut(&w.key).unwrap();
            self.history.keep(w, rec, w.format(self.pixel_format), flow, &mut self.stats, now)?;
        }
        self.video.send(&mut self.records, flow, &mut self.stats, now)
    }

    fn exact_media(
        &mut self,
        windows: &[Window],
        mouse: (i32, i32),
        tick: u64,
        flow: &mut Flow,
        now: Instant,
    ) -> Result<()> {
        let mut items = Vec::new();
        for w in scene_windows(windows) {
            let r = &self.records[&w.key];
            if r.wait_scene > flow.lanes[CONTROL].ack { continue; }
            self.stats.hidden_candidates_skipped += r.dirty.difference(&r.visible).count() as u64;
            let ready: Vec<_> = r
                .dirty
                .intersection(&r.visible)
                .copied()
                .filter(|&t| {
                    let rect = w.tile_rect(t);
                    let dirty = w.source_dirty.contains(
                        &(rect.y as usize / 64 * usize::from(w.signature.width).div_ceil(64)
                            + rect.x as usize / 64),
                    );
                    if dirty {
                        self.stats.source_not_ready += 1;
                    }
                    !dirty
                })
                .collect();
            if !ready.is_empty() {
                items.push((w, ready));
            }
        }
        if !items.is_empty() {
            let shift = self.rotate % items.len();
            items.rotate_left(shift);
            self.rotate = self.rotate.wrapping_add(1);
            items.sort_by_key(|(w, _)| !w.focused);
        }
        // Cheap cells should fill the link; expensive encoding gets 8 ms per pass.
        let deadline = cpu_time() + Duration::from_millis(8);
        let background = flow.background_budget(now);
        'windows: for (w, mut ready) in items {
            let format = w.format(self.pixel_format);
            let rec = self.records.get_mut(&w.key).unwrap();
            let nt = w.tile_count();
            // New and newly uncovered cells must repair promptly.
            let budget = background.filter(|_| {
                !w.focused && ready.len() > 4 && rec.revealed.is_empty()
                    && ready.iter().all(|t| rec.base.contains_key(t))
            });
            // Even a packet that fits is spaced by this smaller flight
            // window. Its ACK cannot establish a lower link capacity.
            flow.input_limited |= budget.is_some();
            if budget.is_some_and(|limit| flow.lanes[SCREEN].flight >= limit) {
                continue;
            }
            if rec.batch.is_some() {
                match send_draw(rec, w, flow, &mut self.stats, now, format)? {
                    Some(true) => continue,
                    // Not admitted now; the batch waits.
                    Some(false) if flow.screen => continue 'windows,
                    Some(false) => return Ok(()),
                    None => {}
                }
            }
            if flow.screen && w.focused {
                let mut changed = Vec::new();
                for (index, &t) in ready.iter().enumerate() {
                    if cpu_time() >= deadline {
                        return Ok(());
                    }
                    let rect = w.tile_rect(t);
                    let q = w.cell(rect, format)?;
                    self.stats.encoded_source_bytes += (rect.w * rect.h * 4) as u64;
                    self.stats.encode_attempts += 1;
                    if rec.base.get(&t) == Some(&q) {
                        rec.dirty.remove(&t);
                        rec.revealed.remove(&t);
                        rec.cursor = (t + 1) % nt;
                        self.stats.unchanged_tiles += 1;
                    } else {
                        changed.push(t);
                        // Five changed cells already require screen; leave the
                        // rest to the normal pass without scanning a whole repaint.
                        if changed.len() > 4 {
                            changed.extend_from_slice(&ready[index + 1..]);
                            break;
                        }
                    }
                }
                ready = changed;
            }
            if ready.is_empty() {
                continue;
            }
            // A cursor repaint can precede a scroll. Keep one on the screen
            // lane if idle or if this window would have to wait for its ACK.
            let follow = rec.lane == SCREEN
                && rec.scroll_until.is_some_and(|until| now <= until)
                && (flow.screen_available_for_scroll(now) || rec.last[SCREEN] > flow.lanes[SCREEN].ack)
                && flow.open(SCREEN);
            let wanted = if let Some(lane) = self.video.lane(w.key) {
                lane
            } else if flow.screen && (follow || !w.focused || ready.len() > 4) {
                SCREEN
            } else {
                CONTROL
            };
            let from = rec.lane;
            if wanted != from {
                // Stop extending the old lane's flight so it can drain.
                if rec.last[from] > flow.lanes[from].ack {
                    continue;
                }
                rec.lane = wanted;
            }
            let lane = rec.lane;
            self.history.overtake(rec, &ready);
            if ready.len() <= 4 {
                rec.scroll_until = None;
            }
            let mut copied = false;
            if self.draw && rec.check_scroll && flow.open(lane) {
                rec.check_scroll = false;
                if let Some(plan) =
                    scroll::detect(w, rec, &ready, format, deadline, &mut self.stats)?
                {
                    if !plan.send(w, rec, flow, tick, now, &mut self.stats)? {
                        rec.check_scroll = true;
                        continue 'windows;
                    }
                    copied = true;
                    rec.follow_scroll(flow, now);
                }
                ready.retain(|t| rec.dirty.contains(t));
            }
            if copied {
                rec.motion.damage_tick = None;
            } else if cpu_time() < deadline {
                self.video.consider(rec, w, &mut ready, flow, format, now)?;
            }
            if !self.history.recall(w, rec, &mut ready, format, flow, &mut self.stats, tick, now)? {
                continue 'windows;
            }
            let pointer = (w.focused && !rec.pointer_served && w.bounds().contains(Rect::new(mouse.0, mouse.1, 1, 1))).then(|| {
                let cols = usize::from(w.signature.width).div_ceil(64);
                (mouse.1 - w.y) as usize / 32 * cols + (mouse.0 - w.x) as usize / 64
            });
            let limit_hot = rec.limit_hot(w);
            let priority = |t: usize| {
                let r = w.tile_rect(t).offset(w.x, w.y);
                let attention = w.focused
                    && (usize::from(w.signature.width) * usize::from(w.signature.height) <= 262144
                        || pointer.is_some() && r.intersection(Rect::new(mouse.0 - 64, mouse.1 - 64, 128, 128))
                            .is_some());
                (
                    if attention {
                        0
                    } else if limit_hot && rec.hot(t, tick) {
                        2
                    } else {
                        1
                    },
                    pointer != Some(t),
                    !rec.revealed.contains(&t),
                    (t + nt - rec.cursor) % nt,
                )
            };
            ready.sort_by_key(|&t| priority(t));
            let steady = ready.partition_point(|&t| priority(t).0 < 2);
            let mut pass = cells::Pass {
                window: w,
                format,
                flow,
                stats: &mut self.stats,
                pace: &mut self.pace,
                taught: &mut self.taught,
                now,
                deadline,
                pointer,
                budget,
            };
            for (cells, background) in [(&ready[..steady], false), (&ready[steady..], true)] {
                if !pass.send(rec, cells, background)? {
                    // Without lanes-v1 every window shares one lane: stop,
                    // so smaller cells of later windows don't overtake.
                    if cpu_time() >= deadline || !pass.flow.screen {
                        return Ok(());
                    }
                    continue 'windows;
                }
            }
        }
        Ok(())
    }
    pub fn summary(&self) -> Value {
        let s = &self.stats;
        json!({"vp8":self.video.enabled, "vp8_frames":s.video_frames, "vp8_keyframes":s.video_keyframes,
            "vp8_region":self.video.region(), "window_tile_bytes":s.window_tile_bytes,
            "vp8_bytes":s.video_bytes, "vp8_encode_us":s.video_encode_us, "vp8_errors":self.video.errors,
            "vp8_repair_cells":self.records.values().map(|r| r.repair.len()).sum::<usize>(),
            "draws":s.draws,"draw_bytes":s.draw_bytes,"scene_messages":s.scene_messages,"window_tiles":s.window_tiles,"encoded_source_bytes":s.encoded_source_bytes,
            "hidden_candidates_skipped":s.hidden_candidates_skipped,"offscreen_candidates_skipped":0,"source_not_ready":s.source_not_ready,
            "visibility_rebuilds":s.visibility_rebuilds,"revealed_tiles_sent":s.revealed_tiles_sent,"unchanged_tiles":s.unchanged_tiles,
            "encode_attempts":s.encode_attempts,"kept_cells":s.kept_cells,"recalled_cells":s.recalled_cells,"windows":self.records.len(),
            "pending_tiles":self.records.values().map(|r| r.dirty.len()).sum::<usize>(),
            "hidden_dirty_tiles":self.records.values().map(|r| r.dirty.difference(&r.visible).count()).sum::<usize>(),
            "base_bytes":self.records.values().flat_map(|r| r.base.values()).map(Vec::len).sum::<usize>()})
    }
}

/// The most bytes of commands kept for one window.
const MAX_BATCH: usize = draw::MAX_BODY;

fn batch_size(ops: &[draw::Op]) -> usize {
    ops.iter().map(|op| draw::size(op, tile::PixelFormat::Rgb565)).sum()
}

/// Whether a command covers the whole window, so what follows needs nothing
/// from before it.
fn fills(op: &draw::Op, shape: &Signature) -> bool {
    matches!(*op, draw::Op::Fill { x: 0, y: 0, w, h, .. } if (w, h) == (shape.width, shape.height))
}

/// The cells `ops` write, within the window.
fn drawn_cells(w: &Window, ops: &[draw::Op]) -> BTreeSet<usize> {
    let bounds = Rect::new(0, 0, w.signature.width.into(), w.signature.height.into());
    let cols = usize::from(w.signature.width).div_ceil(64);
    let mut cells = BTreeSet::new();
    for r in ops.iter().filter_map(|op| crate::builtin::op_rect(op).intersection(bounds)) {
        for cy in r.y / 32..=(r.y + r.h - 1) / 32 {
            for cx in r.x / 64..=(r.x + r.w - 1) / 64 {
                cells.insert(cy as usize * cols + cx as usize);
            }
        }
    }
    cells
}

/// Sends a window's batch. Some(false): not all of it was admitted now.
/// None: tiles instead, because they are smaller.
fn send_draw(
    rec: &mut Record,
    w: &Window,
    flow: &mut Flow,
    stats: &mut Stats,
    now: Instant,
    format: tile::PixelFormat,
) -> Result<Option<bool>> {
    let mut ops = rec.batch.take().expect("a batch");
    let size = batch_size(&ops);
    if rec.partial.is_empty() && size > 4096 {
        // Encoding tiles costs CPU, so only a large batch is compared.
        let mut tiles = 0;
        let step = format.bytes_per_pixel(w.signature.alpha);
        for t in drawn_cells(w, &ops) {
            let q = w.cell(w.tile_rect(t), format)?;
            tiles += 33 + tile::encode(&q, rec.base.get(&t).map(Vec::as_slice), step)?.1.len();
        }
        if tiles < size && tiles < encode(rec, false, ops.clone(), format)?.len() {
            return Ok(None);
        }
    }
    // A keystroke's echo is a small DRAW of the focused window. The parts of
    // one change stay on one lane.
    let wanted = if !rec.partial.is_empty() {
        rec.lane
    } else if flow.screen && !(w.focused && size <= 4096) {
        SCREEN
    } else {
        CONTROL
    };
    let from = rec.lane;
    if wanted != from && rec.last[from] > flow.lanes[from].ack {
        rec.batch = Some(ops);
        return Ok(Some(false));
    }
    let lane = wanted;
    rec.lane = lane;
    loop {
        // One frame must fit what a slow link takes at once.
        let limit = flow.burst_bytes().min(MAX_BATCH) - 16 - draw::HEADER;
        let mut size = 0;
        let end = ops.iter().position(|op| {
            size += draw::size(op, format);
            size > limit
        });
        let rest = ops.split_off(end.unwrap_or(ops.len()));
        let more = !rest.is_empty();
        let payload = encode(rec, more, ops.clone(), format)?;
        let mut written = drawn_cells(w, &ops);
        let cells = written.iter().map(|&t| (w.key, t)).collect();
        if !flow.media_cells(lane, draw::KIND, &payload, cells, now)? {
            ops.extend(rest);
            rec.batch = Some(ops);
            return Ok(Some(false));
        }
        rec.last[lane] = flow.lanes[lane].sequence;
        stats.draws += 1;
        stats.draw_bytes += 16 + payload.len() as u64;
        if more {
            for t in written {
                rec.base.remove(&t);
                rec.dirty.insert(t);
                rec.partial.insert(t);
            }
            ops = rest;
            continue;
        }
        // The client's pixels now equal the window's in every cell the batch
        // wrote; the rest of the damage rectangle didn't change.
        written.append(&mut rec.partial);
        for &t in &written {
            rec.base.insert(t, w.cell(w.tile_rect(t), format)?);
            rec.revealed.remove(&t);
        }
        for t in std::mem::take(&mut rec.dirty) {
            if !written.contains(&t) && rec.base.get(&t) != Some(&w.cell(w.tile_rect(t), format)?) {
                rec.dirty.insert(t);
            }
        }
        return Ok(Some(true));
    }
}

fn encode(rec: &Record, more: bool, ops: Vec<draw::Op>, format: tile::PixelFormat) -> Result<Vec<u8>> {
    draw::Draw { window: rec.id, epoch: rec.epoch, more, ops }.encode(format)
}
