// SPDX-License-Identifier: Apache-2.0
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

pub struct Adaptive {
    ceiling: f64,
    startup_rate: Option<f64>,
    startup_best: f64,
    stalled_rounds: u8,
    round_end: u32,
    round: u64,
    cycle: u8,
    rates: VecDeque<(u64, f64)>,
    min_rtt: Option<(Instant, Duration)>,
    latest_rtt: Option<Duration>,
    probe_rtt: Option<ProbeRtt>,
    delivered: u64,
    reference_delivered: u64,
    lane_rates: [LaneRate; 2],
    delivered_time: Option<Instant>,
    first_sent_time: Option<Instant>,
    ack_start: Option<Instant>,
    ack_bytes: u64,
    ack_heights: VecDeque<(u64, usize)>,
    congested: bool,
}

#[derive(Clone, Copy)]
pub struct Sent {
    lane: Option<(usize, LaneSent)>,
    pub at: Instant,
    delivered: u64,
    delivered_time: Instant,
    first_sent_time: Instant,
}

#[derive(Clone, Copy)]
struct LaneSent {
    delivered: u64,
    delivered_time: Instant,
    first_sent_time: Instant,
}

#[derive(Default)]
struct LaneRate {
    delivered: u64,
    delivered_time: Option<Instant>,
    first_sent_time: Option<Instant>,
}

impl LaneRate {
    fn sent(&mut self, now: Instant, in_flight: bool) -> LaneSent {
        if !in_flight {
            self.first_sent_time = Some(now);
            self.delivered_time = Some(now);
        }
        LaneSent {
            delivered: self.delivered,
            delivered_time: self.delivered_time.unwrap(),
            first_sent_time: self.first_sent_time.unwrap(),
        }
    }

    fn applied(&mut self, bytes: usize, sent: LaneSent, at: Instant, now: Instant,
        min_rtt: Duration) -> Option<f64> {
        self.delivered += bytes as u64;
        self.delivered_time = Some(now);
        self.first_sent_time = Some(at);
        let interval = at.saturating_duration_since(sent.first_sent_time)
            .max(now.saturating_duration_since(sent.delivered_time));
        (!interval.is_zero() && interval >= min_rtt)
            .then(|| (self.delivered - sent.delivered) as f64 / interval.as_secs_f64())
    }
}

struct ProbeRtt {
    smallest: Option<Duration>,
    hold_started: Option<Instant>,
    round_end: u32,
    round_done: bool,
}

impl Adaptive {
    pub fn new(ceiling: u32) -> Self {
        Self {
            ceiling: ceiling.into(),
            startup_rate: Some(f64::from(ceiling).min(128_000.0)),
            startup_best: 0.0,
            stalled_rounds: 0,
            round_end: 0,
            round: 0,
            cycle: 0,
            rates: VecDeque::new(),
            min_rtt: None,
            latest_rtt: None,
            probe_rtt: None,
            delivered: 0,
            reference_delivered: 0,
            lane_rates: Default::default(),
            delivered_time: None,
            first_sent_time: None,
            ack_start: None,
            ack_bytes: 0,
            ack_heights: VecDeque::new(),
            congested: false,
        }
    }

    pub fn ceiling(&mut self, ceiling: u32) {
        self.ceiling = ceiling.into();
        if let Some(rate) = &mut self.startup_rate {
            *rate = rate.min(self.ceiling);
        }
    }

    pub(super) fn bandwidth(&self) -> f64 {
        self.rates
            .iter()
            .map(|&(_, rate)| rate)
            .reduce(f64::max)
            .unwrap_or(128_000.0)
            .clamp(1.0, self.ceiling)
    }

    pub fn rate(&self) -> f64 {
        let gain = if self.congested || self.cycle == 1 {
            0.75
        } else if self.cycle == 0 {
            1.25
        } else {
            1.0
        };
        self.startup_rate
            .unwrap_or_else(|| self.bandwidth() * gain)
            .min(self.ceiling)
    }

    pub fn min_rtt(&self) -> Option<Duration> {
        self.min_rtt.map(|(_, rtt)| rtt)
    }
    pub fn latest_rtt(&self) -> Option<Duration> {
        self.latest_rtt
    }

    pub fn flight_limit(&self, credit: usize) -> usize {
        if self.probe_rtt.is_some() {
            return (16 * 1024).min(credit);
        }
        if self.min_rtt.is_none() {
            return (64 * 1024).min(credit);
        }
        let rtt = self.min_rtt().map_or(0.0, |rtt| rtt.as_secs_f64());
        ((1.5 * self.rate() * rtt).ceil() as usize)
            .max(16 * 1024)
            .saturating_add(self.extra_acked())
            .min(credit)
    }

    pub(super) fn extra_acked(&self) -> usize {
        self.ack_heights
            .iter()
            .map(|&(_, bytes)| bytes)
            .max()
            .unwrap_or(0)
    }

    pub fn ack_aggregation(&mut self, bytes: usize, now: Instant, limit: usize) {
        let start = *self.ack_start.get_or_insert(now);
        let mut expected = self.bandwidth() * now.duration_since(start).as_secs_f64();
        if self.ack_bytes as f64 <= expected {
            self.ack_start = Some(now);
            self.ack_bytes = 0;
            expected = 0.0;
        }
        self.ack_bytes = self.ack_bytes.saturating_add(bytes as u64);
        let extra = ((self.ack_bytes as f64 - expected).ceil() as usize).min(limit);
        while self
            .ack_heights
            .front()
            .is_some_and(|&(round, _)| self.round.saturating_sub(round) >= 10)
        {
            self.ack_heights.pop_front();
        }
        if let Some((_, height)) = self
            .ack_heights
            .back_mut()
            .filter(|(round, _)| *round == self.round)
        {
            *height = (*height).max(extra);
        } else {
            self.ack_heights.push_back((self.round, extra));
        }
    }

    pub fn sent(&mut self, now: Instant, in_flight: bool) -> Sent {
        if !in_flight {
            // Idle time is not part of the next flight's delivery interval.
            self.first_sent_time = Some(now);
            self.delivered_time = Some(now);
            self.reference_delivered = self.delivered;
        }
        Sent {
            lane: None,
            at: now,
            delivered: self.reference_delivered,
            delivered_time: self.delivered_time.unwrap(),
            first_sent_time: self.first_sent_time.unwrap(),
        }
    }

    pub fn sent_on_lane(&mut self, now: Instant, in_flight: bool, lane: usize,
        lane_in_flight: bool) -> Sent {
        let mut sent = self.sent(now, in_flight);
        sent.lane = Some((lane, self.lane_rates[lane].sent(now, lane_in_flight)));
        sent
    }

    pub fn probing(&self) -> bool {
        self.probe_rtt.is_some()
    }

    pub fn tick(&mut self, flight: usize, sent_sequence: u32, now: Instant) {
        if self.probe_rtt.is_none()
            && self
                .min_rtt
                .is_some_and(|(at, _)| now.duration_since(at) >= Duration::from_secs(10))
        {
            self.probe_rtt = Some(ProbeRtt {
                smallest: None,
                hold_started: None,
                round_end: sent_sequence,
                round_done: false,
            });
        }
        let rtt = self.min_rtt().unwrap_or_default();
        if let Some(probe) = &mut self.probe_rtt {
            if probe.hold_started.is_none() && flight <= 16 * 1024 {
                probe.hold_started = Some(now);
                probe.round_end = sent_sequence;
            }
            let hold = probe
                .smallest
                .unwrap_or(rtt)
                .max(Duration::from_millis(200));
            if probe
                .hold_started
                .is_some_and(|at| now.duration_since(at) >= hold)
                && (probe.round_done || flight == 0)
            {
                if let Some(smallest) = probe.smallest {
                    self.min_rtt = Some((now, smallest));
                    self.probe_rtt = None;
                    self.congested = false;
                }
            }
        }
    }

    pub fn applied(
        &mut self,
        sequence: u32,
        sent_sequence: u32,
        bytes: usize,
        sent: Sent,
        now: Instant,
        app_limited: bool,
        ordered: bool,
    ) {
        let rtt = now.saturating_duration_since(sent.at);
        self.latest_rtt = Some(rtt);
        if let Some(probe) = &mut self.probe_rtt {
            probe.smallest = Some(probe.smallest.map_or(rtt, |old| old.min(rtt)));
            // Retain the old expiry until the low-flight measurement completes.
            self.min_rtt.as_mut().unwrap().1 = probe.smallest.unwrap();
            if probe.hold_started.is_some() && sequence > probe.round_end {
                probe.round_done = true;
            }
        } else if self.min_rtt.is_none_or(|(_, old)| rtt < old) {
            self.min_rtt = Some((now, rtt));
        }

        self.delivered += bytes as u64;
        // Another lane may still be waiting for bytes sent before this ACK.
        if ordered {
            self.reference_delivered = self.delivered;
            self.delivered_time = Some(now);
            self.first_sent_time = Some(sent.at);
        }
        let interval = sent
            .at
            .saturating_duration_since(sent.first_sent_time)
            .max(now.saturating_duration_since(sent.delivered_time));
        // Each estimate counts only bytes covered by its own send/ACK interval.
        let shared = (!interval.is_zero() && interval >= self.min_rtt().unwrap())
            .then(|| (self.delivered - sent.delivered) as f64 / interval.as_secs_f64());
        let minimum = self.min_rtt().unwrap();
        let lane = sent.lane.and_then(|(lane, stamp)|
            self.lane_rates[lane].applied(bytes, stamp, sent.at, now, minimum));
        // A stale lane must not hide fresh capacity; lane estimates are never added.
        if let Some(sample) = shared.into_iter().chain(lane).reduce(f64::max) {
            let sample = sample.min(self.ceiling);
            if !app_limited || sample >= self.bandwidth() {
                if let Some((_, rate)) = self
                    .rates
                    .back_mut()
                    .filter(|(round, _)| *round == self.round)
                {
                    *rate = rate.max(sample);
                } else {
                    self.rates.push_back((self.round, sample));
                }
            }
        }
        self.congested = rtt > self.min_rtt().unwrap() + Duration::from_millis(50);
        if self.congested {
            self.startup_rate = None;
        }
        // Start a round when APPLIED reaches data sent after the last boundary.
        if sequence > self.round_end && ordered {
            self.round_end = sent_sequence;
            // A quiet desktop cannot measure the link's capacity.
            if app_limited {
                return;
            }
            self.round += 1;
            while self
                .rates
                .front()
                .is_some_and(|&(round, _)| self.round.saturating_sub(round) > 10)
            {
                self.rates.pop_front();
            }
            let bandwidth = self.bandwidth();
            if let Some(rate) = self.startup_rate {
                if bandwidth >= self.startup_best * 1.25 {
                    self.startup_best = bandwidth;
                    self.stalled_rounds = 0;
                } else {
                    self.stalled_rounds += 1;
                }
                if self.stalled_rounds >= 3 {
                    self.startup_rate = None;
                    self.cycle = 2;
                } else {
                    self.startup_rate = Some((rate * 2.0).min(self.ceiling));
                }
            } else {
                self.cycle = (self.cycle + 1) % 8;
            }
        }
    }
}

#[derive(Default)]
pub struct MediaSchedule {
    // Keep the start of the interval so a foreground update can shorten it.
    interval: Option<(Instant, Instant)>,
}

impl MediaSchedule {
    pub fn ready(&mut self, now: Instant, work: bool, interval: Duration) -> bool {
        if let Some((start, deadline)) = &mut self.interval {
            if work {
                *deadline = (*deadline).min(*start + interval);
            }
            if now < *deadline {
                return false;
            }
        }
        self.interval = work.then_some((now, now + interval));
        work
    }

    pub fn deadline(&self, now: Instant, work: bool) -> Option<Instant> {
        self.interval.map(|(_, deadline)| deadline).or(work.then_some(now))
    }
}

#[derive(Default)]
pub struct Pacing {
    pub storm: bool,
    pub delivered: bool,
    pub video_interval: Option<Duration>,
    since: Option<Instant>,
    last: Option<Instant>,
}

impl Pacing {
    pub fn commit(&mut self, now: Instant, changed: usize, cells: usize) {
        self.delivered = false;
        if changed * 2 <= cells {
            self.storm = false;
            self.since = None;
        } else if !self.storm {
            if self
                .last
                .is_none_or(|last| now.duration_since(last) >= Duration::from_millis(100))
            {
                self.since = Some(now);
            }
            self.storm = self
                .since
                .is_some_and(|start| now.duration_since(start) > Duration::from_secs(1));
        }
        self.last = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taskbar_round_trip_is_the_latest_sample_not_the_minimum() {
        let start = Instant::now();
        let mut pacing = Adaptive::new(1_000_000);
        assert_eq!(pacing.latest_rtt(), None);
        for (sequence, milliseconds) in [(1, 100), (2, 350), (3, 200)] {
            let at = start + Duration::from_secs(sequence.into());
            let sent = pacing.sent(at, false);
            let rtt = Duration::from_millis(milliseconds);
            pacing.applied(sequence, sequence, 100, sent, at + rtt, true, true);
            assert_eq!(pacing.latest_rtt(), Some(rtt));
            assert_eq!(pacing.min_rtt(), Some(Duration::from_millis(100)));
        }
    }

    #[test]
    fn ack_aggregation_adds_only_recent_excess_and_obeys_credit_and_probe_caps() {
        let start = Instant::now();
        let mut pacing = Adaptive::new(1_000_000);
        pacing.startup_rate = None;
        pacing.cycle = 2;
        pacing.rates.push_back((0, 1_000_000.0));
        pacing.min_rtt = Some((start, Duration::from_millis(100)));
        pacing.ack_aggregation(50_000, start, 150_000);
        pacing.ack_aggregation(50_000, start + Duration::from_millis(1), 200_000);
        assert_eq!(pacing.extra_acked(), 99_000);
        assert_eq!(pacing.flight_limit(4 * 1024 * 1024), 249_000);
        assert_eq!(pacing.flight_limit(65_536), 65_536);
        pacing.round = 9;
        pacing.ack_aggregation(1000, start + Duration::from_secs(1), 249_000);
        assert_eq!(pacing.extra_acked(), 99_000);
        pacing.round = 10;
        pacing.ack_aggregation(1000, start + Duration::from_secs(2), 249_000);
        assert_eq!(pacing.extra_acked(), 1000);
        pacing.tick(100_000, 20, start + Duration::from_secs(10));
        assert_eq!(pacing.flight_limit(4 * 1024 * 1024), 16 * 1024);
    }

    #[test]
    fn delivery_samples_on_a_busy_path_reject_40_and_200_ms_ack_compression() {
        for rtt_ms in [100, 300] {
            for batch_ms in [40, 200] {
                let start = Instant::now();
                let mut pacing = Adaptive::new(10_000_000);
                let mut pending = VecDeque::new();
                let mut sequence = 0;
                for ms in 0..10_000_u64 {
                    let now = start + Duration::from_millis(ms);
                    if ms.is_multiple_of(batch_ms) {
                        while pending.front().is_some_and(|&(at, _, _)| at <= now) {
                            let (_, seq, sent) = pending.pop_front().unwrap();
                            pacing.applied(seq, sequence, 1000, sent, now, false, true);
                        }
                    }
                    // A busy 1 MB/s path isolates the sampler from the ACK clock.
                    let sent = pacing.sent(now, !pending.is_empty());
                    sequence += 1;
                    pending.push_back((now + Duration::from_millis(rtt_ms), sequence, sent));
                    if ms >= 5000 {
                        assert!((800_000.0..=1_250_000.0).contains(&pacing.bandwidth()));
                        assert!(pacing.flight_limit(4 * 1024 * 1024) <= 2_000 * rtt_ms as usize);
                    }
                }
            }
        }
    }

    #[test]
    fn screen_recovery_does_not_count_old_bytes_against_a_control_interval() {
        for capacity in [1_000_000, 128_000] {
            let start = Instant::now();
            let mut pacing = Adaptive::new(10_000_000);
            let mut pending: [VecDeque<(Instant, u32, Sent)>; 2] = Default::default();
            let mut sequence = 0;
            let mut highest: f64 = 0.0;
            for ms in 0..5000_u64 {
                let now = start + Duration::from_millis(ms);
                if ms.is_multiple_of(40) {
                    for lane in [1, 0] {
                        let mut newest = None;
                        let mut bytes = 0;
                        while pending[lane].front().is_some_and(|(at, _, _)| *at <= now) {
                            let (_, seq, sent) = pending[lane].pop_front().unwrap();
                            newest = Some((seq, sent));
                            bytes += capacity / 1000;
                        }
                        if let Some((seq, sent)) = newest {
                            let ordered = pending.iter().all(|lane| {
                                lane.front().is_none_or(|(_, _, oldest)| oldest.at >= sent.at)
                            });
                            pacing.applied(seq, sequence, bytes, sent, now, false, ordered);
                            highest = highest.max(pacing.bandwidth());
                        }
                    }
                }
                let lane = if ms.is_multiple_of(50) { 0 } else { 1 };
                let sent = pacing.sent_on_lane(now, pending.iter().any(|p| !p.is_empty()),
                lane, !pending[lane].is_empty());
                sequence += 1;
                // One lost screen segment holds later screen bytes for one RTT.
                // The control connection still returns its own acknowledgments.
                let arrival = if lane == 1 && (1000..1300).contains(&ms) {
                    1600
                } else {
                    ms + 300
                };
                pending[lane].push_back((start + Duration::from_millis(arrival), sequence, sent));
            }
            assert!(highest <= capacity as f64 * 1.1, "capacity={capacity}, estimate={highest}");
        }
    }

    #[test]
    fn a_stalled_control_ack_keeps_the_shared_byte_and_time_reference_together() {
        let start = Instant::now();
        let mut pacing = Adaptive::new(10_000_000);
        let mut pending: [VecDeque<(Instant, u32, Sent)>; 2] = Default::default();
        let mut sequence = 0;
        let mut low = f64::MAX;
        let mut high: f64 = 0.0;
        for ms in 0..8000_u64 {
            let now = start + Duration::from_millis(ms);
            if ms.is_multiple_of(40) {
                for lane in [1, 0] {
                    let mut newest = None;
                    let mut bytes = 0;
                    while pending[lane].front().is_some_and(|(at, _, _)| *at <= now) {
                        let (_, seq, sent) = pending[lane].pop_front().unwrap();
                        newest = Some((seq, sent));
                        bytes += 1000;
                    }
                    if let Some((seq, sent)) = newest {
                        let ordered = pending.iter().all(|lane| {
                            lane.front().is_none_or(|(_, _, oldest)| oldest.at >= sent.at)
                        });
                        pacing.applied(seq, sequence, bytes, sent, now, false, ordered);
                        if ms >= 3000 {
                            low = low.min(pacing.bandwidth());
                            high = high.max(pacing.bandwidth());
                        }
                    }
                }
            }
            let lane = if ms.is_multiple_of(50) { 0 } else { 1 };
            let sent = pacing.sent_on_lane(now, pending.iter().any(|p| !p.is_empty()),
                lane, !pending[lane].is_empty());
            sequence += 1;
            // Downlink control loss does not stop screen APPLIED on its uplink.
            let arrival = if lane == 0 && (1000..6000).contains(&ms) {
                6300
            } else {
                ms + 300
            };
            pending[lane].push_back((start + Duration::from_millis(arrival), sequence, sent));
        }
        assert!(low >= 900_000.0 && high <= 1_100_000.0, "estimate={low}..{high}");
    }

    #[test]
    fn screen_capacity_growth_remains_visible_during_an_older_control_stall() {
        let start = Instant::now();
        let mut pacing = Adaptive::new(10_000_000);
        let mut pending: [VecDeque<(Instant, u32, Sent, usize)>; 2] = Default::default();
        let mut sequence = 0;
        let mut low = f64::MAX;
        let mut high: f64 = 0.0;
        for ms in 0..8000_u64 {
            let now = start + Duration::from_millis(ms);
            if ms.is_multiple_of(40) {
                for lane in [1, 0] {
                    let mut newest = None;
                    let mut bytes = 0;
                    while pending[lane].front().is_some_and(|(at, _, _, _)| *at <= now) {
                        let (_, seq, sent, size) = pending[lane].pop_front().unwrap();
                        newest = Some((seq, sent));
                        bytes += size;
                    }
                    if let Some((seq, sent)) = newest {
                        let ordered = pending.iter().all(|lane| {
                            lane.front().is_none_or(|(_, _, oldest, _)| oldest.at >= sent.at)
                        });
                        pacing.applied(seq, sequence, bytes, sent, now, false, ordered);
                        if (4000..5000).contains(&ms) {
                            low = low.min(pacing.bandwidth());
                            high = high.max(pacing.bandwidth());
                        }
                    }
                }
            }
            let lane = if ms.is_multiple_of(50) { 0 } else { 1 };
            let sent = pacing.sent_on_lane(now, pending.iter().any(|p| !p.is_empty()),
                lane, !pending[lane].is_empty());
            sequence += 1;
            let arrival = if lane == 0 && (1000..6000).contains(&ms) {
                6300
            } else { ms + 300 };
            let bytes = if ms < 3000 { 128 } else { 1000 };
            pending[lane].push_back((start + Duration::from_millis(arrival), sequence, sent, bytes));
        }
        eprintln!("growing SCREEN while CONTROL stalls: bw={low}..{high}");
        assert!(low >= 850_000.0 && high <= 1_100_000.0);
    }

    #[test]
    fn lane_samples_do_not_add_sequential_capacity_and_keep_shared_capacity() {
        for alternating in [false, true] {
            let start = Instant::now();
            let mut pacing = Adaptive::new(10_000_000);
            let mut pending: [VecDeque<(Instant, u32, Sent)>; 2] = Default::default();
            let mut sequence = 0;
            let mut low = f64::MAX;
            let mut high: f64 = 0.0;
            for ms in 0..8000_u64 {
                let now = start + Duration::from_millis(ms);
                if ms.is_multiple_of(40) {
                    for lane in [1, 0] {
                        let mut newest = None;
                        let mut bytes = 0;
                        while pending[lane].front().is_some_and(|(at, _, _)| *at <= now) {
                            let (_, seq, sent) = pending[lane].pop_front().unwrap();
                            newest = Some((seq, sent));
                            bytes += 1000;
                        }
                        if let Some((seq, sent)) = newest {
                            let ordered = pending.iter().all(|lane| {
                                lane.front().is_none_or(|(_, _, oldest)| oldest.at >= sent.at)
                            });
                            pacing.applied(seq, sequence, bytes, sent, now, false, ordered);
                            if ms >= 4000 {
                                low = low.min(pacing.bandwidth());
                                high = high.max(pacing.bandwidth());
                            }
                        }
                    }
                }
                let lane = if alternating { ms % 2 } else { ms / 1000 % 2 } as usize;
                let sent = pacing.sent_on_lane(now, pending.iter().any(|p| !p.is_empty()),
                    lane, !pending[lane].is_empty());
                sequence += 1;
                pending[lane].push_back((now + Duration::from_millis(300), sequence, sent));
            }
            eprintln!("shared capacity alternating={alternating}: bw={low}..{high}; stamp={} bytes",
                std::mem::size_of::<Sent>());
            assert!(low >= 900_000.0 && high <= 1_100_000.0);
        }
    }

    #[test]
    fn a_control_ack_overtaking_screen_does_not_complete_the_shared_round() {
        let start = Instant::now();
        let mut pacing = Adaptive::new(10_000_000);
        pacing.round_end = 10;
        let sent = pacing.sent(start, false);
        pacing.applied(
            11,
            20,
            128,
            sent,
            start + Duration::from_millis(300),
            false,
            false,
        );
        assert_eq!(pacing.round, 0);
        assert_eq!(pacing.round_end, 10);
    }

    #[test]
    fn samples_use_the_longer_send_or_ack_interval_and_reject_short_intervals() {
        let start = Instant::now();
        let mut pacing = Adaptive::new(10_000_000);
        pacing.min_rtt = Some((start, Duration::from_millis(100)));
        pacing.startup_rate = None;
        let sent = Sent {
            lane: None,
            at: start + Duration::from_millis(200),
            first_sent_time: start,
            delivered: 0,
            delivered_time: start + Duration::from_millis(199),
        };
        pacing.applied(
            1,
            10,
            200_000,
            sent,
            start + Duration::from_millis(300),
            false,
            true,
        );
        assert_eq!(pacing.bandwidth(), 1_000_000.0);
        let sent = Sent {
            lane: None,
            at: start + Duration::from_millis(210),
            first_sent_time: start + Duration::from_millis(205),
            delivered: 200_000,
            delivered_time: start + Duration::from_millis(300),
        };
        pacing.applied(
            2,
            10,
            200_000,
            sent,
            start + Duration::from_millis(310),
            false,
            true,
        );
        assert_eq!(pacing.bandwidth(), 1_000_000.0);
        assert_eq!(pacing.delivered, 400_000);
        assert_eq!(pacing.first_sent_time, Some(sent.at));
        let sent = pacing.sent(start + Duration::from_secs(20), false);
        assert_eq!(sent.first_sent_time, sent.at);
        assert_eq!(sent.delivered_time, sent.at);
    }

    #[test]
    fn probe_rtt_waits_for_drain_then_a_round_and_200_milliseconds() {
        for rtt_ms in [100, 300] {
            let start = Instant::now();
            let mut pacing = Adaptive::new(1_000_000);
            let rtt = Duration::from_millis(rtt_ms);
            pacing.min_rtt = Some((start, rtt));
            let expired = start + Duration::from_secs(10);
            pacing.tick(100_000, 10, expired);
            assert!(pacing.probing());
            assert_eq!(pacing.flight_limit(4 * 1024 * 1024), 16 * 1024);
            assert!(pacing.probe_rtt.as_ref().unwrap().hold_started.is_none());
            let drained = expired + rtt;
            pacing.tick(16 * 1024, 20, drained);
            let hold = rtt.max(Duration::from_millis(200));
            assert_eq!(
                pacing.probe_rtt.as_ref().unwrap().hold_started,
                Some(drained)
            );
            let sent = pacing.sent(drained, false);
            pacing.applied(21, 21, 100, sent, drained + rtt, true, true);
            pacing.tick(100, 21, drained + hold);
            assert!(!pacing.probing());
            assert_eq!(pacing.min_rtt(), Some(rtt));
            assert_eq!(pacing.min_rtt.unwrap().0, drained + hold);
        }
    }

    #[test]
    fn probe_rtt_replaces_a_queued_minimum_with_the_drained_path_rtt() {
        let start = Instant::now();
        let mut pacing = Adaptive::new(10_000_000);
        pacing.startup_rate = None;
        pacing.rates.push_back((0, 1_000_000.0));
        pacing.min_rtt = Some((start, Duration::from_millis(500)));
        let expired = start + Duration::from_secs(10);
        pacing.tick(500_000, 10, expired);
        assert_eq!(pacing.flight_limit(4 * 1024 * 1024), 16 * 1024);
        let old = Sent {
            lane: None,
            at: expired - Duration::from_millis(400),
            delivered: 0,
            delivered_time: start,
            first_sent_time: start,
        };
        pacing.applied(10, 10, 500_000, old, expired, false, true);
        pacing.tick(0, 10, expired);
        let fresh = pacing.sent(expired, false);
        let echo = expired + Duration::from_millis(100);
        pacing.applied(11, 11, 100, fresh, echo, true, true);
        pacing.tick(0, 11, echo);
        assert_eq!(pacing.min_rtt(), Some(Duration::from_millis(100)));
        assert!(pacing.probing());
        pacing.tick(0, 11, expired + Duration::from_millis(200));
        assert!(!pacing.probing());
        assert!(pacing.flight_limit(4 * 1024 * 1024) <= 200_000);
    }

    #[test]
    fn a_foreground_repaint_shortens_a_busy_interval_without_sliding_the_deadline() {
        let start = Instant::now();
        let mut schedule = MediaSchedule::default();
        let busy = Duration::from_millis(40);
        let active = Duration::from_millis(16);
        assert!(schedule.ready(start, true, busy));
        let input = start + Duration::from_millis(5);
        assert!(!schedule.ready(input, true, active));
        assert_eq!(schedule.deadline(input, true), Some(start + active));
        assert!(!schedule.ready(input, true, busy));
        assert!(schedule.ready(start + active, true, busy));
        assert!(schedule.ready(start + busy, true, active));
        assert!(!schedule.ready(start + busy, true, active));
    }

    #[test]
    fn first_damage_after_an_idle_tick_is_immediate_and_busy_damage_waits() {
        for interval in [Duration::from_millis(16), Duration::from_millis(40)] {
            let now = Instant::now();
            let mut schedule = MediaSchedule::default();
            assert_eq!(schedule.deadline(now, false), None);
            assert!(schedule.ready(now, true, interval));
            assert!(!schedule.ready(now + Duration::from_millis(1), false, interval));
            assert!(!schedule.ready(now + Duration::from_millis(2), true, interval));
            assert_eq!(schedule.deadline(now, true), Some(now + interval));
            assert!(schedule.ready(now + interval, true, interval));
            assert!(!schedule.ready(now + interval * 2, false, interval));
            assert_eq!(schedule.deadline(now + interval * 2, false), None);
            let damage = now + interval * 2 + Duration::from_millis(1);
            assert_eq!(schedule.deadline(damage, true), Some(damage));
            assert!(schedule.ready(damage, true, interval));
        }
    }

    #[test]
    fn sparse_desktop_updates_do_not_lower_the_link_estimate() {
        let mut pacing = Adaptive::new(1_000_000);
        let start = Instant::now();
        for seq in 1..=100 {
            let sent_at = start + Duration::from_millis(u64::from(seq) * 500);
            let sent = pacing.sent(sent_at, false);
            pacing.applied(
                seq,
                seq,
                100,
                sent,
                sent_at + Duration::from_millis(100),
                true,
                true,
            );
            assert_eq!(pacing.rate(), 128_000.0);
        }
        assert!(pacing.rates.is_empty());
        assert_eq!(pacing.min_rtt(), Some(Duration::from_millis(100)));
    }

    #[test]
    fn sustained_full_repaints_enter_storm_and_small_edits_leave_it() {
        let now = Instant::now();
        let mut p = Pacing::default();
        for i in 0..=20 {
            p.commit(now + Duration::from_millis(i * 50), 51, 100);
        }
        assert!(!p.storm);
        p.commit(now + Duration::from_millis(1050), 51, 100);
        assert!(p.storm);
        p.delivered = true;
        p.commit(now + Duration::from_secs(3), 100, 100);
        assert!(p.storm && !p.delivered);
        p.commit(now + Duration::from_secs(4), 50, 100);
        assert!(!p.storm);
        for i in 0..100 {
            p.commit(
                now + Duration::from_secs(5) + Duration::from_millis(i * 100),
                100,
                100,
            );
        }
        assert!(!p.storm);
    }
}
