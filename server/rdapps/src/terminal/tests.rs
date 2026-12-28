// SPDX-License-Identifier: Apache-2.0
use super::*;
use alacritty_terminal::index::{Column, Line};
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
    time::Instant,
};

fn blank(w: i32, h: i32) -> Terminal {
    Terminal::with(Tab::empty(grid_size(w, h)), w, h)
}
fn empty(cols: i32, rows: i32) -> (Terminal, Canvas) {
    let (w, h) = window_size(cols, rows);
    (blank(w, h), Canvas::new(w, h))
}
fn feed(app: &mut Terminal, bytes: &[u8]) {
    app.tabs[0].feed(bytes, &mut Context::default());
}
fn text(app: &Terminal) -> String {
    (0..app.tabs[0].term.screen_lines())
        .map(|y| {
            (0..app.tabs[0].term.columns())
                .filter_map(|x| {
                    let c = &app.tabs[0].term.grid()[Line(y as i32)][Column(x)];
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
    app.tabs[0].pending.drain(..).collect()
}
fn fresh_matches(app: &mut Terminal, canvas: &Canvas) {
    let (width, height) = canvas.size();
    let mut fresh = Canvas::with_glass(width, height, canvas.glass());
    event(app, Event::Resize { width, height });
    app.paint(&mut fresh);
    assert!(canvas.raw() == fresh.raw(), "incremental drawing differs from full repaint");
}

#[test]
fn the_default_ground_is_glass_to_the_edges_but_ansi_black_stays_solid() {
    let (w, h) = window_size(30, 9);
    let (w, h) = (w + 3, h + 5);
    let mut term = blank(w, h);
    feed(&mut term, b"\x1b[48;2;0;0;0m \x1b[0m");
    for glass in [Glass::None, Glass::Dark] {
        let mut canvas = Canvas::with_glass(w, h, glass);
        event(&mut term, Event::Resize { width: w, height: h });
        term.paint(&mut canvas);
        let step = if canvas.alpha() { 3 } else { 2 };
        let pixel = |x: i32, y: i32| {
            let p = &canvas.raw()[(y * w + x) as usize * step..][..step];
            (u16::from_le_bytes([p[0], p[1]]), p.get(2).copied().unwrap_or(255))
        };
        let ground = if glass == Glass::Dark { (0, 0) } else { (palette::BACKGROUND, 255) };
        assert_eq!(pixel(ox(), oy()), (0, 255));
        for (x, y) in [(ox() + 3 * cell().0, oy()), (w - 2, oy() + cell().1), (ox(), h - 2), (w - 2, h - 2), (1, oy())] {
            assert_eq!(pixel(x, y), ground, "{x} {y}");
        }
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
    let ops = canvas.take();
    let bytes: usize = ops.iter().map(|op| size(op, PixelFormat::Rgb565)).sum();
    println!("N1 echo: {bytes} bytes, {} ops", ops.len());
    assert!(bytes < 100, "{bytes}: {ops:?}");
    fresh_matches(&mut app, &canvas);
    app.paint(&mut canvas);
    assert_eq!(canvas.take(), []);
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
        let ops = canvas.take();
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
    fresh_matches(&mut app, &canvas);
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
    let ops = canvas.take();
    let ch = cell().1;
    assert!(
        ops.iter().any(|op| matches!(op, Op::Copy { y, h, dy, .. }
        if *y as i32 == oy() + 2 * ch && *h as i32 == 4 * ch && *dy as i32 == -ch)),
        "{ops:?}"
    );
    assert_eq!(text(&app).lines().next(), Some("top"));
    assert_eq!(text(&app).lines().nth(6), Some("bottom"));
    fresh_matches(&mut app, &canvas);
    event(&mut app, Event::Focus(false));
    app.paint(&mut canvas);
    fresh_matches(&mut app, &canvas);
    feed(&mut app, b"\x1b[3;1H\x1bM");
    app.paint(&mut canvas);
    fresh_matches(&mut app, &canvas);
}

#[test]
fn alternate_screen_dec_graphics_wide_cells_and_attributes() {
    let (mut app, mut canvas) = empty(30, 8);
    feed(&mut app, "main 中文\x1b(0lqqk\x1b(B".as_bytes());
    let before = text(&app);
    assert!(before.contains("main 中文┌──┐"));
    assert!(app.tabs[0].term.grid()[Line(0)][Column(5)]
        .flags
        .contains(Flags::WIDE_CHAR));
    app.paint(&mut canvas);
    fresh_matches(&mut app, &canvas);
    feed(&mut app, b"\x1b[?1049h\x1b[31;1;4mALT\x1b[7m inverse");
    app.paint(&mut canvas);
    fresh_matches(&mut app, &canvas);
    assert!(!text(&app).contains("main"));
    feed(&mut app, b"\x1b[?1049l");
    app.paint(&mut canvas);
    assert_eq!(text(&app), before);
    fresh_matches(&mut app, &canvas);
    feed(&mut app, "\x1b[1;6H\x1b[4m文\x1b[1;10H".as_bytes());
    app.paint(&mut canvas);
    fresh_matches(&mut app, &canvas);
    feed(&mut app, b"\x1b[1;6H");
    app.paint(&mut canvas);
    feed(&mut app, b"\x1b[1;10H");
    app.paint(&mut canvas);
    fresh_matches(&mut app, &canvas);
}

#[test]
fn colors_keep_16_bits_and_bold_brightens_only_basic_ones() {
    let none = alacritty_terminal::term::color::Colors::default();
    assert_eq!(
        palette::color(Color::Named(NamedColor::Foreground), false, &none),
        palette::FOREGROUND
    );
    assert_eq!(
        palette::color(Color::Named(NamedColor::Background), false, &none),
        palette::BACKGROUND
    );
    for i in 0..8 {
        assert_eq!(
            palette::color(Color::Indexed(i), true, &none),
            palette::indexed(i as usize + 8, &none)
        );
    }
    for i in 8..=255 {
        assert_eq!(
            palette::color(Color::Indexed(i), true, &none),
            palette::indexed(i as usize, &none)
        );
    }
    // True colour keeps 16-bit precision: within a step of each channel.
    for (r, g, b) in (0..=255u8).map(|n| (n, 255 - n, n / 2)) {
        let c = palette::expand(palette::color(Color::Spec(Rgb { r, g, b }), false, &none));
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
    assert!(app.dialog.is_some() && app.tabs[0].pending.is_empty());
    assert_eq!(app.ime(), None);
    press(app, Key::Tab);
    press(app, Key::Enter);
    assert!(app.dialog.is_none());
}

fn request_paste(app: &mut Terminal) {
    let mods = Mods { ctrl: true, shift: true, alt: false };
    assert!(event(app, Event::Key { key: Key::Char('v'), mods, text: None }).paste);
}

fn paste(app: &mut Terminal, text: impl Into<String>) {
    request_paste(app);
    event(app, Event::Paste(text.into()));
}

#[test]
fn a_paste_is_cancelled_on_tab_switch_or_exit() {
    let (mut app, _) = empty(80, 24);
    app.tabs.push(Tab::empty(grid_size(app.size.0, app.size.1)));
    request_paste(&mut app);
    let switch = Event::Key { key: Key::Tab, mods: Mods { ctrl: true, ..Mods::default() }, text: None };
    assert!(event(&mut app, switch).cancel_paste);
    assert_eq!(app.active, 1);
    event(&mut app, Event::Paste("for the first tab".into()));
    assert!(app.tabs.iter().all(|tab| tab.pending.is_empty()));

    paste(&mut app, "first line\nsecond line");
    assert!(app.dialog.is_some());
    app.tabs[1].ended = true;
    event(&mut app, Event::Readable);
    assert_eq!(app.tabs.len(), 1);
    assert!(app.dialog.is_none() && pending(&mut app).is_empty());
    paste(&mut app, "for the surviving tab");
    assert_eq!(pending(&mut app), b"for the surviving tab");
}

#[test]
fn a_paste_does_not_follow_focus_from_search_to_the_shell() {
    let (mut app, _) = empty(80, 24);
    app.open_search();
    let mods = Mods { ctrl: true, ..Mods::default() };
    assert!(event(&mut app, Event::Key { key: Key::Char('v'), mods, text: None }).paste);
    assert!(event(&mut app, Event::Key { key: Key::Escape, mods: Mods::default(), text: None }).cancel_paste);
    event(&mut app, Event::Paste("search terms".into()));
    assert!(pending(&mut app).is_empty());

    app.open_search();
    assert!(event(&mut app, Event::Key { key: Key::Char('v'), mods, text: None }).paste);
    let click = Event::Down { x: ox() + 1, y: oy() + 4 * cell().1, button: Button::Middle, clicks: 1, mods: Mods::default() };
    let cx = event(&mut app, click);
    assert!(cx.cancel_paste && cx.paste);
    event(&mut app, Event::Paste("new request".into()));
    assert_eq!(pending(&mut app), b"new request");
}

#[test]
fn a_paste_follows_the_same_tab_when_a_background_tab_exits() {
    let (mut app, _) = empty(80, 24);
    app.tabs.push(Tab::empty(grid_size(app.size.0, app.size.1)));
    app.select_tab(1);
    request_paste(&mut app);
    request_paste(&mut app);
    app.tabs[0].ended = true;
    assert!(!event(&mut app, Event::Readable).cancel_paste);
    assert_eq!(app.active, 0);
    for _ in 0..2 { event(&mut app, Event::Paste("x".into())); }
    assert_eq!(pending(&mut app), b"xx");
}

#[test]
fn paste_input_titles_queries_and_ime() {
    let (mut app, _) = empty(80, 24);
    feed(&mut app, b"\x1b]0;build\x07\x1b[2;4H\x1b[6n");
    assert_eq!(event(&mut app, Event::Wake).title.as_deref(), Some("build"));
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
    paste(&mut app, "a\x1b[201~b\nc");
    confirm_paste(&mut app);
    assert_eq!(pending(&mut app), b"\x1b[200~a[201~b\nc\x1b[201~");
    feed(&mut app, b"\x1b[?2004l");
    paste(&mut app, "a\r\nb\nc");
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
        paste(&mut app, text);
        assert!(app.dialog.is_some(), "{text:?}");
        press(&mut app, Key::Enter);
        assert!(app.dialog.is_none() && app.tabs[0].pending.is_empty());
    }
    let limit = "界".repeat(1365) + "x";
    assert_eq!(limit.len(), 4096);
    paste(&mut app, limit.clone());
    assert_eq!(pending(&mut app), limit.as_bytes());
    let big = limit + "y";
    paste(&mut app, big.clone());
    assert!(app.dialog.is_some());
    press(&mut app, Key::Escape);
    assert!(app.dialog.is_none() && app.tabs[0].pending.is_empty());
    paste(&mut app, big.clone());
    event(&mut app, Event::Paste("different clipboard".into()));
    event(&mut app, Event::Input("unrelated input".into()));
    confirm_paste(&mut app);
    assert_eq!(pending(&mut app), big.as_bytes());
}

#[test]
fn pending_paste_survives_output_and_resize_but_not_focus_loss_or_detach() {
    let (mut app, mut canvas) = empty(80, 24);
    app.paint(&mut canvas);
    paste(&mut app, "a\nb");
    app.paint(&mut canvas);
    let visible = canvas.raw().to_owned();
    feed(&mut app, &b"output\r\n".repeat(40));
    app.paint(&mut canvas);
    assert_eq!(canvas.raw(), visible);
    let (width, height) = (40 * cell().0, 14 * cell().1);
    canvas.restart(width, height, Glass::None);
    event(&mut app, Event::Resize { width, height });
    app.paint(&mut canvas);
    let rect = app.dialog.as_ref().unwrap().0.rect;
    assert_eq!(rect.intersect(app.content()), Some(rect));
    let (x, y) = (rect.x + rect.w - 6 * cell().0, rect.y + rect.h - 20);
    let button = Button::Left;
    event(&mut app, Event::Down { x, y, button, clicks: 1, mods: Mods::default() });
    event(&mut app, Event::CancelPaste);
    event(&mut app, Event::Up { x, y, button });
    assert!(app.dialog.is_none() && app.tabs[0].pending.is_empty());
    app.paint(&mut canvas);
    fresh_matches(&mut app, &canvas);

    paste(&mut app, "a\nb");
    event(&mut app, Event::Focus(false));
    event(&mut app, Event::Paste("late reply".into()));
    assert!(app.dialog.is_none() && app.tabs[0].pending.is_empty());
    event(&mut app, Event::Focus(true));
    paste(&mut app, "a\nb");
    event(&mut app, Event::Down { x, y, button, clicks: 1, mods: Mods::default() });
    assert!(app.tabs[0].pending.is_empty());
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
        let down = event(app, Event::Down { x, y, button, clicks: 1, mods: Mods::default() });
        let up = event(app, Event::Up { x, y, button });
        assert!(up.copy.is_none() && !up.paste);
        down
    };
    let button = Button::Left;
    let end = x + 10 * cell().0;
    event(&mut app, Event::Down { x, y, button, clicks: 1, mods: Mods::default() });
    event(&mut app, Event::Move { x: end, y });
    event(&mut app, Event::Up { x: end, y, button });
    app.paint(&mut canvas);
    let copy = right(&mut app);
    assert_eq!(copy.copy.as_deref(), Some("hello 世界"));
    assert!(!copy.paste && app.tabs[0].term.selection.is_none());
    app.paint(&mut canvas);
    fresh_matches(&mut app, &canvas);

    let paste = right(&mut app);
    assert!(paste.copy.is_none() && paste.paste);
    assert!(pending(&mut app).is_empty());
    event(&mut app, Event::Paste(copy.copy.unwrap()));
    assert_eq!(pending(&mut app), "\x1b[200~hello 世界\x1b[201~".as_bytes());

    event(&mut app, Event::Down { x, y, button, clicks: 1, mods: Mods::default() });
    event(&mut app, Event::Up { x, y, button });
    assert!(right(&mut app).paste);
    event(&mut app, Event::Down { x, y, button, clicks: 2, mods: Mods::default() });
    event(&mut app, Event::Up { x, y, button });
    assert_eq!(right(&mut app).copy.as_deref(), Some("hello"));
}

#[test]
fn right_click_respects_the_title_bar_and_application_mouse_reporting() {
    let (mut app, _) = empty(32, 4);
    let (x, y) = (ox() + 1, oy() + 1);
    let button = Button::Right;
    let title = event(&mut app, Event::Down { x, y: oy() - 1, button, clicks: 1, mods: Mods::default() });
    assert!(title.copy.is_none() && !title.paste);
    feed(&mut app, b"\x1b[?1002h\x1b[?1006h");
    for input in [
        Event::Down { x, y, button, clicks: 1, mods: Mods::default() },
        Event::Move { x: x + cell().0, y },
        Event::Up { x: x + cell().0, y, button },
    ] {
        let cx = event(&mut app, input);
        assert!(cx.copy.is_none() && !cx.paste);
    }
    assert_eq!(pending(&mut app), b"\x1b[<2;1;1M\x1b[<34;2;1M\x1b[<2;2;1m");
    feed(&mut app, b"\x1b[?1002l");
    assert!(event(&mut app, Event::Down { x, y, button, clicks: 1, mods: Mods::default() }).paste);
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
            mods: Mods::default(),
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
            mods: Mods::default(),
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
    fresh_matches(&mut app, &canvas);
    feed(&mut app, b"\x1b[?1002h\x1b[?1006h");
    event(
        &mut app,
        Event::Down {
            x: ox() + cw,
            y,
            button: Button::Left,
            clicks: 1,
            mods: Mods::default(),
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
    assert_eq!(app.tabs[0].term.grid().history_size(), 5_000);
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
            mods: Mods::default(),
        },
    );
    assert_eq!(app.tabs[0].term.grid().display_offset(), 3);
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
    assert_eq!(app.tabs[0].term.grid().display_offset(), 27);
    event(
        &mut app,
        Event::Key {
            key: Key::Char('x'),
            mods: Mods::default(),
            text: Some("x".into()),
        },
    );
    assert_eq!(app.tabs[0].term.grid().display_offset(), 0);
    assert_eq!(pending(&mut app), b"x");
    feed(&mut app, b"\x1b[?1049h\x1b[?1h");
    event(
        &mut app,
        Event::Wheel {
            x: 0,
            y: oy(),
            lines: 3,
            mods: Mods::default(),
        },
    );
    assert_eq!(pending(&mut app), b"\x1bOB\x1bOB\x1bOB");
}

/// The lines in history that have cells and don't need any: accents of their
/// own and links can't be packed.
fn loose_lines(app: &Terminal) -> usize {
    let grid = app.tab().term.grid();
    let loose: Vec<_> = (grid.topmost_line().0..0).filter(|&y| !grid[Line(y)].is_packed()).collect();
    loose.into_iter().filter(|&y| grid[Line(y)][..].iter().all(|cell| cell.extra.is_none())).count()
}

#[test]
fn history_has_no_cells_until_someone_reads_it_and_reads_as_it_was() {
    let (mut app, mut canvas) = empty(40, 10);
    let line = |i: usize| match i % 5 {
        0 => format!("{i} plain"),
        1 => format!("{i} \x1b[1;31mred \x1b[0;44mon blue\x1b[0m and not"),
        2 => format!("{i} 中文 \x1b[7m宽\x1b[0m"),
        3 => format!("{i} e\u{301} \x1b]8;;http://e.x\x1b\\link\x1b]8;;\x1b\\"),
        _ => format!("{i} {}", "wraps ".repeat(12)),
    };
    let plain = |i: usize| match i % 5 {
        0 => format!("{i} plain"),
        1 => format!("{i} red on blue and not"),
        2 => format!("{i} 中文 宽"),
        3 => format!("{i} e\u{301} link"),
        _ => format!("{i} {}", "wraps ".repeat(12)).trim_end().to_owned(),
    };
    for i in 0..2000 {
        feed(&mut app, format!("{}\r\n", line(i)).as_bytes());
    }
    assert_eq!(loose_lines(&app), 0);
    let all = |app: &mut Terminal| {
        app.tab_mut().select_all();
        let text = app.tab_mut().selected().unwrap();
        assert_eq!(loose_lines(app), 0, "copying unpacks lines only for a while");
        app.tab_mut().term.selection = None;
        text.lines().map(|line| line.trim_end().to_owned()).collect::<Vec<_>>()
    };
    let expected: Vec<_> = (0..2000).map(plain).collect();
    assert_eq!(all(&mut app), expected);

    // Lines in view have cells, and no more than those.
    app.paint(&mut canvas);
    for _ in 0..200 {
        app.tab_mut().scroll(Scroll::Delta(7));
        app.paint(&mut canvas);
        assert!(loose_lines(&app) <= 10);
    }
    fresh_matches(&mut app, &canvas);
    event(&mut app, Event::Key { key: Key::Char('f'), mods: Mods { ctrl: true, shift: true, alt: false }, text: None });
    event(&mut app, Event::Input("\u{37} plain".into()));
    event(&mut app, Event::Key { key: Key::Char('a'), mods: Mods { ctrl: true, shift: false, alt: false }, text: None });
    event(&mut app, Event::Input("5 plain".into()));
    assert_eq!(app.tab_mut().selected().as_deref(), Some("5 plain"));
    assert!(loose_lines(&app) <= 10);
    app.close_search();

    // Another width wraps them anew, and back again.
    for cols in [23, 91, 40] {
        app.tab_mut().resize(Size { rows: 10, cols }).unwrap();
        assert!(loose_lines(&app) <= 10, "{} lines at {cols} columns", loose_lines(&app));
        assert!(all(&mut app).ends_with(&expected[500..]), "{cols} columns");
    }
}

#[test]
fn a_tab_that_is_not_shown_has_no_cells() {
    let (mut app, mut canvas) = empty(40, 10);
    app.tabs.push(Tab::empty(grid_size(app.size.0, app.size.1)));
    let packed = |app: &Terminal, tab: usize| {
        let grid = app.tabs[tab].term.grid();
        (grid.topmost_line().0..10).filter(|&y| grid[Line(y)].is_packed()).count()
    };
    assert_eq!((packed(&app, 0), packed(&app, 1)), (10, 10), "a new screen is blank");
    for i in 0..30 {
        feed(&mut app, format!("\x1b[4{}mline {i}\r\n", i % 8).as_bytes());
    }
    app.paint(&mut canvas);
    assert_eq!((packed(&app, 0), packed(&app, 1)), (21, 10));
    app.select_tab(1);
    assert_eq!(packed(&app, 0), 31);
    app.paint(&mut canvas);
    feed(&mut app, b"\x1b[0mmore\r\n");
    event(&mut app, Event::Wake);
    assert_eq!(packed(&app, 0), 32, "and none after more output");
    app.select_tab(0);
    app.paint(&mut canvas);
    fresh_matches(&mut app, &canvas);
    assert!(text(&app).trim_end().ends_with("line 29\nmore"));
    // A full-screen program comes and goes.
    feed(&mut app, b"\x1b[?1049h\x1b[2J\x1b[Hfull");
    app.paint(&mut canvas);
    assert!(text(&app).starts_with("full"));
    feed(&mut app, b"\x1b[?1049l");
    assert_eq!(packed(&app, 0), 32, "the shell's screen was packed meanwhile");
    app.paint(&mut canvas);
    fresh_matches(&mut app, &canvas);
    assert!(text(&app).trim_end().ends_with("line 29\nmore"));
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
        for (lines, code) in [(-6, 64), (6, 65)] {
            event(
                &mut app,
                Event::Wheel {
                    x: ox() + cw,
                    y: oy() + ch,
                    lines,
                    mods: Mods::default(),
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
        for (lines, code) in [(-3, 64), (3, 65)] {
            event(
                &mut app,
                Event::Wheel {
                    x: ox() + cw,
                    y: oy() + ch,
                    lines,
                    mods: Mods::default(),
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
        window_size(80, 24).0,
        window_size(80, 24).1,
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
        if let Some(fd) = app.fds().first() {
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
        app.tabs[0].term.grid()[Line(0)][Column(0)].fg,
        Color::Named(NamedColor::Red)
    );
    event(
        &mut app,
        Event::Resize {
            width: window_size(100, 30).0,
            height: window_size(100, 30).1,
        },
    );
    event(&mut app, Event::Input("\n".into()));
    pump_until(&mut app, Duration::from_secs(5), |app, cx| {
        cx.close && text(app).contains("30 100")
    });
    assert!(app.fds().is_empty());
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
        let grid = app.tabs[0].term.grid();
        let printed = (grid.history_size() + grid.cursor.point.line.0 as usize) * grid.columns()
            + grid.cursor.point.column.0
            + usize::from(grid.cursor.input_needs_wrap);
        assert!(
            printed - previous <= tab::IO_BUDGET,
            "one event read {} bytes",
            printed - previous
        );
        previous = printed;
        if cx.close {
            assert_eq!(printed, 200000);
        }
        cx.close
    });
    assert_eq!(canvas.take(), []);
    app.paint(&mut canvas);
    assert!(!canvas.take().is_empty());
    fresh_matches(&mut app, &canvas);
}

#[test]
fn synchronized_output_waits_for_its_end_and_schedules_a_deadline() {
    let (mut app, _) = empty(80, 24);
    let mut cx = Context::default();
    app.tabs[0].feed(b"before\x1b[?2026h after", &mut cx);
    assert!(cx.wake_after.is_some());
    assert!(!text(&app).contains("after"));
    app.tabs[0].feed(b"\x1b[?2026l", &mut cx);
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
            window_size(80, 24).0,
            window_size(80, 24).1,
        )
        .unwrap();
        assert_eq!((app.tabs[0].term.columns(), app.tabs[0].term.screen_lines()), (80, 24));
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
        app.tabs[0].input(quit.as_bytes());
        app.tabs[0].flush(&mut Context::default());
        pump_until(&mut app, Duration::from_secs(10), |_, cx| cx.close);
    }
}

#[test]
fn text_styles_cursor_shapes_and_program_colours_draw_the_same_in_parts() {
    let (mut app, mut canvas) = empty(40, 8);
    feed(&mut app, "\x1b[1mbold \x1b[3mboth\x1b[0m \x1b[4:3mcurl\x1b[0m \x1b[9mstruck\x1b[0m \x1b[2mdim\x1b[0m\r\n".as_bytes());
    feed(&mut app, "\x1b[21mdouble\x1b[0m \x1b[4m\x1b[58;2;255;0;0mred line\x1b[0m \x1b]8;;https://example.org\x07link\x1b]8;;\x07".as_bytes());
    app.paint(&mut canvas);
    let ops = canvas.take();
    let styles: Vec<(u8, String)> = ops.iter().filter_map(|op| match op {
        Op::Text { style, text, .. } => Some((*style, text.clone())),
        _ => None,
    }).collect();
    assert!(styles.contains(&(rdui::BOLD, "bold".into())) && styles.contains(&(rdui::BOLD | rdui::ITALIC, "both".into())), "{styles:?}");
    for shape in ["\x1b[4 q", "\x1b[6 q", "\x1b[?25l", "\x1b[?25h", "\x1b[2 q", "\x1b[1;2H", "\x1b]11;#102030\x07x", "\x1b]111\x07y"] {
        feed(&mut app, shape.as_bytes());
        app.paint(&mut canvas);
        fresh_matches(&mut app, &canvas);
    }
    event(&mut app, Event::Focus(false));
    app.paint(&mut canvas);
    fresh_matches(&mut app, &canvas);
}

#[test]
fn search_goes_up_the_history_and_marks_every_match() {
    let (mut app, mut canvas) = empty(40, 10);
    for i in 0..60 {
        feed(&mut app, format!("line {i} a.b\r\n").as_bytes());
    }
    let chord = |c| Event::Key { key: Key::Char(c), mods: Mods { ctrl: true, shift: true, alt: false }, text: None };
    event(&mut app, chord('F'));
    event(&mut app, Event::Input("ine 4".into()));
    let selected = |app: &Terminal| app.tab().term.selection_to_string().unwrap_or_default();
    let row = |app: &Terminal| {
        let range = app.tab().term.selection.as_ref().unwrap().to_range(&app.tab().term).unwrap();
        (range.start.line.0 + app.tab().term.grid().display_offset() as i32) as usize
    };
    assert_eq!(selected(&app), "ine 4");
    assert!(row(&app) >= COVERED, "not under the search bar");
    let line = |app: &Terminal| {
        let range = app.tab().term.selection.as_ref().unwrap().to_range(&app.tab().term).unwrap();
        app.tab().term.bounds_to_string(range.start, alacritty_terminal::index::Point::new(range.start.line, Column(12)))
    };
    assert!(line(&app).starts_with("ine 49"));
    app.paint(&mut canvas);
    press(&mut app, Key::Enter);
    assert!(line(&app).starts_with("ine 48"));
    event(&mut app, Event::Key { key: Key::Enter, mods: Mods { shift: true, ..Mods::default() }, text: None });
    assert!(line(&app).starts_with("ine 49"));
    app.paint(&mut canvas);
    fresh_matches(&mut app, &canvas);
    // Every sign is plain text: "a.b" is no pattern.
    event(&mut app, Event::Key { key: Key::Char('a'), mods: Mods { ctrl: true, ..Mods::default() }, text: None });
    event(&mut app, Event::Input("a.b".into()));
    assert_eq!(selected(&app), "a.b");
    event(&mut app, Event::Input("(".into()));
    assert_eq!(selected(&app), "");
    assert_eq!(app.ime().map(|i| i.1), Some(Purpose::Text));
    press(&mut app, Key::Escape);
    assert!(app.search.is_none() && pending(&mut app).is_empty(), "the shell sees none of it");
    app.paint(&mut canvas);
    fresh_matches(&mut app, &canvas);
}

#[test]
fn links_open_with_ctrl_and_only_for_the_web_and_mail() {
    let (mut app, _) = empty(60, 6);
    feed(&mut app, "see (https://example.org/a_(b)?q=1), or \x1b]8;;file:///etc/passwd\x07this\x1b]8;;\x07.\r\nhttps://example.org/".as_bytes());
    let mods = Mods { ctrl: true, ..Mods::default() };
    let mut click = |col: i32, row: i32, button| {
        let (x, y) = (ox() + col * cell().0 + 2, oy() + row * cell().1 + 2);
        event(&mut app, Event::Down { x, y, button, clicks: 1, mods })
    };
    assert_eq!(click(8, 0, Button::Left).open, [("url".to_string(), "https://example.org/a_(b)?q=1".to_string())]);
    assert_eq!(click(19, 1, Button::Left).open, [("url".to_string(), "https://example.org/".to_string())]);
    assert!(click(42, 0, Button::Left).open.is_empty(), "a local file under a harmless name");
    assert!(click(1, 0, Button::Left).open.is_empty());
    let menu = click(8, 0, Button::Right).menu.unwrap();
    assert_eq!(menu.items[0].label, "Open link");
}

#[test]
fn selections_grow_with_shift_scroll_past_the_edge_and_take_lines_or_blocks() {
    let (mut app, _) = empty(30, 5);
    for i in 0..20 {
        feed(&mut app, format!("row {i} text\r\n").as_bytes());
    }
    let button = Button::Left;
    let at = |col: i32, row: i32| (ox() + col * cell().0 + 1, oy() + row * cell().1 + 1);
    let mut down = |col, row, clicks, mods| {
        let (x, y) = at(col, row);
        event(&mut app, Event::Down { x, y, button, clicks, mods });
        event(&mut app, Event::Up { x, y, button });
        app.tab().term.selection_to_string().unwrap_or_default()
    };
    assert_eq!(down(2, 0, 3, Mods::default()), "row 16 text\n");
    down(0, 0, 1, Mods::default());
    assert_eq!(down(3, 1, 1, Mods { shift: true, ..Mods::default() }), "row 16 text\nrow");
    // Alt selects a rectangle.
    let (x, y) = at(4, 0);
    event(&mut app, Event::Down { x, y, button, clicks: 1, mods: Mods { alt: true, ..Mods::default() } });
    let (x, y) = at(6, 1);
    event(&mut app, Event::Move { x, y });
    assert_eq!(app.tab().term.selection_to_string().as_deref(), Some("16\n17"));
    // Above the grid the history follows, by a timer.
    let cx = event(&mut app, Event::Move { x, y: 1 });
    assert!(cx.wake_after.is_some_and(|w| w <= Duration::from_millis(50)));
    let offset = app.tab().term.grid().display_offset();
    assert!(event(&mut app, Event::Wake).wake_after.is_some());
    assert!(app.tab().term.grid().display_offset() > offset);
    event(&mut app, Event::Up { x, y: 1, button });
    assert!(event(&mut app, Event::Wake).wake_after.is_none());
    // Shift takes the mouse back from a program.
    feed(&mut app, b"\x1b[?1000h\x1b[?1006h");
    let shift = Mods { shift: true, ..Mods::default() };
    event(&mut app, Event::Down { x, y, button, clicks: 1, mods: shift });
    assert!(pending(&mut app).is_empty());
}

#[test]
fn tabs_open_beside_their_shell_and_close_one_by_one() {
    let _guard = PTY_TESTS.lock().unwrap();
    let dir = directory("tabs");
    std::fs::create_dir(dir.join("sub")).unwrap();
    // The login shell here is a script that says where it is.
    let shell = dir.join("shell");
    fs::write(&shell, "#!/bin/sh\nprintf '\\033]0;%s\\007' \"${PWD##*/}\"; read line; exit\n").unwrap();
    fs::set_permissions(&shell, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let mut env = environment(&dir);
    env.retain(|(k, _)| k != "SHELL");
    env.push(("SHELL".into(), shell.clone().into_os_string()));
    let (w, h) = window_size(80, 24);
    let mut app = Terminal::new(&["/bin/sh".into(), "-c".into(), "cd sub; echo ready; read x".into()], &env, &dir, w, h).unwrap();
    let mut canvas = Canvas::new(w, h);
    app.paint(&mut canvas);
    pump_until(&mut app, Duration::from_secs(5), |app, _| text(app).contains("ready"));
    let chord = |c| Event::Key { key: Key::Char(c), mods: Mods { ctrl: true, shift: true, alt: false }, text: None };
    event(&mut app, chord('T'));
    assert_eq!((app.tabs.len(), app.active, app.fds().len()), (2, 1, 2));
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.title() != "sub" {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
        event(&mut app, Event::Wake);
    }
    app.paint(&mut canvas);
    // Another tab: Ctrl+Tab goes round, and a click selects.
    event(&mut app, Event::Key { key: Key::Tab, mods: Mods { ctrl: true, ..Mods::default() }, text: None });
    assert_eq!(app.active, 0);
    app.tabs[1].feed(b"\x07", &mut Context::default());
    event(&mut app, Event::Wake);
    assert_eq!(app.tabs[1].news, News::Bell);
    app.paint(&mut canvas);
    fresh_matches(&mut app, &canvas);
    let click = |app: &mut Terminal, x: i32| {
        let mut cx = event(app, Event::Down { x, y: 15, button: Button::Left, clicks: 1, mods: Mods::default() });
        cx.close |= event(app, Event::Up { x, y: 15, button: Button::Left }).close;
        cx
    };
    click(&mut app, 300);
    assert_eq!((app.active, app.tabs[1].news), (1, News::None));
    // The program tab asks before it ends; the idle shell doesn't.
    assert!(!event(&mut app, Event::Close).close);
    assert!(matches!(app.dialog, Some((_, Ask::CloseWindow))));
    press(&mut app, Key::Escape);
    event(&mut app, chord('W'));
    assert_eq!((app.tabs.len(), app.active), (1, 0));
    let cx = event(&mut app, chord('W'));
    assert!(!cx.close && matches!(app.dialog, Some((_, Ask::CloseTab(0)))));
    assert!(event(&mut app, Event::Key { key: Key::Enter, mods: Mods::default(), text: None }).close);
}

#[test]
fn the_scroll_bar_reaches_the_first_line_and_clearing_forgets_it() {
    let (mut app, mut canvas) = empty(30, 5);
    for i in 0..100 {
        feed(&mut app, format!("{i}\r\n").as_bytes());
    }
    app.paint(&mut canvas);
    let x = canvas.size().0 - 5;
    let button = Button::Left;
    let bottom = canvas.size().1 - 12;
    event(&mut app, Event::Down { x, y: bottom, button, clicks: 1, mods: Mods::default() });
    event(&mut app, Event::Move { x, y: 0 });
    event(&mut app, Event::Up { x, y: 0, button });
    assert_eq!(app.tab().term.grid().display_offset(), app.tab().term.grid().history_size());
    app.paint(&mut canvas);
    fresh_matches(&mut app, &canvas);
    event(&mut app, Event::Key { key: Key::Char('k'), mods: Mods { ctrl: true, shift: true, alt: false }, text: None });
    assert_eq!(app.tab().term.grid().history_size(), 0);
    app.paint(&mut canvas);
    fresh_matches(&mut app, &canvas);
}
