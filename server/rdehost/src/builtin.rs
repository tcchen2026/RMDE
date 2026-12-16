// SPDX-License-Identifier: Apache-2.0
//! Built-in apps (docs/NATIVE.md): `rdui::App`s in host windows with no
//! Wayland client. The compositor stacks, focuses and moves them like other
//! windows; their canvas is the window's pixels, which go as tiles or DRAW.
use crate::window::Rect;
use rdproto::draw::Op;
use rdui::{App, Button, Canvas, Context, Event};
use std::ffi::OsString;
use std::os::fd::{AsRawFd, RawFd};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const PREFIX: &str = "builtin:";
/// The smallest window, in cells.
pub const MIN_CELLS: (i32, i32) = (40, 10);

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
    let (cw, ch) = rdui::cell();
    let bar = rdui::widgets::title_height();
    let (w, h, app): (i32, i32, Box<dyn App>) = match name {
        "terminal" => {
            // 80x24 cells under the title bar, inside the margin.
            let (w, h) = (80 * cw + 2 * rdui::widgets::PAD, 24 * ch + bar + 2 * rdui::widgets::PAD);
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
        "notepad" => (720, 450, Box::new(rdapps::notepad::Notepad::new(arg.as_deref()))),
        "files" => {
            let dir = arg.unwrap_or_else(|| session.home.to_owned());
            (720, 450, Box::new(rdapps::files::Files::new(&dir)))
        }
        _ => return Err(format!("no built-in app {name}")),
    };
    let (w, h) = (w.min(viewport.w).max(MIN_CELLS.0 * cw), h.min(viewport.h).max(MIN_CELLS.1 * ch));
    Ok(Builtin::new(app, w, h))
}

pub struct Builtin {
    app: Box<dyn App>,
    canvas: Canvas,
    /// Drawing since delivery last took it: the commands, and whether
    /// anything changed without one (those cells must go as tiles).
    pub ops: Vec<Op>,
    pub unrecorded: bool,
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
        let canvas = if alpha { Canvas::with_alpha(width, height) } else { Canvas::new(width, height) };
        let mut builtin = Self {
            app, canvas, ops: Vec::new(),
            unrecorded: true, changed: None, wake_at: None, last_click: None,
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

    /// Only at insertion or attachment, before a fresh stream takes its tiles.
    pub fn set_glass(&mut self, enabled: bool) -> Option<rdproto::scene::Glass> {
        if !self.canvas.set_glass(enabled) {
            return None;
        }
        let painted = catch_unwind(AssertUnwindSafe(|| self.app.paint(&mut self.canvas))).is_ok();
        self.canvas.take();
        self.ops.clear();
        self.unrecorded = true;
        painted.then(|| self.canvas.material())
    }

    pub fn pixels(&self) -> &[u8] {
        self.canvas.raw()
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

    pub fn fd(&self) -> Option<RawFd> {
        catch_unwind(AssertUnwindSafe(|| self.app.fd().map(|fd| fd.as_raw_fd()))).ok().flatten()
    }

    /// A press: counts clicks as rdui wants them, within 400 ms and 4 px.
    pub fn down(&mut self, x: i32, y: i32, button: Button) -> Outcome {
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
        self.event(&Event::Down { x, y, button, clicks })
    }

    /// Runs the app on `e` and paints; a panic ends the app.
    pub fn event(&mut self, e: &Event) -> Outcome {
        if let Event::Resize { width, height } = *e {
            if self.canvas.size() != (width, height) {
                self.canvas.resize(width, height);
            }
        }
        let mut cx = Context::default();
        let (app, canvas) = (&mut self.app, &mut self.canvas);
        catch_unwind(AssertUnwindSafe(|| {
            app.event(e, &mut cx);
            app.paint(canvas);
        }))
        .ok()?;
        let (ops, dirty) = self.canvas.take();
        let mut changed = dirty.map(rect);
        if dirty.is_some() {
            self.unrecorded = true;
        }
        for op in &ops {
            let r = op_rect(op);
            changed = Some(changed.map_or(r, |c| c.union(r)));
        }
        self.ops.extend(ops);
        self.changed = match (self.changed, changed) {
            (Some(a), Some(b)) => Some(a.union(b)),
            (a, b) => a.or(b),
        };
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
fn op_rect(op: &Op) -> Rect {
    match *op {
        Op::Fill { x, y, w, h, .. } => Rect::new(x.into(), y.into(), w.into(), h.into()),
        Op::Copy { x, y, w, h, dx, dy } => {
            Rect::new(i32::from(x) + i32::from(dx), i32::from(y) + i32::from(dy), w.into(), h.into())
        }
        Op::Text { x, y, ref text, .. } => {
            let s = rddraw::strike();
            Rect::new(x.into(), y.into(), (s.width(text) * s.cell_w) as i32, s.cell_h as i32)
        }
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
        let mut b = Builtin {
            app,
            canvas: Canvas::new(320, 200),
            ops: vec![],
            unrecorded: true,
            changed: None,
            wake_at: None,
            last_click: None,
        };
        b.event(&Event::Resize { width: 320, height: 200 });
        b
    }

    #[test]
    fn a_panic_ends_the_event_and_clicks_count_within_400_ms_and_4_px() {
        let mut b = builtin(Box::new(Panics));
        assert!(b.unrecorded && b.changed.is_some());
        assert_eq!(b.ops, [Op::Text { x: 0, y: 0, color: 0, alpha: 255, text: "ok".into() }]);
        let key = Event::Key { key: rdui::Key::Enter, mods: rdui::Mods::default(), text: None };
        assert!(b.event(&key).is_none());
        // Clicks: the app sees the count in its Down event.
        assert!(b.down(10, 10, Button::Left).is_some());
        assert_eq!(b.last_click.unwrap().4, 1);
        b.down(12, 13, Button::Left);
        assert_eq!(b.last_click.unwrap().4, 2);
        b.down(30, 13, Button::Left);
        assert_eq!(b.last_click.unwrap().4, 1);
        b.down(30, 13, Button::Right);
        assert_eq!(b.last_click.unwrap().4, 1);
    }

    #[test]
    fn command_rectangles_cover_what_they_change() {
        let s = rddraw::strike();
        let text = Op::Text { x: 4, y: 5, color: 0, alpha: 255, text: "a中".into() };
        assert_eq!(op_rect(&text), Rect::new(4, 5, 3 * s.cell_w as i32, s.cell_h as i32));
        let copy = Op::Copy { x: 0, y: 17, w: 100, h: 34, dx: 0, dy: -17 };
        assert_eq!(op_rect(&copy), Rect::new(0, 0, 100, 34));
    }
}
