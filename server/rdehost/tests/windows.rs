// SPDX-License-Identifier: Apache-2.0
use rdehost::{
    delivery::{Flow, WindowStream, CONTROL},
    window::{Change, Raster, Rect, Window},
};
use rdproto::{
    cells,
    scene::{self, Entry},
    tile, wire as protocol,
};
use serde_json::json;
use rdproto::{color, tile::PixelFormat};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::{Duration, Instant},
};

// Replay with the actual client model, including its transactional validation.
#[path = "../../../clients/desktop/core/src/clipboard.rs"]
mod clipboard;
#[path = "../../../clients/desktop/core/src/model.rs"]
mod model;
#[path = "../../../clients/desktop/core/src/cursor.rs"]
mod cursor;
#[path = "windows/history.rs"]
mod history;
#[path = "windows/taught.rs"]
mod taught;
#[path = "windows/video.rs"]
mod video;
mod tests {
    pub fn golden() -> super::model::Model {
        let mut model = super::model::Model::default();
        let mut parser = rdproto::wire::Parser::default();
        let mut bytes =
            include_bytes!("../../../clients/apple/Tests/RDCoreTests/Fixtures/golden.rdh")
                .as_slice();
        while !bytes.is_empty() {
            if let Some(packet) = parser.feed(&mut bytes).unwrap() {
                model.apply(packet).unwrap();
            }
        }
        model
    }
}

trait Paint {
    /// Its pixels, to change them.
    fn paint(&mut self) -> Change<'_>;
    /// Others in their place.
    fn put(&mut self, pixels: Vec<u8>);
}

impl Paint for Window {
    fn paint(&mut self) -> Change<'_> {
        let whole = self.bounds().offset(-self.x, -self.y);
        self.change(&[whole])
    }

    fn put(&mut self, pixels: Vec<u8>) {
        let alpha = self.signature.alpha;
        let stride = usize::from(self.signature.width) * (2 + usize::from(alpha));
        self.show(Raster { pixels: Arc::new(pixels), stride, alpha, ..Raster::default() });
    }
}

/// What the host thinks the viewer has of a window's cells.
fn base(stream: &WindowStream, w: &Window) -> BTreeMap<usize, Vec<u8>> {
    let Some(record) = stream.records.get(&w.key) else { return BTreeMap::new() };
    let shown = record.base.read();
    shown.known().map(|cell| (cell, shown.pixels(w, cell).unwrap().joined().into_owned())).collect()
}

fn rgb565(q: u8) -> [u8; 2] {
    let [r, g, b] = color::expand332(q);
    color::rgb(r, g, b).to_le_bytes()
}

/// Whether a packet has many cells in it.
fn joint(p: &protocol::Packet) -> bool {
    p.kind == protocol::WINDOW_TILE && p.payload[16] == cells::TAG
}

/// The states that a viewer holds.
type Slots = [Option<cells::State>; cells::SLOTS];

/// The cells a packet writes, given those the viewer has and what packets
/// have taught it.
fn cells_of(p: &protocol::Packet, w: &Window, format: PixelFormat, base: &BTreeMap<usize, Vec<u8>>, slots: &mut Slots) -> Vec<usize> {
    assert_eq!(p.kind, protocol::WINDOW_TILE);
    let field = |i| usize::from(protocol::u16_at(&p.payload, i));
    let (x, y, height) = (field(8), field(10), field(14));
    if !joint(p) {
        return vec![y / 32 * usize::from(w.signature.width).div_ceil(64) + x / 64];
    }
    assert_eq!((x, field(12)), (0, w.signature.width.into()));
    let shape = cells::Shape { width: w.signature.width.into(), height: w.signature.height.into(), format, alpha: w.signature.alpha };
    let step = format.bytes_per_pixel(shape.alpha);
    let view = |t: usize| base.get(&t).map(|bytes| cells::View { bytes, stride: shape.kind(t).0 * step });
    let cells = cells::decode(&p.payload[17..], shape, y / 32..(y + height).div_ceil(32), slots, view).unwrap();
    cells.into_iter().map(|(t, _)| t).collect()
}

fn low_pixels(window: &Window) -> Vec<u8> {
    let Raster { pixels, alpha, .. } = window.raster();
    pixels.chunks_exact(2 + usize::from(*alpha)).flat_map(|p| {
        let mut q = vec![color::rgb332(u16::from_le_bytes([p[0], p[1]]))];
        if *alpha { q.push(p[2]); }
        q
    }).collect()
}

fn fill(window: &mut Window, color: [u8; 4]) {
    let mut pixel = rgb565((color[2] & 0xe0) | ((color[1] >> 3) & 0x1c) | (color[0] >> 6)).to_vec();
    if window.signature.alpha {
        pixel.push(color[3]);
    }
    window.put(pixel.repeat(usize::from(window.signature.width) * usize::from(window.signature.height)));
}

#[test]
fn shell_restore_keeps_the_id_and_waits_for_scene_applied_on_both_lanes() {
    use rdehost::delivery::SCREEN;
    for focused in [false, true] {
        let now = Instant::now();
        let mut flow = Flow::new(10_000_000, 4 << 20, now);
        flow.screen = true;
        let mut stream = WindowStream::new(protocol::CACHE_BYTES);
        let mut window = Window::new(75, 64, 32, false);
        window.focused = focused;
        fill(&mut window, [0, 0, 224, 255]);
        let pass = |flow: &mut Flow, stream: &mut WindowStream, window: &Window| {
            flow.tokens = 1e9;
            stream.media(std::slice::from_ref(window), Rect::new(0,0,320,240), (0,0), 0, flow, now).unwrap();
            let mut frames = [vec![],vec![]];
            for lane in [CONTROL,SCREEN] {
                flow.flush(lane, &mut frames[lane], false).unwrap();
            }
            frames
        };
        pass(&mut flow,&mut stream,&window);
        let id = stream.records[&window.key].id;
        let epoch = stream.records[&window.key].epoch;
        for lane in [CONTROL,SCREEN] { flow.applied(lane,flow.lanes[lane].sequence,now).unwrap(); }
        window.minimized = true;
        pass(&mut flow,&mut stream,&window);
        assert!(stream.records.is_empty(), "minimizing releases pixel bases");
        flow.applied(CONTROL,flow.lanes[CONTROL].sequence,now).unwrap();
        window.minimized = false;
        let frames = pass(&mut flow,&mut stream,&window);
        assert_eq!(stream.records[&window.key].id, id);
        assert_eq!(stream.records[&window.key].epoch,epoch+1);
        assert!(frames[SCREEN].is_empty());
        let mut parser = protocol::Parser::default();
        let mut bytes = frames[CONTROL].as_slice();
        assert_eq!(parser.feed(&mut bytes).unwrap().unwrap().kind,protocol::SCENE);
        assert!(bytes.is_empty(), "no control pixels before the restore ACK");
        assert!(pass(&mut flow,&mut stream,&window).iter().all(Vec::is_empty));
        flow.applied(CONTROL,flow.lanes[CONTROL].sequence,now).unwrap();
        let frames = pass(&mut flow,&mut stream,&window);
        let lane = if focused {CONTROL} else {SCREEN};
        let mut bytes = frames[lane].as_slice();
        let packet = protocol::Parser::default().feed(&mut bytes).unwrap().unwrap();
        assert_eq!(packet.kind,protocol::WINDOW_TILE);
        assert_eq!(packet.payload[16]&2,0,"restored pixels must replace the discarded base");
    }
}

struct Harness {
    windows: Vec<Window>,
    viewport: Rect,
    stream: WindowStream,
    flow: Flow,
    canvas: model::Model,
    tick: u64,
    trace: Vec<protocol::Packet>,
}

impl Harness {
    fn new() -> Self {
        let mut canvas = model::Model::default();
        canvas.apply(protocol::Packet { kind: protocol::WELCOME, seq: 0,
            payload: serde_json::to_vec(&json!({"generation":1,"width":320,"height":240,"render_mode":"windows-v1",
                "pixel_format":"RGB332","window_tile":[64,32],"window_cache_bytes":protocol::CACHE_BYTES})).unwrap() }).unwrap();
        Self {
            windows: vec![],
            viewport: Rect::new(0, 0, 320, 240),
            stream: WindowStream::new(protocol::CACHE_BYTES),
            flow: Flow::new(128000, 32768, Instant::now()),
            canvas,
            tick: 0,
            trace: vec![],
        }
    }
    fn add(&mut self, key: u64, x: i32, y: i32, w: u16, h: u16, color: [u8; 4], alpha: bool) {
        let mut window = Window::new(key, w, h, alpha);
        window.x = x;
        window.y = y;
        fill(&mut window, color);
        self.windows.push(window);
    }
    fn red(&mut self, key: u64) {
        self.add(key, 0, 0, 128, 64, [0, 0, 224, 255], false);
    }
    fn advance(&mut self, n: usize) {
        for _ in 0..n {
            self.tick += 1;
            self.flow.tokens = 8192.0;
            self.flow.background_tokens = 4096.0;
            self.stream
                .media(
                    &self.windows,
                    self.viewport,
                    (0, 0),
                    self.tick,
                    &mut self.flow,
                    Instant::now(),
                )
                .unwrap();
            let mut bytes = vec![];
            self.flow.flush(CONTROL, &mut bytes, false).unwrap();
            let mut input = bytes.as_slice();
            let mut parser = protocol::Parser::default();
            while !input.is_empty() {
                let p = parser.feed(&mut input).unwrap().unwrap();
                self.canvas
                    .apply(protocol::Packet {
                        kind: p.kind,
                        seq: p.seq,
                        payload: p.payload.clone(),
                    })
                    .unwrap();
                self.trace.push(p);
            }
            self.flow
                .applied(CONTROL, self.flow.lanes[CONTROL].sequence, Instant::now())
                .unwrap();
        }
    }
    fn change(&mut self, key: u64, color: [u8; 4]) {
        let window = self.windows.iter_mut().find(|w| w.key == key).unwrap();
        fill(window, color);
        self.stream.pixels_changed(
            window,
            Rect::new(
                0,
                0,
                window.signature.width.into(),
                window.signature.height.into(),
            ),
            self.tick,
        );
    }
    fn pixel(&mut self, x: usize, y: usize) -> [u8; 4] {
        self.canvas
            .frame(|f| {
                f.bgra[(y * f.width as usize + x) * 4..][..4]
                    .try_into()
                    .unwrap()
            })
            .unwrap()
    }
}

#[test]
fn the_first_packet_begins_at_the_pointer() {
    let mut h = Harness::new();
    h.add(1, -32, 25, 1408, 704, [0, 0, 224, 255], false);
    h.windows[0].focused = true;
    h.viewport = Rect::new(0, 0, 1440, 900);
    h.stream.media(&h.windows, h.viewport, (1280, 660), 0, &mut h.flow, Instant::now()).unwrap();
    let mut bytes = Vec::new();
    h.flow.flush(CONTROL, &mut bytes, false).unwrap();
    let mut input = bytes.as_slice();
    let mut parser = protocol::Parser::default();
    assert_eq!(parser.feed(&mut input).unwrap().unwrap().kind, protocol::SCENE);
    let first = parser.feed(&mut input).unwrap().unwrap();
    assert!(joint(&first));
    let sent = cells_of(&first, &h.windows[0], PixelFormat::Rgb332, &Default::default(), &mut Slots::default());
    assert!(sent.len() > 16);
    let rect = h.windows[0].tile_rect(sent[0]).offset(-32, 25);
    assert!(rect.contains(Rect::new(1280, 660, 1, 1)), "{rect:?}");
}

#[test]
fn a_photo_under_the_pointer_goes_before_the_rest() {
    let mut h = Harness::new();
    h.add(1, 0, 0, 1280, 768, [0, 0, 0, 255], false);
    h.viewport = h.windows[0].bounds();
    h.stream.pixel_format = PixelFormat::Rgb565;
    let w = &mut h.windows[0];
    w.focused = true;
    for (i, pixel) in w.paint().chunks_exact_mut(2).enumerate() {
        if i % 1280 >= 1216 && i / 1280 >= 736 {
            pixel.copy_from_slice(&(i as u16).to_le_bytes());
        }
    }
    h.stream.media(&h.windows, h.viewport, (1264, 744), 0, &mut h.flow, Instant::now()).unwrap();
    let mut bytes = Vec::new();
    h.flow.flush(CONTROL, &mut bytes, false).unwrap();
    let mut input = bytes.as_slice();
    let mut parser = protocol::Parser::default();
    let scene = parser.feed(&mut input).unwrap().unwrap();
    let first = parser.feed(&mut input).unwrap().unwrap();
    let sent = cells_of(&first, &h.windows[0], PixelFormat::Rgb565, &Default::default(), &mut Slots::default());
    assert_eq!(h.windows[0].tile_rect(sent[0]), Rect::new(1216, 736, 64, 32));
    assert_eq!(h.stream.stats.window_tile_bytes as usize, bytes.len() - 16 - scene.payload.len());
}

#[test]
fn repeated_damage_under_the_pointer_does_not_starve_other_cells() {
    let mut h = Harness::new();
    h.add(1, 0, 0, 640, 32, [0, 0, 0, 255], false);
    h.stream.pixel_format = PixelFormat::Rgb565;
    h.windows[0].focused = true;
    h.viewport = h.windows[0].bounds();
    let (mut seen, mut slots) = (BTreeSet::new(), Slots::default());
    let mut seed = 5u32;
    for pass in 0..24 {
        // Noise, of which one pass sends a cell or two.
        let w = &mut h.windows[0];
        for byte in w.paint().iter_mut() {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *byte = (seed >> 24) as u8;
        }
        h.stream.pixels_changed(w, w.bounds(), pass * 10);
        let base = base(&h.stream, &h.windows[0]);
        h.flow.tokens = 8192.0;
        h.stream.media(&h.windows, h.viewport, (20, 20), pass * 10, &mut h.flow, Instant::now()).unwrap();
        let mut bytes = Vec::new();
        h.flow.flush(CONTROL, &mut bytes, false).unwrap();
        let mut input = bytes.as_slice();
        let mut parser = protocol::Parser::default();
        while let Some(p) = parser.feed(&mut input).unwrap() {
            if p.kind == protocol::WINDOW_TILE {
                seen.extend(cells_of(&p, &h.windows[0], PixelFormat::Rgb565, &base, &mut slots));
            }
        }
        h.flow.applied(CONTROL, h.flow.lanes[CONTROL].sequence, Instant::now()).unwrap();
    }
    assert_eq!(seen, (0..10).collect());
}

#[test]
fn cheap_1080p_cells_fill_a_128_kilobyte_link_without_a_cell_quota() {
    let start = Instant::now();
    let mut flow = Flow::new(128000, 65536, start);
    let mut stream = WindowStream::new(protocol::CACHE_BYTES);
    let mut window = Window::new(1, 1920, 1080, false);
    window.focused = true;
    fill(&mut window, [40, 40, 40, 255]);
    let windows = [window];
    let mut finished = None;
    for pass in 0..63 {
        let now = start + Duration::from_millis(pass * 16);
        flow.refill(now);
        stream
            .media(
                &windows,
                Rect::new(0, 0, 1920, 1080),
                (0, 0),
                pass / 12,
                &mut flow,
                now,
            )
            .unwrap();
        flow.flush(CONTROL, &mut Vec::new(), false).unwrap();
        flow.applied(CONTROL, flow.lanes[CONTROL].sequence, now)
            .unwrap();
        if !stream.has_work(&windows, Rect::new(0, 0, 1920, 1080)) {
            finished = Some(pass * 16);
            break;
        }
    }
    assert!(
        finished.is_some(),
        "cheap cells still pending after 1 s: {}",
        stream.summary()
    );
    let record = &stream.records[&1];
    assert_eq!(record.base.len(), 1020);
    assert!(record.dirty.is_empty());
    assert!(stream.stats.window_tiles < 1020, "flat regions should share packets");
    assert!(flow.max_queue <= flow.burst_bytes());
    assert!(flow.max_flight <= flow.credit);
}

#[test]
fn inbound_token_buckets_allow_bursts_and_refill() {
    let now = Instant::now();
    let mut f = Flow::new(128000, 32768, now);
    for _ in 0..2000 {
        f.receive(protocol::COMMAND, now).unwrap();
    }
    assert_eq!(
        f.receive(protocol::COMMAND, now).unwrap_err(),
        "input rate limit"
    );
    for _ in 0..1000 {
        f.receive(protocol::COMMAND, now + Duration::from_secs(1))
            .unwrap();
    }
    assert!(f
        .receive(protocol::COMMAND, now + Duration::from_secs(1))
        .is_err());
    f.message_tokens = 8000.0;
    for _ in 0..8000 {
        f.receive(protocol::APPLIED, now + Duration::from_secs(1))
            .unwrap();
    }
    assert_eq!(
        f.receive(protocol::APPLIED, now + Duration::from_secs(1))
            .unwrap_err(),
        "message rate limit"
    );
    for _ in 0..4000 {
        f.receive(protocol::APPLIED, now + Duration::from_secs(2))
            .unwrap();
    }
    assert!(f
        .receive(protocol::APPLIED, now + Duration::from_secs(2))
        .is_err());
}

#[test]
fn move_changes_scene_not_pixels() {
    let mut h = Harness::new();
    h.red(1);
    h.advance(4);
    let (q, n, raw) = (
        h.stream.stats.encoded_source_bytes,
        h.stream.stats.window_tiles,
        h.canvas.windows[&1].raw.clone(),
    );
    h.windows[0].x = 100;
    h.windows[0].y = 80;
    h.advance(4);
    assert_eq!(h.stream.stats.window_tiles, n);
    assert_eq!(h.stream.stats.encoded_source_bytes, q);
    assert_eq!(h.canvas.windows[&1].raw, raw);
    assert_eq!(h.pixel(100, 80), [0, 0, 255, 255]);
    assert_eq!(h.pixel(0, 0), Harness::new().pixel(0, 0), "the wallpaper");
}

#[test]
fn hidden_updates_do_not_advance_xor_base() {
    let mut h = Harness::new();
    h.red(1);
    h.advance(4);
    let old = base(&h.stream, &h.windows[0]);
    h.add(2, 0, 0, 128, 64, [224, 0, 0, 255], false);
    h.advance(4);
    let before = h.stream.stats.encoded_source_bytes;
    for color in [[0, 224, 0, 255], [224, 224, 0, 255], [0, 0, 96, 255]] {
        h.change(1, color);
        h.advance(1);
    }
    assert_eq!(base(&h.stream, &h.windows[0]), old);
    assert_eq!(h.stream.stats.encoded_source_bytes, before);
    assert!(!h.stream.records[&1].dirty.is_empty());
    h.windows[1].x = 160;
    h.advance(4);
    assert_eq!(h.pixel(0, 0), [0, 0, 109, 255]);
    assert!(h.stream.records[&1].dirty.is_empty());
}

#[test]
fn fresh_client_hidden_window_gets_no_tiles() {
    let mut h = Harness::new();
    h.red(1);
    h.add(2, 0, 0, 128, 64, [0, 224, 0, 255], false);
    h.advance(4);
    assert!(h.stream.records[&1].base.is_empty());
    assert!(!h.stream.records[&1].dirty.is_empty());
    assert_eq!(h.pixel(0, 0), [0, 255, 0, 255]);
    h.windows[1].x = 160;
    h.advance(4);
    assert_eq!(h.pixel(0, 0), [0, 0, 255, 255]);
}

#[test]
fn partial_boundary_sends_whole_transport_tile() {
    let mut h = Harness::new();
    h.red(1);
    h.add(2, 1, 0, 127, 64, [0, 0, 0, 255], false);
    h.advance(4);
    assert_eq!(h.stream.records[&1].visible, BTreeSet::from([0, 2]));
    assert_eq!(h.stream.records[&1].base.len(), 2);
}

#[test]
fn semitransparent_foreground() {
    let mut h = Harness::new();
    h.add(1, 0, 0, 128, 64, [224, 0, 0, 255], false);
    h.add(2, 0, 0, 128, 64, [0, 0, 112, 128], true);
    h.advance(4);
    assert_eq!(h.stream.records[&1].base.len(), 4);
    assert_eq!(h.pixel(0, 0), [127, 0, 109, 255]);
}

#[test]
fn alpha_zero_and_opaque_hint() {
    let mut h = Harness::new();
    h.red(1);
    h.add(2, 0, 0, 128, 64, [0, 224, 0, 0], true);
    h.advance(4);
    assert_eq!(h.pixel(0, 0), [0, 0, 255, 255]);
    h.windows[1].signature.opaque.push(Rect::new(0, 0, 128, 64));
    h.advance(4);
    assert_eq!(h.pixel(0, 0), [0, 255, 0, 255]);
    assert!(h.stream.records[&1].visible.is_empty());
}

#[test]
fn opaque_union_is_deliberately_conservative() {
    let mut h = Harness::new();
    h.add(1, 0, 0, 64, 32, [0, 0, 0, 255], false);
    h.add(2, 0, 0, 32, 32, [0, 0, 0, 255], false);
    h.add(3, 32, 0, 32, 32, [0, 0, 0, 255], false);
    h.advance(4);
    assert_eq!(h.stream.records[&1].visible, BTreeSet::from([0]));
}

#[test]
fn offscreen_skipped_then_revealed() {
    let mut h = Harness::new();
    h.red(1);
    h.windows[0].x = 1000;
    h.advance(4);
    assert!(h.stream.records[&1].base.is_empty());
    h.windows[0].x = 0;
    h.advance(4);
    assert!(!h.stream.records[&1].base.is_empty());
}

#[test]
fn growing_desktop_sends_cells_that_were_outside() {
    let mut h = Harness::new();
    h.red(1);
    h.windows[0].x = 256;
    h.advance(4);
    assert_eq!(h.stream.records[&1].base.len(), 2);
    h.viewport = Rect::new(0, 0, 640, 480);
    assert!(h.stream.has_work(&h.windows, h.viewport));
    h.advance(4);
    assert_eq!(h.stream.records[&1].base.len(), 4);
}

#[test]
fn source_not_ready_never_sent_as_current() {
    let mut h = Harness::new();
    h.red(1);
    h.windows[0].source_dirty = BTreeSet::from([0, 1]);
    h.advance(4);
    assert!(h.stream.records[&1].base.is_empty());
    h.windows[0].source_dirty.clear();
    h.change(1, [0, 0, 224, 255]);
    h.advance(4);
    assert_eq!(h.stream.records[&1].base.len(), 4);
}

#[test]
fn hidden_then_stable_requires_no_new_commit_on_reveal() {
    let mut h = Harness::new();
    h.red(1);
    h.red(2);
    h.advance(4);
    h.change(1, [224, 224, 224, 255]);
    h.advance(4);
    h.windows[1].mapped = false;
    h.advance(4);
    assert_eq!(h.pixel(1, 1), [255, 255, 255, 255]);
}

#[test]
fn resize_epoch_and_cache_reset() {
    let mut h = Harness::new();
    h.red(1);
    h.advance(4);
    let e = h.stream.records[&1].epoch;
    h.windows[0].signature.width = 64;
    h.change(1, [0, 224, 0, 255]);
    h.advance(4);
    assert_eq!(h.stream.records[&1].epoch, e + 1);
    assert_eq!(h.pixel(64, 0), Harness::new().pixel(64, 0), "the wallpaper");
    assert_eq!(h.pixel(0, 0), [0, 255, 0, 255]);
}

#[test]
fn reused_surface_id_not_reused_content() {
    let mut h = Harness::new();
    h.red(1);
    h.advance(4);
    let e = h.stream.records[&1].epoch;
    h.windows[0].signature.incarnation = 2;
    h.change(1, [0, 224, 0, 255]);
    h.advance(4);
    assert_eq!(h.stream.records[&1].epoch, e + 1);
}

#[test]
fn reorder_no_pixel_encoding() {
    let mut h = Harness::new();
    h.red(1);
    h.red(2);
    h.windows[1].x = 160;
    h.advance(4);
    let n = h.stream.stats.window_tiles;
    h.windows.reverse();
    h.advance(4);
    assert_eq!(h.stream.stats.window_tiles, n);
}

#[test]
fn visibility_cached_across_content_changes() {
    let mut h = Harness::new();
    h.red(1);
    h.advance(4);
    let n = h.stream.stats.visibility_rebuilds;
    h.change(1, [0, 224, 0, 255]);
    h.advance(4);
    assert_eq!(h.stream.stats.visibility_rebuilds, n);
}

#[test]
fn refresh_forces_independent_replacements() {
    let mut h = Harness::new();
    h.red(1);
    h.advance(4);
    let start = h.trace.len();
    h.stream.refresh();
    h.advance(4);
    for p in &h.trace[start..] {
        if p.kind == protocol::WINDOW_TILE {
            assert_eq!(p.payload[16] & 2, 0);
        }
    }
}

#[test]
fn queue_and_credit_blocks_encoding() {
    let mut h = Harness::new();
    h.red(1);
    h.advance(4);
    h.change(1, [1, 2, 3, 255]);
    let n = h.stream.stats.encode_attempts;
    for (tokens, queued, flight) in [
        (0.0, 0, 0),
        (8192.0, h.flow.burst_bytes(), 0),
        (8192.0, 0, 32768),
    ] {
        h.flow.tokens = tokens;
        h.flow.lanes[CONTROL].queued = queued;
        h.flow.lanes[CONTROL].flight = flight;
        h.stream
            .media(
                &h.windows,
                Rect::new(0, 0, 320, 240),
                (0, 0),
                0,
                &mut h.flow,
                Instant::now(),
            )
            .unwrap();
        assert_eq!(h.stream.stats.encode_attempts, n);
    }
}

#[test]
fn global_sequences_cover_scene_and_tiles() {
    let mut h = Harness::new();
    h.red(1);
    h.advance(4);
    assert_eq!(h.trace[0].kind, protocol::SCENE);
    for (i, p) in h.trace.iter().enumerate() {
        assert_eq!(p.seq as usize, i + 1);
    }
    assert_eq!(h.flow.lanes[CONTROL].sequence as usize, h.trace.len());
}

fn descriptor() -> Entry {
    Entry { id: 1, epoch: 1, width: 64, height: 32, ..Entry::default() }
}
fn scene_packet(seq: u32, entries: &[Entry]) -> protocol::Packet {
    protocol::Packet {
        kind: protocol::SCENE,
        seq,
        payload: scene::encode(seq, entries, usize::MAX, tile::PixelFormat::Rgb332).unwrap(),
    }
}
fn tile_packet(epoch: u32, format: u8, len: usize) -> protocol::Packet {
    let mut payload = vec![];
    payload.extend_from_slice(&1u32.to_be_bytes());
    payload.extend_from_slice(&epoch.to_be_bytes());
    for v in [0u16, 0, 64, 32] {
        payload.extend_from_slice(&v.to_be_bytes());
    }
    payload.push(format);
    payload.resize(17 + len, 0);
    protocol::Packet {
        kind: protocol::WINDOW_TILE,
        seq: 2,
        payload,
    }
}

#[test]
fn decoder_rejects_missing_delta_base() {
    let mut h = Harness::new();
    h.canvas.apply(scene_packet(1, &[descriptor()])).unwrap();
    let old = h.canvas.clone();
    assert!(h.canvas.apply(tile_packet(1, 2, 2048)).is_err());
    assert_eq!(h.canvas, old);
}

#[test]
fn decoder_rejects_epoch_and_short_tile() {
    let mut h = Harness::new();
    h.canvas.apply(scene_packet(1, &[descriptor()])).unwrap();
    let old = h.canvas.clone();
    for p in [tile_packet(2, 0, 2048), tile_packet(1, 0, 3)] {
        assert!(h.canvas.apply(p).is_err());
        assert_eq!(h.canvas, old);
    }
}

#[test]
fn scene_validation_before_mutation() {
    let mut h = Harness::new();
    h.canvas.apply(scene_packet(1, &[descriptor()])).unwrap();
    let old = h.canvas.clone();
    let mut duplicate = scene_packet(2, &[descriptor()]);
    duplicate.payload[4..8].copy_from_slice(&2u32.to_be_bytes());
    duplicate
        .payload
        .extend_from_slice(&duplicate.payload[8..].to_vec());
    for p in [
        duplicate,
        scene_packet(
            2,
            &[Entry {
                width: 128,
                ..descriptor()
            }],
        ),
        scene_packet(
            2,
            &[Entry {
                id: 2,
                width: 8192,
                height: 8192,
                alpha: true,
                ..descriptor()
            }],
        ),
    ] {
        assert!(h.canvas.apply(p).is_err());
        assert_eq!(h.canvas, old);
    }
}

#[test]
fn source_stride_and_partial_edge() {
    let mut window = Window::new(1, 65, 33, false);
    let mut pixels = vec![0; 4 + 160 * 33];
    pixels[4 + 160 * 32 + 128..][..2].copy_from_slice(&rgb565(224));
    let raster = Raster { pixels: Arc::new(pixels), stride: 160, offset: 4, ..Raster::default() };
    window.show(raster.clone());
    assert_eq!(window.tile_rect(3), Rect::new(64, 32, 1, 1));
    assert_eq!(window.cell(window.tile_rect(3), PixelFormat::Rgb332).unwrap(), [224]);
    assert!(window.cell(Rect::new(65, 32, 1, 1), PixelFormat::Rgb332).is_err());
    window.show(Raster { offset: usize::MAX, ..raster });
    assert!(window.cell(window.tile_rect(3), PixelFormat::Rgb332).is_err());
}

#[test]
fn random_alpha_codec_roundtrip() {
    let mut rng = 59u64;
    let mut random = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng as u8
    };
    for _ in 0..80 {
        let w = usize::from(random() % 64) + 1;
        let h = usize::from(random() % 32) + 1;
        let q: Vec<_> = (0..w * h * 2).map(|_| random()).collect();
        for base in [None, Some(q.as_slice())] {
            let (f, b) = tile::encode(&q, base, 2).unwrap();
            assert_eq!(tile::decode(f, &b, q.len(), base, 2).unwrap(), q);
        }
        let dst = tile::expand(&q, true, PixelFormat::Rgb332);
        for (p, out) in q.chunks_exact(2).zip(dst.chunks_exact(4)) {
            let (q, a) = (u16::from(p[0]), u16::from(p[1]));
            assert_eq!(
                out,
                [
                    (q & 3) * 255 / 3,
                    ((q >> 2) & 7) * 255 / 7,
                    (q >> 5) * 255 / 7,
                    a
                ]
                .map(|v| v.min(a) as u8)
            );
        }
    }
}

#[test]
fn max_scene_and_message_sizes() {
    let entries: Vec<_> = (1..=128).map(|id| Entry { id, ..descriptor() }).collect();
    assert_eq!(
        scene::encode(1, &entries, protocol::CACHE_BYTES, tile::PixelFormat::Rgb332)
            .unwrap()
            .len(),
        8 + 128 * 21
    );
    assert!(16 + 17 + 4096 < 8192);
}

#[test]
fn composition_never_mutates_delta_base() {
    let mut h = Harness::new();
    h.red(1);
    h.add(2, 30, 20, 128, 64, [0, 0, 100, 128], true);
    h.advance(4);
    let raw: Vec<_> = h.canvas.windows.values().map(|w| w.raw.clone()).collect();
    for _ in 0..20 {
        h.windows.reverse();
        h.advance(1);
        h.pixel(0, 0);
    }
    assert_eq!(
        raw,
        h.canvas
            .windows
            .values()
            .map(|w| w.raw.clone())
            .collect::<Vec<_>>()
    );
}

#[test]
fn blocked_new_scene_never_sends_dependent_pixels() {
    let mut h = Harness::new();
    h.red(1);
    h.advance(4);
    h.windows[0].signature.width = 64;
    h.change(1, [0, 224, 0, 255]);
    h.flow.tokens = 40.0;
    let n = h.stream.stats.window_tiles;
    h.stream
        .media(
            &h.windows,
            Rect::new(0, 0, 320, 240),
            (0, 0),
            h.tick,
            &mut h.flow,
            Instant::now(),
        )
        .unwrap();
    assert_eq!(h.stream.stats.window_tiles, n);
    assert_eq!(h.flow.queued(), 0);
    h.advance(4);
    assert_eq!(h.pixel(0, 0), [0, 255, 0, 255]);
}

#[test]
fn admission_failure_preserves_the_last_sent_base() {
    let mut h = Harness::new();
    h.red(1);
    h.advance(4);
    let before = base(&h.stream, &h.windows[0]);
    h.change(1, [0, 224, 0, 255]);
    h.flow.lanes[CONTROL].flight = h.flow.credit - 1;
    h.stream
        .media(
            &h.windows,
            Rect::new(0, 0, 320, 240),
            (0, 0),
            h.tick,
            &mut h.flow,
            Instant::now(),
        )
        .unwrap();
    assert_eq!(base(&h.stream, &h.windows[0]), before);
    assert!(!h.stream.records[&1].dirty.is_empty());
    // More damage while blocked replaces the source, without queuing
    // intermediate colours or advancing the base the client has seen.
    h.change(1, [224, 0, 0, 255]);
    h.flow.lanes[CONTROL].flight = 0;
    h.trace.clear();
    h.advance(4);
    assert_eq!(h.trace.len(), 1);
    assert_eq!(h.pixel(0, 0), [255, 0, 0, 255]);
}

#[test]
fn applied_is_cumulative_and_oldest_unacknowledged_frame_times_out() {
    let now = Instant::now();
    let mut f = Flow::new(128000, 32768, now);
    for i in 0..3 {
        assert!(f
            .media(
                CONTROL,
                protocol::SCENE,
                &[0; 8],
                None,
                now + Duration::from_secs(i)
            )
            .unwrap());
    }
    assert!(f.applied(CONTROL, 1, now).is_err());
    f.flush(CONTROL, &mut Vec::new(), false).unwrap();
    assert!(f.applied(CONTROL, 4, now).is_err());
    f.applied(CONTROL, 1, now).unwrap();
    assert_eq!(f.flight(), 48);
    assert!(!f.timed_out(now + Duration::from_secs(11)));
    assert!(f.timed_out(now + Duration::from_secs(12)));
    assert!(f.applied(CONTROL, 0, now).is_err());
    f.applied(CONTROL, 3, now).unwrap();
    assert_eq!(f.flight(), 0);
}

#[test]
fn encoder_selects_the_smaller_replacement_or_xor() {
    let mut rng = 0x9e3779b9u32;
    let base: Vec<_> = (0..2048)
        .map(|_| {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            rng as u8
        })
        .collect();
    let flat = vec![0xe0; 2048];
    let (format, bytes) = tile::encode(&flat, Some(&base), 1).unwrap();
    assert_eq!(format, 4, "a solid replacement should beat a noisy XOR");
    assert_eq!(
        tile::decode(format, &bytes, flat.len(), Some(&base), 1).unwrap(),
        flat
    );
    let mut changed = base.clone();
    changed[30] ^= 7;
    let (format, bytes) = tile::encode(&changed, Some(&base), 1).unwrap();
    assert_ne!(format & 2, 0, "sparse XOR should beat a noisy replacement");
    assert_eq!(
        tile::decode(format, &bytes, changed.len(), Some(&base), 1).unwrap(),
        changed
    );
}

#[test]
fn lanes_send_a_focused_echo_on_control_bulk_on_screen_and_resend_after_a_reset() {
    use rdehost::delivery::SCREEN;
    let now = Instant::now();
    let viewport = Rect::new(0, 0, 640, 480);
    let mut flow = Flow::new(10_000_000, 4 << 20, now);
    flow.screen = true;
    let mut stream = WindowStream::new(protocol::CACHE_BYTES);
    let mut echo = Window::new(1, 128, 64, false);
    echo.focused = true;
    fill(&mut echo, [0, 0, 224, 255]);
    let mut bulk = Window::new(2, 256, 256, false);
    bulk.x = 200;
    fill(&mut bulk, [224, 0, 0, 255]);
    let mut windows = vec![bulk, echo];
    let pass = |flow: &mut Flow, stream: &mut WindowStream, windows: &[Window]| {
        flow.tokens = 1e9;
        stream
            .media(windows, viewport, (0, 0), 0, flow, now)
            .unwrap();
        let mut frames = [vec![], vec![]];
        for lane in [CONTROL, SCREEN] {
            flow.flush(lane, &mut frames[lane], false).unwrap();
        }
        frames
    };
    let first = pass(&mut flow, &mut stream, &windows);
    // The SCENE and the focused window's four cells go on control.
    assert_eq!(flow.lanes[CONTROL].sequence, 2);
    assert_eq!(flow.lanes[SCREEN].sequence, 1);
    assert_eq!(stream.records[&2].base.len(), 32);
    assert_eq!(first[SCREEN][16 + 16], cells::TAG);
    for lane in [CONTROL, SCREEN] {
        let seq = flow.lanes[lane].sequence;
        flow.applied(lane, seq, now).unwrap();
    }
    // Bulk changes go on the screen lane; dropping it resends them whole.
    fill(&mut windows[0], [0, 224, 0, 255]);
    stream.pixels_changed(&windows[0], Rect::new(0, 0, 256, 256), 1);
    pass(&mut flow, &mut stream, &windows);
    assert_eq!(flow.lanes[SCREEN].sequence, 2);
    let cells = flow.reset_screen(1, true);
    assert_eq!(cells.len(), 32);
    stream.screen_reset(&cells);
    let again = pass(&mut flow, &mut stream, &windows);
    assert_eq!(flow.lanes[SCREEN].sequence, 1);
    let mut parser = protocol::Parser::default();
    let mut input = again[SCREEN].as_slice();
    let mut slots = Slots::default();
    // Nothing of it leans on what the viewer may lack.
    let sent: Vec<_> = std::iter::from_fn(|| parser.feed(&mut input).unwrap())
        .flat_map(|p| cells_of(&p, &windows[0], PixelFormat::Rgb332, &Default::default(), &mut slots)).collect();
    assert_eq!(sent.len(), 32);
}

#[test]
fn lanes_move_a_window_only_after_its_previous_lane_is_acknowledged() {
    use rdehost::delivery::SCREEN;
    let now = Instant::now();
    let mut flow = Flow::new(10_000_000, 4 << 20, now);
    flow.screen = true;
    let mut stream = WindowStream::new(protocol::CACHE_BYTES);
    let mut window = Window::new(1, 128, 64, false);
    window.focused = true;
    let mut tick = 0;
    let mut pass = |flow: &mut Flow, focused, color| {
        tick += 1;
        window.focused = focused;
        fill(&mut window, color);
        stream.pixels_changed(&window, Rect::new(0, 0, 128, 64), tick);
        flow.tokens = 1e9;
        stream
            .media(
                std::slice::from_ref(&window),
                Rect::new(0, 0, 320, 240),
                (0, 0),
                tick,
                flow,
                now,
            )
            .unwrap();
        let mut tiles = [0, 0];
        for lane in [CONTROL, SCREEN] {
            let mut bytes = vec![];
            flow.flush(lane, &mut bytes, false).unwrap();
            let mut parser = protocol::Parser::default();
            let mut input = bytes.as_slice();
            while let Some(packet) = parser.feed(&mut input).unwrap() {
                tiles[lane] += usize::from(packet.kind == protocol::WINDOW_TILE);
            }
        }
        tiles
    };
    assert_eq!(pass(&mut flow, true, [0, 0, 224, 255]), [1, 0]);
    assert_eq!(pass(&mut flow, false, [0, 224, 0, 255]), [0, 0]);
    flow.applied(CONTROL, flow.lanes[CONTROL].sequence, now)
        .unwrap();
    assert_eq!(pass(&mut flow, false, [224, 0, 0, 255]), [0, 1]);
    assert_eq!(pass(&mut flow, true, [224, 224, 0, 255]), [0, 0]);
    flow.applied(SCREEN, flow.lanes[SCREEN].sequence, now)
        .unwrap();
    assert_eq!(pass(&mut flow, true, [0, 224, 224, 255]), [1, 0]);
}

#[test]
fn lanes_busy_window_drains_control_then_sends_its_latest_pixels_on_screen() {
    use rdehost::delivery::SCREEN;
    let now = Instant::now();
    let mut flow = Flow::new(10_000_000, 4 << 20, now);
    let mut stream = WindowStream::new(protocol::CACHE_BYTES);
    let mut window = Window::new(1, 256, 128, false);
    let viewport = Rect::new(0, 0, 640, 480);
    let pass = |stream: &mut WindowStream, flow: &mut Flow, window: &Window, tick| {
        flow.tokens = 1e9;
        flow.background_tokens = 1e9;
        stream
            .media(
                std::slice::from_ref(window),
                viewport,
                (0, 0),
                tick,
                flow,
                now,
            )
            .unwrap();
        for lane in [CONTROL, SCREEN] {
            flow.flush(lane, &mut Vec::new(), false).unwrap();
        }
    };
    fill(&mut window, [0, 0, 224, 255]);
    pass(&mut stream, &mut flow, &window, 0);
    let last_control = flow.lanes[CONTROL].sequence;
    assert_eq!(last_control, 2);
    flow.screen = true;
    for tick in 1..=20 {
        fill(&mut window, [0, (tick * 8) as u8, 0, 255]);
        stream.pixels_changed(&window, window.bounds(), tick);
        pass(&mut stream, &mut flow, &window, tick);
        assert_eq!(flow.lanes[CONTROL].sequence, last_control);
        assert_eq!(flow.lanes[SCREEN].sequence, 0);
        assert_eq!(stream.records[&1].dirty.len(), 16);
    }
    flow.applied(CONTROL, last_control, now).unwrap();
    pass(&mut stream, &mut flow, &window, 21);
    assert_eq!(flow.lanes[CONTROL].sequence, last_control);
    assert_eq!(flow.lanes[SCREEN].sequence, 1);
    let record = &stream.records[&1];
    assert_eq!(record.lane, SCREEN);
    assert!(record.dirty.is_empty());
    for (tile, base) in base(&stream, &window) {
        assert_eq!(base, window.cell(window.tile_rect(tile), PixelFormat::Rgb332).unwrap());
    }
}

#[test]
fn lanes_three_changed_cells_among_unchanged_damage_choose_control() {
    use rdehost::delivery::SCREEN;
    let now = Instant::now();
    let mut flow = Flow::new(10_000_000, 4 << 20, now);
    flow.screen = true;
    let mut stream = WindowStream::new(protocol::CACHE_BYTES);
    let mut window = Window::new(1, 320, 160, false);
    let viewport = Rect::new(0, 0, 640, 480);
    let pass = |stream: &mut WindowStream, flow: &mut Flow, window: &Window| {
        flow.tokens = 1e9;
        stream
            .media(std::slice::from_ref(window), viewport, (0, 0), 0, flow, now)
            .unwrap();
        for lane in [CONTROL, SCREEN] {
            flow.flush(lane, &mut Vec::new(), false).unwrap();
        }
    };
    fill(&mut window, [0, 0, 224, 255]);
    pass(&mut stream, &mut flow, &window);
    assert_eq!(flow.lanes[SCREEN].sequence, 1);
    assert_eq!(stream.records[&1].base.len(), 25);
    flow.applied(CONTROL, flow.lanes[CONTROL].sequence, now)
        .unwrap();
    window.focused = true;
    for tile in [0, 6, 24] {
        let rect = window.tile_rect(tile);
        let at = (rect.y as usize * 320 + rect.x as usize) * 2;
        window.paint()[at..at + 2].copy_from_slice(&rgb565(0x1c));
    }
    stream.pixels_changed(&window, window.bounds(), 1);
    pass(&mut stream, &mut flow, &window);
    assert_eq!(flow.lanes[CONTROL].sequence, 1);
    assert_eq!(flow.lanes[SCREEN].sequence, 1);
    assert_eq!(stream.records[&1].dirty, BTreeSet::from([0, 6, 24]));
    flow.applied(SCREEN, 1, now).unwrap();
    pass(&mut stream, &mut flow, &window);
    assert_eq!(flow.lanes[CONTROL].sequence, 2);
    assert_eq!(flow.lanes[SCREEN].sequence, 1);
    assert_eq!(stream.records[&1].lane, CONTROL);
    assert_eq!(stream.stats.unchanged_tiles, 22);
    assert!(stream.records[&1].dirty.is_empty());
}

#[test]
fn lanes_partial_frame_reset_repairs_pixels_with_replacements() {
    use rdehost::delivery::SCREEN;
    use std::io::{self, Write};
    struct Partial(usize);
    impl Write for Partial {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.0 == 0 {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            let n = self.0.min(bytes.len());
            self.0 -= n;
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let now = Instant::now();
    let mut flow = Flow::new(10_000_000, 4 << 20, now);
    flow.screen = true;
    flow.tokens = 1e9;
    let mut stream = WindowStream::new(protocol::CACHE_BYTES);
    let mut window = Window::new(1, 128, 64, false);
    fill(&mut window, [0, 0, 224, 255]);
    let viewport = Rect::new(0, 0, 320, 240);
    stream
        .media(
            std::slice::from_ref(&window),
            viewport,
            (0, 0),
            1,
            &mut flow,
            now,
        )
        .unwrap();
    flow.flush(SCREEN, &mut Partial(9), false).unwrap();
    assert_eq!(flow.lanes[SCREEN].sent_sequence, 0);
    let cells = flow.reset_screen(1, true);
    assert_eq!(cells.len(), 4);
    stream.screen_reset(&cells);
    fill(&mut window, [0, 224, 0, 255]);
    stream.pixels_changed(&window, Rect::new(0, 0, 128, 64), 2);
    flow.tokens = 1e9;
    stream
        .media(
            std::slice::from_ref(&window),
            viewport,
            (0, 0),
            2,
            &mut flow,
            now,
        )
        .unwrap();
    let mut canvas = Harness::new().canvas;
    canvas.lane_token = Some("test".into());
    for lane in [CONTROL, SCREEN] {
        let mut bytes = vec![];
        flow.flush(lane, &mut bytes, false).unwrap();
        let mut parser = protocol::Parser::default();
        let mut input = bytes.as_slice();
        while let Some(packet) = parser.feed(&mut input).unwrap() {
            if lane == CONTROL {
                canvas.apply(packet).unwrap();
            } else {
                assert_eq!(packet.payload[16] & 2, 0);
                canvas.apply_lane(2, packet).unwrap();
            }
        }
    }
    assert_eq!(canvas.windows[&1].raw, low_pixels(&window));
}

// From the T2 review: a dropped lane's late frames must not apply over the
// replacements, which here go on control.
#[test]
fn lanes_reset_sends_lane_closed_before_any_replacement() {
    use rdehost::delivery::SCREEN;
    let now = Instant::now();
    let viewport = Rect::new(0, 0, 640, 480);
    let mut flow = Flow::new(10_000_000, 4 << 20, now);
    flow.screen = true;
    let mut stream = WindowStream::new(protocol::CACHE_BYTES);
    // Six cells of noise in a row.
    let mut w = Window::new(1, 384, 32, false);
    let mut seed = 12345u32;
    w.put(
        (0..384 * 32)
            .flat_map(|_| {
                seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
                rgb565((seed >> 16) as u8)
            })
            .collect(),
    );
    let mut windows = vec![w];
    let welcome = json!({"generation":1,"width":640,"height":480,"render_mode":"windows-v1",
        "pixel_format":"RGB332","window_tile":[64,32],"window_cache_bytes":protocol::CACHE_BYTES,
        "extensions":["lanes-v1"],"lane_token":"00000000000000000000000000000000"});
    let mut early = model::Model::default();
    let mut late = model::Model::default();
    for m in [&mut early, &mut late] {
        let payload = serde_json::to_vec(&welcome).unwrap();
        m.apply(protocol::Packet {
            kind: protocol::WELCOME,
            seq: 0,
            payload,
        })
        .unwrap();
    }
    let pass = |flow: &mut Flow, stream: &mut WindowStream, windows: &[Window]| {
        flow.tokens = 1e9;
        stream
            .media(windows, viewport, (0, 0), 0, flow, now)
            .unwrap();
        let mut out = [vec![], vec![]];
        for lane in [CONTROL, SCREEN] {
            let mut bytes = vec![];
            flow.flush(lane, &mut bytes, false).unwrap();
            let mut input = bytes.as_slice();
            let mut parser = protocol::Parser::default();
            while let Some(p) = parser.feed(&mut input).unwrap() {
                out[lane].push(p);
            }
        }
        out
    };
    // A client that honours LANE: control as it comes; lane 1 until closed.
    let feed = |m: &mut model::Model, lane: usize, ps: &[protocol::Packet], closed: &mut bool| {
        for p in ps {
            let p = protocol::Packet {
                kind: p.kind,
                seq: p.seq,
                payload: p.payload.clone(),
            };
            if lane == CONTROL {
                if m.apply(p).unwrap() == model::Applied::LaneClosed(1) {
                    *closed = true;
                }
            } else if !*closed {
                m.apply_lane(1, p).unwrap();
            }
        }
    };
    let (mut early_closed, mut late_closed) = (false, false);
    let first = pass(&mut flow, &mut stream, &windows);
    assert!(!first[SCREEN].is_empty());
    for (m, closed) in [
        (&mut early, &mut early_closed),
        (&mut late, &mut late_closed),
    ] {
        feed(m, CONTROL, &first[CONTROL], closed);
        feed(m, SCREEN, &first[SCREEN], closed);
    }
    for lane in [CONTROL, SCREEN] {
        let s = flow.lanes[lane].sequence;
        flow.applied(lane, s, now).unwrap();
    }
    // A small change in four cells, then in the last two, which learn from
    // their neighbours.
    let mut second = Vec::new();
    for cells in [0..4, 4..6] {
        for c in cells {
            for byte in &mut windows[0].paint()[(c * 64 + 5) * 2..][..2] {
                *byte ^= 0xff;
            }
        }
        stream.pixels_changed(&windows[0], Rect::new(0, 0, 384, 32), 1);
        let [_, screen] = pass(&mut flow, &mut stream, &windows);
        second.push(screen);
    }
    assert_eq!(second.iter().map(Vec::len).collect::<Vec<_>>(), [1, 1]);
    let (arrived, stuck) = (&second[0], &second[1]);
    // The first arrive; the others are stuck in the stalled lane, which is dropped.
    for (m, closed) in [
        (&mut early, &mut early_closed),
        (&mut late, &mut late_closed),
    ] {
        feed(m, SCREEN, arrived, closed);
    }
    flow.applied(SCREEN, arrived[0].seq, now).unwrap();
    let cells = flow.reset_screen(1, false);
    assert_eq!(cells.len(), 2);
    stream.screen_reset(&cells);
    let third = pass(&mut flow, &mut stream, &windows);
    // Control: LANE first, then the two replacements.
    assert_eq!(third[CONTROL][0].kind, protocol::LANE);
    assert_eq!(
        protocol::object(&third[CONTROL][0].payload).unwrap()["closed"],
        1
    );
    // It leans only on the cells that arrived, and on nothing learned.
    let known = base(&stream, &windows[0]).into_iter().filter(|(t, _)| *t < 4).collect();
    let again: Vec<_> = third[CONTROL][1..].iter().flat_map(|p| cells_of(p, &windows[0], PixelFormat::Rgb332, &known, &mut Slots::default())).collect();
    assert_eq!(again, [4, 5]);
    // The lane's leftovers arrive before LANE, or after it and are ignored.
    feed(&mut early, SCREEN, stuck, &mut early_closed);
    feed(&mut early, CONTROL, &third[CONTROL], &mut early_closed);
    feed(&mut late, CONTROL, &third[CONTROL], &mut late_closed);
    feed(&mut late, SCREEN, stuck, &mut late_closed);
    for m in [&early, &late] {
        assert_eq!(m.windows[&1].raw, low_pixels(&windows[0]));
    }
}

// draw-v1: a built-in window's commands go as one DRAW only while every
// other cell is in sync; anything drawn without a command goes as tiles.
#[test]
fn draw_sends_built_in_commands_only_over_cells_in_sync() {
    use rdproto::draw;
    let now = Instant::now();
    let viewport = Rect::new(0, 0, 640, 480);
    let mut flow = Flow::new(10_000_000, 4 << 20, now);
    let mut stream = WindowStream::new(protocol::CACHE_BYTES);
    stream.draw = true;
    stream.pixel_format = PixelFormat::Rgb565;
    let mut canvas = rdui::Canvas::new(320, 96);
    canvas.take();
    let mut w = Window::new(1, 320, 96, false);
    w.focused = true;
    w.put(canvas.raw().to_vec());
    let pass = |flow: &mut Flow, stream: &mut WindowStream, w: &Window| {
        flow.tokens = 1e9;
        stream.media(std::slice::from_ref(w), viewport, (0, 0), 0, flow, now).unwrap();
        let mut packets = vec![];
        for lane in [CONTROL, rdehost::delivery::SCREEN] {
            let mut bytes = vec![];
            flow.flush(lane, &mut bytes, false).unwrap();
            let mut input = bytes.as_slice();
            let mut parser = protocol::Parser::default();
            while let Some(p) = parser.feed(&mut input).unwrap() {
                packets.push(p);
            }
            let seq = flow.lanes[lane].sequence;
            if seq > flow.lanes[lane].ack {
                flow.applied(lane, seq, now).unwrap();
            }
        }
        packets
    };
    let kinds = |ps: &[protocol::Packet]| ps.iter().map(|p| p.kind).collect::<BTreeSet<_>>();
    let first = pass(&mut flow, &mut stream, &w);
    assert!(kinds(&first).contains(&protocol::WINDOW_TILE));
    let mut client = w.raster().pixels.to_vec();

    // Text and a scroll: one small DRAW, which reproduces the pixels.
    canvas.text(8, 8, 0x03, "hello 中文 ┌─┐");
    canvas.copy(rdui::Rect::new(0, 0, 320, 40), 0, 17);
    w.put(canvas.raw().to_vec());
    stream.drawn(&w, canvas.take());
    stream.pixels_changed(&w, Rect::new(0, 0, 320, 96), 1);
    let second = pass(&mut flow, &mut stream, &w);
    assert_eq!(second.iter().map(|p| p.kind).collect::<Vec<_>>(), [draw::KIND]);
    assert!(second[0].payload.len() < 200, "{} bytes", second[0].payload.len());
    let d = draw::Draw::decode(&second[0].payload, stream.pixel_format).unwrap();
    let mut surface = rddraw::Surface { width: 320, height: 96, alpha: false, format: stream.pixel_format, raw: &mut client };
    for op in &d.ops {
        surface.apply(op);
    }
    assert_eq!(client, *w.raster().pixels);
    assert!(stream.records[&1].dirty.is_empty());
    for t in 0..w.tile_count() {
        assert!(stream.records[&1].base.current(&w, t));
    }

    // Too many commands: tiles, and the batch is dropped.
    too_much(&mut canvas);
    w.put(canvas.raw().to_vec());
    stream.drawn(&w, canvas.take());
    stream.pixels_changed(&w, Rect::new(0, 0, 320, 96), 2);
    let third = pass(&mut flow, &mut stream, &w);
    assert_eq!(kinds(&third), BTreeSet::from([protocol::WINDOW_TILE]));

    // A batch can't start while a cell is pending: tiles again.
    stream.pixels_changed(&w, Rect::new(256, 64, 64, 32), 3);
    canvas.text(8, 60, 0x03, "y");
    w.put(canvas.raw().to_vec());
    stream.drawn(&w, canvas.take());
    stream.pixels_changed(&w, Rect::new(0, 0, 320, 96), 3);
    let fourth = pass(&mut flow, &mut stream, &w);
    assert_eq!(kinds(&fourth), BTreeSet::from([protocol::WINDOW_TILE]));

    // Without draw-v1, commands are only pixels.
    stream.draw = false;
    canvas.text(8, 8, 0x03, "z");
    w.put(canvas.raw().to_vec());
    stream.drawn(&w, canvas.take());
    stream.pixels_changed(&w, Rect::new(0, 0, 320, 96), 4);
    let fifth = pass(&mut flow, &mut stream, &w);
    assert_eq!(kinds(&fifth), BTreeSet::from([protocol::WINDOW_TILE]));
}

/// More commands than a batch may have.
fn too_much(canvas: &mut rdui::Canvas) {
    for i in 0..1500 {
        canvas.text(0, 8, i as u16, &"command ".repeat(9)[..40]);
    }
}

/// A canvas laid out anew, with more commands than a slow link admits at once.
fn full_canvas(canvas: &mut rdui::Canvas, seed: u32, lines: i32) {
    let (w, h) = canvas.size();
    canvas.restart(w, h, scene::Glass::None);
    canvas.fill(rdui::Rect::new(0, 0, w, h), 0xFFFF);
    let mut seed = seed;
    for i in 0..lines {
        let line: String = (0..40).map(|_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            char::from(b'!' + (seed >> 24) as u8 % 90)
        }).collect();
        canvas.text(i % 7, i * 11 % h, 0x1234, &line);
    }
}

#[test]
fn built_in_windows_open_by_draw_in_parts_that_a_slow_link_admits() {
    use rdproto::draw::{self, Draw};
    let mut h = Harness::new();
    (h.stream.draw, h.canvas.draw) = (true, true);
    let mut canvas = rdui::Canvas::new(320, 240);
    let mut w = Window::new(1, 320, 240, false);
    (w.deep, w.focused) = (true, true);
    h.windows.push(w);
    let commands = |h: &mut Harness, canvas: &mut rdui::Canvas| {
        h.windows[0].put(canvas.raw().to_vec());
        h.stream.drawn(&h.windows[0], canvas.take());
        h.stream.pixels_changed(&h.windows[0], Rect::new(0, 0, 320, 240), h.tick);
    };
    let parts = |h: &Harness| -> Vec<bool> {
        h.trace.iter().filter(|p| p.kind == draw::KIND)
            .map(|p| Draw::decode(&p.payload, PixelFormat::Rgb565).unwrap().more).collect()
    };
    // A new window, with its first commands before its first SCENE.
    full_canvas(&mut canvas, 1, 300);
    commands(&mut h, &mut canvas);
    h.advance(1);
    assert_eq!(parts(&h), [true], "one part per pass at this rate");
    assert!(h.stream.records[&1].base.is_empty(), "nothing is in sync halfway");
    h.advance(4);
    assert_eq!(parts(&h), [true, false]);
    assert!(h.trace.iter().all(|p| p.kind != protocol::WINDOW_TILE));
    assert!(h.canvas.windows[&1].raw == canvas.raw());
    assert!(h.stream.records[&1].dirty.is_empty());
    assert_eq!(h.stream.records[&1].base.len(), h.windows[0].tile_count());

    // New commands go after those still waiting.
    h.trace.clear();
    full_canvas(&mut canvas, 2, 300);
    commands(&mut h, &mut canvas);
    h.advance(1);
    canvas.text(100, 100, 0, "later");
    commands(&mut h, &mut canvas);
    h.advance(4);
    assert_eq!(parts(&h), [true, false]);
    assert!(h.canvas.windows[&1].raw == canvas.raw());

    // Too many commands end the change halfway: tiles that need no base.
    h.trace.clear();
    full_canvas(&mut canvas, 3, 300);
    commands(&mut h, &mut canvas);
    h.advance(1);
    too_much(&mut canvas);
    commands(&mut h, &mut canvas);
    h.advance(24);
    assert_eq!(parts(&h), [true]);
    assert!(h.trace.iter().filter(|p| p.kind == protocol::WINDOW_TILE).all(|p| p.payload[16] & 2 == 0));
    assert!(h.canvas.windows[&1].raw == canvas.raw());

    // A small change is one command again.
    h.trace.clear();
    canvas.text(8, 8, 0, "x");
    commands(&mut h, &mut canvas);
    h.advance(1);
    assert_eq!(parts(&h), [false]);
    assert!(h.canvas.windows[&1].raw == canvas.raw());
}

#[test]
fn draw_parts_fit_the_flight_limit_even_when_the_burst_is_larger() {
    use rdehost::delivery::SCREEN;
    for screen in [false, true] {
        let mut link = history::Link::new();
        link.h.flow = if screen {
            Flow::adaptive(1_250_000, 4 << 20, Instant::now())
        } else {
            Flow::new(1_250_000, 8192, Instant::now())
        };
        link.h.flow.screen = screen;
        // Short round trips let the rate grow well beyond the flight limit.
        link.h.red(1);
        for x in 0..3 {
            link.h.windows[0].x = x;
            link.pass();
            link.arrive(CONTROL, usize::MAX, true);
            link.arrive(SCREEN, usize::MAX, true);
        }
        let mut canvas = rdui::Canvas::new(640, 640);
        full_canvas(&mut canvas, 4, 600);
        let mut w = Window::new(2, 640, 640, false);
        w.deep = true;
        w.put(canvas.raw().to_vec());
        let ops = canvas.take();
        let draw = rdproto::draw::Draw { window: 2, epoch: 1, more: false, ops };
        let bytes = 16 + draw.encode(PixelFormat::Rgb565).unwrap().len();
        assert!(link.h.flow.flight_limit() < bytes && bytes < link.h.flow.burst_bytes());
        link.h.stream.drawn(&w, draw.ops);
        link.h.windows.push(w);
        link.settle();
        assert!(link.h.stream.stats.draws >= 2, "screen={screen}, {}", link.h.stream.summary());
        assert!(link.h.stream.records[&2].dirty.is_empty());
        assert!(link.h.canvas.windows[&2].raw == canvas.raw());
        link.check();
    }
}

#[test]
fn a_lane_lost_after_a_window_shrank_leaves_only_cells_that_it_has() {
    use rdehost::delivery::SCREEN;
    let mut h = Harness::new();
    h.canvas.lane_token = Some("test".into());
    h.flow.screen = true;
    h.add(1, 0, 0, 640, 320, [0, 0, 224, 255], false);
    let pass = |h: &mut Harness| {
        h.flow.tokens = 1e9;
        h.stream.media(&h.windows, h.viewport, (0, 0), 0, &mut h.flow, Instant::now()).unwrap();
        h.flow.flush(SCREEN, &mut Vec::new(), false).unwrap();
    };
    pass(&mut h);
    let w = &mut h.windows[0];
    (w.signature.width, w.signature.height) = (64, 32);
    fill(w, [0, 224, 0, 255]);
    pass(&mut h);
    let lost = h.flow.reset_screen(1, false);
    assert!(lost.iter().any(|&(_, t)| t > 0), "{lost:?}");
    h.stream.screen_reset(&lost);
    h.advance(4);
    assert!(h.stream.records[&1].dirty.is_empty(), "{:?}", h.stream.records[&1].dirty);
    assert_eq!(h.pixel(0, 0), [0, 255, 0, 255]);
}

#[test]
fn a_lane_lost_between_the_parts_of_a_change_is_repaired_by_tiles() {
    use rdehost::delivery::SCREEN;
    use rdproto::draw::{self, Draw};
    let now = Instant::now();
    let viewport = Rect::new(0, 0, 640, 480);
    let mut flow = Flow::new(128_000, 32768, now);
    flow.screen = true;
    let mut stream = WindowStream::new(protocol::CACHE_BYTES);
    stream.draw = true;
    let mut canvas = rdui::Canvas::new(320, 240);
    full_canvas(&mut canvas, 5, 300);
    let mut w = Window::new(1, 320, 240, false);
    w.deep = true;
    w.put(canvas.raw().to_vec());
    stream.drawn(&w, canvas.take());
    let pass = |flow: &mut Flow, stream: &mut WindowStream, w: &Window| {
        flow.tokens = 8192.0;
        stream.media(std::slice::from_ref(w), viewport, (0, 0), 0, flow, now).unwrap();
        [CONTROL, SCREEN].map(|lane| {
            let mut bytes = vec![];
            flow.flush(lane, &mut bytes, false).unwrap();
            let mut input = bytes.as_slice();
            let mut parser = protocol::Parser::default();
            std::iter::from_fn(|| parser.feed(&mut input).unwrap()).collect::<Vec<_>>()
        })
    };
    let first = pass(&mut flow, &mut stream, &w);
    assert_eq!(first[SCREEN].iter().map(|p| p.kind).collect::<Vec<_>>(), [draw::KIND]);
    assert!(Draw::decode(&first[SCREEN][0].payload, PixelFormat::Rgb565).unwrap().more);
    let cells = flow.reset_screen(1, false);
    stream.screen_reset(&cells);
    let mut sent = vec![];
    for _ in 0..40 {
        for packet in pass(&mut flow, &mut stream, &w).into_iter().flatten() {
            flow.applied(CONTROL, packet.seq.max(flow.lanes[CONTROL].ack), now).unwrap();
            sent.push(packet);
        }
    }
    let tiles: Vec<_> = sent.iter().filter(|p| p.kind == protocol::WINDOW_TILE).collect();
    assert!(!tiles.is_empty() && tiles.iter().all(|p| p.payload[16] & 2 == 0));
    assert!(sent.iter().all(|p| p.kind != draw::KIND));
    assert!(stream.records[&1].dirty.is_empty());
}

#[test]
fn shell_restore_holds_pixels_when_its_signature_changes_before_scene_applied() {
    use rdehost::delivery::SCREEN;
    for focused in [false, true] {
        for change in ["size", "alpha", "opaque"] {
            let now = Instant::now();
            let mut flow = Flow::new(10_000_000, 4 << 20, now);
            flow.screen = true;
            let mut stream = WindowStream::new(protocol::CACHE_BYTES);
            let mut window = Window::new(75, 64, 32, false);
            window.focused = focused;
            fill(&mut window, [0, 0, 224, 255]);
            let pass = |flow: &mut Flow, stream: &mut WindowStream, window: &Window| {
                flow.tokens = 1e9;
                stream.media(std::slice::from_ref(window), Rect::new(0, 0, 320, 240),
                    (0, 0), 0, flow, now).unwrap();
                let mut frames = [vec![], vec![]];
                for lane in [CONTROL, SCREEN] {
                    let mut bytes = Vec::new();
                    flow.flush(lane, &mut bytes, false).unwrap();
                    let mut parser = protocol::Parser::default();
                    let mut input = bytes.as_slice();
                    while let Some(packet) = parser.feed(&mut input).unwrap() {
                        frames[lane].push(packet);
                    }
                }
                frames
            };
            let mut canvas = Harness::new().canvas;
            canvas.lane_token = Some("test".into());
            let apply = |canvas: &mut model::Model, frames: [Vec<protocol::Packet>; 2]| {
                for (lane, packets) in frames.into_iter().enumerate() {
                    for packet in packets {
                        if lane == CONTROL { canvas.apply(packet).unwrap(); }
                        else { canvas.apply_lane(1, packet).unwrap(); }
                    }
                }
            };
            apply(&mut canvas, pass(&mut flow, &mut stream, &window));
            for lane in [CONTROL, SCREEN] {
                flow.applied(lane, flow.lanes[lane].sequence, now).unwrap();
            }
            let id = stream.records[&window.key].id;
            window.minimized = true;
            apply(&mut canvas, pass(&mut flow, &mut stream, &window));
            flow.applied(CONTROL, flow.lanes[CONTROL].sequence, now).unwrap();
            assert!(!canvas.windows.contains_key(&id));
            window.minimized = false;
            let restore = pass(&mut flow, &mut stream, &window);
            let restore_seq = flow.lanes[CONTROL].sequence;
            // Delay applying both scenes until after the signature changes.
            match change {
                "size" => window.signature.width = 32,
                "alpha" => window.signature.alpha = true,
                "opaque" => window.signature.opaque.push(Rect::new(0, 0, 32, 32)),
                _ => unreachable!(),
            }
            fill(&mut window, [0, 0, 224, 255]);
            let changed = pass(&mut flow, &mut stream, &window);
            assert!(changed[SCREEN].is_empty(), "{change}: screen pixels preceded SCENE APPLIED");
            assert_eq!(changed[CONTROL].len(), 1, "{change}: only the new SCENE may be sent");
            assert_eq!(changed[CONTROL][0].kind, protocol::SCENE);
            let changed_seq = flow.lanes[CONTROL].sequence;
            apply(&mut canvas, restore);
            flow.applied(CONTROL, restore_seq, now).unwrap();
            assert!(pass(&mut flow, &mut stream, &window).iter().all(Vec::is_empty),
                "{change}: applying the older restore SCENE released the hold");
            apply(&mut canvas, changed);
            flow.applied(CONTROL, changed_seq, now).unwrap();
            let repaired = pass(&mut flow, &mut stream, &window);
            let lane = if focused { CONTROL } else { SCREEN };
            assert!(!repaired[lane].is_empty());
            assert!(repaired[lane].iter().all(|p| p.kind == protocol::WINDOW_TILE && p.payload[16] & 2 == 0));
            apply(&mut canvas, repaired);
            assert_eq!(canvas.windows[&id].raw, window.cell(window.tile_rect(0), PixelFormat::Rgb332).unwrap());
            flow.applied(lane, flow.lanes[lane].sequence, now).unwrap();
            window.paint()[0] ^= 0xff;
            stream.pixels_changed(&window, Rect::new(0, 0, 1, 1), 1);
            apply(&mut canvas, pass(&mut flow, &mut stream, &window));
            assert_eq!(canvas.windows[&id].raw, window.cell(window.tile_rect(0), PixelFormat::Rgb332).unwrap());
        }
    }
}

#[test]
fn floating_windows_are_flagged_and_frames_join_the_window_above() {
    let mut h = Harness::new();
    let mut canvas = model::Model::default();
    canvas.apply(protocol::Packet { kind: protocol::WELCOME, seq: 0,
        payload: serde_json::to_vec(&json!({"generation":1,"width":320,"height":240,"render_mode":"windows-v1",
            "pixel_format":"RGB332","window_tile":[64,32],"window_cache_bytes":protocol::CACHE_BYTES,
            "extensions":["chrome-v1"]})).unwrap() }).unwrap();
    h.canvas = canvas;
    h.stream.chrome = true;
    h.add(1, 0, 200, 320, 40, [0, 0, 0, 255], false);
    h.windows[0].app_id = "shell:taskbar".into();
    h.add(2, 0, 0, 320, 200, [0, 0, 224, 255], false);
    h.windows[1].maximized = true;
    h.add(3, 40, 20, 100, 32, [224, 0, 0, 255], false);
    h.windows[2].app_id = "shell:frame".into();
    h.add(4, 40, 52, 100, 60, [224, 224, 224, 255], false);
    for frame_or_content in [2, 3] { h.windows[frame_or_content].active = true; }
    h.advance(4);
    let flags = |h: &Harness| {
        let scene = h.trace.iter().rev().find(|p| p.kind == protocol::SCENE).unwrap();
        let (_, entries) = scene::decode(&scene.payload, protocol::CACHE_BYTES, tile::PixelFormat::Rgb332).unwrap();
        entries.iter().map(|e| (e.floating, e.frame, e.active)).collect::<Vec<_>>()
    };
    let flat = (false, false, false);
    assert_eq!(flags(&h), [flat, flat, (false, true, false), (true, false, true)]);
    // One outline, from the frame's (40, 20) to the window's (140, 112).
    assert_eq!(h.pixel(300, 190), [0, 0, 255, 255], "far from the shadow");
    for (x, y) in [(36, 60), (143, 60), (90, 116)] {
        assert!(h.pixel(x, y)[2] < 240, "no shadow at {x}, {y}");
    }
    assert_eq!(h.pixel(90, 21), [255, 0, 0, 255], "the frame");
    assert_eq!(h.pixel(90, 52), [255; 4], "no seam between the frame and its window");
    for (x, y) in [(40, 20), (139, 20), (40, 111), (139, 111)] {
        assert!(h.pixel(x, y)[2] < 255, "a square corner at {x}, {y}");
    }
    // A frame never ends a scene, even before the host restacks it.
    let frame = h.windows.remove(2);
    h.windows.push(frame);
    h.advance(1);
    assert_eq!(flags(&h), [flat, flat, (true, false, true), (false, false, true)]);
}

// A raster app supplies only pixels. There are no recorded drawing commands.
fn raster_scroll_fixture(format: PixelFormat, alpha: bool) -> Harness {
    let mut h = Harness::new();
    h.stream.draw = true;
    h.stream.pixel_format = format;
    h.canvas.draw = true;
    h.canvas.profile = match format {
        PixelFormat::Rgb332 => protocol::Profile::Low,
        PixelFormat::Rgb565 => protocol::Profile::Medium,
    };
    h.add(1, 0, 0, 265, 197, [0; 4], alpha);
    let w = &mut h.windows[0];
    let step = 2 + usize::from(alpha);
    let stride = w.raster().stride;
    for (y, row) in w.paint().chunks_exact_mut(stride).enumerate() {
        for (x, pixel) in row.chunks_exact_mut(step).enumerate() {
            let value = if y % 19 < 4 { 0 } else { (x / 4 + y * 7) as u8 };
            pixel[..2].copy_from_slice(&rgb565(value));
            if alpha {
                pixel[2] = 200 + (y % 40) as u8;
            }
        }
    }
    h.advance(24);
    assert!(h.stream.records[&1].dirty.is_empty());
    h.trace.clear();
    h
}

fn move_raster_rows(h: &mut Harness, dy: i32) {
    let w = &mut h.windows[0];
    let stride = w.raster().stride;
    let mut pixels = w.paint();
    let top = 5 * stride;
    let bottom = pixels.len() - 9 * stride;
    let delta = dy.unsigned_abs() as usize * stride;
    if dy < 0 {
        pixels.copy_within(top + delta..bottom, top);
        pixels[bottom - delta..bottom].fill(0);
    } else {
        pixels.copy_within(top..bottom - delta, top + delta);
        pixels[top..top + delta].fill(0);
    }
    // A caret in the middle of the scroll requires a residual update.
    pixels[80 * stride..80 * stride + 2].fill(255);
    drop(pixels);
    h.stream.pixels_changed(w, Rect::new(0, 5, 265, 183), h.tick);
}

fn check_raster(h: &Harness) {
    let w = &h.windows[0];
    let expected = match h.stream.pixel_format {
        PixelFormat::Rgb332 => low_pixels(w),
        PixelFormat::Rgb565 => w.raster().pixels.to_vec(),
    };
    assert!(h.canvas.windows[&1].raw == expected, "client raster differs");
    for (t, pixels) in base(&h.stream, w) {
        assert!(pixels == w.cell(w.tile_rect(t), h.stream.pixel_format).unwrap(), "wrong base for cell {t}");
    }
    assert_eq!(h.stream.records[&1].base.len(), w.tile_count());
}

#[test]
fn raster_scroll_leaves_only_the_exposed_strip_to_code() {
    let mut h = Harness::new();
    h.stream.draw = true;
    h.canvas.draw = true;
    h.add(1, 0, 0, 320, 160, [0; 4], false);
    let mut seed = 1u32;
    let mut paint = |pixels: &mut [u8]| {
        for pixel in pixels.chunks_exact_mut(2) {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            pixel.fill(if seed >> 31 == 0 { 0 } else { 255 });
        }
    };
    paint(&mut h.windows[0].paint());
    h.advance(10);
    check_raster(&h);
    h.trace.clear();
    let w = &mut h.windows[0];
    let stride = w.raster().stride;
    let mut pixels = w.paint();
    pixels.copy_within(17 * stride.., 0);
    paint(&mut pixels[143 * stride..]);
    drop(pixels);
    h.stream.pixels_changed(w, w.bounds(), h.tick);
    h.advance(6);
    assert_eq!(h.trace[0].kind, rdproto::draw::KIND);
    assert_eq!(h.trace.len(), 2, "one COPY batch and the cells at the edge");
    // Seventeen rows of coin flips.
    assert!(joint(&h.trace[1]) && h.trace[1].payload.len() < 320 * 17 / 8 * 5 / 4, "{} bytes", h.trace[1].payload.len());
    check_raster(&h);
}

#[test]
fn a_keyboard_scroll_in_the_focused_window_uses_foreground_bandwidth() {
    use rdehost::delivery::SCREEN;
    let mut h = raster_scroll_fixture(PixelFormat::Rgb565, false);
    h.windows[0].focused = true;
    h.flow.screen = true;
    let now = Instant::now();
    h.flow.prioritize_input(now);
    h.flow.background_tokens = 0.0;
    for tick in 1..=3 {
        h.tick = tick;
        move_raster_rows(&mut h, -19);
    }
    h.stream.media(&h.windows, h.viewport, (0, 0), h.tick, &mut h.flow, now).unwrap();
    let mut sent = Vec::new();
    h.flow.flush(SCREEN, &mut sent, false).unwrap();
    assert!(h.stream.stats.draws > 0, "keyboard scroll blocked by background budget");
    assert!(!sent.is_empty());
    assert_eq!(h.flow.background_tokens, 0.0);
}

#[test]
fn raster_scroll_replays_both_directions_caret_and_next_delta() {
    for format in [PixelFormat::Rgb332, PixelFormat::Rgb565] {
        for alpha in [false, true] {
            let mut h = raster_scroll_fixture(format, alpha);
            for dy in [-19, 19, -47, 33] {
                h.trace.clear();
                move_raster_rows(&mut h, dy);
                h.advance(12);
                let copy = h.trace.iter().find(|p| p.kind == rdproto::draw::KIND).expect("missing COPY");
                let ops = rdproto::draw::Draw::decode(&copy.payload, format).unwrap().ops;
                assert!(ops.iter().all(|op| matches!(op, rdproto::draw::Op::Copy { dx: 0, dy: d, .. } if i32::from(*d) == dy)));
                check_raster(&h);
                let w = &mut h.windows[0];
                let at = 80 * w.raster().stride;
                w.paint()[at..at + 2].fill(0);
                h.stream.pixels_changed(w, Rect::new(0, 80, 1, 1), h.tick);
                h.advance(2);
                check_raster(&h);
            }
        }
    }
}

#[test]
fn raster_scroll_preserves_hidden_unread_and_unnegotiated_cells() {
    let mut h = raster_scroll_fixture(PixelFormat::Rgb565, true);
    h.add(2, 64, 64, 64, 64, [0, 0, 0, 255], false);
    h.advance(3);
    let before = base(&h.stream, &h.windows[0]);
    h.windows[0].source_dirty.insert(7);
    move_raster_rows(&mut h, -19);
    h.advance(10);
    assert!(h.trace.iter().any(|p| p.kind == rdproto::draw::KIND));
    let after = base(&h.stream, &h.windows[0]);
    for t in [11, 12, 16, 17] {
        assert!(h.stream.records[&1].dirty.contains(&t));
        assert!(after[&t] == before[&t]);
    }
    h.windows.pop();
    h.windows[0].source_dirty.clear();
    h.advance(5);
    check_raster(&h);
    h.trace.clear();
    h.stream.draw = false;
    h.canvas.draw = false;
    move_raster_rows(&mut h, 19);
    h.advance(24);
    assert!(h.trace.iter().all(|p| p.kind == protocol::WINDOW_TILE));
    check_raster(&h);
}

#[test]
fn raster_scroll_waits_for_credit_and_repairs_a_lost_copy() {
    use rdehost::delivery::SCREEN;
    let mut h = raster_scroll_fixture(PixelFormat::Rgb332, false);
    h.canvas.lane_token = Some("test".into());
    h.flow.screen = true;
    move_raster_rows(&mut h, -19);
    let old = base(&h.stream, &h.windows[0]);
    let send = |h: &mut Harness, tokens| {
        h.flow.tokens = tokens;
        h.stream.media(&h.windows, h.viewport, (0, 0), h.tick, &mut h.flow, Instant::now()).unwrap();
    };
    send(&mut h, 64.0);
    assert!(base(&h.stream, &h.windows[0]) == old);
    assert_eq!(h.flow.queued(), 0);
    send(&mut h, 8192.0);
    let mut sent = vec![];
    h.flow.flush(SCREEN, &mut sent, false).unwrap();
    let mut input = sent.as_slice();
    let first = protocol::Parser::default().feed(&mut input).unwrap().unwrap();
    assert_eq!(first.kind, rdproto::draw::KIND);
    // The viewer may have applied COPY before its ACK was lost.
    h.canvas.apply_lane(1, first).unwrap();
    let pending = h.flow.reset_screen(1, false);
    h.stream.screen_reset(&pending);
    for (t, base) in base(&h.stream, &h.windows[0]) {
        assert!(base == old[&t], "cell {t} advanced without recovery");
    }
    h.advance(24);
    assert_eq!(h.trace[0].kind, protocol::LANE);
    assert!(h.trace[1..].iter().all(|p| p.kind == protocol::WINDOW_TILE && p.payload[16] & 2 == 0));
    check_raster(&h);
}

#[test]
fn raster_scroll_finds_a_narrow_pane_between_static_columns() {
    let mut h = Harness::new();
    h.stream.draw = true;
    h.canvas.draw = true;
    h.viewport = Rect::new(0, 0, 256, 512);
    h.add(1, 0, 0, 256, 512, [0; 4], false);
    // The only moving column is odd. Probing every second tile misses it.
    let paint = |w: &mut Window, offset: usize| {
        let stride = w.raster().stride;
        for (y, row) in w.paint().chunks_exact_mut(stride).enumerate() {
            row[130..132].copy_from_slice(&rgb565((y + offset) as u8));
        }
    };
    paint(&mut h.windows[0], 0);
    h.advance(12);
    h.trace.clear();
    paint(&mut h.windows[0], 17);
    h.stream.pixels_changed(&h.windows[0], h.viewport, h.tick);
    h.advance(8);
    assert!(h.trace.iter().any(|p| p.kind == rdproto::draw::KIND));
    check_raster(&h);
}

#[test]
fn raster_scroll_keeps_one_cursor_repaint_off_congested_or_stalled_lanes() {
    use rdehost::delivery::SCREEN;
    for (after, bytes, sent_age, expected) in [
        (400, 0, None, SCREEN),
        (400, 64, None, CONTROL),
        (2000, 0, None, CONTROL),
        (400, 128, Some(20), SCREEN),
        (400, 128, Some(400), CONTROL),
        (400, 2048, Some(20), CONTROL),
    ] {
        let now = Instant::now();
        let mut flow = Flow::adaptive(1_000_000, 4 << 20, now);
        flow.screen = true;
        let mut stream = WindowStream::new(protocol::CACHE_BYTES);
        stream.draw = true;
        let mut w = Window::new(1, 256, 128, false);
        w.focused = true;
        let send = |w: &Window, stream: &mut WindowStream, flow: &mut Flow, time| {
            stream.media(std::slice::from_ref(w), w.bounds(), (0, 0), 1, flow, time).unwrap();
        };
        let ack = |flow: &mut Flow| {
            for lane in [CONTROL, SCREEN] {
                flow.flush(lane, &mut Vec::new(), false).unwrap();
                let ack = Instant::now() + Duration::from_millis(300);
                flow.applied(lane, flow.lanes[lane].sequence, ack).unwrap();
            }
        };
        for offset in [0, 17] {
            let stride = w.raster().stride;
            for (y, row) in w.paint().chunks_exact_mut(stride).enumerate() {
                for cell in row.chunks_exact_mut(128) {
                    cell[..2].copy_from_slice(&rgb565((y + offset) as u8));
                }
            }
            stream.pixels_changed(&w, w.bounds(), 0);
            send(&w, &mut stream, &mut flow, now);
            assert!(stream.records[&1].dirty.is_empty());
            ack(&mut flow);
        }
        assert_eq!(stream.stats.draws, 1);
        if bytes > 0 {
            let at = now + Duration::from_millis(after - sent_age.unwrap_or(0));
            assert!(flow.media(SCREEN, protocol::WINDOW_TILE, &vec![0; bytes], None, at).unwrap());
            if sent_age.is_some() {
                flow.flush(SCREEN, &mut Vec::new(), false).unwrap();
            }
        }
        for lane in [expected, CONTROL] {
            w.paint()[0] ^= 0xff;
            stream.pixels_changed(&w, Rect::new(0, 0, 1, 1), 1);
            send(&w, &mut stream, &mut flow, now + Duration::from_millis(after));
            assert_eq!(stream.records[&1].lane, lane);
            assert!(stream.records[&1].dirty.is_empty());
            ack(&mut flow);
        }
    }
}

#[test]
fn joint_packets_skip_unread_and_occluded_cells_and_leave_exact_delta_bases() {
    for (format, alpha) in [(PixelFormat::Rgb332, false), (PixelFormat::Rgb565, true)] {
        let mut h = Harness::new();
        h.stream.pixel_format = format;
        if format == PixelFormat::Rgb565 {
            h.canvas.profile = protocol::Profile::Medium;
        }
        h.add(1, 0, 0, 309, 189, [0, 0, 224, 255], alpha);
        h.add(2, 64, 0, 64, 32, [0, 224, 0, 255], false);
        let w = &mut h.windows[0];
        w.source_dirty.insert(0);
        for (i, p) in w.paint().chunks_exact_mut(2 + usize::from(alpha)).enumerate() {
            if i % 13 == 0 { p.fill(255); }
        }
        h.advance(12);
        assert!(h.trace.iter().any(joint));
        for t in [0, 1, 5] {
            assert!(h.stream.records[&1].dirty.contains(&t));
            assert!(!h.stream.records[&1].base.has(t));
        }
        h.windows.pop();
        h.windows[0].source_dirty.clear();
        h.advance(12);
        check_raster(&h);

        let w = &mut h.windows[0];
        let offset = w.raster().stride * 65 + 128 * (2 + usize::from(alpha));
        w.paint()[offset..offset + 2].fill(0);
        h.stream.pixels_changed(w, Rect::new(128, 65, 1, 1), h.tick);
        h.trace.clear();
        h.advance(4);
        let bytes: usize = h.trace.iter().map(|p| p.payload.len()).sum();
        assert!(h.trace.len() == 1 && bytes < 120, "one pixel took {bytes} bytes");
        check_raster(&h);
    }
}

#[test]
fn admission_and_screen_loss_preserve_all_dependencies() {
    use rdehost::delivery::SCREEN;
    let mut h = Harness::new();
    h.add(1, 0, 0, 320, 192, [0, 0, 0, 255], false);
    h.advance(12);
    h.canvas.lane_token = Some("test".into());
    h.flow.screen = true;
    let w = &mut h.windows[0];
    for (i, pixel) in w.paint().chunks_exact_mut(2).enumerate() {
        if i % 31 == 0 { pixel.fill(255); }
    }
    h.stream.pixels_changed(w, w.bounds(), h.tick);
    let old = base(&h.stream, &h.windows[0]);
    for tokens in [64.0, 8192.0] {
        h.flow.tokens = tokens;
        h.stream.media(&h.windows, h.viewport, (0, 0), h.tick, &mut h.flow, Instant::now()).unwrap();
        if tokens == 64.0 {
            assert!(base(&h.stream, &h.windows[0]) == old);
            assert_eq!(h.flow.queued(), 0);
        }
    }
    let mut sent = Vec::new();
    h.flow.flush(SCREEN, &mut sent, false).unwrap();
    let mut input = sent.as_slice();
    let p = protocol::Parser::default().feed(&mut input).unwrap().unwrap();
    assert!(joint(&p));
    h.canvas.apply_lane(1, p).unwrap();
    let pending = h.flow.reset_screen(1, false);
    assert!(!pending.is_empty());
    h.stream.screen_reset(&pending);
    for (_, t) in pending {
        assert!(!h.stream.records[&1].base.has(t));
    }
    h.advance(24);
    check_raster(&h);
}

#[test]
fn typing_holds_background_repaints_without_deferring_an_echo_or_advancing_bases() {
    use rdehost::delivery::SCREEN;
    let start = Instant::now();
    let mut flow = Flow::adaptive(64_000, 64 * 1024, start);
    flow.screen = true;
    let mut stream = WindowStream::new(protocol::CACHE_BYTES);
    let mut windows = vec![Window::new(1, 256, 64, false), Window::new(2, 64, 32, false)];
    windows[1].x = 256;
    windows[1].focused = true;
    let send = |stream: &mut WindowStream, flow: &mut Flow, windows: &[Window], now| {
        flow.refill(now);
        stream.media(windows, Rect::new(0, 0, 320, 240), (0, 0), 0, flow, now).unwrap();
        for lane in [CONTROL, SCREEN] {
            flow.flush(lane, &mut Vec::new(), false).unwrap();
        }
    };
    send(&mut stream, &mut flow, &windows, start);
    let now = Instant::now() + Duration::from_millis(20);
    for lane in [CONTROL, SCREEN] {
        flow.applied(lane, flow.lanes[lane].sequence, now).unwrap();
    }
    let old = base(&stream, &windows[0]);
    assert_eq!(old.len(), 8);
    assert!(flow.media(SCREEN, protocol::WINDOW_TILE, &[0; 8176], None, now).unwrap());
    flow.flush(SCREEN, &mut Vec::new(), false).unwrap();
    for w in &mut windows {
        fill(w, [0, 0, 224, 255]);
        stream.pixels_changed(w, Rect::new(0, 0, 256, 64), 0);
    }
    let typing = now + Duration::from_millis(200);
    flow.prioritize_input(typing);
    send(&mut stream, &mut flow, &windows, typing);
    assert!(stream.records[&2].dirty.is_empty());
    assert_eq!(stream.records[&2].lane, CONTROL);
    assert_eq!(stream.records[&1].dirty.len(), 8);
    assert!(base(&stream, &windows[0]) == old);
    let mut fresh = Window::new(3, 256, 64, false);
    fresh.y = 64;
    windows.push(fresh);
    send(&mut stream, &mut flow, &windows, typing + Duration::from_millis(20));
    assert_eq!(stream.records[&3].base.len(), 8);
    assert!(base(&stream, &windows[0]) == old);
    fill(&mut windows[0], [224, 0, 0, 255]);
    stream.pixels_changed(&windows[0], windows[0].bounds(), 1);
    send(&mut stream, &mut flow, &windows, typing + Duration::from_secs(2));
    assert!(stream.records[&1].dirty.is_empty());
    for (cell, bytes) in base(&stream, &windows[0]) {
        assert_eq!(bytes, windows[0].cell(windows[0].tile_rect(cell), PixelFormat::Rgb332).unwrap());
    }
}

#[test]
fn shaded_text_repaints_use_bounded_packets_and_replay_without_font_commands() {
    let mut h = Harness::new();
    h.stream.pixel_format = PixelFormat::Rgb565;
    h.canvas.profile = protocol::Profile::Medium;
    h.add(1, 0, 0, 319, 223, [0, 0, 0, 255], true);
    let w = &mut h.windows[0];
    let stride = w.raster().stride;
    for (row, line) in w.paint().chunks_exact_mut(stride).enumerate() {
        for (x, pixel) in line.chunks_exact_mut(3).enumerate() {
            if row % 19 < 13 && x % 9 < 4 {
                let shade = ((x % 27 + row % 19 * 7) % 70) as u8;
                pixel.copy_from_slice(&[shade, shade, 255 - shade]);
            }
        }
    }
    h.advance(40);
    check_raster(&h);
    let packets: Vec<_> = h.trace.iter().filter(|p| joint(p)).collect();
    assert!(!packets.is_empty());
    for packet in packets {
        assert!(packet.payload.len() + 16 <= 8192);
    }
    assert!(!h.trace.iter().any(|p| p.kind == rdproto::draw::KIND));
}

#[test]
fn shaded_patterns_learn_from_the_old_page_and_survive_a_lane_reset() {
    use rdehost::delivery::SCREEN;
    let mut h = Harness::new();
    h.stream.pixel_format = PixelFormat::Rgb565;
    h.canvas.profile = protocol::Profile::Medium;
    h.add(1, 0, 0, 319, 223, [0, 0, 0, 255], false);
    let repaint = |h: &mut Harness, shift: usize| {
        let w = &mut h.windows[0];
        let stride = w.raster().stride;
        for (y, row) in w.paint().chunks_exact_mut(stride).enumerate() {
            for (x, pixel) in row.chunks_exact_mut(2).enumerate() {
                let (dx, dy) = ((x + shift) % 10, y % 15);
                let shade = if dx < 6 && dy < 11 { 1 + dx * 97 + dy * 6151 } else { 0 };
                pixel.copy_from_slice(&(shade as u16).to_le_bytes());
            }
        }
        h.stream.pixels_changed(w, w.bounds(), h.tick);
    };
    repaint(&mut h, 0);
    h.advance(32);
    check_raster(&h);
    let first: usize = h.trace.iter().filter(|p| p.kind == protocol::WINDOW_TILE).map(|p| p.payload.len()).sum();
    h.canvas.lane_token = Some("test".into());
    h.flow.screen = true;
    repaint(&mut h, 2);
    h.flow.tokens = 8192.0;
    h.stream.media(&h.windows, h.viewport, (0, 0), h.tick, &mut h.flow, Instant::now()).unwrap();
    let mut sent = Vec::new();
    h.flow.flush(SCREEN, &mut sent, false).unwrap();
    assert!(sent.len() * 2 < first, "the page moved over took {} bytes, the first {first}", sent.len());
    let mut input = sent.as_slice();
    let mut parser = protocol::Parser::default();
    while let Some(packet) = parser.feed(&mut input).unwrap() {
        h.canvas.apply_lane(1, packet).unwrap();
    }
    let pending = h.flow.reset_screen(1, false);
    h.stream.screen_reset(&pending);
    repaint(&mut h, 5);
    h.advance(32);
    check_raster(&h);
    fill(&mut h.windows[0], [0, 0, 224, 255]);
    h.stream.pixels_changed(&h.windows[0], h.windows[0].bounds(), h.tick);
    h.advance(32);
    repaint(&mut h, 0);
    h.advance(32);
    check_raster(&h);
}

#[test]
fn a_busy_background_window_can_send_an_incompressible_cell() {
    for alpha in [false, true] {
        let start = Instant::now();
        let mut flow = Flow::new(128_000, 8192, start);
        let mut stream = WindowStream::new(protocol::CACHE_BYTES);
        stream.pixel_format = PixelFormat::Rgb565;
        let mut w = Window::new(1, 64, 32, alpha);
        let viewport = w.bounds();
        stream.media(std::slice::from_ref(&w), viewport, (0, 0), 0, &mut flow, start).unwrap();
        flow.flush(CONTROL, &mut Vec::new(), false).unwrap();
        flow.applied(CONTROL, flow.lanes[CONTROL].sequence, start).unwrap();

        let mut seed = 23u32;
        for byte in w.paint().iter_mut() {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *byte = (seed >> 24) as u8;
        }
        for tick in 1..=3 {
            stream.pixels_changed(&w, viewport, tick);
        }
        flow.budget(128_000);
        let now = start + Duration::from_millis(600);
        flow.refill(now);
        let allowance = flow.background_tokens;
        stream.media(std::slice::from_ref(&w), viewport, (0, 0), 3, &mut flow, now).unwrap();
        let size = 16 + 17 + 64 * 32 * (2 + usize::from(alpha));
        assert_eq!(flow.queued(), size, "alpha={alpha}");
        assert_eq!(allowance - flow.background_tokens, size as f64);
        assert!(stream.records[&1].dirty.is_empty());
    }
}

#[test]
fn hot_cells_still_share_a_packet_without_bypassing_the_background_allowance() {
    let mut h = Harness::new();
    h.add(1, 0, 0, 320, 192, [0, 0, 0, 255], false);
    h.advance(12);
    let w = &mut h.windows[0];
    let before = base(&h.stream, w);
    fill(w, [224, 0, 0, 255]);
    for tick in 1..=3 {
        h.stream.pixels_changed(w, w.bounds(), tick);
    }
    h.flow.background_tokens = 0.0;
    h.stream.media(&h.windows, h.viewport, (0,0), 3, &mut h.flow, Instant::now()).unwrap();
    assert!(base(&h.stream, &h.windows[0]) == before);
    assert_eq!(h.flow.queued(), 0);
    h.flow.background_tokens = 4096.0;
    h.stream.media(&h.windows, h.viewport, (0,0), 3, &mut h.flow, Instant::now()).unwrap();
    assert!(h.stream.records[&1].dirty.is_empty());
    let mut sent = Vec::new();
    h.flow.flush(CONTROL, &mut sent, false).unwrap();
    assert_eq!(4096.0 - h.flow.background_tokens, sent.len() as f64);
    let mut data = sent.as_slice();
    let packet = protocol::Parser::default().feed(&mut data).unwrap().unwrap();
    assert!(data.is_empty());
    assert!(joint(&packet));
    h.canvas.apply(packet).unwrap();
    check_raster(&h);
}
