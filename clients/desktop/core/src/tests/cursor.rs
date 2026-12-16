// SPDX-License-Identifier: Apache-2.0
//! cursor-v1: CURSOR validates whole before it changes anything.
use crate::cursor::{Cursor, Cursors};
use serde_json::json;

const HASH: &str = "abababababababababababababababababababababababababababababababab";

#[test]
fn cursors_validate_and_send_each_image_once() {
    let mut cursors = Cursors::default();
    for bad in [
        json!({"image":{"hash":HASH,"w":65,"h":1,"hot_x":0,"hot_y":0,"rgba":""}}),
        json!({"image":{"hash":HASH,"w":1,"h":1,"hot_x":1,"hot_y":0,"rgba":"AAAAAA=="}}),
        json!({"image":{"hash":HASH,"w":1,"h":1,"hot_x":0,"hot_y":0}}),
        json!({"image":{"hash":"no","w":1,"h":1,"hot_x":0,"hot_y":0,"rgba":"AQIDBA=="}}),
        json!({}),
    ] {
        assert!(cursors.apply(&bad).is_err(), "{bad}");
        assert_eq!(cursors, Cursors::default(), "{bad}");
    }
    let image = json!({"hash":HASH,"w":1,"h":1,"hot_x":0,"hot_y":0,"rgba":"AQIDBA=="});
    cursors.apply(&json!({"image":image})).unwrap();
    cursors.apply(&json!({"shape":"text"})).unwrap();
    assert_eq!(cursors.current, Some(Cursor::Shape("text".into())));
    cursors.apply(&json!({"image":{"hash":HASH,"w":1,"h":1,"hot_x":0,"hot_y":0}})).unwrap();
    assert_eq!(cursors.current, Some(Cursor::Image { hash: HASH.into(), w: 1, h: 1, hot_x: 0, hot_y: 0 }));
    assert_eq!(cursors.images[HASH], [1, 2, 3, 4]);
    cursors.apply(&json!({"hidden":true})).unwrap();
    assert_eq!((cursors.current, cursors.revision), (Some(Cursor::Hidden), 4));
}
