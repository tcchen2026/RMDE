// SPDX-License-Identifier: Apache-2.0
//! draw-v1: DRAW frames from rdui canvases give the host's pixels exactly.
use super::data;
use crate::{
    model::{Applied, Model},
    protocol as wire, tile,
};
use rdproto::draw::{self, Draw, Op};
use rdproto::{color, tile::PixelFormat};
use rdui::widgets::{bar_height, Column, Dialog, Editor, List, Menu, StatusBar, TitleBar, Toolbar};
use rdui::{Canvas, Context, Event, Key, Mods, Rect};
use serde_json::json;

const TOKEN: &str = "0123456789abcdef0123456789abcdef";

/// A model after WELCOME with `extensions`, on a 1920x1080 desktop.
pub(super) fn welcomed(extensions: &[&str]) -> Model {
    let welcome = data::welcome();
    let mut value: serde_json::Value = serde_json::from_slice(&welcome[16..]).unwrap();
    value["extensions"] = json!(extensions);
    value["width"] = json!(1920);
    value["height"] = json!(1080);
    if extensions.contains(&"lanes-v1") {
        value["lane_token"] = json!(TOKEN);
    }
    let mut model = Model::default();
    let payload = value.to_string().into_bytes();
    let packet = wire::Packet {
        kind: wire::WELCOME,
        seq: 0,
        payload,
    };
    assert_eq!(model.apply(packet).unwrap(), Applied::Welcome);
    model
}

pub(super) fn packet(kind: u8, seq: u32, payload: Vec<u8>) -> wire::Packet {
    wire::Packet { kind, seq, payload }
}

pub(super) fn scene(revision: u32, entries: &[data::Entry]) -> Vec<u8> {
    data::scene(0, revision, entries)[16..].to_vec()
}

fn tile(id: u32, epoch: u32, r: Rect, raw: &[u8], base: Option<&[u8]>) -> Vec<u8> {
    let (format, bytes) = tile::encode(raw, base, raw.len() / (r.w * r.h) as usize).unwrap();
    let [x, y, w, h] = [r.x, r.y, r.w, r.h].map(|v| v as u16);
    data::tile(id, epoch, x, y, w, h, format, &bytes)[16..].to_vec()
}

/// A tile that decodes only against the cell's base.
fn xor_tile(r: Rect, delta: &[u8]) -> Vec<u8> {
    let [x, y, w, h] = [r.x, r.y, r.w, r.h].map(|v| v as u16);
    data::tile(1, 1, x, y, w, h, 2, delta)[16..].to_vec()
}

fn fill(x: u16, y: u16, w: u16, h: u16, color: u8, alpha: u8) -> Op {
    let [r, g, b] = color::expand332(color);
    Op::Fill {
        x,
        y,
        w,
        h,
        color: color::rgb(r, g, b),
        alpha,
    }
}

fn encode(window: u32, epoch: u32, ops: Vec<Op>) -> Vec<u8> {
    Draw { window, epoch, ops }.encode(PixelFormat::Rgb332).unwrap()
}

/// The first difference, rather than a dump of two large buffers.
fn same(actual: &[u8], expected: &[u8], what: &str) {
    assert_eq!(actual.len(), expected.len(), "{what}: length");
    if let Some(i) = actual.iter().zip(expected).position(|(a, b)| a != b) {
        panic!(
            "{what}: byte {i} is {} instead of {}",
            actual[i], expected[i]
        );
    }
}

/// The 64x32 cells of a width x height window, edge cells clipped.
fn cells(width: i32, height: i32) -> impl Iterator<Item = Rect> {
    (0..height).step_by(32).flat_map(move |y| {
        (0..width)
            .step_by(64)
            .map(move |x| Rect::new(x, y, 64.min(width - x), 32.min(height - y)))
    })
}

fn crop(raw: &[u8], width: i32, r: Rect, step: usize) -> Vec<u8> {
    (r.y..r.y + r.h)
        .flat_map(|y| &raw[(y * width + r.x) as usize * step..(y * width + r.x + r.w) as usize * step])
        .copied()
        .collect()
}

/// A built-in window as the host keeps it: the canvas, and the pixels the
/// client holds (its XOR bases).
struct HostWindow {
    id: u32,
    x: i32,
    canvas: Canvas,
    base: Vec<u8>,
    sent: Vec<bool>,
}

impl HostWindow {
    fn new(id: u32, x: i32, width: i32, height: i32, format: PixelFormat) -> Self {
        let cells = cells(width, height).count();
        let base = vec![0; (width * height) as usize * format.bytes_per_pixel(false)];
        Self {
            id,
            x,
            canvas: Canvas::new(width, height),
            base,
            sent: vec![false; cells],
        }
    }

    fn entry(&self) -> data::Entry {
        let (w, h) = self.canvas.size();
        (self.id, 1, self.x, 0, w as u16, h as u16, 0)
    }
}

/// The host's side of the stream, on the control lane.
struct Host {
    model: Model,
    seq: u32,
    draws: usize,
    ops: Vec<Op>,
}

impl Host {
    fn media(&mut self, kind: u8, payload: Vec<u8>) {
        self.seq += 1;
        let applied = self.model.apply(packet(kind, self.seq, payload)).unwrap();
        assert_eq!(applied, Applied::Media(self.seq));
    }

    /// Sends what changed since the last call, as the host would: DRAW when
    /// only commands changed the canvas; tiles for every changed cell when
    /// pixels changed too, since commands may have drawn over them.
    fn sync(&mut self, w: &mut HostWindow) {
        let (ops, dirty) = w.canvas.take();
        let (width, height) = w.canvas.size();
        let format = self.model.profile.pixel_format();
        let step = format.bytes_per_pixel(false);
        let converted: Vec<u8> = match format {
            PixelFormat::Rgb332 => w.canvas.raw().chunks_exact(2)
                .map(|p| color::rgb332(u16::from_le_bytes([p[0], p[1]]))).collect(),
            PixelFormat::Rgb565 => w.canvas.raw().to_vec(),
        };
        match dirty {
            None => {
                let mut batch: Vec<Op> = Vec::new();
                let mut size = 10;
                for op in ops {
                    self.ops.push(op.clone());
                    if batch.len() == 1024 || size + draw::size(&op, format) > wire::MAX_PAYLOAD {
                        self.media(draw::KIND, Draw { window: w.id, epoch: 1, ops: std::mem::take(&mut batch) }.encode(format).unwrap());
                        self.draws += 1;
                        size = 10;
                    }
                    size += draw::size(&op, format);
                    batch.push(op);
                }
                if !batch.is_empty() {
                    self.media(draw::KIND, Draw { window: w.id, epoch: 1, ops: batch }.encode(format).unwrap());
                    self.draws += 1;
                }
            }
            Some(dirty) => {
                for (i, cell) in cells(width, height).enumerate() {
                    let raw = crop(&converted, width, cell, step);
                    let old = crop(&w.base, width, cell, step);
                    if cell.intersect(dirty).is_none() && raw == old {
                        continue;
                    }
                    let base = w.sent[i].then_some(old.as_slice());
                    self.media(wire::WINDOW_TILE, tile(w.id, 1, cell, &raw, base));
                    w.sent[i] = true;
                }
            }
        }
        w.base = converted.clone();
        same(
            &self.model.windows[&w.id].raw,
            &converted,
            "canonical bytes",
        );
        // Composition after the damage matches the canvas too.
        let expected = tile::expand(&converted, false, format);
        let row = width as usize * 4;
        self.model
            .frame(|f| {
                for y in 0..height as usize {
                    let at = y * f.stride + w.x as usize * 4;
                    same(
                        &f.bgra[at..at + row],
                        &expected[y * row..(y + 1) * row],
                        "composed row",
                    );
                }
            })
            .unwrap();
    }
}

fn key(key: Key) -> Event {
    Event::Key {
        key,
        mods: Mods::default(),
        text: None,
    }
}

fn typed(text: &str) -> Event {
    let key = Key::Char(text.chars().next().unwrap());
    Event::Key {
        key,
        mods: Mods::default(),
        text: Some(text.into()),
    }
}

fn notepad(host: &mut Host, w: &mut HostWindow) {
    let (width, height) = w.canvas.size();
    let bar = bar_height();
    let c = &mut w.canvas;
    let mut title = TitleBar::new("notes.txt — Notepad");
    title.layout(width, height);
    title.paint(c);
    let mut tools = Toolbar::new(&["Open", "Save", "Save as", "Find"]);
    tools.place(Rect::new(0, bar, width, bar));
    tools.paint(c);
    let mut text = "VibeOffice Mono, 8x17 cells.\n\tTabs line up at eight cells.\n中文、日本語、한국어 take two cells each.\n┌──────┬──────┐\n│ box  │ draw │\n└──────┴──────┘\nThe quick brown fox jumps over the lazy dog.".to_string();
    for i in 1..=60 {
        text += &format!("\nline {i}: ─┼─ 世界 {}", "▒".repeat(i % 7));
    }
    let mut editor = Editor::new(&text);
    editor.place(Rect::new(0, 2 * bar, width, height - 3 * bar));
    editor.set_focused(true);
    editor.paint(c);
    let mut status = StatusBar::new();
    status.place(Rect::new(0, height - bar, width, bar));
    status.set("Ln 1, Col 1   UTF-8   LF");
    status.paint(c);
    host.sync(w);

    let mut cx = Context::default();
    let shift = Mods {
        shift: true,
        ..Mods::default()
    };
    let mut step = |host: &mut Host, w: &mut HostWindow, events: &[Event]| {
        for e in events {
            editor.event(e, &mut cx);
        }
        editor.paint(&mut w.canvas);
        let (line, column) = editor.position();
        status.set(&format!("Ln {line}, Col {column}   UTF-8   LF"));
        status.paint(&mut w.canvas);
        host.sync(w);
    };
    // Select a line, then type over it: Latin, CJK and box drawing.
    step(
        host,
        w,
        &[
            key(Key::Down),
            Event::Key {
                key: Key::End,
                mods: shift,
                text: None,
            },
        ],
    );
    step(host, w, &["H", "i", " ", "中", "─", "┼"].map(typed));
    step(
        host,
        w,
        &[
            Event::Input("한국어 ▒".into()),
            key(Key::Enter),
            key(Key::Backspace),
        ],
    );
    // Line by line to the bottom (COPY and a line), then a page and the wheel.
    for _ in 0..30 {
        step(host, w, &[key(Key::Down)]);
    }
    step(host, w, &[key(Key::PageDown)]);
    step(
        host,
        w,
        &[Event::Wheel {
            x: 100,
            y: 100,
            lines: -2,
        }],
    );
    step(host, w, &[key(Key::PageUp), key(Key::Up)]);
    // A long line scrolls sideways: the whole view repaints.
    step(host, w, &[Event::Input("x".repeat(100))]);
    step(host, w, &[key(Key::Home)]);
    // An icon goes as tiles, XOR against what DRAW left there; a scroll
    // then copies the cells they set.
    let icon = Rect::new(300, 2 * bar + 3 * rdui::cell().1 + 2, 13, 11);
    w.canvas.pixels(icon, &[0x1C; 13 * 11]);
    host.sync(w);
    let wheel = Event::Wheel {
        x: 100,
        y: 100,
        lines: 1,
    };
    step(host, w, &[wheel]);
    title.set_title("*notes.txt — Notepad ▒");
    title.paint(&mut w.canvas);
    host.sync(w);
    // A dialog over the editor, and focus moving across its buttons.
    let mut dialog = Dialog::new(
        "Notepad",
        "Save changes to notes.txt before closing?",
        None,
        &["Save", "Don't save", "Cancel"],
    );
    dialog.layout(Rect::new(0, 0, width, height));
    dialog.paint(&mut w.canvas);
    host.sync(w);
    for _ in 0..3 {
        dialog.event(&key(Key::Tab), &mut cx);
        dialog.paint(&mut w.canvas);
        host.sync(w);
    }
}

fn files(host: &mut Host, w: &mut HostWindow) {
    let (width, height) = w.canvas.size();
    let bar = bar_height();
    let c = &mut w.canvas;
    let mut title = TitleBar::new("/home/bear — Files");
    title.layout(width, height);
    title.paint(c);
    let mut list = List::new(vec![
        Column {
            title: "Name".into(),
            width: 0,
            right: false,
        },
        Column {
            title: "Size".into(),
            width: 9,
            right: true,
        },
        Column {
            title: "Modified".into(),
            width: 16,
            right: false,
        },
    ]);
    list.place(Rect::new(0, bar, width, height - 2 * bar));
    let mut names = vec!["..".to_string(), "Documents/".into(), "照片.jpg".into()];
    names.extend(
        (0..80).map(|i| format!("file {i:02} ┼ 文件 with a long name that will not fit.txt")),
    );
    let rows = names.iter().enumerate().map(|(i, n)| {
        vec![
            n.clone(),
            format!("{} KB", i * 37),
            "2026-10-27 09:14".into(),
        ]
    });
    list.set_rows(rows.collect());
    list.set_focused(true);
    list.paint(c);
    let mut status = StatusBar::new();
    status.place(Rect::new(0, height - bar, width, bar));
    status.set("Copying photos: 120 of 340 files    Esc cancels");
    status.set_progress(Some(0.35));
    status.paint(c);
    host.sync(w);

    for i in 0..40 {
        list.event(&key(Key::Down));
        list.paint(&mut w.canvas);
        status.set_progress(Some(0.35 + f64::from(i) / 80.0));
        status.paint(&mut w.canvas);
        host.sync(w);
    }
    for k in [Key::PageDown, Key::PageUp, Key::End, Key::Home] {
        list.event(&key(k));
        list.paint(&mut w.canvas);
        host.sync(w);
    }
    list.event(&Event::Wheel {
        x: 50,
        y: 100,
        lines: 3,
    });
    list.paint(&mut w.canvas);
    host.sync(w);
    let mut menu = Menu::new(&[
        ("Open", "Enter"),
        ("-", ""),
        ("Rename", "F2"),
        ("Delete", "Del"),
        ("New folder", "Ctrl+Shift+N"),
    ]);
    menu.open_at(120, 3 * bar + 10, Rect::new(0, 0, width, height));
    menu.paint(&mut w.canvas);
    host.sync(w);
    for _ in 0..2 {
        menu.event(&key(Key::Down));
        menu.paint(&mut w.canvas);
        host.sync(w);
    }
}

/// An odd size, so ops clip at partial edge cells.
fn small(host: &mut Host, w: &mut HostWindow) {
    let (width, height) = w.canvas.size();
    let mut text = String::new();
    for i in 0..40 {
        text += &format!("{i:>3} │ {}\n", "あいう─".repeat(i % 9));
    }
    let mut editor = Editor::new(&text);
    editor.place(Rect::new(0, 0, width, height));
    editor.set_focused(true);
    editor.paint(&mut w.canvas);
    host.sync(w);
    let mut cx = Context::default();
    for e in [
        key(Key::PageDown),
        key(Key::Down),
        key(Key::End),
        key(Key::Down),
        typed("終"),
        key(Key::Home),
    ] {
        editor.event(&e, &mut cx);
        editor.paint(&mut w.canvas);
        host.sync(w);
    }
}

#[test]
fn draw_frames_from_rdui_canvases_give_the_hosts_pixels() {
    for profile in [wire::Profile::Low, wire::Profile::Medium] {
        let mut host = Host {
            model: welcomed(&["draw-v1"]),
            seq: 0,
            draws: 0,
            ops: Vec::new(),
        };
        host.model.profile = profile;
        let format = profile.pixel_format();
        assert!(host.model.draw);
        let mut windows = [
            HostWindow::new(1, 0, 640, 400, format),
            HostWindow::new(2, 640, 640, 400, format),
            HostWindow::new(3, 1280, 333, 211, format),
        ];
        let entries: Vec<_> = windows.iter().map(HostWindow::entry).collect();
        host.media(wire::SCENE, scene(1, &entries));
        let [a, b, c] = &mut windows;
        notepad(&mut host, a);
        files(&mut host, b);
        small(&mut host, c);
        let texts: String = host
            .ops
            .iter()
            .filter_map(|op| match op {
                Op::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let copies = host
            .ops
            .iter()
            .filter(|op| matches!(op, Op::Copy { .. }))
            .count();
        assert!(copies >= 40, "{copies} copies");
        for c in ['中', '한', '┼', '▒', 'あ', '終'] {
            assert!(texts.contains(c), "{c}");
        }
        assert!(host.draws >= 80, "{} DRAW frames", host.draws);
        assert_eq!(u64::from(host.seq), host.model.media_frames);
    }
}

/// One 100x40 window (2x2 cells, the right and bottom ones partial), with
/// its first tile sent.
fn one_window(extensions: &[&str]) -> Model {
    let mut model = welcomed(extensions);
    model
        .apply(packet(
            wire::SCENE,
            1,
            scene(1, &[(1, 1, 0, 0, 100, 40, 0)]),
        ))
        .unwrap();
    let cell = Rect::new(0, 0, 64, 32);
    model
        .apply(packet(
            wire::WINDOW_TILE,
            2,
            tile(1, 1, cell, &[0x49; 2048], None),
        ))
        .unwrap();
    model
}

#[test]
fn malformed_draw_is_rejected_without_change() {
    let ops = vec![
        fill(0, 0, 10, 10, 0xE0, 255),
        Op::Text {
            x: 2,
            y: 2,
            color: 0,
            alpha: 255,
            text: "ok 中".into(),
        },
    ];
    let good = encode(1, 1, ops.clone());
    let mut model = one_window(&["draw-v1"]);
    let before = model.clone();
    let mut cases = vec![
        ("unknown window", encode(9, 1, ops.clone()), 3),
        ("wrong epoch", encode(1, 2, ops.clone()), 3),
        ("zero window", encode(0, 1, ops.clone()), 3),
        ("truncated", good[..good.len() - 1].to_vec(), 3),
        ("trailing byte", [&good[..], &[0]].concat(), 3),
        ("short header", good[..9].to_vec(), 3),
        ("sequence gap", good.clone(), 4),
    ];
    // The first op is valid: nothing applies unless the whole DRAW does.
    let mut unknown = good.clone();
    unknown[10 + draw::size(&ops[0], PixelFormat::Rgb332)] = 9;
    cases.push(("unknown op", unknown, 3));
    let mut utf8 = good.clone();
    let last = utf8.len() - 1;
    utf8[last] = 0xFF;
    cases.push(("invalid UTF-8", utf8, 3));
    let mut empty = encode(1, 1, vec![fill(0, 0, 1, 1, 0, 0)]);
    empty[10 + 5..10 + 7].copy_from_slice(&[0, 0]);
    cases.push(("empty FILL", empty, 3));
    for (name, payload, seq) in cases {
        let error = model.apply(packet(draw::KIND, seq, payload)).unwrap_err();
        assert!(!error.is_empty(), "{name}");
        assert_eq!(model, before, "{name}");
    }
    assert_eq!(
        model.apply(packet(draw::KIND, 3, good.clone())).unwrap(),
        Applied::Media(3)
    );
    assert_ne!(model, before);

    // Without draw-v1, on control and on a screen lane.
    let mut model = one_window(&["lanes-v1"]);
    let before = model.clone();
    assert!(model
        .apply(packet(draw::KIND, 3, good.clone()))
        .unwrap_err()
        .contains("draw-v1"));
    assert!(model.apply_lane(1, packet(draw::KIND, 1, good)).is_err());
    assert_eq!(model, before);
}

#[test]
fn draw_sets_the_xor_base_of_cells_it_writes_whole() {
    let mut model = one_window(&["draw-v1"]);
    // Cell (1, 1) is the 36x8 corner; cell (0, 1) gets only part of a fill.
    let ops = vec![
        fill(64, 32, 36, 8, 0xE0, 255),
        fill(0, 32, 10, 8, 0x03, 255),
        fill(64, 0, 36, 32, 0x1C, 255),
    ];
    assert_eq!(
        model
            .apply(packet(draw::KIND, 3, encode(1, 1, ops)))
            .unwrap(),
        Applied::Media(3)
    );
    let (corner, right) = (Rect::new(64, 32, 36, 8), Rect::new(64, 0, 36, 32));
    model
        .apply(packet(wire::WINDOW_TILE, 4, xor_tile(corner, &[0x01; 288])))
        .unwrap();
    model
        .apply(packet(wire::WINDOW_TILE, 5, xor_tile(right, &[0x1D; 1152])))
        .unwrap();
    let raw = &model.windows[&1].raw;
    assert_eq!(
        (raw[32 * 100 + 64], raw[100 + 64], raw[32 * 100 + 9]),
        (0xE1, 1, 0x03)
    );
    // Its untouched pixels keep the placeholder, and it has no XOR base.
    model
        .frame(|f| {
            let pixel = |x: usize, y: usize| &f.bgra[y * f.stride + x * 4..][..4];
            assert_eq!(pixel(9, 39), [255, 0, 0, 255]);
            assert_eq!(pixel(10, 39), [224, 224, 224, 255]);
            assert_eq!(pixel(70, 35), [85, 0, 255, 255]);
        })
        .unwrap();
    let before = model.clone();
    let bad = xor_tile(Rect::new(0, 32, 64, 8), &[0; 512]);
    assert!(model
        .apply(packet(wire::WINDOW_TILE, 6, bad))
        .unwrap_err()
        .contains("base"));
    assert_eq!(model, before);
}

#[test]
fn draw_on_alpha_windows_writes_colour_and_alpha_pairs() {
    let mut model = welcomed(&["draw-v1"]);
    model
        .apply(packet(wire::SCENE, 1, scene(1, &[(1, 1, 0, 0, 64, 32, 1)])))
        .unwrap();
    let ops = vec![
        fill(0, 0, 64, 32, 0xFF, 128),
        Op::Copy {
            x: 0,
            y: 0,
            w: 20,
            h: 20,
            dx: 30,
            dy: 5,
        },
        Op::Text {
            x: -3,
            y: 20,
            color: 0xE0,
            alpha: 255,
            text: "a中\u{0E01}".into(),
        },
    ];
    model
        .apply(packet(draw::KIND, 2, encode(1, 1, ops.clone())))
        .unwrap();
    let mut expected = vec![0; 64 * 32 * 2];
    let mut surface = rddraw::Surface {
        width: 64,
        height: 32,
        alpha: true,
        format: PixelFormat::Rgb332,
        raw: &mut expected,
    };
    for op in &ops {
        surface.apply(op);
    }
    same(&model.windows[&1].raw, &expected, "alpha window");
    assert_eq!(model.windows[&1].raw[..2], [0xFF, 128]);
}

fn lane_draw(model: &mut Model, seq: u32, id: u32, epoch: u32, color: u8) -> Vec<(u32, u32)> {
    let ops = vec![fill(0, 0, 8, 8, color, 255)];
    model
        .apply_lane(1, packet(draw::KIND, seq, encode(id, epoch, ops)))
        .unwrap();
    model.lane_acks()
}

#[test]
fn draw_on_a_screen_lane_waits_for_its_scene_and_is_acknowledged_like_tiles() {
    let mut model = welcomed(&["lanes-v1", "draw-v1"]);
    let cell = Rect::new(0, 0, 64, 32);
    // A replacement tile and a DRAW over it, both ahead of their SCENE.
    model
        .apply_lane(
            1,
            packet(wire::WINDOW_TILE, 1, tile(1, 1, cell, &[0x49; 2048], None)),
        )
        .unwrap();
    assert_eq!(lane_draw(&mut model, 2, 1, 1, 0xE0), []);
    assert!(model.windows.is_empty());
    model
        .apply(packet(wire::SCENE, 1, scene(1, &[(1, 1, 0, 0, 64, 32, 0)])))
        .unwrap();
    assert_eq!(model.lane_acks(), [(1, 2)]);
    let raw = &model.windows[&1].raw;
    assert_eq!((raw[0], raw[7 * 64 + 7], raw[8]), (0xE0, 0xE0, 0x49));
    // Applied in place now; on control it is media like a tile.
    assert_eq!(lane_draw(&mut model, 3, 1, 1, 0x1C), [(1, 3)]);
    assert_eq!(model.windows[&1].raw[0], 0x1C);
    let control = encode(1, 1, vec![fill(8, 0, 8, 8, 0x03, 255)]);
    assert_eq!(
        model.apply(packet(draw::KIND, 2, control)).unwrap(),
        Applied::Media(2)
    );
    assert_eq!(model.windows[&1].raw[8], 0x03);
    assert_eq!(model.media_frames, 5);
    // A newer epoch waits; an older one, or a destroyed window, is dropped
    // but acknowledged.
    assert_eq!(lane_draw(&mut model, 4, 1, 2, 0xFF), []);
    model
        .apply(packet(wire::SCENE, 3, scene(2, &[(1, 2, 0, 0, 64, 32, 0)])))
        .unwrap();
    assert_eq!(model.lane_acks(), [(1, 4)]);
    assert_eq!(
        model.windows[&1].raw[..9],
        [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0]
    );
    let before = model.windows.clone();
    assert_eq!(lane_draw(&mut model, 5, 1, 1, 0x1C), [(1, 5)]);
    assert_eq!(model.windows, before);
    model.apply(packet(wire::SCENE, 4, scene(3, &[]))).unwrap();
    assert_eq!(lane_draw(&mut model, 6, 1, 2, 0x1C), [(1, 6)]);
    assert!(model.windows.is_empty());
    model
        .snapshot(|f| assert_eq!(*f.media_sequences, [(0, 4), (1, 6)].into_iter().collect()))
        .unwrap();
    // A malformed DRAW is the host's bug on a lane too.
    assert!(model
        .apply_lane(1, packet(draw::KIND, 7, vec![0; 9]))
        .unwrap_err()
        .contains("DRAW"));
}
