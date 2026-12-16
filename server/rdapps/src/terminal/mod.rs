// SPDX-License-Identifier: Apache-2.0
//! A terminal driven by the host's descriptor and media loops.
mod keys;
mod palette;
mod pty;
mod render;

use alacritty_terminal::{
    event::{Event as TerminalEvent, EventListener, WindowSize},
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::{Config, Osc52, Term, TermMode},
    vte::ansi::Processor,
};
use rdui::{
    cell,
    widgets::{Dialog, DialogAction, TitleAction, TitleBar, BORDER},
    App, Button, Canvas, Context, Event, Key, Purpose, Rect,
};
use std::{
    cell::RefCell,
    collections::VecDeque,
    ffi::OsString,
    io,
    os::fd::BorrowedFd,
    path::Path,
    rc::Rc,
    time::{Duration, Instant},
};

const IO_BUDGET: usize = 64 * 1024;
const INLINE_PASTE_BYTES: usize = 4 * 1024;

#[derive(Clone, Default)]
struct Listener(Rc<RefCell<Vec<TerminalEvent>>>);
impl EventListener for Listener {
    fn send_event(&self, event: TerminalEvent) {
        self.0.borrow_mut().push(event);
    }
}

struct Size {
    rows: usize,
    cols: usize,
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

/// Closing signals the child's process group; the host reaps exited children.
pub struct Terminal {
    term: Term<Listener>,
    parser: Processor,
    listener: Listener,
    pty: Option<pty::Pty>,
    pending: VecDeque<u8>,
    paste_dialog: Option<(Dialog, String)>,
    painter: render::Painter,
    bar: TitleBar,
    title: String,
    size: (i32, i32),
    focused: bool,
    pressed: Option<Button>,
    selecting: bool,
}

impl Terminal {
    /// `env` is the complete session environment, including TERM and COLORTERM.
    pub fn new(
        argv: &[OsString],
        env: &[(OsString, OsString)],
        cwd: &Path,
        width: i32,
        height: i32,
    ) -> io::Result<Self> {
        let mut app = Self::empty(width, height);
        app.pty = Some(pty::Pty::spawn(
            argv,
            env,
            cwd,
            app.term.screen_lines() as u16,
            app.term.columns() as u16,
        )?);
        Ok(app)
    }

    fn empty(width: i32, height: i32) -> Self {
        let listener = Listener::default();
        let term = Term::new(
            Config {
                scrolling_history: 5_000,
                osc52: Osc52::Disabled,
                ..Config::default()
            },
            &grid_size(width, height),
            listener.clone(),
        );
        let mut bar = TitleBar::new("Terminal").with_icon(rdui::widgets::Icon::Terminal);
        bar.layout(width, height);
        Self {
            term,
            parser: Processor::new(),
            listener,
            pty: None,
            pending: VecDeque::new(),
            paste_dialog: None,
            painter: render::Painter::default(),
            bar,
            title: "Terminal".into(),
            size: (width, height),
            focused: true,
            pressed: None,
            selecting: false,
        }
    }

    fn feed(&mut self, bytes: &[u8], cx: &mut Context) {
        self.parser.advance(&mut self.term, bytes);
        self.notifications(cx);
    }

    fn notifications(&mut self, cx: &mut Context) {
        let events = std::mem::take(&mut *self.listener.0.borrow_mut());
        for event in events {
            match event {
                TerminalEvent::Title(title) => self.set_title(title, cx),
                TerminalEvent::ResetTitle => self.set_title("Terminal".into(), cx),
                TerminalEvent::PtyWrite(text) => self.pending.extend(text.bytes()),
                TerminalEvent::ColorRequest(index, reply) => {
                    let color = self.term.colors()[index]
                        .unwrap_or_else(|| palette::expand(palette::indexed(index)));
                    self.pending.extend(reply(color).bytes());
                }
                TerminalEvent::TextAreaSizeRequest(reply) => {
                    let (cw, ch) = cell();
                    self.pending.extend(
                        reply(WindowSize {
                            num_lines: self.term.screen_lines() as u16,
                            num_cols: self.term.columns() as u16,
                            cell_width: cw as u16,
                            cell_height: ch as u16,
                        })
                        .bytes(),
                    );
                }
                _ => {}
            }
        }
        if let Some(deadline) = self.parser.sync_timeout().sync_timeout() {
            wake(cx, deadline.saturating_duration_since(Instant::now()));
        }
    }

    fn set_title(&mut self, title: String, cx: &mut Context) {
        self.bar.set_title(&title);
        self.title = title.clone();
        cx.title = Some(title);
    }

    fn read(&mut self, cx: &mut Context) {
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
                    cx.close = true;
                    break;
                }
            }
        }
        if let Some(pty) = &mut self.pty {
            if pty.eof {
                match pty.exited() {
                    Ok(true) | Err(_) => cx.close = true,
                    Ok(false) => wake(cx, Duration::from_millis(10)),
                }
            }
        }
    }

    fn flush(&mut self, cx: &mut Context) {
        let Some(pty) = &mut self.pty else {
            return;
        };
        let mut remaining = IO_BUDGET;
        while remaining > 0 && !self.pending.is_empty() {
            let (bytes, _) = self.pending.as_slices();
            match pty.write(&bytes[..bytes.len().min(remaining)]) {
                Ok(0) => {
                    cx.close = true;
                    break;
                }
                Ok(n) => {
                    self.pending.drain(..n);
                    remaining -= n;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    cx.close = true;
                    break;
                }
            }
        }
        if !self.pending.is_empty() {
            wake(cx, Duration::from_millis(10));
        }
    }

    fn input(&mut self, bytes: &[u8]) {
        self.term.scroll_display(Scroll::Bottom);
        self.term.selection = None;
        self.pending.extend(bytes);
    }

    fn request_paste(&mut self, text: &str) {
        if !self.focused || text.is_empty() {
            return;
        }
        let multiline = text.contains(['\r', '\n', '\u{85}', '\u{2028}', '\u{2029}']);
        if !multiline && text.len() <= INLINE_PASTE_BYTES {
            return self.paste(text);
        }
        let heading = if text.len() > INLINE_PASTE_BYTES {
            format!("Paste {} bytes?", text.len())
        } else {
            "Paste multiple lines?".into()
        };
        let message = if multiline {
            "Line breaks may run commands."
        } else {
            "Send all this text at once?"
        };
        let mut dialog = Dialog::new(&heading, message, None, &["Cancel", "Paste"]);
        dialog.layout_preview(self.content(), text);
        self.selecting = false;
        self.paste_dialog = Some((dialog, text.to_owned()));
    }

    fn content(&self) -> Rect {
        let (x, y) = render::origin();
        Rect::new(x, y, self.size.0 - x - BORDER, self.size.1 - y - BORDER)
    }

    fn finish_paste(&mut self, confirmed: bool) {
        if let Some((_, text)) = self.paste_dialog.take() {
            self.painter.clear();
            if confirmed {
                self.paste(&text);
            }
        }
    }

    fn paste(&mut self, text: &str) {
        if self.term.mode().contains(TermMode::BRACKETED_PASTE) {
            self.input(b"\x1b[200~");
            // A pasted escape must not terminate the application's bracket early.
            self.pending.extend(text.bytes().filter(|b| *b != 27));
            self.pending.extend(b"\x1b[201~");
        } else {
            self.input(text.replace("\r\n", "\n").replace('\n', "\r").as_bytes());
        }
    }

    fn resize(&mut self, width: i32, height: i32) -> io::Result<()> {
        if self.size == (width, height) {
            return Ok(());
        }
        let size = grid_size(width, height);
        if let Some(pty) = &self.pty {
            pty.resize(size.rows as u16, size.cols as u16)?;
        }
        self.term.resize(size);
        self.size = (width, height);
        self.painter.clear();
        self.bar.layout(width, height);
        let content = self.content();
        if let Some((dialog, text)) = &mut self.paste_dialog {
            dialog.layout_preview(content, text);
        }
        Ok(())
    }

    fn position(&self, x: i32, y: i32) -> (Point, Side) {
        let (cw, ch) = cell();
        // The margin belongs to the nearest cell.
        let (x, y) = ((x - render::origin().0).max(0), (y - render::origin().1).max(0));
        let col = (x / cw).clamp(0, self.term.columns() as i32 - 1) as usize;
        let row = (y / ch).clamp(0, self.term.screen_lines() as i32 - 1);
        (
            Point::new(
                Line(row - self.term.grid().display_offset() as i32),
                Column(col),
            ),
            if x.rem_euclid(cw) < cw / 2 {
                Side::Left
            } else {
                Side::Right
            },
        )
    }

    fn mouse(&mut self, x: i32, y: i32, code: u8, release: bool) {
        let (point, _) = self.position(x, y);
        let col = point.column.0 + 1;
        let row = point.line.0.max(0) as usize + 1;
        if self.term.mode().contains(TermMode::SGR_MOUSE) {
            self.pending.extend(
                format!(
                    "\x1b[<{code};{col};{row}{}",
                    if release { 'm' } else { 'M' }
                )
                .bytes(),
            );
        } else if row <= 223 && col <= 223 {
            self.pending.extend([
                27,
                b'[',
                b'M',
                32 + if release { 3 } else { code },
                32 + col as u8,
                32 + row as u8,
            ]);
        }
    }
}

impl App for Terminal {
    fn title(&self) -> String {
        self.title.clone()
    }

    fn event(&mut self, event: &Event, cx: &mut Context) {
        if let Some(action) = self.bar.event(event) {
            match action {
                TitleAction::Close => cx.close = true,
                TitleAction::Minimize => cx.minimize = true,
                TitleAction::Maximize => cx.maximize = true,
                TitleAction::Move => cx.start_move = true,
            }
            return;
        }
        match event {
            Event::Close => cx.close = true,
            Event::Readable => self.read(cx),
            Event::Wake => {
                if self
                    .parser
                    .sync_timeout()
                    .sync_timeout()
                    .is_some_and(|t| Instant::now() >= t)
                {
                    self.parser.stop_sync(&mut self.term);
                }
                self.read(cx);
            }
            Event::Resize { width, height } => {
                cx.close |= self.resize(*width, *height).is_err();
            }
            Event::Focus(focused) => {
                self.focused = *focused;
                self.bar.set_active(*focused);
                if !focused {
                    self.finish_paste(false);
                }
                if self.term.mode().contains(TermMode::FOCUS_IN_OUT) {
                    self.pending
                        .extend(if *focused { b"\x1b[I" } else { b"\x1b[O" });
                }
            }
            Event::CancelPaste => self.finish_paste(false),
            _ if self.paste_dialog.is_some() => {
                let (dialog, _) = self.paste_dialog.as_mut().unwrap();
                if let Some(action) = dialog.event(event, cx) {
                    self.finish_paste(matches!(action, DialogAction::Answer(1, _)));
                }
            }
            Event::Input(text) => self.input(text.as_bytes()),
            Event::Paste(text) => self.request_paste(text),
            Event::Key { key, mods, text } => {
                if mods.ctrl && mods.shift && matches!(key, Key::Char('c' | 'C')) {
                    cx.copy = self.term.selection_to_string();
                } else if mods.ctrl && mods.shift && matches!(key, Key::Char('v' | 'V')) {
                    cx.paste = true;
                } else if mods.ctrl && mods.shift && matches!(key, Key::Char('n' | 'N')) {
                    // Another terminal in the shell's folder, in the same host process.
                    let cwd = self.pty.as_ref().and_then(pty::Pty::cwd).unwrap_or_default();
                    cx.open.push(("terminal".into(), cwd.to_string_lossy().into_owned()));
                } else if mods.shift
                    && !mods.ctrl
                    && !mods.alt
                    && matches!(key, Key::PageUp | Key::PageDown)
                {
                    self.term.scroll_display(if *key == Key::PageUp {
                        Scroll::PageUp
                    } else {
                        Scroll::PageDown
                    });
                } else {
                    let bytes = keys::encode(
                        *key,
                        *mods,
                        text.as_deref(),
                        self.term.mode().contains(TermMode::APP_CURSOR),
                    );
                    self.input(&bytes);
                }
            }
            Event::Down {
                x,
                y,
                button,
                clicks,
            } if *y >= render::origin().1 => {
                if self.term.mode().intersects(TermMode::MOUSE_MODE) {
                    self.pressed = Some(*button);
                    self.mouse(*x, *y, button_code(*button), false);
                } else if *button == Button::Right {
                    // A single left click can leave a zero-width selection.
                    cx.copy = self.term.selection_to_string();
                    cx.paste = cx.copy.is_none();
                    self.term.selection = None;
                    self.selecting = false;
                } else if *button == Button::Left {
                    let (point, side) = self.position(*x, *y);
                    self.term.selection = Some(Selection::new(
                        if *clicks >= 2 {
                            SelectionType::Semantic
                        } else {
                            SelectionType::Simple
                        },
                        point,
                        side,
                    ));
                    self.selecting = true;
                }
            }
            Event::Move { x, y } => {
                if self.selecting {
                    let (point, side) = self.position(*x, *y);
                    if let Some(selection) = &mut self.term.selection {
                        selection.update(point, side);
                    }
                } else if self.term.mode().contains(TermMode::MOUSE_MOTION)
                    || (self.pressed.is_some() && self.term.mode().contains(TermMode::MOUSE_DRAG))
                {
                    self.mouse(*x, *y, 32 + self.pressed.map_or(3, button_code), false);
                }
            }
            Event::Up { x, y, button } => {
                if self.pressed == Some(*button)
                    && self.term.mode().intersects(TermMode::MOUSE_MODE)
                {
                    self.mouse(*x, *y, button_code(*button), true);
                }
                self.pressed = None;
                self.selecting = false;
            }
            Event::Wheel { x, y, lines } => {
                if self.term.mode().intersects(TermMode::MOUSE_MODE) {
                    for _ in 0..lines.unsigned_abs() {
                        self.mouse(*x, *y, if *lines < 0 { 64 } else { 65 }, false);
                    }
                } else if self.term.mode().contains(TermMode::ALT_SCREEN) {
                    let bytes = keys::encode(
                        if *lines < 0 { Key::Up } else { Key::Down },
                        Default::default(),
                        None,
                        self.term.mode().contains(TermMode::APP_CURSOR),
                    );
                    for _ in 0..lines.unsigned_abs().saturating_mul(3) {
                        self.input(&bytes);
                    }
                } else {
                    self.term
                        .scroll_display(Scroll::Delta(lines.saturating_neg()));
                }
            }
            _ => {}
        }
        self.notifications(cx);
        self.flush(cx);
    }

    fn paint(&mut self, canvas: &mut Canvas) {
        self.bar.paint(canvas);
        // Keep draining the PTY, but never scroll dialog pixels into the grid.
        if self.paste_dialog.is_none() || self.painter.is_empty() {
            self.painter.paint(&self.term, self.focused, canvas);
        }
        if let Some((dialog, _)) = &mut self.paste_dialog {
            dialog.paint(canvas);
        }
    }

    fn ime(&self) -> Option<(Rect, Purpose)> {
        if !self.focused || self.paste_dialog.is_some() || self.term.grid().display_offset() != 0 {
            return None;
        }
        let p = self.term.renderable_content().cursor.point;
        let (cw, ch) = cell();
        Some((
            Rect::new(
                render::origin().0 + p.column.0 as i32 * cw,
                render::origin().1 + p.line.0 * ch,
                cw,
                ch,
            ),
            Purpose::Terminal,
        ))
    }

    fn fd(&self) -> Option<BorrowedFd<'_>> {
        self.pty.as_ref().filter(|p| !p.eof).map(pty::Pty::fd)
    }
}

fn grid_size(width: i32, height: i32) -> Size {
    let (cw, ch) = cell();
    Size {
        // Inside the window's frame.
        rows: ((height - render::origin().1 - BORDER) / ch).clamp(1, u16::MAX as i32) as usize,
        cols: ((width - render::origin().0 - BORDER) / cw).clamp(2, u16::MAX as i32) as usize,
    }
}
fn button_code(button: Button) -> u8 {
    match button {
        Button::Left => 0,
        Button::Middle => 1,
        Button::Right => 2,
    }
}
fn wake(cx: &mut Context, after: Duration) {
    cx.wake_after = Some(cx.wake_after.map_or(after, |old| old.min(after)));
}

#[cfg(test)]
mod tests;
