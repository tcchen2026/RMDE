// SPDX-License-Identifier: Apache-2.0
use super::{data, feed};
use crate::{model::{Applied, Model}, protocol as wire, Target, Profile};
use serde_json::{json, Value};

fn welcome(profile: Profile) -> Value {
    let mut value = wire::object(&data::welcome()[16..]).unwrap();
    value["extensions"] = json!([wire::PROFILE_EXTENSION]);
    value["profile"] = json!(profile.name());
    value["pixel_format"] = json!(profile.pixel_format().name());
    value["max_bps"] = json!(profile.max_bps(10_000_000, 10_000_000));
    value
}

fn apply(model: &mut Model, value: &Value) -> wire::Result<Applied> {
    model.apply(wire::Packet {
        kind: wire::WELCOME,
        seq: 0,
        payload: serde_json::to_vec(value).unwrap(),
    })
}

fn apply_fresh(value: &Value) -> Model {
    let mut model = Model::default();
    apply(&mut model, value).unwrap();
    model
}

#[test]
fn hello_sends_the_selected_profile_and_keeps_the_client_ceiling() {
    for profile in [Profile::Low, Profile::Medium, Profile::High, Profile::HugeLatency] {
        let mut target = Target::new("fixture");
        target.max_bps = 64_000;
        target.profile = profile;
        let value = wire::object(&wire::hello(&target)[16..]).unwrap();
        assert_eq!(value["profile"], profile.name());
        assert_eq!(value["max_bps"], 64_000);
        assert!(value["extensions"].as_array().unwrap().contains(&json!(wire::PROFILE_EXTENSION)));
    }
}

#[test]
fn welcome_selects_the_profile_and_old_hosts_stay_rgb332() {
    for profile in [Profile::Low, Profile::Medium, Profile::High, Profile::HugeLatency] {
        let mut model = Model::default();
        assert_eq!(apply(&mut model, &welcome(profile)), Ok(Applied::Welcome));
        assert_eq!(model.profile, profile);
    }
    let mut model = Model::default();
    let mut value = wire::object(&data::welcome()[16..]).unwrap();
    value["profile"] = json!("high");
    assert_eq!(apply(&mut model, &value), Ok(Applied::Welcome));
    assert_eq!(model.profile, Profile::Low, "an unnegotiated field has no effect");
}

#[test]
fn palette_rejects_invalid_indices_without_changing_the_delta_base() {
    use rdproto::tile;
    let value = welcome(Profile::Medium);
    let mut model = Model::default();
    apply(&mut model, &value).unwrap();
    let mut parser = wire::Parser::default();
    feed(&mut model, &mut parser, &data::scene(1, 1, &[(1, 1, 0, 0, 3, 2, 1)])).unwrap();
    let send = |m: &mut Model, seq: u32, tag, bytes: &[u8]| {
        let mut frame = data::tile(1, 1, 0, 0, 3, 2, tag, bytes);
        frame[8..12].copy_from_slice(&seq.to_be_bytes());
        feed(m, &mut wire::Parser::default(), &frame)
    };
    let (tag, bytes) = tile::encode(&[0; 18], None, 3).unwrap();
    assert_eq!(tag, 4);
    send(&mut model, 2, tag, &bytes).unwrap();
    let delta = [2, 0, 0, 0, 255, 255, 128, 0b10101000];
    send(&mut model, 3, 6, &delta).unwrap();
    assert_eq!(model.windows[&1].raw, [255, 255, 128, 0, 0, 0].repeat(3));
    let before = model.windows[&1].clone();
    let invalid = [3, 0, 0, 0, 1, 2, 3, 4, 5, 6, 0, 0x30];
    assert!(send(&mut model, 4, 6, &invalid).is_err());
    assert_eq!(model.windows[&1], before);
}

#[test]
fn invalid_profile_welcomes_leave_the_model_untouched() {
    for (key, value) in [
        ("profile", Value::Null),
        ("profile", json!("unknown")),
        ("profile", json!(16)),
        ("pixel_format", json!("RGB332")),
        ("pixel_format", json!("RGB888")),
        ("max_bps", json!(1_250_001)),
        ("max_bps", json!(4095)),
        ("max_bps", json!("1250000")),
        ("extensions", json!([])),
    ] {
        let mut value0 = welcome(Profile::Medium);
        value0[key] = value;
        let mut model = Model::default();
        assert!(apply(&mut model, &value0).is_err(), "{key}");
        assert_eq!(model, Model::default(), "{key}");
    }
    let mut value = welcome(Profile::Low);
    value["pixel_format"] = json!("RGB565");
    let mut model = Model::default();
    assert!(apply(&mut model, &value).is_err());
    assert_eq!(model, Model::default());

    let mut value = welcome(Profile::Medium);
    value["extensions"] = json!([wire::PROFILE_EXTENSION, "lanes-v1"]);
    value["lane_token"] = json!("bad");
    assert!(apply(&mut model, &value).is_err());
    assert_eq!(model, Model::default());
}

#[test]
fn rgb565_cache_admission_rejects_a_scene_before_allocating_or_mutating() {
    let mut value = welcome(Profile::Medium);
    value["window_cache_bytes"] = json!(16 * 1024 * 1024);
    let mut model = Model::default();
    apply(&mut model, &value).unwrap();
    let before = model.clone();
    let scene = data::scene(1, 1, &[(1, 1, 0, 0, 3200, 1000, 0)]);
    assert!(feed(&mut model, &mut wire::Parser::default(), &scene).is_err());
    assert_eq!(model, before);
}

#[test]
fn rgb565_alpha_tiles_draw_and_xor_share_the_canonical_base() {
    use rdproto::{draw::{self, Draw, Op}, tile::{self, PixelFormat}};
    let mut value = welcome(Profile::Medium);
    value["extensions"] = json!([wire::PROFILE_EXTENSION, draw::EXTENSION]);
    let mut model = Model::default();
    apply(&mut model, &value).unwrap();
    let mut parser = wire::Parser::default();
    feed(&mut model, &mut parser, &data::scene(1, 1, &[(1, 1, 0, 0, 64, 32, 1)])).unwrap();
    let packet = |seq, format, bytes: &[u8]| {
        let mut frame = data::tile(1, 1, 0, 0, 64, 32, format, bytes);
        frame[8..12].copy_from_slice(&u32::to_be_bytes(seq));
        frame
    };
    let raw = [0xFF, 0xFF, 128].repeat(64 * 32);
    let (format, bytes) = tile::encode(&raw, None, 3).unwrap();
    feed(&mut model, &mut parser, &packet(2, format, &bytes)).unwrap();
    model.snapshot(|f| {
        let below = apply_fresh(&value).snapshot(|f| f.bgra[..4].to_vec()).unwrap();
        let expected: Vec<u8> = below.iter().map(|&v| 128 + ((u16::from(v) * 127 + 127) / 255) as u8).collect();
        assert_eq!(f.bgra[..4], expected);
    }).unwrap();
    assert_eq!(model.windows[&1].raw, raw, "composition preserves the alpha base");

    let draw = Draw { window: 1, epoch: 1, more: false, ops: vec![
        Op::Fill { x: 0, y: 0, w: 64, h: 32, color: 0xF800, alpha: 255 },
    ] }.encode(PixelFormat::Rgb565).unwrap();
    for end in 0..draw.len() {
        let before = model.clone();
        assert!(feed(&mut model, &mut parser, &data::frame(draw::KIND, 3, &draw[..end])).is_err());
        assert_eq!(model, before);
    }
    feed(&mut model, &mut parser, &data::frame(draw::KIND, 3, &draw)).unwrap();
    let mut expected = [0, 0xF8, 255].repeat(64 * 32);
    assert_eq!(model.windows[&1].raw, expected);
    let mut delta = vec![0; 6144];
    delta[..3].copy_from_slice(&[0xE0, 0xFF, 0]);
    expected[..3].copy_from_slice(&[0xE0, 0x07, 255]);
    let before = model.clone();
    assert!(feed(&mut model, &mut parser, &packet(4, 2, &delta[..4096])).is_err());
    assert_eq!(model, before, "a short delta changes nothing");
    feed(&mut model, &mut parser, &packet(4, 2, &delta)).unwrap();
    assert_eq!(model.windows[&1].raw, expected);
    model.snapshot(|f| assert_eq!(&f.bgra[..8], &[0, 255, 0, 255, 0, 0, 255, 255])).unwrap();
    assert_eq!(model.windows[&1].raw, expected);
}

/// Applies joint cells of a window that is 129 by 40 pixels, whose rows of
/// cells are `y` to `y + h`.
fn joint(model: &mut Model, seq: u32, (x, y, w, h): (u16, u16, u16, u16), body: &[u8]) -> wire::Result<()> {
    let mut frame = data::tile(1, 1, x, y, w, h, rdproto::cells::TAG, body);
    frame[8..12].copy_from_slice(&seq.to_be_bytes());
    feed(model, &mut wire::Parser::default(), &frame).map(|_| ())
}

#[test]
fn joint_cells_change_all_they_name_or_nothing() {
    use rdproto::{cells::{Encoder, Shape, State}, tile::PixelFormat};
    let mut model = apply_fresh(&welcome(Profile::Medium));
    feed(&mut model, &mut wire::Parser::default(), &data::scene(1, 1, &[(1, 1, 5, 6, 129, 40, 1)])).unwrap();
    let shape = Shape { width: 129, height: 40, format: PixelFormat::Rgb565, alpha: true };
    let whole = (0, 0, 129, 40);
    // The first and the last cell of the upper row.
    let paint = |_: i32, _: i32, out: &mut [u8]| out.fill(0x7B);
    let mut encoder = Encoder::new(shape, &[0, 2], &[], 1, State::new(shape.format, 16), true, &paint);
    encoder.add(0, vec![0x7B; 6144], 192);
    encoder.add(2, vec![0x7B; 96], 3);
    let packet = encoder.finish();
    assert_eq!(packet.rows, 0..1);
    let (first, state) = (packet.body, packet.state);
    let before = model.clone();
    for bounds in [(0, 0, 128, 32), (64, 0, 65, 32), (0, 1, 129, 32), (0, 0, 129, 31), (0, 0, 129, 0), (0, 0, 129, 41), (0, 40, 129, 0), (0, 32, 129, 32)] {
        assert!(joint(&mut model, 2, bounds, &first).is_err(), "{bounds:?}");
        assert_eq!(model, before, "{bounds:?}");
    }
    // A row of cells that ends above the rectangle's end.
    let mut encoder = Encoder::new(shape, &[3], &[], 1, State::new(shape.format, 16), true, &paint);
    encoder.add(3, vec![0x7B; 64 * 8 * 3], 192);
    let below = encoder.finish();
    assert_eq!(below.rows, 1..2);
    assert!(joint(&mut model, 2, (0, 32, 129, 32), &below.body).is_err());
    assert_eq!(model, before);
    for body in [&first[..1], &[&first[..], &[1; 6]].concat()] {
        assert!(joint(&mut model, 2, whole, body).is_err());
        assert_eq!(model, before);
    }
    joint(&mut model, 2, whole, &first).unwrap();
    let mut expected = before.windows[&1].raw.clone();
    for y in 0..32 {
        for x in (0..64).chain([128]) {
            expected[(y * 129 + x) * 3..][..3].fill(0x7B);
        }
    }
    assert_eq!(model.windows[&1].raw, expected);
    let before = model.clone();
    let mut delta = data::tile(1, 1, 64, 0, 64, 32, 2, &[0; 6144]);
    delta[8..12].copy_from_slice(&3u32.to_be_bytes());
    assert!(feed(&mut model, &mut wire::Parser::default(), &delta).is_err(), "the cell between them is still unseen");
    assert_eq!(model, before);

    // The next packet in that slot goes on from what this one taught, even
    // in another window. No other slot can.
    let scene = data::scene(3, 2, &[(1, 1, 5, 6, 129, 40, 1), (2, 1, 5, 6, 129, 40, 1)]);
    feed(&mut model, &mut wire::Parser::default(), &scene).unwrap();
    let before = model.clone();
    for slot in [2, 1] {
        let mut encoder = Encoder::new(shape, &[0, 2], &[], slot, state.clone(), false, &paint);
        encoder.add(0, vec![0x7B; 6144], 192);
        encoder.add(2, vec![0x7B; 96], 3);
        let next = encoder.finish().body;
        assert!(next.len() < first.len());
        let mut frame = data::tile(2, 1, 0, 0, 129, 40, rdproto::cells::TAG, &next);
        frame[8..12].copy_from_slice(&4u32.to_be_bytes());
        let result = feed(&mut model, &mut wire::Parser::default(), &frame);
        if slot == 1 {
            result.unwrap();
            assert_eq!(model.windows[&2].raw, model.windows[&1].raw);
        } else {
            assert!(result.unwrap_err().contains("go on from nothing"));
            assert_eq!(model, before);
        }
    }
}

#[test]
fn joint_cells_learn_only_from_cells_with_valid_pixels() {
    use rdproto::{cells::{Encoder, Shape, State, View}, tile::PixelFormat};
    let mut model = apply_fresh(&welcome(Profile::Medium));
    feed(&mut model, &mut wire::Parser::default(), &data::scene(1, 1, &[(1, 1, 0, 0, 129, 40, 0)])).unwrap();
    let shape = Shape { width: 129, height: 40, format: PixelFormat::Rgb565, alpha: false };
    let paint = |x: i32, y: i32, out: &mut [u8]| for (x, p) in (x..).zip(out.chunks_exact_mut(2)) { p.copy_from_slice(&[((x ^ y) & 7) as u8, 0]) };
    let cell: Vec<u8> = (0..32).flat_map(|y| (0..64).flat_map(move |x| [((x ^ y) & 7) as u8, 0])).collect();
    // What the viewer has of a cell decides what the packet means.
    let from = |old: usize, raw: &[u8]| {
        let view = View { bytes: raw, stride: 128 };
        let mut encoder = Encoder::new(shape, &[1], &[(old, view)], 0, State::new(shape.format, 16), true, &paint);
        encoder.add(1, cell.clone(), 128);
        encoder.finish().body
    };
    let white = [0xFF; 4096];
    let before = model.clone();
    for old in [0, 1] {
        assert!(joint(&mut model, 2, (0, 0, 129, 32), &from(old, &white)).unwrap_err().contains("learn from"));
        assert_eq!(model, before);
    }
    let mut frame = data::tile(1, 1, 0, 0, 64, 32, 0, &white);
    frame[8..12].copy_from_slice(&2u32.to_be_bytes());
    feed(&mut model, &mut wire::Parser::default(), &frame).unwrap();
    let before = model.clone();
    assert!(joint(&mut model, 3, (0, 0, 129, 32), &from(1, &white)).is_err());
    assert_eq!(model, before);
    joint(&mut model, 3, (0, 0, 129, 32), &from(0, &white)).unwrap();
    // The cell it learned from stays, and its neighbour is new.
    for (y, row) in model.windows[&1].raw.chunks_exact(258).take(32).enumerate() {
        assert_eq!(row[..128], white[..128]);
        assert_eq!(row[128..256], cell[y * 128..][..128]);
    }
}

#[test]
fn kept_cells_come_back_in_any_window_that_has_their_kind() {
    use rdproto::history::{encode, KEEP, RECALL};
    let mut model = apply_fresh(&welcome(Profile::Medium));
    let seq = std::cell::Cell::new(0u32);
    let packet = |id: u32, epoch: u32, (w, h): (u16, u16), tag: u8, body: &[u8]| {
        let mut frame = data::tile(id, epoch, 0, 0, w, h, tag, body);
        frame[8..12].copy_from_slice(&(seq.get() + 1).to_be_bytes());
        frame
    };
    // A refused packet changes nothing, not even the sequence.
    let send = |model: &mut Model, frame: &[u8]| {
        let before = model.clone();
        let result = feed(model, &mut wire::Parser::default(), frame);
        if result.is_ok() { seq.set(seq.get() + 1) } else { assert_eq!(*model, before) }
        result
    };
    let scene = |revision: u32, windows: &[_]| data::scene(seq.get() + 1, revision, windows);
    send(&mut model, &scene(1, &[(1, 1, 0, 0, 70, 40, 0), (2, 1, 0, 0, 134, 40, 0), (3, 1, 0, 0, 70, 40, 1)])).unwrap();
    let slots = encode(&[(0, 5), (3, 8191)]);
    assert!(send(&mut model, &packet(1, 1, (70, 40), RECALL, &slots)).unwrap_err().contains("kept"), "nothing is there yet");
    assert!(send(&mut model, &packet(1, 1, (70, 40), KEEP, &slots)).unwrap_err().contains("no pixels"), "nothing was shown yet");
    for (x, y, w, h, color) in [(0, 0, 64, 32, 0x11), (64, 32, 6, 8, 0x22)] {
        let mut frame = data::tile(1, 1, x, y, w, h, 4, &[1, color, color]);
        frame[8..12].copy_from_slice(&(seq.get() + 1).to_be_bytes());
        send(&mut model, &frame).unwrap();
    }
    let before = model.windows[&1].clone();
    send(&mut model, &packet(1, 1, (70, 40), KEEP, &slots)).unwrap();
    assert_eq!(model.windows[&1], before, "keeping shows nothing");
    for body in [&slots[..1], &[&slots[..], &[1; 6]].concat(), &encode(&[(0, 5), (4, 6)])] {
        assert!(send(&mut model, &packet(1, 1, (70, 40), RECALL, body)).is_err());
    }
    // The cell at the edge is wider there, and the third window has alpha.
    assert!(send(&mut model, &packet(2, 1, (134, 40), RECALL, &encode(&[(1, 8191)]))).is_err());
    assert!(send(&mut model, &packet(3, 1, (70, 40), RECALL, &slots)).is_err());
    send(&mut model, &packet(2, 1, (134, 40), RECALL, &encode(&[(1, 5)]))).unwrap();
    // They outlive their window.
    send(&mut model, &scene(2, &[(4, 1, 0, 0, 70, 40, 0)])).unwrap();
    send(&mut model, &packet(4, 1, (70, 40), RECALL, &slots)).unwrap();
    assert_eq!(model.windows[&4].raw, before.raw);
}
