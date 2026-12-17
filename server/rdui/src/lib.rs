// SPDX-License-Identifier: Apache-2.0
//! The UI kit of RemoteDE's built-in apps (docs/NATIVE.md, "The UI kit").
//!
//! Flat and monospace: every widget lays out on the RMDE Mono cell grid
//! and paints with three primitives, fill, text and copy, which the canvas
//! applies to the window's canonical pixels and records as draw-v1
//! commands. Anything else (`Canvas::pixels`) is only marked dirty and goes
//! as tiles. Colours are RGB565: the 16-bit profiles show them exactly, and
//! the low profile gets each through `rdproto::color::rgb332`, so commands
//! and tiles agree.
#![forbid(unsafe_code)]

pub mod widgets;

pub use rddraw::Rect;
use rdproto::draw::Op;

/// An RGB565 colour (`rdproto::color::rgb` makes one).
pub type Color = u16;

/// The theme: a modern, simple desktop on 16-bit colour (the user,
/// 2026-10-28). White surfaces, near-black text, one-pixel lines and one
/// blue accent; the shell is dark. Flat colours only, so windows compress
/// well; light greys turn white on the low profile, which stays workable.
pub mod theme {
    use super::Color;
    use rdproto::color::rgb;

    /// Windows, text areas, lists, fields and menus.
    pub const BACKGROUND: Color = rgb(255, 255, 255);
    /// Text: near black, as modern Windows draws it.
    pub const TEXT: Color = rgb(24, 24, 24);
    /// Secondary text: hints, sizes, dates, column headers, inactive titles.
    pub const MUTED: Color = rgb(99, 99, 99);
    /// Side panes, button faces, the dialogs' button row and toolbars.
    pub const PANEL: Color = rgb(247, 247, 247);
    /// Text on the accent and on the shell.
    pub const LIGHT: Color = rgb(255, 255, 255);
    /// Separators.
    pub const LINE: Color = rgb(222, 222, 222);
    /// Lines that must show: buttons, fields, inactive window borders.
    pub const STRONG: Color = rgb(173, 173, 173);
    /// The active window's border, focus, default buttons and progress.
    pub const ACCENT: Color = rgb(0, 103, 192);
    /// Selected rows and menu items, under the usual text.
    pub const SELECTION: Color = rgb(204, 228, 247);
    /// The close button under the pointer, and errors.
    pub const DANGER: Color = rgb(196, 43, 28);
    /// The shell's surfaces: taskbar, Start menu, switcher and toasts.
    pub const SHELL: Color = rgb(32, 32, 32);
    /// The shell's lit items: the active window's button, the chosen row.
    pub const SHELL_LIT: Color = rgb(64, 64, 64);
    /// The shell's secondary text.
    pub const SHELL_MUTED: Color = rgb(170, 170, 170);
}

/// A size for people: "512 B", "1.5 KB", "15 MB" (1024-based, as Windows shows).
pub fn human_size(size: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = size as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    match unit {
        0 => format!("{size} B"),
        _ if value < 10.0 => format!("{value:.1} {}", UNITS[unit]),
        _ => format!("{value:.0} {}", UNITS[unit]),
    }
}

/// The cell grid of RMDE Mono.
pub fn cell() -> (i32, i32) {
    let s = rddraw::strike();
    (s.cell_w as i32, s.cell_h as i32)
}

/// Cells taken by `text` (two for East Asian wide characters).
pub fn width(text: &str) -> i32 {
    rddraw::strike().width(text) as i32
}

/// The longest prefix of `text` that fits in `cells`, and its width.
pub fn fit(text: &str, cells: i32) -> (&str, i32) {
    let s = rddraw::strike();
    let mut used = 0;
    for (i, c) in text.char_indices() {
        let w = s.cells(c) as i32;
        if used + w > cells {
            return (&text[..i], used);
        }
        used += w;
    }
    (text, used)
}

/// A built-in window's canonical pixels (opaque RGB565), and what changed
/// since the host last took them.
pub struct Canvas {
    width: i32,
    height: i32,
    raw: Vec<u8>,
    ops: Vec<Op>,
    /// Changed by `pixels`, or by commands that couldn't be recorded.
    dirty: Option<Rect>,
    clip: Rect,
    /// Each pixel carries A8 after its colour, premultiplied as Wayland's.
    alpha: bool,
    title_bar: bool,
    material: rdproto::scene::Glass,
    glass: bool,
}

impl Canvas {
    pub fn new(width: i32, height: i32) -> Self {
        let (w, h) = (width.max(1), height.max(1));
        Self {
            width: w,
            height: h,
            raw: theme::BACKGROUND.to_le_bytes().repeat((w * h) as usize),
            ops: Vec::new(),
            dirty: Some(Rect::new(0, 0, w, h)),
            clip: Rect::new(0, 0, w, h),
            alpha: false,
            title_bar: false,
            material: rdproto::scene::Glass::Title,
            glass: false,
        }
    }

    /// A canvas with alpha, transparent until drawn on.
    pub fn with_alpha(width: i32, height: i32) -> Self {
        let (w, h) = (width.max(1), height.max(1));
        Self { raw: vec![0; (w * h * 3) as usize], alpha: true, ..Self::new(w, h) }
    }

    pub fn alpha(&self) -> bool {
        self.alpha
    }

    /// Select a frosted dark client area behind the application's text.
    pub fn dark_surface(&mut self) -> Option<Color> {
        self.material = rdproto::scene::Glass::Dark;
        self.glass.then_some(rdproto::scene::DARK_FILL)
    }

    pub fn material(&self) -> rdproto::scene::Glass {
        if self.glass { self.material } else { rdproto::scene::Glass::None }
    }

    /// Repaint the frame and its frosted surfaces on a viewer change.
    pub fn set_glass(&mut self, enabled: bool) -> bool {
        if !self.title_bar || self.glass == enabled {
            return false;
        }
        self.title_bar = false;
        self.glass = enabled;
        true
    }

    pub fn size(&self) -> (i32, i32) {
        (self.width, self.height)
    }

    pub fn raw(&self) -> &[u8] {
        &self.raw
    }

    /// The pixels as a binary PPM image, for previews and test reports.
    pub fn to_ppm(&self) -> Vec<u8> {
        let mut out = format!("P6\n{} {}\n255\n", self.width, self.height).into_bytes();
        for p in self.raw.chunks_exact(if self.alpha { 3 } else { 2 }) {
            out.extend(rdproto::color::expand(u16::from_le_bytes([p[0], p[1]])));
        }
        out
    }

    /// A new size starts from the background, or transparent with alpha;
    /// the whole window goes as tiles.
    pub fn resize(&mut self, width: i32, height: i32) {
        let glass = self.glass;
        *self = if self.alpha { Self::with_alpha(width, height) } else { Self::new(width, height) };
        self.glass = glass;
    }

    /// Restricts drawing to `r` until `unclip`.
    pub fn clip(&mut self, r: Rect) {
        self.clip = r.intersect(self.bounds()).unwrap_or_default();
    }

    pub fn unclip(&mut self) {
        self.clip = self.bounds();
    }

    fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.width, self.height)
    }

    fn surface(&mut self) -> rddraw::Surface<'_> {
        rddraw::Surface {
            width: self.width as usize,
            height: self.height as usize,
            alpha: self.alpha,
            format: rdproto::tile::PixelFormat::Rgb565,
            raw: &mut self.raw,
        }
    }

    fn record(&mut self, op: Op) {
        if self.surface().apply(&op).is_some() {
            self.ops.push(op);
        }
    }

    pub fn fill(&mut self, r: Rect, color: Color) {
        let Some(r) = r.intersect(self.clip) else {
            return;
        };
        self.record(Op::Fill {
            x: r.x as u16,
            y: r.y as u16,
            w: r.w as u16,
            h: r.h as u16,
            color,
            alpha: 255,
        });
    }

    /// Covers `r` with `color` at `alpha`, on a canvas with alpha; the
    /// colour is premultiplied here, as the window's pixels are.
    pub fn fill_alpha(&mut self, r: Rect, color: Color, alpha: u8) {
        let Some(r) = r.intersect(self.clip).filter(|_| self.alpha) else {
            return;
        };
        let [red, green, blue] = rdproto::color::expand(color).map(|v| (u16::from(v) * u16::from(alpha) / 255) as u8);
        self.record(Op::Fill {
            x: r.x as u16,
            y: r.y as u16,
            w: r.w as u16,
            h: r.h as u16,
            color: rdproto::color::rgb(red, green, blue),
            alpha,
        });
    }

    /// Text on one line of cells; (x, y) is the first cell's top-left.
    /// Characters past the clip's right edge are dropped, and the clip's
    /// other edges must hold whole cells.
    pub fn text(&mut self, x: i32, y: i32, color: Color, text: &str) {
        let (cw, ch) = cell();
        if text.is_empty() || y < self.clip.y || y + ch > self.clip.y + self.clip.h {
            return;
        }
        let mut x = x;
        let mut text = text;
        while x < self.clip.x {
            let Some(c) = text.chars().next() else {
                return;
            };
            x += rddraw::strike().cells(c) as i32 * cw;
            text = &text[c.len_utf8()..];
        }
        let (text, _) = fit(text, (self.clip.x + self.clip.w - x) / cw);
        for chunk in chunks(text, rdproto::draw::MAX_TEXT) {
            if chunk.trim_start_matches(' ').is_empty() {
                x += width(chunk) * cw;
                continue;
            }
            self.record(Op::Text {
                x: x as i16,
                y: y as i16,
                color,
                alpha: 255,
                text: chunk.to_owned(),
            });
            x += width(chunk) * cw;
        }
    }

    /// Moves `r` by (dx, dy), for scrolling. Both rectangles must lie in
    /// the clip.
    pub fn copy(&mut self, r: Rect, dx: i32, dy: i32) {
        let moved = Rect::new(r.x + dx, r.y + dy, r.w, r.h);
        if r.intersect(self.clip) != Some(r) || moved.intersect(self.clip) != Some(moved) {
            return self.mark(r.union(moved));
        }
        self.record(Op::Copy {
            x: r.x as u16,
            y: r.y as u16,
            w: r.w as u16,
            h: r.h as u16,
            dx: dx as i16,
            dy: dy as i16,
        });
    }

    /// Writes opaque RGB565 pixels (icons, images); they go as tiles.
    pub fn pixels(&mut self, r: Rect, data: &[Color]) {
        let Some(v) = r.intersect(self.clip) else {
            return;
        };
        let step = if self.alpha { 3 } else { 2 };
        for y in v.y..v.y + v.h {
            for x in v.x..v.x + v.w {
                let source = ((y - r.y) * r.w + (x - r.x)) as usize;
                let at = (y * self.width + x) as usize * step;
                self.raw[at..at + 2].copy_from_slice(&data[source].to_le_bytes());
                if self.alpha {
                    self.raw[at + 2] = 255;
                }
            }
        }
        self.mark(v);
    }

    fn mark(&mut self, r: Rect) {
        if let Some(r) = r.intersect(self.bounds()) {
            self.dirty = Some(self.dirty.map_or(r, |d| d.union(r)));
        }
    }

    /// The commands recorded since the last call, and the rectangle changed
    /// in other ways. The host sends the commands if the client takes
    /// draw-v1 and they are cheaper; otherwise it sends their cells as tiles.
    pub fn take(&mut self) -> (Vec<Op>, Option<Rect>) {
        (std::mem::take(&mut self.ops), self.dirty.take())
    }
}

fn chunks(text: &str, max: usize) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let mut end = rest.len().min(max);
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        let (head, tail) = rest.split_at(end);
        rest = tail;
        Some(head)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Tab,
    Backspace,
    Delete,
    Escape,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    F(u8),
    Other,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

/// A Files window supplies the remote path. Local choices belong to the viewer.
#[derive(Debug)]
pub enum FileAction {
    Paste(std::path::PathBuf),
    Send(std::path::PathBuf),
    Cancel,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// A press or repeat; `text` is what the keymap types for it.
    Key { key: Key, mods: Mods, text: Option<String> },
    Down { x: i32, y: i32, button: Button, clicks: u8 },
    Up { x: i32, y: i32, button: Button },
    Move { x: i32, y: i32 },
    /// Positive `lines` scroll down.
    Wheel { x: i32, y: i32, lines: i32 },
    Resize { width: i32, height: i32 },
    Focus(bool),
    /// The clipboard's text, after `Context::paste`.
    Paste(String),
    /// Discard a pending paste before releasing the viewer's buttons.
    CancelPaste,
    /// The viewer finished, cancelled, or could not start the operation.
    FileFinished(Result<(), String>),
    /// Text chosen in the client's input method (ime-v1).
    Input(String),
    /// A timer the app asked for with `Context::wake_after`.
    Wake,
    /// The app's `fd` is readable.
    Readable,
    /// Close was asked from outside the window (the bar). The app
    /// answers with `Context::close`, perhaps after asking about changes.
    Close,
}

/// What an app asks of the host while handling an event.
#[derive(Debug, Default)]
pub struct Context {
    pub title: Option<String>,
    pub close: bool,
    pub minimize: bool,
    pub maximize: bool,
    /// Start an interactive move with the pointer, from the title bar.
    pub start_move: bool,
    pub copy: Option<String>,
    pub paste: bool,
    pub files: Option<FileAction>,
    pub wake_after: Option<std::time::Duration>,
    /// Open another built-in app window, for example `("notepad", path)`;
    /// an empty path opens it with nothing. Every window is its own
    /// instance, in the host process.
    pub open: Vec<(String, String)>,
}

/// What the focused text field holds, for the client's input method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    Text,
    Password,
    Terminal,
}

/// A built-in app's window.
pub trait App {
    fn title(&self) -> String;
    fn event(&mut self, event: &Event, cx: &mut Context);
    /// Repaints what changed since the last call.
    fn paint(&mut self, canvas: &mut Canvas);
    /// The focused text field's cursor (window pixels) and purpose, or None
    /// when nothing takes text (ime-v1).
    fn ime(&self) -> Option<(Rect, Purpose)> {
        None
    }
    /// Whether the app's window has alpha: transparent where it doesn't draw.
    fn alpha(&self) -> bool {
        false
    }
    /// A descriptor the host watches for the app, such as a terminal's PTY;
    /// `Event::Readable` follows when it has data.
    #[cfg(unix)]
    fn fd(&self) -> Option<std::os::fd::BorrowedFd<'_>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alpha_canvases_start_clear_and_premultiply_their_fills() {
        let mut c = Canvas::with_alpha(4, 2);
        assert!(c.raw().iter().all(|&b| b == 0));
        c.fill_alpha(Rect::new(0, 0, 2, 2), theme::LIGHT, 51);
        let p = &c.raw()[..3];
        assert_eq!(p[2], 51);
        // White at a fifth, to RGB565's nearest levels; decoders clamp to A.
        assert_eq!(rdproto::color::expand(u16::from_le_bytes([p[0], p[1]])), [49, 52, 49]);
        c.fill(Rect::new(2, 0, 2, 2), theme::ACCENT);
        assert_eq!(c.raw()[3 * 2 + 2], 255);
        c.resize(2, 2);
        assert!(c.alpha() && c.raw().len() == 12);
        let (ops, _) = c.take();
        assert!(ops.is_empty(), "a resize starts over");
    }

    #[test]
    fn canvas_records_commands_that_reproduce_its_pixels() {
        let mut c = Canvas::new(200, 60);
        let _ = c.take();
        let before = c.raw().to_vec();
        c.fill(Rect::new(0, 0, 200, 17), theme::ACCENT);
        c.text(8, 0, theme::BACKGROUND, "Notepad — 中文");
        c.copy(Rect::new(0, 0, 200, 17), 0, 17);
        c.text(8, 34, theme::TEXT, "            ");
        let (ops, dirty) = c.take();
        assert_eq!(dirty, None);
        assert_eq!(ops.len(), 3, "blank text is skipped: {ops:?}");
        let mut replay = before;
        let mut s = rddraw::Surface { width: 200, height: 60, alpha: false, format: rdproto::tile::PixelFormat::Rgb565, raw: &mut replay };
        for op in &ops {
            s.apply(op);
        }
        assert_eq!(replay, c.raw());
    }

    #[test]
    fn clipping_keeps_whole_cells_and_pixels_go_as_tiles() {
        let mut c = Canvas::new(100, 40);
        let _ = c.take();
        c.clip(Rect::new(8, 0, 40, 40));
        c.text(0, 0, theme::TEXT, "abcdefghij");
        let (ops, _) = c.take();
        assert_eq!(ops, vec![Op::Text { x: 8, y: 0, color: theme::TEXT, alpha: 255, text: "bcdef".into() }]);
        c.unclip();
        c.pixels(Rect::new(90, 30, 20, 20), &[1; 400]);
        assert_eq!(c.take(), (vec![], Some(Rect::new(90, 30, 10, 10))));
        assert_eq!(fit("ab中文", 3), ("ab", 2));
    }
    #[test]
    fn canvas_keeps_both_bytes_and_low_draw_matches_converted_pixels() {
        use rdproto::{color, draw::Draw, tile::PixelFormat};
        let (w, h) = (64, 34);
        let mut c = Canvas::new(w, h);
        let _ = c.take();
        let background = color::rgb332(theme::BACKGROUND);
        let mut low = vec![background; (w * h) as usize];
        c.fill(Rect::new(0, 0, w, h), 0xABCD);
        c.text(3, 0, 0x9876, "A中文");
        c.copy(Rect::new(0, 0, w, 17), 0, 17);
        let (ops, dirty) = c.take();
        assert!(dirty.is_none());
        assert_eq!(&c.raw()[..2], &[0xCD, 0xAB]);
        let draw = Draw { window: 1, epoch: 1, ops };
        let decoded = Draw::decode(&draw.encode(PixelFormat::Rgb332).unwrap(), PixelFormat::Rgb332).unwrap();
        let mut surface = rddraw::Surface { width: w as usize, height: h as usize,
            alpha: false, format: PixelFormat::Rgb332, raw: &mut low };
        for op in &decoded.ops { surface.apply(op); }
        let converted: Vec<_> = c.raw().chunks_exact(2)
            .map(|p| color::rgb332(u16::from_le_bytes([p[0], p[1]]))).collect();
        assert_eq!(low, converted);

        c.pixels(Rect::new(w - 1, h - 1, 2, 1), &[0x1234, 0x5678]);
        assert_eq!(&c.raw()[c.raw().len() - 2..], &[0x34, 0x12]);
        assert_eq!(c.take(), (vec![], Some(Rect::new(w - 1, h - 1, 1, 1))));
    }
}
