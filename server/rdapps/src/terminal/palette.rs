// SPDX-License-Identifier: Apache-2.0
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
use rdproto::color::rgb;

/// The terminal is dark (the user, 2026-10-27): clear colours of an even
/// brightness on the shell's deep slate, blue included.
const ANSI: [[u8; 3]; 16] = [
    [41, 48, 66],
    [240, 100, 107],
    [126, 201, 124],
    [230, 193, 107],
    [102, 161, 255],
    [199, 135, 232],
    [84, 197, 209],
    [206, 213, 224],
    [115, 125, 148],
    [255, 131, 135],
    [159, 227, 152],
    [250, 217, 141],
    [143, 187, 255],
    [222, 166, 250],
    [131, 223, 233],
    [245, 248, 252],
];

pub(super) const FOREGROUND: rdui::Color = rgb(216, 222, 233);
pub(super) const BACKGROUND: rdui::Color = rgb(16, 18, 27);
/// The cursor, and the text under it.
pub(super) const CURSOR: rdui::Color = rgb(230, 236, 245);
/// Selected cells, under their own text.
pub(super) const SELECTED: rdui::Color = rgb(50, 82, 140);
/// The matches of a search, but for the selected one.
pub(super) const MATCH: rdui::Color = rgb(99, 81, 24);

/// The 8-bit channels of a colour, for OSC colour queries.
pub(super) fn expand(color: rdui::Color) -> Rgb {
    let [r, g, b] = rdproto::color::expand(color);
    Rgb { r, g, b }
}

/// A colour a program set (OSC 4, 10 and 11), or the palette's.
pub(super) fn indexed(index: usize, colors: &Colors) -> rdui::Color {
    if let Some(Rgb { r, g, b }) = colors[index] {
        return rgb(r, g, b);
    }
    match index {
        0..=15 => {
            let [r, g, b] = ANSI[index];
            rgb(r, g, b)
        }
        16..=231 => {
            let n = index - 16;
            let cube = [0, 95, 135, 175, 215, 255];
            rgb(cube[n / 36], cube[n / 6 % 6], cube[n % 6])
        }
        232..=255 => {
            let v = 8 + (index as u8 - 232) * 10;
            rgb(v, v, v)
        }
        _ if index == NamedColor::Background as usize => BACKGROUND,
        _ => FOREGROUND,
    }
}

/// Bold brightens the eight basic colours.
pub(super) fn color(color: Color, bold: bool, colors: &Colors) -> rdui::Color {
    let bright = |i: usize| indexed(i + if bold && i < 8 { 8 } else { 0 }, colors);
    match color {
        Color::Spec(Rgb { r, g, b }) => rgb(r, g, b),
        Color::Indexed(i) => bright(i as usize),
        Color::Named(c) => {
            let i = c as usize;
            if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&i) {
                dim(indexed(i - NamedColor::DimBlack as usize, colors))
            } else {
                bright(i)
            }
        }
    }
}

/// Faint text: two thirds of the way from the background.
pub(super) fn dim(color: rdui::Color) -> rdui::Color {
    let ([r, g, b], [x, y, z]) = (rdproto::color::expand(color), rdproto::color::expand(BACKGROUND));
    let mix = |a: u8, b: u8| ((u16::from(a) * 2 + u16::from(b)) / 3) as u8;
    rgb(mix(r, x), mix(g, y), mix(b, z))
}
