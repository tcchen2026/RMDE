// SPDX-License-Identifier: Apache-2.0
//! Small flat icons, drawn with fills so they travel as commands: the
//! built-in apps', the file manager's, and one per kind of app for the
//! shell. Each is designed at 16 px and scales by whole steps to 24 and 32.
use crate::{theme, Canvas, Color, Rect};
use rdproto::color::rgb;

const FOLDER: Color = rgb(240, 190, 60);
const FOLDER_BACK: Color = rgb(214, 160, 40);
const PAGE_LINE: Color = rgb(120, 140, 170);
const CONSOLE: Color = rgb(30, 30, 30);
const DRIVE: Color = rgb(150, 150, 160);
const LIGHT_ON: Color = rgb(60, 200, 90);
const GLOBE: Color = rgb(30, 136, 229);
const SKY: Color = rgb(150, 200, 240);
const HILL: Color = rgb(60, 160, 80);
const SUN: Color = rgb(250, 200, 40);
const MEDIA: Color = rgb(230, 80, 40);
const KEYWORD: Color = rgb(170, 60, 190);
const STRING: Color = rgb(40, 150, 70);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    /// A folder; also the file manager's.
    Folder,
    /// A file.
    Document,
    /// The notepad: a page with lines.
    Notepad,
    /// The terminal: a dark screen with a prompt.
    Terminal,
    /// The home folder.
    Home,
    /// A drive: the file system.
    Drive,
    /// A web browser: a globe.
    Browser,
    /// A code editor or IDE: a page of coloured code.
    Code,
    /// Graphics: a picture of a hill under the sun.
    Picture,
    /// Sound and video: a play button.
    Media,
    /// Settings: three sliders.
    Settings,
    /// Any other app: a small window.
    App,
}

impl Icon {
    /// Paints the icon in the `size` square at (x, y); `size` is 16, 24 or 32.
    pub fn paint(self, c: &mut Canvas, x: i32, y: i32, size: i32) {
        // Coordinates are in the 16 px design, scaled.
        let k = (size / 16).max(1);
        let mut r = |x0: i32, y0: i32, w: i32, h: i32, color: Color| {
            c.fill(Rect::new(x + x0 * k + (size - 16 * k) / 2, y + y0 * k + (size - 16 * k) / 2, w * k, h * k), color)
        };
        match self {
            Icon::Folder => {
                r(1, 3, 6, 2, FOLDER_BACK);
                r(1, 4, 14, 10, FOLDER);
            }
            Icon::Document => {
                r(3, 1, 10, 14, theme::STRONG);
                r(4, 2, 8, 12, theme::BACKGROUND);
            }
            Icon::Notepad => {
                r(3, 1, 10, 14, PAGE_LINE);
                r(4, 2, 8, 12, theme::BACKGROUND);
                for i in 0..4 {
                    r(5, 4 + i * 2, 6, 1, PAGE_LINE);
                }
            }
            Icon::Terminal => {
                r(1, 2, 14, 12, theme::SHELL_MUTED);
                r(2, 3, 12, 10, CONSOLE);
                r(3, 5, 1, 1, theme::LIGHT);
                r(4, 6, 1, 1, theme::LIGHT);
                r(3, 7, 1, 1, theme::LIGHT);
                r(6, 9, 4, 1, theme::LIGHT);
            }
            Icon::Home => {
                for i in 0..6 {
                    r(7 - i, 2 + i, 2 + 2 * i, 1, theme::ACCENT);
                }
                r(3, 8, 10, 6, theme::ACCENT);
                r(7, 10, 2, 4, theme::BACKGROUND);
            }
            Icon::Drive => {
                r(1, 5, 14, 7, DRIVE);
                r(11, 8, 2, 1, LIGHT_ON);
            }
            Icon::Browser => {
                // A disc, row by row, with an equator and an oval meridian.
                for (y, half) in [(1, 2), (2, 4), (3, 5), (4, 6), (5, 6), (6, 7), (7, 7), (8, 7), (9, 7), (10, 6), (11, 6), (12, 5), (13, 4), (14, 2)] {
                    r(8 - half, y, 2 * half, 1, GLOBE);
                }
                r(1, 7, 14, 1, theme::LIGHT);
                for y in [2, 13] {
                    r(6, y, 4, 1, theme::LIGHT);
                }
                for (left, right) in [(5, 10), (4, 11)] {
                    let (y, h) = if left == 5 { (3, 2) } else { (5, 6) };
                    r(left, y, 1, h, theme::LIGHT);
                    r(right, y, 1, h, theme::LIGHT);
                }
                r(5, 11, 1, 2, theme::LIGHT);
                r(10, 11, 1, 2, theme::LIGHT);
            }
            Icon::Code => {
                r(2, 1, 12, 14, theme::STRONG);
                r(3, 2, 10, 12, theme::BACKGROUND);
                r(4, 4, 4, 1, KEYWORD);
                r(6, 6, 5, 1, theme::ACCENT);
                r(6, 8, 6, 1, STRING);
                r(6, 10, 3, 1, theme::ACCENT);
                r(4, 12, 2, 1, KEYWORD);
            }
            Icon::Picture => {
                r(1, 2, 14, 12, theme::STRONG);
                r(2, 3, 12, 10, SKY);
                r(10, 4, 2, 2, SUN);
                for i in 0..4 {
                    r(5 - i, 6 + i, 2 + 2 * i, 1, HILL);
                }
                r(2, 10, 12, 3, HILL);
            }
            Icon::Media => {
                r(1, 2, 14, 12, MEDIA);
                for i in 0..4 {
                    r(6, 4 + i, 1 + i, 1, theme::LIGHT);
                    r(6, 11 - i, 1 + i, 1, theme::LIGHT);
                }
            }
            Icon::Settings => {
                for (y, knob) in [(3, 9), (8, 4), (13, 11)] {
                    r(1, y, 14, 1, theme::MUTED);
                    r(knob, y - 2, 3, 5, theme::ACCENT);
                }
            }
            Icon::App => {
                r(1, 2, 14, 12, theme::ACCENT);
                r(2, 5, 12, 8, theme::BACKGROUND);
            }
        }
    }
}
