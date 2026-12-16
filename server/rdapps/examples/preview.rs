// SPDX-License-Identifier: Apache-2.0
//! Paints the built-in apps and the shell to PPM files, to review them, in
//! the 16-bit colours the medium profile shows:
//! `cargo run --example preview -- <out dir> <file to open> <folder>`.
use rdapps::shell::{self, Confirm, Desktop, Launcher, ShellWindow, StartMenu, Switcher, Taskbar, Toast, WindowMenu};
use rdapps::{files::Files, notepad::Notepad};
use rdui::{App, Canvas, Context, Event};
use std::path::Path;

fn paint(app: &mut dyn App, path: &str) {
    paint_at(app, (720, 450), path);
}

fn paint_at(app: &mut dyn App, (w, h): (i32, i32), path: &str) {
    let mut c = Canvas::new(w, h);
    app.event(&Event::Resize { width: w, height: h }, &mut Context::default());
    app.paint(&mut c);
    let ppm = c.to_ppm();
    std::fs::write(path, ppm).unwrap();
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [out, file, folder] = &args[..] else {
        panic!("usage: preview <out dir> <file> <folder>");
    };
    paint(&mut Notepad::new(Some(Path::new(file))), &format!("{out}/notepad.ppm"));
    paint(&mut Files::new(Path::new(folder)), &format!("{out}/files.ppm"));
    // The shell, over a desktop with three windows and a few apps.
    let window = |key, title: &str, app_id: &str, focused, responding| ShellWindow {
        key,
        title: title.into(),
        app_id: app_id.into(),
        focused,
        minimized: false,
        maximized: false,
        responding,
    };
    // Built-in apps name their kind in `categories` only for the icon.
    let app = |id: &str, name: &str, generic: &str, categories: &str| Launcher {
        id: id.into(),
        name: name.into(),
        generic: generic.into(),
        keywords: String::new(),
        category: if id.starts_with("builtin:") { shell::BUILTIN_CATEGORY } else { shell::category(categories) }.into(),
        icon: shell::icon(categories),
        class: String::new(),
    };
    let desktop = std::rc::Rc::new(std::cell::RefCell::new(Desktop {
        windows: vec![
            window(1, "bear@host: ~", "builtin:terminal", true, true),
            window(2, "notes.txt — Notepad", "builtin:notepad", false, true),
            window(4, "RMDE — Mozilla Firefox", "firefox", false, true),
            window(5, "main.rs — Visual Studio Code", "Code", false, true),
            window(3, "Calculator", "org.gnome.Calculator", false, false),
        ],
        apps: vec![
            app("builtin:terminal", "Terminal", "", "TerminalEmulator;"),
            app("builtin:notepad", "Notepad", "Text Editor", "TextEditor;"),
            app("builtin:files", "Files", "File Manager", "FileManager;"),
            app("org.gnome.Calculator.desktop", "Calculator", "", "GNOME;GTK;Utility;Calculator;"),
            app("firefox.desktop", "Firefox", "Web Browser", "Network;WebBrowser;"),
            app("code.desktop", "Visual Studio Code", "Text Editor", "TextEditor;Development;IDE;"),
            app("gimp.desktop", "GIMP", "Image Editor", "Graphics;2DGraphics;RasterGraphics;"),
            app("vlc.desktop", "VLC", "Media Player", "AudioVideo;Player;"),
            app("xfce-settings-manager.desktop", "Settings Manager", "", "Settings;DesktopSettings;"),
            app("htop.desktop", "htop", "Process Viewer", "System;Monitor;"),
        ],
        rtt_ms: Some(142),
        actions: vec![],
        switch: Some(1),
        pinned: vec!["builtin:files".into(), "firefox.desktop".into(), "builtin:terminal".into()],
    }));
    paint_at(&mut Taskbar::new(desktop.clone()), (1280, Taskbar::height()), &format!("{out}/taskbar.ppm"));
    paint_at(&mut StartMenu::new(desktop.clone()), StartMenu::size(), &format!("{out}/start.ppm"));
    // An app's right-click menu in Start.
    let mut start = StartMenu::new(desktop.clone());
    let (w, h) = StartMenu::size();
    let mut c = Canvas::new(w, h);
    start.event(&Event::Resize { width: w, height: h }, &mut Context::default());
    start.paint(&mut c);
    let (x, y) = (w * 3 / 5, StartMenu::size().1 / 6);
    start.event(&Event::Down { x, y, button: rdui::Button::Right, clicks: 1 }, &mut Context::default());
    start.paint(&mut c);
    std::fs::write(format!("{out}/start-pin.ppm"), c.to_ppm()).unwrap();
    let mut menu = WindowMenu::new(desktop.clone(), 3).unwrap();
    let size = menu.size();
    paint_at(&mut menu, size, &format!("{out}/window-menu.ppm"));
    let mut toast = Toast::new("warning", "xterm needs Xwayland, which isn't installed on this computer.");
    let size = toast.size();
    paint_at(&mut toast, size, &format!("{out}/toast.ppm"));
    paint_at(&mut Switcher::new(desktop.clone()), Switcher::size(5, 768), &format!("{out}/switcher.ppm"));
    // Every icon at 16, 24 and 32 px, on the light and the shell's ground.
    use rdui::widgets::Icon;
    let icons = [Icon::Folder, Icon::Document, Icon::Notepad, Icon::Terminal, Icon::Home, Icon::Drive,
        Icon::Browser, Icon::Code, Icon::Picture, Icon::Media, Icon::Settings, Icon::App];
    let mut c = Canvas::new(icons.len() as i32 * 40 + 8, 160);
    c.fill(rdui::Rect::new(0, 0, icons.len() as i32 * 40 + 8, 80), rdui::theme::BACKGROUND);
    c.fill(rdui::Rect::new(0, 80, icons.len() as i32 * 40 + 8, 80), rdui::theme::SHELL);
    for (i, icon) in icons.iter().enumerate() {
        for (row, size) in [(0, 16), (1, 32)] {
            icon.paint(&mut c, 8 + i as i32 * 40, 8 + row * 36, size);
            icon.paint(&mut c, 8 + i as i32 * 40, 88 + row * 36, size);
        }
    }
    let ppm = c.to_ppm();
    std::fs::write(format!("{out}/icons.ppm"), ppm).unwrap();
    let mut confirm = Confirm::new(desktop.clone());
    let size = confirm.size();
    paint_at(&mut confirm, size, &format!("{out}/confirm.ppm"));
}
