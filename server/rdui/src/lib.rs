// SPDX-License-Identifier: Apache-2.0
//! The UI kit of RemoteDE's built-in apps (docs/NATIVE.md, "The UI kit").
//!
//! Every widget lays out on the RMDE Mono cell grid and paints with a few
//! primitives: fill, copy, text, rounded rectangle and icon. The canvas
//! applies them to the window's canonical pixels and records them as draw-v1
//! commands. Anything else (`Canvas::pixels`) is only marked dirty and goes
//! as tiles. Windows of the kit are RGB565 in every profile, so commands and
//! tiles agree and smoothed text has shades to blend with.
#![forbid(unsafe_code)]

pub mod widgets;

pub use rddraw::{Icon, Rect};
pub use rdproto::draw::{BOLD, ITALIC};
pub use rdproto::scene::Glass;
use rdproto::draw::Op;

/// An RGB565 colour (`rdproto::color::rgb` makes one).
pub type Color = u16;

/// The theme (the user, 2026-12-26: "the ui is ugly"): white content on a
/// cool grey frame, slate secondary text and one blue accent. The shell and
/// the terminal are a deep slate. Flat colours, so windows compress well.
pub mod theme {
    use super::Color;
    use rdproto::color::rgb;

    /// Content: text areas, lists, fields and menus.
    pub const BACKGROUND: Color = rgb(255, 255, 255);
    pub const TEXT: Color = rgb(24, 28, 33);
    /// Secondary text: hints, sizes, dates, column headers, inactive titles.
    pub const MUTED: Color = rgb(99, 109, 123);
    /// Commands that don't apply now.
    pub const FAINT: Color = rgb(165, 174, 189);
    /// The window's frame: title bars, toolbars, side panes, status bars.
    pub const CHROME: Color = rgb(239, 243, 247);
    /// Faces of plain buttons.
    pub const PANEL: Color = rgb(247, 251, 255);
    /// Text on the accent and on the shell.
    pub const LIGHT: Color = rgb(255, 255, 255);
    /// Separators.
    pub const LINE: Color = rgb(222, 227, 231);
    /// Lines that must show: buttons and fields.
    pub const STRONG: Color = rgb(189, 198, 206);
    /// Focus, default buttons, progress and the shell's marks.
    pub const ACCENT: Color = rgb(49, 109, 239);
    /// Selected rows and text, under the usual text.
    pub const SELECTION: Color = rgb(206, 227, 255);
    /// Every match of a search.
    pub const MATCH: Color = rgb(255, 235, 156);
    /// The close button under the pointer, and errors.
    pub const DANGER: Color = rgb(214, 48, 49);
    pub const WARNING: Color = rgb(230, 154, 33);
    pub const SUCCESS: Color = rgb(74, 190, 107);
    /// The shell's surfaces: taskbar, Start menu, switcher and toasts.
    pub const SHELL: Color = rgb(25, 28, 41);
    /// The shell's lit items: the active window's button, the chosen row.
    pub const SHELL_LIT: Color = rgb(57, 65, 82);
    /// The inside of the shell's text fields, and their selected text.
    pub const SHELL_FIELD: Color = rgb(16, 18, 27);
    pub const SHELL_SELECTION: Color = rgb(50, 82, 140);
    /// The shell's secondary text.
    pub const SHELL_MUTED: Color = rgb(156, 170, 189);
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

/// Compares names as people do: letters without case, numbers by value.
pub fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    let number = |c: &mut std::iter::Peekable<std::str::Chars>| -> String {
        let mut digits = String::new();
        while let Some(d) = c.next_if(char::is_ascii_digit) {
            digits.push(d);
        }
        digits
    };
    loop {
        let order = match (x.peek(), y.peek()) {
            (None, None) => return a.cmp(b),
            (None, _) => return std::cmp::Ordering::Less,
            (_, None) => return std::cmp::Ordering::Greater,
            (Some(p), Some(q)) if p.is_ascii_digit() && q.is_ascii_digit() => {
                let (p, q) = (number(&mut x), number(&mut y));
                let (p, q) = (p.trim_start_matches('0'), q.trim_start_matches('0'));
                p.len().cmp(&q.len()).then_with(|| p.cmp(q))
            }
            _ => {
                let (p, q) = (x.next().unwrap(), y.next().unwrap());
                p.to_lowercase().cmp(q.to_lowercase())
            }
        };
        if order != std::cmp::Ordering::Equal {
            return order;
        }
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

/// A built-in window's canonical pixels (RGB565, with premultiplied A8 when
/// something shows through), and what changed since the host last took them.
pub struct Canvas {
    width: i32,
    height: i32,
    raw: Vec<u8>,
    ops: Vec<Op>,
    /// Changed by `pixels`, or by commands that couldn't be recorded.
    dirty: Option<Rect>,
    clip: Rect,
    alpha: bool,
    glass: Glass,
}

impl Canvas {
    /// An opaque window, white until drawn on.
    pub fn new(width: i32, height: i32) -> Self {
        Self::start(width, height, false, Glass::None)
    }

    /// A canvas with alpha, transparent until drawn on.
    pub fn with_alpha(width: i32, height: i32) -> Self {
        Self::start(width, height, true, Glass::None)
    }

    /// A window whose frame the viewer frosts: `surface` leaves it clear.
    pub fn with_glass(width: i32, height: i32, glass: Glass) -> Self {
        Self::start(width, height, glass != Glass::None, glass)
    }

    /// The first command covers the whole window, so the commands since a
    /// canvas began are enough to draw it from nothing.
    fn start(width: i32, height: i32, alpha: bool, glass: Glass) -> Self {
        let (w, h) = (width.max(1), height.max(1));
        let bounds = Rect::new(0, 0, w, h);
        let mut canvas = Self {
            width: w,
            height: h,
            raw: vec![0; (w * h) as usize * if alpha { 3 } else { 2 }],
            ops: Vec::new(),
            dirty: None,
            clip: bounds,
            alpha,
            glass,
        };
        if alpha {
            canvas.clear(bounds);
        } else {
            canvas.fill(bounds, theme::BACKGROUND);
        }
        canvas
    }

    /// Starts over in this size, for an app that paints everything next.
    pub fn restart(&mut self, width: i32, height: i32, glass: Glass) {
        let alpha = self.alpha && self.glass == Glass::None;
        *self = if alpha { Self::with_alpha(width, height) } else { Self::with_glass(width, height, glass) };
    }

    pub fn alpha(&self) -> bool {
        self.alpha
    }

    pub fn glass(&self) -> Glass {
        self.glass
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

    fn record(&mut self, op: Op) {
        let mut surface = rddraw::Surface {
            width: self.width as usize,
            height: self.height as usize,
            alpha: self.alpha,
            format: rdproto::tile::PixelFormat::Rgb565,
            raw: &mut self.raw,
        };
        if surface.apply(&op).is_some() {
            self.ops.push(op);
        }
    }

    pub fn fill(&mut self, r: Rect, color: Color) {
        self.replace(r, color, 255);
    }

    /// Makes `r` transparent.
    fn clear(&mut self, r: Rect) {
        self.replace(r, 0, 0);
    }

    fn replace(&mut self, r: Rect, color: Color, alpha: u8) {
        let Some(r) = r.intersect(self.clip) else {
            return;
        };
        self.record(Op::Fill { x: r.x as u16, y: r.y as u16, w: r.w as u16, h: r.h as u16, color, alpha });
    }

    /// A part of the window's frame: `color`, or the viewer's glass.
    pub fn surface(&mut self, r: Rect, color: Color) {
        if self.glass == Glass::None {
            self.fill(r, color);
        } else {
            self.clear(r);
        }
    }

    /// Lays `color` over `r` at `alpha`, with round corners. Where the clip
    /// cuts the shape, that part is a plain rectangle.
    pub fn tint(&mut self, r: Rect, radius: i32, color: Color, alpha: u8) {
        let Some(visible) = r.intersect(self.clip) else {
            return;
        };
        let radius = if visible == r { radius.clamp(0, 255) as u8 } else { 0 };
        if radius == 0 && alpha == 255 {
            return self.fill(visible, color);
        }
        let Rect { x, y, w, h } = visible;
        self.record(Op::Round { x: x as u16, y: y as u16, w: w as u16, h: h as u16, radius, color, alpha });
    }

    /// A rectangle with smoothed round corners.
    pub fn round(&mut self, r: Rect, radius: i32, color: Color) {
        self.tint(r, radius, color, 255);
    }

    /// A rounded outline, one pixel or thicker, around a filled inside.
    pub fn bordered(&mut self, r: Rect, radius: i32, thickness: i32, line: Color, inside: Color) {
        self.round(r, radius, line);
        let t = thickness;
        self.round(Rect::new(r.x + t, r.y + t, r.w - 2 * t, r.h - 2 * t), radius - t, inside);
    }

    /// An icon of `rddraw::ICON_SIZES`; its plain parts take `color`.
    pub fn icon(&mut self, x: i32, y: i32, size: i32, icon: Icon, color: Color) {
        let r = Rect::new(x, y, size, size);
        if r.intersect(self.clip) == Some(r) {
            self.record(Op::Icon { x: x as i16, y: y as i16, icon: icon as u8, size: size as u8, color });
        }
    }

    /// Text on one line of cells; (x, y) is the first cell's top-left.
    /// Characters past the clip's right edge are dropped, and the clip's
    /// other edges must hold whole cells.
    pub fn text(&mut self, x: i32, y: i32, color: Color, text: &str) {
        self.styled(x, y, color, 0, text);
    }

    /// `text` in `BOLD`, `ITALIC` or both.
    pub fn styled(&mut self, x: i32, y: i32, color: Color, style: u8, text: &str) {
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
            // Blanks draw nothing, so neither end of a run needs them.
            let shown = chunk.trim_start_matches(' ');
            let start = x + (chunk.len() - shown.len()) as i32 * cw;
            let shown = shown.trim_end_matches(' ');
            if !shown.is_empty() {
                self.record(Op::Text { x: start as i16, y: y as i16, color, style, text: shown.to_owned() });
            }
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

    /// Writes opaque RGB565 pixels (pictures); they go as tiles.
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

/// Where a block of rows went between two paints: its first row before and
/// after, and how many rows it has. The longest run of at least two, of
/// which some changed place, so moving it saves drawing them.
pub fn moved<T: PartialEq + std::hash::Hash>(old: &[T], new: &[T]) -> Option<(usize, usize, usize)> {
    use std::hash::{DefaultHasher, Hasher};
    if old.len() != new.len() || old == new {
        return None;
    }
    let hash = |rows: &[T]| -> Vec<u64> {
        rows.iter().map(|row| {
            let mut hash = DefaultHasher::new();
            row.hash(&mut hash);
            hash.finish()
        }).collect()
    };
    let (before, after) = (hash(old), hash(new));
    let n = new.len() as isize;
    let mut best: Option<(usize, usize, usize)> = None;
    for delta in (1 - n..n).filter(|&d| d != 0) {
        let (mut start, mut count, mut changed) = (0, 0, false);
        for y in 0..n {
            let to = y + delta;
            if !(0..n).contains(&to) || before[y as usize] != after[to as usize] {
                (count, changed) = (0, false);
                continue;
            }
            if count == 0 {
                start = y as usize;
            }
            count += 1;
            changed |= before[to as usize] != after[to as usize];
            if count >= 2 && changed && best.is_none_or(|(_, _, longest)| count > longest) {
                best = Some((start, start.saturating_add_signed(delta), count));
            }
        }
    }
    // Hashes only propose the block.
    best.filter(|&(from, to, count)| old[from..from + count] == new[to..to + count])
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
    Down { x: i32, y: i32, button: Button, clicks: u8, mods: Mods },
    Up { x: i32, y: i32, button: Button },
    Move { x: i32, y: i32 },
    /// The pointer went to another window.
    Leave,
    /// Positive `lines` scroll down. A notch of a wheel is three.
    Wheel { x: i32, y: i32, lines: i32, mods: Mods },
    /// The canvas is new, in this size: lay out and paint everything.
    Resize { width: i32, height: i32 },
    Focus(bool),
    /// The window fills the desktop, or no longer does.
    Maximized(bool),
    /// The item chosen in the menu the app opened, or None: dismissed.
    Menu(Option<usize>),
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

/// A menu for the host to open in a window of its own, over the app's.
#[derive(Clone, Debug, PartialEq)]
pub struct MenuRequest {
    pub items: Vec<widgets::MenuItem>,
    /// Its corner, in the app's window.
    pub x: i32,
    pub y: i32,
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
    /// Open a menu; `Event::Menu` answers.
    pub menu: Option<MenuRequest>,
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
    /// The glass behind the window's frame, for viewers that want it.
    fn glass(&self) -> Glass {
        Glass::None
    }
    /// With glass, the parts that hide what is below: the content.
    fn opaque(&self) -> Vec<Rect> {
        Vec::new()
    }
    /// Descriptors the host watches for the app, such as a terminal's PTYs;
    /// `Event::Readable` follows when any has data.
    #[cfg(unix)]
    fn fds(&self) -> Vec<std::os::fd::BorrowedFd<'_>> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_canvas_and_its_commands_draw_the_same_window_from_nothing() {
        for glass in [Glass::None, Glass::Light] {
            let mut c = Canvas::with_glass(200, 60, glass);
            assert_eq!(c.alpha(), glass != Glass::None);
            c.surface(Rect::new(0, 0, 200, 20), theme::CHROME);
            c.styled(8, 0, theme::TEXT, BOLD | ITALIC, "Notepad — 中文");
            c.bordered(Rect::new(10, 22, 60, 30), 6, 1, theme::STRONG, theme::BACKGROUND);
            c.tint(Rect::new(0, 0, 200, 60), 0, theme::TEXT, 60);
            c.icon(100, 24, 24, Icon::Folder, theme::TEXT);
            c.copy(Rect::new(0, 0, 200, 20), 0, 30);
            c.text(8, 34, theme::TEXT, "            ");
            let (ops, dirty) = c.take();
            assert_eq!(dirty, None);
            assert_eq!(ops.len(), 8, "blank text is skipped: {ops:?}");
            let mut replay = vec![7; c.raw().len()];
            let mut s = rddraw::Surface { width: 200, height: 60, alpha: c.alpha(),
                format: rdproto::tile::PixelFormat::Rgb565, raw: &mut replay };
            for op in &ops {
                s.apply(op);
            }
            assert!(replay == c.raw());
            c.restart(20, 10, glass);
            assert_eq!((c.size(), c.glass(), c.take().0.len()), ((20, 10), glass, 1));
        }
    }

    #[test]
    fn translucent_layers_keep_premultiplied_colour() {
        let mut c = Canvas::with_alpha(4, 2);
        assert!(c.raw().iter().all(|&b| b == 0));
        c.tint(Rect::new(0, 0, 2, 2), 0, theme::LIGHT, 51);
        assert_eq!(c.raw()[2], 51);
        // White at a fifth, to RGB565's nearest levels; decoders clamp to A.
        let [r, g, b] = rdproto::color::expand(u16::from_le_bytes([c.raw()[0], c.raw()[1]]));
        assert!([r, g, b].iter().all(|&v| v.abs_diff(51) <= 4), "{r} {g} {b}");
        c.fill(Rect::new(2, 0, 2, 2), theme::ACCENT);
        assert_eq!(c.raw()[3 * 2 + 2], 255);
        c.restart(2, 2, Glass::None);
        assert!(c.alpha() && c.raw().len() == 12);
    }

    #[test]
    fn names_sort_as_people_read_them() {
        let mut names = ["file10.txt", "File2.txt", "file2.txt", "a", "file002b", "中文", "File1.txt"];
        names.sort_by(|a, b| natural(a, b));
        assert_eq!(names, ["a", "File1.txt", "File2.txt", "file2.txt", "file002b", "file10.txt", "中文"]);
    }

    #[test]
    fn clipping_keeps_whole_cells_and_pixels_go_as_tiles() {
        let mut c = Canvas::new(100, 40);
        let _ = c.take();
        c.clip(Rect::new(8, 0, 40, 40));
        c.text(0, 0, theme::TEXT, "abcdefghij");
        c.round(Rect::new(0, 20, 30, 10), 4, theme::ACCENT);
        c.icon(40, 0, 16, Icon::Close, theme::TEXT);
        let (ops, _) = c.take();
        assert_eq!(ops, [
            Op::Text { x: 8, y: 0, color: theme::TEXT, style: 0, text: "bcdef".into() },
            Op::Fill { x: 8, y: 20, w: 22, h: 10, color: theme::ACCENT, alpha: 255 },
        ]);
        c.unclip();
        c.text(0, 0, theme::TEXT, "  a b  ");
        c.pixels(Rect::new(90, 30, 20, 20), &[1; 400]);
        assert_eq!(c.take(), (
            vec![Op::Text { x: 16, y: 0, color: theme::TEXT, style: 0, text: "a b".into() }],
            Some(Rect::new(90, 30, 10, 10)),
        ));
        assert_eq!(fit("ab中文", 3), ("ab", 2));
    }
}
