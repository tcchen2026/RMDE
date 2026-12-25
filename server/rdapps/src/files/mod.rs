// SPDX-License-Identifier: Apache-2.0
//! The file manager: folders as a sortable list, places at the side, and a
//! trash. Reading, copying and deleting run on worker threads, so a slow
//! disk or a large tree never stalls the desktop.
mod apps;
mod folder;
mod ops;
mod pathbar;
mod trash;
#[cfg(test)]
mod tests;

pub use apps::{set_apps, FileApp};

use crate::settings;
use folder::{Entry, Key as Order, Listing, Pending};
use ops::{Clash, Job, Task};
use pathbar::{PathAction, PathBar};
use rdui::widgets::{
    Column, Dialog, DialogAction, Field, FieldAction, List, ListAction, MenuItem, Row, StatusBar, TitleAction, TitleBar, Toolbar,
    CARD, CONTROL, GAP, LIGHT, STATUS, TOOLS,
};
use rdui::{human_size, theme, App, Button, Canvas, Context, Event, Glass, Icon, Key, MenuRequest, Mods, Purpose, Rect};
use std::cell::RefCell;
use std::collections::{BTreeSet, VecDeque};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(crate) fn io_error(path: &Path) -> impl Fn(std::io::Error) -> String + '_ {
    move |e| {
        let text = e.to_string();
        format!("{}: {}", path.display(), text.split(" (os error").next().unwrap_or(&text))
    }
}

/// Files copied or cut in any window, until something else is copied.
#[derive(Clone, Debug, PartialEq)]
struct Clip {
    paths: Vec<PathBuf>,
    cut: bool,
}

thread_local! {
    // Every window runs on the host's event loop.
    static CLIP: RefCell<Option<Clip>> = const { RefCell::new(None) };
}

impl Clip {
    /// Their paths, which other apps paste.
    fn text(&self) -> String {
        self.paths.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("\n")
    }

    fn get() -> Option<Self> {
        CLIP.with_borrow(Clone::clone)
    }
}

/// The host's clipboard holds something new: `text`, or a copy made on the
/// viewer's computer. Files copied here before no longer paste.
pub fn clipboard_changed(text: Option<&str>) {
    CLIP.with_borrow_mut(|clip| {
        if clip.as_ref().is_some_and(|c| text != Some(c.text().as_str())) {
            *clip = None;
        }
    });
}

/// What the user chose for every window.
#[derive(Clone, Debug, PartialEq)]
struct Settings {
    hidden: bool,
    side: bool,
    order: Order,
    descending: bool,
    bookmarks: Vec<PathBuf>,
}

const ORDERS: [(&str, &str, Order); 4] =
    [("name", "Name", Order::Name), ("size", "Size", Order::Size), ("modified", "Modified", Order::Modified), ("kind", "Type", Order::Kind)];

impl Settings {
    fn load() -> Self {
        Self::parse(&settings::load("files"))
    }

    fn save(&self) {
        settings::save("files", &self.text());
    }

    fn parse(text: &str) -> Self {
        let mut s = Self { hidden: false, side: true, order: Order::Name, descending: false, bookmarks: vec![] };
        for (key, value) in settings::pairs(text) {
            match key {
                "hidden" => s.hidden = value == "yes",
                "side" => s.side = value != "no",
                "descending" => s.descending = value == "yes",
                "order" => s.order = ORDERS.iter().find(|o| o.0 == value).map_or(Order::Name, |o| o.2),
                "bookmark" => s.bookmarks.push(value.into()),
                _ => {}
            }
        }
        s
    }

    fn text(&self) -> String {
        let order = ORDERS.iter().find(|o| o.2 == self.order).map_or("name", |o| o.0);
        let [hidden, side, descending] = [self.hidden, self.side, self.descending].map(settings::yes);
        format!("hidden={hidden}\nside={side}\norder={order}\ndescending={descending}\n{}", settings::paths("bookmark", &self.bookmarks))
    }
}

/// What the window shows.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Place {
    Folder(PathBuf),
    Trash,
    /// Names containing the words, below the folder.
    Search(PathBuf, String),
}

impl Place {
    /// The folder commands such as New folder act in.
    fn folder(&self) -> Option<&Path> {
        match self {
            Place::Folder(dir) => Some(dir),
            _ => None,
        }
    }

    fn title(&self) -> String {
        match self {
            Place::Folder(dir) if Some(dir.as_os_str()) == std::env::var_os("HOME").as_deref() => "Home".into(),
            Place::Folder(dir) => dir.file_name().map_or("File system".into(), |n| n.to_string_lossy().into_owned()),
            Place::Trash => "Trash".into(),
            Place::Search(_, words) => format!("Search: {words}"),
        }
    }
}

/// A place visited, and how it was left.
#[derive(Clone, Debug)]
struct Stop {
    place: Place,
    selected: BTreeSet<String>,
    top: usize,
}

/// What a menu's item does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    Open,
    /// The menu of apps for the file, that of all apps, and a row of either.
    OpenWith,
    OpenWithAny,
    OpenIn(usize),
    Notepad,
    OpenWindow,
    Cut,
    Copy,
    Paste,
    /// From the viewer's computer, and to it.
    Upload,
    Transfer,
    Duplicate,
    Rename,
    Trash,
    Delete,
    Restore,
    Empty,
    Extract,
    Zip,
    Tar,
    CopyPath,
    Bookmark,
    Properties,
    NewFolder,
    NewFile,
    NewWindow,
    Terminal,
    SelectAll,
    Order(Order),
    Descending(bool),
    Hidden,
    Side,
    /// On the side pane's place that was right-clicked.
    SideOpen,
    SideWindow,
    SideRemove,
}

/// What a dialog asks.
#[derive(Clone, Debug, PartialEq)]
enum Ask {
    Message,
    NewFolder,
    NewFile,
    Rename(PathBuf),
    /// For good: from a folder, or from the trash.
    Delete(Task),
    Clash(Task),
    /// The file, and its permissions as they were.
    Properties(PathBuf, u32),
}

/// Watches a folder for changes by others.
struct Watch(OwnedFd);

impl Watch {
    fn new(dir: &Path) -> Option<Self> {
        use rustix::fs::inotify::{add_watch, init, CreateFlags, WatchFlags as W};
        let fd = init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC).ok()?;
        let changes = W::CREATE | W::DELETE | W::MOVED_FROM | W::MOVED_TO | W::CLOSE_WRITE | W::ATTRIB | W::DELETE_SELF | W::MOVE_SELF | W::ONLYDIR;
        add_watch(&fd, dir, changes).ok()?;
        Some(Self(fd))
    }

    /// Whether anything happened.
    fn drain(&self) -> bool {
        let mut buffer = [0; 4096];
        let mut any = false;
        while rustix::io::read(&self.0, &mut buffer[..]).is_ok_and(|n| n > 0) {
            any = true;
        }
        any
    }
}

/// The side pane's rows, beside their headings.
#[derive(Clone, Debug, PartialEq)]
enum SideItem {
    Heading,
    Folder(PathBuf),
    Bookmark(PathBuf),
    Trash,
}

// The commands' numbers in their toolbars.
const BACK: usize = 0;
const FORWARD: usize = 1;
const UP: usize = 2;
const NEW: usize = 0;
const CUT: usize = 1;
const COPY: usize = 2;
const PASTE: usize = 3;
const RENAME: usize = 4;
const DELETE: usize = 5;
const SORT: usize = 6;
const VIEW: usize = 7;
const TERMINAL: usize = 8;

/// The most a search shows.
const FOUND: usize = 2000;
/// How long to wait for a folder before showing that it loads.
const PATIENCE: Duration = Duration::from_millis(60);
const SIDE: i32 = 176;

pub struct Files {
    place: Place,
    /// Everything there, and the rows shown of it.
    entries: Vec<Entry>,
    shown: Vec<usize>,
    /// The trash's deletion times, beside `entries`.
    deleted: Vec<String>,
    skipped: bool,
    free: Option<u64>,
    settings: Settings,
    history: Vec<Stop>,
    at: usize,
    reading: Option<(Pending<Result<(Listing, Vec<String>), String>>, Stop)>,
    stop_search: Arc<AtomicBool>,
    watch: Option<Watch>,
    /// When to look again after a change, and when that last happened.
    reload_at: Option<Instant>,
    reloaded: Instant,
    titlebar: TitleBar,
    nav: Toolbar,
    path: PathBar,
    search: Field,
    tools: Toolbar,
    trash_tools: Toolbar,
    side: List,
    side_items: Vec<SideItem>,
    list: List,
    status: StatusBar,
    dialog: Option<(Dialog, Ask)>,
    menu: Vec<Option<Choice>>,
    /// The apps that menu listed.
    openers: Vec<String>,
    side_menu: usize,
    job: Option<Job>,
    queue: VecDeque<Task>,
    transferring: bool,
    typed: (String, Option<Instant>),
    size: (i32, i32),
    title: String,
    relayout: bool,
}

impl Files {
    pub fn new(dir: &Path) -> Self {
        let mut search = Field::new("").with_hint(Icon::Search, "Search").on_frame(LIGHT);
        search.set_focused(false);
        let mut list = List::new(vec![
            Column { title: "Name".into(), width: 0, right: false },
            Column { title: "Size".into(), width: 9, right: true },
            Column { title: "Modified".into(), width: 16, right: false },
            Column { title: "Type".into(), width: 17, right: false },
        ]).with_many();
        list.set_focused(true);
        let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from);
        let mut f = Self {
            place: Place::Folder("/".into()),
            entries: Vec::new(),
            shown: Vec::new(),
            deleted: Vec::new(),
            skipped: false,
            free: None,
            settings: Settings::load(),
            history: Vec::new(),
            at: 0,
            reading: None,
            stop_search: Arc::default(),
            watch: None,
            reload_at: None,
            reloaded: Instant::now(),
            titlebar: TitleBar::new("").with_icon(Icon::Folder),
            nav: Toolbar::new().icon(Icon::Back, "Back  Alt+Left").icon(Icon::Forward, "Forward  Alt+Right").icon(Icon::Up, "Up  Backspace"),
            path: PathBar::new(),
            search,
            tools: Toolbar::new().labelled(Icon::Plus, "New", "New folder or file").separator()
                .icon(Icon::Cut, "Cut  Ctrl+X").icon(Icon::Copy, "Copy  Ctrl+C").icon(Icon::Paste, "Paste  Ctrl+V")
                .icon(Icon::Rename, "Rename  F2").icon(Icon::Delete, "Move to trash  Delete").separator()
                .labelled(Icon::Sort, "Sort", "Sort by name, size, time or type").labelled(Icon::List, "View", "Hidden files and the side pane")
                .spring().icon(Icon::Prompt, "Open a terminal here"),
            trash_tools: Toolbar::new().labelled(Icon::Undo, "Restore", "Put the selected files back where they were")
                .labelled(Icon::Delete, "Delete", "Delete the selected files for good").separator()
                .labelled(Icon::Delete, "Empty trash", "Delete everything in the trash for good"),
            side: List::plain().on_frame(),
            side_items: Vec::new(),
            list,
            status: StatusBar::new(),
            dialog: None,
            menu: Vec::new(),
            openers: Vec::new(),
            side_menu: 0,
            job: None,
            queue: VecDeque::new(),
            transferring: false,
            typed: Default::default(),
            size: (0, 0),
            title: String::new(),
            relayout: false,
        };
        f.show_order();
        f.fill_side();
        f.path.show(Path::new("/"));
        let start = if dir.is_dir() { dir.to_path_buf() } else { home };
        f.visit(Place::Folder(start));
        if !dir.is_dir() {
            f.message(&format!("{} isn't a folder.", dir.display()));
        }
        f
    }

    /// Goes to a new place, dropping what was ahead in the history.
    fn visit(&mut self, place: Place) {
        let place = match place {
            Place::Folder(dir) => match std::fs::canonicalize(&dir) {
                Ok(dir) if dir.to_str().is_some() => Place::Folder(dir),
                Ok(_) => return self.message("The folder path isn't UTF-8."),
                Err(e) => return self.message(&io_error(&dir)(e)),
            },
            other => other,
        };
        self.leave();
        let stop = Stop { place, selected: BTreeSet::new(), top: 0 };
        self.history.truncate(self.at + 1);
        self.history.push(stop.clone());
        self.at = self.history.len() - 1;
        self.read(stop);
    }

    /// Notes how the current place looks, to come back to it.
    fn leave(&mut self) {
        let (selected, top) = (self.selected_names(), self.list.top());
        if let Some(stop) = self.history.get_mut(self.at) {
            (stop.selected, stop.top) = (selected, top);
        }
        self.stop_search.store(true, Ordering::Relaxed);
    }

    fn step(&mut self, back: bool) {
        let to = if back { self.at.checked_sub(1) } else { Some(self.at + 1).filter(|&i| i < self.history.len()) };
        if let Some(to) = to {
            self.leave();
            self.at = to;
            self.read(self.history[to].clone());
        }
    }

    fn up(&mut self) {
        let Some(parent) = self.place.folder().and_then(Path::parent).map(Path::to_path_buf) else { return };
        let child = self.place.folder().and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned());
        self.visit(Place::Folder(parent));
        self.select_names(&child.into_iter().collect());
    }

    /// Reads a place on a thread. A quick answer shows at once.
    fn read(&mut self, stop: Stop) {
        let (place, hidden) = (stop.place.clone(), self.settings.hidden);
        self.stop_search = Arc::default();
        let cancel = self.stop_search.clone();
        let work = move || match place {
            Place::Folder(dir) => folder::read(&dir).map(|l| (l, vec![])),
            Place::Search(root, words) => Ok((folder::search(&root, &words, hidden, FOUND, &cancel), vec![])),
            Place::Trash => {
                let (entries, deleted) = trash::list().into_iter().unzip();
                Ok((Listing { entries, ..Listing::default() }, deleted))
            }
        };
        match Pending::start(work) {
            Ok(pending) => {
                self.reading = Some((pending, stop));
                self.finish_reading(PATIENCE);
            }
            Err(e) => self.message(&e.to_string()),
        }
    }

    fn finish_reading(&mut self, patience: Duration) {
        let Some((pending, stop)) = self.reading.take() else { return };
        let Some(answer) = pending.take(patience) else {
            if stop.place != self.place {
                // Something to look at until it comes.
                self.enter(stop.place.clone());
                self.list.set_rows(vec![]);
                self.list.set_empty(if matches!(stop.place, Place::Search(..)) { "Searching…" } else { "Loading…" });
            }
            self.reading = Some((pending, stop));
            return;
        };
        match answer.and_then(|a| a) {
            Ok((listing, deleted)) => {
                if stop.place != self.place {
                    self.enter(stop.place.clone());
                }
                (self.entries, self.deleted) = (listing.entries, deleted);
                (self.skipped, self.free) = (listing.skipped, listing.free);
                self.arrange(&stop.selected, stop.top);
            }
            Err(message) => {
                // Stay where the window still shows something.
                if stop.place != self.place {
                    self.history.retain(|s| s.place != stop.place);
                    self.at = self.history.iter().rposition(|s| s.place == self.place).unwrap_or(0);
                }
                self.message(&message);
            }
        }
    }

    /// Takes the look of a place, before its entries.
    fn enter(&mut self, place: Place) {
        self.entries.clear();
        self.shown.clear();
        self.deleted.clear();
        match &place {
            Place::Folder(dir) => self.path.show(dir),
            Place::Trash => self.path.show_name(Icon::Delete, "Trash"),
            Place::Search(root, _) => self.path.show_name(Icon::Search, &format!("Results in {}", root.display())),
        }
        self.watch = match &place {
            Place::Folder(dir) => Watch::new(dir),
            Place::Trash => Watch::new(&trash::home().join("info")),
            Place::Search(..) => None,
        };
        if !matches!(place, Place::Search(..)) {
            self.search.set_text("");
        }
        let trash = matches!(place, Place::Trash) != matches!(self.place, Place::Trash);
        self.place = place;
        if trash {
            self.relayout = true;
        }
        self.mark_side();
    }

    /// Sorts and filters the entries into rows, selecting `names`.
    fn arrange(&mut self, names: &BTreeSet<String>, top: usize) {
        let words = self.search.text().to_lowercase();
        let filter = matches!(self.place, Place::Folder(_)) && !words.is_empty();
        if !matches!(self.place, Place::Trash) {
            folder::sort(&mut self.entries, self.settings.order, self.settings.descending);
        }
        let hidden = self.settings.hidden || matches!(self.place, Place::Trash);
        self.shown = (0..self.entries.len()).filter(|&i| {
            let e = &self.entries[i];
            (hidden || !e.name.starts_with('.')) && (!filter || e.name.to_lowercase().contains(&words))
        }).collect();
        let cut = Clip::get().filter(|c| c.cut).map(|c| c.paths).unwrap_or_default();
        let rows = self.shown.iter().map(|&i| {
            let e = &self.entries[i];
            let (icon, kind) = e.kind();
            let size = if e.dir { String::new() } else { human_size(e.size) };
            let (when, last) = match self.place {
                Place::Trash => (self.deleted[i].clone(), e.place.clone()),
                Place::Search(..) => (e.modified.map(crate::local_time).unwrap_or_default(), if e.place.is_empty() { ".".into() } else { e.place.clone() }),
                Place::Folder(_) => (e.modified.map(crate::local_time).unwrap_or_default(), kind.into()),
            };
            Row {
                icon: Some(icon),
                mark: e.link.then_some(Icon::LinkMark),
                cells: vec![e.name.clone(), size, when, last],
                faint: e.hidden() || cut.contains(&e.path),
                heading: false,
            }
        }).collect();
        self.list.set_rows(rows);
        self.list.set_empty(match self.place {
            _ if filter => "Nothing here has that name. Enter searches below.",
            Place::Folder(_) => "This folder is empty",
            Place::Trash => "The trash is empty",
            Place::Search(..) => "Nothing found",
        });
        self.list.set_top(top);
        self.select_names(names);
    }

    fn select_names(&mut self, names: &BTreeSet<String>) {
        let rows: BTreeSet<usize> = (0..self.shown.len()).filter(|&row| names.contains(&self.entries[self.shown[row]].name)).collect();
        if rows.is_empty() {
            self.list.clear_selection();
        } else {
            self.list.select(rows);
        }
    }

    fn selected_names(&self) -> BTreeSet<String> {
        self.selected().iter().map(|e| e.name.clone()).collect()
    }

    fn reload(&mut self) {
        self.reload_at = None;
        self.reloaded = Instant::now();
        if self.reading.is_none() {
            let stop = Stop { place: self.place.clone(), selected: self.selected_names(), top: self.list.top() };
            self.read(stop);
        }
    }

    /// Sorts and filters again, without reading.
    fn rearrange(&mut self) {
        let (names, top) = (self.selected_names(), self.list.top());
        self.arrange(&names, top);
    }

    fn selected(&self) -> Vec<&Entry> {
        self.list.selection().iter().filter_map(|&row| self.entries.get(*self.shown.get(row)?)).collect()
    }

    fn paths(&self) -> Vec<PathBuf> {
        self.selected().iter().map(|e| e.path.clone()).collect()
    }

    fn show_order(&mut self) {
        let column = match self.settings.order { Order::Name => 0, Order::Size => 1, Order::Modified => 2, Order::Kind => 3 };
        self.list.set_sort(column, self.settings.descending);
    }

    fn fill_side(&mut self) {
        let mut rows = vec![Row::heading("Places")];
        self.side_items = vec![SideItem::Heading];
        let mut places = rdui::widgets::places();
        let root = places.pop();
        for (icon, name, path) in places {
            rows.push(Row::new(icon, vec![name]));
            self.side_items.push(SideItem::Folder(path));
        }
        rows.push(Row::new(Icon::Delete, vec!["Trash".into()]));
        self.side_items.push(SideItem::Trash);
        if !self.settings.bookmarks.is_empty() {
            rows.push(Row::heading("Bookmarks"));
            self.side_items.push(SideItem::Heading);
        }
        for path in &self.settings.bookmarks {
            rows.push(Row::new(Icon::Star, vec![path.file_name().map_or("/".into(), |n| n.to_string_lossy().into_owned())]));
            self.side_items.push(SideItem::Bookmark(path.clone()));
        }
        rows.push(Row::heading("Devices"));
        self.side_items.push(SideItem::Heading);
        for (icon, name, path) in root.into_iter().chain(trash::mounts().into_iter().map(|(name, path)| (Icon::Drive, name, path))) {
            rows.push(Row::new(icon, vec![name]));
            self.side_items.push(SideItem::Folder(path));
        }
        self.side.set_rows(rows);
        self.mark_side();
    }

    /// Lights the place the window shows.
    fn mark_side(&mut self) {
        let here = self.side_items.iter().position(|item| match (item, &self.place) {
            (SideItem::Folder(a) | SideItem::Bookmark(a), Place::Folder(b)) => a == b,
            (SideItem::Trash, Place::Trash) => true,
            _ => false,
        });
        match here {
            Some(row) => self.side.set_selected(row),
            None => self.side.clear_selection(),
        }
    }

    /// Whether the side pane shows: it needs room beside the list.
    fn sided(&self) -> bool {
        self.settings.side && self.size.0 >= 560
    }

    /// The content's card, inside the frame.
    fn card(&self) -> Rect {
        let top = self.tools.rect.y + self.tools.rect.h;
        let left = if self.sided() { SIDE } else { 6 };
        Rect::new(left, top, self.size.0 - left - 6, (self.size.1 - top - STATUS).max(0))
    }

    fn layout(&mut self) {
        let (w, h) = self.size;
        let r = self.titlebar.layout(w, h);
        let y = r.y + (TOOLS - CONTROL) / 2;
        self.nav.place(Rect::new(6, r.y, self.nav.natural_width(), TOOLS));
        let left = 6 + self.nav.natural_width() + 4;
        let search = (w / 4).clamp(120, 220);
        self.search.place(Rect::new(w - 8 - search, y, search, CONTROL));
        self.path.place(Rect::new(left, y, w - 8 - search - GAP - left, CONTROL));
        let tools = Rect::new(6, r.y + TOOLS - 2, w - 12, TOOLS - 2);
        self.tools.place(tools);
        self.trash_tools.place(tools);
        let card = self.card();
        self.list.place(Rect::new(card.x + 2, card.y + 5, card.w - 4, (card.h - 10).max(0)));
        self.side.place(if self.sided() { Rect::new(2, card.y, SIDE - 6, card.h) } else { Rect::default() });
        self.status.place(Rect::new(0, h - STATUS, w, STATUS));
        if let Some((d, _)) = &mut self.dialog {
            d.layout(Rect::new(0, 0, w, h));
        }
    }

    /// Gives the keys to the list, or takes them from it.
    fn focus_list(&mut self, on: bool) {
        self.list.set_focused(on);
        if on {
            self.search.set_focused(false);
            if self.path.editing() {
                self.path.leave();
            }
        }
    }

    fn focus_search(&mut self) {
        self.path.leave();
        self.focus_list(false);
        self.search.set_focused(true);
        self.search.select_all();
    }

    fn show(&mut self, mut dialog: Dialog, ask: Ask) {
        dialog.layout(Rect::new(0, 0, self.size.0, self.size.1));
        self.focus_list(false);
        self.dialog = Some((dialog, ask));
    }

    fn message(&mut self, text: &str) {
        self.show(Dialog::new("Files", text, None, &["OK"]), Ask::Message);
    }

    fn activate(&mut self, row: usize, cx: &mut Context) {
        let Some(entry) = self.shown.get(row).map(|&i| self.entries[i].clone()) else { return };
        if self.place == Place::Trash {
            return self.message("Restore the file to open it.");
        }
        if entry.dir {
            return self.visit(Place::Folder(entry.path));
        }
        let text = entry.size == 0 || folder::is_text(&entry.path);
        if !text && ops::extractor(&entry.path).is_some() {
            return self.choose(Choice::Extract, cx);
        }
        cx.open.push((if text { "notepad" } else { "default" }.into(), entry.path.to_string_lossy().into_owned()));
    }

    /// Runs a task after those already waiting.
    fn start(&mut self, task: Task) {
        self.queue.push_back(task);
        self.next_task();
    }

    fn next_task(&mut self) {
        if self.job.is_some() {
            return;
        }
        if let Some(task) = self.queue.pop_front() {
            match Job::start(task) {
                Ok(job) => self.job = Some(job),
                Err(e) => self.message(&format!("Can't start a worker: {e}")),
            }
        }
    }

    /// Takes the worker's news; shows what it made when it's done.
    fn job_progress(&mut self) {
        let Some(outcome) = self.job.as_mut().and_then(Job::poll) else { return };
        self.job = None;
        self.next_task();
        let here: BTreeSet<String> = outcome.made.iter().filter(|p| p.parent() == self.place.folder())
            .filter_map(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).collect();
        let selected = if here.is_empty() { self.selected_names() } else { here };
        let stop = Stop { place: self.place.clone(), selected, top: self.list.top() };
        self.reading = None;
        self.read(stop);
        if let Some(first) = outcome.errors.first() {
            let more = if outcome.errors.len() > 1 { format!("\n\n{} more items failed.", outcome.errors.len() - 1) } else { String::new() };
            self.message(&format!("{first}{more}"));
        }
    }

    /// Copies or moves into a folder, asking first about names it has.
    fn transfer(&mut self, clip: Clip, to: PathBuf) {
        let taken = ops::clashes(&clip.paths, &to);
        let count = clip.paths.len();
        let task = |clash| if clip.cut {
            Task::Move { from: clip.paths.clone(), to: to.clone(), clash }
        } else {
            Task::Copy { from: clip.paths.clone(), to: to.clone(), clash }
        };
        if taken == 0 {
            return self.start(task(Clash::Both));
        }
        let what = if count == 1 {
            format!("{} is already in this folder.", clip.paths[0].file_name().unwrap_or_default().to_string_lossy())
        } else {
            format!("{taken} of {count} items are already in this folder.")
        };
        let text = format!("{what} Replacing moves the old ones to the trash.");
        self.show(Dialog::new("Names are taken", &text, None, &["Keep both", "Replace", "Skip", "Cancel"]), Ask::Clash(task(Clash::Both)));
    }

    fn paste(&mut self, cx: &mut Context) {
        let Some(folder) = self.place.folder().map(Path::to_path_buf) else { return };
        let Some(clip) = Clip::get() else {
            // Nothing copied here since: what the viewer's computer has.
            return self.choose(Choice::Upload, cx);
        };
        if clip.cut {
            CLIP.set(None);
        }
        self.transfer(clip, folder);
    }

    fn properties(&mut self) {
        let entries: Vec<Entry> = self.selected().into_iter().cloned().collect();
        let entry = match &entries[..] {
            [one] => one.clone(),
            [] => match self.place.folder().map(|d| (d, d.file_name().map_or("/".into(), |n| n.to_string_lossy().into_owned()))) {
                Some((dir, name)) => match Entry::read(name, dir.into()) {
                    Ok(entry) => entry,
                    Err(e) => return self.message(&e.to_string()),
                },
                None => return,
            },
            many => {
                let size: u64 = many.iter().filter(|e| !e.dir).map(|e| e.size).sum();
                let folders = many.iter().filter(|e| e.dir).count();
                let text = format!("{} files, {folders} folders\nFiles: {}", many.len() - folders, human_size(size));
                return self.show(Dialog::new("Properties", &text, None, &["Close"]), Ask::Message);
            }
        };
        let Ok(meta) = std::fs::symlink_metadata(&entry.path) else {
            return self.message(&format!("{} is gone.", entry.name));
        };
        let mode = entry.mode & 0o7777;
        let mut lines = vec![
            format!("Type       {}", entry.kind().1),
            format!("Location   {}", entry.path.parent().map_or("/".into(), |p| p.display().to_string())),
            format!("Modified   {}", entry.modified.map(crate::local_time).unwrap_or_default()),
            format!("Owner      {}, {}", folder::owner("/etc/passwd", meta.uid()), folder::owner("/etc/group", meta.gid())),
        ];
        if !entry.dir {
            lines.insert(1, format!("Size       {} ({} bytes)", human_size(entry.size), entry.size));
        }
        if let Ok(target) = std::fs::read_link(&entry.path) {
            lines.insert(1, format!("Links to   {}", target.display()));
        }
        lines.push(format!("Access     {}\n\nPermissions, as chmod takes them:", folder::permissions(mode)));
        let dialog = Dialog::new(&entry.name, &lines.join("\n"), Some(&format!("{mode:03o}")), &["Apply", "Close"]);
        self.show(dialog, Ask::Properties(entry.path, mode));
    }

    /// The menu for the selection, or for the folder itself.
    fn open_menu(&mut self, x: i32, y: i32, cx: &mut Context) {
        type Item = (MenuItem, Option<Choice>);
        let item = |label: &str, keys: &str, choice| (MenuItem::new(label).keys(keys), Some(choice));
        let rule = || (MenuItem::separator(), None);
        let entries = self.selected();
        let mut items: Vec<Item> = Vec::new();
        let with = |(i, c): Item, icon| (i.icon(icon), c);
        if self.place == Place::Trash {
            if !entries.is_empty() {
                items.extend([with(item("Restore", "", Choice::Restore), Icon::Undo), with(item("Delete for good", "Del", Choice::Delete), Icon::Delete), rule()]);
            }
            items.push((MenuItem::new("Empty trash").enabled(!self.entries.is_empty()), Some(Choice::Empty)));
            return self.request_menu(items, x, y, cx);
        }
        let clip = Clip::get().is_some();
        if let [first, rest @ ..] = &entries[..] {
            let one = rest.is_empty();
            if one {
                items.push(with(item("Open", "Enter", Choice::Open), Icon::Open));
                if first.dir {
                    items.push(item("Open in new window", "", Choice::OpenWindow));
                } else {
                    items.push(item("Open with…", "", Choice::OpenWith));
                }
                items.push(rule());
            }
            items.extend([with(item("Cut", "Ctrl+X", Choice::Cut), Icon::Cut), with(item("Copy", "Ctrl+C", Choice::Copy), Icon::Copy)]);
            items.push(item("Duplicate", "Ctrl+D", Choice::Duplicate));
            items.push(rule());
            if one {
                items.push(with(item("Rename", "F2", Choice::Rename), Icon::Rename));
            }
            items.push(with(item("Move to trash", "Del", Choice::Trash), Icon::Delete));
            items.push(rule());
            if one && first.regular {
                items.push(with(item("Transfer to Client…", "", Choice::Transfer), Icon::Download));
            }
            if one && ops::extractor(&first.path).is_some() {
                items.push(with(item("Extract here", "", Choice::Extract), Icon::Archive));
            }
            items.extend([with(item("Compress to .zip", "", Choice::Zip), Icon::Archive), item("Compress to .tar.gz", "", Choice::Tar), item("Copy path", "", Choice::CopyPath)]);
            if one && first.dir {
                let on = self.settings.bookmarks.contains(&first.path);
                items.push((MenuItem::new("Bookmark").icon(Icon::Star).on(on), Some(Choice::Bookmark)));
            }
            items.push(with(item("Properties", "Alt+Enter", Choice::Properties), Icon::Info));
        } else if self.place.folder().is_some() {
            items.extend([
                with(item("New folder", "Ctrl+Shift+N", Choice::NewFolder), Icon::NewFolder),
                with(item("New file", "", Choice::NewFile), Icon::NewFile),
                rule(),
                (MenuItem::new("Paste").keys(if clip { "Ctrl+V" } else { "" }).icon(Icon::Paste).enabled(clip), Some(Choice::Paste)),
                (MenuItem::new("Paste from your computer").keys(if clip { "" } else { "Ctrl+V" }).icon(Icon::Upload), Some(Choice::Upload)),
                rule(),
                item("Select all", "Ctrl+A", Choice::SelectAll),
                item("New window", "Ctrl+N", Choice::NewWindow),
                with(item("Terminal here", "", Choice::Terminal), Icon::Prompt),
                (MenuItem::new("Show hidden files").keys("Ctrl+H").on(self.settings.hidden), Some(Choice::Hidden)),
                rule(),
                with(item("Properties", "Alt+Enter", Choice::Properties), Icon::Info),
            ]);
        }
        self.request_menu(items, x, y, cx);
    }

    /// The apps for a file, beside it: those of its type, or all of them.
    fn openers_menu(&mut self, entry: &Entry, any: bool, cx: &mut Context) {
        let found = if any { apps::all() } else { apps::for_file(&entry.name) };
        self.openers = found.iter().map(|a| a.id.clone()).collect();
        let mut items: Vec<_> = found.iter().enumerate().map(|(i, a)| (MenuItem::new(&a.name).icon(a.icon), Some(Choice::OpenIn(i)))).collect();
        if !items.is_empty() {
            items.push((MenuItem::separator(), None));
        }
        items.push((MenuItem::new("Notepad").icon(Icon::Notepad), Some(Choice::Notepad)));
        if !any && !apps::all().is_empty() {
            items.push((MenuItem::new("Another app…"), Some(Choice::OpenWithAny)));
        }
        let at = self.list.selected().and_then(|r| self.list.row_rect(r)).unwrap_or(self.list.rect);
        self.request_menu(items, at.x + 40, at.y + at.h, cx);
    }

    fn request_menu(&mut self, items: Vec<(MenuItem, Option<Choice>)>, x: i32, y: i32, cx: &mut Context) {
        let (items, choices) = items.into_iter().unzip();
        self.menu = choices;
        cx.menu = Some(MenuRequest { items, x, y });
    }

    fn side_menu(&mut self, row: usize, x: i32, y: i32, cx: &mut Context) {
        let mut items = vec![(MenuItem::new("Open"), Some(Choice::SideOpen))];
        match self.side_items[row] {
            SideItem::Trash => items.push((MenuItem::new("Empty trash"), Some(Choice::Empty))),
            SideItem::Bookmark(_) => items.extend([
                (MenuItem::new("Open in new window"), Some(Choice::SideWindow)),
                (MenuItem::separator(), None),
                (MenuItem::new("Remove bookmark"), Some(Choice::SideRemove)),
            ]),
            _ => items.push((MenuItem::new("Open in new window"), Some(Choice::SideWindow))),
        }
        self.side_menu = row;
        self.request_menu(items, x, y, cx);
    }

    fn tool(&mut self, index: usize, cx: &mut Context) {
        let below = |t: &Toolbar| { let r = t.place_of(index); (r.x, r.y + r.h + 2) };
        if self.place == Place::Trash {
            let choice = [Choice::Restore, Choice::Delete, Choice::Empty][index];
            return self.choose(choice, cx);
        }
        let (x, y) = below(&self.tools);
        let tick = |label: &str, on: bool, choice| (MenuItem::new(label).on(on), Some(choice));
        match index {
            NEW => self.request_menu(vec![
                (MenuItem::new("Folder").keys("Ctrl+Shift+N").icon(Icon::NewFolder), Some(Choice::NewFolder)),
                (MenuItem::new("Empty file").icon(Icon::NewFile), Some(Choice::NewFile)),
            ], x, y, cx),
            SORT => {
                let mut items: Vec<_> = ORDERS.iter().map(|&(_, label, o)| tick(label, self.settings.order == o, Choice::Order(o))).collect();
                let down = self.settings.descending;
                items.extend([(MenuItem::separator(), None), tick("Ascending", !down, Choice::Descending(false)), tick("Descending", down, Choice::Descending(true))]);
                self.request_menu(items, x, y, cx);
            }
            VIEW => {
                let items = vec![
                    (MenuItem::new("Hidden files").keys("Ctrl+H").on(self.settings.hidden), Some(Choice::Hidden)),
                    (MenuItem::new("Side pane").keys("F9").on(self.settings.side), Some(Choice::Side)),
                ];
                self.request_menu(items, x, y, cx);
            }
            CUT => self.choose(Choice::Cut, cx),
            COPY => self.choose(Choice::Copy, cx),
            PASTE => self.paste(cx),
            RENAME => self.choose(Choice::Rename, cx),
            DELETE => self.choose(Choice::Trash, cx),
            TERMINAL => self.choose(Choice::Terminal, cx),
            _ => {}
        }
    }

    fn choose(&mut self, choice: Choice, cx: &mut Context) {
        let paths = self.paths();
        let one = if let [one] = &self.selected()[..] { Some((*one).clone()) } else { None };
        let folder = self.place.folder().map(Path::to_path_buf);
        let name = Dialog::new;
        match choice {
            Choice::Open => if let Some(row) = self.list.selected() { self.activate(row, cx) },
            Choice::OpenWith | Choice::OpenWithAny => if let Some(entry) = one { self.openers_menu(&entry, choice == Choice::OpenWithAny, cx) },
            Choice::OpenIn(i) => if let (Some(entry), Some(app)) = (one, self.openers.get(i)) {
                cx.open.push((format!("app:{app}"), entry.path.to_string_lossy().into_owned()));
            },
            Choice::Notepad => if let Some(entry) = one { cx.open.push(("notepad".into(), entry.path.to_string_lossy().into_owned())) },
            Choice::OpenWindow => for e in self.selected().iter().filter(|e| e.dir) {
                cx.open.push(("files".into(), e.path.to_string_lossy().into_owned()));
            },
            Choice::Cut | Choice::Copy => if !paths.is_empty() && self.place != Place::Trash {
                let clip = Clip { paths, cut: choice == Choice::Cut };
                cx.copy = Some(clip.text());
                CLIP.set(Some(clip));
                self.rearrange();
            },
            Choice::Paste => self.paste(cx),
            Choice::Upload | Choice::Transfer => {
                if self.transferring {
                    return self.message("A file transfer is already in progress.");
                }
                cx.files = Some(match (choice, one, folder) {
                    (Choice::Upload, _, Some(folder)) => rdui::FileAction::Paste(folder),
                    (Choice::Transfer, Some(entry), _) if entry.regular => rdui::FileAction::Send(entry.path),
                    _ => return,
                });
                self.transferring = true;
            }
            Choice::Duplicate => if let Some(to) = folder.filter(|_| !paths.is_empty()) {
                self.start(Task::Copy { from: paths, to, clash: Clash::Both });
            },
            Choice::Rename => if let Some(entry) = one.filter(|_| self.place != Place::Trash) {
                let mut dialog = name("Rename", "New name:", Some(&entry.name), &["Rename", "Cancel"]);
                let stem = entry.name.rfind('.').filter(|&i| i > 0 && !entry.dir).unwrap_or(entry.name.len());
                dialog.field().unwrap().select(0, stem);
                self.show(dialog, Ask::Rename(entry.path));
            },
            Choice::Trash if self.place != Place::Trash => if !paths.is_empty() { self.start(Task::Trash(paths)) },
            Choice::Trash | Choice::Delete => if !paths.is_empty() {
                let what = one.map_or_else(|| format!("{} items", paths.len()), |e| e.name);
                let task = if self.place == Place::Trash { Task::Erase(paths) } else { Task::Delete(paths) };
                let text = format!("Delete {what} for good? This can't be undone.");
                self.show(name("Delete", &text, None, &["Delete", "Cancel"]).with_danger(), Ask::Delete(task));
            },
            Choice::Empty => {
                let text = "Delete everything in the trash for good? This can't be undone.";
                self.show(name("Empty trash", text, None, &["Empty trash", "Cancel"]).with_danger(), Ask::Delete(Task::Empty));
            }
            Choice::Restore => {
                let entries: Vec<Entry> = self.selected().into_iter().cloned().collect();
                if !entries.is_empty() {
                    self.start(Task::Restore(entries));
                }
            }
            Choice::Extract => if let Some(to) = one.as_ref().and_then(|e| e.path.parent()) {
                self.start(Task::Extract { archive: one.as_ref().unwrap().path.clone(), to: to.into() });
            },
            Choice::Zip | Choice::Tar => if let Some(parent) = paths.first().and_then(|p| p.parent()) {
                let stem = one.map_or_else(|| "Archive".into(), |e| e.name);
                let to = parent.join(format!("{stem}{}", if choice == Choice::Zip { ".zip" } else { ".tar.gz" }));
                self.start(Task::Compress { from: paths, to });
            },
            Choice::CopyPath => cx.copy = Some(Clip { paths, cut: false }.text()),
            Choice::Bookmark => if let Some(entry) = one {
                match self.settings.bookmarks.iter().position(|b| *b == entry.path) {
                    Some(i) => { self.settings.bookmarks.remove(i); }
                    None => self.settings.bookmarks.push(entry.path),
                }
                self.settings.save();
                self.fill_side();
            },
            Choice::Properties => self.properties(),
            Choice::NewFolder => if folder.is_some() { self.show(name("New folder", "Name:", Some("New folder"), &["Create", "Cancel"]), Ask::NewFolder); self.select_answer() },
            Choice::NewFile => if folder.is_some() { self.show(name("New file", "Name:", Some("New file.txt"), &["Create", "Cancel"]), Ask::NewFile); self.select_answer() },
            Choice::NewWindow => cx.open.push(("files".into(), folder.map_or(String::new(), |f| f.to_string_lossy().into_owned()))),
            Choice::Terminal => if let Some(folder) = folder { cx.open.push(("terminal".into(), folder.to_string_lossy().into_owned())) },
            Choice::SelectAll => { self.list.event(&Event::Key { key: Key::Char('a'), mods: Mods { ctrl: true, ..Mods::default() }, text: None }); }
            Choice::Order(order) => {
                (self.settings.order, self.settings.descending) = (order, order != Order::Name && order != Order::Kind);
                self.reorder();
            }
            Choice::Descending(on) => {
                self.settings.descending = on;
                self.reorder();
            }
            Choice::Hidden => {
                self.settings.hidden = !self.settings.hidden;
                self.settings.save();
                self.rearrange();
            }
            Choice::Side => {
                self.settings.side = !self.settings.side;
                self.settings.save();
                self.relayout = true;
            }
            Choice::SideOpen => self.open_side(self.side_menu),
            Choice::SideWindow => if let SideItem::Folder(p) | SideItem::Bookmark(p) = &self.side_items[self.side_menu] {
                cx.open.push(("files".into(), p.to_string_lossy().into_owned()));
            },
            Choice::SideRemove => if let SideItem::Bookmark(p) = self.side_items[self.side_menu].clone() {
                self.settings.bookmarks.retain(|b| *b != p);
                self.settings.save();
                self.fill_side();
            },
        }
    }

    /// Selects a new name's stem, so typing replaces it.
    fn select_answer(&mut self) {
        if let Some(field) = self.dialog.as_mut().and_then(|(d, _)| d.field()) {
            let stem = field.text().rfind('.').unwrap_or(field.text().len());
            field.select(0, stem);
        }
    }

    fn reorder(&mut self) {
        self.settings.save();
        self.show_order();
        self.rearrange();
    }

    fn open_side(&mut self, row: usize) {
        match self.side_items[row].clone() {
            SideItem::Folder(p) | SideItem::Bookmark(p) => self.visit(Place::Folder(p)),
            SideItem::Trash => self.visit(Place::Trash),
            SideItem::Heading => {}
        }
    }

    fn answer(&mut self, ask: Ask, action: DialogAction) {
        let DialogAction::Answer(button, text) = action else { return };
        let text = text.trim();
        let folder = self.place.folder().map(Path::to_path_buf).unwrap_or_default();
        let valid = !text.is_empty() && text != "." && text != ".." && !text.contains(['/', '\0']);
        let bad = || Err(format!("\"{text}\" can't be a name."));
        let made = match ask {
            Ask::Message => return,
            Ask::Clash(task) => {
                let clash = match button { 0 => Clash::Both, 1 => Clash::Replace, 2 => Clash::Skip, _ => return };
                return self.start(match task {
                    Task::Copy { from, to, .. } => Task::Copy { from, to, clash },
                    Task::Move { from, to, .. } => Task::Move { from, to, clash },
                    other => other,
                });
            }
            _ if button != 0 => return,
            Ask::Delete(task) => return self.start(task),
            Ask::Properties(path, old) => {
                match u32::from_str_radix(text, 8).ok().filter(|m| *m <= 0o7777) {
                    Some(mode) if mode == old => return,
                    Some(mode) => std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).map_err(io_error(&path)).map(|()| None),
                    None => Err(format!("\"{text}\" isn't a mode such as 644 or 755.")),
                }
            }
            Ask::NewFolder | Ask::NewFile | Ask::Rename(_) if !valid => bad(),
            Ask::NewFolder => { let p = folder.join(text); std::fs::create_dir(&p).map_err(io_error(&p)).map(|()| Some(p.clone())) }
            Ask::NewFile => { let p = folder.join(text); std::fs::File::create_new(&p).map_err(io_error(&p)).map(|_| Some(p.clone())) }
            Ask::Rename(old) => {
                let to = old.with_file_name(text);
                if to == old { return; }
                ops::rename_new(&old, &to).map_err(io_error(&to)).map(|()| Some(to.clone()))
            }
        };
        match made {
            Ok(made) => {
                let selected = made.and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                    .map_or_else(|| self.selected_names(), |n| [n].into());
                let stop = Stop { place: self.place.clone(), selected, top: self.list.top() };
                self.read(stop);
            }
            Err(message) => self.message(&message),
        }
    }

    /// Selects the next name that starts with what was typed just now.
    fn type_ahead(&mut self, text: &str) {
        let now = Instant::now();
        if self.typed.1.is_none_or(|at| now.duration_since(at) > Duration::from_millis(900)) {
            self.typed.0.clear();
        }
        self.typed.0 += &text.to_lowercase();
        self.typed.1 = Some(now);
        // The same letter again goes on to the next one.
        let mut wanted = self.typed.0.as_str();
        let first = wanted.chars().next().map_or(0, char::len_utf8);
        let again = wanted.len() > first && wanted.chars().all(|c| wanted.starts_with(c));
        if again {
            wanted = &wanted[..first];
        }
        let from = self.list.selected().map_or(0, |r| r + usize::from(again || wanted.len() == first));
        let count = self.shown.len();
        let found = (0..count).map(|i| (from + i) % count)
            .find(|&row| self.entries[self.shown[row]].name.to_lowercase().starts_with(wanted));
        if let Some(row) = found {
            self.list.set_selected(row);
        }
    }

    fn key(&mut self, key: Key, m: Mods, text: Option<&str>, cx: &mut Context) -> bool {
        let Mods { ctrl, shift, alt } = m;
        if !matches!(key, Key::Char(_)) {
            self.typed.1 = None;
        }
        match (key, ctrl, shift, alt) {
            (Key::Left, false, false, true) => self.step(true),
            (Key::Right, false, false, true) => self.step(false),
            (Key::Backspace, false, false, false) | (Key::Up, false, false, true) => self.up(),
            (Key::Enter, false, false, true) => self.properties(),
            (Key::Enter, ..) if self.list.selection().len() > 1 => {
                for row in self.list.selection().clone() {
                    if !self.entries[self.shown[row]].dir {
                        self.activate(row, cx);
                    }
                }
                self.choose(Choice::OpenWindow, cx);
            }
            (Key::F(2), ..) => self.choose(Choice::Rename, cx),
            (Key::F(5), ..) | (Key::Char('r'), true, false, false) => self.reload(),
            (Key::F(9), ..) => self.choose(Choice::Side, cx),
            (Key::Delete, false, true, false) => self.choose(Choice::Delete, cx),
            (Key::Delete, false, false, false) => self.choose(Choice::Trash, cx),
            (Key::Char('c'), true, false, false) => self.choose(Choice::Copy, cx),
            (Key::Char('x'), true, false, false) => self.choose(Choice::Cut, cx),
            (Key::Char('v'), true, false, false) => self.paste(cx),
            (Key::Char('d'), true, false, false) => self.choose(Choice::Duplicate, cx),
            (Key::Char('n'), true, false, false) => self.choose(Choice::NewWindow, cx),
            (Key::Char('n'), true, true, false) => self.choose(Choice::NewFolder, cx),
            (Key::Char('h'), true, false, false) => self.choose(Choice::Hidden, cx),
            (Key::Char('f'), true, false, false) => self.focus_search(),
            (Key::Char('l'), true, false, false) => {
                self.focus_list(false);
                self.path.edit();
            }
            (Key::Char('w'), true, false, false) => cx.close = true,
            (Key::F(10), false, true, false) => {
                let at = self.list.selected().and_then(|r| self.list.row_rect(r)).unwrap_or(self.list.rect);
                self.open_menu(at.x + 40, at.y + at.h, cx);
            }
            (Key::Escape, ..) if self.job.is_some() => {
                self.queue.clear();
                self.job.as_ref().unwrap().cancel();
            }
            (Key::Escape, ..) if matches!(self.place, Place::Search(..)) => self.step(true),
            (Key::Escape, ..) if !self.search.text().is_empty() => {
                self.search.set_text("");
                self.rearrange();
            }
            (Key::Char(c), false, _, false) if c != ' ' => self.type_ahead(text.unwrap_or(c.encode_utf8(&mut [0; 4]))),
            _ => return false,
        }
        true
    }

    /// What the bars show: the title, what can be done, and the status.
    fn refresh(&mut self, cx: &mut Context) {
        let title = self.place.title();
        if title != self.title {
            self.titlebar.set_title(&title);
            cx.title = Some(title.clone());
            self.title = title;
        }
        let count = self.list.selection().len();
        let folder = self.place.folder().is_some();
        self.nav.set_enabled(BACK, self.at > 0);
        self.nav.set_enabled(FORWARD, self.at + 1 < self.history.len());
        self.nav.set_enabled(UP, self.place.folder().is_some_and(|d| d.parent().is_some()));
        for (tool, on) in [(NEW, folder), (CUT, count > 0), (COPY, count > 0), (PASTE, folder), (RENAME, count == 1), (DELETE, count > 0), (TERMINAL, folder)] {
            self.tools.set_enabled(tool, on);
        }
        for (tool, on) in [(0, count > 0), (1, count > 0), (2, !self.entries.is_empty())] {
            self.trash_tools.set_enabled(tool, on);
        }
        self.show_status();
        if let Some(at) = self.reload_at {
            cx.wake_after = Some(at.saturating_duration_since(Instant::now()));
        }
    }

    fn show_status(&mut self) {
        let tools = if self.place == Place::Trash { &self.trash_tools } else { &self.tools };
        let mut progress = None;
        let text = if let Some(job) = &self.job {
            let (c, load) = (&job.counts, |n: &std::sync::atomic::AtomicU64| n.load(Ordering::Relaxed));
            let mut text = format!("{} {}…", job.task.verb(), job.task.subject());
            if c.measured.load(Ordering::Relaxed) {
                let (bytes, total) = (load(&c.bytes), load(&c.total_bytes));
                progress = Some(if total > 0 { bytes as f64 / total as f64 } else { load(&c.files) as f64 / load(&c.total_files).max(1) as f64 });
                text = format!("{} {}: {} of {}", job.task.verb(), job.task.subject(), human_size(bytes), human_size(total));
            }
            let more = if self.queue.is_empty() { String::new() } else { format!(", {} more", self.queue.len()) };
            format!("{text}{more}    Esc cancels")
        } else if self.transferring {
            "File transfer on your computer…    Esc cancels".into()
        } else if let Some(hint) = self.nav.hint().or_else(|| tools.hint()) {
            hint.into()
        } else {
            let selected = self.selected();
            let size: u64 = selected.iter().filter(|e| !e.dir).map(|e| e.size).sum();
            let plural = |n: usize| if n == 1 { "1 item".into() } else { format!("{n} items") };
            match selected.len() {
                0 => plural(self.shown.len()),
                n if size > 0 => format!("{} selected, {}", plural(n), human_size(size)),
                n => format!("{} selected", plural(n)),
            }
        };
        self.status.set_progress(progress);
        self.status.set(&text);
        let free = self.free.map(|b| format!("{} free", human_size(b)));
        let notes = [
            self.skipped.then(|| "Non-UTF-8 names omitted".to_owned()),
            (matches!(self.place, Place::Search(..)) && self.entries.len() >= FOUND).then(|| format!("First {FOUND} matches")),
            free,
        ];
        self.status.set_right(&notes.into_iter().flatten().collect::<Vec<_>>().join("    "));
    }

    fn pointer(&mut self, e: &Event, cx: &mut Context) {
        if let Some(action) = self.titlebar.event(e) {
            match action {
                TitleAction::Close => cx.close = true,
                TitleAction::Minimize => cx.minimize = true,
                TitleAction::Maximize => cx.maximize = true,
                TitleAction::Move => cx.start_move = true,
            }
            return;
        }
        match self.nav.event(e) {
            Some(BACK) => self.step(true),
            Some(FORWARD) => self.step(false),
            Some(_) => self.up(),
            None => {}
        }
        let tools = if self.place == Place::Trash { &mut self.trash_tools } else { &mut self.tools };
        if let Some(index) = tools.event(e) {
            return self.tool(index, cx);
        }
        if let Event::Down { x, y, .. } = *e {
            if self.search.rect.contains(x, y) && !self.search.focused {
                self.focus_search();
            } else if self.list.rect.contains(x, y) || self.side.rect.contains(x, y) {
                self.focus_list(true);
            }
        }
        self.path_event(e, cx);
        self.search_event(e, cx);
        if self.sided() {
            match self.side.event(e) {
                Some(ListAction::Select(row) | ListAction::Activate(row)) => return self.open_side(row),
                Some(ListAction::Menu(row)) => {
                    // The menu acts on the row without going there.
                    self.mark_side();
                    if let (Some(row), Event::Down { x, y, .. }) = (row, e) {
                        self.side_menu(row, *x, *y, cx);
                    }
                }
                _ => {}
            }
        }
        match self.list.event(e) {
            Some(ListAction::Activate(row)) => self.activate(row, cx),
            Some(ListAction::Menu(_)) => {
                if let Event::Down { x, y, .. } = *e {
                    self.open_menu(x, y, cx);
                }
            }
            Some(ListAction::Sort(column)) if self.place != Place::Trash => {
                let order = [Order::Name, Order::Size, Order::Modified, Order::Kind][column];
                let again = self.settings.order == order;
                self.settings.descending = if again { !self.settings.descending } else { matches!(order, Order::Size | Order::Modified) };
                self.settings.order = order;
                self.reorder();
            }
            _ => {}
        }
        // The side buttons of a mouse aren't sent; the middle one opens a window.
        if let Event::Down { x, y, button: Button::Middle, .. } = *e {
            let row = (0..self.shown.len()).find(|&r| self.list.row_rect(r).is_some_and(|rect| rect.contains(x, y)));
            if let Some(entry) = row.map(|r| &self.entries[self.shown[r]]).filter(|e| e.dir) {
                cx.open.push(("files".into(), entry.path.to_string_lossy().into_owned()));
            }
        }
    }

    fn path_event(&mut self, e: &Event, cx: &mut Context) {
        match self.path.event(e, cx) {
            Some(PathAction::Go(path)) => {
                self.focus_list(true);
                let path = if path.is_file() { path.parent().map(Path::to_path_buf).unwrap_or(path) } else { path };
                self.visit(Place::Folder(path));
            }
            Some(PathAction::Left) => self.focus_list(true),
            Some(PathAction::Editing) => {
                self.search.set_focused(false);
                self.focus_list(false);
            }
            None => {}
        }
    }

    fn search_event(&mut self, e: &Event, cx: &mut Context) {
        if let (Event::Key { key: Key::Down, .. }, true) = (e, self.search.focused) {
            self.focus_list(true);
            if self.list.selected().is_none() {
                self.list.set_selected(0);
            }
            return;
        }
        match self.search.event(e, cx) {
            Some(FieldAction::Changed) if self.place.folder().is_some() => self.arrange(&BTreeSet::new(), 0),
            Some(FieldAction::Enter) => {
                let words = self.search.text().trim().to_owned();
                let root = match &self.place {
                    Place::Folder(dir) | Place::Search(dir, _) => dir.clone(),
                    Place::Trash => return,
                };
                if !words.is_empty() {
                    self.focus_list(true);
                    self.visit(Place::Search(root, words));
                }
            }
            Some(FieldAction::Escape) => {
                self.search.set_text("");
                self.focus_list(true);
                if matches!(self.place, Place::Search(..)) {
                    self.step(true);
                } else {
                    self.rearrange();
                }
            }
            _ => {}
        }
    }

    fn descriptors(&mut self) {
        self.job_progress();
        self.finish_reading(Duration::ZERO);
        if self.watch.as_ref().is_some_and(Watch::drain) {
            // Look again soon, but not more than about twice a second.
            let soon = (self.reloaded + Duration::from_millis(450)).max(Instant::now() + Duration::from_millis(80));
            self.reload_at.get_or_insert(soon);
        }
    }
}

impl App for Files {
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
        match e {
            Event::Resize { width, height } => {
                self.size = (*width, *height);
                self.relayout = true;
            }
            Event::Readable => self.descriptors(),
            Event::Wake => {
                if self.reload_at.is_some_and(|at| Instant::now() >= at) {
                    self.reload();
                }
            }
            Event::Close => cx.close = true,
            Event::Focus(_) | Event::Maximized(_) => {
                self.titlebar.event(e);
                // Another window may have cut or changed these.
                if *e == Event::Focus(true) && self.dialog.is_none() {
                    self.rearrange();
                }
            }
            Event::FileFinished(result) if self.transferring => {
                self.transferring = false;
                self.reload();
                if let Err(message) = result {
                    self.message(message);
                }
            }
            Event::Key { key: Key::Escape, .. } if self.transferring => cx.files = Some(rdui::FileAction::Cancel),
            Event::Menu(chosen) => {
                let choices = std::mem::take(&mut self.menu);
                if let Some(choice) = chosen.and_then(|i| *choices.get(i)?) {
                    self.choose(choice, cx);
                }
            }
            _ if self.dialog.is_some() => {
                // The title bar still works behind it.
                if matches!(e, Event::Down { .. } | Event::Move { .. } | Event::Leave) && self.titlebar_event(e, cx) {
                    return;
                }
                let (mut dialog, ask) = self.dialog.take().unwrap();
                match dialog.event(e, cx) {
                    Some(action) => {
                        self.relayout = true;
                        self.focus_list(true);
                        self.answer(ask, action);
                    }
                    None => self.dialog = Some((dialog, ask)),
                }
            }
            Event::Key { key, mods, text } => {
                if self.path.editing() {
                    self.path_event(e, cx);
                } else if self.search.focused {
                    self.search_event(e, cx);
                } else if !self.key(*key, *mods, text.as_deref(), cx) {
                    if let Some(ListAction::Activate(row)) = self.list.event(e) {
                        self.activate(row, cx);
                    }
                }
            }
            Event::Paste(_) | Event::Input(_) => {
                if self.path.editing() {
                    self.path_event(e, cx);
                } else if self.search.focused {
                    self.search_event(e, cx);
                } else if let Event::Input(text) = e {
                    self.type_ahead(text);
                }
            }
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
        if self.dialog.is_none() || fresh {
            self.titlebar.paint(c);
            self.nav.paint(c);
            self.path.paint(c);
            self.search.paint(c);
            if self.place == Place::Trash { self.trash_tools.paint(c) } else { self.tools.paint(c) }
            if self.sided() {
                self.side.paint(c);
            }
            self.list.paint(c);
            self.status.paint(c);
        }
        if let Some((d, _)) = &mut self.dialog {
            d.paint(c);
        }
    }

    fn ime(&self) -> Option<(Rect, Purpose)> {
        let rect = match &self.dialog {
            Some((d, _)) => d.ime_rect(),
            None => self.path.field.ime_rect().or_else(|| self.search.ime_rect()),
        };
        rect.map(|r| (r, Purpose::Text))
    }

    fn fds(&self) -> Vec<BorrowedFd<'_>> {
        let job = self.job.iter().map(|j| j.wake.as_fd());
        let reading = self.reading.iter().map(|(p, _)| p.wake.as_fd());
        job.chain(reading).chain(self.watch.iter().map(|w| w.0.as_fd())).collect()
    }
}

impl Files {
    /// A press on the title bar while a dialog is open; true if it was one.
    fn titlebar_event(&mut self, e: &Event, cx: &mut Context) -> bool {
        match self.titlebar.event(e) {
            Some(TitleAction::Move) => cx.start_move = true,
            Some(TitleAction::Minimize) => cx.minimize = true,
            Some(TitleAction::Maximize) => cx.maximize = true,
            Some(TitleAction::Close) => cx.close = true,
            None => return false,
        }
        true
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        self.stop_search.store(true, Ordering::Relaxed);
    }
}
