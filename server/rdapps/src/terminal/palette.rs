// SPDX-License-Identifier: Apache-2.0
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};

/// The terminal is dark (the user, 2026-10-27), with Windows Terminal's
/// Campbell colours, which stay readable on black.
const ANSI: [[u8; 3]; 16] = [
    [12, 12, 12],
    [197, 15, 31],
    [19, 161, 14],
    [193, 156, 0],
    [0, 55, 218],
    [136, 23, 152],
    [58, 150, 221],
    [204, 204, 204],
    [118, 118, 118],
    [231, 72, 86],
    [22, 198, 12],
    [249, 241, 165],
    [59, 120, 255],
    [180, 0, 158],
    [97, 214, 214],
    [242, 242, 242],
];

/// Campbell's default text on its near-black background.
pub(super) const FOREGROUND: rdui::Color = rgb(204, 204, 204);
pub(super) const BACKGROUND: rdui::Color = rgb(8, 8, 8);
/// Selected cells, under their own text.
pub(super) const SELECTED: rdui::Color = rgb(38, 79, 120);

use rdproto::color::rgb;

/// The 8-bit channels of a colour, for OSC colour queries.
pub(super) fn expand(color: rdui::Color) -> Rgb {
    let [r, g, b] = rdproto::color::expand(color);
    Rgb { r, g, b }
}

pub(super) fn indexed(index: usize) -> rdui::Color {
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
        257 => BACKGROUND,
        _ => FOREGROUND,
    }
}

pub(super) fn color(color: Color, bold: bool) -> rdui::Color {
    match color {
        Color::Spec(Rgb { r, g, b }) => rgb(r, g, b),
        Color::Indexed(i) => indexed(i as usize + if bold && i < 8 { 8 } else { 0 }),
        Color::Named(c) => {
            let i = c as usize;
            if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&i) {
                indexed(i - NamedColor::DimBlack as usize)
            } else {
                indexed(i + if bold && i < 8 { 8 } else { 0 })
            }
        }
    }
}
