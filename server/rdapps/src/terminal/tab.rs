// SPDX-License-Identifier: Apache-2.0
//! One shell, or one program, with its grid, its history and its input.
use super::{keys, palette, pty::Pty, render};
use alacritty_terminal::{
    event::{Event as TerminalEvent, EventListener, WindowSize},
    grid::{Dimensions, Scroll},
    index::{Column, Direction, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::{search::{Match, RegexIter, RegexSearch}, Config, Osc52, Term, TermMode},
    vte::ansi::{ClearMode, Handler, Processor},
};
use rdui::{cell, Button, Context, Key, Mods};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

pub(super) const IO_BUDGET: usize = 64 * 1024;

#[derive(Clone, Default)]
pub(super) struct Listener(Rc<RefCell<Vec<TerminalEvent>>>);

impl EventListener for Listener {
    fn send_event(&self, event: TerminalEvent) {
        self.0.borrow_mut().push(event);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Size {
    pub rows: usize,
    pub cols: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

/// What a tab did while another was shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum News {
    #[default]
    None,
    Output,
    Bell,
}

/// Closing one signals the child's process group; the host reaps exited
/// children.
pub(super) struct Tab {
    pub term: Term<Listener>,
    parser: Processor,
    listener: Listener,
    pub pty: Option<Pty>,
    pub pending: VecDeque<u8>,
    pub title: String,
    pub news: News,
    /// The program has ended, and all it wrote was read.
    pub ended: bool,
    /// It runs one program instead of the login shell.
    program: bool,
    /// The button a program that reads the mouse holds.
    pressed: Option<Button>,
    /// Lines the wheel turned that don't make a notch yet.
    notch: i32,
    selecting: bool,
}

impl Tab {
    pub fn new(argv: &[OsString], env: &[(OsString, OsString)], cwd: &Path, size: Size) -> io::Result<Self> {
        let mut tab = Self::empty(size);
        let shell = env.iter().find(|(k, _)| k == "SHELL").map(|(_, v)| v);
        tab.program = argv.first() != shell;
        tab.pty = Some(Pty::spawn(argv, env, cwd, size.rows as u16, size.cols as u16)?);
        Ok(tab)
    }

    pub fn empty(size: Size) -> Self {
        let listener = Listener::default();
        let config = Config { scrolling_history: 5_000, osc52: Osc52::Disabled, ..Config::default() };
        Self {
            term: Term::new(config, &size, listener.clone()),
            parser: Processor::new(),
            listener,
            pty: None,
            pending: VecDeque::new(),
            title: "Terminal".into(),
            news: News::None,
            ended: false,
            program: false,
            pressed: None,
            notch: 0,
            selecting: false,
        }
    }

    pub fn feed(&mut self, bytes: &[u8], cx: &mut Context) {
        self.parser.advance(&mut self.term, bytes);
        self.news = self.news.max(News::Output);
        self.notifications(cx);
    }

    /// Answers and applies what the program asked of the terminal.
    pub fn notifications(&mut self, cx: &mut Context) {
        let events = std::mem::take(&mut *self.listener.0.borrow_mut());
        for event in events {
            match event {
                TerminalEvent::Title(title) => self.title = title,
                TerminalEvent::ResetTitle => self.title = "Terminal".into(),
                TerminalEvent::Bell => self.news = News::Bell,
                TerminalEvent::PtyWrite(text) => self.pending.extend(text.bytes()),
                TerminalEvent::ColorRequest(index, reply) => {
                    let color = palette::expand(palette::indexed(index, self.term.colors()));
                    let color = self.term.colors()[index].unwrap_or(color);
                    self.pending.extend(reply(color).bytes());
                }
                TerminalEvent::TextAreaSizeRequest(reply) => {
                    let (cw, ch) = cell();
                    let size = WindowSize {
                        num_lines: self.term.screen_lines() as u16,
                        num_cols: self.term.columns() as u16,
                        cell_width: cw as u16,
                        cell_height: ch as u16,
                    };
                    self.pending.extend(reply(size).bytes());
                }
                _ => {}
            }
        }
        if let Some(deadline) = self.parser.sync_timeout().sync_timeout() {
            wake(cx, deadline.saturating_duration_since(Instant::now()));
        }
    }

    /// Shows a synchronized update whose end never came.
    pub fn stop_waiting(&mut self) {
        if self.parser.sync_timeout().sync_timeout().is_some_and(|t| Instant::now() >= t) {
            self.parser.stop_sync(&mut self.term);
        }
    }

    pub fn read(&mut self, cx: &mut Context) {
        let mut buf = [0; 8192];
        let mut remaining = IO_BUDGET;
        while remaining > 0 {
            let Some(pty) = &mut self.pty else {
                break;
            };
            match pty.read(&mut buf[..remaining.min(8192)]) {
                Ok(0) => break,
                Ok(n) => {
                    remaining -= n;
                    self.feed(&buf[..n], cx);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    self.ended = true;
                    break;
                }
            }
        }
        if let Some(pty) = self.pty.as_mut().filter(|p| p.eof) {
            match pty.exited() {
                Ok(true) | Err(_) => self.ended = true,
                Ok(false) => wake(cx, Duration::from_millis(10)),
            }
        }
    }

    pub fn flush(&mut self, cx: &mut Context) {
        let Some(pty) = &mut self.pty else {
            return;
        };
        let mut remaining = IO_BUDGET;
        while remaining > 0 && !self.pending.is_empty() {
            let (bytes, _) = self.pending.as_slices();
            match pty.write(&bytes[..bytes.len().min(remaining)]) {
                Ok(0) => {
                    self.ended = true;
                    break;
                }
                Ok(n) => {
                    self.pending.drain(..n);
                    remaining -= n;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    self.ended = true;
                    break;
                }
            }
        }
        if !self.pending.is_empty() {
            wake(cx, Duration::from_millis(10));
        }
    }

    /// The program that would end with this tab, if one runs in the shell.
    pub fn running(&self) -> Option<String> {
        let pty = self.pty.as_ref().filter(|_| !self.ended)?;
        let group = pty.foreground()?;
        if group == pty.pid() && !self.program {
            return None;
        }
        let name = std::fs::read_to_string(format!("/proc/{group}/comm")).ok()?;
        Some(name.trim_end().to_owned())
    }

    pub fn cwd(&self) -> Option<std::path::PathBuf> {
        self.pty.as_ref().and_then(Pty::cwd)
    }

    /// Lines in history are packed. Those that were read since take less room
    /// again, and so does the screen of a tab that isn't shown.
    pub fn pack(&mut self, hidden: bool) {
        self.term.grid_mut().pack(hidden);
    }

    pub fn input(&mut self, bytes: &[u8]) {
        self.scroll(Scroll::Bottom);
        self.term.selection = None;
        self.pending.extend(bytes);
    }

    pub fn key(&mut self, key: Key, mods: Mods, text: Option<&str>) {
        let bytes = keys::encode(key, mods, text, self.term.mode().contains(TermMode::APP_CURSOR));
        self.input(&bytes);
    }

    pub fn paste(&mut self, text: &str) {
        if self.term.mode().contains(TermMode::BRACKETED_PASTE) {
            self.input(b"\x1b[200~");
            // A pasted escape must not terminate the application's bracket early.
            self.pending.extend(text.bytes().filter(|b| *b != 27));
            self.pending.extend(b"\x1b[201~");
        } else {
            self.input(text.replace("\r\n", "\n").replace('\n', "\r").as_bytes());
        }
    }

    pub fn focus(&mut self, focused: bool) {
        if self.term.mode().contains(TermMode::FOCUS_IN_OUT) {
            self.pending.extend(if focused { b"\x1b[I" } else { b"\x1b[O" });
        }
        if !focused {
            self.selecting = false;
        }
    }

    pub fn resize(&mut self, size: Size) -> io::Result<()> {
        if (self.term.screen_lines(), self.term.columns()) != (size.rows, size.cols) {
            if let Some(pty) = &self.pty {
                pty.resize(size.rows as u16, size.cols as u16)?;
            }
            self.term.resize(size);
        }
        Ok(())
    }

    /// Forgets the lines above the screen.
    pub fn clear_history(&mut self) {
        self.term.clear_screen(ClearMode::Saved);
    }

    /// The cell at a pixel of the window. The margin belongs to the nearest.
    pub fn position(&self, x: i32, y: i32) -> (Point, Side) {
        let ((cw, ch), (ox, oy)) = (cell(), render::origin());
        let (x, y) = ((x - ox).max(0), (y - oy).max(0));
        let col = (x / cw).clamp(0, self.term.columns() as i32 - 1) as usize;
        let row = (y / ch).clamp(0, self.term.screen_lines() as i32 - 1);
        let side = if x.rem_euclid(cw) < cw / 2 { Side::Left } else { Side::Right };
        (Point::new(Line(row - self.term.grid().display_offset() as i32), Column(col)), side)
    }

    /// Whether the program reads the mouse. Shift takes it back.
    pub fn reports_mouse(&self, mods: Mods) -> bool {
        self.term.mode().intersects(TermMode::MOUSE_MODE) && !mods.shift
    }

    fn report(&mut self, x: i32, y: i32, code: u8, release: bool) {
        let (point, _) = self.position(x, y);
        let (col, row) = (point.column.0 + 1, point.line.0.max(0) as usize + 1);
        if self.term.mode().contains(TermMode::SGR_MOUSE) {
            let end = if release { 'm' } else { 'M' };
            self.pending.extend(format!("\x1b[<{code};{col};{row}{end}").bytes());
        } else if row <= 223 && col <= 223 {
            let code = if release { 3 } else { code };
            self.pending.extend([27, b'[', b'M', 32 + code, 32 + col as u8, 32 + row as u8]);
        }
    }

    /// A press that the program gets.
    pub fn press(&mut self, x: i32, y: i32, button: Button, mods: Mods) {
        self.pressed = Some(button);
        self.report(x, y, button_code(button) + 8 * u8::from(mods.alt) + 16 * u8::from(mods.ctrl), false);
    }

    /// Starts selecting: letters, words at a double click, lines at a
    /// triple, a rectangle with Alt. With Shift the selection grows to here.
    pub fn select(&mut self, x: i32, y: i32, clicks: u8, mods: Mods) {
        let (point, side) = self.position(x, y);
        self.selecting = true;
        if let Some(selection) = self.term.selection.as_mut().filter(|_| mods.shift) {
            return selection.update(point, side);
        }
        let kind = match clicks {
            1 if mods.alt => SelectionType::Block,
            1 => SelectionType::Simple,
            2 => SelectionType::Semantic,
            _ => SelectionType::Lines,
        };
        self.term.selection = Some(Selection::new(kind, point, side));
    }

    pub fn select_all(&mut self) {
        let start = Point::new(self.term.topmost_line(), Column(0));
        let mut selection = Selection::new(SelectionType::Simple, start, Side::Left);
        selection.update(Point::new(self.term.bottommost_line(), self.term.last_column()), Side::Right);
        self.term.selection = Some(selection);
    }

    /// The pointer moved. Returns how far outside the grid it drags the
    /// selection, in rows: the view follows.
    pub fn pointer(&mut self, x: i32, y: i32) -> i32 {
        if self.selecting {
            let (point, side) = self.position(x, y);
            if let Some(selection) = &mut self.term.selection {
                selection.update(point, side);
            }
            let ((_, ch), (_, oy)) = (cell(), render::origin());
            let below = y - (oy + self.term.screen_lines() as i32 * ch);
            return if y < oy { (y - oy) / ch - 1 } else if below >= 0 { below / ch + 1 } else { 0 };
        }
        let mode = self.term.mode();
        if mode.contains(TermMode::MOUSE_MOTION) || (self.pressed.is_some() && mode.contains(TermMode::MOUSE_DRAG)) {
            self.report(x, y, 32 + self.pressed.map_or(3, button_code), false);
        }
        0
    }

    pub fn release(&mut self, x: i32, y: i32, button: Button) {
        if self.pressed == Some(button) && self.term.mode().intersects(TermMode::MOUSE_MODE) {
            self.report(x, y, button_code(button), true);
        }
        self.pressed = None;
        self.selecting = false;
    }

    pub fn wheel(&mut self, x: i32, y: i32, lines: i32, mods: Mods) {
        if self.reports_mouse(mods) {
            // Programs count notches, of three lines.
            self.notch += lines;
            while self.notch.abs() >= 3 {
                let down = self.notch > 0;
                self.report(x, y, if down { 65 } else { 64 }, false);
                self.notch += if down { -3 } else { 3 };
            }
        } else if self.term.mode().contains(TermMode::ALT_SCREEN) {
            for _ in 0..lines.unsigned_abs() {
                self.key(if lines < 0 { Key::Up } else { Key::Down }, Mods::default(), None);
            }
        } else {
            self.scroll(Scroll::Delta(lines.saturating_neg()));
        }
    }

    pub fn scroll(&mut self, scroll: Scroll) {
        let before = self.term.grid().display_offset();
        self.term.scroll_display(scroll);
        if self.term.grid().display_offset() != before {
            self.pack(false);
        }
    }

    /// The matches in view.
    pub fn matches(&self, regex: &mut RegexSearch) -> Vec<Match> {
        let top = Line(-(self.term.grid().display_offset() as i32));
        let start = self.term.line_search_left(Point::new(top, Column(0)));
        // A line that wraps from far above isn't searched from its start.
        let start = start.max(Point::new(top - 20usize, Column(0))).max(Point::new(self.term.topmost_line(), Column(0)));
        let end = Point::new(top + (self.term.screen_lines() - 1), self.term.last_column());
        RegexIter::new(start, end, Direction::Right, &self.term, regex).collect()
    }

    /// Selects the next match from the selected one, or from the last line
    /// in view, and scrolls it below the `covered` rows at the top.
    pub fn find(&mut self, regex: &mut RegexSearch, older: bool, here: bool, covered: usize) -> bool {
        let found = self.select_match(regex, older, here, covered);
        self.pack(false);
        found
    }

    fn select_match(&mut self, regex: &mut RegexSearch, older: bool, here: bool, covered: usize) -> bool {
        let selected = self.term.selection.as_ref().and_then(|s| s.to_range(&self.term)).map(|r| (r.start, r.end));
        let bottom = Line(self.term.screen_lines() as i32 - 1 - self.term.grid().display_offset() as i32);
        let corner = Point::new(bottom, self.term.last_column());
        let (direction, origin) = match (older, selected) {
            (_, None) => (Direction::Left, corner),
            (_, Some((_, end))) if here => (Direction::Left, end),
            (true, Some((start, _))) => (Direction::Left, start.sub(&self.term, alacritty_terminal::index::Boundary::None, 1)),
            (false, Some((_, end))) => (Direction::Right, end.add(&self.term, alacritty_terminal::index::Boundary::None, 1)),
        };
        let side = if direction == Direction::Left { Side::Right } else { Side::Left };
        let Some(found) = self.term.search_next(regex, origin, direction, side, None) else {
            self.term.selection = None;
            return false;
        };
        let mut selection = Selection::new(SelectionType::Simple, *found.start(), Side::Left);
        selection.update(*found.end(), Side::Right);
        self.term.selection = Some(selection);
        self.term.scroll_to_point(*found.end());
        self.term.scroll_to_point(*found.start());
        let row = found.start().line.0 + self.term.grid().display_offset() as i32;
        if row < covered as i32 {
            self.term.scroll_display(Scroll::Delta(covered as i32 - row));
        }
        true
    }

    /// The selected text, if there is any.
    pub fn selected(&mut self) -> Option<String> {
        let text = self.term.selection_to_string().filter(|t| !t.is_empty());
        self.pack(false);
        text
    }

    /// The address at a cell: a link the program marked, or one it wrote.
    pub fn link(&self, point: Point) -> Option<String> {
        if let Some(link) = self.term.grid()[point].hyperlink() {
            return Some(link.uri().to_owned());
        }
        let mut regex = RegexSearch::new(r#"(https?|ftp)://[^\s<>"'`{}|\\^]+"#).ok()?;
        let found = self.matches(&mut regex).into_iter().find(|m| m.contains(&point))?;
        let mut text = self.term.bounds_to_string(*found.start(), *found.end());
        // The end of a sentence isn't part of it, nor a bracket around it.
        while let Some(last) = text.chars().next_back() {
            let open = match last {
                ')' => '(',
                ']' => '[',
                '.' | ',' | ';' | ':' | '!' | '?' => '\0',
                _ => break,
            };
            if open != '\0' && text.matches(open).count() >= text.matches(last).count() {
                break;
            }
            text.pop();
        }
        Some(text)
    }
}

pub(super) fn wake(cx: &mut Context, after: Duration) {
    cx.wake_after = Some(cx.wake_after.map_or(after, |old| old.min(after)));
}

fn button_code(button: Button) -> u8 {
    match button {
        Button::Left => 0,
        Button::Middle => 1,
        Button::Right => 2,
    }
}
