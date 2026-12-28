// SPDX-License-Identifier: Apache-2.0
//! Cells that the viewer keeps and shows again (WINDOW_TILE 9 and 10).
use super::*;
use rdehost::delivery::SCREEN;
use rdproto::history::{self, KEEP, RECALL, SLOTS};
use std::collections::VecDeque;

pub(super) fn noise(x: u32, y: u32) -> u32 {
    (x.wrapping_mul(0x9E37_79B1) ^ y.wrapping_mul(0x85EB_CA77)).wrapping_mul(0xC2B2_AE3D) >> 7
}

/// Paints a page with words on some of its lines. The lines of every fourth
/// row of cells repeat one cell's pixels.
fn page(w: &mut Window, number: u32) {
    let width = usize::from(w.signature.width);
    for (i, pixel) in w.paint().chunks_exact_mut(2).enumerate() {
        let (x, y) = ((i % width) as u32, (i / width) as u32);
        let inside = x > 70 && y / 16 % 3 < 2;
        let x = if y / 32 % 4 == 3 { x % 64 } else { x };
        let ink = inside && noise(x / 2 + number * 5077, y / 2) % 3 == 0;
        pixel.copy_from_slice(&if ink { [0x18, 0x63] } else { [0xFF, 0xFF] });
    }
}

/// A host and a viewer with two lanes, whose packets arrive when a test says.
pub(super) struct Link {
    pub h: Harness,
    now: Instant,
    pub wire: [VecDeque<protocol::Packet>; 2],
    parsers: [protocol::Parser; 2],
    /// The number of the screen lane.
    number: u32,
    /// Each packet's encoding, 0 for others, and its cells and bytes.
    pub sent: Vec<(u8, usize, usize)>,
}

impl Link {
    pub fn new() -> Self {
        let mut h = Harness::new();
        h.canvas.lane_token = Some("test".into());
        // Scrolls copy pixels.
        h.canvas.draw = true;
        h.stream.draw = true;
        h.viewport = Rect::new(0, 0, 1024, 768);
        let now = Instant::now();
        h.flow = Flow::new(1_000_000, 4 << 20, now);
        h.flow.screen = true;
        Self { h, now, wire: Default::default(), parsers: Default::default(), number: 1, sent: Vec::new() }
    }

    pub fn open(&mut self, key: u64, w: u16, h: u16, number: u32) {
        self.h.add(key, key as i32 * 40, key as i32 * 30, w, h, [0; 4], false);
        page(self.h.windows.last_mut().unwrap(), number);
    }

    pub fn change(&mut self, index: usize, paint: impl Fn(&mut Window)) {
        let w = &mut self.h.windows[index];
        paint(w);
        self.h.stream.pixels_changed(w, w.bounds().offset(-w.x, -w.y), self.h.tick);
    }

    /// Presses a key that changes a few pixels.
    fn key(&mut self, x: usize, y: usize) {
        let w = &mut self.h.windows[0];
        let at = (y * usize::from(w.signature.width) + x) * 2;
        w.paint()[at..at + 8].iter_mut().for_each(|v| *v ^= 0x55);
        self.h.stream.pixels_changed(w, Rect::new(x as i32, y as i32, 4, 1), self.h.tick);
    }

    pub fn pass(&mut self) {
        let h = &mut self.h;
        // A commit now and then, so nothing counts as an animation.
        h.tick += 5;
        h.flow.tokens = 1e9;
        h.flow.background_tokens = 1e9;
        h.stream.media(&h.windows, h.viewport, (0, 0), h.tick, &mut h.flow, self.now).unwrap();
        for lane in [CONTROL, SCREEN] {
            let mut bytes = Vec::new();
            h.flow.flush(lane, &mut bytes, false).unwrap();
            let mut input = bytes.as_slice();
            while let Some(p) = self.parsers[lane].feed(&mut input).unwrap() {
                let tag = if p.kind == protocol::WINDOW_TILE { p.payload[16] } else { 0 };
                let cells = if tag >= KEEP { history::decode(&p.payload[17..], 0..4096).unwrap().len() } else { 0 };
                self.sent.push((tag, cells, 16 + p.payload.len()));
                self.wire[lane].push_back(p);
            }
        }
    }

    /// The next packets of a lane arrive. The host may never hear of it.
    pub fn arrive(&mut self, lane: usize, count: usize, heard: bool) {
        for _ in 0..count {
            let Some(p) = self.wire[lane].pop_front() else { return };
            let seq = p.seq;
            if lane == SCREEN {
                self.h.canvas.apply_lane(self.number, p).unwrap();
            } else {
                let media = p.seq > 0;
                self.h.canvas.apply(p).unwrap();
                if media && heard {
                    self.h.flow.applied(CONTROL, seq, self.now).unwrap();
                }
            }
            for (number, seq) in self.h.canvas.lane_acks() {
                if number == self.number && heard {
                    self.h.flow.applied(SCREEN, seq, self.now).unwrap();
                }
            }
        }
    }

    /// Lets everything arrive, and then time pass until nothing is due.
    pub fn settle(&mut self) {
        for _ in 0..8 {
            loop {
                for lane in [CONTROL, SCREEN] {
                    self.arrive(lane, usize::MAX, true);
                }
                let before = self.sent.len();
                self.pass();
                if self.sent.len() == before {
                    break;
                }
            }
            self.now += Duration::from_millis(150);
        }
    }

    /// The viewer has the pixels that the host thinks it has, and those are
    /// the window's wherever it shows.
    pub fn check(&self) {
        for w in &self.h.windows {
            let record = &self.h.stream.records[&w.key];
            let shown = &self.h.canvas.windows[&record.id];
            for (cell, base) in base(&self.h.stream, w) {
                let there = shown.cell(cell);
                assert!(there.as_ref() == Some(&base), "window {} cell {cell} of {:?}: {:?} is not {:?}", w.key,
                    (w.signature.width, w.signature.height), there.map(|t| t[..20].to_vec()), &base[..20]);
            }
            for &cell in &record.visible {
                assert!(record.base.current(w, cell), "window {} cell {cell}", w.key);
            }
        }
    }

    /// The screen lane dies. Some of its last packets made it.
    pub fn lose_screen(&mut self, some: usize) {
        self.arrive(SCREEN, some, false);
        self.wire[SCREEN].clear();
        let cells = self.h.flow.reset_screen(self.number, true);
        self.h.stream.screen_reset(&cells);
        self.number += 1;
        self.parsers[SCREEN] = Default::default();
    }

    pub fn bytes(&self, tags: &[u8]) -> usize {
        self.sent.iter().filter(|s| tags.contains(&s.0)).map(|s| s.2).sum()
    }
}

#[test]
fn a_page_or_a_window_that_was_there_before_comes_back_for_a_few_bytes() {
    let mut l = Link::new();
    l.open(1, 640, 384, 1);
    l.settle();
    let first = l.bytes(&[cells::TAG]);
    assert!(l.sent.iter().any(|s| s.0 == KEEP) && l.bytes(&[KEEP]) < 100, "{:?}", l.sent);
    l.change(0, |w| page(w, 2));
    l.settle();
    for number in [1, 2, 1] {
        l.sent.clear();
        l.change(0, |w| page(w, number));
        l.settle();
        l.check();
        // The blank margin counts as unknown, and costs next to nothing.
        assert!(l.sent.iter().any(|s| s.0 == RECALL));
        assert!(l.sent.iter().all(|s| s.0 != KEEP), "it is still there");
        let all: usize = l.sent.iter().map(|s| s.2).sum();
        assert!(all < 160 && all * 20 < first, "{all} of {first} bytes");
    }
    // A menu that closed long ago opens again.
    l.open(2, 200, 300, 7);
    l.settle();
    l.h.windows.pop();
    l.settle();
    l.sent.clear();
    l.open(3, 200, 300, 7);
    l.settle();
    l.check();
    assert!(l.sent.iter().map(|s| s.2).sum::<usize>() < 250, "{:?}", l.sent);
    // The user asks for true pixels.
    l.sent.clear();
    l.h.stream.refresh();
    l.settle();
    assert!(l.sent.iter().all(|s| s.0 != RECALL));
    l.check();
}

#[test]
fn only_cells_that_stay_are_kept_and_a_few_wait_for_more() {
    let mut l = Link::new();
    l.open(1, 640, 384, 0);
    for number in 1..30 {
        l.change(0, |w| page(w, number));
        l.pass();
        l.arrive(CONTROL, usize::MAX, true);
        l.arrive(SCREEN, usize::MAX, true);
        l.now += Duration::from_millis(50);
    }
    assert!(l.sent.iter().all(|s| s.0 < KEEP));
    l.settle();
    let kept: usize = l.sent.iter().map(|s| s.1).sum();
    assert!((80..=120).contains(&kept), "the last page: {kept}");
    // Typing changes a cell at a time.
    l.sent.clear();
    for x in 0..40 {
        l.key(80 + x * 13, 20);
        l.settle();
    }
    l.check();
    let kept: Vec<_> = l.sent.iter().filter(|s| s.0 == KEEP).map(|s| s.1).collect();
    assert!(kept.is_empty(), "eight cells changed: {kept:?}");
    // Nothing is due when nothing changes.
    assert!(l.h.stream.deadline().is_none());
}

#[test]
fn an_echo_neither_waits_for_a_packet_to_keep_nor_spoils_it() {
    let mut l = Link::new();
    l.open(1, 640, 384, 1);
    l.h.windows[0].focused = true;
    // The page has arrived when its cells go to the history.
    while !l.sent.iter().any(|s| s.0 == KEEP) {
        for lane in [CONTROL, SCREEN] {
            l.arrive(lane, usize::MAX, true);
        }
        l.now += Duration::from_millis(100);
        l.pass();
    }
    assert_eq!(l.wire[SCREEN].back().unwrap().payload[16], KEEP);
    l.key(100, 20);
    l.pass();
    assert_eq!(l.wire[CONTROL].len(), 1, "the echo goes at once, on the other lane");
    l.arrive(CONTROL, 1, true);
    l.settle();
    // The viewer kept the echo's pixels in place of the old ones.
    l.change(0, |w| page(w, 2));
    l.settle();
    l.change(0, |w| page(w, 1));
    l.settle();
    l.check();
}

#[test]
fn no_slot_is_filled_again_while_a_late_recall_may_read_it() {
    let mut l = Link::new();
    l.open(1, 1024, 768, 0);
    l.settle();
    let page_cells = l.sent.iter().find(|s| s.0 == KEEP).unwrap().1;
    // Other pages take slots until the next one needs those of page 0.
    let mut number = 0;
    let kept = |l: &Link| l.sent.iter().filter(|s| s.0 == KEEP).map(|s| s.1).sum::<usize>();
    while kept(&l) + page_cells / 2 < SLOTS {
        number += 1;
        l.change(0, |w| page(w, number));
        l.settle();
    }
    l.change(0, |w| page(w, number + 1));
    for _ in 0..4 {
        l.pass();
        l.arrive(CONTROL, usize::MAX, true);
        l.arrive(SCREEN, usize::MAX, true);
    }
    // A window shows page 0 again. Its SCENE is late, so the recall waits
    // while whatever follows on its lane goes ahead.
    l.sent.clear();
    l.open(2, 1024, 768, 0);
    l.pass();
    assert!(l.sent.iter().any(|s| s.0 == RECALL), "{:?}", l.sent);
    for _ in 0..8 {
        l.arrive(SCREEN, usize::MAX, true);
        l.now += Duration::from_millis(150);
        l.pass();
    }
    l.arrive(SCREEN, usize::MAX, true);
    l.arrive(CONTROL, usize::MAX, true);
    l.settle();
    l.check();
    assert!(l.sent.iter().any(|s| s.0 == KEEP), "it goes in the end");
}

#[test]
fn a_late_control_keep_cannot_overwrite_a_screen_slot_after_wraparound() {
    // Give every cell its own pattern so each page offers 1,024 new cells.
    fn numbered(w: &mut Window, page: usize) {
        let width = usize::from(w.signature.width);
        let count = w.tile_count();
        let mut pixels = w.paint();
        pixels.fill(0);
        for t in 0..count {
            let at = (t / (width / 64) * 32 * width + t % (width / 64) * 64) * 2;
            let number = page * 1024 + t + 1;
            for bit in 0..16 {
                if number & (1 << bit) != 0 {
                    pixels[at + bit * 2..][..2].fill(255);
                }
            }
        }
    }
    let mut l = Link::new();
    l.h.flow.screen = false;
    l.h.viewport = Rect::new(0, 0, 2400, 1080);
    l.h.add(1, 2100, 0, 256, 128, [0; 4], false);
    numbered(&mut l.h.windows[0], 0);
    l.h.add(2, 0, 0, 2048, 1024, [0; 4], false);
    let drain = |l: &mut Link, lane| {
        for _ in 0..100 {
            l.pass();
            l.arrive(lane, usize::MAX, true);
            if l.h.stream.records.values().all(|rec| rec.dirty.is_empty()) {
                return;
            }
        }
        panic!("the pixels never arrived");
    };
    drain(&mut l, CONTROL);
    l.now += Duration::from_millis(550);
    l.pass();
    assert_eq!(l.wire[CONTROL].len(), 1);
    assert_eq!(l.wire[CONTROL][0].payload[16], KEEP);
    // A screen lane joins while control still has the KEEP for slots 0..16.
    l.h.flow.screen = true;
    for page in 1..=9 {
        l.change(1, |w| numbered(w, page));
        drain(&mut l, SCREEN);
        l.now += Duration::from_millis(550);
        for _ in 0..100 {
            l.pass();
            if l.wire[SCREEN].is_empty() { break; }
            for p in &l.wire[SCREEN] {
                if p.kind == protocol::WINDOW_TILE && p.payload[16] == KEEP {
                    let pairs = history::decode(&p.payload[17..], 0..1024).unwrap();
                    assert!(pairs.iter().all(|&(_, slot)| slot >= 16), "reused a pending slot");
                }
            }
            l.arrive(SCREEN, usize::MAX, true);
        }
    }
    // A time-limited pass can leave less than one packet at the end.
    assert!((SLOTS - 15..=SLOTS).contains(&(l.h.stream.stats.kept_cells as usize)));
    l.change(1, |w| fill(w, [0; 4]));
    drain(&mut l, SCREEN);
    l.change(1, |w| numbered(w, 8));
    l.sent.clear();
    l.pass();
    assert!(l.sent.iter().any(|s| s.0 == RECALL));
    // The old KEEP arrives just before the screen RECALL.
    l.arrive(CONTROL, 1, true);
    l.settle();
    l.check();
    l.change(1, |w| numbered(w, 10));
    l.settle();
    l.check();
    assert!(l.h.stream.stats.kept_cells as usize > SLOTS, "the ACK frees the slots");
}

#[test]
fn lanes_scenes_and_pages_in_any_order_end_with_the_right_pixels() {
    let mut recalled = 0;
    let seeds = std::env::var("SEEDS").map_or(10, |n| n.parse().unwrap());
    for seed in 1..=seeds {
        let mut state = noise(seed, 1) | 1;
        let mut roll = |n: u32| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state % n
        };
        let mut l = Link::new();
        let mut next = 2;
        l.open(1, 640, 384, 0);
        for _ in 0..150 {
            let count = l.h.windows.len();
            let index = roll(count as u32) as usize;
            let number = roll(3);
            match roll(20) {
                0..4 => l.change(index, |w| page(w, number)),
                4..6 => {
                    let at = roll(200) as usize;
                    l.change(index, |w| {
                        let at = at * 2_000 % w.raster().pixels.len();
                        w.paint()[at..at + 6].fill(number as u8);
                    });
                }
                6 => l.change(index, |w| {
                    let stride = usize::from(w.signature.width) * 2;
                    w.paint().rotate_left(stride * 48);
                }),
                7 if count < 4 => {
                    l.open(next, 256, 416, number);
                    next += 1;
                }
                8 if count > 1 => _ = l.h.windows.remove(index),
                9 if count > 1 => {
                    // Another size, as if the old window made place for it.
                    let old = l.h.windows.remove(index);
                    let width = if old.signature.width == 320 { 384 } else { 320 };
                    l.open(old.key, width, 320, number);
                }
                10 => l.h.windows.iter_mut().enumerate().for_each(|(i, w)| w.focused = i == index),
                11 => l.lose_screen(roll(4) as usize),
                12..15 => l.now += Duration::from_millis(roll(1200).into()),
                _ => {
                    let lane = roll(2) as usize;
                    let some = roll(9) as usize;
                    l.arrive(lane, some, true);
                }
            }
            if roll(3) > 0 {
                l.pass();
            }
        }
        l.settle();
        l.settle();
        l.check();
        recalled += l.sent.iter().filter(|s| s.0 == RECALL).map(|s| s.1).sum::<usize>();
    }
    assert!(recalled > seeds as usize * 10, "only {recalled} cells came back");
}
