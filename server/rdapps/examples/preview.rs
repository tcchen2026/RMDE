// SPDX-License-Identifier: Apache-2.0
//! Paints desktops of the built-in apps to PPM files, to review the look.
//! The apps are real and the desktop client's own code composes them, so
//! this is what a viewer shows, flat and with glass:
//! `cargo run --example preview -- <out dir> <folder with a guide.md>`.
#[path = "../../../clients/desktop/core/src/compose.rs"]
#[allow(dead_code)]
mod compose;

use rdapps::shell::{self, AppMenu, Confirm, Desktop, Launcher, Shared, ShellWindow, StartMenu, Switcher, Taskbar, Toast, WindowMenu};
use rdapps::{files::Files, notepad::Notepad, terminal::{self, Terminal}};
use rdproto::{scene::Glass, tile::{self, PixelFormat}};
use rdui::{App, Button, Canvas, Context, Event, Key, Mods};
use std::{cell::RefCell, path::Path, rc::Rc, time::Duration};

const SIZE: (i32, i32) = (1360, 860);

struct Window {
    bounds: compose::Bounds,
    glass: Glass,
    alpha: bool,
    chrome: Option<compose::Chrome>,
    bgra: Vec<u8>,
}

impl compose::Layer for Window {
    fn bounds(&self) -> compose::Bounds {
        self.bounds
    }
    fn alpha(&self) -> bool {
        self.alpha
    }
    fn glass(&self) -> Glass {
        self.glass
    }
    fn chrome(&self) -> Option<compose::Chrome> {
        self.chrome
    }
    fn pixels(&self) -> &[u8] {
        &self.bgra
    }
}

/// Lays an app out, sends it some events, and takes its pixels. `active`
/// is None for one that doesn't float: the taskbar.
fn window(app: &mut dyn App, (x, y): (i32, i32), (w, h): (i32, i32), glass: bool, active: Option<bool>, events: &[Event]) -> Window {
    let mut canvas = Canvas::with_glass(w, h, if glass { app.glass() } else { Glass::None });
    let mut cx = Context::default();
    let first = [Event::Resize { width: w, height: h }, Event::Focus(active != Some(false))];
    for event in first.iter().chain(events) {
        app.event(event, &mut cx);
        app.paint(&mut canvas);
    }
    let bounds = (x, y, x + w, y + h);
    Window {
        bounds,
        glass: canvas.glass(),
        alpha: canvas.alpha(),
        chrome: active.map(|active| compose::Chrome { outline: bounds, active, base: true }),
        bgra: tile::expand(canvas.raw(), canvas.alpha(), PixelFormat::Rgb565),
    }
}

fn save(path: &str, windows: &[Window]) {
    let (w, h) = SIZE;
    let mut bgra = vec![0; (w * h * 4) as usize];
    let mut target = compose::Target { out: &mut bgra, x: 0, y: 0, stride: w as usize * 4 };
    compose::paint(&windows.iter().collect::<Vec<_>>(), &compose::wallpaper(w, h), &mut target, (0, 0, w, h));
    let mut ppm = format!("P6\n{w} {h}\n255\n").into_bytes();
    ppm.extend(bgra.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]));
    std::fs::write(path, ppm).unwrap();
}

/// Three windows and a few apps.
fn desktop() -> Shared {
    let window = |key, title: &str, app_id: &str| ShellWindow {
        key, title: title.into(), app_id: app_id.into(), focused: key == 1, minimized: false, maximized: false, responding: key != 4,
    };
    let app = |id: &str, name: &str, generic: &str, categories: &str| Launcher {
        id: id.into(),
        name: name.into(),
        generic: generic.into(),
        keywords: String::new(),
        category: if id.starts_with("builtin:") { shell::BUILTIN_CATEGORY } else { shell::category(categories) }.into(),
        icon: shell::icon(categories),
        class: String::new(),
    };
    Rc::new(RefCell::new(Desktop {
        windows: vec![
            window(1, "Files", "builtin:files"),
            window(2, "guide.md — Notepad", "builtin:notepad"),
            window(3, "bear@host: ~", "builtin:terminal"),
            window(4, "Inbox — Mozilla Thunderbird", "thunderbird"),
        ],
        apps: vec![
            app("builtin:terminal", "Terminal", "", "TerminalEmulator;"),
            app("builtin:notepad", "Notepad", "Text editor", "TextEditor;"),
            app("builtin:files", "Files", "File manager", "FileManager;"),
            app("firefox.desktop", "Firefox", "Web Browser", "Network;WebBrowser;"),
            app("code.desktop", "Visual Studio Code", "Text Editor", "Development;IDE;"),
            app("gimp.desktop", "GIMP", "Image Editor", "Graphics;"),
            app("vlc.desktop", "VLC media player", "Media player", "AudioVideo;"),
            app("writer.desktop", "LibreOffice Writer", "Word Processor", "Office;"),
            app("settings.desktop", "Settings", "", "Settings;"),
        ],
        rtt_ms: Some(42),
        actions: vec![],
        switch: Some(1),
        pinned: ["firefox.desktop", "builtin:files", "builtin:terminal"].map(String::from).to_vec(),
    }))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [out, folder] = &args[..] else {
        panic!("usage: preview <out dir> <folder>");
    };
    let (out, folder, (w, h)) = (Path::new(out), Path::new(folder), SIZE);
    let down = Event::Key { key: Key::Down, mods: Mods::default(), text: None };
    let bar = Taskbar::height();
    for (name, glass) in [("flat", false), ("glass", true)] {
        let path = |picture: &str| out.join(format!("{picture}-{name}.ppm")).to_string_lossy().into_owned();
        let desktop = desktop();
        let size = terminal::window_size(92, 26);
        let env = [("TERM".into(), "xterm-256color".into()), ("PATH".into(), "/usr/bin:/bin".into())];
        let script = ["/bin/sh", "-c", "ls -la --color=always; exec sleep 9"].map(std::ffi::OsString::from);
        let mut terminal = Terminal::new(&script, &env, folder, size.0, size.1).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let mut windows = vec![
            window(&mut terminal, (40, 36), size, glass, Some(false), &[Event::Readable]),
            window(&mut Notepad::new(Some(&folder.join("guide.md"))), (610, 90), (720, 470), glass, Some(false), &[]),
            window(&mut Files::new(folder), (240, 290), (820, 480), glass, Some(true), &[down.clone(), down.clone()]),
            window(&mut Taskbar::new(desktop.clone()), (0, h - bar), (w, bar), glass, None, &[Event::Move { x: 80, y: 20 }]),
        ];
        let apps = windows.len();
        let popup = |app: &mut dyn App, at, size| window(app, at, size, glass, Some(true), &[]);
        let mut toast = Toast::new("warning", "xterm needs Xwayland, which isn't installed on this computer.");
        let size = toast.size();
        windows.push(popup(&mut toast, (w - size.0 - 16, 16), size));
        save(&path("desktop"), &windows);

        windows.truncate(apps);
        let size = StartMenu::size();
        windows.push(popup(&mut StartMenu::new(desktop.clone()), (8, h - bar - size.1 - 8), size));
        let mut menu = WindowMenu::new(desktop.clone(), 1).unwrap();
        let size = menu.size();
        windows.push(popup(&mut menu, (700, h - bar - size.1 - 6), size));
        save(&path("start"), &windows);

        windows.truncate(apps);
        let mut confirm = Confirm::new(desktop.clone());
        let size = confirm.size();
        windows.push(popup(&mut confirm, ((w - size.0) / 2, 120), size));
        let size = Switcher::size(4, h);
        windows.push(popup(&mut Switcher::new(desktop.clone()), ((w - size.0) / 2, 380), size));
        // Files' own menu.
        let (mut files, mut cx) = (Files::new(folder), Context::default());
        files.event(&Event::Resize { width: 820, height: 480 }, &mut cx);
        files.paint(&mut Canvas::new(820, 480));
        files.event(&Event::Down { x: 300, y: 200, button: Button::Right, clicks: 1, mods: Mods::default() }, &mut cx);
        let items = cx.menu.expect("a menu").items;
        let mut menu = AppMenu::new(desktop, 1, items, if glass { Glass::Light } else { Glass::None });
        let size = menu.size();
        windows.push(window(&mut menu, (40, 300), size, glass, Some(true), &[Event::Move { x: 60, y: 60 }]));
        save(&path("panels"), &windows);
    }
}
