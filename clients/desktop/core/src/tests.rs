// SPDX-License-Identifier: Apache-2.0
use crate::{
    clipboard,
    model::{Applied, Model},
    protocol as wire,
    queue::{Outbox, COMMAND_INTERVAL},
    tile, Target,
};
use serde_json::json;
use std::time::{Duration, Instant};
#[allow(dead_code)]
#[path = "../tests/support/data.rs"]
mod data;
mod draw;
mod ime;
mod cursor;
mod look;
mod profile;
mod video;

fn feed(model: &mut Model, parser: &mut wire::Parser, mut input: &[u8]) -> wire::Result<()> {
    while !input.is_empty() {
        if let Some(packet) = parser.feed(&mut input)? {
            model.apply(packet)?;
        }
    }
    Ok(())
}

pub(crate) fn golden() -> Model {
    let mut model = Model::default();
    feed(&mut model, &mut wire::Parser::default(), data::GOLDEN).unwrap();
    model
}

fn lane_model() -> Model {
    let welcome = data::welcome();
    let mut value: serde_json::Value = serde_json::from_slice(&welcome[16..]).unwrap();
    value["extensions"] = json!(["lanes-v1"]);
    value["lane_token"] = json!("0123456789abcdef0123456789abcdef");
    let mut model = Model::default();
    feed(
        &mut model,
        &mut wire::Parser::default(),
        &data::frame(2, 0, value.to_string().as_bytes()),
    )
    .unwrap();
    model
}

fn lane_tile(
    model: &mut Model,
    lane: u32,
    seq: u32,
    id: u32,
    epoch: u32,
    fmt: u8,
    pixel: u8,
) -> wire::Result<Vec<(u32, u32)>> {
    let bytes = data::tile(id, epoch, 0, 0, 64, 32, fmt, &[pixel; 2048]);
    let mut packet = wire::Parser::default()
        .feed(&mut bytes.as_slice())?
        .unwrap();
    packet.seq = seq;
    model.apply_lane(lane, packet)?;
    Ok(model.lane_acks())
}

#[test]
fn welcome_tcp_congestion_is_optional_and_a_kernel_name() {
    let welcome = |field: Option<serde_json::Value>| {
        let mut value: serde_json::Value = serde_json::from_slice(&data::welcome()[16..]).unwrap();
        if let Some(field) = field {
            value["tcp_congestion"] = field;
        }
        let mut model = Model::default();
        feed(
            &mut model,
            &mut wire::Parser::default(),
            &data::frame(2, 0, value.to_string().as_bytes()),
        )
        .map(|()| model.tcp_congestion)
    };
    assert_eq!(welcome(None).unwrap(), None);
    for name in ["cubic", "bbr"] {
        assert_eq!(welcome(Some(json!(name))).unwrap().as_deref(), Some(name));
    }
    for bad in ["", "Cubic", "a b", &"x".repeat(16)] {
        assert!(welcome(Some(json!(bad))).is_err());
    }
    assert!(welcome(Some(json!(1))).is_err());
}

#[test]
fn lanes_wait_for_scene_and_decode_every_delta_in_order() {
    let mut model = lane_model();
    // Frames waiting for their SCENE aren't acknowledged until applied.
    assert_eq!(lane_tile(&mut model, 1, 1, 1, 1, 0, 1).unwrap(), []);
    assert_eq!(lane_tile(&mut model, 1, 2, 1, 1, 2, 3).unwrap(), []);
    assert_eq!(lane_tile(&mut model, 1, 3, 2, 1, 0, 9).unwrap(), []);
    assert!(model.windows.is_empty());
    feed(
        &mut model,
        &mut wire::Parser::default(),
        &data::scene(1, 1, &[(1, 1, 0, 0, 64, 32, 0), (2, 1, 64, 0, 64, 32, 0)]),
    )
    .unwrap();
    assert_eq!(model.lane_acks(), [(1, 3)]);
    assert_eq!(model.lane_acks(), []);
    assert_eq!(model.windows[&1].raw, vec![2; 2048]);
    assert_eq!(model.windows[&2].raw, vec![9; 2048]);
    assert_eq!(model.media_frames, 4);
    model
        .snapshot(|frame| {
            assert_eq!(
                *frame.media_sequences,
                [(0, 1), (1, 3)].into_iter().collect()
            );
            assert_eq!(
                frame
                    .media_sequences
                    .values()
                    .map(|&n| u64::from(n))
                    .sum::<u64>(),
                frame.media_frames
            );
        })
        .unwrap();
    assert!(lane_tile(&mut model, 1, 5, 1, 1, 0, 8)
        .unwrap_err()
        .contains("sequence"));
}

#[test]
fn nothing_of_a_dropped_lane_applies_after_a_newer_frame() {
    let scene = data::scene(1, 1, &[(1, 1, 0, 0, 64, 32, 0), (2, 1, 64, 0, 64, 32, 0)]);
    let show = |model: &mut Model| feed(model, &mut wire::Parser::default(), &scene).unwrap();
    // The spare's first frame ends the lane before it.
    let mut model = lane_model();
    lane_tile(&mut model, 1, 1, 1, 1, 0, 1).unwrap();
    lane_tile(&mut model, 2, 1, 2, 1, 0, 9).unwrap();
    show(&mut model);
    assert_eq!((model.windows[&1].raw[0], model.windows[&2].raw[0]), (0, 9));
    // So does the host's word, though not that of a lane before.
    let mut model = lane_model();
    lane_tile(&mut model, 2, 1, 1, 1, 0, 1).unwrap();
    for (closed, shown) in [(1, 1), (2, 0)] {
        let mut model = model.clone();
        feed(&mut model, &mut wire::Parser::default(), &data::frame(wire::LANE, 0, json!({ "closed": closed }).to_string().as_bytes())).unwrap();
        show(&mut model);
        assert_eq!(model.windows[&1].raw[0], shown);
    }
}

#[test]
fn lanes_acknowledge_stale_epochs_and_destroyed_windows_without_changing_pixels() {
    let mut model = lane_model();
    feed(
        &mut model,
        &mut wire::Parser::default(),
        &data::scene(1, 1, &[(1, 1, 0, 0, 64, 32, 0)]),
    )
    .unwrap();
    assert_eq!(lane_tile(&mut model, 1, 1, 1, 1, 0, 1).unwrap(), [(1, 1)]);
    // Epoch 2 waits for its SCENE: the acknowledgement stops before it.
    assert_eq!(lane_tile(&mut model, 1, 2, 1, 2, 0, 2).unwrap(), []);
    assert_eq!(model.windows[&1].raw, vec![1; 2048]);
    feed(
        &mut model,
        &mut wire::Parser::default(),
        &data::scene(2, 2, &[(1, 2, 0, 0, 64, 32, 0)]),
    )
    .unwrap();
    assert_eq!(model.lane_acks(), [(1, 2)]);
    assert_eq!(model.windows[&1].raw, vec![2; 2048]);
    assert_eq!(lane_tile(&mut model, 1, 3, 1, 1, 0, 8).unwrap(), [(1, 3)]);
    assert_eq!(model.windows[&1].raw, vec![2; 2048]);
    feed(
        &mut model,
        &mut wire::Parser::default(),
        &data::scene(3, 3, &[]),
    )
    .unwrap();
    assert_eq!(lane_tile(&mut model, 1, 4, 1, 2, 0, 9).unwrap(), [(1, 4)]);
    assert!(model.windows.is_empty());
}

#[test]
fn lanes_bound_frames_ahead_of_scene_to_four_mib() {
    let mut model = lane_model();
    let count = (4 * 1024 * 1024 / (17 + 2048)) as u32;
    for seq in 1..=count {
        lane_tile(&mut model, 1, seq, 1, 1, 0, 1).unwrap();
    }
    assert!(lane_tile(&mut model, 1, count + 1, 1, 1, 0, 1)
        .unwrap_err()
        .contains("ahead of their SCENE"));
    assert!(model.windows.is_empty());
}

#[test]
fn lanes_acknowledgements_keep_independent_sequences_on_control() {
    let now = Instant::now();
    let mut out = Outbox::new(now);
    out.acknowledge(8).unwrap();
    out.acknowledge_lane(1, 5);
    out.acknowledge_lane(2, 2);
    out.acknowledge_lane(1, 3);
    for (lane, seq) in [(Some(1), 5), (Some(2), 2), (None, 8)] {
        let bytes = out.take(now, 7).unwrap().unwrap().bytes;
        let packet = wire::Parser::default()
            .feed(&mut bytes.as_slice())
            .unwrap()
            .unwrap();
        assert_eq!((packet.kind, packet.seq), (wire::APPLIED, seq));
        let payload = wire::object(&packet.payload).unwrap();
        assert_eq!(payload["generation"], 7);
        assert_eq!(payload["lane"].as_u64(), lane);
    }
    assert_eq!(out.len(), 0);
}

#[test]
fn golden_whole_bytewise_and_random_chunks() {
    for method in 0..3 {
        let mut model = Model::default();
        let mut parser = wire::Parser::default();
        let mut pos = 0;
        let mut seed = 0x12345678u32;
        while pos < data::GOLDEN.len() {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let n = match method {
                0 => data::GOLDEN.len(),
                1 => 1,
                _ => 1 + seed as usize % 503,
            };
            let end = (pos + n).min(data::GOLDEN.len());
            feed(&mut model, &mut parser, &data::GOLDEN[pos..end]).unwrap();
            pos = end;
        }
        assert_eq!(model.media_frames, 16);
        assert!(!parser.is_partial());
        model
            .frame(|frame| {
                assert_eq!(frame.bgra, data::BGRA);
                assert_eq!(
                    (frame.width, frame.height, frame.stride, frame.media_frames),
                    (320, 200, 1280, 16)
                );
                assert_eq!(
                    frame.dirty,
                    Some(crate::Rect {
                        x: 0,
                        y: 0,
                        width: 320,
                        height: 200
                    })
                );
            })
            .unwrap();
        for (id, expected) in [
            (
                1,
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../apple/Tests/RDCoreTests/Fixtures/window1.raw"
                ))
                .as_slice(),
            ),
            (
                2,
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../apple/Tests/RDCoreTests/Fixtures/window2.raw"
                ))
                .as_slice(),
            ),
            (
                3,
                include_bytes!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../apple/Tests/RDCoreTests/Fixtures/window3.raw"
                ))
                .as_slice(),
            ),
        ] {
            assert_eq!(model.windows[&id].raw, expected);
        }
        model.frame(|f| assert_eq!(f.dirty, None)).unwrap();
    }
}

#[test]
fn golden_composed_after_every_message_matches_full_composition() {
    let mut model = Model::default();
    let mut parser = wire::Parser::default();
    let mut input = data::GOLDEN;
    let mut scenes = 0;
    while let Some(packet) = parser.feed(&mut input).unwrap() {
        if packet.kind == wire::SCENE {
            scenes += 1;
        }
        model.apply(packet).unwrap();
        let pixels = model.frame(|f| f.bgra.to_vec()).unwrap();
        let mut full = Model::default();
        feed(
            &mut full,
            &mut wire::Parser::default(),
            &data::GOLDEN[..data::GOLDEN.len() - input.len()],
        )
        .unwrap();
        full.frame(|f| assert_eq!(pixels, f.bgra)).unwrap();
        if input.is_empty() {
            break;
        }
    }
    assert_eq!(scenes, 3); // Includes the fixture's move and restack.
    model.frame(|f| assert_eq!(f.bgra, data::BGRA)).unwrap();
}

/// The golden stream with resize-v1, and a DESKTOP after each SCENE.
fn resized_golden() -> Vec<u8> {
    let welcome = data::welcome();
    let mut value: serde_json::Value = serde_json::from_slice(&welcome[16..]).unwrap();
    value["extensions"] = json!(["resize-v1"]);
    let mut stream = data::frame(2, 0, &serde_json::to_vec(&value).unwrap());
    let mut sizes = [(640, 480), (400, 240), (320, 200)].into_iter();
    let mut parser = wire::Parser::default();
    let mut input = &data::GOLDEN[welcome.len()..];
    while let Some(p) = parser.feed(&mut input).unwrap() {
        stream.extend(wire::frame(p.kind, p.seq, &p.payload).unwrap());
        if p.kind == wire::SCENE {
            let (width, height) = sizes.next().unwrap();
            let desktop = json!({"generation":7,"width":width,"height":height,"scale":1});
            stream.extend(data::frame(17, 0, desktop.to_string().as_bytes()));
        }
    }
    stream
}

#[test]
fn desktop_between_scenes_keeps_window_caches_and_matches_a_full_replay() {
    let stream = resized_golden();
    let mut model = Model::default();
    let mut parser = wire::Parser::default();
    let mut input = stream.as_slice();
    let mut sizes = vec![];
    while let Some(packet) = parser.feed(&mut input).unwrap() {
        model.apply(packet).unwrap();
        let (pixels, size) = model
            .frame(|f| (f.bgra.to_vec(), (f.width, f.height)))
            .unwrap();
        sizes.push(size);
        let mut full = Model::default();
        feed(
            &mut full,
            &mut wire::Parser::default(),
            &stream[..stream.len() - input.len()],
        )
        .unwrap();
        full.frame(|f| assert_eq!(pixels, f.bgra)).unwrap();
    }
    for size in [(640, 480), (400, 240), (320, 200)] {
        assert!(sizes.contains(&size));
    }
    let golden = golden();
    assert_eq!(model.media_frames, 16);
    for (id, window) in &golden.windows {
        assert_eq!(model.windows[id].raw, window.raw);
    }
    model.frame(|f| assert_eq!(f.bgra, data::BGRA)).unwrap();
}

#[test]
fn desktop_requires_resize_v1_generation_and_canvas_ranges() {
    let desktop = |value: serde_json::Value| wire::Packet {
        kind: wire::DESKTOP,
        seq: 0,
        payload: value.to_string().into_bytes(),
    };
    let ok = json!({"generation":7,"width":640,"height":480,"scale":1});
    let mut model = Model::default();
    assert!(model.apply(desktop(ok.clone())).is_err());
    let mut model = golden();
    let before = model.clone();
    assert!(
        model.apply(desktop(ok.clone())).is_err(),
        "without resize-v1"
    );
    assert_eq!(model, before);
    model.resize = true;
    for (key, value) in [
        ("generation", json!(8)),
        ("width", json!(319)),
        ("width", json!(3841)),
        ("height", json!(199)),
        ("height", json!(2161)),
        ("scale", json!(3)),
        ("scale", json!(null)),
    ] {
        let mut bad = ok.clone();
        bad[key] = value;
        let before = model.clone();
        assert!(model.apply(desktop(bad)).is_err(), "{key}");
        assert_eq!(model, before);
    }
    assert_eq!(model.apply(desktop(ok)).unwrap(), Applied::Other);
    assert_eq!((model.width, model.height), (640, 480));
}

#[test]
fn welcome_timeout_allows_time_for_askpass() {
    let mut target = Target::new("host");
    assert_eq!(target.welcome_timeout(), Duration::from_secs(30));
    target.askpass = Some("rdeclient".into());
    assert_eq!(target.welcome_timeout(), Duration::from_secs(120));
}

#[test]
fn all_lz4_fixture_cases() {
    let cases: serde_json::Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../apple/Tests/RDCoreTests/Fixtures/lz4.json"
    )))
    .unwrap();
    assert_eq!(cases.as_array().unwrap().len(), 1024);
    for case in cases.as_array().unwrap() {
        let raw = clipboard::decode_base64(case["source"].as_str().unwrap()).unwrap();
        let encoded = clipboard::decode_base64(case["lz4"].as_str().unwrap()).unwrap();
        assert_eq!(tile::decode(1, &encoded, raw.len(), None, 1).unwrap(), raw);
    }
}

#[test]
fn malformed_frames_leave_model_unchanged() {
    for case in data::bad_cases() {
        let mut model = golden();
        let mut parser = wire::Parser::default();
        feed(&mut model, &mut parser, &case.prefix).unwrap();
        model.frame(|_| ());
        let before = model.clone();
        let error = feed(&mut model, &mut parser, &case.bad).unwrap_err();
        assert!(!error.is_empty(), "{}", case.name);
        assert_eq!(model, before, "{}", case.name);
    }
}

#[test]
fn takeover_requires_a_positive_generation_before_welcome() {
    let mut model = Model::default();
    let before = model.clone();
    let reply = |seq, value: serde_json::Value| wire::Packet {
        kind: wire::REPLY, seq, payload: serde_json::to_vec(&value).unwrap(),
    };
    for bad in [json!(0), json!(-1), json!(true), json!("42"), json!(null)] {
        assert!(model.apply(reply(0, json!({"takeover":bad,"attached":true}))).is_err());
    }
    assert!(model.apply(reply(1, json!({"takeover":42,"attached":true}))).is_err());
    assert_eq!(model.apply(reply(0, json!({"takeover":42,"attached":true}))).unwrap(),
        Applied::Existing { generation: 42, attached: true });
    assert_eq!(model.apply(reply(0, json!({"takeover":0,"attached":false}))).unwrap(),
        Applied::Existing { generation: 0, attached: false });
    assert_eq!(model, before);
}

#[test]
fn welcome_validation_and_media_before_welcome() {
    let welcome = data::welcome();
    let original: serde_json::Value = serde_json::from_slice(&welcome[16..]).unwrap();
    for (key, value) in [
        ("generation", json!(0)),
        ("width", json!(319)),
        ("width", json!(3841)),
        ("height", json!(199)),
        ("height", json!(2161)),
        ("render_mode", json!("desktop-v1")),
        ("render_mode", json!("windows-v2")),
        ("pixel_format", json!("BGRA")),
        ("window_tile", json!([64, 64])),
        ("window_cache_bytes", json!(0)),
    ] {
        let mut v = original.clone();
        v[key] = value;
        let mut model = Model::default();
        assert!(model
            .apply(wire::Packet {
                kind: 2,
                seq: 0,
                payload: serde_json::to_vec(&v).unwrap()
            })
            .is_err());
        assert_eq!(model, Model::default());
    }
    let mut model = Model::default();
    assert!(feed(
        &mut model,
        &mut wire::Parser::default(),
        &data::scene(1, 1, &[])
    )
    .is_err());
    assert_eq!(model, Model::default());
}

#[test]
fn negotiated_cache_uses_smaller_limit() {
    for echoed in [16, 96, 512] {
        let mut welcome: serde_json::Value =
            serde_json::from_slice(&data::welcome()[16..]).unwrap();
        welcome["window_cache_bytes"] = json!(echoed * 1024 * 1024);
        let mut model = Model::default();
        model
            .apply(wire::Packet {
                kind: 2,
                seq: 0,
                payload: serde_json::to_vec(&welcome).unwrap(),
            })
            .unwrap();
        let large = data::scene(1, 1, &[(1, 1, 0, 0, 8192, 6144, 0)]);
        assert!(feed(&mut model, &mut wire::Parser::default(), &large).is_err());
        if echoed == 16 {
            assert!(feed(
                &mut model,
                &mut wire::Parser::default(),
                &data::scene(1, 1, &[(1, 1, 0, 0, 2048, 2048, 0)])
            )
            .is_err());
        }
    }
}

#[test]
fn pacing_negotiation_preserves_ordered_canonical_decode() {
    let welcome = data::welcome();
    let mut value: serde_json::Value = serde_json::from_slice(&welcome[16..]).unwrap();
    value["extensions"] = json!(["pacing-v1"]);
    value["credit_bytes"] = json!(4194304);
    let mut model = Model::default();
    assert_eq!(
        model
            .apply(wire::Packet {
                kind: wire::WELCOME,
                seq: 0,
                payload: serde_json::to_vec(&value).unwrap(),
            })
            .unwrap(),
        Applied::Welcome
    );
    let mut parser = wire::Parser::default();
    let mut bytes = &data::GOLDEN[welcome.len()..];
    let mut acknowledged = Vec::new();
    while let Some(packet) = parser.feed(&mut bytes).unwrap() {
        if let Applied::Media(sequence) = model.apply(packet).unwrap() {
            acknowledged.push(sequence);
        }
        if bytes.is_empty() {
            break;
        }
    }
    assert_eq!(acknowledged, (1..=16).collect::<Vec<_>>());
    assert_eq!(model, golden());
}

#[test]
fn geometry_resize_and_destroy_keep_canonical_storage_separate() {
    let mut model = golden();
    model.frame(|_| ());
    let bases: Vec<_> = model
        .windows
        .iter()
        .map(|(id, w)| (*id, w.raw.clone()))
        .collect();
    let mut entries = data::ENTRIES;
    entries[1].2 = 100;
    entries[1].3 = 90;
    feed(
        &mut model,
        &mut wire::Parser::default(),
        &data::scene(17, 4, &entries),
    )
    .unwrap();
    model.frame(|f| assert!(f.dirty.is_some()));
    for (id, raw) in bases {
        assert_eq!(model.windows[&id].raw, raw);
    }
    entries[1].1 = 2;
    entries[1].4 = 64;
    entries[1].5 = 32;
    feed(
        &mut model,
        &mut wire::Parser::default(),
        &data::scene(18, 5, &entries),
    )
    .unwrap();
    assert_eq!(model.windows[&1].raw, vec![0; 2048]);
    let mut bad = data::tile(1, 2, 0, 0, 64, 32, 2, &vec![0; 2048]);
    bad[8..12].copy_from_slice(&19u32.to_be_bytes());
    assert!(feed(&mut model, &mut wire::Parser::default(), &bad).is_err());
    feed(
        &mut model,
        &mut wire::Parser::default(),
        &data::scene(19, 6, &[]),
    )
    .unwrap();
    let mut empty = Model::default();
    feed(&mut empty, &mut wire::Parser::default(), &data::welcome()).unwrap();
    let wallpaper = empty.frame(|f| f.bgra.to_vec()).unwrap();
    model.frame(|f| assert_eq!(f.bgra, wallpaper));
    assert!(model.windows.is_empty());
}

#[test]
fn premultiplied_expansion_clamps_and_composition_preserves_bases() {
    for q in 0..=255u8 {
        for alpha in [0, 1, 127, 128, 254, 255] {
            let p = tile::expand(&[q, alpha], true, tile::PixelFormat::Rgb332);
            assert_eq!(p[3], alpha);
            assert!(p[..3].iter().all(|c| *c <= alpha));
        }
    }
    let mut model = golden();
    let before = model.windows.clone();
    model.frame(|_| ());
    assert_eq!(model.windows, before);
}

#[test]
fn clipboard_chunks_are_bounded_transactional_utf8() {
    let mut clip = clipboard::Clipboard::default();
    clip.apply(
        &json!({"generation":7,"id":1,"offset":0,"total":3,"b64":"4g=="}),
        7,
    )
    .unwrap();
    let before = clip.clone();
    for v in [
        json!({"generation":8,"text":"x"}),
        json!({"generation":7,"text":"\0"}),
        json!({"generation":7,"id":2,"offset":1,"total":3,"b64":"gqw="}),
        json!({"generation":7,"id":1,"offset":2,"total":3,"b64":"gqw="}),
        json!({"generation":7,"id":1,"offset":1,"total":3,"b64":"***="}),
        json!({"generation":7,"id":1,"offset":1,"total":3,"b64":"YWJj"}),
        json!({"generation":7,"id":1,"offset":0,"total":65537,"b64":""}),
    ] {
        assert!(clip.apply(&v, 7).is_err());
        assert_eq!(clip, before);
    }
    clip.apply(
        &json!({"generation":7,"id":1,"offset":1,"total":3,"b64":"gqw="}),
        7,
    )
    .unwrap();
    assert_eq!(clip.text.as_deref(), Some("€"));
    clip.apply(
        &json!({"generation":7,"id":2,"offset":0,"total":0,"b64":""}),
        7,
    )
    .unwrap();
    assert_eq!(clip.text.as_deref(), Some(""));
}

#[test]
fn malformed_base64_and_lz4_are_rejected() {
    for text in ["a", "a===", "AA=A", "AB==", "AAB=", "AAAA====", "$$$$"] {
        assert!(clipboard::decode_base64(text).is_err(), "{text}");
    }
    for data in [
        &[][..],
        &[0x0f, 0, 0, 255][..],
        &[0xff, 255][..],
        &[0x10, 1][..],
    ] {
        assert!(tile::decode(1, data, 4096, None, 2).is_err());
    }
}

#[test]
fn applied_and_moves_coalesce_without_crossing_transitions() {
    let now = Instant::now();
    let mut queue = Outbox::new(now);
    for sequence in 1..=16 {
        queue.acknowledge(sequence).unwrap();
    }
    queue
        .command(7, json!({"op":"pointer","x":1}), true)
        .unwrap();
    queue
        .command(7, json!({"op":"pointer","x":2}), true)
        .unwrap();
    queue
        .command(7, json!({"op":"key","key":30,"state":1}), false)
        .unwrap();
    queue
        .command(7, json!({"op":"pointer","x":3}), true)
        .unwrap();
    queue
        .command(7, json!({"op":"key","key":30,"state":0}), false)
        .unwrap();
    assert_eq!(queue.len(), 5);
    let ack = queue.take(now, 7).unwrap().unwrap().bytes;
    assert_eq!((ack[5], wire::u32_at(&ack, 8)), (4, 16));
    let mut values = vec![];
    for i in 0..4 {
        let bytes = queue
            .take(now + COMMAND_INTERVAL * i, 7)
            .unwrap()
            .unwrap()
            .bytes;
        values.push(wire::object(&bytes[16..]).unwrap());
    }
    assert_eq!(values[0]["x"], 2);
    assert_eq!(values[1]["state"], 1);
    assert_eq!(values[2]["x"], 3);
    assert_eq!(values[3]["state"], 0);
}

#[test]
fn command_rate_and_ack_priority() {
    let start = Instant::now();
    let mut queue = Outbox::new(start);
    for _ in 0..400 {
        queue.command(7, json!({"op":"refresh"}), false).unwrap();
    }
    let mut count = 0;
    for ms in 0..1000 {
        if queue
            .take(start + Duration::from_millis(ms), 7)
            .unwrap()
            .is_some()
        {
            count += 1;
        }
    }
    assert_eq!(count, 200);
    queue.acknowledge(16).unwrap();
    assert_eq!(
        queue
            .take(start + Duration::from_millis(999), 7)
            .unwrap()
            .unwrap()
            .bytes[5],
        4
    );
}

#[test]
fn output_queue_limit_includes_pending_ack() {
    let mut queue = Outbox::new(Instant::now());
    queue.acknowledge(1).unwrap();
    for _ in 0..1023 {
        queue.command(7, json!({"op":"refresh"}), false).unwrap();
    }
    queue.acknowledge(2).unwrap();
    assert_eq!(queue.len(), 1024);
    assert!(queue
        .command(7, json!({"op":"refresh"}), false)
        .unwrap_err()
        .contains("1024"));
    let mut queue = Outbox::new(Instant::now());
    for _ in 0..1024 {
        queue.command(7, json!({"op":"refresh"}), false).unwrap();
    }
    assert!(queue.acknowledge(1).is_err());
}

#[test]
fn ssh_arguments_and_askpass_environment_are_literal() {
    let mut target = Target::new("user@host");
    target.port = Some(2222);
    target.identity = Some("key with spaces".into());
    target.ssh_config = Some("config file".into());
    let command = target.command().unwrap();
    let args: Vec<_> = command
        .get_args()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        args,
        vec![
            "-T",
            "-a",
            "-x",
            "-S",
            "none",
            "-o",
            "Compression=no",
            "-o",
            "ConnectTimeout=15",
            "-o",
            "ServerAliveInterval=10",
            "-o",
            "ServerAliveCountMax=3",
            "-o",
            "BatchMode=yes",
            "-F",
            "config file",
            "-p",
            "2222",
            "-i",
            "key with spaces",
            "-o",
            "IdentitiesOnly=yes",
            "-s",
            "--",
            "user@host",
            "rdehost"
        ]
    );
    target.remote_command = Some("/path with spaces/rdehost serve-stdio".into());
    target.askpass = Some("/my client".into());
    let command = target.command().unwrap();
    let args: Vec<_> = command
        .get_args()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        args.last().unwrap(),
        "/path with spaces/rdehost serve-stdio"
    );
    assert!(!args.iter().any(|s| s == "BatchMode=yes"));
    let env: std::collections::BTreeMap<_, _> = command
        .get_envs()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.unwrap().to_string_lossy().into_owned(),
            )
        })
        .collect();
    assert_eq!(env["SSH_ASKPASS"], "/my client");
    assert_eq!(env["SSH_ASKPASS_REQUIRE"], "force");
    assert_eq!(env["RDECLIENT_ASKPASS"], "1");
    for value in ["-oProxyCommand=bad", "", "a\0b"] {
        assert!(Target::new(value).command().is_err());
    }
}

#[test]
fn target_bandwidth_range_matches_server_bounds() {
    let mut target = Target::new("fixture");
    assert_eq!(target.max_bps, 10_000_000);
    assert_eq!(target.profile, crate::Profile::Medium);
    for rate in [4096, 524_288, 10_000_000] {
        target.max_bps = rate;
        assert!(target.command().is_ok());
    }
    for rate in [0, 4095, 10_000_001, u32::MAX] {
        target.max_bps = rate;
        assert_eq!(
            target.command().unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput
        );
    }
}

#[test]
fn hello_is_exact_and_revocation_keeps_last_frame() {
    assert_eq!(
        wire::object(&wire::hello(&Target::new("fixture"))[16..]).unwrap(),
        json!({"version":1,"action":"attach","max_bps":10000000,"profile":"medium",
        "credit_bytes":4194304,"render_mode":"windows-v1","window_cache_bytes":201326592,
        "extensions":["wheel-v1","keymap-v1","repeat-v1","resize-v1","pacing-v1","lanes-v1","draw-v1","ime-v1","cursor-v1","chrome-v1","profile-v1","vp8-v1"],
        "draw_font":rddraw::ART_SHA256,"keyboard":{"layout":"us","variant":"","model":"pc105","options":""}})
    );
    // A window's size is clamped to the ranges and rounded down to even numbers.
    for ((width, height), expected) in [
        ((1001, 777), (1000, 776)),
        ((100, 9999), (640, 2160)),
        ((5000, 481), (3840, 480)),
    ] {
        let size = crate::DesktopSize::fit(width, height);
        let mut target = Target::new("fixture");
        target.desktop_size = Some(size);
        assert_eq!(
            wire::object(&wire::hello(&target)[16..])
                .unwrap()["desktop_size"],
            json!({"width":expected.0,"height":expected.1,"scale":1})
        );
    }
    let mut model = golden();
    let before = model.clone();
    assert_eq!(
        model
            .apply(wire::Packet {
                kind: 7,
                seq: 0,
                payload: br#"{"reason":"replaced_by_new_login"}"#.to_vec()
            })
            .unwrap(),
        Applied::Revoked("replaced_by_new_login".into())
    );
    assert_eq!(model, before);
}

#[test]
fn file_prompts_require_negotiation_current_generation_and_fresh_ids() {
    let packet = |seq: u32, op: &str, generation: u64| wire::Packet {
        kind: wire::FILE,
        seq,
        payload: json!({"generation":generation,"op":op,"path":"/remote"}).to_string().into_bytes(),
    };
    for (ask, grant) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut model = Model::default();
        model.files = ask;
        let mut welcome = wire::object(&data::welcome()[16..]).unwrap();
        if grant {
            welcome["extensions"] = json!([rdproto::files::EXTENSION]);
        }
        let frame = wire::message(wire::WELCOME, 0, welcome).unwrap();
        assert!(model.apply(packet(1, "upload", 0)).is_err());
        feed(&mut model, &mut wire::Parser::default(), &frame).unwrap();
        assert!(model.apply(packet(0, "upload", 7)).is_err());
        assert!(model.apply(packet(2, "upload", 6)).is_err());
        let result = model.apply(packet(2, "upload", 7));
        if ask && grant {
            assert!(matches!(result, Ok(Applied::FileOffer(_))));
            assert!(model.apply(packet(2, "upload", 7)).is_err());
            assert!(model.apply(packet(1, "download", 7)).is_err());
            assert_eq!(model.apply(packet(2, "cancel", 7)), Ok(Applied::FileCancel(2)));
            assert!(model.apply(packet(2, "download", 7)).is_err());
        } else {
            assert!(result.is_err());
        }
    }
}

#[test]
fn only_enabled_interactive_clients_can_share_the_native_clipboard() {
    for (interactive, allowed) in [(false, true), (true, false), (true, true)] {
        let mut target = Target::new("host");
        target.clipboard = allowed;
        if interactive {
            target.askpass = Some("client".into());
        }
        let hello = wire::object(&wire::hello(&target)[16..]).unwrap();
        for extension in [wire::CLIPBOARD_EXTENSION, rdproto::files::EXTENSION] {
            assert_eq!(hello["extensions"].as_array().unwrap().contains(&json!(extension)), interactive && allowed);
        }
    }

    for (ask, grant) in [(true, false), (false, true), (true, true)] {
        let mut m = Model::default();
        m.sharing = ask.then(clipboard::Sharing::default);
        let mut welcome = wire::object(&data::welcome()[16..]).unwrap();
        if grant {
            welcome["extensions"] = json!([wire::CLIPBOARD_EXTENSION]);
        }
        let mut parser = wire::Parser::default();
        feed(&mut m, &mut parser, &wire::message(wire::WELCOME, 0, welcome).unwrap()).unwrap();
        let reply = json!({"generation":7,"version":0,"text":"host"});
        feed(&mut m, &mut parser, &wire::message(wire::CLIPBOARD, 0, reply.clone()).unwrap()).unwrap();
        assert_eq!(m.clipboard.text.as_deref(), Some("host"));
        assert!(m.sharing.as_mut().and_then(|s| s.action()).is_none());
        let frame = wire::message(wire::CLIPBOARD, wire::CLIPBOARD_COPY, reply).unwrap();
        assert_eq!(feed(&mut m, &mut parser, &frame).is_ok(), ask && grant);
        let expected = (ask && grant).then(|| clipboard::ClipboardAction::Copy("host".into()));
        assert_eq!(m.sharing.as_mut().and_then(|s| s.action()), expected);
    }
}
