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

#[test]
fn sparse_patch_is_transactional_and_missing_cells_stay_unseen() {
    use rdproto::patch;
    let mut model = Model::default();
    apply(&mut model, &welcome(Profile::Medium)).unwrap();
    feed(&mut model, &mut wire::Parser::default(), &data::scene(1, 1, &[(1, 1, 0, 0, 129, 32, 1)])).unwrap();
    let mut block = patch::Patch::new(129, 32, 3);
    assert!(block.add(0, 0, &[123; 6144]));
    assert!(block.add(128, 0, &[57; 96]));
    let encoded = block.encode().unwrap();
    let send = |m: &mut Model, seq: u32, x, w, tag, bytes: &[u8]| {
        let mut frame = data::tile(1, 1, x, 0, w, 32, tag, bytes);
        frame[8..12].copy_from_slice(&seq.to_be_bytes());
        feed(m, &mut wire::Parser::default(), &frame)
    };
    let before = model.clone();
    for width in [0, 61, 127, 130, 65535] {
        assert!(send(&mut model, 2, 0, width, patch::TAG, &encoded).is_err());
        assert_eq!(model, before);
    }
    assert!(send(&mut model, 2, 0, 129, patch::TAG, &encoded[..encoded.len()-1]).is_err());
    assert_eq!(model, before);
    send(&mut model, 2, 0, 129, patch::TAG, &encoded).unwrap();
    let before = model.clone();
    assert!(send(&mut model, 3, 64, 64, 2, &[0; 6144]).is_err());
    assert_eq!(model, before);
    send(&mut model, 3, 128, 1, 2, &[1; 96]).unwrap();
    for row in model.windows[&1].raw.chunks_exact(129 * 3) {
        assert_eq!(row[..64*3], [123; 64*3]);
        assert_eq!(row[128*3..], [56; 3]);
    }
}

#[test]
fn borrowed_patterns_read_only_valid_cells_from_the_pre_patch_window() {
    use rdproto::patch;
    let mut model = Model::default();
    apply(&mut model, &welcome(Profile::Medium)).unwrap();
    feed(&mut model, &mut wire::Parser::default(), &data::scene(1, 1, &[(1, 1, 0, 0, 128, 32, 0)])).unwrap();
    let mut first = data::tile(1, 1, 0, 0, 64, 32, 4, &[1, 31, 0]);
    first[8..12].copy_from_slice(&2u32.to_be_bytes());
    feed(&mut model, &mut wire::Parser::default(), &first).unwrap();
    let mut patch = patch::Patch::new(128, 32, 2);
    assert!(patch.add(0, 0, &[0; 4096]));
    let mut pixels = vec![0; 4096];
    for y in 0..10 {
        for x in 0..8 {
            pixels[2 * (y * 64 + x)] = 31;
        }
    }
    assert!(patch.add(64, 0, &pixels));
    let send = |m: &mut Model, x| {
        let bytes = patch.patterns(|_, _, _, _, _| Some((x, 0))).unwrap();
        let mut frame = data::tile(1, 1, 0, 0, 128, 32, patch::pattern::TAG, &bytes);
        frame[8..12].copy_from_slice(&3u32.to_be_bytes());
        feed(m, &mut wire::Parser::default(), &frame)
    };
    let before = model.clone();
    for x in [60, 64, 127, u16::MAX] {
        assert!(send(&mut model, x).is_err());
        assert_eq!(model, before);
    }
    send(&mut model, 0).unwrap();
    for (y, row) in model.windows[&1].raw.chunks_exact(256).enumerate() {
        assert_eq!(row[..128], [0; 128]);
        assert_eq!(&row[128..], &pixels[128*y..128*(y+1)]);
    }
}
