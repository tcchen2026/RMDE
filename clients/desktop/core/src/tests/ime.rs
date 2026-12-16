// SPDX-License-Identifier: Apache-2.0
//! ime-v1: IME names the focused field; the client places it on its window.
use super::draw::{packet, scene, welcomed};
use crate::model::{Field, Purpose};
use crate::protocol as wire;
use serde_json::json;

fn ime(value: serde_json::Value) -> wire::Packet {
    packet(wire::IME, 0, value.to_string().into_bytes())
}

#[test]
fn ime_requires_ime_v1_and_places_the_field_on_its_window() {
    let field = json!({"active":true,"window":2,"rect":[5,6,2,16],"purpose":"terminal"});
    let mut model = welcomed(&[]);
    assert!(model.apply(ime(field.clone())).is_err());

    let mut model = welcomed(&["ime-v1"]);
    model
        .apply(packet(wire::SCENE, 1, scene(1, &[(2, 1, 100, 40, 300, 200, 0)])))
        .unwrap();
    model.apply(ime(field.clone())).unwrap();
    let placed = Field { rect: (105, 46, 2, 16), purpose: Purpose::Terminal };
    assert_eq!(model.field(), Some(placed));
    // A move keeps the field on its window.
    model
        .apply(packet(wire::SCENE, 2, scene(2, &[(2, 1, 0, 0, 300, 200, 0)])))
        .unwrap();
    assert_eq!(model.field().unwrap().rect, (5, 6, 2, 16));
    // Gone from the scene, the window's field takes nothing.
    model.apply(packet(wire::SCENE, 3, scene(3, &[]))).unwrap();
    assert_eq!(model.field(), None);

    for bad in [
        json!({"window":2}),
        json!({"active":true,"window":2,"rect":[5,6,0,16],"purpose":"text"}),
        json!({"active":true,"window":2,"rect":[5,6,2],"purpose":"text"}),
        json!({"active":true,"window":-1,"rect":[5,6,2,16],"purpose":"text"}),
        json!({"active":true,"window":2,"rect":[5,6,2,16],"purpose":"pin"}),
    ] {
        let before = model.clone();
        assert!(model.apply(ime(bad.clone())).is_err(), "{bad}");
        assert_eq!(model, before);
    }
    model
        .apply(packet(wire::SCENE, 4, scene(4, &[(2, 1, 0, 0, 300, 200, 0)])))
        .unwrap();
    model.apply(ime(field)).unwrap();
    assert!(model.field().is_some());
    model.apply(ime(json!({"active":false}))).unwrap();
    assert_eq!(model.field(), None);
}
