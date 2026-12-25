// SPDX-License-Identifier: Apache-2.0
//! draw-v1: commands that describe a change to a window's canonical pixels
//! more cheaply than tiles (docs/NATIVE.md). RGB565 colours are little-endian;
//! the other fields retain RDH1's big-endian order.
use crate::{color, tile::{self, PixelFormat}};
use crate::wire::{u16_at, u32_at, Result};

pub const EXTENSION: &str = "draw-v1";
pub const KIND: u8 = 18;
/// The window, its epoch and the flags, before the commands.
pub const HEADER: usize = 9;
/// The most bytes of commands in one DRAW, before compression.
pub const MAX_BODY: usize = 64 * 1024;
const LZ4: u8 = 1;
const MORE: u8 = 2;
/// TEXT bytes per command; longer runs are split by the sender.
pub const MAX_TEXT: usize = 4096;
/// TEXT styles, made from the one strike.
pub const BOLD: u8 = 1;
pub const ITALIC: u8 = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    /// Every pixel gets `color` (RGB565) and `alpha`; low quantizes on encoding.
    Fill { x: u16, y: u16, w: u16, h: u16, color: u16, alpha: u8 },
    /// The rectangle moves by (dx, dy), as if through a temporary buffer.
    Copy { x: u16, y: u16, w: u16, h: u16, dx: i16, dy: i16 },
    /// Smoothed glyphs from the shared strike, blended over what is there;
    /// (x, y) is the top-left of the first cell. `style` is a sum of `BOLD`
    /// and `ITALIC`.
    Text { x: i16, y: i16, color: u16, style: u8, text: String },
    /// A rectangle with smoothed round corners, blended at `alpha`. A zero
    /// radius tints the whole rectangle.
    Round { x: u16, y: u16, w: u16, h: u16, radius: u8, color: u16, alpha: u8 },
    /// An icon of the shared set, `size` pixels square. Its plain parts take
    /// `color`; the others have their own.
    Icon { x: i16, y: i16, icon: u8, size: u8, color: u16 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draw {
    pub window: u32,
    pub epoch: u32,
    /// The change goes on in the window's next DRAW; the viewer shows it
    /// when it has all of it.
    pub more: bool,
    pub ops: Vec<Op>,
}

impl Draw {
    pub fn encode(&self, format: PixelFormat) -> Result<Vec<u8>> {
        let mut body = Vec::with_capacity(self.ops.len() * 16);
        for op in &self.ops {
            encode_op(op, &mut body, format)?;
        }
        if body.len() > MAX_BODY {
            return Err("too many draw commands".into());
        }
        let mut flags = if self.more { MORE } else { 0 };
        // A keystroke's few commands fit one packet anyway.
        if body.len() >= 256 {
            let packed = lz4_flex::block::compress(&body);
            if packed.len() + 4 < body.len() {
                flags |= LZ4;
                let size = body.len() as u32;
                body = [&size.to_be_bytes()[..], &packed].concat();
            }
        }
        let mut out = Vec::with_capacity(HEADER + body.len());
        out.extend_from_slice(&self.window.to_be_bytes());
        out.extend_from_slice(&self.epoch.to_be_bytes());
        out.push(flags);
        out.extend_from_slice(&body);
        Ok(out)
    }

    pub fn decode(payload: &[u8], format: PixelFormat) -> Result<Self> {
        if payload.len() <= HEADER {
            return Err("short DRAW".into());
        }
        let (window, epoch, flags) = (u32_at(payload, 0), u32_at(payload, 4), payload[8]);
        if window == 0 || epoch == 0 || flags & !(LZ4 | MORE) != 0 {
            return Err("invalid DRAW".into());
        }
        let mut body = &payload[HEADER..];
        let raw;
        if flags & LZ4 != 0 {
            let size = if body.len() > 4 { u32_at(body, 0) as usize } else { 0 };
            if !(1..=MAX_BODY).contains(&size) {
                return Err("invalid DRAW size".into());
            }
            raw = tile::unpack(true, &body[4..], size)?;
            body = &raw;
        }
        let mut ops = Vec::new();
        while !body.is_empty() {
            let (op, used) = decode_op(body, format)?;
            ops.push(op);
            body = &body[used..];
        }
        Ok(Self { window, epoch, more: flags & MORE != 0, ops })
    }
}

/// The encoded size of one command, for comparing with tiles.
pub fn size(op: &Op, format: PixelFormat) -> usize {
    let colour_bytes = format.bytes_per_pixel(false);
    match op {
        Op::Fill { .. } => 10 + colour_bytes,
        Op::Copy { .. } => 13,
        Op::Text { text, .. } => 8 + colour_bytes + text.len(),
        Op::Round { .. } => 11 + colour_bytes,
        Op::Icon { .. } => 7 + colour_bytes,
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

fn i16_at(b: &[u8], at: usize) -> i16 {
    i16::from_be_bytes([b[at], b[at + 1]])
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
        Op::Text { x, y, color, style, text } => {
            if text.is_empty() || text.len() > MAX_TEXT {
                return Err("invalid TEXT length".into());
            }
            out.push(3);
            out.extend_from_slice(&x.to_be_bytes());
            out.extend_from_slice(&y.to_be_bytes());
            encode_color(*color, out, format);
            out.push(*style);
            out.extend_from_slice(&(text.len() as u16).to_be_bytes());
            out.extend_from_slice(text.as_bytes());
        }
        Op::Round { x, y, w, h, radius, color, alpha } => {
            out.push(4);
            for v in [x, y, w, h] {
                out.extend_from_slice(&v.to_be_bytes());
            }
            out.push(*radius);
            encode_color(*color, out, format);
            out.push(*alpha);
        }
        Op::Icon { x, y, icon, size, color } => {
            out.push(5);
            out.extend_from_slice(&x.to_be_bytes());
            out.extend_from_slice(&y.to_be_bytes());
            out.extend_from_slice(&[*icon, *size]);
            encode_color(*color, out, format);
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
            Ok((Op::Copy { x: u16_at(b, 1), y: u16_at(b, 3), w, h, dx: i16_at(b, 9), dy: i16_at(b, 11) }, 13))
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
            let style = b[5 + colour_bytes];
            if style & !(BOLD | ITALIC) != 0 {
                return Err("unknown TEXT style".into());
            }
            Ok((Op::Text { x: i16_at(b, 1), y: i16_at(b, 3), color: decode_color(b, 5, format),
                style, text: text.into() }, header + len))
        }
        4 => {
            need(11 + colour_bytes)?;
            let (w, h) = (u16_at(b, 5), u16_at(b, 7));
            if w == 0 || h == 0 {
                return Err("empty ROUND".into());
            }
            Ok((Op::Round { x: u16_at(b, 1), y: u16_at(b, 3), w, h, radius: b[9],
                color: decode_color(b, 10, format), alpha: b[10 + colour_bytes] }, 11 + colour_bytes))
        }
        5 => {
            need(7 + colour_bytes)?;
            Ok((Op::Icon { x: i16_at(b, 1), y: i16_at(b, 3), icon: b[5], size: b[6],
                color: decode_color(b, 7, format) }, 7 + colour_bytes))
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
            more: true,
            ops: vec![
                Op::Fill { x: 1, y: 2, w: 30, h: 17, color: 0xFFFF, alpha: 255 },
                Op::Copy { x: 0, y: 17, w: 640, h: 340, dx: 0, dy: -17 },
                Op::Round { x: 5, y: 6, w: 70, h: 28, radius: 6, color: 0xFFFF, alpha: 40 },
                Op::Icon { x: -3, y: 9, icon: 12, size: 24, color: 0xFFFF },
                Op::Text { x: -4, y: 340, color: 0, style: BOLD | ITALIC, text: "ls -la 中文".into() },
            ],
        };
        for format in [PixelFormat::Rgb332, PixelFormat::Rgb565] {
            let bytes = draw.encode(format).unwrap();
            assert_eq!(bytes.len(), HEADER + draw.ops.iter().map(|op| size(op, format)).sum::<usize>());
            assert_eq!(Draw::decode(&bytes, format).unwrap(), draw);
            let mut ends = vec![HEADER];
            for op in &draw.ops[..draw.ops.len() - 1] {
                ends.push(ends.last().unwrap() + size(op, format));
            }
            // Only whole commands decode.
            for end in 0..bytes.len() {
                let whole = ends[1..].contains(&end);
                assert_eq!(Draw::decode(&bytes[..end], format).is_ok(), whole, "prefix {end}");
            }
            let mut extra = bytes.clone();
            extra.push(0);
            assert!(Draw::decode(&extra, format).is_err());
            let mut bad_utf8 = bytes.clone();
            *bad_utf8.last_mut().unwrap() = 0xFF;
            assert!(Draw::decode(&bad_utf8, format).is_err());
            let mut unknown = bytes.clone();
            unknown[HEADER] = 9;
            assert!(Draw::decode(&unknown, format).is_err());
            unknown = bytes.clone();
            unknown[8] = 4;
            assert!(Draw::decode(&unknown, format).is_err());
            let empty = Draw { window: 1, epoch: 1, more: false, ops: vec![
                Op::Fill { x: 0, y: 0, w: 0, h: 1, color: 0, alpha: 0 }] };
            assert!(Draw::decode(&empty.encode(format).unwrap(), format).is_err());
            let flat = Draw { window: 1, epoch: 1, more: false, ops: vec![
                Op::Round { x: 0, y: 0, w: 1, h: 0, radius: 0, color: 0, alpha: 0 }] };
            assert!(Draw::decode(&flat.encode(format).unwrap(), format).is_err());
            let style = Draw { window: 1, epoch: 1, more: false, ops: vec![
                Op::Text { x: 0, y: 0, color: 0, style: 4, text: "x".into() }] };
            assert!(Draw::decode(&style.encode(format).unwrap(), format).is_err());
            let long = Op::Text { x: 0, y: 0, color: 0, style: 0, text: "x".repeat(MAX_TEXT + 1) };
            assert!(Draw { window: 1, epoch: 1, more: false, ops: vec![long] }.encode(format).is_err());
        }
    }

    #[test]
    fn long_batches_are_compressed_within_their_limit() {
        let format = PixelFormat::Rgb565;
        let line = |i: i16| Op::Text { x: 8, y: i, color: 0, style: 0, text: "drwxr-xr-x  2 user user 4096 ".into() };
        let draw = Draw { window: 1, epoch: 1, more: false, ops: (0..60).map(line).collect() };
        let bytes = draw.encode(format).unwrap();
        assert_eq!(bytes[8], LZ4);
        assert!(bytes.len() * 3 < draw.ops.iter().map(|op| size(op, format)).sum());
        assert_eq!(Draw::decode(&bytes, format).unwrap(), draw);
        for size in [0, MAX_BODY as u32 + 1, u32_at(&bytes, HEADER) - 1, u32_at(&bytes, HEADER) + 1] {
            let mut bad = bytes.clone();
            bad[HEADER..HEADER + 4].copy_from_slice(&size.to_be_bytes());
            assert!(Draw::decode(&bad, format).is_err(), "{size}");
        }
        for end in 0..bytes.len() {
            assert!(Draw::decode(&bytes[..end], format).is_err(), "prefix {end}");
        }
        let long = Draw { ops: (0..2000).map(line).collect(), ..draw };
        assert!(long.encode(format).is_err());
    }

    #[test]
    fn rgb565_changes_only_the_colour_fields() {
        let draw = Draw { window: 1, epoch: 2, more: false, ops: vec![
            Op::Fill { x: 0x1234, y: 2, w: 3, h: 4, color: 0xABCD, alpha: 0x56 },
            Op::Text { x: -2, y: 5, color: 0x9876, style: BOLD, text: "x".into() },
            Op::Round { x: 1, y: 2, w: 3, h: 4, radius: 5, color: 0xABCD, alpha: 0x56 },
            Op::Icon { x: -2, y: 5, icon: 7, size: 16, color: 0x9876 },
        ] };
        let high = draw.encode(PixelFormat::Rgb565).unwrap();
        assert_eq!(&high[HEADER..], &[
            1, 0x12, 0x34, 0, 2, 0, 3, 0, 4, 0xCD, 0xAB, 0x56,
            3, 0xFF, 0xFE, 0, 5, 0x76, 0x98, 1, 0, 1, b'x',
            4, 0, 1, 0, 2, 0, 3, 0, 4, 5, 0xCD, 0xAB, 0x56,
            5, 0xFF, 0xFE, 0, 5, 7, 16, 0x76, 0x98,
        ]);
        assert_eq!(Draw::decode(&high, PixelFormat::Rgb565).unwrap(), draw);
        let low = draw.encode(PixelFormat::Rgb332).unwrap();
        assert_eq!(&low[HEADER..], &[
            1, 0x12, 0x34, 0, 2, 0, 3, 0, 4, color::rgb332(0xABCD), 0x56,
            3, 0xFF, 0xFE, 0, 5, color::rgb332(0x9876), 1, 0, 1, b'x',
            4, 0, 1, 0, 2, 0, 3, 0, 4, 5, color::rgb332(0xABCD), 0x56,
            5, 0xFF, 0xFE, 0, 5, 7, 16, color::rgb332(0x9876),
        ]);
    }

    #[test]
    fn every_legacy_palette_colour_survives_decoding_and_reencoding() {
        for q in 0..=255u8 {
            let bytes = [0, 0, 0, 1, 0, 0, 0, 1, 0,
                1, 0, 0, 0, 0, 0, 1, 0, 1, q, 255];
            let draw = Draw::decode(&bytes, PixelFormat::Rgb332).unwrap();
            assert_eq!(draw.encode(PixelFormat::Rgb332).unwrap(), bytes);
        }
    }
}
