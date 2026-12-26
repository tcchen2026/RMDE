// SPDX-License-Identifier: Apache-2.0
//! Built-in apps (docs/NATIVE.md): `rdui::App`s in host windows with no
//! Wayland client. The compositor stacks, focuses and moves them like other
//! windows. Their commands draw the window's pixels, which go as tiles, or go
//! as DRAW themselves.
use crate::window::{Rect, Window};
use rdproto::draw::Op;
use rdui::{App, Button, Canvas, Context, Event, Glass, Mods};
use std::ffi::OsString;
use std::os::fd::{AsRawFd, RawFd};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const PREFIX: &str = "builtin:";
/// The smallest window: a file list with its bars and a few rows.
pub const MIN: (i32, i32) = (380, 240);

/// What a launch needs from the session: the apps' environment, the home
/// folder and the login shell.
pub struct Session<'a> {
    pub env: &'a [(OsString, OsString)],
    pub home: &'a Path,
    pub shell: &'a Path,
}

/// Starts `builtin:<name> [path]`, sized to fit `viewport`.
pub fn start(argv: &[String], session: &Session, viewport: Rect) -> Result<Builtin, String> {
    start_with_program(argv, None, session, viewport)
}

/// A Terminal=true desktop entry runs in its own terminal in the home folder.
pub fn terminal(argv: &[String], session: &Session, viewport: Rect) -> Result<Builtin, String> {
    start_with_program(&["builtin:terminal".into()], Some(argv), session, viewport)
}

fn start_with_program(argv: &[String], program: Option<&[String]>, session: &Session, viewport: Rect) -> Result<Builtin, String> {
    let name = argv[0].strip_prefix(PREFIX).unwrap_or(&argv[0]);
    let arg = argv.get(1).map(PathBuf::from);
    let (w, h, app): (i32, i32, Box<dyn App>) = match name {
        "terminal" => {
            let (w, h) = rdapps::terminal::window_size(90, 26);
            let (w, h) = (w.min(viewport.w).max(MIN.0), h.min(viewport.h).max(MIN.1));
            let cwd = arg.unwrap_or_else(|| session.home.to_owned());
            let mut env = session.env.to_vec();
            env.retain(|(k, _)| k != "TERM" && k != "COLORTERM" && k != "SHELL");
            env.extend([
                ("TERM".into(), "xterm-256color".into()),
                ("COLORTERM".into(), "truecolor".into()),
                ("SHELL".into(), session.shell.into()),
            ]);
            let argv: Vec<OsString> = program.map(|argv| argv.iter().map(OsString::from).collect())
                .unwrap_or_else(|| vec![session.shell.as_os_str().to_owned()]);
            let terminal = rdapps::terminal::Terminal::new(&argv, &env, &cwd, w, h)
                .map_err(|e| format!("Cannot start terminal program: {e}"))?;
            (w, h, Box::new(terminal))
        }
        "notepad" => (780, 540, Box::new(rdapps::notepad::Notepad::new(arg.as_deref()))),
        "files" => {
            let dir = arg.unwrap_or_else(|| session.home.to_owned());
            (900, 560, Box::new(rdapps::files::Files::new(&dir)))
        }
        _ => return Err(format!("no built-in app {name}")),
    };
    let (w, h) = (w.min(viewport.w).max(MIN.0), h.min(viewport.h).max(MIN.1));
    Ok(Builtin::new(app, w, h))
}

pub struct Builtin {
    app: Box<dyn App>,
    canvas: Canvas,
    /// The viewer frosts what an app's frame leaves clear.
    glass: bool,
    /// Commands that the window's pixels don't show yet.
    fresh: Vec<Op>,
    /// Those that they do, since delivery last took them. Commands that begin
    /// with a canvas draw the window from nothing.
    pub ops: Vec<Op>,
    /// The window rectangle the last event changed, for damage.
    pub changed: Option<Rect>,
    pub wake_at: Option<Instant>,
    last_click: Option<(Instant, i32, i32, Button, u8)>,
}

/// What an app asked for while handling an event; `None` if it panicked.
pub type Outcome = Option<Context>;

impl Builtin {
    pub fn new(app: Box<dyn App>, width: i32, height: i32) -> Self {
        let alpha = catch_unwind(AssertUnwindSafe(|| app.alpha())).unwrap_or(false);
        let mut builtin = Self {
            app, canvas: Canvas::recorder(width, height, alpha), glass: false, fresh: Vec::new(),
            ops: Vec::new(), changed: None, wake_at: None, last_click: None,
        };
        builtin.event(&Event::Resize { width, height });
        builtin
    }

    pub fn size(&self) -> (i32, i32) {
        self.canvas.size()
    }

    pub fn alpha(&self) -> bool {
        self.canvas.alpha()
    }

    /// The glass behind the window's clear pixels.
    pub fn glass(&self) -> Glass {
        self.canvas.glass()
    }

    /// The glass the app wants, whether or not the viewer draws it: the
    /// look of its menus.
    pub fn look(&self) -> Glass {
        catch_unwind(AssertUnwindSafe(|| self.app.glass())).unwrap_or_default()
    }

    /// With glass, the parts that hide what is below.
    pub fn solid(&self) -> Vec<Rect> {
        if self.glass() == Glass::None {
            return Vec::new();
        }
        let parts = catch_unwind(AssertUnwindSafe(|| self.app.opaque())).unwrap_or_default();
        parts.into_iter().map(rect).collect()
    }

    /// Glass for a viewer that draws it. Needs `repaint`.
    pub fn set_glass(&mut self, enabled: bool) {
        self.glass = enabled;
    }

    /// Draws everything again, so its commands show the whole window to a
    /// viewer that has nothing of it yet.
    pub fn repaint(&mut self) -> Outcome {
        let (width, height) = self.size();
        self.event(&Event::Resize { width, height })
    }

    /// Draws what the app did since the last time in the pixels of a window
    /// of its size.
    pub fn draw(&mut self, window: &mut Window) {
        let (size, alpha) = (self.size(), self.alpha());
        let parts: Vec<_> = self.fresh.iter().map(op_rect).collect();
        let mut pixels = window.change(&parts);
        self.ops.extend(self.fresh.drain(..).filter(|op| rdui::draw(&mut pixels, size, alpha, op)));
    }

    pub fn title(&self) -> String {
        catch_unwind(AssertUnwindSafe(|| self.app.title())).unwrap_or_default()
    }

    /// The app's text field, for ime-v1.
    pub fn ime(&self) -> Option<(Rect, crate::text_input::Purpose)> {
        use crate::text_input::Purpose;
        let (r, purpose) = catch_unwind(AssertUnwindSafe(|| self.app.ime())).ok().flatten()?;
        let purpose = match purpose {
            rdui::Purpose::Text => Purpose::Text,
            rdui::Purpose::Password => Purpose::Password,
            rdui::Purpose::Terminal => Purpose::Terminal,
        };
        Some((rect(r), purpose))
    }

    pub fn fds(&self) -> Vec<RawFd> {
        catch_unwind(AssertUnwindSafe(|| self.app.fds().iter().map(|fd| fd.as_raw_fd()).collect())).unwrap_or_default()
    }

    /// A press: counts clicks as rdui wants them, within 400 ms and 4 px.
    pub fn down(&mut self, x: i32, y: i32, button: Button, mods: Mods) -> Outcome {
        let now = Instant::now();
        let clicks = match self.last_click {
            Some((at, px, py, b, n))
                if b == button
                    && now.duration_since(at) <= Duration::from_millis(400)
                    && (px - x).abs() <= 4
                    && (py - y).abs() <= 4 =>
            {
                n.saturating_add(1)
            }
            _ => 1,
        };
        self.last_click = Some((now, x, y, button, clicks));
        self.event(&Event::Down { x, y, button, clicks, mods })
    }

    /// Runs the app on `e` and paints; a panic ends the app.
    pub fn event(&mut self, e: &Event) -> Outcome {
        if let Event::Resize { width, height } = *e {
            // The app paints it all, so nothing before this matters.
            let glass = if self.glass { self.look() } else { Glass::None };
            self.canvas.restart(width, height, glass);
            self.fresh.clear();
            self.ops.clear();
        }
        let mut cx = Context::default();
        let (app, canvas) = (&mut self.app, &mut self.canvas);
        catch_unwind(AssertUnwindSafe(|| {
            app.event(e, &mut cx);
            app.paint(canvas);
        }))
        .ok()?;
        let ops = self.canvas.take();
        self.changed = ops.iter().map(op_rect).chain(self.changed).reduce(Rect::union);
        self.fresh.extend(ops);
        if let Some(after) = cx.wake_after.take() {
            self.wake_at = Some(Instant::now() + after);
        }
        Some(cx)
    }
}

fn rect(r: rdui::Rect) -> Rect {
    Rect::new(r.x, r.y, r.w, r.h)
}

/// The pixels a command may change.
pub fn op_rect(op: &Op) -> Rect {
    match *op {
        Op::Fill { x, y, w, h, .. } => Rect::new(x.into(), y.into(), w.into(), h.into()),
        Op::Copy { x, y, w, h, dx, dy } => {
            Rect::new(i32::from(x) + i32::from(dx), i32::from(y) + i32::from(dy), w.into(), h.into())
        }
        Op::Text { x, y, ref text, .. } => {
            let s = rddraw::strike();
            Rect::new(x.into(), y.into(), (s.width(text) * s.cell_w) as i32, s.cell_h as i32)
        }
        Op::Round { x, y, w, h, .. } => Rect::new(x.into(), y.into(), w.into(), h.into()),
        Op::Icon { x, y, size, .. } => Rect::new(x.into(), y.into(), size.into(), size.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Panics;
    impl App for Panics {
        fn title(&self) -> String {
            "panics".into()
        }
        fn event(&mut self, e: &Event, _: &mut Context) {
            if let Event::Key { .. } = e {
                panic!("test app panic");
            }
        }
        fn paint(&mut self, c: &mut Canvas) {
            c.text(0, 0, 0, "ok");
        }
    }

    fn builtin(app: Box<dyn App>) -> Builtin {
        Builtin::new(app, 320, 200)
    }

    #[test]
    fn a_panic_ends_the_event_and_clicks_count_within_400_ms_and_4_px() {
        let mut b = builtin(Box::new(Panics));
        // From nothing: the canvas's own fill, then what the app drew.
        assert!(b.changed == Some(Rect::new(0, 0, 320, 200)));
        assert!(matches!(b.fresh[..], [Op::Fill { x: 0, y: 0, w: 320, h: 200, .. }, Op::Text { .. }]), "{:?}", b.fresh);
        b.repaint();
        assert_eq!(b.fresh.len(), 2);
        let mut window = Window::new(1, 320, 200, false);
        b.draw(&mut window);
        assert_eq!((b.fresh.len(), b.ops.len()), (0, 2));
        assert!(window.raster().raw(319, 199, 1) == Some(&[0xFF, 0xFF]));
        let key = Event::Key { key: rdui::Key::Enter, mods: rdui::Mods::default(), text: None };
        assert!(b.event(&key).is_none());
        // Clicks: the app sees the count in its Down event.
        assert!(b.down(10, 10, Button::Left, Mods::default()).is_some());
        assert_eq!(b.last_click.unwrap().4, 1);
        b.down(12, 13, Button::Left, Mods::default());
        assert_eq!(b.last_click.unwrap().4, 2);
        b.down(30, 13, Button::Left, Mods::default());
        assert_eq!(b.last_click.unwrap().4, 1);
        b.down(30, 13, Button::Right, Mods::default());
        assert_eq!(b.last_click.unwrap().4, 1);
    }

    #[test]
    fn command_rectangles_cover_what_they_change() {
        let s = rddraw::strike();
        let text = Op::Text { x: 4, y: 5, color: 0, style: 0, text: "a中".into() };
        assert_eq!(op_rect(&text), Rect::new(4, 5, 3 * s.cell_w as i32, s.cell_h as i32));
        let copy = Op::Copy { x: 0, y: 17, w: 100, h: 34, dx: 0, dy: -17 };
        assert_eq!(op_rect(&copy), Rect::new(0, 0, 100, 34));
    }
}
