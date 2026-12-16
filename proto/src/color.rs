// SPDX-License-Identifier: Apache-2.0
//! RGB565 colours and the RGB332 lookup table for the low profile.
//! Preserve neutral greys, including near black.

/// The nearest RGB565 colour to 8-bit `r`, `g` and `b`.
pub const fn rgb(r: u8, g: u8, b: u8) -> u16 {
    level(r, 31) << 11 | level(g, 63) << 5 | level(b, 31)
}

const fn level(v: u8, max: u32) -> u16 {
    ((v as u32 * max + 127) / 255) as u16
}

include!("color_pick.rs");

/// The RGB332 colour that looks closest to an RGB565 one, from the table
/// `build.rs` makes with `pick`: a lookup is an index, so no host pays to
/// build it at startup (a Pi Zero would take seconds), for 64 KiB.
pub fn rgb332(c: u16) -> u8 {
    TABLE[usize::from(c)]
}

static TABLE: [u8; 65536] = *include_bytes!(concat!(env!("OUT_DIR"), "/rgb332.bin"));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_round_trip_and_greys_stay_grey_in_rgb332() {
        assert_eq!(expand(rgb(255, 255, 255)), [255, 255, 255]);
        assert_eq!(expand(rgb(0, 101, 189)), [0, 101, 189]);
        assert_eq!(rgb332(rgb(255, 255, 255)), 0xFF);
        assert_eq!(rgb332(rgb(0, 0, 0)), 0x00);
        // Plain rounding makes (33, 32, 33) olive (36, 36, 0).
        assert_eq!(rgb332(rgb(33, 32, 33)), 0x00);
        for v in (0..=255).step_by(5) {
            let [r, g, b] = expand332(rgb332(rgb(v, v, v)));
            // At most RGB332's one-step warm grey, (182, 182, 170).
            assert!(u16::from(b) + 12 >= u16::from(r.min(g)), "grey {v} turned yellow: {r} {g} {b}");
        }
        // Colours keep their hue.
        assert_eq!(rgb332(rgb(255, 0, 0)), 0xE0);
        assert_eq!(rgb332(rgb(0, 0, 255)), 0x03);
    }

    #[test]
    fn the_built_table_is_picks() {
        for c in (0..=u16::MAX).step_by(97).chain([u16::MAX]) {
            assert_eq!(rgb332(c), pick(c), "{c:#06x}");
        }
    }
}
