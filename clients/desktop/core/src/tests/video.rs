// SPDX-License-Identifier: Apache-2.0
use super::{data, feed};
use crate::{
    model::{video::Reader, Model},
    protocol as wire, Target,
};
use rdproto::video::{self, Region, Stream};
use serde_json::json;

fn model(enabled: bool, accepted: bool) -> Model {
    let mut model = Model::default();
    model.vp8 = enabled;
    let mut value = wire::object(&data::welcome()[16..]).unwrap();
    value["extensions"] = if accepted {
        json!(["lanes-v1", video::EXTENSION])
    } else {
        json!(["lanes-v1"])
    };
    value["lane_token"] = json!("0123456789abcdef0123456789abcdef");
    let mut parser = wire::Parser::default();
    feed(
        &mut model,
        &mut parser,
        &wire::message(wire::WELCOME, 0, value).unwrap(),
    )
    .unwrap();
    feed(
        &mut model,
        &mut parser,
        &data::scene(1, 1, &[(1, 1, 0, 0, 128, 96, 0)]),
    )
    .unwrap();
    model
}

fn region() -> Region {
    Region {
        stream: Stream {
            window: 1,
            epoch: 1,
            generation: 1,
        },
        x: 0,
        y: 0,
        width: 128,
        height: 96,
        coded: (128, 96),
    }
}

fn data_packet(r: Region, seq: u32, offset: usize) -> wire::Packet {
    wire::Packet {
        kind: video::DATA,
        seq,
        payload: r.fragment(1, &[0; 20], offset, 10).unwrap(),
    }
}

#[test]
fn optional_video_requires_both_peers_and_defaults_to_enabled() {
    let mut target = Target::new("test");
    assert!(target.vp8);
    for enabled in [true, false] {
        target.vp8 = enabled;
        let hello = wire::object(&wire::hello(&target)[16..]).unwrap();
        assert_eq!(
            hello["extensions"]
                .as_array()
                .unwrap()
                .contains(&json!(video::EXTENSION)),
            enabled
        );
        for accepted in [true, false] {
            let mut m = model(enabled, accepted);
            let before = m.clone();
            let result = Reader::default().push(&mut m, 0, data_packet(region(), 2, 0));
            assert_eq!(result.is_ok(), enabled && accepted);
            if result.is_err() {
                assert_eq!(m, before);
            }
        }
    }
}

#[test]
fn reject_gaps_overlaps_bad_dimensions_and_an_unsolicited_second_stream() {
    for index in 0..10 {
        let mut m = model(true, true);
        let mut reader = Reader::default();
        reader.push(&mut m, 1, data_packet(region(), 1, 0)).unwrap();
        assert_eq!(m.lane_acks(), [(1, 1)]);
        let mut bad = data_packet(region(), 2, 10);
        match index {
            0 => bad.seq = 3,
            1 => bad.payload[35] = 9,
            2 => bad.payload[31] = 21,
            3 => bad.payload[15] = 2,
            4 => bad.payload[11] = 2,
            5 => bad.payload[17] = 1,
            6 => bad.payload[21] = 192,
            7 => bad.payload[25] = 32,
            8 => bad.payload[28..32].copy_from_slice(&u32::MAX.to_be_bytes()),
            _ => bad.payload[7] = 2,
        }
        let before = m.clone();
        assert!(reader.push(&mut m, 1, bad).is_err());
        assert_eq!(m, before);
        assert!(m.lane_acks().is_empty());
    }
}

#[test]
fn invalid_or_retired_predictions_never_reach_the_canvas() {
    let mut m = model(true, true);
    let mut reader = Reader::default();
    let old = m.snapshot(|f| f.bgra.to_vec()).unwrap();
    reader.push(&mut m, 1, data_packet(region(), 1, 0)).unwrap();
    let pending = reader
        .push(&mut m, 1, data_packet(region(), 2, 10))
        .unwrap()
        .unwrap();
    assert_eq!(m.lane_acks(), [(1, 1)]);
    let pixels = reader.decode();
    assert!(pixels.is_err());
    assert!(pending.finish(&mut m, pixels).is_err());
    assert_eq!(old, m.snapshot(|f| f.bgra.to_vec()).unwrap());
    assert!(m.lane_acks().is_empty());
}

#[test]
fn resize_during_decode_drops_the_old_picture_and_consumes_its_sequence() {
    let mut m = model(true, true);
    let mut reader = Reader::default();
    reader.push(&mut m, 1, data_packet(region(), 1, 0)).unwrap();
    let pending = reader
        .push(&mut m, 1, data_packet(region(), 2, 10))
        .unwrap()
        .unwrap();
    feed(
        &mut m,
        &mut Default::default(),
        &data::scene(2, 2, &[(1, 2, 0, 0, 96, 64, 0)]),
    )
    .unwrap();
    let before = m.snapshot(|f| f.bgra.to_vec()).unwrap();
    pending.finish(&mut m, Ok(vec![1; 128 * 96 * 4])).unwrap();
    assert_eq!(m.lane_acks(), [(1, 2)]);
    assert_eq!(before, m.snapshot(|f| f.bgra.to_vec()).unwrap());
    m.video_lane_closed(1);
    assert!(reader
        .push(&mut m, 1, data_packet(region(), 3, 0))
        .unwrap()
        .is_none());
    assert_eq!(m.lane_acks(), [(1, 3)]);
}

#[test]
fn closing_a_lane_invalidates_even_acknowledged_fragments() {
    let mut m = model(true, true);
    let mut old = Reader::default();
    old.push(&mut m, 1, data_packet(region(), 1, 0)).unwrap();
    assert_eq!(m.lane_acks(), [(1, 1)]);
    m.video_lane_closed(1);
    let mut next = Reader::default();
    assert!(next.push(&mut m, 2, data_packet(region(), 1, 10)).is_err());
    let mut new = region();
    new.stream.generation += 1;
    next.push(&mut m, 2, data_packet(new, 1, 0)).unwrap();
    assert_eq!(m.lane_acks(), [(2, 1)]);
    next.push(
        &mut m,
        2,
        wire::Packet {
            kind: video::END,
            seq: 2,
            payload: new.stream.encode(),
        },
    )
    .unwrap();
    assert_eq!(m.lane_acks(), [(2, 2)]);
    assert!(next.push(&mut m, 2, data_packet(new, 3, 0)).is_err());
}
