// SPDX-License-Identifier: Apache-2.0
use rdui::{Key, Mods};

pub(super) fn encode(key: Key, mods: Mods, text: Option<&str>, app_cursor: bool) -> Vec<u8> {
    let modifier = 1 + u8::from(mods.shift) + 2 * u8::from(mods.alt) + 4 * u8::from(mods.ctrl);
    let letter = match key {
        Key::Up => Some('A'),
        Key::Down => Some('B'),
        Key::Right => Some('C'),
        Key::Left => Some('D'),
        Key::Home => Some('H'),
        Key::End => Some('F'),
        Key::F(n @ 1..=4) => Some((b'P' + n - 1) as char),
        _ => None,
    };
    if let Some(letter) = letter {
        return if modifier != 1 {
            format!("\x1b[1;{modifier}{letter}").into_bytes()
        } else if app_cursor || matches!(key, Key::F(_)) {
            format!("\x1bO{letter}").into_bytes()
        } else {
            format!("\x1b[{letter}").into_bytes()
        };
    }
    let number = match key {
        Key::Insert => Some(2),
        Key::Delete => Some(3),
        Key::PageUp => Some(5),
        Key::PageDown => Some(6),
        Key::F(n @ 5..=12) => Some([15, 17, 18, 19, 20, 21, 23, 24][(n - 5) as usize]),
        _ => None,
    };
    if let Some(n) = number {
        return if modifier == 1 {
            format!("\x1b[{n}~")
        } else {
            format!("\x1b[{n};{modifier}~")
        }
        .into_bytes();
    }
    if key == Key::Tab && mods.shift {
        return b"\x1b[Z".to_vec();
    }
    let mut result = match key {
        Key::Enter => vec![b'\r'],
        Key::Backspace => vec![127],
        Key::Escape => vec![27],
        Key::Tab => vec![b'\t'],
        Key::Char(c) if mods.ctrl => match c.to_ascii_uppercase() {
            '@'..='_' => vec![c.to_ascii_uppercase() as u8 & 31],
            ' ' | '2' => vec![0],
            '3' => vec![27],
            '4' => vec![28],
            '5' => vec![29],
            '6' => vec![30],
            '7' | '/' => vec![31],
            '8' | '?' => vec![127],
            _ => Vec::new(),
        },
        Key::Char(c) => text.map_or_else(|| c.to_string().into_bytes(), |s| s.as_bytes().to_vec()),
        _ => text.unwrap_or_default().as_bytes().to_vec(),
    };
    if mods.alt && !result.is_empty() {
        result.insert(0, 27);
    }
    result
}
