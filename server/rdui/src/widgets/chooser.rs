// SPDX-License-Identifier: Apache-2.0
//! Open and save: a modal panel with places, the folder's path, its list
//! (folders first), a name, and the two buttons. Tab moves between them;
//! Escape cancels. The app paints it last and sends it events first.
use super::{dialog::panel, Button, Column, Field, FieldAction, List, ListAction, Row, CONTROL, CURVE, GAP};
use crate::{cell, fit, human_size, natural, theme, Canvas, Context, Event, Icon, Key, Rect, BOLD};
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
    size: u64,
}

pub struct FileChooser {
    pub rect: Rect,
    over: Rect,
    mode: Mode,
    dir: PathBuf,
    entries: Vec<Entry>,
    /// Whether the list starts with "..".
    parent: bool,
    hidden: bool,
    places: List,
    /// The places' folders, in the list's order.
    folders: Vec<PathBuf>,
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

/// The folders people start from: home and the usual ones in it that
/// exist, by the names `~/.config/user-dirs.dirs` gives them, then the
/// file system.
pub fn places() -> Vec<(Icon, String, PathBuf)> {
    const USUAL: [(&str, &str, Icon); 6] = [
        ("DESKTOP", "Desktop", Icon::Desktop),
        ("DOCUMENTS", "Documents", Icon::Documents),
        ("DOWNLOAD", "Downloads", Icon::Download),
        ("PICTURES", "Pictures", Icon::Pictures),
        ("MUSIC", "Music", Icon::Music),
        ("VIDEOS", "Videos", Icon::Videos),
    ];
    let home = home();
    let config = std::env::var_os("XDG_CONFIG_HOME").map_or_else(|| home.join(".config"), PathBuf::from);
    let names = std::fs::read_to_string(config.join("user-dirs.dirs")).unwrap_or_default();
    let configured = |key: &str| {
        let value = names.lines().find_map(|l| l.trim().strip_prefix(&format!("XDG_{key}_DIR=")).map(|v| v.trim_matches('"').to_owned()))?;
        Some(match value.strip_prefix("$HOME") {
            Some(rest) => home.join(rest.trim_start_matches('/')),
            None => PathBuf::from(value),
        })
    };
    let mut places = vec![(Icon::Home, "Home".to_owned(), home.clone())];
    for (key, name, icon) in USUAL {
        let folder = configured(key).unwrap_or_else(|| home.join(name));
        // A folder nobody uses is set to the home folder itself.
        if folder != home && folder.is_dir() {
            let name = folder.file_name().map_or(name.into(), |n| n.to_string_lossy().into_owned());
            places.push((icon, name, folder));
        }
    }
    places.push((Icon::Drive, "File system".into(), PathBuf::from("/")));
    places
}

const KINDS: &[(&str, Icon, &str)] = &[
    ("txt md markdown rst log text nfo", Icon::TextFile, "Text"),
    ("conf cfg ini toml yaml yml json xml env properties service desktop list rules csv tsv", Icon::TextFile, "Settings or data"),
    ("c h cc cpp cxx hpp rs go py js mjs ts jsx tsx java kt swift rb php pl lua cs scala hs ml zig sql css scss html htm vue svelte cmake mk diff patch", Icon::CodeFile, "Source code"),
    ("sh bash zsh fish ps1 bat", Icon::ScriptFile, "Script"),
    ("png jpg jpeg gif bmp webp svg tif tiff ico heic avif xpm ppm", Icon::ImageFile, "Picture"),
    ("mp3 flac ogg opus wav m4a aac wma mid", Icon::AudioFile, "Sound"),
    ("mp4 mkv webm avi mov wmv flv m4v mpg mpeg", Icon::VideoFile, "Video"),
    ("zip tar gz tgz bz2 tbz xz txz zst tzst 7z rar jar deb rpm iso cab lz4", Icon::ArchiveFile, "Archive"),
    ("pdf ps epub djvu", Icon::PdfFile, "Document"),
    ("doc docx odt rtf tex", Icon::TextFile, "Document"),
    ("xls xlsx ods", Icon::SheetFile, "Spreadsheet"),
    ("ppt pptx odp", Icon::SheetFile, "Presentation"),
    ("so a o dll exe appimage run", Icon::ProgramFile, "Program"),
];

/// A file's icon and the kind of thing it is, by its name. A `program` may
/// be run.
pub fn file_kind(name: &str, program: bool) -> (Icon, &'static str) {
    let name = name.to_ascii_lowercase();
    let extension = name.rsplit_once('.').map_or("", |(_, e)| e);
    for (extensions, icon, kind) in KINDS {
        if extensions.split(' ').any(|e| e == extension) {
            return (*icon, kind);
        }
    }
    match name.as_str() {
        "makefile" | "dockerfile" | "cmakelists.txt" => (Icon::CodeFile, "Source code"),
        "readme" | "license" | "copying" | "changelog" | "authors" | "notice" => (Icon::TextFile, "Text"),
        _ if program => (Icon::ProgramFile, "Program"),
        _ => (Icon::File, "File"),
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
        let mut places_list = List::plain();
        let mut folders = Vec::new();
        places_list.set_rows(places().into_iter().map(|(icon, name, folder)| {
            folders.push(folder);
            Row::new(icon, vec![name])
        }).collect());
        let mut c = Self {
            rect: Rect::default(),
            over: Rect::default(),
            mode,
            dir: PathBuf::from("/"),
            entries: Vec::new(),
            parent: false,
            hidden: false,
            places: places_list,
            folders,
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
        // Typing replaces the name and keeps its extension.
        let stem = name.rfind('.').filter(|&i| i > 0).unwrap_or(name.len());
        c.name.select(0, stem);
        c
    }

    fn go(&mut self, dir: &Path) -> std::io::Result<()> {
        let dir = std::fs::canonicalize(dir)?;
        let path = dir.to_str().ok_or_else(|| std::io::Error::other("The folder path isn't UTF-8."))?;
        let mut skipped = false;
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                skipped = true;
                continue;
            };
            if name.starts_with('.') && !self.hidden {
                continue;
            }
            // Links show what they point at.
            let meta = std::fs::metadata(entry.path()).or_else(|_| entry.metadata())?;
            entries.push(Entry { name, dir: meta.is_dir(), size: meta.len() });
        }
        entries.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| natural(&a.name, &b.name)));
        self.parent = dir.parent().is_some();
        let up = self.parent.then(|| Row::new(Icon::Folder, vec!["..".into(), String::new()]));
        let rows = up.into_iter().chain(entries.iter().map(|e| {
            let (icon, size) = if e.dir { (Icon::Folder, String::new()) } else { (file_kind(&e.name, false).0, human_size(e.size)) };
            Row { faint: e.name.starts_with('.'), ..Row::new(icon, vec![e.name.clone(), size]) }
        }));
        self.list.set_rows(rows.collect());
        match self.folders.iter().position(|f| *f == dir) {
            Some(place) => self.places.set_selected(place),
            None => self.places.clear_selection(),
        }
        self.entries = entries;
        self.path.set_text(path);
        self.dir = dir;
        self.error = if skipped { "Non-UTF-8 names omitted.".into() } else { String::new() };
        self.dirty = true;
        Ok(())
    }

    fn set_focus(&mut self, focus: usize) {
        if focus == 2 && self.focus == 1 {
            self.name.select_all();
        }
        self.focus = focus % 5;
        self.path.set_focused(self.focus == 0);
        self.list.set_focused(self.focus == 1);
        self.name.set_focused(self.focus == 2);
        self.buttons[0].set_focused(self.focus == 3);
        self.buttons[1].set_focused(self.focus == 4);
    }

    /// Centres the panel in the window, up to 90 cells wide.
    pub fn layout(&mut self, window: Rect) {
        let (cw, ch) = cell();
        self.over = window;
        let w = (window.w - 4 * cw).clamp(40 * cw, 90 * cw).min(window.w);
        let h = (window.h - 24).clamp(16 * ch, 30 * ch).min(window.h);
        self.rect = Rect::new(window.x + (window.w - w) / 2, window.y + (window.h - h) / 2, w, h);
        let r = self.rect;
        let (x, inner) = (r.x + 16, w - 32);
        // The places take a side of their own when there is room.
        let side = if w >= 64 * cw { 18 * cw } else { 0 };
        let top = r.y + 14 + ch + 10;
        self.path.place(Rect::new(x + side, top, inner - side, CONTROL));
        let buttons = r.y + h - 14 - CONTROL;
        let name = buttons - GAP - CONTROL;
        let label = 6 * cw;
        self.name.place(Rect::new(x + side + label, name, inner - side - label, CONTROL));
        let list = top + CONTROL + GAP;
        self.list.place(Rect::new(x + side + 1, list + 1, inner - side - 2, name - GAP - list - 2));
        self.places.place(if side > 0 { Rect::new(x - 8, top, side, name + CONTROL - top) } else { Rect::default() });
        let mut right = r.x + w - 16;
        for b in self.buttons.iter_mut().rev() {
            let bw = b.natural_width().max(11 * cw);
            right -= bw;
            b.place(Rect::new(right, buttons, bw, CONTROL));
            right -= GAP;
        }
        self.dirty = true;
    }

    pub fn ime_rect(&self) -> Option<Rect> {
        self.path.ime_rect().or_else(|| self.name.ime_rect())
    }

    pub fn paint(&mut self, c: &mut Canvas) {
        let (cw, ch) = cell();
        if std::mem::take(&mut self.dirty) {
            let r = self.rect;
            panel(c, self.over, r);
            c.styled(r.x + 16, r.y + 14, theme::TEXT, BOLD, if self.mode == Mode::Open { "Open" } else { "Save as" });
            let x = self.name.rect.x - 6 * cw;
            c.text(x, self.name.rect.y + (CONTROL - ch) / 2, theme::TEXT, "Name:");
            let room = (self.buttons[0].rect.x - r.x - 16) / cw - 1;
            c.text(r.x + 16, self.buttons[0].rect.y + (CONTROL - ch) / 2, theme::DANGER, fit(&self.error, room).0);
            let l = self.list.rect;
            c.bordered(Rect::new(l.x - 1, l.y - 1, l.w + 2, l.h + 2), CURVE, 1, theme::LINE, theme::BACKGROUND);
            self.path.place(self.path.rect);
            self.name.place(self.name.rect);
            self.list.place(l);
            self.places.place(self.places.rect);
            for b in &mut self.buttons {
                b.invalidate();
            }
        }
        self.path.paint(c);
        if self.places.rect.w > 0 {
            self.places.paint(c);
        }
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

    fn open_folder(&mut self, path: &Path) {
        if let Err(e) = self.go(path) {
            self.fail(format!("{}: {e}", path.display()));
        }
    }

    /// The name field's answer: a folder opens, a file is chosen.
    fn accept(&mut self) -> Option<ChooserAction> {
        let text = self.name.text().trim().to_string();
        if text.is_empty() {
            return None;
        }
        let path = resolve(&text, &self.dir);
        if path.is_dir() {
            self.open_folder(&path);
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
            self.open_folder(&up);
            return None;
        }
        let entry = self.entries.get(row - usize::from(self.parent))?;
        let path = self.dir.join(&entry.name);
        if entry.dir {
            self.open_folder(&path);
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
            Event::Key { key: Key::Char('h'), mods, .. } if mods.ctrl => {
                self.hidden = !self.hidden;
                let dir = self.dir.clone();
                self.open_folder(&dir);
                return None;
            }
            // Typing over the list goes to the name.
            Event::Key { key: Key::Char(_), mods, text: Some(_) } if self.focus == 1 && !mods.ctrl && !mods.alt => self.set_focus(2),
            Event::Input(_) if self.focus == 1 => self.set_focus(2),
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
        if let Some(ListAction::Select(place)) = self.places.event(e) {
            let folder = self.folders[place].clone();
            self.open_folder(&folder);
            self.set_focus(1);
            return None;
        }
        // A key goes to the focused control. The pointer finds its own.
        let keys = matches!(e, Event::Key { .. });
        if let Some(FieldAction::Enter) = self.path.event(e, cx) {
            let path = resolve(self.path.text(), &self.dir);
            self.open_folder(&path);
            if self.error.is_empty() {
                self.set_focus(1);
            }
            return None;
        }
        if let Some(FieldAction::Enter) = self.name.event(e, cx) {
            return self.accept();
        }
        if keys && self.focus != 1 {
            return None;
        }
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
            ListAction::Menu(_) | ListAction::Sort(_) => None,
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
        std::fs::write(d.join(".rc"), "x").unwrap();
        std::fs::write(d.join("sub/b.txt"), "y").unwrap();
        let d = std::fs::canonicalize(d).unwrap();
        let mut cx = Context::default();

        let mut c = FileChooser::open(&d);
        c.layout(Rect::new(0, 0, 800, 600));
        let mut canvas = Canvas::new(800, 600);
        c.paint(&mut canvas);
        // "..", "sub", "a.txt": down twice selects the file and fills its name.
        c.event(&key(Key::Down), &mut cx);
        c.event(&key(Key::Enter), &mut cx);
        assert_eq!(c.dir, d.join("sub"));
        c.event(&key(Key::Backspace), &mut cx);
        assert_eq!(c.dir, d);
        c.event(&key(Key::Down), &mut cx);
        c.event(&key(Key::Down), &mut cx);
        assert_eq!(c.name.text(), "a.txt");
        assert_eq!(c.event(&key(Key::Enter), &mut cx), Some(ChooserAction::Chosen(d.join("a.txt"))));
        c.event(&Event::Key { key: Key::Char('h'), mods: Mods { ctrl: true, ..Mods::default() }, text: None }, &mut cx);
        assert_eq!(c.entries.len(), 3);
        c.event(&Event::Input("a.t".into()), &mut cx);
        c.event(&Event::Input("xt".into()), &mut cx);
        assert_eq!(c.event(&key(Key::Enter), &mut cx), Some(ChooserAction::Chosen(d.join("a.txt"))), "typed over the list");
        for (name, icon) in [("photo.jpeg", Icon::ImageFile), ("x.tar.gz", Icon::ArchiveFile), ("Makefile", Icon::CodeFile), ("notes", Icon::File)] {
            assert_eq!(file_kind(name, false).0, icon, "{name}");
        }

        let mut s = FileChooser::save(&d, "new.txt");
        s.layout(Rect::new(0, 0, 800, 600));
        assert!(s.ime_rect().is_some());
        // Typing replaces the name before its extension.
        s.event(&Event::Input("x".into()), &mut cx);
        assert_eq!(s.event(&key(Key::Enter), &mut cx), Some(ChooserAction::Chosen(d.join("x.txt"))));
        s.name.set_text("missing/x.txt");
        assert_eq!(s.event(&key(Key::Enter), &mut cx), None);
        assert!(s.error.contains("doesn't exist"));
        assert_eq!(s.event(&key(Key::Escape), &mut cx), Some(ChooserAction::Cancel));
    }
}
