// SPDX-License-Identifier: Apache-2.0
use super::{
    data,
    draw::{packet, scene},
};
use crate::{
    model::{Model, Rect},
    protocol as wire, Profile,
};
use rdproto::{
    color,
    draw::{Draw, Op},
    scene::{GLASS_EXTENSION, TITLE_FILL},
};
use serde_json::json;

const GLASS: u8 = 8;

fn model(profile: Profile, opt_in: bool) -> Model {
    let mut model = Model::default();
    model.glass = opt_in;
    let mut welcome = wire::object(&data::welcome()[16..]).unwrap();
    welcome["extensions"] = json!([wire::PROFILE_EXTENSION, "draw-v1", GLASS_EXTENSION]);
    welcome["profile"] = json!(profile.name());
    welcome["pixel_format"] = json!(profile.pixel_format().name());
    welcome["max_bps"] = json!(profile.max_bps(10_000_000, 10_000_000));
    model
        .apply(packet(
            wire::WELCOME,
            0,
            serde_json::to_vec(&welcome).unwrap(),
        ))
        .unwrap();
    model
}

fn image(m: &mut Model) -> Vec<u8> {
    m.frame(|f| f.bgra.to_vec()).unwrap()
}

fn pixel(image: &[u8], x: usize, y: usize) -> [u8; 4] {
    image[(y * 320 + x) * 4..][..4].try_into().unwrap()
}

fn fill(x: u16, y: u16, w: u16, h: u16, color: u16) -> Op {
    Op::Fill {
        x,
        y,
        w,
        h,
        color,
        alpha: 255,
    }
}

fn draw(m: &mut Model, seq: u32, window: u32, ops: Vec<Op>) {
    let payload = Draw {
        window,
        epoch: 1,
        ops,
    }
    .encode(m.profile.pixel_format())
    .unwrap();
    m.apply(packet(rdproto::draw::KIND, seq, payload)).unwrap();
}

#[test]
fn a_server_cannot_enable_glass_for_a_viewer_that_did_not_request_it() {
    let mut m = model(Profile::Medium, false);
    let before = m.clone();
    let data = scene(1, &[(1, 1, 0, 0, 210, 55, GLASS)]);
    assert!(m.apply(packet(wire::SCENE, 1, data)).is_err());
    assert_eq!(before, m);
}

#[test]
fn sharp_ink_over_a_blurred_live_backdrop_in_both_pixel_formats() {
    for profile in [Profile::Low, Profile::Medium] {
        let mut m = model(profile, true);
        let layers = [(1, 1, 0, 0, 320, 200, 0), (2, 1, 0, 50, 220, 80, GLASS)];
        m.apply(packet(wire::SCENE, 1, scene(1, &layers))).unwrap();
        draw(
            &mut m,
            2,
            1,
            vec![fill(0, 0, 320, 200, 0), fill(192, 0, 128, 200, 0xffff)],
        );
        draw(
            &mut m,
            3,
            2,
            vec![
                fill(0, 0, 220, 80, 0),
                fill(1, 1, 218, 30, TITLE_FILL),
                fill(45, 10, 1, 12, 0xffff),
                fill(46, 10, 1, 12, 0),
                fill(1, 31, 218, 49, TITLE_FILL),
            ],
        );
        let raw = m.windows[&2].raw.clone();
        let initial = image(&mut m);
        assert_eq!(pixel(&initial, 0, 50), [0, 0, 0, 255]);
        assert_eq!(pixel(&initial, 45, 65), [255; 4]);
        assert_eq!(pixel(&initial, 46, 65), [0, 0, 0, 255]);
        // The top rim and diffuse reflection are visible on a flat backdrop.
        assert!(pixel(&initial, 110, 51)[0] > pixel(&initial, 110, 56)[0] + 30);
        assert!(pixel(&initial, 55, 62)[0] > pixel(&initial, 135, 62)[0] + 18);
        // Sample the step away from the left reflection. A radius-six
        // box spreads the higher contrast of clearer glass over 13 pixels.
        let ramp: Vec<_> = (179..205).map(|x| pixel(&initial, x, 65)[0]).collect();
        assert!(
            ramp.windows(2).all(|p| p[1] >= p[0] && p[1] - p[0] <= 13),
            "{ramp:?}"
        );
        assert!(ramp[12] > ramp[0] && ramp[13] < ramp[25]);
        let paint = match profile {
            Profile::Low => color::expand332(color::rgb332(TITLE_FILL)),
            _ => color::expand(TITLE_FILL),
        };
        assert_eq!(
            pixel(&initial, 120, 81),
            [paint[2], paint[1], paint[0], 255]
        );
        // A change in a different 64x64 block affects both sides of the seam.
        draw(&mut m, 4, 1, vec![fill(128, 64, 10, 10, 0xffff)]);
        let rect = Rect {
            x: 126,
            y: 63,
            width: 1,
            height: 1,
        };
        let hash = m.rect_hash(rect).unwrap();
        let updated = image(&mut m);
        let sample = pixel(&updated, 126, 63);
        assert_ne!(sample, pixel(&initial, 126, 63));
        assert_eq!(
            hash,
            [sample[2], sample[1], sample[0]]
                .iter()
                .fold(0xcbf29ce484222325u64, |h, &v| (h ^ u64::from(v))
                    .wrapping_mul(0x100000001b3))
        );
        assert_eq!(m.frame(|f| f.dirty).unwrap(), None);
        for (rev, x, y) in [(2, -17, -9), (3, 260, 191), (4, 0, 50)] {
            let moved = [layers[0], (2, 1, x, y, 220, 80, GLASS)];
            m.apply(packet(wire::SCENE, rev + 3, scene(rev, &moved)))
                .unwrap();
            let moved_pixels = image(&mut m);
            if rev == 4 {
                assert!(updated == moved_pixels);
            }
            assert_eq!(m.windows[&2].raw, raw);
        }
    }
}

#[test]
fn dark_glass_and_toolbar_repaint_locally_and_match_a_fresh_composition() {
    use rdproto::scene::{DARK_FILL, Glass};
    for profile in [Profile::Low, Profile::Medium] {
        let mut m = model(profile, true);
        let layers = [
            (1, 1, 0, 0, 320, 200, 0),
            (2, 1, 0, 0, 320, 200, (Glass::Dark as u8) << 3),
            (3, 1, 150, 100, 140, 90, (Glass::Toolbar as u8) << 3),
        ];
        m.apply(packet(wire::SCENE, 1, scene(1, &layers))).unwrap();
        draw(&mut m, 2, 1, vec![fill(0, 0, 320, 200, 0), fill(128, 0, 192, 200, 0xffff)]);
        draw(&mut m, 3, 2, vec![
            fill(0, 0, 320, 200, 0), fill(1, 1, 318, 30, TITLE_FILL),
            fill(1, 31, 318, 168, DARK_FILL), fill(119, 95, 1, 10, 0xffff),
            fill(123, 95, 1, 10, 0),
        ]);
        draw(&mut m, 4, 3, vec![fill(0, 0, 140, 90, 0xffff),
            fill(1, 1, 138, 57, TITLE_FILL), fill(12, 34, 2, 12, 0)]);
        let raw = m.windows[&2].raw.clone();
        let mut full = m.clone();
        let before = image(&mut m);
        assert_eq!(pixel(&before, 119, 100), [255; 4]);
        assert_eq!(pixel(&before, 123, 100), [0, 0, 0, 255]);
        assert!(pixel(&before, 108, 100)[0] < pixel(&before, 126, 100)[0]);
        assert!(pixel(&before, 126, 100)[0] < pixel(&before, 145, 100)[0]);
        assert!(pixel(&before, 145, 100)[0] < 64);
        assert!((150..235).contains(&pixel(&before, 190, 140)[0]));
        assert_eq!(pixel(&before, 162, 140), [0, 0, 0, 255]);
        assert_eq!(pixel(&before, 190, 158), [255; 4]);
        draw(&mut m, 5, 1, vec![fill(128, 80, 12, 32, 0)]);
        draw(&mut full, 5, 1, vec![fill(128, 80, 12, 32, 0)]);
        let expected = image(&mut full);
        let dirty = m.frame(|f| f.dirty.unwrap()).unwrap();
        assert!(dirty.width < 320 && dirty.height < 200, "{dirty:?}");
        let after = image(&mut m);
        assert_ne!(pixel(&before, 126, 100), pixel(&after, 126, 100));
        assert!(after == expected);
        assert_eq!(m.windows[&2].raw, raw);
    }
}
