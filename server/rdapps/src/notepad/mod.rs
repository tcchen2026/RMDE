// SPDX-License-Identifier: Apache-2.0
//! Notepad: plain text with search and replace, undo, line numbers and
//! wrapping. Files over 16 MB, and those that aren't text, are refused.
mod file;
#[cfg(test)]
mod tests;

use crate::settings;
use encoding_rs::{Encoding, UTF_8};
use file::{load, store, version, Format, Refused, Version, ENCODINGS};
use rdui::widgets::{
    cut, ChooserAction, Dialog, DialogAction, Editor, EditorAction, Field, FieldAction, FileChooser, Find, MenuItem, StatusBar, TitleAction,
    TitleBar, Toolbar, CARD, CONTROL, GAP, LIGHT, STATUS, TOOLS,
};
use rdui::{cell, theme, App, Button, Canvas, Context, Event, Glass, Icon, Key, MenuRequest, Mods, Purpose, Rect};
use std::path::{Path, PathBuf};

/// What to do once the text is saved, or given up.
#[derive(Clone, Debug, PartialEq, Eq)]
enum After {
    Stay,
    Close,
    /// Open a file, or ask which.
    Open(Option<PathBuf>),
}

/// What a dialog asks.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Ask {
    Message,
    /// Save the changes first?
    Unsaved(After),
    /// Replace another file with this text?
    Replace { path: PathBuf, expected: Version, after: After },
    /// The file isn't as it was: replace it all the same?
    Overwrite { path: PathBuf, expected: Option<Version>, after: After },
    /// The file changed while its text was edited: load it again?
    Changed(Version),
    /// The encoding lacks some characters: save as UTF-8?
    Unmappable { path: PathBuf, expected: Option<Version>, after: After },
    GoTo,
}

/// What a file chooser is for.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Chosen {
    Open,
    SaveAs(After),
}

/// The one panel in front of the text, which takes the keys and the pointer.
enum Modal {
    Dialog(Dialog, Ask),
    Chooser(Box<FileChooser>, Chosen),
}

impl Modal {
    fn layout(&mut self, window: Rect) {
        match self {
            Modal::Dialog(d, _) => d.layout(window),
            Modal::Chooser(c, _) => c.layout(window),
        }
    }

    fn paint(&mut self, c: &mut Canvas) {
        match self {
            Modal::Dialog(d, _) => d.paint(c),
            Modal::Chooser(f, _) => f.paint(c),
        }
    }

    fn ime_rect(&self) -> Option<Rect> {
        match self {
            Modal::Dialog(d, _) => d.ime_rect(),
            Modal::Chooser(c, _) => c.ime_rect(),
        }
    }
}

/// What a menu's item does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    New,
    Open,
    Recent(usize),
    Save,
    SaveAs,
    /// The menus of encodings, and a row of each.
    Reopen,
    Encode,
    ReopenIn(usize),
    EncodeIn(usize),
    Crlf,
    Close,
    /// An editor's command, by its Ctrl key.
    Key(char),
    DeleteLine,
    Find,
    Replace,
    GoTo,
    Time,
    Wrap,
    Numbers,
}

/// Which text the keys go to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Focus {
    Text,
    Find,
    With,
}

/// What the user chose for every window.
#[derive(Clone, Debug, Default, PartialEq)]
struct Settings {
    wrap: bool,
    numbers: bool,
    recent: Vec<PathBuf>,
}

/// How many files the File menu remembers.
const RECENT: usize = 6;

impl Settings {
    fn parse(text: &str) -> Self {
        let mut s = Self { wrap: true, ..Self::default() };
        for (key, value) in settings::pairs(text) {
            match key {
                "wrap" => s.wrap = value != "no",
                "numbers" => s.numbers = value == "yes",
                "recent" => s.recent.push(value.into()),
                _ => {}
            }
        }
        s
    }

    fn text(&self) -> String {
        format!("wrap={}\nnumbers={}\n{}", settings::yes(self.wrap), settings::yes(self.numbers), settings::paths("recent", &self.recent))
    }

    /// Puts a file first among the recent ones.
    fn opened(&mut self, path: &Path) {
        self.recent.retain(|p| p != path);
        self.recent.insert(0, path.into());
        self.recent.truncate(RECENT);
    }
}

/// The rows under the commands that search, and replace.
struct FindBar {
    field: Field,
    with: Field,
    options: Toolbar,
    close: Toolbar,
    actions: Toolbar,
    replacing: bool,
    find: Find,
    count: Rect,
    /// "3 of 12", and as painted.
    result: String,
    painted: Option<String>,
}

// The tools' numbers.
const FILE: usize = 0;
const EDIT: usize = 1;
const VIEW: usize = 2;
const NEW: usize = 3;
const OPEN: usize = 4;
const SAVE: usize = 5;
const UNDO: usize = 6;
const REDO: usize = 7;
const FIND: usize = 8;
const WRAP: usize = 9;
const NUMBERS: usize = 10;
// The search options'.
const CASE: usize = 0;
const WORD: usize = 1;
const PREVIOUS: usize = 2;

impl FindBar {
    fn new() -> Self {
        Self {
            field: Field::new("").with_hint(Icon::Search, "Find").on_frame(LIGHT),
            with: Field::new("").with_hint(Icon::Replace, "Replace with").on_frame(LIGHT),
            options: Toolbar::new().word("Aa", "Match case  Alt+C").word("Word", "Whole words only  Alt+W")
                .icon(Icon::Up, "Previous  Shift+Enter").icon(Icon::Down, "Next  Enter"),
            close: Toolbar::new().icon(Icon::Close, "Close the search  Esc"),
            actions: Toolbar::new().word("Replace", "Replace this one and go on  Enter").word("Replace all", "Replace every match  Ctrl+Alt+Enter"),
            replacing: false,
            find: Find::default(),
            count: Rect::default(),
            result: String::new(),
            painted: None,
        }
    }

    fn height(&self) -> i32 {
        if self.replacing { 2 * TOOLS - 4 } else { TOOLS - 2 }
    }

    fn place(&mut self, r: Rect) {
        let row = |i: i32| Rect::new(r.x, r.y + i * (TOOLS - 4), r.w, TOOLS - 4);
        let field = |r: Rect| Rect::new(r.x + 2, r.y + (r.h - CONTROL) / 2, (r.w * 2 / 5).clamp(140, 380), CONTROL);
        let first = field(row(0));
        self.field.place(first);
        self.with.place(if self.replacing { field(row(1)) } else { Rect::default() });
        let x = first.x + first.w + GAP;
        let options = self.options.natural_width();
        self.options.place(Rect::new(x, r.y, options, TOOLS - 4));
        self.actions.place(if self.replacing { Rect::new(x, row(1).y, self.actions.natural_width(), TOOLS - 4) } else { Rect::default() });
        let close = r.x + r.w - 32;
        self.close.place(Rect::new(close, r.y, 32, TOOLS - 4));
        let count = x + options + GAP;
        self.count = Rect::new(count, r.y, (close - count).max(0), TOOLS - 4);
        self.painted = None;
    }

    fn paint(&mut self, c: &mut Canvas) {
        self.field.paint(c);
        self.options.paint(c);
        self.close.paint(c);
        if self.replacing {
            self.with.paint(c);
            self.actions.paint(c);
        }
        if self.painted.as_ref() != Some(&self.result) {
            let (r, (cw, ch)) = (self.count, cell());
            c.surface(r, LIGHT.ground);
            c.text(r.x, r.y + (r.h - ch) / 2, theme::MUTED, &cut(&self.result, r.w / cw));
            self.painted = Some(self.result.clone());
        }
    }
}

pub struct Notepad {
    path: Option<PathBuf>,
    /// The file as it was read or written; none for one that isn't there.
    version: Option<Version>,
    /// A reload question already seen for this revision. Saving still checks
    /// against the version the editor actually loaded.
    dismissed: Option<Version>,
    format: Format,
    /// The format the file has.
    stored: Format,
    titlebar: TitleBar,
    tools: Toolbar,
    editor: Editor,
    status: StatusBar,
    find: Option<FindBar>,
    focus: Focus,
    active: bool,
    modal: Option<Modal>,
    menu: Vec<Option<Choice>>,
    settings: Settings,
    size: (i32, i32),
    title: String,
    /// News for the status bar, until the next key or click.
    note: String,
    relayout: bool,
}

impl Notepad {
    /// A new document, or `path`'s text. A missing file starts empty and is
    /// created on save; one that can't be opened shows why.
    pub fn new(path: Option<&Path>) -> Self {
        let mut n = Self {
            path: None,
            version: None,
            dismissed: None,
            format: Format::default(),
            stored: Format::default(),
            titlebar: TitleBar::new("").with_icon(Icon::Notepad),
            tools: Toolbar::new().word("File", "").word("Edit", "").word("View", "").separator()
                .icon(Icon::NewFile, "New window  Ctrl+N").icon(Icon::OpenFolder, "Open  Ctrl+O").icon(Icon::Save, "Save  Ctrl+S").separator()
                .icon(Icon::Undo, "Undo  Ctrl+Z").icon(Icon::Redo, "Redo  Ctrl+Y").separator().icon(Icon::Search, "Find  Ctrl+F").spring()
                .icon(Icon::Wrap, "Wrap long lines  Alt+Z").icon(Icon::Hash, "Line numbers"),
            editor: Editor::new(""),
            status: StatusBar::new(),
            find: None,
            focus: Focus::Text,
            active: true,
            modal: None,
            menu: Vec::new(),
            settings: Settings::parse(&settings::load("notepad")),
            size: (0, 0),
            title: String::new(),
            note: String::new(),
            relayout: false,
        };
        n.fit_editor();
        if let Some(path) = path {
            match version(path) {
                Ok(None) => n.path = Some(path.to_path_buf()),
                _ => n.load(path, None),
            }
        }
        n.set_focus(Focus::Text);
        n.title = n.make_title();
        n.titlebar.set_title(&n.title);
        n
    }

    /// Shows a file's text, or why it can't.
    fn load(&mut self, path: &Path, encoding: Option<&'static Encoding>) {
        match load(path, encoding) {
            Ok((text, format, version)) => {
                self.version = Some(version);
                self.dismissed = None;
                self.path = Some(path.to_path_buf());
                (self.format, self.stored) = (format, format);
                self.editor = Editor::new(&text);
                self.fit_editor();
                self.set_focus(Focus::Text);
                self.remember();
                self.relayout = true;
            }
            Err(message) => self.message(&message),
        }
    }

    /// Loads the file again, staying at the same line.
    fn reload(&mut self) {
        if let Some(path) = self.path.clone() {
            let line = self.editor.position().0;
            self.load(&path, None);
            if self.modal.is_none() {
                self.editor.go_to(line);
                self.note = "Loaded again: the file changed on disk.".into();
            }
        }
    }

    fn fit_editor(&mut self) {
        self.editor.set_wrap(self.settings.wrap);
        self.editor.set_numbers(self.settings.numbers);
        self.editor.set_find(self.find.as_ref().map(|f| f.find.clone()));
    }

    /// Lists the file as recent, beside what other windows added.
    fn remember(&mut self) {
        let Some(path) = self.path.as_ref().and_then(|p| std::fs::canonicalize(p).ok()) else { return };
        let saved = settings::load("notepad");
        if !saved.is_empty() {
            self.settings.recent = Settings::parse(&saved).recent;
        }
        self.settings.opened(&path);
        settings::save("notepad", &self.settings.text());
    }

    fn name(&self) -> String {
        self.path.as_ref().and_then(|p| p.file_name()).map_or("Untitled".into(), |n| n.to_string_lossy().into_owned())
    }

    fn modified(&self) -> bool {
        self.editor.modified() || self.format != self.stored
    }

    fn make_title(&self) -> String {
        format!("{}{} — Notepad", if self.modified() { "*" } else { "" }, self.name())
    }

    /// The directory dialogs start from.
    fn directory(&self) -> PathBuf {
        self.path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf)
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from)).unwrap_or_else(|| PathBuf::from("/"))
    }

    /// The text's card, inside the frame.
    fn card(&self) -> Rect {
        let top = self.tools.rect.y + self.tools.rect.h + self.find.as_ref().map_or(0, FindBar::height);
        Rect::new(6, top, self.size.0 - 12, (self.size.1 - top - STATUS).max(0))
    }

    fn layout(&mut self) {
        let (w, h) = self.size;
        let r = self.titlebar.layout(w, h);
        self.tools.place(Rect::new(6, r.y, w - 12, TOOLS - 2));
        if let Some(f) = &mut self.find {
            f.place(Rect::new(6, r.y + TOOLS - 2, w - 12, f.height()));
        }
        let card = self.card();
        self.editor.place(Rect::new(card.x + 3, card.y + 3, card.w - 6, (card.h - 6).max(0)));
        self.status.place(Rect::new(0, h - STATUS, w, STATUS));
        if let Some(m) = &mut self.modal {
            m.layout(Rect::new(0, 0, w, h));
        }
    }

    fn set_focus(&mut self, focus: Focus) {
        self.focus = if self.find.is_some() { focus } else { Focus::Text };
        let here = self.active && self.modal.is_none();
        self.editor.set_focused(here && self.focus == Focus::Text);
        if let Some(f) = &mut self.find {
            f.field.set_focused(here && self.focus == Focus::Find);
            f.with.set_focused(here && self.focus == Focus::With);
        }
    }

    fn show(&mut self, mut modal: Modal) {
        modal.layout(Rect::new(0, 0, self.size.0, self.size.1));
        self.modal = Some(modal);
        self.set_focus(self.focus);
    }

    fn ask(&mut self, text: &str, buttons: &[&str], ask: Ask) {
        self.show(Modal::Dialog(Dialog::new("Notepad", text, None, buttons), ask));
    }

    fn message(&mut self, text: &str) {
        self.ask(text, &["OK"], Ask::Message);
    }

    fn ask_save_as(&mut self, after: After) {
        let name = if self.path.is_some() { self.name() } else { "Untitled.txt".into() };
        self.show(Modal::Chooser(Box::new(FileChooser::save(&self.directory(), &name)), Chosen::SaveAs(after)));
    }

    fn proceed(&mut self, after: After, cx: &mut Context) {
        match after {
            After::Stay => {}
            After::Close => cx.close = true,
            After::Open(Some(path)) => self.load(&path, None),
            After::Open(None) => self.show(Modal::Chooser(Box::new(FileChooser::open(&self.directory())), Chosen::Open)),
        }
    }

    /// Leaves this text, asking first about changes.
    fn leave(&mut self, after: After, cx: &mut Context) {
        if self.modified() {
            let text = format!("Save changes to {}?", self.name());
            self.ask(&text, &["Save", "Don't save", "Cancel"], Ask::Unsaved(after));
        } else {
            self.proceed(after, cx);
        }
    }

    /// Saves to the current path, or asks for one.
    fn save(&mut self, after: After, cx: &mut Context) {
        match self.path.clone() {
            Some(path) => self.write(path, self.version, after, cx),
            None => self.ask_save_as(after),
        }
    }

    fn write(&mut self, path: PathBuf, expected: Option<Version>, after: After, cx: &mut Context) {
        match store(&path, &self.editor.text(), self.format, expected) {
            Ok(version) => {
                self.version = Some(version);
                self.dismissed = None;
                self.stored = self.format;
                self.editor.set_saved();
                if self.path.as_ref() != Some(&path) {
                    self.path = Some(path);
                    self.remember();
                }
                self.note = format!("Saved {}.", self.name());
                self.proceed(after, cx);
            }
            Err(Refused::Changed) if self.path.as_ref() == Some(&path) => {
                let expected = match version(&path) {
                    Ok(now) => now,
                    Err(message) => return self.message(&message),
                };
                let text = format!("{} changed on disk after it was opened. Replace it with this text?", self.name());
                self.ask(&text, &["Replace it", "Save as…", "Cancel"], Ask::Overwrite { path, expected, after });
            }
            Err(Refused::Changed) => self.message(&format!("{} changed meanwhile. Nothing was saved.", path.display())),
            Err(Refused::Unmappable) => {
                let text = format!("{} can't hold some of these characters.", self.format.encoding.name());
                self.ask(&text, &["Save as UTF-8", "Cancel"], Ask::Unmappable { path, expected, after });
            }
            Err(Refused::Failed(message)) => self.message(&message),
        }
    }

    fn answer(&mut self, ask: Ask, action: DialogAction, cx: &mut Context) {
        let (button, text) = match action {
            DialogAction::Answer(button, text) => (button, text),
            DialogAction::Cancel => (usize::MAX, String::new()),
        };
        match (ask, button) {
            (Ask::Unsaved(after), 0) => self.save(after, cx),
            (Ask::Unsaved(after), 1) => self.proceed(after, cx),
            (Ask::Replace { path, expected, after }, 0) => self.write(path, Some(expected), after, cx),
            (Ask::Overwrite { path, expected, after }, 0) => self.write(path, expected, after, cx),
            (Ask::Overwrite { after, .. }, 1) => self.ask_save_as(after),
            (Ask::Changed(_), 0) => self.reload(),
            (Ask::Changed(seen), _) => self.dismissed = Some(seen),
            (Ask::Unmappable { path, expected, after }, 0) => {
                self.format.encoding = UTF_8;
                self.write(path, expected, after, cx);
            }
            (Ask::GoTo, 0) => match text.trim().parse() {
                Ok(line) => self.editor.go_to(line),
                Err(_) => self.message(&format!("\"{}\" isn't a line number.", text.trim())),
            },
            _ => {}
        }
    }

    fn chosen(&mut self, chosen: Chosen, path: PathBuf, cx: &mut Context) {
        match chosen {
            Chosen::Open => self.load(&path, None),
            Chosen::SaveAs(after) if self.path.as_ref() == Some(&path) => self.write(path, self.version, after, cx),
            Chosen::SaveAs(after) => match version(&path) {
                Ok(Some(expected)) => {
                    let name = path.file_name().map_or(path.to_string_lossy(), |n| n.to_string_lossy());
                    let text = format!("{name} already exists. Replace it?");
                    self.ask(&text, &["Replace", "Cancel"], Ask::Replace { path, expected, after });
                }
                Ok(None) => self.write(path, None, after, cx),
                Err(message) => self.message(&message),
            },
        }
    }

    /// Back in front: the file may have changed.
    fn check_disk(&mut self) {
        let (Some(path), Some(old), None) = (&self.path, self.version, &self.modal) else { return };
        match version(path) {
            Ok(Some(now)) if now != old && !self.modified() => self.reload(),
            Ok(Some(now)) if now != old && self.dismissed != Some(now) => {
                let text = format!("{} changed on disk, and here too. Load it again and lose your changes?", self.name());
                self.ask(&text, &["Load it again", "Keep mine"], Ask::Changed(now));
            }
            Ok(None) => {
                // Saving makes it again.
                self.version = None;
                self.dismissed = None;
                self.note = format!("{} is gone from the disk.", self.name());
            }
            _ => {}
        }
    }

    fn open_find(&mut self, replacing: bool) {
        let word = self.editor.selected_word();
        let bar = self.find.get_or_insert_with(FindBar::new);
        bar.replacing |= replacing;
        if let Some(word) = word {
            bar.field.set_text(&word);
        }
        bar.field.select_all();
        self.set_focus(Focus::Find);
        self.relayout = true;
        self.search(false);
    }

    fn close_find(&mut self) {
        self.find = None;
        self.editor.set_find(None);
        self.set_focus(Focus::Text);
        self.relayout = true;
    }

    /// Takes the search as typed and set, and shows its matches; with
    /// `go`, selects the nearest.
    fn search(&mut self, go: bool) {
        let Some(bar) = &mut self.find else { return };
        bar.find.needle = bar.field.text().to_owned();
        bar.options.set_on(CASE, bar.find.case);
        bar.options.set_on(WORD, bar.find.word);
        self.editor.set_find(Some(bar.find.clone()));
        if go && !bar.find.needle.is_empty() {
            self.editor.find_here(&bar.find);
        }
        self.count();
    }

    fn count(&mut self) {
        let Some(bar) = &mut self.find else { return };
        bar.result = match self.editor.count(&bar.find) {
            _ if bar.find.needle.is_empty() => String::new(),
            (_, 0) => "No matches".into(),
            (0, 1) => "1 match".into(),
            (0, n) => format!("{n} matches"),
            (i, n) => format!("{i} of {n}"),
        };
    }

    fn find_next(&mut self, forward: bool) {
        match &self.find {
            Some(bar) if !bar.find.needle.is_empty() => {
                self.editor.find(&bar.find, forward);
                self.count();
            }
            _ => self.open_find(false),
        }
    }

    fn replace(&mut self, all: bool) {
        let Some(bar) = &self.find else { return };
        let with = bar.with.text().to_owned();
        if all {
            let n = self.editor.replace_all(&bar.find, &with);
            self.note = format!("Replaced {n} {}.", if n == 1 { "match" } else { "matches" });
        } else {
            self.editor.replace(&bar.find, &with);
        }
        self.count();
    }

    /// One of the menus, under its word or at the pointer.
    fn open_menu(&mut self, which: usize, at: Option<(i32, i32)>, cx: &mut Context) {
        let item = |label: &str, keys: &str, choice| (MenuItem::new(label).keys(keys), Some(choice));
        let rule = || (MenuItem::separator(), None);
        let icon = |(item, choice): (MenuItem, Option<Choice>), icon| (item.icon(icon), choice);
        let selected = self.editor.selected_size().is_some();
        let edits = |n: &Self| vec![
            (MenuItem::new("Undo").keys("Ctrl+Z").icon(Icon::Undo).enabled(n.editor.can_undo()), Some(Choice::Key('z'))),
            (MenuItem::new("Redo").keys("Ctrl+Y").icon(Icon::Redo).enabled(n.editor.can_redo()), Some(Choice::Key('y'))),
            rule(),
            (MenuItem::new("Cut").keys("Ctrl+X").icon(Icon::Cut).enabled(selected), Some(Choice::Key('x'))),
            (MenuItem::new("Copy").keys("Ctrl+C").icon(Icon::Copy).enabled(selected), Some(Choice::Key('c'))),
            icon(item("Paste", "Ctrl+V", Choice::Key('v')), Icon::Paste),
            rule(),
            item("Select all", "Ctrl+A", Choice::Key('a')),
        ];
        let items = match which {
            FILE => {
                let mut items = vec![
                    icon(item("New window", "Ctrl+N", Choice::New), Icon::NewFile),
                    icon(item("Open…", "Ctrl+O", Choice::Open), Icon::OpenFolder),
                    icon(item("Save", "Ctrl+S", Choice::Save), Icon::Save),
                    item("Save as…", "Ctrl+Shift+S", Choice::SaveAs),
                    rule(),
                ];
                let current = self.path.clone();
                let recent = self.settings.recent.iter().enumerate().filter(|(_, p)| Some(*p) != current.as_ref());
                items.extend(recent.map(|(i, p)| item(&short(p), "", Choice::Recent(i))));
                if items.len() > 5 {
                    items.push(rule());
                }
                items.extend([
                    (MenuItem::new("Reopen in another encoding…").enabled(self.version.is_some()), Some(Choice::Reopen)),
                    item("Save in another encoding…", "", Choice::Encode),
                    (MenuItem::new("Windows line ends (CRLF)").on(self.format.crlf), Some(Choice::Crlf)),
                    rule(),
                    item("Close", "Ctrl+W", Choice::Close),
                ]);
                items
            }
            EDIT => {
                let mut items = edits(self);
                items.extend([
                    rule(),
                    icon(item("Find…", "Ctrl+F", Choice::Find), Icon::Search),
                    icon(item("Replace…", "Ctrl+H", Choice::Replace), Icon::Replace),
                    item("Go to line…", "Ctrl+G", Choice::GoTo),
                    rule(),
                    item("Duplicate line", "Ctrl+D", Choice::Key('d')),
                    item("Delete line", "Ctrl+Shift+K", Choice::DeleteLine),
                    icon(item("Insert date and time", "F5", Choice::Time), Icon::Clock),
                ]);
                items
            }
            VIEW => vec![
                (MenuItem::new("Wrap long lines").keys("Alt+Z").on(self.settings.wrap), Some(Choice::Wrap)),
                (MenuItem::new("Line numbers").on(self.settings.numbers), Some(Choice::Numbers)),
            ],
            _ => {
                let mut items = edits(self);
                items.extend([rule(), icon(item("Find…", "Ctrl+F", Choice::Find), Icon::Search)]);
                items
            }
        };
        let below = self.tools.place_of(which.min(VIEW));
        self.request_menu(items, at.unwrap_or((below.x, below.y + below.h + 2)), cx);
    }

    fn request_menu(&mut self, items: Vec<(MenuItem, Option<Choice>)>, (x, y): (i32, i32), cx: &mut Context) {
        let (items, choices) = items.into_iter().unzip();
        self.menu = choices;
        cx.menu = Some(MenuRequest { items, x, y });
    }

    fn encodings(&mut self, choice: fn(usize) -> Choice, cx: &mut Context) {
        let current = self.format.encoding;
        let items = ENCODINGS.iter().enumerate().map(|(i, &(e, name))| (MenuItem::new(name).on(e == current), Some(choice(i)))).collect();
        let below = self.tools.place_of(FILE);
        self.request_menu(items, (below.x, below.y + below.h + 2), cx);
    }

    fn choose(&mut self, choice: Choice, cx: &mut Context) {
        match choice {
            // Another notepad, empty, in the same host process.
            Choice::New => cx.open.push(("notepad".into(), String::new())),
            Choice::Open => self.leave(After::Open(None), cx),
            Choice::Recent(i) => if let Some(path) = self.settings.recent.get(i).cloned() { self.leave(After::Open(Some(path)), cx) },
            Choice::Save => self.save(After::Stay, cx),
            Choice::SaveAs => self.ask_save_as(After::Stay),
            Choice::Reopen => self.encodings(Choice::ReopenIn, cx),
            Choice::Encode => self.encodings(Choice::EncodeIn, cx),
            Choice::ReopenIn(_) if self.modified() => self.message("Save the changes first."),
            Choice::ReopenIn(i) => if let Some(path) = self.path.clone() { self.load(&path, Some(ENCODINGS[i].0)) },
            Choice::EncodeIn(i) => {
                self.format.encoding = ENCODINGS[i].0;
                // UTF-16 needs its mark to be told from other files.
                self.format.bom = self.format.encoding.output_encoding() != self.format.encoding;
                self.note = format!("The next save uses {}.", ENCODINGS[i].1);
            }
            Choice::Crlf => self.format.crlf = !self.format.crlf,
            Choice::Close => self.leave(After::Close, cx),
            Choice::Key(c) => {
                let mods = Mods { ctrl: true, ..Mods::default() };
                self.type_in(&Event::Key { key: Key::Char(c), mods, text: None }, cx);
            }
            Choice::DeleteLine => {
                let mods = Mods { ctrl: true, shift: true, alt: false };
                self.type_in(&Event::Key { key: Key::Char('k'), mods, text: None }, cx);
            }
            Choice::Find => self.open_find(false),
            Choice::Replace => self.open_find(true),
            Choice::GoTo => {
                let text = format!("Line, 1 to {}:", self.editor.line_count());
                let mut dialog = Dialog::new("Go to line", &text, Some(&self.editor.position().0.to_string()), &["Go", "Cancel"]);
                dialog.field().unwrap().select_all();
                self.show(Modal::Dialog(dialog, Ask::GoTo));
            }
            Choice::Time => {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
                self.editor.insert(&crate::local_time(now.as_secs() as i64));
            }
            Choice::Wrap => {
                self.settings.wrap = !self.settings.wrap;
                self.fit_editor();
                settings::save("notepad", &self.settings.text());
            }
            Choice::Numbers => {
                self.settings.numbers = !self.settings.numbers;
                self.fit_editor();
                settings::save("notepad", &self.settings.text());
            }
        }
    }

    fn shortcut(&mut self, key: Key, m: Mods, cx: &mut Context) -> bool {
        let Mods { ctrl, shift, alt } = m;
        match (key, ctrl, shift, alt) {
            (Key::Char('n'), true, false, false) => self.choose(Choice::New, cx),
            (Key::Char('o'), true, false, false) => self.choose(Choice::Open, cx),
            (Key::Char('s'), true, false, false) => self.choose(Choice::Save, cx),
            (Key::Char('s'), true, true, false) => self.choose(Choice::SaveAs, cx),
            (Key::Char('w'), true, false, false) => self.choose(Choice::Close, cx),
            (Key::Char('f'), true, false, false) => self.choose(Choice::Find, cx),
            (Key::Char('h'), true, false, false) => self.choose(Choice::Replace, cx),
            (Key::Char('g'), true, false, false) => self.choose(Choice::GoTo, cx),
            (Key::F(5), false, false, false) => self.choose(Choice::Time, cx),
            (Key::Char('z'), false, false, true) => self.choose(Choice::Wrap, cx),
            (Key::F(3), false, back, false) => self.find_next(!back),
            (Key::Char('c'), false, false, true) if self.find.is_some() => self.option(CASE),
            (Key::Char('w'), false, false, true) if self.find.is_some() => self.option(WORD),
            (Key::Enter, true, false, true) if self.find.is_some() => self.replace(true),
            (Key::Escape, false, false, false) if self.find.is_some() => self.close_find(),
            (Key::Tab, false, _, false) if self.focus != Focus::Text => {
                let replacing = self.find.as_ref().is_some_and(|f| f.replacing);
                self.set_focus(if replacing && self.focus == Focus::Find { Focus::With } else { Focus::Find });
            }
            (Key::Char('f'), false, false, true) | (Key::F(10), false, false, false) => self.open_menu(FILE, None, cx),
            (Key::Char('e'), false, false, true) => self.open_menu(EDIT, None, cx),
            (Key::Char('v'), false, false, true) => self.open_menu(VIEW, None, cx),
            (Key::F(10), false, true, false) => {
                let at = self.editor.ime_rect().unwrap_or(self.editor.rect);
                self.open_menu(usize::MAX, Some((at.x, at.y + at.h)), cx);
            }
            _ => return false,
        }
        true
    }

    fn option(&mut self, which: usize) {
        match (&mut self.find, which) {
            (Some(bar), CASE) => bar.find.case = !bar.find.case,
            (Some(bar), WORD) => bar.find.word = !bar.find.word,
            _ => {}
        }
        self.search(true);
    }

    /// Sends the text that has the focus an event.
    fn type_in(&mut self, e: &Event, cx: &mut Context) {
        match (&mut self.find, self.focus) {
            (Some(bar), Focus::Find) => match bar.field.event(e, cx) {
                Some(FieldAction::Changed) => self.search(true),
                Some(FieldAction::Enter) => self.find_next(!matches!(e, Event::Key { mods, .. } if mods.shift)),
                _ => {}
            },
            (Some(bar), Focus::With) => {
                if let Some(FieldAction::Enter) = bar.with.event(e, cx) {
                    self.replace(false);
                }
            }
            _ => {
                if self.editor.event(e, cx) == Some(EditorAction::Changed) {
                    self.count();
                }
            }
        }
    }

    fn pointer(&mut self, e: &Event, cx: &mut Context) {
        match self.titlebar.event(e) {
            Some(TitleAction::Close) => return self.leave(After::Close, cx),
            Some(TitleAction::Minimize) => return cx.minimize = true,
            Some(TitleAction::Maximize) => return cx.maximize = true,
            Some(TitleAction::Move) => return cx.start_move = true,
            None => {}
        }
        match self.tools.event(e) {
            Some(menu @ (FILE | EDIT | VIEW)) => self.open_menu(menu, None, cx),
            Some(NEW) => self.choose(Choice::New, cx),
            Some(OPEN) => self.choose(Choice::Open, cx),
            Some(SAVE) => self.choose(Choice::Save, cx),
            Some(UNDO) => self.choose(Choice::Key('z'), cx),
            Some(REDO) => self.choose(Choice::Key('y'), cx),
            Some(FIND) => if self.find.is_some() { self.close_find() } else { self.open_find(false) },
            Some(WRAP) => self.choose(Choice::Wrap, cx),
            Some(NUMBERS) => self.choose(Choice::Numbers, cx),
            _ => {}
        }
        if let Event::Down { x, y, button, .. } = *e {
            let over = |r: Rect| r.contains(x, y);
            let focus = match &self.find {
                Some(f) if over(f.field.rect) => Focus::Find,
                Some(f) if f.replacing && over(f.with.rect) => Focus::With,
                _ if over(self.editor.rect) => Focus::Text,
                _ => self.focus,
            };
            self.set_focus(focus);
            if button == Button::Right && over(self.editor.rect) {
                return self.open_menu(usize::MAX, Some((x, y)), cx);
            }
        }
        if let Some(bar) = &mut self.find {
            // Both fields see drags end.
            bar.field.event(e, cx);
            bar.with.event(e, cx);
            let (option, close, action) = (bar.options.event(e), bar.close.event(e), bar.actions.event(e));
            if close.is_some() {
                return self.close_find();
            }
            match option {
                Some(which @ (CASE | WORD)) => self.option(which),
                Some(which) => self.find_next(which != PREVIOUS),
                None => {}
            }
            if let Some(which) = action {
                self.replace(which == 1);
            }
        }
        self.editor.event(e, cx);
    }

    fn refresh(&mut self, cx: &mut Context) {
        let title = self.make_title();
        if title != self.title {
            self.titlebar.set_title(&title);
            cx.title = Some(title.clone());
            self.title = title;
        }
        self.tools.set_enabled(SAVE, self.modified() || self.version.is_none());
        self.tools.set_enabled(UNDO, self.editor.can_undo());
        self.tools.set_enabled(REDO, self.editor.can_redo());
        self.tools.set_on(FIND, self.find.is_some());
        self.tools.set_on(WRAP, self.settings.wrap);
        self.tools.set_on(NUMBERS, self.settings.numbers);
        let (line, column) = self.editor.position();
        let hint = self.tools.hint().filter(|h| !h.is_empty())
            .or_else(|| self.find.as_ref().and_then(|f| f.options.hint().or_else(|| f.actions.hint()).or_else(|| f.close.hint())));
        let left = match (hint, self.editor.selected_size()) {
            (Some(hint), _) => hint.to_owned(),
            _ if !self.note.is_empty() => self.note.clone(),
            (None, Some((n, lines))) => {
                let lines = if lines > 1 { format!(", {lines} lines") } else { String::new() };
                format!("Ln {line}, Col {column}    {n} selected{lines}")
            }
            _ => format!("Ln {line}, Col {column}"),
        };
        self.status.set(&left);
        let encoding = ENCODINGS.iter().find(|e| e.0 == self.format.encoding).map_or(self.format.encoding.name(), |e| e.1.split(" (").next().unwrap());
        let count = self.editor.line_count();
        let lines = if count == 1 { "1 line".into() } else { format!("{count} lines") };
        self.status.set_right(&format!("{lines}    {encoding}{}    {}", if self.format.bom { " BOM" } else { "" }, if self.format.crlf { "CRLF" } else { "LF" }));
    }
}

/// A path for a menu: from the home folder, its end when it is long.
fn short(path: &Path) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from).filter(|h| h.as_path() != Path::new("/"));
    let text = match home.and_then(|h| path.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(below) => format!("~/{}", below.display()),
        None => path.display().to_string(),
    };
    let mut from = 0;
    while rdui::width(&text[from..]) > 40 {
        from += text[from..].chars().next().map_or(1, char::len_utf8);
    }
    if from == 0 { text } else { format!("…{}", &text[from..]) }
}

impl App for Notepad {
    fn title(&self) -> String {
        self.title.clone()
    }

    fn glass(&self) -> Glass {
        Glass::Light
    }

    fn opaque(&self) -> Vec<Rect> {
        // The card without its round corners.
        let r = self.card();
        vec![Rect::new(r.x + CARD, r.y, r.w - 2 * CARD, r.h), Rect::new(r.x, r.y + CARD, r.w, r.h - 2 * CARD)]
    }

    fn event(&mut self, e: &Event, cx: &mut Context) {
        if matches!(e, Event::Key { .. } | Event::Down { .. } | Event::Input(_)) {
            self.note.clear();
        }
        match e {
            Event::Resize { width, height } => {
                self.size = (*width, *height);
                self.relayout = true;
            }
            Event::Close if self.modal.is_none() => self.leave(After::Close, cx),
            Event::Focus(on) => {
                self.titlebar.event(e);
                self.active = *on;
                self.set_focus(self.focus);
                if *on {
                    self.check_disk();
                }
            }
            Event::Maximized(_) => {
                self.titlebar.event(e);
            }
            Event::Menu(chosen) => {
                let choices = std::mem::take(&mut self.menu);
                if let Some(choice) = chosen.and_then(|i| *choices.get(i)?) {
                    self.choose(choice, cx);
                }
            }
            _ if self.modal.is_some() => {
                if matches!(e, Event::Down { .. } | Event::Move { .. } | Event::Leave) {
                    // The title bar still works behind it, except to close.
                    match self.titlebar.event(e) {
                        Some(TitleAction::Minimize) => cx.minimize = true,
                        Some(TitleAction::Maximize) => cx.maximize = true,
                        Some(TitleAction::Move) => cx.start_move = true,
                        _ => {}
                    }
                }
                match self.modal.take().unwrap() {
                    Modal::Dialog(mut dialog, ask) => match dialog.event(e, cx) {
                        Some(action) => {
                            self.closed_modal();
                            self.answer(ask, action, cx);
                        }
                        None => self.modal = Some(Modal::Dialog(dialog, ask)),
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
                }
            }
            Event::Key { key, mods, .. } if self.shortcut(*key, *mods, cx) => {}
            Event::Key { .. } | Event::Input(_) | Event::Paste(_) => self.type_in(e, cx),
            _ => self.pointer(e, cx),
        }
        self.refresh(cx);
    }

    fn paint(&mut self, c: &mut Canvas) {
        let fresh = std::mem::take(&mut self.relayout);
        if fresh {
            self.layout();
            c.surface(Rect::new(0, 0, self.size.0, self.size.1), theme::CHROME);
            c.round(self.card(), CARD, theme::BACKGROUND);
        }
        // Behind a dialog, only a new layout paints: the rest stays dimmed.
        if self.modal.is_none() || fresh {
            self.titlebar.paint(c);
            self.tools.paint(c);
            if let Some(f) = &mut self.find {
                f.paint(c);
            }
            self.editor.paint(c);
            self.status.paint(c);
        }
        if let Some(m) = &mut self.modal {
            m.paint(c);
        }
    }

    fn ime(&self) -> Option<(Rect, Purpose)> {
        let rect = match (&self.modal, &self.find, self.focus) {
            (Some(m), ..) => m.ime_rect(),
            (None, Some(f), Focus::Find) => f.field.ime_rect(),
            (None, Some(f), Focus::With) => f.with.ime_rect(),
            _ => self.editor.ime_rect(),
        };
        rect.map(|r| (r, Purpose::Text))
    }
}

impl Notepad {
    /// The text behind repaints whole, and takes the keyboard back.
    fn closed_modal(&mut self) {
        self.relayout = true;
        self.set_focus(self.focus);
    }
}
