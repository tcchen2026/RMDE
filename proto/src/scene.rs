// SPDX-License-Identifier: Apache-2.0
use crate::wire::{u16_at, u32_at, Result};
use crate::tile::PixelFormat;
use std::collections::BTreeSet;

pub const TILE_WIDTH: usize = 64;
pub const TILE_HEIGHT: usize = 32;
pub const MAX_WINDOWS: usize = 128;
/// The desktop where no window covers it, in BGRA: a deep blue (30, 58,
/// 92) under the Windows 8 look. Clients and the reference compose on it.
pub const DESKTOP_BGRA: [u8; 4] = [92, 58, 30, 255];
/// shadow-v1: SCENE entries may cast a shadow, and frame entries join the
/// window above them.
pub const EXTENSION: &str = "shadow-v1";
pub const GLASS_EXTENSION: &str = "glass-v2";
pub const TOOLBAR_HEIGHT: i32 = 27;

/// Optional backdrop material below an RMDE caption. SCENE bits 3 and 4.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Glass {
    #[default]
    None = 0,
    Title = 1,
    Toolbar = 2,
    Dark = 3,
}

impl Glass {
    pub fn height(self, window_height: i32) -> i32 {
        let inner = (window_height - 2).max(0);
        match self {
            Self::None => 0,
            Self::Title => TITLE_HEIGHT.min(inner),
            Self::Toolbar => (TITLE_HEIGHT + TOOLBAR_HEIGHT).min(inner),
            Self::Dark => inner,
        }
    }
}

pub const TITLE_HEIGHT: i32 = 30;
/// Reserved only inside the specified regions. A dark surface uses a
/// separate marker so explicit black backgrounds stay opaque.
pub const TITLE_FILL: u16 = crate::color::rgb(182, 219, 255);
pub const DARK_FILL: u16 = crate::color::rgb(36, 0, 85);
/// How far a shadow reaches past a window's right and bottom edges.
pub const SHADOW: i32 = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: u32,
    pub epoch: u32,
    pub x: i32,
    pub y: i32,
    pub width: u16,
    pub height: u16,
    pub alpha: bool,
    /// shadow-v1: the window casts a shadow.
    pub shadow: bool,
    /// shadow-v1: part of the frame of the next non-frame entry above.
    pub frame: bool,
    pub glass: Glass,
}

impl Entry {
    /// Canonical pixels and the viewer's expanded BGRA cache.
    pub fn cache_bytes(&self, format: PixelFormat) -> usize {
        usize::from(self.width) * usize::from(self.height) * (4 + format.bytes_per_pixel(self.alpha))
    }
}

pub fn validate(entries: &[Entry], cache_limit: usize, format: PixelFormat) -> Result<()> {
    if entries.len() > MAX_WINDOWS {
        return Err("too many remote windows".into());
    }
    let mut ids = BTreeSet::new();
    let mut cost = 0usize;
    // A frame belongs to a window above it, and has no shadow of its own.
    if entries.last().is_some_and(|e| e.frame) || entries.iter().any(|e| e.frame && e.shadow) {
        return Err("invalid scene descriptor".into());
    }
    for e in entries {
        if e.id == 0
            || e.epoch == 0
            || !ids.insert(e.id)
            || !(1..=8192).contains(&e.width)
            || !(1..=8192).contains(&e.height)
            || e.glass != Glass::None && (e.alpha || e.width < 3 || i32::from(e.height) < TITLE_HEIGHT + 2)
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
        out.push(u8::from(e.alpha) | u8::from(e.shadow) << 1 | u8::from(e.frame) << 2 | (e.glass as u8) << 3);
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
        if e[20] > 31 {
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
            shadow: e[20] & 2 != 0,
            frame: e[20] & 4 != 0,
            glass: match e[20] >> 3 {
                0 => Glass::None,
                1 => Glass::Title,
                2 => Glass::Toolbar,
                _ => Glass::Dark,
            },
        });
    }
    validate(&entries, cache_limit, format)?;
    Ok((revision, entries))
}

/// shadow-v1: how dark the shadow of a window outlined by `left`, `top`,
/// `right` and `bottom` makes the desktop pixel (`x`, `y`), as the alpha of
/// premultiplied black, 0..=144. It fades out over SHADOW pixels to the
/// right and below, and fades in from the top and left edges.
pub fn shadow((left, top, right, bottom): (i32, i32, i32, i32), x: i32, y: i32) -> u8 {
    if (left..right).contains(&x) && (top..bottom).contains(&y) {
        return 0;
    }
    let reach = |u: i32, start: i32, end: i32| (u.min(end) - (u - SHADOW).max(start)).clamp(0, SHADOW);
    (reach(x, left, right) * reach(y, top, bottom)) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shadow_falls_right_and_below_and_fades() {
        let outline = (100, 50, 300, 250);
        assert_eq!(shadow(outline, 150, 100), 0, "none under the window");
        assert_eq!(shadow(outline, 99, 100), 0, "none to the left");
        assert_eq!(shadow(outline, 150, 49), 0, "none above");
        assert_eq!(shadow(outline, 300, 100), 144);
        assert_eq!(shadow(outline, 311, 100), 12);
        assert_eq!(shadow(outline, 312, 100), 0);
        assert_eq!(shadow(outline, 150, 250), 144);
        assert_eq!(shadow(outline, 150, 262), 0);
        assert_eq!(shadow(outline, 300, 51), 12, "fades in from the top");
        assert_eq!(shadow(outline, 101, 250), 12, "fades in from the left");
        assert_eq!(shadow(outline, 305, 255), 7 * 7);
    }

    #[test]
    fn flags_round_trip_and_frames_need_a_window_above() {
        let entry = |id, shadow, frame| Entry { id, epoch: 1, x: 0, y: 0, width: 4, height: 4, alpha: false, shadow, frame, glass: Glass::None };
        let entries = [entry(1, false, true), entry(2, true, false)];
        let data = encode(1, &entries, 1 << 20, PixelFormat::Rgb332).unwrap();
        assert_eq!((data[8 + 20], data[8 + 21 + 20]), (4, 2));
        assert_eq!(decode(&data, 1 << 20, PixelFormat::Rgb332).unwrap().1, entries);
        assert!(encode(1, &[entry(1, false, false), entry(2, false, true)], 1 << 20, PixelFormat::Rgb332).is_err());
        assert!(encode(1, &[entry(1, true, true), entry(2, false, false)], 1 << 20, PixelFormat::Rgb332).is_err());
        let mut bad = data.clone();
        bad[8 + 20] = 8;
        assert!(decode(&bad, 1 << 20, PixelFormat::Rgb332).is_err());
    }

    #[test]
    fn glass_is_only_valid_for_an_opaque_window_with_a_complete_caption() {
        let e = Entry {
            id: 1, epoch: 1, x: -4, y: 12, width: 64, height: 32,
            alpha: false, shadow: true, frame: false, glass: Glass::Title,
        };
        let fmt = PixelFormat::Rgb565;
        let bytes = encode(1, &[e], 1 << 20, fmt).unwrap();
        assert_eq!(bytes.len(), 8 + 21);
        assert_eq!(bytes[28], 10);
        assert_eq!(decode(&bytes, 1 << 20, fmt).unwrap().1, [e]);
        for bad in [Entry { alpha: true, ..e }, Entry { height: 31, ..e }, Entry { width: 2, ..e }] {
            assert!(validate(&[bad], 1 << 20, fmt).is_err());
        }
        for glass in [Glass::Toolbar, Glass::Dark] {
            let surface = Entry { glass, height: 90, ..e };
            let data = encode(2, &[surface], 1 << 20, fmt).unwrap();
            assert_eq!(data.len(), 8 + 21);
            assert_eq!(decode(&data, 1 << 20, fmt).unwrap().1, [surface]);
        }
        let mut bad = bytes;
        bad[28] |= 32;
        assert!(decode(&bad, 1 << 20, fmt).is_err());
    }

    #[test]
    fn cache_budget_counts_the_negotiated_canonical_bytes_and_expansion() {
        for (format, opaque, alpha) in [
            (PixelFormat::Rgb332, 5, 6),
            (PixelFormat::Rgb565, 6, 7),
        ] {
            for (alpha, step) in [(false, opaque), (true, alpha)] {
                let entry = Entry {
                    id: 1, epoch: 1, x: 0, y: 0, width: 64, height: 32,
                    alpha, shadow: false, frame: false, glass: Glass::None,
                };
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
