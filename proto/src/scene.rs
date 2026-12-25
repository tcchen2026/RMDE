// SPDX-License-Identifier: Apache-2.0
use crate::wire::{u16_at, u32_at, Result};
use crate::tile::PixelFormat;
use std::collections::BTreeSet;

pub const TILE_WIDTH: usize = 64;
pub const TILE_HEIGHT: usize = 32;
pub const MAX_WINDOWS: usize = 128;
/// chrome-v1: SCENE entries may float, and frame entries join the window
/// above them.
pub const EXTENSION: &str = "chrome-v1";
pub const GLASS_EXTENSION: &str = "glass-v3";
/// The corner radius of a floating window.
pub const RADIUS: i32 = 10;

/// What shows behind a window's translucent pixels: the desktop below as it
/// is, or frosted to a light or a dark surface. SCENE bits 3 and 4.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Glass {
    #[default]
    None = 0,
    Light = 1,
    Dark = 2,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub id: u32,
    pub epoch: u32,
    pub x: i32,
    pub y: i32,
    pub width: u16,
    pub height: u16,
    /// Bit 0: pixels carry A8, their colour premultiplied.
    pub alpha: bool,
    /// Bit 1: the viewer rounds the window's corners and draws a hairline
    /// and a shadow around it.
    pub floating: bool,
    /// Bit 2: part of the frame of the next non-frame entry above.
    pub frame: bool,
    pub glass: Glass,
    /// Bit 5: the active window, with a deeper shadow.
    pub active: bool,
    /// Bit 6: pixels are RGB565 whatever the profile.
    pub deep: bool,
}

impl Entry {
    pub fn format(&self, profile: PixelFormat) -> PixelFormat {
        if self.deep { PixelFormat::Rgb565 } else { profile }
    }
    /// Canonical pixels and the viewer's expanded BGRA cache.
    pub fn cache_bytes(&self, profile: PixelFormat) -> usize {
        usize::from(self.width) * usize::from(self.height)
            * (4 + self.format(profile).bytes_per_pixel(self.alpha))
    }
}

pub fn validate(entries: &[Entry], cache_limit: usize, format: PixelFormat) -> Result<()> {
    if entries.len() > MAX_WINDOWS {
        return Err("too many remote windows".into());
    }
    let mut ids = BTreeSet::new();
    let mut cost = 0usize;
    // A frame belongs to a window above it, which floats for them both.
    if entries.last().is_some_and(|e| e.frame) || entries.iter().any(|e| e.frame && (e.floating || e.active)) {
        return Err("invalid scene descriptor".into());
    }
    for e in entries {
        if e.id == 0
            || e.epoch == 0
            || !ids.insert(e.id)
            || !(1..=8192).contains(&e.width)
            || !(1..=8192).contains(&e.height)
            || e.glass != Glass::None && !e.alpha
            || !(-32768..=32768).contains(&e.x)
            || !(-32768..=32768).contains(&e.y)
        {
            return Err("invalid scene descriptor".into());
        }
        cost = cost
            .checked_add(e.cache_bytes(format))
            .ok_or("scene cache size overflow")?;
        if cost > cache_limit {
            return Err("scene exceeds window cache limit".into());
        }
    }
    Ok(())
}

pub fn encode(revision: u32, entries: &[Entry], cache_limit: usize, format: PixelFormat) -> Result<Vec<u8>> {
    validate(entries, cache_limit, format)?;
    if revision == 0 {
        return Err("scene revision wrapped".into());
    }
    let mut out = Vec::with_capacity(8 + entries.len() * 21);
    out.extend_from_slice(&revision.to_be_bytes());
    out.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for e in entries {
        out.extend_from_slice(&e.id.to_be_bytes());
        out.extend_from_slice(&e.epoch.to_be_bytes());
        out.extend_from_slice(&e.x.to_be_bytes());
        out.extend_from_slice(&e.y.to_be_bytes());
        out.extend_from_slice(&e.width.to_be_bytes());
        out.extend_from_slice(&e.height.to_be_bytes());
        out.push(u8::from(e.alpha) | u8::from(e.floating) << 1 | u8::from(e.frame) << 2 | (e.glass as u8) << 3
            | u8::from(e.active) << 5 | u8::from(e.deep) << 6);
    }
    Ok(out)
}

pub fn decode(data: &[u8], cache_limit: usize, format: PixelFormat) -> Result<(u32, Vec<Entry>)> {
    if data.len() < 8 {
        return Err("short SCENE".into());
    }
    let revision = u32_at(data, 0);
    let count = u32_at(data, 4) as usize;
    if revision == 0 || count > MAX_WINDOWS || data.len() != 8 + count * 21 {
        return Err("SCENE size".into());
    }
    let mut entries = Vec::with_capacity(count);
    for e in data[8..].chunks_exact(21) {
        let glass = match e[20] >> 3 & 3 {
            0 => Glass::None,
            1 => Glass::Light,
            2 => Glass::Dark,
            _ => return Err("invalid scene descriptor".into()),
        };
        if e[20] > 127 {
            return Err("invalid scene descriptor".into());
        }
        entries.push(Entry {
            id: u32_at(e, 0),
            epoch: u32_at(e, 4),
            x: u32_at(e, 8) as i32,
            y: u32_at(e, 12) as i32,
            width: u16_at(e, 16),
            height: u16_at(e, 18),
            alpha: e[20] & 1 != 0,
            floating: e[20] & 2 != 0,
            frame: e[20] & 4 != 0,
            glass,
            active: e[20] & 32 != 0,
            deep: e[20] & 64 != 0,
        });
    }
    validate(&entries, cache_limit, format)?;
    Ok((revision, entries))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: u32) -> Entry {
        Entry { id, epoch: 1, width: 4, height: 4, ..Entry::default() }
    }

    #[test]
    fn flags_round_trip_and_frames_need_a_window_above() {
        let format = PixelFormat::Rgb332;
        let frame = Entry { frame: true, ..entry(1) };
        let window = Entry { floating: true, active: true, ..entry(2) };
        let data = encode(1, &[frame, window], 1 << 20, format).unwrap();
        assert_eq!((data[8 + 20], data[8 + 21 + 20]), (4, 34));
        assert_eq!(decode(&data, 1 << 20, format).unwrap().1, [frame, window]);
        for bad in [[entry(1), Entry { frame: true, ..entry(2) }],
                    [Entry { frame: true, floating: true, ..entry(1) }, entry(2)],
                    [Entry { frame: true, active: true, ..entry(1) }, entry(2)]] {
            assert!(encode(1, &bad, 1 << 20, format).is_err());
        }
        for flags in [128, 24] {
            let mut bad = data.clone();
            bad[8 + 21 + 20] = flags;
            assert!(decode(&bad, 1 << 20, format).is_err());
        }
    }

    #[test]
    fn glass_needs_alpha_to_show_through() {
        let format = PixelFormat::Rgb565;
        for glass in [Glass::Light, Glass::Dark] {
            let window = Entry { glass, alpha: true, deep: true, ..entry(1) };
            let data = encode(1, &[window], 1 << 20, format).unwrap();
            assert_eq!(data[28], 65 | (glass as u8) << 3);
            assert_eq!(decode(&data, 1 << 20, format).unwrap().1, [window]);
            assert!(validate(&[Entry { alpha: false, ..window }], 1 << 20, format).is_err());
        }
    }

    #[test]
    fn cache_budget_counts_the_windows_canonical_bytes_and_expansion() {
        for (format, deep, opaque, alpha) in [
            (PixelFormat::Rgb332, false, 5, 6),
            (PixelFormat::Rgb332, true, 6, 7),
            (PixelFormat::Rgb565, false, 6, 7),
        ] {
            for (alpha, step) in [(false, opaque), (true, alpha)] {
                let entry = Entry { width: 64, height: 32, alpha, deep, ..entry(1) };
                let cost = 64 * 32 * step;
                assert!(validate(&[entry], cost - 1, format).is_err());
                let bytes = encode(1, &[entry], cost, format).unwrap();
                assert_eq!(bytes.len(), 8 + 21);
                assert!(decode(&bytes, cost - 1, format).is_err());
                assert_eq!(decode(&bytes, cost, format).unwrap().1, [entry]);
            }
        }
    }
}
