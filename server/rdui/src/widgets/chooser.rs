// SPDX-License-Identifier: Apache-2.0
//! Open and save: a modal panel with the folder's path, its list (folders
//! first), a name, and the two buttons. Tab moves between them; Escape
//! cancels. The app paints it last and sends it events first.
use super::{bar_height, Button, Column, Field, FieldAction, List, ListAction, PAD};
use crate::{cell, fit, human_size, theme, Canvas, Context, Event, Key, Rect};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Open,
    Save,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChooserAction {
    /// For Save, the file may exist; the app asks before replacing it.
    Chosen(PathBuf),
    Cancel,
}

struct Entry {
    name: String,
    dir: bool,
}

pub struct FileChooser {
    pub rect: Rect,
    mode: Mode,
    dir: PathBuf,
    entries: Vec<Entry>,
    /// Whether the list starts with "..".
    parent: bool,
    path: Field,
    list: List,
    name: Field,
    buttons: [Button; 2],
    /// 0 path, 1 list, 2 name, 3 and 4 the buttons.
    focus: usize,
    error: String,
    dirty: bool,
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from)
}

/// `~` is the home folder; anything else not absolute is relative to `base`.
pub fn resolve(text: &str, base: &Path) -> PathBuf {
    match text.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => home().join(rest.trim_start_matches('/')),
        _ => base.join(text),
    }
}

impl FileChooser {
    pub fn open(dir: &Path) -> Self {
        Self::new(Mode::Open, dir, "")
    }

    pub fn save(dir: &Path, name: &str) -> Self {
        Self::new(Mode::Save, dir, name)
    }

    fn new(mode: Mode, dir: &Path, name: &str) -> Self {
        let label = if mode == Mode::Open { "Open" } else { "Save" };
        let mut c = Self {
            rect: Rect::default(),
            mode,
            dir: PathBuf::from("/"),
            entries: Vec::new(),
            parent: false,
            path: Field::new(""),
            list: List::new(vec![
                Column { title: "Name".into(), width: 0, right: false },
                Column { title: "Size".into(), width: 8, right: true },
            ]),
            name: Field::new(name),
            buttons: [Button::new(label, true), Button::new("Cancel", false)],
            focus: if mode == Mode::Open { 1 } else { 2 },
            error: String::new(),
            dirty: true,
        };
        if c.go(dir).is_err() {
            let _ = c.go(&home());
        }
        c.set_focus(c.focus);
        c
    }

    fn go(&mut self, dir: &Path) -> std::io::Result<()> {
        let dir = std::fs::canonicalize(dir)?;
        let path = dir.to_str().ok_or_else(|| std::io::Error::other("The folder path isn't UTF-8."))?;
        let mut skipped = false;
        let mut entries = Vec::new();
        let mut sizes = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                skipped = true;
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            // Links show what they point at.
            let meta = std::fs::metadata(entry.path()).or_else(|_| entry.metadata())?;
            sizes.push((name.clone(), meta.len()));
            entries.push(Entry { name, dir: meta.is_dir() });
        }
        entries.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        self.parent = dir.parent().is_some();
        let size = |name: &str| sizes.iter().find(|s| s.0 == name).map_or(0, |s| s.1);
        let rows = self.parent.then(|| vec!["..".to_string(), String::new()]).into_iter().chain(
            entries.iter().map(|e| {
                if e.dir {
                    vec![format!("{}/", e.name), String::new()]
                } else {
                    vec![e.name.clone(), human_size(size(&e.name))]
                }
            }),
        );
        self.list.set_rows(rows.collect());
        self.entries = entries;
        self.path.set_text(path);
        self.dir = dir;
        self.error.clear();
        if skipped {
            self.error = "Non-UTF-8 names omitted.".into();
        }
        self.dirty = true;
        Ok(())
    }

    fn set_focus(&mut self, focus: usize) {
        self.focus = focus % 5;
        self.path.set_focused(self.focus == 0);
        self.list.set_focused(self.focus == 1);
        self.name.set_focused(self.focus == 2);
        self.buttons[0].set_focused(self.focus == 3);
        self.buttons[1].set_focused(self.focus == 4);
    }

    /// Centres the panel in the window, up to 80 cells by 30 rows.
    pub fn layout(&mut self, window: Rect) {
        let (cw, ch) = cell();
        let bar = bar_height();
        let w = (window.w - 4 * cw).clamp(40 * cw, 80 * cw).min(window.w);
        let h = (window.h - 2 * bar).clamp(16 * ch, 30 * ch).min(window.h);
        self.rect = Rect::new(window.x + (window.w - w) / 2, window.y + (window.h - h) / 2, w, h);
        let (x, inner) = (self.rect.x + 2 * cw, w - 4 * cw);
        let top = self.rect.y + 2 * PAD + ch + PAD;
        self.path.place(Rect::new(x, top, inner, bar));
        let bottom = self.rect.y + h - 2 * PAD - bar;
        let name_y = bottom - PAD - bar;
        let label = 6 * cw;
        self.name.place(Rect::new(x + label, name_y, inner - label, bar));
        let list_y = top + bar + PAD;
        self.list.place(Rect::new(x, list_y, inner, name_y - PAD - list_y));
        let mut right = self.rect.x + w - 2 * cw;
        for b in self.buttons.iter_mut().rev() {
            let bw = b.natural_width().max(10 * cw);
            right -= bw;
            b.place(Rect::new(right, bottom, bw, bar));
            right -= cw;
        }
        self.dirty = true;
    }

    pub fn ime_rect(&self) -> Option<Rect> {
        self.path.ime_rect().or_else(|| self.name.ime_rect())
    }

    pub fn paint(&mut self, c: &mut Canvas) {
        let (cw, _) = cell();
        if std::mem::take(&mut self.dirty) {
            let heading = if self.mode == Mode::Open { "Open" } else { "Save as" };
            super::window(c, self.rect, heading);
            let x = self.rect.x + 2 * cw;
            c.text(x, self.name.rect.y + PAD, theme::TEXT, "Name:");
            let room = (self.buttons[0].rect.x - x) / cw - 1;
            c.text(x, self.buttons[0].rect.y + PAD, theme::DANGER, fit(&self.error, room).0);
            self.path.place(self.path.rect);
            self.name.place(self.name.rect);
            self.list.place(self.list.rect);
            for b in &mut self.buttons {
                b.invalidate();
            }
        }
        self.path.paint(c);
        self.list.paint(c);
        self.name.paint(c);
        for b in &mut self.buttons {
            b.paint(c);
        }
    }

    fn fail(&mut self, message: String) {
        self.error = message;
        self.dirty = true;
    }

    /// The name field's answer: a folder opens, a file is chosen.
    fn accept(&mut self) -> Option<ChooserAction> {
        let text = self.name.text().trim().to_string();
        if text.is_empty() {
            return None;
        }
        let path = resolve(&text, &self.dir);
        if path.is_dir() {
            if let Err(e) = self.go(&path) {
                self.fail(e.to_string());
            }
            self.name.set_text("");
            return None;
        }
        match self.mode {
            Mode::Open if !path.is_file() => {
                self.fail(format!("{text} doesn't exist."));
                None
            }
            Mode::Save if !path.parent().is_some_and(Path::is_dir) => {
                self.fail(format!("The folder for {text} doesn't exist."));
                None
            }
            _ => Some(ChooserAction::Chosen(path)),
        }
    }

    fn activate(&mut self, row: usize) -> Option<ChooserAction> {
        if self.parent && row == 0 {
            let up = self.dir.parent().map(Path::to_path_buf)?;
            if let Err(e) = self.go(&up) {
                self.fail(e.to_string());
            }
            return None;
        }
        let entry = self.entries.get(row - usize::from(self.parent))?;
        let path = self.dir.join(&entry.name);
        if entry.dir {
            if let Err(e) = self.go(&path) {
                self.fail(e.to_string());
            }
            None
        } else {
            Some(ChooserAction::Chosen(path))
        }
    }

    pub fn event(&mut self, e: &Event, cx: &mut Context) -> Option<ChooserAction> {
        match e {
            Event::Key { key: Key::Tab, mods, .. } => {
                self.set_focus(if mods.shift { self.focus + 4 } else { self.focus + 1 });
                return None;
            }
            Event::Key { key: Key::Escape, .. } => return Some(ChooserAction::Cancel),
            Event::Down { x, y, .. } => {
                let target = [self.path.rect, self.list.rect, self.name.rect, self.buttons[0].rect, self.buttons[1].rect]
                    .iter()
                    .position(|r| r.contains(*x, *y));
                if let Some(focus) = target {
                    self.set_focus(focus);
                }
            }
            _ => {}
        }
        if self.buttons[0].event(e) {
            return self.accept();
        }
        if self.buttons[1].event(e) {
            return Some(ChooserAction::Cancel);
        }
        match self.focus {
            0 => {
                if let Some(FieldAction::Enter) = self.path.event(e, cx) {
                    let path = resolve(self.path.text(), &self.dir);
                    match self.go(&path) {
                        Ok(()) => self.set_focus(1),
                        Err(error) => self.fail(format!("{}: {error}", path.display())),
                    }
                }
                None
            }
            1 => {
                if let Event::Key { key: Key::Backspace, .. } = e {
                    if self.parent {
                        self.activate(0);
                    }
                    return None;
                }
                match self.list.event(e)? {
                    ListAction::Activate(row) => self.activate(row),
                    ListAction::Select(row) => {
                        // Selecting a file fills in its name.
                        let entry = row.checked_sub(usize::from(self.parent)).and_then(|i| self.entries.get(i));
                        if let Some(entry) = entry.filter(|e| !e.dir) {
                            let name = entry.name.clone();
                            self.name.set_text(&name);
                        }
                        None
                    }
                    ListAction::Menu(_) => None,
                }
            }
            2 => match self.name.event(e, cx)? {
                FieldAction::Enter => self.accept(),
                _ => None,
            },
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Mods;

    fn key(key: Key) -> Event {
        Event::Key { key, mods: Mods::default(), text: None }
    }

    #[test]
    fn a_non_utf8_name_cannot_select_a_different_file() {
        use std::os::unix::ffi::OsStrExt;
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tmp/rdui-chooser-names");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(std::ffi::OsStr::from_bytes(b"x\xfe")), "first").unwrap();
        std::fs::write(dir.join("x\u{fffd}"), "second").unwrap();
        let chooser = FileChooser::open(&dir);
        assert_eq!(chooser.entries.len(), 1);
        assert_eq!(chooser.entries[0].name, "x\u{fffd}");
        assert!(chooser.error.contains("UTF-8"));
    }

    #[test]
    fn navigates_folders_and_chooses_files() {
        let d = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tmp/rdui-chooser");
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("sub")).unwrap();
        std::fs::write(d.join("a.txt"), "x").unwrap();
        std::fs::write(d.join("sub/b.txt"), "y").unwrap();
        let d = std::fs::canonicalize(d).unwrap();
        let mut cx = Context::default();

        let mut c = FileChooser::open(&d);
        c.layout(Rect::new(0, 0, 800, 600));
        let mut canvas = Canvas::new(800, 600);
        c.paint(&mut canvas);
        // "..", "sub/", "a.txt": down twice selects the file and fills its name.
        c.event(&key(Key::Down), &mut cx);
        c.event(&key(Key::Enter), &mut cx);
        assert_eq!(c.dir, d.join("sub"));
        c.event(&key(Key::Backspace), &mut cx);
        assert_eq!(c.dir, d);
        c.event(&key(Key::Down), &mut cx);
        c.event(&key(Key::Down), &mut cx);
        assert_eq!(c.name.text(), "a.txt");
        assert_eq!(c.event(&key(Key::Enter), &mut cx), Some(ChooserAction::Chosen(d.join("a.txt"))));

        let mut s = FileChooser::save(&d, "new.txt");
        s.layout(Rect::new(0, 0, 800, 600));
        assert!(s.ime_rect().is_some());
        s.event(&Event::Input("x".into()), &mut cx);
        assert_eq!(s.event(&key(Key::Enter), &mut cx), Some(ChooserAction::Chosen(d.join("new.txtx"))));
        s.name.set_text("missing/x.txt");
        assert_eq!(s.event(&key(Key::Enter), &mut cx), None);
        assert!(s.error.contains("doesn't exist"));
        assert_eq!(s.event(&key(Key::Escape), &mut cx), Some(ChooserAction::Cancel));
    }
}
