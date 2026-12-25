// SPDX-License-Identifier: Apache-2.0
//! chrome-v1 and glass-v3: the viewer's own drawing around the windows.
use super::{data, draw::{packet, scene}, feed};
use crate::{model::{Applied, Model, Rect}, protocol as wire, tile, Profile};
use rdproto::{draw::{self, Draw, Op}, scene::{EXTENSION, GLASS_EXTENSION, RADIUS}, tile::PixelFormat};
use serde_json::json;

const ALPHA: u8 = 1;
const FLOATING: u8 = 2;
const FRAME: u8 = 4;
const LIGHT: u8 = 8;
const DARK: u8 = 16;
const ACTIVE: u8 = 32;
const DEEP: u8 = 64;

/// The reference painter's stream, and the hash of its picture after each
/// frame (`clients/desktop/tests/test_draw_reference.py`).
const LOOK: &[u8] = include_bytes!("../../tests/support/look.rdh");
const HASHES: &str = include_str!("../../tests/support/look.txt");

fn image(model: &mut Model) -> Vec<u8> {
    model.frame(|f| f.bgra.to_vec()).unwrap()
}

fn model(extensions: &[&str], glass: bool) -> Model {
    let mut welcome = wire::object(&data::welcome()[16..]).unwrap();
    welcome["extensions"] = json!(extensions);
    let mut model = Model::default();
    model.glass = glass;
    model.apply(packet(wire::WELCOME, 0, serde_json::to_vec(&welcome).unwrap())).unwrap();
    model
}

fn show(model: &mut Model, seq: u32, entries: &[data::Entry]) -> wire::Result<Applied> {
    model.apply(packet(wire::SCENE, seq, scene(model.scene_revision() + 1, entries)))
}

fn paint(model: &mut Model, seq: u32, window: u32, ops: Vec<Op>) {
    let format = model.windows[&window].format;
    let draw = Draw { window, epoch: 1, more: false, ops }.encode(format).unwrap();
    model.apply(packet(draw::KIND, seq, draw)).unwrap();
}

fn fill(x: u16, y: u16, w: u16, h: u16, color: u16, alpha: u8) -> Op {
    Op::Fill { x, y, w, h, color, alpha }
}

#[test]
fn the_look_is_the_references_after_every_frame() {
    let mut model = Model::default();
    model.glass = true;
    let mut parser = wire::Parser::default();
    let mut input = LOOK;
    let mut hashes = HASHES.lines();
    while let Some(packet) = parser.feed(&mut input).unwrap() {
        if model.apply(packet).unwrap() == Applied::Welcome {
            continue;
        }
        let expected = hashes.next().unwrap();
        let pixels = image(&mut model);
        let hash = pixels.iter().fold(0xcbf29ce484222325u64, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x100000001b3));
        // The second to last DRAW is only a part, not shown yet.
        if model.media_frames == 5 {
            assert_ne!(format!("{hash:016x}"), expected);
        } else {
            assert_eq!(format!("{hash:016x}"), expected, "frame {}", model.media_frames);
        }
    }
    assert_eq!((model.media_frames, hashes.next()), (10, None));
}

#[test]
fn parts_repaint_as_a_whole_composition_would() {
    let mut seed = 7u32;
    let mut random = |range: i32| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 8) as i32 % range
    };
    let mut changing = model(&[EXTENSION, GLASS_EXTENSION, draw::EXTENSION], true);
    // A window with its frame, one of glass, a bar, and a plain one.
    let mut entries: Vec<data::Entry> = vec![
        (1, 1, 20, 30, 150, 90, FLOATING),
        (2, 1, 60, 20, 120, 32, FRAME | ALPHA | DEEP | LIGHT),
        (3, 1, 60, 52, 120, 90, FLOATING | ACTIVE),
        (4, 1, 150, 60, 140, 110, FLOATING | ALPHA | DEEP | LIGHT),
        (5, 1, 0, 160, 320, 40, ALPHA | DEEP | DARK),
    ];
    show(&mut changing, 1, &entries).unwrap();
    for step in 0..60 {
        let seq = step + 2;
        if step % 3 == 0 {
            // The frame moves with its window; then some change places.
            let (dx, dy) = (random(90) - 45, random(70) - 35);
            let moved = random(3) as usize;
            for e in &mut entries {
                if e.0 == moved as u32 + 1 || moved > 0 && (e.0 == 2 || e.0 == 3) {
                    (e.2, e.3) = (e.2 + dx, e.3 + dy);
                    e.6 ^= if e.0 == 3 { ACTIVE } else { 0 };
                }
            }
            if random(2) == 0 {
                let last = entries.pop().unwrap();
                entries.insert(0, last);
                // A frame stays right under its window.
                let frame = entries.remove(entries.iter().position(|e| e.0 == 2).unwrap());
                let window = entries.iter().position(|e| e.0 == 3).unwrap();
                entries.insert(window, frame);
            }
            show(&mut changing, seq, &entries).unwrap();
        } else {
            let window = 1 + random(5) as u32;
            let (x, y) = (random(100) as u16, random(30) as u16);
            let ops = vec![fill(x, y, 1 + random(60) as u16, 1 + random(40) as u16, random(65536) as u16, random(256) as u8)];
            paint(&mut changing, seq, window, ops);
        }
        let mut whole = changing.clone();
        whole.recompose();
        assert!(image(&mut changing) == image(&mut whole), "step {step}");
        let (x, y) = (random(300) as u32, random(180) as u32);
        let area = Rect { x, y, width: 20, height: 20 };
        assert_eq!(changing.rect_hash(area), whole.rect_hash(area));
    }
}

#[test]
fn a_change_under_glass_repaints_near_it() {
    let mut m = model(&[EXTENSION, GLASS_EXTENSION, draw::EXTENSION], true);
    show(&mut m, 1, &[(1, 1, 0, 0, 320, 200, 0), (2, 1, 0, 0, 320, 200, ALPHA | DEEP | DARK)]).unwrap();
    paint(&mut m, 2, 1, vec![fill(0, 0, 320, 200, 0xFFFF, 255)]);
    paint(&mut m, 3, 2, vec![fill(0, 0, 320, 200, 0, 0), fill(90, 90, 4, 4, 0xF800, 255), fill(200, 0, 100, 200, 0x07E0, 255)]);
    let before = image(&mut m);
    let pixel = |image: &[u8], x: usize, y: usize| <[u8; 4]>::try_from(&image[(y * 320 + x) * 4..][..4]).unwrap();
    assert_eq!(pixel(&before, 91, 91), [0, 0, 255, 255], "ink is sharp");
    assert_eq!(pixel(&before, 250, 100), [0, 255, 0, 255]);
    paint(&mut m, 4, 1, vec![fill(10, 10, 44, 44, 0, 255)]);
    let dirty = m.frame(|f| f.dirty.unwrap()).unwrap();
    assert!(dirty.width <= 192 && dirty.height <= 128, "{dirty:?}");
    let after = image(&mut m);
    assert!(pixel(&after, 70, 30) != pixel(&before, 70, 30), "the frost gathers from around");
    assert_eq!(pixel(&after, 160, 150), pixel(&before, 160, 150));
}

#[test]
fn round_corners_show_what_is_behind_and_shadows_fall_outside() {
    let mut m = model(&[EXTENSION], true);
    show(&mut m, 1, &[(1, 1, 0, 0, 320, 200, 0), (2, 1, 80, 60, 100, 32, FRAME), (3, 1, 80, 92, 100, 50, FLOATING | ACTIVE)]).unwrap();
    let mut seq = 1;
    for (id, w, h, color) in [(1, 320, 200, 0xFF), (2, 100, 32, 0x03), (3, 100, 50, 0xE0)] {
        for (x, y) in (0..h).step_by(32).flat_map(|y| (0..w).step_by(64).map(move |x| (x, y))) {
            seq += 1;
            let mut tile = data::tile(id, 1, x, y, (w - x).min(64), (h - y).min(32), 4, &[1, color]);
            tile[8..12].copy_from_slice(&u32::to_be_bytes(seq));
            feed(&mut m, &mut wire::Parser::default(), &tile).unwrap();
        }
    }
    let image = image(&mut m);
    let pixel = |x: i32, y: i32| <[u8; 4]>::try_from(&image[(y * 320 + x) as usize * 4..][..4]).unwrap();
    assert_eq!(pixel(130, 61), [255, 0, 0, 255], "the frame");
    assert_eq!((pixel(80, 91), pixel(80, 92)), ([255, 0, 0, 255], [0, 0, 255, 255]), "no seam and no corner between them");
    assert_eq!(pixel(80 + RADIUS, 60), [255, 0, 0, 255]);
    let shade = |x, y| pixel(x, y)[1];
    assert_eq!(shade(5, 5), 255, "far from it");
    for (x, y) in [(80, 60), (179, 60), (80, 141), (179, 141)] {
        assert!((100..250).contains(&shade(x, y)), "{x}, {y}: {}", shade(x, y));
    }
    // Deepest at the edge, below more than above.
    assert!(shade(130, 143) < shade(130, 150) && shade(130, 150) < shade(130, 170));
    assert!(shade(130, 146) < shade(130, 55));
    assert_eq!(shade(70, 100), shade(189, 100), "the same on both sides");
}

#[test]
fn a_server_cannot_enable_glass_for_a_viewer_that_did_not_ask() {
    let entries = [(1, 1, 0, 0, 210, 55, ALPHA | LIGHT)];
    for (extensions, ask) in [(&[EXTENSION, GLASS_EXTENSION][..], false), (&[EXTENSION][..], true)] {
        let mut m = model(extensions, ask);
        let before = m.clone();
        assert!(show(&mut m, 1, &entries).is_err());
        assert_eq!(before, m);
    }
    assert!(show(&mut model(&[GLASS_EXTENSION], true), 1, &entries).is_ok());
}

#[test]
fn flags_need_chrome_v1_and_a_window_above_each_frame() {
    let framed = [(1, 1, 10, 10, 100, 32, FRAME), (2, 1, 10, 42, 100, 60, FLOATING)];
    let mut plain = model(&[], false);
    let before = plain.clone();
    assert!(show(&mut plain, 1, &framed).is_err());
    assert_eq!(plain, before);
    let mut m = model(&[EXTENSION], false);
    for bad in [&framed[..1], &[(1, 1, 10, 10, 100, 32, FRAME | FLOATING), framed[1]], &[framed[1], framed[0]]] {
        assert!(show(&mut m, 1, bad).is_err());
    }
    assert!(show(&mut m, 1, &framed).is_ok());
}

#[test]
fn deep_windows_are_rgb565_in_every_profile() {
    let mut m = model(&[draw::EXTENSION], false);
    assert_eq!(m.profile, Profile::Low);
    show(&mut m, 1, &[(1, 1, 0, 0, 64, 32, DEEP), (2, 1, 64, 0, 64, 32, DEEP | ALPHA), (3, 1, 128, 0, 64, 32, 0)]).unwrap();
    let sizes: Vec<_> = m.windows.values().map(|w| w.raw.len() / 2048).collect();
    assert_eq!(sizes, [2, 3, 1]);
    paint(&mut m, 2, 1, vec![fill(0, 0, 64, 32, 0x1234, 255)]);
    assert_eq!(m.windows[&1].raw[..2], [0x34, 0x12]);
    // A tile's delta is against those bytes.
    let (tag, bytes) = tile::encode(&[0x35, 0x12].repeat(2048), Some(&[0x34, 0x12].repeat(2048)), 2).unwrap();
    let mut frame = data::tile(1, 1, 0, 0, 64, 32, tag, &bytes);
    frame[8..12].copy_from_slice(&3u32.to_be_bytes());
    feed(&mut m, &mut wire::Parser::default(), &frame).unwrap();
    assert_eq!(m.windows[&1].raw, [0x35, 0x12].repeat(2048));
    assert_eq!(m.windows[&1].format, PixelFormat::Rgb565);
}
