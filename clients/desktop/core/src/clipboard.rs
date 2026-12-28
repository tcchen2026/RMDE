// SPDX-License-Identifier: Apache-2.0
use crate::protocol::{number, Result};
use serde_json::Value;

pub fn decode_base64(text: &str) -> Result<Vec<u8>> {
    if !text.len().is_multiple_of(4) || text.len() > 87_384 {
        return Err("invalid clipboard base64 length".into());
    }
    let mut decoded = Vec::with_capacity(text.len() / 4 * 3);
    for (index, chunk) in text.as_bytes().chunks_exact(4).enumerate() {
        let mut values = [0u32; 4];
        let mut padding = 0;
        for (i, &byte) in chunk.iter().enumerate() {
            values[i] = match byte {
                b'A'..=b'Z' if padding == 0 => (byte - b'A') as u32,
                b'a'..=b'z' if padding == 0 => (byte - b'a' + 26) as u32,
                b'0'..=b'9' if padding == 0 => (byte - b'0' + 52) as u32,
                b'+' if padding == 0 => 62,
                b'/' if padding == 0 => 63,
                b'=' if i >= 2 && (index + 1) * 4 == text.len() => {
                    padding += 1;
                    0
                }
                _ => return Err("invalid clipboard base64".into()),
            };
        }
        if (padding == 2 && values[1] & 15 != 0) || (padding == 1 && values[2] & 3 != 0) {
            return Err("invalid clipboard base64 padding".into());
        }
        let n = (values[0] << 18) | (values[1] << 12) | (values[2] << 6) | values[3];
        decoded.extend_from_slice(&[(n >> 16) as u8, (n >> 8) as u8, n as u8][..3 - padding]);
    }
    Ok(decoded)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Clipboard {
    pub text: Option<String>,
    transfer: Option<(u64, usize, Vec<u8>)>,
}

impl Clipboard {
    pub fn apply(&mut self, value: &Value, generation: u64) -> Result<()> {
        if number(value, "generation")? != generation {
            return Err("clipboard generation mismatch".into());
        }
        if let Some(text) = value.get("text") {
            let text = text.as_str().ok_or("invalid clipboard text")?;
            if text.len() > 65536 || text.contains('\0') {
                return Err("invalid clipboard text".into());
            }
            self.text = Some(text.to_owned());
            self.transfer = None;
            return Ok(());
        }
        let id = number(value, "id")?;
        let total = number(value, "total")?;
        let offset = number(value, "offset")?;
        if total > 65536 || offset > total {
            return Err("clipboard bounds".into());
        }
        let total = total as usize;
        let offset = offset as usize;
        let chunk = decode_base64(value["b64"].as_str().ok_or("invalid clipboard base64")?)?;
        let mut bytes = if offset == 0 {
            Vec::with_capacity(total)
        } else {
            match &self.transfer {
                Some((old_id, old_total, bytes))
                    if *old_id == id && *old_total == total && bytes.len() == offset =>
                {
                    bytes.clone()
                }
                _ => return Err("clipboard chunk sequence".into()),
            }
        };
        if offset + chunk.len() > total {
            return Err("clipboard chunk overflow".into());
        }
        bytes.extend_from_slice(&chunk);
        if bytes.len() == total {
            let text = String::from_utf8(bytes).map_err(|_| "invalid clipboard UTF-8")?;
            if text.contains('\0') {
                return Err("clipboard contains NUL".into());
            }
            self.text = Some(text);
            self.transfer = None;
        } else {
            self.transfer = Some((id, total, bytes));
        }
        Ok(())
    }
}

/// The system clipboard and the explicit control API have independent replies.
#[derive(Debug, PartialEq, Eq)]
pub enum ClipboardAction {
    Copy(String),
    Paste(u64),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Offer {
    #[default]
    None,
    Available,
    Requested,
    Reading,
    Served,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Sharing {
    version: u64,
    offer: Offer,
    incoming: Clipboard,
}

impl Sharing {
    pub fn changed(&mut self, available: bool) -> Result<u64> {
        // Even consecutive file copies must retire any intervening remote cut.
        self.version = self
            .version
            .checked_add(1)
            .ok_or("clipboard version limit")?;
        self.offer = if available {
            Offer::Available
        } else {
            Offer::None
        };
        self.incoming = Clipboard::default();
        Ok(self.version)
    }

    pub fn apply(&mut self, seq: u32, value: &Value, generation: u64) -> Result<()> {
        use crate::protocol::{CLIPBOARD_COPY, CLIPBOARD_PASTE};
        if number(value, "generation")? != generation {
            return Err("clipboard generation mismatch".into());
        }
        // A local copy supersedes any remote copy or paste still in flight.
        if number(value, "version")? != self.version {
            return Ok(());
        }
        match seq {
            CLIPBOARD_PASTE => {
                if self.offer == Offer::Available {
                    self.offer = Offer::Requested;
                }
            }
            CLIPBOARD_COPY => {
                self.incoming.apply(value, generation)?;
                if self.incoming.text.is_some() {
                    self.offer = Offer::None;
                }
            }
            _ => return Err("invalid clipboard notification".into()),
        }
        Ok(())
    }

    pub fn action(&mut self) -> Option<ClipboardAction> {
        if let Some(text) = self.incoming.text.take().filter(|s| !s.is_empty()) {
            return Some(ClipboardAction::Copy(text));
        }
        if self.offer == Offer::Requested {
            self.offer = Offer::Reading;
            return Some(ClipboardAction::Paste(self.version));
        }
        None
    }

    pub fn answer(&mut self, version: u64) -> bool {
        if self.offer != Offer::Reading || self.version != version {
            return false;
        }
        self.offer = Offer::Served;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{CLIPBOARD_COPY, CLIPBOARD_PASTE};
    use serde_json::json;

    #[test]
    fn an_offer_allows_one_native_read_and_never_replies_after_a_new_copy() {
        let mut s = Sharing::default();
        let pull = |version| json!({"generation":3,"version":version});
        s.apply(CLIPBOARD_PASTE, &pull(0), 3).unwrap();
        assert_eq!(s.action(), None);
        assert_eq!(s.changed(true).unwrap(), 1);
        assert_eq!(s.action(), None);
        s.apply(CLIPBOARD_PASTE, &pull(1), 3).unwrap();
        assert_eq!(s.action(), Some(ClipboardAction::Paste(1)));
        s.apply(CLIPBOARD_PASTE, &pull(1), 3).unwrap();
        assert_eq!(s.action(), None);
        s.changed(true).unwrap();
        assert!(!s.answer(1));
        s.apply(CLIPBOARD_PASTE, &pull(1), 3).unwrap();
        assert_eq!(s.action(), None);
        s.apply(CLIPBOARD_PASTE, &pull(2), 3).unwrap();
        assert_eq!(s.action(), Some(ClipboardAction::Paste(2)));
        assert!(s.answer(2));
        assert!(!s.answer(2));
        s.apply(CLIPBOARD_PASTE, &pull(2), 3).unwrap();
        assert_eq!(s.action(), None);
    }

    #[test]
    fn each_nontext_copy_withdraws_older_offers_without_allowing_a_read() {
        let mut s = Sharing::default();
        assert_eq!(s.changed(false).unwrap(), 1);
        let copy = json!({"generation":1,"version":1,"text":"earlier"});
        s.apply(CLIPBOARD_COPY, &copy, 1).unwrap();
        assert_eq!(s.changed(false).unwrap(), 2);
        s.apply(CLIPBOARD_COPY, &copy, 1).unwrap();
        s.apply(CLIPBOARD_PASTE, &json!({"generation":1,"version":2}), 1).unwrap();
        assert_eq!(s.action(), None);
        assert!(!s.answer(2));
    }

    #[test]
    fn new_local_copies_win_over_stale_replies_and_files_are_never_requested() {
        let mut s = Sharing::default();
        let copy = json!({"generation":1,"version":0,"text":"hello"});
        s.apply(CLIPBOARD_COPY, &copy, 1).unwrap();
        assert_eq!(s.action(), Some(ClipboardAction::Copy("hello".into())));
        s.changed(true).unwrap();
        s.apply(CLIPBOARD_COPY, &copy, 1).unwrap();
        assert_eq!(s.action(), None);
        s.changed(false).unwrap();
        let paste = json!({"version":2,"generation":1});
        s.apply(CLIPBOARD_PASTE, &paste, 1).unwrap();
        assert_eq!(s.action(), None);
        assert!(s.apply(CLIPBOARD_PASTE, &paste, 2).is_err());
        assert!(s.apply(CLIPBOARD_COPY, &copy, 2).is_err());
    }
}
