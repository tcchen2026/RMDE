// SPDX-License-Identifier: Apache-2.0
//! draw-v1: commands that describe a change to a window's canonical pixels
//! more cheaply than tiles (docs/NATIVE.md). RGB565 colours are little-endian;
//! the other fields retain RDH1's big-endian order.
use crate::{color, tile::PixelFormat};
use crate::wire::{u16_at, u32_at, Result};

pub const EXTENSION: &str = "draw-v1";
pub const KIND: u8 = 18;
/// TEXT bytes per command; longer runs are split by the sender.
pub const MAX_TEXT: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    /// Every pixel gets `color` (RGB565) and `alpha`; low quantizes on encoding.
    Fill { x: u16, y: u16, w: u16, h: u16, color: u16, alpha: u8 },
    /// The rectangle moves by (dx, dy), as if through a temporary buffer.
    Copy { x: u16, y: u16, w: u16, h: u16, dx: i16, dy: i16 },
    /// Glyph bits from the shared strike, drawn over what is there; (x, y)
    /// is the top-left of the first cell.
    Text { x: i16, y: i16, color: u16, alpha: u8, text: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draw {
    pub window: u32,
    pub epoch: u32,
    pub ops: Vec<Op>,
}

impl Draw {
    pub fn encode(&self, format: PixelFormat) -> Result<Vec<u8>> {
        let count = u16::try_from(self.ops.len()).map_err(|_| "too many draw commands")?;
        let mut out = Vec::with_capacity(10 + self.ops.len() * 12);
        out.extend_from_slice(&self.window.to_be_bytes());
        out.extend_from_slice(&self.epoch.to_be_bytes());
        out.extend_from_slice(&count.to_be_bytes());
        for op in &self.ops {
            encode_op(op, &mut out, format)?;
        }
        Ok(out)
    }

    pub fn decode(payload: &[u8], format: PixelFormat) -> Result<Self> {
        if payload.len() < 10 {
            return Err("short DRAW".into());
        }
        let (window, epoch, count) = (u32_at(payload, 0), u32_at(payload, 4), u16_at(payload, 8));
        let mut pos = 10;
        let mut ops = Vec::with_capacity(usize::from(count).min(4096));
        for _ in 0..count {
            let (op, used) = decode_op(&payload[pos..], format)?;
            ops.push(op);
            pos += used;
        }
        if pos != payload.len() || window == 0 || epoch == 0 {
            return Err("invalid DRAW".into());
        }
        Ok(Self { window, epoch, ops })
    }
}

/// The encoded size of one command, for comparing with tiles.
pub fn size(op: &Op, format: PixelFormat) -> usize {
    let colour_bytes = format.bytes_per_pixel(false);
    match op {
        Op::Fill { .. } => 10 + colour_bytes,
        Op::Copy { .. } => 13,
        Op::Text { text, .. } => 8 + colour_bytes + text.len(),
    }
}

fn encode_color(value: u16, out: &mut Vec<u8>, format: PixelFormat) {
    match format {
        PixelFormat::Rgb332 => out.push(color::rgb332(value)),
        PixelFormat::Rgb565 => out.extend_from_slice(&value.to_le_bytes()),
    }
}

fn decode_color(b: &[u8], at: usize, format: PixelFormat) -> u16 {
    match format {
        PixelFormat::Rgb332 => {
            let [r, g, b] = color::expand332(b[at]);
            color::rgb(r, g, b)
        }
        PixelFormat::Rgb565 => u16::from_le_bytes([b[at], b[at + 1]]),
    }
}

fn encode_op(op: &Op, out: &mut Vec<u8>, format: PixelFormat) -> Result<()> {
    match op {
        Op::Fill { x, y, w, h, color, alpha } => {
            out.push(1);
            for v in [x, y, w, h] {
                out.extend_from_slice(&v.to_be_bytes());
            }
            encode_color(*color, out, format);
            out.push(*alpha);
        }
        Op::Copy { x, y, w, h, dx, dy } => {
            out.push(2);
            for v in [x, y, w, h] {
                out.extend_from_slice(&v.to_be_bytes());
            }
            out.extend_from_slice(&dx.to_be_bytes());
            out.extend_from_slice(&dy.to_be_bytes());
        }
        Op::Text { x, y, color, alpha, text } => {
            if text.is_empty() || text.len() > MAX_TEXT {
                return Err("invalid TEXT length".into());
            }
            out.push(3);
            out.extend_from_slice(&x.to_be_bytes());
            out.extend_from_slice(&y.to_be_bytes());
            encode_color(*color, out, format);
            out.push(*alpha);
            out.extend_from_slice(&(text.len() as u16).to_be_bytes());
            out.extend_from_slice(text.as_bytes());
        }
    }
    Ok(())
}

fn decode_op(b: &[u8], format: PixelFormat) -> Result<(Op, usize)> {
    let colour_bytes = format.bytes_per_pixel(false);
    let need = |n: usize| if b.len() < n { Err("short draw command".to_string()) } else { Ok(()) };
    need(1)?;
    match b[0] {
        1 => {
            need(10 + colour_bytes)?;
            let (w, h) = (u16_at(b, 5), u16_at(b, 7));
            if w == 0 || h == 0 {
                return Err("empty FILL".into());
            }
            Ok((Op::Fill { x: u16_at(b, 1), y: u16_at(b, 3), w, h,
                color: decode_color(b, 9, format), alpha: b[9 + colour_bytes] }, 10 + colour_bytes))
        }
        2 => {
            need(13)?;
            let (w, h) = (u16_at(b, 5), u16_at(b, 7));
            if w == 0 || h == 0 {
                return Err("empty COPY".into());
            }
            let dx = i16::from_be_bytes([b[9], b[10]]);
            let dy = i16::from_be_bytes([b[11], b[12]]);
            Ok((Op::Copy { x: u16_at(b, 1), y: u16_at(b, 3), w, h, dx, dy }, 13))
        }
        3 => {
            let header = 8 + colour_bytes;
            need(header)?;
            let len = usize::from(u16_at(b, 6 + colour_bytes));
            if len == 0 || len > MAX_TEXT {
                return Err("invalid TEXT length".into());
            }
            need(header + len)?;
            let text = std::str::from_utf8(&b[header..header + len]).map_err(|_| "TEXT is not UTF-8")?;
            let x = i16::from_be_bytes([b[1], b[2]]);
            let y = i16::from_be_bytes([b[3], b[4]]);
            Ok((Op::Text { x, y, color: decode_color(b, 5, format),
                alpha: b[5 + colour_bytes], text: text.into() }, header + len))
        }
        _ => Err("unknown draw command".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_round_trip_and_bad_input_is_rejected_in_both_formats() {
        let draw = Draw {
            window: 7,
            epoch: 3,
            ops: vec![
                Op::Fill { x: 1, y: 2, w: 30, h: 17, color: 0xFFFF, alpha: 255 },
                Op::Copy { x: 0, y: 17, w: 640, h: 340, dx: 0, dy: -17 },
                Op::Text { x: -4, y: 340, color: 0, alpha: 255, text: "ls -la 中文".into() },
            ],
        };
        for format in [PixelFormat::Rgb332, PixelFormat::Rgb565] {
            let bytes = draw.encode(format).unwrap();
            assert_eq!(bytes.len(), 10 + draw.ops.iter().map(|op| size(op, format)).sum::<usize>());
            assert_eq!(Draw::decode(&bytes, format).unwrap(), draw);
            for end in 0..bytes.len() {
                assert!(Draw::decode(&bytes[..end], format).is_err(), "prefix {end}");
            }
            let mut extra = bytes.clone();
            extra.push(0);
            assert!(Draw::decode(&extra, format).is_err());
            let mut bad_utf8 = bytes.clone();
            *bad_utf8.last_mut().unwrap() = 0xFF;
            assert!(Draw::decode(&bad_utf8, format).is_err());
            let mut unknown = bytes.clone();
            unknown[10] = 9;
            assert!(Draw::decode(&unknown, format).is_err());
            let empty = Draw { window: 1, epoch: 1, ops: vec![
                Op::Fill { x: 0, y: 0, w: 0, h: 1, color: 0, alpha: 0 }] };
            assert!(Draw::decode(&empty.encode(format).unwrap(), format).is_err());
            let long = Op::Text { x: 0, y: 0, color: 0, alpha: 0, text: "x".repeat(MAX_TEXT + 1) };
            assert!(Draw { window: 1, epoch: 1, ops: vec![long] }.encode(format).is_err());
        }
    }

    #[test]
    fn rgb565_changes_only_the_colour_fields() {
        let draw = Draw { window: 1, epoch: 2, ops: vec![
            Op::Fill { x: 0x1234, y: 2, w: 3, h: 4, color: 0xABCD, alpha: 0x56 },
            Op::Text { x: -2, y: 5, color: 0x9876, alpha: 0x32, text: "x".into() },
        ] };
        let high = draw.encode(PixelFormat::Rgb565).unwrap();
        assert_eq!(&high[10..], &[
            1, 0x12, 0x34, 0, 2, 0, 3, 0, 4, 0xCD, 0xAB, 0x56,
            3, 0xFF, 0xFE, 0, 5, 0x76, 0x98, 0x32, 0, 1, b'x',
        ]);
        assert_eq!(Draw::decode(&high, PixelFormat::Rgb565).unwrap(), draw);
        let low = draw.encode(PixelFormat::Rgb332).unwrap();
        assert_eq!(&low[10..], &[
            1, 0x12, 0x34, 0, 2, 0, 3, 0, 4, color::rgb332(0xABCD), 0x56,
            3, 0xFF, 0xFE, 0, 5, color::rgb332(0x9876), 0x32, 0, 1, b'x',
        ]);
    }

    #[test]
    fn every_legacy_palette_colour_survives_decoding_and_reencoding() {
        for q in 0..=255u8 {
            let bytes = [0, 0, 0, 1, 0, 0, 0, 1, 0, 1,
                1, 0, 0, 0, 0, 0, 1, 0, 1, q, 255];
            let draw = Draw::decode(&bytes, PixelFormat::Rgb332).unwrap();
            assert_eq!(draw.encode(PixelFormat::Rgb332).unwrap(), bytes);
        }
    }
}
