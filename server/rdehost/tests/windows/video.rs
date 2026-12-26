// SPDX-License-Identifier: Apache-2.0
use super::{model, protocol, Flow, Paint, Rect, Window, WindowStream, CONTROL};
use rdehost::delivery::SCREEN;
use rdproto::{
    tile::PixelFormat,
    video::{self, Fragment},
};
use serde_json::json;
use std::time::{Duration, Instant};

struct Replay {
    time: Instant,
    ms: u64,
    windows: Vec<Window>,
    flow: Flow,
    stream: WindowStream,
    model: model::Model,
    reader: model::video::Reader,
    frames: Vec<Vec<u8>>,
    partial: Vec<u8>,
    ends: usize,
    fragments: usize,
    region: Option<video::Region>,
    hold_control: bool,
}

impl Replay {
    fn new(enabled: bool, screen: bool) -> Self {
        let time = Instant::now();
        let mut model = model::Model::default();
        model.vp8 = enabled;
        let mut ext = vec!["profile-v1", "draw-v1"];
        if enabled {
            ext.push(video::EXTENSION);
        }
        if screen {
            ext.push("lanes-v1");
        }
        model.apply(protocol::Packet {kind:protocol::WELCOME,seq:0,payload:json!({
            "generation":1,"width":640,"height":480,"render_mode":"windows-v1",
            "profile":"medium","max_bps":1250000,"pixel_format":"RGB565","window_tile":[64,32],
            "lane_token":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","window_cache_bytes":protocol::CACHE_BYTES,
            "extensions":ext
        }).to_string().into_bytes()}).unwrap();
        let mut stream = WindowStream::new(protocol::CACHE_BYTES);
        stream.pixel_format = PixelFormat::Rgb565;
        stream.draw = true;
        if enabled {
            stream.enable_video();
        }
        let mut flow = Flow::new(1_250_000, 8192, time);
        flow.screen = screen;
        let mut w = Window::new(1, 384, 192, false);
        w.focused = true;
        Self {
            time,
            ms: 0,
            windows: vec![w],
            flow,
            stream,
            model,
            reader: Default::default(),
            frames: vec![],
            partial: vec![],
            ends: 0,
            fragments: 0,
            region: None,
            hold_control: false,
        }
    }

    fn damage(&mut self) {
        self.stream
            .pixels_changed(&self.windows[0], Rect::new(0, 0, 384, 192), self.ms / 200);
    }

    // Report full damage including a motionless 64-pixel sidebar.
    fn repaint(&mut self, mut seed: u32) {
        for line in self.windows[0].paint().chunks_exact_mut(384 * 2) {
            for p in line[64 * 2..].chunks_exact_mut(2) {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                p.copy_from_slice(&((seed >> 16) as u16).to_le_bytes());
            }
        }
        self.damage();
    }

    fn step(&mut self, ms: u64) {
        self.time += Duration::from_millis(ms);
        self.ms += ms;
        self.flow.refill(self.time);
        self.stream
            .media(
                &self.windows,
                Rect::new(0, 0, 640, 480),
                (0, 0),
                self.ms / 200,
                &mut self.flow,
                self.time,
            )
            .unwrap();
        if self.flow.screen {
            assert!(self.flow.lanes[SCREEN].flight <= self.flow.credit);
            assert!(self.flow.lanes[CONTROL].flight <= 32 * 1024);
        } else {
            assert!(self.flow.flight() <= self.flow.credit);
        }
        for lane in [CONTROL, SCREEN] {
            let mut buf = Vec::new();
            self.flow.flush(lane, &mut buf, false).unwrap();
            let mut input = &buf[..];
            let mut parser = protocol::Parser::default();
            while !input.is_empty() {
                let p = parser.feed(&mut input).unwrap().unwrap();
                let seq = p.seq;
                if model::video::Reader::handles(p.kind) {
                    if p.kind == video::END {
                        self.ends += 1;
                        self.partial.clear();
                    } else {
                        let f = Fragment::parse(&p.payload).unwrap();
                        assert_eq!(f.offset, self.partial.len());
                        self.partial.extend_from_slice(f.bytes);
                        self.fragments += 1;
                        self.region = Some(f.region);
                        if self.partial.len() == f.total {
                            self.frames.push(std::mem::take(&mut self.partial));
                        }
                    }
                    if let Some(done) = self.reader.push(&mut self.model, lane as u32, p).unwrap() {
                        if lane == SCREEN {
                            assert!(self.model.lane_acks().is_empty());
                        }
                        let decoded = self.reader.decode();
                        done.finish(&mut self.model, decoded).unwrap();
                    }
                } else if lane == CONTROL {
                    if let model::Applied::LaneClosed(id) = self.model.apply(p).unwrap() {
                        self.model.video_lane_closed(id);
                        self.partial.clear();
                    }
                } else {
                    self.model.apply_lane(lane as u32, p).unwrap();
                }
                if lane == SCREEN {
                    assert_eq!(self.model.lane_acks(), [(1, seq)]);
                }
                if seq != 0 && !(self.hold_control && lane == CONTROL) {
                    self.flow.applied(lane, seq, self.time).unwrap();
                }
            }
        }
        // Wait only for a submitted encode. The simulated link and clock
        // advance in step(), independently of machine speed.
        let start = Instant::now();
        while self.stream.video_fd().is_some() {
            self.stream.poll_video(self.time);
            assert!(start.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn play(&mut self) {
        self.step(1);
        for seed in 1..=24 {
            self.repaint(seed);
            self.step(80);
            if self.frames.len() >= 3 {
                break;
            }
        }
        assert!(self.frames.len() >= 3, "{}", self.stream.summary());
    }

    fn repair(&mut self) {
        for _ in 0..120 {
            self.step(30);
            if self.stream.video_interval(1).is_none() && self.stream.records[&1].dirty.is_empty() {
                break;
            }
        }
        assert_eq!(self.stream.video_interval(1), None);
        assert_eq!(
            self.model.windows[&1].raw.as_slice(),
            self.windows[0].raster().pixels.as_slice()
        );
        assert_eq!(
            self.stream.records[&1].base.len(),
            self.windows[0].tile_count()
        );
        let original = &self.windows[0];
        self.model
            .snapshot(|f| {
                for y in 0..192 {
                    let mut exact = vec![0; 384 * 4];
                    rdproto::tile::expand_into(
                        &original.raster().pixels[y * 768..][..768],
                        false,
                        PixelFormat::Rgb565,
                        &mut exact,
                    );
                    assert!(
                        f.bgra[y * f.stride..][..384 * 4] == exact,
                        "preview remained in row {y}"
                    );
                }
            })
            .unwrap();
    }
}

#[test]
fn video_handoff_keeps_the_preview_and_waits_for_the_control_ack() {
    let mut h = Replay::new(true, true);
    // The client negotiated lanes, but the second SSH login is still pending.
    h.flow.screen = false;
    h.play();
    let first = h.region.unwrap();
    let before = h.model.snapshot(|f| f.bgra.to_vec()).unwrap();
    let old_fragments = h.fragments;
    h.hold_control = true;
    h.flow.screen = true;
    for seed in 30..33 {
        h.repaint(seed);
        h.step(120);
        assert_eq!(h.ends, 1);
        assert_eq!(h.fragments, old_fragments);
        assert_eq!(h.flow.lanes[SCREEN].sequence, 0);
        assert_eq!(h.stream.summary()["vp8_repair_cells"], 0);
        assert!(h.model.snapshot(|f| f.bgra == before).unwrap());
    }
    h.hold_control = false;
    h.flow
        .applied(CONTROL, h.flow.lanes[CONTROL].sent_sequence, h.time)
        .unwrap();
    let last = h.frames.len();
    for _ in 0..20 {
        h.step(40);
        if h.frames.len() > last {
            break;
        }
    }
    assert_eq!(h.frames[last][0] & 1, 0);
    let next = h.region.unwrap();
    assert!(next.stream.generation > first.stream.generation);
    assert_eq!(
        next,
        video::Region {
            stream: next.stream,
            ..first
        }
    );
    assert_eq!(h.stream.records[&1].lane, SCREEN);
    h.repair();
}

#[test]
fn a_video_fragment_leaves_credit_for_a_foreground_key_echo() {
    let mut h = Replay::new(true, true);
    h.play();
    assert_eq!(
        h.stream.foreground_interval(&h.flow, h.time),
        Duration::from_millis(16)
    );
    let mut sent = false;
    for _ in 0..12 {
        h.flow.prioritize_input(h.time);
        assert_eq!(
            h.stream.foreground_interval(&h.flow, h.time),
            Duration::from_millis(4)
        );
        let previous = h.fragments;
        let bytes = h.stream.stats.video_bytes;
        h.repaint(202);
        h.step(60);
        let count = h.stream.stats.video_bytes - bytes;
        if h.fragments > previous {
            assert!(count as usize <= h.flow.credit - 1024);
            sent = true;
            break;
        }
    }
    assert!(sent);
    h.repair();
    assert_eq!(
        h.stream.foreground_interval(&h.flow, h.time),
        Duration::from_millis(16)
    );
}

#[test]
fn sustained_pressure_changes_only_the_coded_size_and_starts_a_keyframe() {
    let mut h = Replay::new(true, true);
    h.play();
    let first = h.region.unwrap();
    h.flow.budget(8_000);
    let mut resized = false;
    for seed in 50..250 {
        h.repaint(seed);
        h.step(80);
        let region = h.region.unwrap();
        if region.stream.generation != first.stream.generation && h.partial.is_empty() {
            assert_eq!(region.coded, (160, 96));
            assert_eq!(
                (region.x, region.y, region.width, region.height),
                (64, 0, 320, 192)
            );
            assert_eq!(h.ends, 1);
            assert_eq!(h.frames.last().unwrap()[0] & 1, 0);
            resized = true;
            break;
        }
    }
    assert!(resized, "{}", h.stream.summary());
    h.flow.budget(1_250_000);
    h.repair();
}

#[test]
fn video_exceeds_credit_and_then_repairs_the_frozen_overlay() {
    for screen in [false, true] {
        let mut h = Replay::new(true, screen);
        h.play();
        let r = h.region.unwrap();
        assert_eq!(
            (r.x, r.y, r.width, r.height, r.coded),
            (64, 0, 320, 192, (320, 192))
        );
        assert!(h.frames[0].len() > h.flow.credit, "{}", h.frames[0].len());
        assert!(h.fragments > h.frames.len());
        assert_eq!(h.frames[0][0] & 1, 0);
        assert_eq!(h.frames[1][0] & 1, 1);
        assert!(!h.stream.records[&1].base.has(1));
        let canonical = h.model.windows[&1].raw.clone();
        h.model
            .frame(|f| {
                assert_eq!(&f.bgra[..4], &[0, 0, 0, 255]);
                assert!(f.bgra[64 * 4..384 * 4].iter().any(|&b| b != 0 && b != 255));
            })
            .unwrap();
        assert_eq!(canonical, h.model.windows[&1].raw);
        h.repair();
        assert_eq!(h.ends, 1);
    }
}

#[test]
fn video_reset_repairs_acknowledged_cells_and_discards_partial_frames() {
    let mut h = Replay::new(true, true);
    h.step(1);
    for seed in 1..24 {
        if !h.frames.is_empty() && !h.partial.is_empty() {
            break;
        }
        h.repaint(seed);
        h.step(90);
    }
    assert!(!h.frames.is_empty() && !h.partial.is_empty());
    let lost = h.flow.reset_screen(1, false);
    h.stream.screen_reset(&lost);
    h.repair();
    assert_eq!(h.ends, 0);
    assert!(h.partial.is_empty());
}

#[test]
fn video_refresh_forces_replacements_even_if_the_source_returns_to_black() {
    let mut h = Replay::new(true, false);
    h.play();
    h.windows[0].paint().fill(0);
    h.stream.refresh();
    h.repair();
    assert_eq!(h.ends, 1);
}

#[test]
fn video_off_or_unchanged_content_never_invokes_the_encoder() {
    for enabled in [false, true] {
        let mut h = Replay::new(enabled, false);
        h.step(1);
        for i in 1..18 {
            h.repaint(if enabled { 1 } else { i });
            h.step(100);
            assert_eq!(h.stream.video_interval(1), None);
        }
        assert_eq!(h.fragments, 0);
        assert_eq!(h.stream.stats.video_encode_us, 0);
    }
}

// Advance through idle media passes as a real event loop would. A
// simulator that jumps straight to the next picture hides idle timeouts.
fn slow_repaint(h: &mut Replay, seed: u32, gap_ms: u64) {
    h.repaint(seed);
    let end = h.ms + gap_ms;
    while h.ms < end {
        h.step(30.min(end - h.ms));
    }
}

#[test]
fn enlarging_a_playing_video_replaces_the_small_stream() {
    let mut h = Replay::new(true, true);
    h.step(1);
    for seed in 1..=16 {
        h.repaint(seed);
        // Only a small preview moves, even though the app reports full damage.
        for line in h.windows[0].paint().chunks_exact_mut(384 * 2) {
            line[192 * 2..].fill(0);
        }
        h.step(80);
    }
    let preview = h.region.unwrap();
    assert_eq!((preview.x, preview.width), (64, 128));
    assert_eq!(h.ends, 0);
    // The surrounding pixels start changing without a new window epoch.
    for seed in 17..=44 {
        h.repaint(seed);
        h.step(80);
    }
    let large = h.region.unwrap();
    assert_eq!((large.x, large.width, large.height), (64, 320, 192));
    assert_eq!(h.ends, 1);
    assert!(large.stream.generation > preview.stream.generation);
    let tiles = h.stream.stats.window_tiles;
    for seed in 45..=50 {
        h.repaint(seed);
        h.step(80);
    }
    assert_eq!(h.stream.stats.window_tiles, tiles);
    h.repair();
}

#[test]
fn costly_slow_animation_streams_continuously_and_repairs_on_pause() {
    for interval in [300, 900, 2500] {
        let mut h = Replay::new(true, true);
        h.flow.budget(150_000);
        h.step(1);
        for seed in 1..=7 {
            slow_repaint(&mut h, seed, interval);
        }
        assert!(h.frames.len() >= 3, "{interval} ms: {}", h.stream.summary());
        assert_eq!(h.ends, 0, "{interval} ms");
        assert_eq!(h.stream.stats.video_keyframes, 1);
        assert_eq!(h.region.unwrap().x, 64);
        for _ in 0..200 {
            if h.ends > 0 {
                break;
            }
            h.step(30);
        }
        h.repair();
        assert_eq!(h.ends, 1);
    }
}

#[test]
fn a_video_that_paused_comes_back_on_a_slow_link() {
    let mut h = Replay::new(true, true);
    h.flow = Flow::new(64_000, 8192, h.time);
    h.flow.screen = true;
    // The user types in another window.
    h.windows[0].focused = false;
    let mut seed = 0;
    // The compositor lets a busy app draw ten times a second at most, and
    // without video only once the viewer has all of the last frame.
    let mut play = |h: &mut Replay, seconds: u64| for _ in 0..seconds * 10 {
        let rec = &h.stream.records[&1];
        let delivered = rec.dirty.is_disjoint(&rec.visible) && WindowStream::written(rec, &h.flow);
        if delivered || h.stream.video_interval(1).is_some() || h.stream.probe_motion(rec, h.time) {
            seed += 1;
            h.repaint(seed);
        }
        h.step(100);
    };
    h.step(1);
    play(&mut h, 5);
    for (pause, name) in [(5, "while its last picture is repaired"), (600, "long after")] {
        assert!(h.stream.video_interval(1).is_some(), "it plays");
        for _ in 0..pause {
            h.step(100);
        }
        assert_eq!(h.stream.video_interval(1), None);
        play(&mut h, 12);
        assert!(h.stream.video_interval(1).is_some(), "it plays again {name}");
    }
    h.windows[0].focused = true;
    h.repair();
}

#[test]
fn slow_static_or_affordable_content_stays_exact() {
    for (rate, changing, gap) in [
        (1_250_000, true, 2400),
        (150_000, false, 2400),
        (150_000, true, 6000),
    ] {
        let mut h = Replay::new(true, true);
        h.flow.budget(rate);
        h.step(1);
        for seed in 1..=6 {
            slow_repaint(&mut h, if changing { seed } else { 1 }, gap);
        }
        assert_eq!(h.fragments, 0);
        h.repair();
    }
}

#[test]
fn repeated_text_on_a_uniform_background_stays_lossless() {
    let mut h = Replay::new(true, true);
    h.step(1);
    for seed in 1..=15 {
        h.repaint(seed);
        for (i, pixel) in h.windows[0].paint()
            .chunks_exact_mut(2)
            .enumerate()
        {
            // Irregular multicolour marks occupy a quarter of the page.
            if (i % 384 + i / 384 * 7) % 13 >= 3 {
                pixel.fill(255);
            }
        }
        h.step(100);
    }
    assert!(h.frames.is_empty());
    h.repair();
}

#[test]
fn video_sparse_typing_stops_the_stream_and_repairs_it() {
    let mut h = Replay::new(true, false);
    h.play();
    for _ in 0..5 {
        h.step(40);
    }
    assert_eq!(h.ends, 0);
    h.windows[0].paint()[128..136].fill(7);
    h.damage();
    h.step(60);
    h.step(40);
    assert_eq!(h.ends, 1);
    h.repair();
}

#[test]
fn damage_order_and_window_motion_do_not_repack_the_prediction_grid() {
    let mut h = Replay::new(true, true);
    h.play();
    let first = h.region.unwrap();
    let played = h.frames.len();
    for i in 0..24 {
        let w = &mut h.windows[0];
        w.x = 5 * i;
        w.y = 2 * i;
        // Alternate repaint order and the two moving columns. Leave an
        // unchanged strip between them, and move the window each time.
        for x in if i % 2 == 0 { [64, 256] } else { [256, 64] } {
            for line in w.paint().chunks_exact_mut(384 * 2) {
                line[x * 2..(x + 64) * 2].fill((i as usize + x / 64) as u8);
            }
            h.stream
                .pixels_changed(w, Rect::new(x as i32, 0, 64, 192), h.ms / 200);
        }
        h.step(60);
        assert_eq!(h.region, Some(first));
        assert_eq!(h.ends, 0);
    }
    assert!(h.frames.len() > played + 8);
    assert_eq!(h.stream.stats.video_keyframes, 1);
    h.windows[0].x = 0;
    h.windows[0].y = 0;
    h.repair();
}

#[test]
fn video_moves_with_the_window_and_stays_under_other_windows() {
    let mut h = Replay::new(true, true);
    h.play();
    // Drain the coalesced source so both positions show the same picture.
    for _ in 0..5 {
        h.step(40);
    }
    assert!(h.partial.is_empty());
    let before = h
        .model
        .snapshot(|f| f.bgra[64 * 4..80 * 4].to_vec())
        .unwrap();
    h.windows[0].x = 20;
    h.windows[0].y = 10;
    let mut top = Window::new(2, 32, 24, false);
    top.x = 84;
    top.y = 10;
    top.put(0xf800u16.to_le_bytes().repeat(32 * 24));
    h.windows.push(top);
    h.step(20);
    h.model
        .snapshot(|f| {
            let start = 10 * f.stride + 84 * 4;
            assert_eq!(&f.bgra[start..start + 64], [0u8, 0, 255, 255].repeat(16));
        })
        .unwrap();
    h.windows.pop();
    h.step(20);
    h.model
        .snapshot(|f| {
            let start = 10 * f.stride + 84 * 4;
            assert_eq!(&f.bgra[start..start + 64], before);
        })
        .unwrap();
    h.windows[0].x = 0;
    h.windows[0].y = 0;
    h.repair();
}

#[test]
fn a_video_goes_on_under_a_window_that_hides_a_part_of_it() {
    let mut h = Replay::new(true, true);
    let place = |region: video::Region| (region.x, region.y, region.width, region.height);
    let play = |h: &mut Replay, seeds: std::ops::Range<u32>| for seed in seeds {
        h.repaint(seed);
        h.step(80);
    };
    // It leaves an L of the moving part.
    h.windows.push(Window::new(2, 192, 128, false));
    h.play();
    assert_eq!(place(h.region.unwrap()), (64, 0, 320, 192));
    // The other window comes once the first pictures are there.
    play(&mut h, 25..30);
    let bytes = h.stream.stats.window_tile_bytes;
    play(&mut h, 30..40);
    for x in [100, 200, 30] {
        h.windows[1].x = x;
        play(&mut h, 40..44);
    }
    // Only the still column comes, when it shows for the first time.
    assert!(h.stream.stats.window_tile_bytes < bytes + 100, "exact cells beside the video would take the link");
    assert_eq!(h.ends, 0);
    // Below this one only two rows show, and a video of the rest is a waste.
    h.windows[1] = Window::new(3, 384, 128, false);
    play(&mut h, 50..66);
    assert_eq!(h.ends, 1);
    assert_eq!(place(h.region.unwrap()), (64, 128, 320, 64));
    // Then all of it shows again.
    h.windows.pop();
    play(&mut h, 70..86);
    assert_eq!(place(h.region.unwrap()), (64, 0, 320, 192));
    // Now only what another window hides goes on, and the rest gets sharp.
    let mut top = Window::new(4, 128, 192, false);
    top.x = 64;
    h.windows.push(top);
    let ends = h.ends;
    for seed in 90..130 {
        h.windows[0].paint().chunks_exact_mut(384 * 2).for_each(|line| line[64 * 2..192 * 2].fill(seed));
        h.damage();
        h.step(80);
    }
    assert_eq!((h.ends, h.stream.video_interval(1)), (ends + 1, None));
    let rec = &h.stream.records[&1];
    assert!(rec.dirty.is_disjoint(&rec.visible));
    h.windows.pop();
    h.repair();
}

#[test]
fn video_hidden_repair_waits_for_visibility() {
    let mut h = Replay::new(true, false);
    h.play();
    let mut top = Window::new(2, 64, 32, false);
    top.x = 64;
    h.windows.push(top);
    for _ in 0..80 {
        h.step(40);
    }
    assert_eq!(h.ends, 1);
    assert_eq!(h.stream.summary()["vp8_repair_cells"], 1);
    assert!(!h.stream.records[&1].base.has(1));
    h.windows.pop();
    h.repair();
    assert_eq!(h.stream.summary()["vp8_repair_cells"], 0);
}

#[test]
fn video_rejects_alpha_without_opaque_coverage_and_unread_source_cells() {
    let mut h = Replay::new(true, false);
    h.windows[0].signature.alpha = true;
    h.step(1);
    for seed in 1..16 {
        h.repaint(seed);
        h.step(80);
    }
    assert_eq!(h.fragments, 0);
    h.windows[0].signature.alpha = false;
    h.windows[0].source_dirty.extend(0..18);
    for seed in 16..32 {
        h.repaint(seed);
        h.step(80);
    }
    assert_eq!(h.fragments, 0);
    h.windows[0].source_dirty.clear();
    h.play();
    h.repair();
}
