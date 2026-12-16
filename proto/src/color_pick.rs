// SPDX-License-Identifier: Apache-2.0
// Shared by `color.rs` and `build.rs`, which makes the RGB332 table from it.

/// The 8-bit channels of an RGB565 colour, by bit replication.
pub const fn expand(c: u16) -> [u8; 3] {
    let (r, g, b) = ((c >> 11) as u8, ((c >> 5) & 63) as u8, (c & 31) as u8);
    [r << 3 | r >> 2, g << 2 | g >> 4, b << 3 | b >> 2]
}

/// The 8-bit channels of an RGB332 colour, as the client expands them.
pub const fn expand332(q: u8) -> [u8; 3] {
    [((q >> 5) as u16 * 255 / 7) as u8, (((q >> 2) & 7) as u16 * 255 / 7) as u8, ((q & 3) as u16 * 255 / 3) as u8]
}

/// Luma first, then the channels; a source with colour keeps about as
/// much, and a grey pays for any yellow, which the eye sees first.
// The library reads the table instead; only build.rs and tests call it.
#[allow(dead_code)]
fn pick(c: u16) -> u8 {
    let [r, g, b] = expand(c).map(f64::from);
    let chroma = |x: [f64; 3]| x.iter().cloned().fold(f64::MIN, f64::max) - x.iter().cloned().fold(f64::MAX, f64::min);
    let source = chroma([r, g, b]);
    let cost = |q: u8| {
        let t = expand332(q).map(f64::from);
        let (dr, dg, db) = (t[0] - r, t[1] - g, t[2] - b);
        let luma = 0.30 * dr + 0.59 * dg + 0.11 * db;
        let tint = chroma(t) - source;
        let yellow = if source < 24.0 { ((t[0] + t[1]) / 2.0 - t[2]).max(0.0) } else { 0.0 };
        3.0 * luma * luma + dr * dr + dg * dg + db * db + 2.0 * tint * tint + 8.0 * yellow * yellow
    };
    (0..=255u8).min_by(|&a, &b| cost(a).total_cmp(&cost(b))).unwrap()
}
