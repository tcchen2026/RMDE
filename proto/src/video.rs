// SPDX-License-Identifier: Apache-2.0
//! Packetization only. Bytes between fragment headers are ordinary VP8 frame data.
use crate::wire::{u16_at, u32_at, Result, MAX_PAYLOAD};

pub const EXTENSION: &str = "vp8-v1";
pub const DATA: u8 = 22;
pub const END: u8 = 23;
pub const HEADER: usize = 36;
pub const MAX_FRAME: usize = 4 * 1024 * 1024;
pub const MAX_PIXELS: usize = 4096 * 2160;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stream {
    pub window: u32,
    pub epoch: u32,
    pub generation: u32,
}

impl Stream {
    pub fn encode(self) -> Vec<u8> {
        let mut out = Vec::with_capacity(12);
        for value in [self.window, self.epoch, self.generation] {
            out.extend_from_slice(&value.to_be_bytes());
        }
        out
    }

    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() != 12 {
            return Err("invalid VP8 stream header".into());
        }
        let stream = Self {
            window: u32_at(data, 0),
            epoch: u32_at(data, 4),
            generation: u32_at(data, 8),
        };
        if stream.window == 0 || stream.epoch == 0 || stream.generation == 0 {
            return Err("invalid VP8 stream identity".into());
        }
        Ok(stream)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    pub stream: Stream,
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    pub coded: (u16, u16),
}

pub fn valid_size((w, h): (u16, u16)) -> bool {
    (1..=4096).contains(&w)
        && (1..=4096).contains(&h)
        && usize::from(w) * usize::from(h) <= MAX_PIXELS
}

impl Region {
    pub fn fits(self, width: usize, height: usize) -> bool {
        let right = usize::from(self.x) + usize::from(self.width);
        let bottom = usize::from(self.y) + usize::from(self.height);
        self.x % 64 == 0
            && self.y % 32 == 0
            && right <= width
            && bottom <= height
            && (right == width || right % 64 == 0)
            && (bottom == height || bottom % 32 == 0)
            && valid_size((self.width, self.height))
            && [1, 2, 4]
                .into_iter()
                .any(|d| self.coded == (self.width.div_ceil(d), self.height.div_ceil(d)))
    }

    pub fn fragment(self, frame: u32, bytes: &[u8], offset: usize, len: usize) -> Result<Vec<u8>> {
        if frame == 0
            || bytes.len() > MAX_FRAME
            || len == 0
            || len > MAX_PAYLOAD - HEADER
            || offset > bytes.len()
            || len > bytes.len() - offset
        {
            return Err("invalid VP8 fragment range".into());
        }
        let mut out = self.stream.encode();
        out.reserve(HEADER - 12 + len);
        out.extend_from_slice(&frame.to_be_bytes());
        for value in [
            self.x,
            self.y,
            self.width,
            self.height,
            self.coded.0,
            self.coded.1,
        ] {
            out.extend_from_slice(&value.to_be_bytes());
        }
        out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        out.extend_from_slice(&bytes[offset..offset + len]);
        Ok(out)
    }
}

#[derive(Debug)]
pub struct Fragment<'a> {
    pub region: Region,
    pub frame: u32,
    pub total: usize,
    pub offset: usize,
    pub bytes: &'a [u8],
}

impl<'a> Fragment<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        if data.len() <= HEADER || data.len() > MAX_PAYLOAD {
            return Err("invalid VP8 fragment length".into());
        }
        let region = Region {
            stream: Stream::parse(&data[..12])?,
            x: u16_at(data, 16),
            y: u16_at(data, 18),
            width: u16_at(data, 20),
            height: u16_at(data, 22),
            coded: (u16_at(data, 24), u16_at(data, 26)),
        };
        let frame = u32_at(data, 12);
        let total = u32_at(data, 28) as usize;
        let offset = u32_at(data, 32) as usize;
        let bytes = &data[HEADER..];
        if frame == 0 || total > MAX_FRAME || offset >= total || bytes.len() > total - offset {
            return Err("invalid VP8 fragment bounds".into());
        }
        Ok(Self {
            region,
            frame,
            total,
            offset,
            bytes,
        })
    }
}

/// Reject invisible frames, unsupported versions, truncated first partitions
/// and size changes before a native decoder can allocate reference frames.
pub fn check_frame(data: &[u8], size: (u16, u16)) -> Result<bool> {
    if data.len() < 3 || data.len() > MAX_FRAME || !valid_size(size) {
        return Err("invalid VP8 frame length or dimensions".into());
    }
    let tag = u32::from_le_bytes([data[0], data[1], data[2], 0]);
    let key = tag & 1 == 0;
    let header = if key { 10 } else { 3 };
    let partition = (tag >> 5) as usize;
    if tag & 0x18 != 0x10 || partition == 0 || header + partition > data.len() {
        return Err("invalid VP8 frame tag".into());
    }
    if key
        && (data[3..6] != [0x9d, 0x01, 0x2a]
            || u16::from_le_bytes([data[6], data[7]]) != size.0
            || u16::from_le_bytes([data[8], data[9]]) != size.1)
    {
        return Err("invalid VP8 keyframe size or sync code".into());
    }
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragments_are_bounded_and_preserve_every_byte() {
        let r = Region {
            stream: Stream {
                window: 1,
                epoch: 3,
                generation: 5,
            },
            x: 64,
            y: 32,
            width: 321,
            height: 181,
            coded: (161, 91),
        };
        assert!(r.fits(385, 213));
        assert!(!r.fits(384, 213));
        assert!(!r.fits(500, 300));
        let bytes: Vec<_> = (0..MAX_PAYLOAD * 2).map(|n| n as u8).collect();
        let mut got = Vec::new();
        while got.len() < bytes.len() {
            let packet = r
                .fragment(2, &bytes, got.len(), (bytes.len() - got.len()).min(8192))
                .unwrap();
            let part = Fragment::parse(&packet).unwrap();
            assert_eq!(
                (part.frame, part.region, part.offset, part.total),
                (2, r, got.len(), bytes.len())
            );
            got.extend_from_slice(part.bytes);
        }
        assert_eq!(got, bytes);
        let mut packet = r.fragment(1, &bytes, 0, 20).unwrap();
        for len in 0..=HEADER {
            assert!(Fragment::parse(&packet[..len]).is_err());
        }
        packet[28..32].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(Fragment::parse(&packet).is_err());
        packet[28..32].copy_from_slice(&18u32.to_be_bytes());
        assert!(Fragment::parse(&packet).is_err());
        assert!(r.fragment(1, &bytes, usize::MAX, 1).is_err());
    }

    #[test]
    fn header_validation_precedes_the_codec() {
        let mut key = [0x30, 0, 0, 0x9d, 1, 0x2a, 64, 0, 32, 0, 0];
        for end in 0..key.len() {
            assert!(check_frame(&key[..end], (64, 32)).is_err());
        }
        assert_eq!(check_frame(&key, (64, 32)), Ok(true));
        assert!(check_frame(&key, (32, 32)).is_err());
        key[0] &= !0x10;
        assert!(check_frame(&key, (64, 32)).is_err());
        assert_eq!(check_frame(&[0x31, 0, 0, 0], (64, 32)), Ok(false));
    }
}
