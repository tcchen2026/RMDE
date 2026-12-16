// SPDX-License-Identifier: Apache-2.0
use crate::delivery::Flow;
use rdproto::{cursor, wire};
use serde_json::{json, Value};
use std::collections::BTreeSet;

#[derive(Default)]
pub struct Cursor {
    sent: Value,
    images: BTreeSet<String>,
    pub limited: bool,
}

impl Cursor {
    pub fn pump(&mut self, flow: &mut Flow, current: &Value) -> wire::Result<()> {
        let fallback = json!({"shape":"default"});
        let current = if current["image"]["hash"].as_str().is_some_and(|hash| {
            self.limited || (self.images.len() == cursor::MAX_IMAGES && !self.images.contains(hash))
        }) {
            self.limited = true;
            &fallback
        } else {
            current
        };
        if self.sent == *current { return Ok(()); }
        let mut value = current.clone();
        let hash = value["image"]["hash"].as_str().map(str::to_owned);
        if hash.as_ref().is_some_and(|hash| self.images.contains(hash)) {
            value["image"].as_object_mut().unwrap().remove("rgba");
        }
        if flow.cursor(value)? {
            if let Some(hash) = hash { self.images.insert(hash); }
            self.sent = current.clone();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::delivery::CONTROL;
    use std::time::Instant;

    #[test]
    fn images_are_deduplicated_and_history_stops_at_512_per_attachment() {
        let mut cursor = Cursor::default();
        let mut flow = Flow::new(128000, 65536, Instant::now());
        for n in 0..=cursor::MAX_IMAGES {
            let image = json!({"image":{"hash":format!("{n:064x}"),
                "w":1,"h":1,"hot_x":0,"hot_y":0,"rgba":"AAAA/w=="}});
            cursor.pump(&mut flow, &image).unwrap();
            let mut bytes = Vec::new();
            flow.flush(CONTROL, &mut bytes, false).unwrap();
            let packet = wire::Parser::default().feed(&mut bytes.as_slice()).unwrap().unwrap();
            assert_eq!(packet.kind, cursor::KIND);
            let sent = wire::object(&packet.payload).unwrap();
            if n < cursor::MAX_IMAGES {
                assert_eq!(sent, image);
                cursor.pump(&mut flow, &image).unwrap();
                assert_eq!(flow.queued(), 0);
                cursor.pump(&mut flow, &json!({"hidden":true})).unwrap();
                flow.flush(CONTROL, &mut Vec::new(), false).unwrap();
                cursor.pump(&mut flow, &image).unwrap();
                let mut bytes = Vec::new();
                flow.flush(CONTROL, &mut bytes, false).unwrap();
                let packet = wire::Parser::default().feed(&mut bytes.as_slice()).unwrap().unwrap();
                assert!(wire::object(&packet.payload).unwrap()["image"].get("rgba").is_none());
            } else {
                assert_eq!(sent, json!({"shape":"default"}));
            }
        }
        assert!(cursor.limited);
        assert_eq!(cursor.images.len(), cursor::MAX_IMAGES);
        assert!(!Cursor::default().limited);
    }
}
