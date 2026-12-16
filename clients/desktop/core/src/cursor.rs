// SPDX-License-Identifier: Apache-2.0
//! cursor-v1: what the host's pointer looks like; the client draws it.
use crate::clipboard::decode_base64;
use crate::protocol::Result;
use rdproto::cursor::{MAX_IMAGES, MAX_SIDE};
use serde_json::Value;
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cursor {
    /// A CSS cursor name.
    Shape(String),
    /// An image in `Cursors::images`.
    Image { hash: String, w: u32, h: u32, hot_x: i32, hot_y: i32 },
    Hidden,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cursors {
    pub current: Option<Cursor>,
    /// Premultiplied RGBA by hash, for this attachment.
    pub images: HashMap<String, Vec<u8>>,
    /// Counts changes, so the UI sets the pointer only after one.
    pub revision: u64,
}

impl Cursors {
    /// Applies a CURSOR message; a malformed one changes nothing.
    pub(crate) fn apply(&mut self, v: &Value) -> Result<()> {
        let invalid = || "invalid CURSOR".to_string();
        let cursor = if v["hidden"] == true {
            Cursor::Hidden
        } else if let Some(shape) = v["shape"].as_str() {
            Cursor::Shape(shape.to_owned())
        } else {
            let image = &v["image"];
            let hash = image["hash"]
                .as_str()
                .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
                .ok_or_else(invalid)?
                .to_owned();
            let side = |name| image[name].as_u64().filter(|&n| (1..=u64::from(MAX_SIDE)).contains(&n)).ok_or_else(invalid);
            let (w, h) = (side("w")? as u32, side("h")? as u32);
            let hot = |name, max| image[name].as_i64().filter(|&n| (0..i64::from(max)).contains(&n)).ok_or_else(invalid);
            let (hot_x, hot_y) = (hot("hot_x", w)? as i32, hot("hot_y", h)? as i32);
            match image["rgba"].as_str() {
                Some(rgba) => {
                    let rgba = decode_base64(rgba).ok().filter(|p| p.len() == (w * h * 4) as usize).ok_or_else(invalid)?;
                    if !self.images.contains_key(&hash) && self.images.len() == MAX_IMAGES {
                        return Err(invalid());
                    }
                    self.images.insert(hash.clone(), rgba);
                }
                // An image sent earlier in this attachment.
                None if self.images.contains_key(&hash) => {}
                None => return Err(invalid()),
            }
            Cursor::Image { hash, w, h, hot_x, hot_y }
        };
        self.current = Some(cursor);
        self.revision += 1;
        Ok(())
    }
}
