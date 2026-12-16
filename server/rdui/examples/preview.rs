// SPDX-License-Identifier: Apache-2.0
//! Paints sample windows to PPM files, to review the kit's look:
//! `cargo run --example preview -- <dir>`.
use rdui::widgets::{bar_height, Column, Dialog, Editor, FileChooser, List, Menu, StatusBar, TitleBar, Toolbar};
use rdui::{Canvas, Context, Event, Key, Mods, Rect};

fn save(c: &Canvas, path: &str) {
    std::fs::write(path, c.to_ppm()).unwrap();
}

fn main() {
    let dir = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    let (w, h) = (640, 400);
    let bar = bar_height();

    let mut c = Canvas::new(w, h);
    let mut title = TitleBar::new("notes.txt — Notepad");
    title.layout(w, h);
    title.paint(&mut c);
    let mut tools = Toolbar::new(&["New", "Open", "Save", "Save as", "Find"]);
    tools.place(Rect::new(0, bar, w, bar));
    tools.paint(&mut c);
    let mut editor = Editor::new(
        "VibeOffice Mono, 8x17 cells.\n\tTabs line up at eight cells.\n中文、日本語、한국어 take two cells each.\n┌──────┬──────┐\n│ box  │ draw │\n└──────┴──────┘\nThe quick brown fox jumps over the lazy dog.",
    );
    editor.place(Rect::new(0, 2 * bar, w, h - 3 * bar));
    editor.set_focused(true);
    let mut cx = Context::default();
    let shift = Mods { shift: true, ..Mods::default() };
    editor.event(&Event::Key { key: Key::Down, mods: Mods::default(), text: None }, &mut cx);
    editor.event(&Event::Key { key: Key::End, mods: shift, text: None }, &mut cx);
    editor.paint(&mut c);
    let mut status = StatusBar::new();
    status.place(Rect::new(0, h - bar, w, bar));
    let (line, column) = editor.position();
    status.set(&format!("Ln {line}, Col {column}   UTF-8   LF"));
    status.paint(&mut c);
    save(&c, &format!("{dir}/notepad.ppm"));
    let mut chooser = FileChooser::save(std::path::Path::new(env!("CARGO_MANIFEST_DIR")), "notes.txt");
    chooser.layout(Rect::new(0, 0, w, h));
    chooser.paint(&mut c);
    save(&c, &format!("{dir}/chooser.ppm"));

    let mut c = Canvas::new(w, h);
    let mut title = TitleBar::new("/home/bear — Files");
    title.layout(w, h);
    title.paint(&mut c);
    let mut list = List::new(vec![
        Column { title: "Name".into(), width: 0, right: false },
        Column { title: "Size".into(), width: 9, right: true },
        Column { title: "Modified".into(), width: 16, right: false },
    ]);
    list.place(Rect::new(0, bar, w, h - 2 * bar));
    let names = ["..", "Documents/", "Downloads/", "src/", "notes.txt", "a very long file name that will not fit in the column.tar.gz", "照片.jpg"];
    list.set_rows(names.iter().enumerate().map(|(i, n)| vec![n.to_string(), if n.ends_with('/') || *n == ".." { String::new() } else { format!("{} KB", i * 37) }, "2026-10-27 09:14".into()]).collect());
    list.set_focused(true);
    list.event(&Event::Key { key: Key::Down, mods: Mods::default(), text: None });
    list.event(&Event::Key { key: Key::Down, mods: Mods::default(), text: None });
    list.paint(&mut c);
    let mut status = StatusBar::new();
    status.place(Rect::new(0, h - bar, w, bar));
    status.set("Copying photos: 120 of 340 files, 1.2 GB of 3.4 GB    Esc cancels");
    status.set_progress(Some(0.35));
    status.paint(&mut c);
    let mut menu = Menu::new(&[("Open", "Enter"), ("-", ""), ("Rename", "F2"), ("Copy to…", ""), ("Move to…", ""), ("Delete", "Del"), ("-", ""), ("New folder", "Ctrl+Shift+N"), ("Terminal here", "")]);
    menu.open_at(120, 3 * bar + 10, Rect::new(0, 0, w, h));
    menu.event(&Event::Key { key: Key::Down, mods: Mods::default(), text: None });
    menu.event(&Event::Key { key: Key::Down, mods: Mods::default(), text: None });
    menu.paint(&mut c);
    save(&c, &format!("{dir}/menu.ppm"));
    let mut dialog = Dialog::new("Rename", "Rename \"Downloads\" to:", Some("Downloads"), &["Rename", "Cancel"]);
    dialog.layout(Rect::new(0, 0, w, h));
    dialog.paint(&mut c);
    save(&c, &format!("{dir}/files.ppm"));
}
