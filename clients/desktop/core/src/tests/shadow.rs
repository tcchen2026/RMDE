// SPDX-License-Identifier: Apache-2.0
//! shadow-v1: one shadow per window, around it and its frame, under them.
use super::{data, feed};
use crate::{model::Model, protocol as wire};
use rdproto::scene::DESKTOP_BGRA;
use serde_json::json;

const SHADOW: u8 = 2;
const FRAME: u8 = 4;
const PLACEHOLDER: [u8; 4] = [224, 224, 224, 255];

fn model(extensions: serde_json::Value) -> Model {
    let welcome = data::welcome();
    let mut value: serde_json::Value = serde_json::from_slice(&welcome[16..]).unwrap();
    value["extensions"] = extensions;
    let mut model = Model::default();
    let welcome = data::frame(2, 0, value.to_string().as_bytes());
    feed(&mut model, &mut wire::Parser::default(), &welcome).unwrap();
    model
}

/// A 100x50 window at (x, y) with the host's four-piece frame (ids 11-14)
/// under it, over a 120x150 window without a shadow.
fn framed(x: i32, y: i32, flags: u8) -> Vec<data::Entry> {
    vec![
        (1, 1, 0, 0, 120, 150, 0),
        (11, 1, x - 4, y - 24, 108, 24, FRAME),
        (12, 1, x - 4, y, 4, 50, FRAME),
        (13, 1, x + 100, y, 4, 50, FRAME),
        (14, 1, x - 4, y + 50, 108, 4, FRAME),
        (2, 1, x, y, 100, 50, flags),
    ]
}

fn image(model: &mut Model) -> Vec<u8> {
    model.frame(|f| f.bgra.to_vec()).unwrap()
}

fn pixel(image: &[u8], x: usize, y: usize) -> [u8; 4] {
    let width = 320;
    image[(y * width + x) * 4..][..4].try_into().unwrap()
}

/// A pixel under premultiplied black of this alpha.
fn shaded(pixel: [u8; 4], alpha: u32) -> [u8; 4] {
    let mut out = pixel;
    for c in &mut out[..3] {
        let v = u32::from(*c) * (255 - alpha) + 128;
        *c = ((v + (v >> 8)) >> 8) as u8;
    }
    out
}

#[test]
fn a_frame_and_its_window_cast_one_shadow_over_what_is_below() {
    let mut model = model(json!(["shadow-v1"]));
    let entries = framed(10, 30, SHADOW);
    feed(&mut model, &mut wire::Parser::default(), &data::scene(1, 1, &entries)).unwrap();
    let image = image(&mut model);
    // The outline is (6, 6) to (114, 84): the frame's outer edge.
    assert_eq!(pixel(&image, 113, 50), PLACEHOLDER, "the frame itself");
    assert_eq!(pixel(&image, 114, 50), shaded(PLACEHOLDER, 144), "on the window below");
    assert_eq!(pixel(&image, 114, 30), shaded(PLACEHOLDER, 144), "no seam between pieces");
    assert_eq!(pixel(&image, 114, 7), shaded(PLACEHOLDER, 12), "fades in from the top");
    assert_eq!(pixel(&image, 121, 50), shaded(DESKTOP_BGRA, 60), "on the desktop");
    assert_eq!(pixel(&image, 50, 84), shaded(PLACEHOLDER, 144));
    assert_eq!(pixel(&image, 50, 96), PLACEHOLDER, "only twelve pixels");
    assert_eq!(pixel(&image, 5, 50), PLACEHOLDER, "none on the left");
}

#[test]
fn moves_reorders_and_lost_shadows_repaint_as_a_full_composition_would() {
    let mut model = model(json!(["shadow-v1"]));
    let mut scenes = vec![framed(10, 30, SHADOW), framed(60, 70, SHADOW), framed(60, 70, 0)];
    let mut raised = framed(60, 70, SHADOW);
    raised.rotate_left(1);
    scenes.push(raised);
    scenes.push(vec![(3, 1, 200, 20, 40, 40, SHADOW)]);
    for (i, entries) in scenes.iter().enumerate() {
        let revision = i as u32 + 1;
        feed(&mut model, &mut wire::Parser::default(), &data::scene(revision, revision, entries)).unwrap();
        let mut fresh = self::model(json!(["shadow-v1"]));
        feed(&mut fresh, &mut wire::Parser::default(), &data::scene(1, 1, entries)).unwrap();
        assert!(image(&mut model) == image(&mut fresh), "scene {revision}");
    }
}

#[test]
fn flags_need_shadow_v1_and_a_window_above_each_frame() {
    let mut plain = model(json!([]));
    let before = plain.clone();
    let scene = data::scene(1, 1, &framed(10, 30, SHADOW));
    assert!(feed(&mut plain, &mut wire::Parser::default(), &scene).is_err());
    assert_eq!(plain, before);
    let mut model = model(json!(["shadow-v1"]));
    let mut entries = framed(10, 30, SHADOW);
    entries.pop();
    assert!(feed(&mut model, &mut wire::Parser::default(), &data::scene(1, 1, &entries)).is_err());
    let mut entries = framed(10, 30, SHADOW);
    entries[1].6 = FRAME | SHADOW;
    assert!(feed(&mut model, &mut wire::Parser::default(), &data::scene(1, 1, &entries)).is_err());
}
