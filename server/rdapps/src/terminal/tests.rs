// SPDX-License-Identifier: Apache-2.0
use super::*;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
use rdproto::draw::{size, Op};
use rdproto::tile::PixelFormat;
use rdui::Mods;

/// The grid's origin in the window, under the title bar and margin.
fn ox() -> i32 {
    render::origin().0
}
fn oy() -> i32 {
    render::origin().1
}
use std::{
    fs,
    os::fd::AsRawFd,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

fn empty(cols: i32, rows: i32) -> (Terminal, Canvas) {
    let (cw, ch) = cell();
    let (w, h) = (ox() + cols * cw + BORDER, rows * ch + oy() + BORDER);
    (Terminal::empty(w, h), Canvas::new(w, h))
}
fn feed(app: &mut Terminal, bytes: &[u8]) {
    app.feed(bytes, &mut Context::default());
}
fn text(app: &Terminal) -> String {
    (0..app.term.screen_lines())
        .map(|y| {
            (0..app.term.columns())
                .filter_map(|x| {
                    let c = &app.term.grid()[Line(y as i32)][Column(x)];
                    (!c.flags.contains(Flags::WIDE_CHAR_SPACER)).then_some(c.c)
                })
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}
fn event(app: &mut Terminal, event: Event) -> Context {
    let mut cx = Context::default();
    app.event(&event, &mut cx);
    cx
}
fn pending(app: &mut Terminal) -> Vec<u8> {
    app.pending.drain(..).collect()
}
fn fresh_matches(app: &Terminal, canvas: &Canvas) {
    let mut fresh = Canvas::new(canvas.size().0, canvas.size().1);
    let mut bar = TitleBar::new(&app.title).with_icon(rdui::widgets::Icon::Terminal);
    bar.set_active(app.focused);
    bar.layout(canvas.size().0, canvas.size().1);
    bar.paint(&mut fresh);
    render::Painter::default().paint(&app.term, app.focused, &mut fresh);
    assert_eq!(
        canvas.raw(),
        fresh.raw(),
        "incremental drawing differs from full repaint"
    );
}

#[test]
fn partial_cells_and_default_background_follow_glass_but_ansi_black_stays_solid() {
    let (w, h) = (ox() + 30 * cell().0 + BORDER + 3, oy() + 9 * cell().1 + BORDER + 5);
    let mut term = Terminal::empty(w, h);
    let mut canvas = Canvas::new(w, h);
    feed(&mut term, b"\x1b[48;2;0;0;0m \x1b[0m");
    let pixel = |canvas: &Canvas, x: i32, y: i32| {
        let start = ((y * w + x) * 2) as usize;
        u16::from_le_bytes(canvas.raw()[start..start + 2].try_into().unwrap())
    };
    for enabled in [false, true, false] {
        canvas.set_glass(enabled);
        term.paint(&mut canvas);
        let bg = if enabled { rdproto::scene::DARK_FILL } else { palette::BACKGROUND };
        assert_eq!(pixel(&canvas, ox(), oy()), 0);
        assert_eq!(pixel(&canvas, ox() + 3 * cell().0, oy()), bg);
        assert_eq!(pixel(&canvas, w - 2, oy() + cell().1), bg);
        assert_eq!(pixel(&canvas, ox(), h - 2), bg);
        assert_eq!(pixel(&canvas, w - 2, h - 2), bg);
        assert_eq!(canvas.material() == rdproto::scene::Glass::Dark, enabled);
    }
}

#[test]
fn echo_costs_less_than_a_hundred_bytes_and_idle_paints_nothing() {
    let (mut app, mut canvas) = empty(80, 24);
    feed(&mut app, b"user@host:~$ ");
    app.paint(&mut canvas);
    canvas.take();
    feed(&mut app, b"x");
    app.paint(&mut canvas);
    let (ops, dirty) = canvas.take();
    let bytes: usize = ops.iter().map(|op| size(op, PixelFormat::Rgb565)).sum();
    println!("N1 echo: {bytes} bytes, {} ops", ops.len());
    assert!(bytes < 100, "{bytes}: {ops:?}");
    assert_eq!(dirty, None);
    fresh_matches(&app, &canvas);
    app.paint(&mut canvas);
    assert_eq!(canvas.take(), (vec![], None));
}

#[test]
fn seq_1000_uses_copy_and_new_rows() {
    let (mut app, mut canvas) = empty(80, 24);
    app.paint(&mut canvas);
    canvas.take();
    let mut bytes = 0;
    let mut copies = 0;
    for i in 1..=1000 {
        feed(&mut app, format!("{i}\r\n").as_bytes());
        app.paint(&mut canvas);
        let (ops, dirty) = canvas.take();
        assert_eq!(dirty, None);
        bytes += ops.iter().map(|op| size(op, PixelFormat::Rgb565)).sum::<usize>();
        let count = ops
            .iter()
            .filter(|op| matches!(op, Op::Copy { .. }))
            .count();
        if i >= 24 {
            assert_eq!(count, 1, "line {i}: {ops:?}");
        }
        copies += count;
    }
    println!("N1 seq 1 1000, 80x24, paint per line: {bytes} bytes, {copies} COPYs");
    assert_eq!(copies, 977);
    assert!(bytes < 100_000);
    assert!(text(&app).contains("1000"));
    fresh_matches(&app, &canvas);
}

#[test]
fn scroll_inside_a_region_preserves_outside_rows_and_cursor_pixels() {
    let (mut app, mut canvas) = empty(30, 8);
    feed(
        &mut app,
        b"top\r\naaa\r\nbbb\r\nccc\r\nddd\r\neee\r\nbottom\x1b[6;1H",
    );
    app.paint(&mut canvas);
    canvas.take();
    feed(&mut app, b"\x1b[2;6r\x1b[6;1H\r\nnew");
    app.paint(&mut canvas);
    let (ops, _) = canvas.take();
    let ch = cell().1;
    assert!(
        ops.iter().any(|op| matches!(op, Op::Copy { y, h, dy, .. }
        if *y as i32 == oy() + 2 * ch && *h as i32 == 4 * ch && *dy as i32 == -ch)),
        "{ops:?}"
    );
    assert_eq!(text(&app).lines().next(), Some("top"));
    assert_eq!(text(&app).lines().nth(6), Some("bottom"));
    fresh_matches(&app, &canvas);
    event(&mut app, Event::Focus(false));
    app.paint(&mut canvas);
    fresh_matches(&app, &canvas);
    feed(&mut app, b"\x1b[3;1H\x1bM");
    app.paint(&mut canvas);
    fresh_matches(&app, &canvas);
}

#[test]
fn alternate_screen_dec_graphics_wide_cells_and_attributes() {
    let (mut app, mut canvas) = empty(30, 8);
    feed(&mut app, "main 中文\x1b(0lqqk\x1b(B".as_bytes());
    let before = text(&app);
    assert!(before.contains("main 中文┌──┐"));
    assert!(app.term.grid()[Line(0)][Column(5)]
        .flags
        .contains(Flags::WIDE_CHAR));
    app.paint(&mut canvas);
    fresh_matches(&app, &canvas);
    feed(&mut app, b"\x1b[?1049h\x1b[31;1;4mALT\x1b[7m inverse");
    app.paint(&mut canvas);
    fresh_matches(&app, &canvas);
    assert!(!text(&app).contains("main"));
    feed(&mut app, b"\x1b[?1049l");
    app.paint(&mut canvas);
    assert_eq!(text(&app), before);
    fresh_matches(&app, &canvas);
    feed(&mut app, "\x1b[1;6H\x1b[4m文\x1b[1;10H".as_bytes());
    app.paint(&mut canvas);
    fresh_matches(&app, &canvas);
    feed(&mut app, b"\x1b[1;6H");
    app.paint(&mut canvas);
    feed(&mut app, b"\x1b[1;10H");
    app.paint(&mut canvas);
    fresh_matches(&app, &canvas);
}

#[test]
fn colors_round_to_rgb332_and_bold_brightens_only_basic_colors() {
    assert_eq!(
        palette::color(Color::Named(NamedColor::Foreground), false),
        palette::FOREGROUND
    );
    assert_eq!(
        palette::color(Color::Named(NamedColor::Background), false),
        palette::BACKGROUND
    );
    for i in 0..8 {
        assert_eq!(
            palette::color(Color::Indexed(i), true),
            palette::indexed(i as usize + 8)
        );
    }
    for i in 8..=255 {
        assert_eq!(
            palette::color(Color::Indexed(i), true),
            palette::indexed(i as usize)
        );
    }
    // True colour keeps 16-bit precision: within a step of each channel.
    for (r, g, b) in (0..=255u8).map(|n| (n, 255 - n, n / 2)) {
        let c = palette::expand(palette::color(Color::Spec(Rgb { r, g, b }), false));
        assert!(c.r.abs_diff(r) <= 4 && c.g.abs_diff(g) <= 2 && c.b.abs_diff(b) <= 4, "{r} {g} {b}");
    }
}

#[test]
fn xterm_keys_include_modifiers_application_cursor_and_function_keys() {
    let none = Mods::default();
    for (key, expected) in [
        (Key::Enter, "\r"),
        (Key::Backspace, "\x7f"),
        (Key::Tab, "\t"),
        (Key::Up, "\x1b[A"),
        (Key::Home, "\x1b[H"),
        (Key::End, "\x1b[F"),
        (Key::PageDown, "\x1b[6~"),
        (Key::F(1), "\x1bOP"),
        (Key::F(4), "\x1bOS"),
        (Key::F(5), "\x1b[15~"),
        (Key::F(12), "\x1b[24~"),
    ] {
        assert_eq!(keys::encode(key, none, None, false), expected.as_bytes());
    }
    assert_eq!(keys::encode(Key::Up, none, None, true), b"\x1bOA");
    assert_eq!(
        keys::encode(
            Key::Char('c'),
            Mods { ctrl: true, ..none },
            Some("c"),
            false
        ),
        b"\x03"
    );
    assert_eq!(
        keys::encode(Key::Char('x'), Mods { alt: true, ..none }, Some("X"), false),
        b"\x1bX"
    );
    assert_eq!(
        keys::encode(
            Key::Tab,
            Mods {
                shift: true,
                ..none
            },
            None,
            false
        ),
        b"\x1b[Z"
    );
    for mask in 1..8 {
        let mods = Mods {
            shift: mask & 1 != 0,
            alt: mask & 2 != 0,
            ctrl: mask & 4 != 0,
        };
        assert_eq!(
            keys::encode(Key::Left, mods, None, true),
            format!("\x1b[1;{}D", mask + 1).as_bytes()
        );
        assert_eq!(
            keys::encode(Key::Delete, mods, None, false),
            format!("\x1b[3;{}~", mask + 1).as_bytes()
        );
        assert_eq!(
            keys::encode(Key::F(3), mods, None, false),
            format!("\x1b[1;{}R", mask + 1).as_bytes()
        );
    }
}

fn press(app: &mut Terminal, key: Key) {
    event(app, Event::Key { key, mods: Mods::default(), text: None });
}

fn confirm_paste(app: &mut Terminal) {
    assert!(app.paste_dialog.is_some() && app.pending.is_empty());
    assert_eq!(app.ime(), None);
    press(app, Key::Tab);
    press(app, Key::Enter);
    assert!(app.paste_dialog.is_none());
}

#[test]
fn paste_input_titles_queries_and_ime() {
    let (mut app, _) = empty(80, 24);
    let mut cx = Context::default();
    app.feed(b"\x1b]0;build\x07\x1b[2;4H\x1b[6n", &mut cx);
    assert_eq!(cx.title.as_deref(), Some("build"));
    assert_eq!(app.title(), "build");
    assert_eq!(pending(&mut app), b"\x1b[2;4R");
    assert_eq!(
        app.ime(),
        Some((
            Rect::new(ox() + 3 * cell().0, oy() + cell().1, cell().0, cell().1),
            Purpose::Terminal
        ))
    );
    feed(&mut app, b"\x1b[?2004h");
    event(&mut app, Event::Input("中文".into()));
    assert_eq!(pending(&mut app), "中文".as_bytes());
    event(&mut app, Event::Paste("a\x1b[201~b\nc".into()));
    confirm_paste(&mut app);
    assert_eq!(pending(&mut app), b"\x1b[200~a[201~b\nc\x1b[201~");
    feed(&mut app, b"\x1b[?2004l");
    event(&mut app, Event::Paste("a\r\nb\nc".into()));
    confirm_paste(&mut app);
    assert_eq!(pending(&mut app), b"a\rb\rc");
    let cx = event(
        &mut app,
        Event::Key {
            key: Key::Char('v'),
            mods: Mods {
                ctrl: true,
                shift: true,
                alt: false,
            },
            text: None,
        },
    );
    assert!(cx.paste);
    event(&mut app, Event::Focus(false));
    assert_eq!(app.ime(), None);
    assert!(event(&mut app, Event::Close).close);
}

#[test]
fn paste_confirmation_checks_line_breaks_and_utf8_bytes_and_defaults_to_cancel() {
    let (mut app, _) = empty(80, 24);
    for text in ["\n", "a\nb", "a\rb", "a\r\n", "a\u{85}b", "a\u{2028}b", "a\u{2029}b"] {
        event(&mut app, Event::Paste(text.into()));
        assert!(app.paste_dialog.is_some(), "{text:?}");
        press(&mut app, Key::Enter);
        assert!(app.paste_dialog.is_none() && app.pending.is_empty());
    }
    let limit = "界".repeat(1365) + "x";
    assert_eq!(limit.len(), 4096);
    event(&mut app, Event::Paste(limit.clone()));
    assert_eq!(pending(&mut app), limit.as_bytes());
    let big = limit + "y";
    event(&mut app, Event::Paste(big.clone()));
    assert!(app.paste_dialog.is_some());
    press(&mut app, Key::Escape);
    assert!(app.paste_dialog.is_none() && app.pending.is_empty());
    event(&mut app, Event::Paste(big.clone()));
    event(&mut app, Event::Paste("different clipboard".into()));
    event(&mut app, Event::Input("unrelated input".into()));
    confirm_paste(&mut app);
    assert_eq!(pending(&mut app), big.as_bytes());
}

#[test]
fn pending_paste_survives_output_and_resize_but_not_focus_loss_or_detach() {
    let (mut app, mut canvas) = empty(80, 24);
    app.paint(&mut canvas);
    event(&mut app, Event::Paste("a\nb".into()));
    app.paint(&mut canvas);
    let visible = canvas.raw().to_owned();
    feed(&mut app, &b"output\r\n".repeat(40));
    app.paint(&mut canvas);
    assert_eq!(canvas.raw(), visible);
    let (width, height) = (40 * cell().0, 10 * cell().1);
    canvas.resize(width, height);
    event(&mut app, Event::Resize { width, height });
    app.paint(&mut canvas);
    let rect = app.paste_dialog.as_ref().unwrap().0.rect;
    assert_eq!(rect.intersect(app.content()), Some(rect));
    let (x, y) = (rect.x + rect.w - 6 * cell().0, rect.y + rect.h - 20);
    let button = Button::Left;
    event(&mut app, Event::Down { x, y, button, clicks: 1 });
    event(&mut app, Event::CancelPaste);
    event(&mut app, Event::Up { x, y, button });
    assert!(app.paste_dialog.is_none() && app.pending.is_empty());
    app.paint(&mut canvas);
    fresh_matches(&app, &canvas);

    event(&mut app, Event::Paste("a\nb".into()));
    event(&mut app, Event::Focus(false));
    event(&mut app, Event::Paste("late reply".into()));
    assert!(app.paste_dialog.is_none() && app.pending.is_empty());
    event(&mut app, Event::Focus(true));
    event(&mut app, Event::Paste("a\nb".into()));
    event(&mut app, Event::Down { x, y, button, clicks: 1 });
    assert!(app.pending.is_empty());
    event(&mut app, Event::Up { x, y, button });
    assert_eq!(pending(&mut app), b"a\rb".to_vec());
    assert!(app.ime().is_some());
}

#[test]
fn right_click_copies_once_then_pastes_through_the_terminal() {
    let (mut app, mut canvas) = empty(32, 4);
    feed(&mut app, "hello 世界!\x1b[?2004h".as_bytes());
    let (x, y) = (ox() + 1, oy() + 1);
    let right = |app: &mut Terminal| {
        let button = Button::Right;
        let down = event(app, Event::Down { x, y, button, clicks: 1 });
        let up = event(app, Event::Up { x, y, button });
        assert!(up.copy.is_none() && !up.paste);
        down
    };
    let button = Button::Left;
    let end = x + 10 * cell().0;
    event(&mut app, Event::Down { x, y, button, clicks: 1 });
    event(&mut app, Event::Move { x: end, y });
    event(&mut app, Event::Up { x: end, y, button });
    app.paint(&mut canvas);
    let copy = right(&mut app);
    assert_eq!(copy.copy.as_deref(), Some("hello 世界"));
    assert!(!copy.paste && app.term.selection.is_none());
    app.paint(&mut canvas);
    fresh_matches(&app, &canvas);

    let paste = right(&mut app);
    assert!(paste.copy.is_none() && paste.paste);
    assert!(pending(&mut app).is_empty());
    event(&mut app, Event::Paste(copy.copy.unwrap()));
    assert_eq!(pending(&mut app), "\x1b[200~hello 世界\x1b[201~".as_bytes());

    event(&mut app, Event::Down { x, y, button, clicks: 1 });
    event(&mut app, Event::Up { x, y, button });
    assert!(right(&mut app).paste);
    event(&mut app, Event::Down { x, y, button, clicks: 2 });
    event(&mut app, Event::Up { x, y, button });
    assert_eq!(right(&mut app).copy.as_deref(), Some("hello"));
}

#[test]
fn right_click_respects_the_title_bar_and_application_mouse_reporting() {
    let (mut app, _) = empty(32, 4);
    let (x, y) = (ox() + 1, oy() + 1);
    let button = Button::Right;
    let title = event(&mut app, Event::Down { x, y: oy() - 1, button, clicks: 1 });
    assert!(title.copy.is_none() && !title.paste);
    feed(&mut app, b"\x1b[?1002h\x1b[?1006h");
    for input in [
        Event::Down { x, y, button, clicks: 1 },
        Event::Move { x: x + cell().0, y },
        Event::Up { x: x + cell().0, y, button },
    ] {
        let cx = event(&mut app, input);
        assert!(cx.copy.is_none() && !cx.paste);
    }
    assert_eq!(pending(&mut app), b"\x1b[<2;1;1M\x1b[<34;2;1M\x1b[<2;2;1m");
    feed(&mut app, b"\x1b[?1002l");
    assert!(event(&mut app, Event::Down { x, y, button, clicks: 1 }).paste);
}

#[test]
fn selection_copy_double_click_and_sgr_mouse_drag() {
    let (mut app, mut canvas) = empty(80, 24);
    feed(&mut app, b"hello world");
    let (cw, _) = cell();
    let y = oy() + 2;
    event(
        &mut app,
        Event::Down {
            x: ox() + cw + 1,
            y,
            button: Button::Left,
            clicks: 2,
        },
    );
    event(
        &mut app,
        Event::Up {
            x: ox() + cw + 1,
            y,
            button: Button::Left,
        },
    );
    let copy = |app: &mut Terminal| {
        event(
            app,
            Event::Key {
                key: Key::Char('c'),
                mods: Mods {
                    ctrl: true,
                    shift: true,
                    alt: false,
                },
                text: None,
            },
        )
        .copy
    };
    assert_eq!(copy(&mut app).as_deref(), Some("hello"));
    event(
        &mut app,
        Event::Down {
            x: 0,
            y,
            button: Button::Left,
            clicks: 1,
        },
    );
    event(&mut app, Event::Move { x: ox() + 3 * cw, y });
    event(
        &mut app,
        Event::Up {
            x: ox() + 3 * cw,
            y,
            button: Button::Left,
        },
    );
    assert_eq!(copy(&mut app).as_deref(), Some("hel"));
    app.paint(&mut canvas);
    fresh_matches(&app, &canvas);
    feed(&mut app, b"\x1b[?1002h\x1b[?1006h");
    event(
        &mut app,
        Event::Down {
            x: ox() + cw,
            y,
            button: Button::Left,
            clicks: 1,
        },
    );
    event(&mut app, Event::Move { x: ox() + 2 * cw, y });
    event(
        &mut app,
        Event::Up {
            x: ox() + 2 * cw,
            y,
            button: Button::Left,
        },
    );
    assert_eq!(pending(&mut app), b"\x1b[<0;2;1M\x1b[<32;3;1M\x1b[<0;3;1m");
}

#[test]
fn history_is_bounded_and_typing_returns_to_the_bottom() {
    let (mut app, _) = empty(80, 24);
    for i in 0..5_050 {
        feed(&mut app, format!("{i}\r\n").as_bytes());
    }
    assert_eq!(app.term.grid().history_size(), 5_000);
    println!(
        "N1 cell size: {} bytes",
        std::mem::size_of::<alacritty_terminal::term::cell::Cell>()
    );
    event(
        &mut app,
        Event::Wheel {
            x: 0,
            y: oy(),
            lines: -3,
        },
    );
    assert_eq!(app.term.grid().display_offset(), 3);
    event(
        &mut app,
        Event::Key {
            key: Key::PageUp,
            mods: Mods {
                shift: true,
                ..Default::default()
            },
            text: None,
        },
    );
    assert_eq!(app.term.grid().display_offset(), 27);
    event(
        &mut app,
        Event::Key {
            key: Key::Char('x'),
            mods: Mods::default(),
            text: Some("x".into()),
        },
    );
    assert_eq!(app.term.grid().display_offset(), 0);
    assert_eq!(pending(&mut app), b"x");
    feed(&mut app, b"\x1b[?1049h\x1b[?1h");
    event(
        &mut app,
        Event::Wheel {
            x: 0,
            y: oy(),
            lines: 1,
        },
    );
    assert_eq!(pending(&mut app), b"\x1bOB\x1bOB\x1bOB");
}

#[test]
fn mouse_reporting_receives_wheel_buttons_in_both_screens() {
    let (mut app, _) = empty(80, 24);
    let (cw, ch) = cell();
    feed(&mut app, b"\x1b[?1000h\x1b[?1006h");
    for alternate in [false, true] {
        if alternate {
            feed(&mut app, b"\x1b[?1049h");
        }
        for (lines, code) in [(-2, 64), (2, 65)] {
            event(
                &mut app,
                Event::Wheel {
                    x: ox() + cw,
                    y: oy() + ch,
                    lines,
                },
            );
            assert_eq!(
                pending(&mut app),
                format!("\x1b[<{code};2;2M\x1b[<{code};2;2M").as_bytes()
            );
        }
    }
    feed(&mut app, b"\x1b[?1006l");
    for alternate in [true, false] {
        if !alternate {
            feed(&mut app, b"\x1b[?1049l");
        }
        for (lines, code) in [(-1, 64), (1, 65)] {
            event(
                &mut app,
                Event::Wheel {
                    x: ox() + cw,
                    y: oy() + ch,
                    lines,
                },
            );
            assert_eq!(pending(&mut app), [27, b'[', b'M', 32 + code, 34, 34]);
        }
    }
}

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);
pub(super) static PTY_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());
fn directory(label: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tmp");
    let dir = root.join(format!(
        "n1-{label}-{}-{}",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}
fn environment(dir: &Path) -> Vec<(OsString, OsString)> {
    let mut env: Vec<_> = std::env::vars_os().collect();
    for (key, value) in [
        ("TERM", OsString::from("xterm-256color")),
        ("COLORTERM", "truecolor".into()),
        ("LC_ALL", "C.UTF-8".into()),
        ("HOME", dir.as_os_str().to_owned()),
        ("TMPDIR", dir.as_os_str().to_owned()),
        ("XDG_CONFIG_HOME", dir.join("config").into_os_string()),
        ("XDG_CACHE_HOME", dir.join("cache").into_os_string()),
    ] {
        env.retain(|(k, _)| k != key);
        env.push((key.into(), value));
    }
    env
}
fn spawn(argv: &[&str], dir: &Path) -> Terminal {
    Terminal::new(
        &argv.iter().map(OsString::from).collect::<Vec<_>>(),
        &environment(dir),
        dir,
        ox() + cell().0 * 80 + BORDER,
        oy() + cell().1 * 24 + BORDER,
    )
    .unwrap()
}
fn pump_until(
    app: &mut Terminal,
    timeout: Duration,
    mut done: impl FnMut(&Terminal, &Context) -> bool,
) {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(fd) = app.fd() {
            let mut poll = libc::pollfd {
                fd: fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            unsafe {
                libc::poll(&mut poll, 1, 20);
            }
        } else {
            std::thread::sleep(Duration::from_millis(10));
        }
        let cx = event(app, Event::Wake);
        if done(app, &cx) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "PTY timed out; closed={} text={:?}",
            cx.close,
            text(app)
        );
    }
}

#[test]
fn ctrl_shift_n_opens_a_terminal_in_the_shells_folder() {
    let _guard = PTY_TESTS.lock().unwrap();
    let dir = directory("window");
    std::fs::create_dir(dir.join("sub")).unwrap();
    let mut app = spawn(&["/bin/sh", "-c", "cd sub && echo ready && read x"], &dir);
    pump_until(&mut app, Duration::from_secs(5), |app, _| text(app).contains("ready"));
    let mut cx = Context::default();
    let mods = rdui::Mods { ctrl: true, shift: true, ..rdui::Mods::default() };
    app.event(&Event::Key { key: Key::Char('N'), mods, text: None }, &mut cx);
    let sub = dir.join("sub").canonicalize().unwrap();
    assert_eq!(cx.open, [("terminal".to_string(), sub.to_string_lossy().into_owned())]);
}

#[test]
fn the_shell_gets_no_blocked_signals_and_the_apps_descriptor_limit() {
    let _guard = PTY_TESTS.lock().unwrap();
    let dir = directory("signals");
    // As in the host: signals blocked for its signalfd, a raised limit.
    let mut blocked = unsafe { std::mem::zeroed::<libc::sigset_t>() };
    let mut old = unsafe { std::mem::zeroed::<libc::sigset_t>() };
    let mut limit = unsafe { std::mem::zeroed::<libc::rlimit>() };
    unsafe {
        libc::sigemptyset(&mut blocked);
        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGQUIT, libc::SIGCHLD] {
            libc::sigaddset(&mut blocked, signal);
        }
        libc::pthread_sigmask(libc::SIG_BLOCK, &blocked, &mut old);
        libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit);
        let raised = libc::rlimit { rlim_cur: limit.rlim_max, rlim_max: limit.rlim_max };
        libc::setrlimit(libc::RLIMIT_NOFILE, &raised);
    }
    let mut app = spawn(&["/bin/sh", "-c", "grep SigBlk /proc/self/status; ulimit -n; read x"], &dir);
    unsafe {
        libc::pthread_sigmask(libc::SIG_SETMASK, &old, std::ptr::null_mut());
        libc::setrlimit(libc::RLIMIT_NOFILE, &limit);
    }
    pump_until(&mut app, Duration::from_secs(5), |app, _| {
        text(app).lines().nth(1).is_some_and(|l| l.trim().parse::<u64>().is_ok())
    });
    let text = text(&app);
    let mut lines = text.lines();
    let signals = lines.next().unwrap();
    assert!(signals.starts_with("SigBlk:") && signals.trim_end().ends_with("0000000000000000"), "{signals}");
    let files: u64 = lines.next().unwrap().trim().parse().unwrap();
    assert!(files <= 1024, "{files}");
}

#[test]
fn real_pty_has_a_controlling_terminal_resizes_and_closes_on_exit() {
    let _guard = PTY_TESTS.lock().unwrap();
    let dir = directory("pty");
    let mut app = spawn(
        &[
            "/bin/sh",
            "-c",
            r"printf '\033[31mred\033[0m 中文\n'; tty; read line; stty size; exit",
        ],
        &dir,
    );
    pump_until(&mut app, Duration::from_secs(5), |app, _| {
        text(app).contains("/dev/pts/")
    });
    assert!(text(&app).contains("red 中文"));
    assert_eq!(
        app.term.grid()[Line(0)][Column(0)].fg,
        Color::Named(NamedColor::Red)
    );
    event(
        &mut app,
        Event::Resize {
            width: ox() + 100 * cell().0 + BORDER,
            height: oy() + 30 * cell().1 + BORDER,
        },
    );
    event(&mut app, Event::Input("\n".into()));
    pump_until(&mut app, Duration::from_secs(5), |app, cx| {
        cx.close && text(app).contains("30 100")
    });
    assert!(app.fd().is_none());
    let mut canvas = Canvas::new(app.size.0, app.size.1);
    app.paint(&mut canvas);
    fs::write(dir.join("colors-wide-resize.ppm"), canvas.to_ppm()).unwrap();
    println!("N1 colors, wide text and resize: {}", dir.display());
}

#[test]
fn failed_spawn_closes_pty_descriptors() {
    let _guard = PTY_TESTS.lock().unwrap();
    let dir = directory("bad-spawn");
    let descriptors = || {
        fs::read_dir("/proc/self/fd")
            .unwrap()
            .flatten()
            .filter(|fd| fs::read_link(fd.path()).is_ok_and(|path| path.starts_with("/dev/pts")))
            .count()
    };
    let before = descriptors();
    for _ in 0..10 {
        assert!(Terminal::new(
            &["/definitely/missing/n1".into()],
            &environment(&dir),
            &dir,
            640,
            433
        )
        .is_err());
    }
    let after = descriptors();
    assert_eq!(before, after);
}

#[test]
fn a_flood_is_bounded_per_read_event_and_does_not_paint() {
    let _guard = PTY_TESTS.lock().unwrap();
    let dir = directory("flood");
    let mut app = spawn(
        &[
            "/usr/bin/python3",
            "-c",
            "import os; os.write(1, b'x' * 200000)",
        ],
        &dir,
    );
    let mut canvas = Canvas::new(app.size.0, app.size.1);
    app.paint(&mut canvas);
    canvas.take();
    let mut previous = 0;
    pump_until(&mut app, Duration::from_secs(10), |app, cx| {
        let grid = app.term.grid();
        let printed = (grid.history_size() + grid.cursor.point.line.0 as usize) * grid.columns()
            + grid.cursor.point.column.0
            + usize::from(grid.cursor.input_needs_wrap);
        assert!(
            printed - previous <= IO_BUDGET,
            "one event read {} bytes",
            printed - previous
        );
        previous = printed;
        if cx.close {
            assert_eq!(printed, 200000);
        }
        cx.close
    });
    assert_eq!(canvas.take(), (vec![], None));
    app.paint(&mut canvas);
    assert!(!canvas.take().0.is_empty());
    fresh_matches(&app, &canvas);
}

#[test]
fn synchronized_output_waits_for_its_end_and_schedules_a_deadline() {
    let (mut app, _) = empty(80, 24);
    let mut cx = Context::default();
    app.feed(b"before\x1b[?2026h after", &mut cx);
    assert!(cx.wake_after.is_some());
    assert!(!text(&app).contains("after"));
    app.feed(b"\x1b[?2026l", &mut cx);
    assert!(text(&app).contains("before after"));
}

#[test]
#[ignore = "requires vim, less, htop, tmux and mc; N1_APP_ROOT may point to extracted packages"]
fn real_terminal_applications() {
    let _guard = PTY_TESTS.lock().unwrap();
    let dir = directory("applications");
    let root = std::env::var_os("N1_APP_ROOT").map(PathBuf::from);
    let program = |name: &str| {
        root.as_ref().map_or_else(
            || name.to_owned(),
            |root| {
                root.join("usr/bin")
                    .join(name)
                    .to_string_lossy()
                    .into_owned()
            },
        )
    };
    let vim = program(if root.is_some() { "vim.basic" } else { "vim" });
    let htop = program("htop");
    let mc = program("mc");
    fs::write(
        dir.join("sample.txt"),
        (1..=200)
            .map(|i| format!("N1 sample line {i}\n"))
            .collect::<String>(),
    )
    .unwrap();
    for (name, args, expected, quit) in [
        (
            "bash",
            vec!["/bin/bash", "--noprofile", "--norc", "-i"],
            "bash",
            "exit\r",
        ),
        (
            "vim",
            vec![vim.as_str(), "-u", "NONE", "-i", "NONE", "sample.txt"],
            "N1 sample line 23",
            ":q!\r",
        ),
        (
            "less",
            vec!["/usr/bin/less", "sample.txt"],
            "sample.txt",
            "q",
        ),
        ("htop", vec![htop.as_str(), "--delay=100"], "Quit", "q"),
        (
            "tmux",
            vec![
                "/usr/bin/tmux",
                "-L",
                "n1",
                "-f",
                "/dev/null",
                "new-session",
                "/bin/sh",
            ],
            "[0]",
            "exit\r",
        ),
        ("mc", vec![mc.as_str(), "--nosubshell"], "Help", "\x1b[21~"),
    ] {
        let mut env = environment(&dir);
        if let Some(root) = &root {
            env.push((
                "MC_DATADIR".into(),
                root.join("usr/share/mc").into_os_string(),
            ));
        }
        let mut app = Terminal::new(
            &args.iter().map(OsString::from).collect::<Vec<_>>(),
            &env,
            &dir,
            ox() + cell().0 * 80 + BORDER,
            oy() + cell().1 * 24 + BORDER,
        )
        .unwrap();
        assert_eq!((app.term.columns(), app.term.screen_lines()), (80, 24));
        pump_until(&mut app, Duration::from_secs(15), |app, _| {
            text(app).contains(expected)
        });
        if matches!(name, "vim" | "less") {
            event(
                &mut app,
                Event::Key {
                    key: Key::PageDown,
                    mods: Mods::default(),
                    text: None,
                },
            );
            pump_until(&mut app, Duration::from_secs(5), |app, _| {
                text(app).contains("N1 sample line 42")
            });
        }
        let mut canvas = Canvas::new(app.size.0, app.size.1);
        app.paint(&mut canvas);
        fs::write(dir.join(format!("{name}.ppm")), canvas.to_ppm()).unwrap();
        fs::write(dir.join(format!("{name}.txt")), text(&app)).unwrap();
        println!("N1 {name}: rendered; {}", dir.display());
        app.input(quit.as_bytes());
        app.flush(&mut Context::default());
        pump_until(&mut app, Duration::from_secs(10), |_, cx| cx.close);
    }
}
