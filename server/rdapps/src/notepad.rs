// SPDX-License-Identifier: Apache-2.0
//! Notepad: plain UTF-8 text, open, save, save as, find and undo. Lines
//! don't wrap. Files over 16 MB, and files that aren't UTF-8, are refused.
use rdui::widgets::{
    bar_height, ChooserAction, Dialog, DialogAction, Editor, Field, FieldAction, FileChooser, Menu, MenuAction, StatusBar, TitleAction,
    TitleBar, Toolbar,
};
use rdui::{App, Canvas, Context, Event, Key, Purpose, Rect};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

const MAX_BYTES: u64 = 16 * 1024 * 1024;
const TOOLS: [&str; 5] = ["New", "Open", "Save", "Save as", "Find"];
/// The text's context menu: each item is its Ctrl shortcut.
const MENU: [(&str, &str, char); 9] = [
    ("Undo", "Ctrl+Z", 'z'),
    ("Redo", "Ctrl+Y", 'y'),
    ("-", "", ' '),
    ("Cut", "Ctrl+X", 'x'),
    ("Copy", "Ctrl+C", 'c'),
    ("Paste", "Ctrl+V", 'v'),
    ("-", "", ' '),
    ("Select all", "Ctrl+A", 'a'),
    ("Find…", "Ctrl+F", 'f'),
];

/// What a dialog asks.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Pending {
    Message,
    /// "Save changes?", then close or open.
    Unsaved { then_open: bool },
    /// "Replace it?", before saving over another file.
    Replace { path: PathBuf, expected: Version, then_close: bool },
}

/// What a file chooser is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Chosen {
    Open,
    SaveAs { then_close: bool },
}

/// The one panel in front of the text, which takes every event.
enum Modal {
    Dialog(Dialog, Pending),
    Chooser(Box<FileChooser>, Chosen),
    Menu(Menu),
}

impl Modal {
    fn layout(&mut self, window: Rect) {
        match self {
            Modal::Dialog(d, _) => d.layout(window),
            Modal::Chooser(c, _) => c.layout(window),
            // Placed where it opened; it closes on any click outside.
            Modal::Menu(_) => {}
        }
    }

    fn paint(&mut self, c: &mut Canvas) {
        match self {
            Modal::Dialog(d, _) => d.paint(c),
            Modal::Chooser(f, _) => f.paint(c),
            Modal::Menu(m) => m.paint(c),
        }
    }

    fn ime_rect(&self) -> Option<Rect> {
        match self {
            Modal::Dialog(d, _) => d.ime_rect(),
            Modal::Chooser(c, _) => c.ime_rect(),
            Modal::Menu(_) => None,
        }
    }
}

/// The text as it was on disk, apart from its lines.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Format {
    crlf: bool,
    bom: bool,
}

pub struct Notepad {
    path: Option<PathBuf>,
    version: Option<Version>,
    format: Format,
    titlebar: TitleBar,
    tools: Toolbar,
    editor: Editor,
    status: StatusBar,
    find: Option<Field>,
    modal: Option<Modal>,
    size: (i32, i32),
    title: String,
    /// Everything repaints on the next paint, after a dialog closes.
    relayout: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Version {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
    mode: u32,
}

impl From<std::fs::Metadata> for Version {
    fn from(m: std::fs::Metadata) -> Self {
        Self {
            device: m.dev(), inode: m.ino(), size: m.len(), mode: m.mode(),
            modified: (m.mtime(), m.mtime_nsec()), changed: (m.ctime(), m.ctime_nsec()),
        }
    }
}

fn version(path: &Path) -> Result<Option<Version>, String> {
    match std::fs::metadata(path) {
        Ok(m) if m.is_file() => Ok(Some(m.into())),
        Ok(_) => Err(format!("{} isn't a regular file.", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !path.is_symlink() => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn conflict(path: &Path) -> String {
    format!("{} changed on disk. Use Save as to keep your edits in another file.", path.display())
}

fn load(path: &Path) -> Result<(String, Format, Version), String> {
    let error = |e: std::io::Error| format!("{}: {e}", path.display());
    let file = crate::open_regular(path).map_err(error)?;
    let before = Version::from(file.metadata().map_err(error)?);
    let too_large = || format!("{} is larger than 16 MB.", path.display());
    if before.size > MAX_BYTES {
        return Err(too_large());
    }
    let mut bytes = Vec::with_capacity(before.size as usize);
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).map_err(error)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(too_large());
    }
    if version(path)? != Some(before) {
        return Err(conflict(path));
    }
    let text = String::from_utf8(bytes).map_err(|_| format!("{} isn't UTF-8 text.", path.display()))?;
    let bom = text.starts_with('\u{feff}');
    let text = if bom { text[3..].to_string() } else { text };
    let crlf = text.find('\n').is_some_and(|i| text[..i].ends_with('\r'));
    Ok((text, Format { crlf, bom }, before))
}

/// Keep the temporary file private until its contents are complete. Follow
/// an existing symlink to its target and recheck the version before rename.
fn store(path: &Path, text: &str, format: Format, expected: Option<Version>) -> Result<Version, String> {
    let error = |e: std::io::Error| format!("{}: {e}", path.display());
    if version(path)? != expected {
        return Err(conflict(path));
    }
    let target = if expected.is_some() {
        std::fs::canonicalize(path).map_err(error)?
    } else {
        path.to_path_buf()
    };
    let parent = target.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(error)?;
    let converted;
    let contents = if format.crlf {
        converted = text.replace('\n', "\r\n");
        &converted
    } else {
        text
    };
    if contents.len() + 3 * usize::from(format.bom) > MAX_BYTES as usize {
        return Err("The saved file would exceed the 16 MB editing limit.".into());
    }
    if format.bom {
        temp.write_all("\u{feff}".as_bytes()).map_err(error)?;
    }
    temp.write_all(contents.as_bytes()).map_err(error)?;
    if let Some(old) = expected {
        temp.as_file().set_permissions(std::fs::Permissions::from_mode(old.mode & 0o777)).map_err(error)?;
    }
    temp.as_file().sync_all().map_err(error)?;
    let file = if expected.is_some() {
        if version(&target)? != expected || version(path)? != expected {
            return Err(conflict(path));
        }
        temp.persist(&target)
    } else {
        temp.persist_noclobber(&target)
    }.map_err(|e| error(e.error))?;
    if let Ok(dir) = std::fs::File::open(parent) {
        dir.sync_all().map_err(error)?;
    }
    Ok(file.metadata().map_err(error)?.into())
}

impl Notepad {
    /// A new document, or `path`'s text. A missing file starts empty and is
    /// created on save; one that can't be opened shows why.
    pub fn new(path: Option<&Path>) -> Self {
        let mut n = Self {
            path: None,
            version: None,
            format: Format::default(),
            titlebar: TitleBar::new("").with_icon(rdui::widgets::Icon::Notepad),
            tools: Toolbar::new(&TOOLS),
            editor: Editor::new(""),
            status: StatusBar::new(),
            find: None,
            modal: None,
            size: (0, 0),
            title: String::new(),
            relayout: false,
        };
        if let Some(path) = path {
            match load(path) {
                Ok((text, format, version)) => n.replace(path, &text, format, version),
                Err(_) if matches!(version(path), Ok(None)) => n.path = Some(path.to_path_buf()),
                Err(message) => n.message(&message),
            }
        }
        n.editor.set_focused(true);
        n.title = n.make_title();
        n.titlebar.set_title(&n.title);
        n
    }

    fn replace(&mut self, path: &Path, text: &str, format: Format, version: Version) {
        self.version = Some(version);
        self.path = Some(path.to_path_buf());
        self.format = format;
        self.editor = Editor::new(text);
        self.editor.set_focused(true);
        self.layout();
    }

    fn name(&self) -> String {
        self.path.as_ref().and_then(|p| p.file_name()).map_or("Untitled".into(), |n| n.to_string_lossy().into_owned())
    }

    fn make_title(&self) -> String {
        format!("{}{} — Notepad", if self.editor.modified() { "*" } else { "" }, self.name())
    }

    /// The directory dialogs start from.
    fn directory(&self) -> PathBuf {
        self.path
            .as_ref()
            .and_then(|p| p.parent())
            .map(Path::to_path_buf)
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("/"))
    }

    fn layout(&mut self) {
        let (w, h) = self.size;
        let bar = bar_height();
        let r = self.titlebar.layout(w, h);
        self.tools.place(Rect::new(r.x, r.y, r.w, bar));
        self.editor.place(Rect::new(r.x, r.y + bar, r.w, r.h - 2 * bar));
        let bottom = Rect::new(r.x, r.y + r.h - bar, r.w, bar);
        self.status.place(bottom);
        if let Some(f) = &mut self.find {
            f.place(bottom);
        }
        if let Some(m) = &mut self.modal {
            m.layout(Rect::new(0, 0, w, h));
        }
    }

    fn show(&mut self, mut modal: Modal) {
        self.editor.set_focused(false);
        if let Some(f) = &mut self.find {
            f.set_focused(false);
        }
        modal.layout(Rect::new(0, 0, self.size.0, self.size.1));
        self.modal = Some(modal);
    }

    fn message(&mut self, text: &str) {
        self.show(Modal::Dialog(Dialog::new("Notepad", text, None, &["OK"]), Pending::Message));
    }

    fn ask_unsaved(&mut self, then_open: bool) {
        let text = format!("Save changes to {}?", self.name());
        let dialog = Dialog::new("Notepad", &text, None, &["Save", "Don't save", "Cancel"]);
        self.show(Modal::Dialog(dialog, Pending::Unsaved { then_open }));
    }

    fn ask_open(&mut self) {
        self.show(Modal::Chooser(Box::new(FileChooser::open(&self.directory())), Chosen::Open));
    }

    fn ask_save_as(&mut self, then_close: bool) {
        let name = if self.path.is_some() { self.name() } else { "Untitled.txt".into() };
        self.show(Modal::Chooser(Box::new(FileChooser::save(&self.directory(), &name)), Chosen::SaveAs { then_close }));
    }

    fn save_as(&mut self, path: PathBuf, expected: Option<Version>, then_close: bool, cx: &mut Context) {
        match store(&path, &self.editor.text(), self.format, expected) {
            Ok(version) => {
                self.version = Some(version);
                self.path = Some(path);
                self.editor.set_saved();
                cx.close = then_close;
            }
            Err(message) => self.message(&message),
        }
    }

    /// Saves to the current path, or asks for one. True when saved now.
    fn save(&mut self, then_close: bool) -> bool {
        let Some(path) = self.path.clone() else {
            self.ask_save_as(then_close);
            return false;
        };
        match store(&path, &self.editor.text(), self.format, self.version) {
            Ok(version) => {
                self.version = Some(version);
                self.editor.set_saved();
                true
            }
            Err(message) => {
                self.message(&message);
                false
            }
        }
    }

    fn close(&mut self, cx: &mut Context) {
        if self.editor.modified() {
            self.ask_unsaved(false);
        } else {
            cx.close = true;
        }
    }

    fn open(&mut self) {
        if self.editor.modified() {
            self.ask_unsaved(true);
        } else {
            self.ask_open();
        }
    }

    fn answer(&mut self, pending: Pending, action: DialogAction, cx: &mut Context) {
        let button = match action {
            DialogAction::Answer(button, _) => Some(button),
            DialogAction::Cancel => None,
        };
        match (pending, button) {
            (Pending::Unsaved { then_open }, Some(0)) => {
                if self.save(!then_open) {
                    if then_open {
                        self.ask_open();
                    } else {
                        cx.close = true;
                    }
                }
            }
            (Pending::Unsaved { then_open: true }, Some(1)) => self.ask_open(),
            (Pending::Unsaved { then_open: false }, Some(1)) => cx.close = true,
            (Pending::Replace { path, expected, then_close }, Some(0)) => self.save_as(path, Some(expected), then_close, cx),
            _ => {}
        }
    }

    fn chosen(&mut self, chosen: Chosen, path: PathBuf, cx: &mut Context) {
        match chosen {
            Chosen::Open => match load(&path) {
                Ok((text, format, version)) => self.replace(&path, &text, format, version),
                Err(message) => self.message(&message),
            },
            Chosen::SaveAs { then_close } if self.path.as_ref() == Some(&path) => {
                self.save_as(path, self.version, then_close, cx)
            }
            Chosen::SaveAs { then_close } => match version(&path) {
                Ok(Some(expected)) => {
                    let name = path.file_name().map_or(path.to_string_lossy(), |n| n.to_string_lossy());
                    let dialog = Dialog::new("Save as", &format!("{name} already exists. Replace it?"), None, &["Replace", "Cancel"]);
                    self.show(Modal::Dialog(dialog, Pending::Replace { path, expected, then_close }));
                }
                Ok(None) => self.save_as(path, None, then_close, cx),
                Err(message) => self.message(&message),
            },
        }
    }

    fn toggle_find(&mut self, open: bool) {
        if open {
            let mut field = self.find.take().unwrap_or_else(|| Field::new(""));
            field.place(Rect::new(0, self.size.1 - bar_height(), self.size.0, bar_height()));
            field.set_focused(true);
            self.find = Some(field);
            self.editor.set_focused(false);
        } else if self.find.take().is_some() {
            self.status.place(self.status.rect);
            self.editor.set_focused(true);
        }
    }

    fn find_next(&mut self) {
        let needle = self.find.as_ref().map(|f| f.text().to_string()).unwrap_or_default();
        if !needle.is_empty() && !self.editor.find_next(&needle) {
            self.message(&format!("Can't find \"{needle}\"."));
        }
    }

    fn open_menu(&mut self, x: i32, y: i32) {
        let mut menu = Menu::new(&MENU.map(|(label, keys, _)| (label, keys)));
        menu.open_at(x, y, Rect::new(0, 0, self.size.0, self.size.1));
        self.show(Modal::Menu(menu));
    }

    /// A menu item: its Ctrl shortcut, for the notepad or the editor.
    fn shortcut_key(&mut self, c: char, cx: &mut Context) {
        if !self.shortcut(Key::Char(c), true, false, cx) {
            let mods = rdui::Mods { ctrl: true, ..rdui::Mods::default() };
            self.editor.event(&Event::Key { key: Key::Char(c), mods, text: None }, cx);
        }
    }

    fn shortcut(&mut self, key: Key, ctrl: bool, shift: bool, cx: &mut Context) -> bool {
        match (key, ctrl, shift) {
            (Key::Char('n'), true, false) => new_window(cx),
            (Key::Char('o'), true, false) => self.open(),
            (Key::Char('s'), true, false) => {
                self.save(false);
            }
            (Key::Char('s'), true, true) => self.ask_save_as(false),
            (Key::Char('f'), true, false) => self.toggle_find(true),
            (Key::F(3), false, false) => self.find_next(),
            (Key::Char('w'), true, false) => self.close(cx),
            (Key::F(10), false, true) => {
                let at = self.editor.ime_rect().unwrap_or(self.editor.rect);
                self.open_menu(at.x, at.y + at.h);
            }
            _ => return false,
        }
        true
    }
}

/// Another notepad, empty, in the same host process.
fn new_window(cx: &mut Context) {
    cx.open.push(("notepad".into(), String::new()));
}

impl App for Notepad {
    fn title(&self) -> String {
        self.title.clone()
    }

    fn event(&mut self, e: &Event, cx: &mut Context) {
        match e {
            Event::Resize { width, height } => {
                self.size = (*width, *height);
                self.layout();
            }
            Event::Close if self.modal.is_none() => self.close(cx),
            Event::Focus(focused) => {
                self.titlebar.set_active(*focused);
                let target = self.modal.is_none() && self.find.is_none();
                self.editor.set_focused(*focused && target);
            }
            _ if self.modal.is_some() => match self.modal.take().unwrap() {
                Modal::Dialog(mut dialog, pending) => match dialog.event(e, cx) {
                    Some(action) => {
                        self.closed_modal();
                        self.answer(pending, action, cx);
                    }
                    None => self.modal = Some(Modal::Dialog(dialog, pending)),
                },
                Modal::Chooser(mut chooser, chosen) => match chooser.event(e, cx) {
                    Some(action) => {
                        self.closed_modal();
                        if let ChooserAction::Chosen(path) = action {
                            self.chosen(chosen, path, cx);
                        }
                    }
                    None => self.modal = Some(Modal::Chooser(chooser, chosen)),
                },
                Modal::Menu(mut menu) => match menu.event(e) {
                    Some(action) => {
                        self.closed_modal();
                        if let MenuAction::Chosen(i) = action {
                            self.shortcut_key(MENU[i].2, cx);
                        }
                    }
                    None => self.modal = Some(Modal::Menu(menu)),
                },
            },
            Event::Down { x, y, button: rdui::Button::Right, .. } if self.editor.rect.contains(*x, *y) => self.open_menu(*x, *y),
            Event::Key { key, mods, .. } if self.shortcut(*key, mods.ctrl, mods.shift, cx) => {}
            _ => {
                match self.titlebar.event(e) {
                    Some(TitleAction::Close) => self.close(cx),
                    Some(TitleAction::Minimize) => cx.minimize = true,
                    Some(TitleAction::Maximize) => cx.maximize = true,
                    Some(TitleAction::Move) => cx.start_move = true,
                    None => {}
                }
                match self.tools.event(e) {
                    Some(0) => new_window(cx),
                    Some(1) => self.open(),
                    Some(2) => {
                        self.save(false);
                    }
                    Some(3) => self.ask_save_as(false),
                    Some(4) => self.toggle_find(true),
                    _ => {}
                }
                if let Some(field) = &mut self.find {
                    if let Event::Down { x, y, .. } = e {
                        let inside = field.rect.contains(*x, *y);
                        field.set_focused(inside);
                        self.editor.set_focused(!inside);
                    }
                    let focused = field.focused;
                    match field.event(e, cx) {
                        Some(FieldAction::Enter) => self.find_next(),
                        Some(FieldAction::Escape) => self.toggle_find(false),
                        _ => {}
                    }
                    if focused {
                        return self.refresh(cx);
                    }
                }
                self.editor.event(e, cx);
            }
        }
        self.refresh(cx);
    }

    fn paint(&mut self, c: &mut Canvas) {
        if std::mem::take(&mut self.relayout) {
            self.layout();
        }
        self.titlebar.paint(c);
        self.tools.paint(c);
        self.editor.paint(c);
        match &mut self.find {
            Some(f) => f.paint(c),
            None => self.status.paint(c),
        }
        if let Some(m) = &mut self.modal {
            m.paint(c);
        }
    }

    fn ime(&self) -> Option<(Rect, Purpose)> {
        let rect = match (&self.modal, &self.find) {
            (Some(m), _) => m.ime_rect(),
            (None, Some(f)) if f.focused => f.ime_rect(),
            _ => self.editor.ime_rect(),
        };
        rect.map(|r| (r, Purpose::Text))
    }
}

impl Notepad {
    /// The text behind repaints whole, and takes the keyboard back.
    fn closed_modal(&mut self) {
        self.relayout = true;
        self.editor.set_focused(self.find.is_none());
        if let Some(f) = &mut self.find {
            f.set_focused(true);
        }
    }

    fn refresh(&mut self, cx: &mut Context) {
        let title = self.make_title();
        if title != self.title {
            self.titlebar.set_title(&title);
            cx.title = Some(title.clone());
            self.title = title;
        }
        let (line, column) = self.editor.position();
        let ending = if self.format.crlf { "CRLF" } else { "LF" };
        self.status.set(&format!("Ln {line}, Col {column}    UTF-8    {ending}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rdui::{Button, Mods};

    fn key(key: Key, ctrl: bool) -> Event {
        Event::Key { key, mods: Mods { ctrl, ..Mods::default() }, text: None }
    }

    fn typed(s: &str) -> Event {
        Event::Key { key: Key::Char(s.chars().next().unwrap()), mods: Mods::default(), text: Some(s.into()) }
    }

    fn notepad(path: Option<&Path>) -> (Notepad, Canvas) {
        let mut n = Notepad::new(path);
        n.event(&Event::Resize { width: 640, height: 400 }, &mut Context::default());
        let mut c = Canvas::new(640, 400);
        n.paint(&mut c);
        (n, c)
    }

    fn dir(name: &str) -> PathBuf {
        let d = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tmp/rdapps-tests").join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn new_and_ctrl_n_open_another_empty_notepad() {
        let (mut n, _) = notepad(None);
        let mut cx = Context::default();
        n.event(&key(Key::Char('n'), true), &mut cx);
        let new = n.tools.rect;
        n.event(&Event::Down { x: new.x + 2, y: new.y + 2, button: rdui::Button::Left, clicks: 1 }, &mut cx);
        n.event(&Event::Up { x: new.x + 2, y: new.y + 2, button: rdui::Button::Left }, &mut cx);
        assert_eq!(cx.open, [("notepad".to_string(), String::new()), ("notepad".to_string(), String::new())]);
    }

    #[test]
    fn concurrent_saves_keep_the_second_editor_dirty_and_do_not_touch_other_files() {
        let d = dir("conflicting-edit");
        let path = d.join("a.txt");
        let other = d.join(".a.txt.rdnotepad");
        std::fs::write(&path, "source").unwrap();
        std::fs::write(&other, "unrelated").unwrap();
        let (mut first, _) = notepad(Some(&path));
        let (mut second, _) = notepad(Some(&path));
        let mut cx = Context::default();
        first.event(&typed("A"), &mut cx);
        second.event(&typed("B"), &mut cx);
        assert!(first.save(false));
        assert!(!second.save(true));
        assert!(second.editor.modified() && !cx.close);
        assert_eq!(second.editor.text(), "Bsource");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "Asource");
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "unrelated");
        let recovered = d.join("recovered");
        second.chosen(Chosen::SaveAs { then_close: false }, recovered.clone(), &mut cx);
        assert_eq!(std::fs::read_to_string(recovered).unwrap(), "Bsource");
        assert!(!second.editor.modified());
        assert!(first.save(false));
    }

    #[test]
    fn save_as_rechecks_the_confirmed_file_and_new_documents_cannot_clobber() {
        let d = dir("replace-conflict");
        let path = d.join("target");
        let (mut n, _) = notepad(Some(&path));
        let mut cx = Context::default();
        n.event(&typed("A"), &mut cx);
        std::fs::write(&path, "another").unwrap();
        assert!(!n.save(true));
        let (mut n, _) = notepad(None);
        n.event(&typed("B"), &mut cx);
        n.chosen(Chosen::SaveAs { then_close: true }, path.clone(), &mut cx);
        std::fs::write(&path, "new contents").unwrap();
        n.event(&key(Key::Enter, false), &mut cx);
        assert!(!cx.close && n.editor.modified());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "new contents");
    }

    #[test]
    fn follows_a_file_link_but_refuses_pipes_and_dangling_links() {
        use rustix::fs::{mkfifoat, Mode, CWD};
        let d = dir("save-links");
        let path = d.join("link");
        std::os::unix::fs::symlink("target", &path).unwrap();
        assert!(store(&path, "text", Format::default(), None).is_err());
        std::fs::write(d.join("target"), "old").unwrap();
        let (_, format, stamp) = load(&path).unwrap();
        store(&path, "new", format, Some(stamp)).unwrap();
        assert!(path.is_symlink());
        assert_eq!(std::fs::read_to_string(d.join("target")).unwrap(), "new");
        let fifo = d.join("pipe");
        mkfifoat(CWD, &fifo, Mode::RUSR | Mode::WUSR).unwrap();
        assert!(load(&fifo).is_err());
    }

    #[test]
    fn edits_save_keeping_crlf_bom_and_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let d = dir("crlf");
        let path = d.join("a.txt");
        std::fs::write(&path, "\u{feff}one\r\ntwo\r\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        let (mut n, _) = notepad(Some(&path));
        let mut cx = Context::default();
        n.event(&typed("1"), &mut cx);
        assert_eq!(cx.title.as_deref(), Some("*a.txt — Notepad"));
        n.event(&key(Key::Char('s'), true), &mut cx);
        assert_eq!(std::fs::read(&path).unwrap(), "\u{feff}1one\r\ntwo\r\n".as_bytes());
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o640);
        assert_eq!(n.title(), "a.txt — Notepad");
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1);
    }

    #[test]
    fn closing_with_changes_asks_and_save_as_creates_the_file() {
        let d = dir("close");
        let (mut n, mut c) = notepad(None);
        let mut cx = Context::default();
        n.event(&Event::Input("中文".into()), &mut cx);
        n.event(&key(Key::Char('w'), true), &mut cx);
        assert!(!cx.close);
        n.paint(&mut c);
        // Save, then the chooser's name: replace "Untitled.txt" with our path.
        n.event(&key(Key::Enter, false), &mut cx);
        assert!(matches!(n.modal, Some(Modal::Chooser(_, Chosen::SaveAs { then_close: true }))));
        for _ in 0..20 {
            n.event(&key(Key::Backspace, false), &mut cx);
        }
        n.event(&Event::Input(d.join("new.txt").to_string_lossy().into_owned()), &mut cx);
        n.event(&key(Key::Enter, false), &mut cx);
        assert!(cx.close);
        assert_eq!(std::fs::read_to_string(d.join("new.txt")).unwrap(), "中文");
    }

    #[test]
    fn opens_from_the_chooser_and_asks_before_replacing() {
        let d = dir("replace");
        std::fs::write(d.join("a.txt"), "alpha").unwrap();
        std::fs::write(d.join("b.txt"), "beta").unwrap();
        let (mut n, mut c) = notepad(Some(&d.join("a.txt")));
        let mut cx = Context::default();
        // The list starts at "..": down to a.txt, then b.txt, and open it.
        n.event(&key(Key::Char('o'), true), &mut cx);
        n.paint(&mut c);
        n.event(&key(Key::Down, false), &mut cx);
        n.event(&key(Key::Down, false), &mut cx);
        n.event(&key(Key::Enter, false), &mut cx);
        assert!(n.modal.is_none());
        assert_eq!(n.editor.text(), "beta");
        assert_eq!(n.title(), "b.txt — Notepad");
        // Save as a.txt: asked first; Cancel keeps both files.
        n.event(&typed("2"), &mut cx);
        n.event(&Event::Key { key: Key::Char('s'), mods: Mods { ctrl: true, shift: true, ..Mods::default() }, text: None }, &mut cx);
        for _ in 0..10 {
            n.event(&key(Key::Backspace, false), &mut cx);
        }
        n.event(&Event::Input("a.txt".into()), &mut cx);
        n.event(&key(Key::Enter, false), &mut cx);
        assert!(matches!(&n.modal, Some(Modal::Dialog(_, Pending::Replace { .. }))));
        n.event(&key(Key::Escape, false), &mut cx);
        assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "alpha");
        assert_eq!(n.title(), "*b.txt — Notepad");
        // Saving over the open file itself doesn't ask.
        n.event(&key(Key::Char('s'), true), &mut cx);
        assert!(n.modal.is_none());
        assert_eq!(std::fs::read_to_string(d.join("b.txt")).unwrap(), "2beta");
    }

    #[test]
    fn the_text_menu_runs_the_editors_shortcuts() {
        let d = dir("menu");
        std::fs::write(d.join("m.txt"), "one\ntwo").unwrap();
        let (mut n, mut c) = notepad(Some(&d.join("m.txt")));
        let mut cx = Context::default();
        let (x, y) = (n.editor.rect.x + 40, n.editor.rect.y + 5);
        n.event(&Event::Down { x, y, button: Button::Right, clicks: 1 }, &mut cx);
        assert!(matches!(n.modal, Some(Modal::Menu(_))));
        assert_eq!(n.ime(), None);
        n.paint(&mut c);
        // Up from the top wraps to Find; once more is Select all.
        n.event(&key(Key::Up, false), &mut cx);
        n.event(&key(Key::Up, false), &mut cx);
        n.event(&key(Key::Enter, false), &mut cx);
        assert!(n.modal.is_none());
        n.event(&Event::Key { key: Key::F(10), mods: Mods { shift: true, ..Mods::default() }, text: None }, &mut cx);
        for _ in 0..4 {
            n.event(&key(Key::Down, false), &mut cx);
        }
        n.event(&key(Key::Enter, false), &mut cx);
        assert_eq!(cx.copy.as_deref(), Some("one\ntwo"));
        n.paint(&mut c);
    }

    #[test]
    fn refuses_binary_and_finds_text() {
        let d = dir("find");
        std::fs::write(d.join("bin"), [0xff, 0xfe, 0]).unwrap();
        let (n, _) = notepad(Some(&d.join("bin")));
        assert!(matches!(n.modal, Some(Modal::Dialog(_, Pending::Message))));
        assert!(n.path.is_none());

        std::fs::write(d.join("t.txt"), "alpha\nbeta\ngamma beta\n").unwrap();
        let (mut n, mut c) = notepad(Some(&d.join("t.txt")));
        let mut cx = Context::default();
        n.event(&key(Key::Char('f'), true), &mut cx);
        n.event(&Event::Input("beta".into()), &mut cx);
        n.event(&key(Key::Enter, false), &mut cx);
        assert_eq!(n.editor.position(), (2, 5));
        n.event(&key(Key::Enter, false), &mut cx);
        assert_eq!(n.editor.position(), (3, 11));
        assert_eq!(n.ime().map(|(_, p)| p), Some(Purpose::Text));
        n.event(&key(Key::Escape, false), &mut cx);
        assert!(n.find.is_none());
        n.paint(&mut c);
        // A click in the text area focuses the editor and types there.
        let text = n.editor.rect;
        n.event(&Event::Down { x: text.x + 1, y: text.y + 3, button: Button::Left, clicks: 1 }, &mut cx);
        n.event(&typed("x"), &mut cx);
        assert!(n.editor.text().starts_with("xalpha"));
    }
}
