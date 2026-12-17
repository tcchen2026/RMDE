// SPDX-License-Identifier: Apache-2.0
use serde_json::Value;

/// Increment only when a change breaks interoperability.
pub const PROTOCOL_VERSION: u64 = 1;
/// The only window render mode accepted in attach HELLO and WELCOME.
pub const RENDER_MODE: &str = "windows-v1";
pub const MAX_PAYLOAD: usize = 131_072;
pub const CACHE_BYTES: usize = 192 * 1024 * 1024;
pub const PROFILE_EXTENSION: &str = "profile-v1";
pub const HELLO: u8 = 1;
pub const WELCOME: u8 = 2;
pub const APPLIED: u8 = 4;
pub const COMMAND: u8 = 5;
pub const REPLY: u8 = 6;
pub const REVOKED: u8 = 7;
pub const PING: u8 = 8;
pub const PONG: u8 = 9;
pub const CLIPBOARD: u8 = 10;
/// CLIPBOARD sequence 0 stays reserved for an explicit clipboard_get.
pub const CLIPBOARD_EXTENSION: &str = "clipboard-v1";
pub const CLIPBOARD_COPY: u32 = 1;
pub const CLIPBOARD_PASTE: u32 = 2;
pub const SCENE: u8 = 12;
pub const WINDOW_TILE: u8 = 13;
pub const DESKTOP: u8 = 17;
/// ime-v1: the focused text field, host to client.
pub const IME: u8 = 19;
/// lanes-v1: the host stopped using a screen lane, `{"closed": n}`.
pub const LANE: u8 = 20;
/// files-v1: a path request or cancellation from Files.
pub const FILE: u8 = 21;

pub type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Profile {
    #[default]
    Low,
    Medium,
    High,
    HugeLatency,
}

impl Profile {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "huge-latency" => Some(Self::HugeLatency),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::HugeLatency => "huge-latency",
        }
    }

    pub fn negotiate(extension: bool, name: Option<&str>) -> Self {
        if extension {
            name.and_then(Self::parse).unwrap_or(Self::Low)
        } else {
            Self::Low
        }
    }

    pub fn pixel_format(self) -> crate::tile::PixelFormat {
        match self {
            Self::Low => crate::tile::PixelFormat::Rgb332,
            Self::Medium | Self::High | Self::HugeLatency => crate::tile::PixelFormat::Rgb565,
        }
    }

    pub fn max_bps(self, client_cap: u32, host_cap: u32) -> u32 {
        let budget = match self {
            Self::Low => 250_000,
            Self::Medium | Self::HugeLatency => 1_250_000,
            Self::High => host_cap,
        };
        client_cap.min(host_cap).min(budget)
    }
}

#[derive(Debug)]
pub struct Packet {
    pub kind: u8,
    pub seq: u32,
    pub payload: Vec<u8>,
}

#[derive(Default)]
pub struct Parser {
    pending: Vec<u8>,
}

impl Parser {
    // One bounded frame at a time, so read boundaries never change acceptance.
    pub fn feed(&mut self, input: &mut &[u8]) -> Result<Option<Packet>> {
        if self.pending.len() < 16 {
            let n = (16 - self.pending.len()).min(input.len());
            self.pending.extend_from_slice(&input[..n]);
            *input = &input[n..];
            if self.pending.len() < 16 {
                return Ok(None);
            }
        }
        let h = &self.pending;
        let length = u32_at(h, 12) as usize;
        if &h[..4] != b"RDH1"
            || h[4] != 1
            || !matches!(h[5], 1..=13 | crate::cursor::KIND | DESKTOP | crate::draw::KIND | IME | LANE | FILE | crate::video::DATA | crate::video::END)
            || h[6..8] != [0, 0]
            || length > MAX_PAYLOAD
        {
            return Err("invalid RDH1 header".into());
        }
        let n = (16 + length - self.pending.len()).min(input.len());
        self.pending.extend_from_slice(&input[..n]);
        *input = &input[n..];
        if self.pending.len() != 16 + length {
            return Ok(None);
        }
        let packet = Packet {
            kind: self.pending[5],
            seq: u32_at(&self.pending, 8),
            payload: self.pending[16..].to_vec(),
        };
        self.pending.clear();
        Ok(Some(packet))
    }

    pub fn is_partial(&self) -> bool {
        !self.pending.is_empty()
    }
}

pub fn frame(kind: u8, seq: u32, payload: &[u8]) -> Result<Vec<u8>> {
    if payload.len() > MAX_PAYLOAD {
        return Err("RDH1 payload exceeds 131072 bytes".into());
    }
    let mut bytes = Vec::with_capacity(16 + payload.len());
    bytes.extend_from_slice(b"RDH1");
    bytes.extend_from_slice(&[1, kind, 0, 0]);
    bytes.extend_from_slice(&seq.to_be_bytes());
    bytes.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    bytes.extend_from_slice(payload);
    Ok(bytes)
}

pub fn message(kind: u8, seq: u32, value: Value) -> Result<Vec<u8>> {
    frame(
        kind,
        seq,
        &serde_json::to_vec(&value).map_err(|e| e.to_string())?,
    )
}

pub fn object(bytes: &[u8]) -> Result<Value> {
    let value: Value = serde_json::from_slice(bytes).map_err(|e| format!("invalid JSON: {e}"))?;
    if !value.is_object() {
        return Err("expected JSON object".into());
    }
    Ok(value)
}

pub fn number(value: &Value, name: &str) -> Result<u64> {
    value[name]
        .as_u64()
        .ok_or_else(|| format!("invalid {name}"))
}

pub fn u32_at(bytes: &[u8], pos: usize) -> u32 {
    u32::from_be_bytes(bytes[pos..pos + 4].try_into().unwrap())
}

pub fn u16_at(bytes: &[u8], pos: usize) -> u16 {
    u16::from_be_bytes(bytes[pos..pos + 2].try_into().unwrap())
}

#[cfg(test)]
mod profile_tests {
    use super::*;
    use crate::tile::PixelFormat;

    #[test]
    fn profiles_select_the_specified_colour_mode_and_budget() {
        for (profile, name, format, cap) in [
            (Profile::Low, "low", PixelFormat::Rgb332, 250_000),
            (Profile::Medium, "medium", PixelFormat::Rgb565, 1_250_000),
            (Profile::High, "high", PixelFormat::Rgb565, 10_000_000),
            (Profile::HugeLatency, "huge-latency", PixelFormat::Rgb565, 1_250_000),
        ] {
            assert_eq!(Profile::parse(name), Some(profile));
            assert_eq!(profile.name(), name);
            assert_eq!(profile.pixel_format(), format);
            assert_eq!(profile.max_bps(10_000_000, 10_000_000), cap);
            assert_eq!(profile.max_bps(128_000, 10_000_000), 128_000);
            assert_eq!(profile.max_bps(10_000_000, 64_000), 64_000);
        }
    }

    #[test]
    fn only_negotiated_known_profiles_can_select_rgb565() {
        assert_eq!(Profile::negotiate(true, Some("medium")), Profile::Medium);
        for name in [None, Some(""), Some("unknown"), Some("Medium"), Some("true-colour")] {
            assert_eq!(Profile::negotiate(true, name), Profile::Low);
        }
        for name in [None, Some("low"), Some("medium"), Some("high"), Some("huge-latency")] {
            assert_eq!(Profile::negotiate(false, name), Profile::Low);
        }
    }
}
