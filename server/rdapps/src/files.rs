// SPDX-License-Identifier: Apache-2.0
//! The file manager: one folder as a list (name, size, modified), with new
//! folder, rename, copy, move and delete. Copies, moves and deletes run on
//! a worker thread, so a large tree never stalls the desktop; the thread
//! touches only the file system and wakes the host through a socket.
use rdui::widgets::{
    bar_height, Column, Dialog, DialogAction, Field, FieldAction, Icon, List, ListAction, Menu, MenuAction, StatusBar, TitleAction, TitleBar, Toolbar,
};
use rdui::{human_size, App, Canvas, Context, Event, Key, Purpose, Rect};
use std::io::{Read, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::cell::Cell;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const TOOLS: [&str; 7] = ["Up", "New folder", "Rename", "Copy to", "Move to", "Delete", "Terminal"];

#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry {
    name: String,
    dir: bool,
    regular: bool,
    size: u64,
    modified: Option<i64>,
}

/// A context menu's item: open the selection, a toolbar command, a new
/// window, or the hidden-files toggle. Separators have none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    Open,
    Command(usize),
    /// On the selected folder (true), or on this one.
    Window(bool),
    Hidden,
    Paste,
    Transfer,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Pending {
    Message,
    NewFolder,
    Rename(String),
    CopyTo(String),
    MoveTo(String),
    Delete(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operation {
    Copy,
    Move,
    Delete,
}

/// A copy, move or delete on the worker thread.
struct Job {
    operation: Operation,
    /// The name to select when it's done.
    select: String,
    cancel: Arc<AtomicBool>,
    counts: Arc<Counts>,
    result: Arc<Mutex<Option<Result<(), String>>>>,
    wake: UnixStream,
    thread: Option<JoinHandle<()>>,
}

/// A copy's progress: what's done, and the totals once the tree is measured.
#[derive(Default)]
struct Counts {
    files: AtomicU64,
    bytes: AtomicU64,
    total_files: AtomicU64,
    total_bytes: AtomicU64,
    measured: AtomicBool,
}

/// What the worker shares with the app.
struct Progress {
    cancel: Arc<AtomicBool>,
    counts: Arc<Counts>,
    wake: UnixStream,
    last_wake: Cell<Instant>,
}

/// Large files copy in pieces, so the bar moves and Esc stops them.
const CHUNK: u64 = 4 * 1024 * 1024;

impl Progress {
    fn check(&self) -> Result<(), String> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err("Cancelled.".into());
        }
        Ok(())
    }

    fn file(&self) -> Result<(), String> {
        self.check()?;
        self.counts.files.fetch_add(1, Ordering::Relaxed);
        self.tick();
        Ok(())
    }

    fn bytes(&self, n: u64) {
        self.counts.bytes.fetch_add(n, Ordering::Relaxed);
        self.tick();
    }

    /// Wakes the app at most ten times a second.
    fn tick(&self) {
        if self.last_wake.get().elapsed() >= Duration::from_millis(100) {
            self.last_wake.set(Instant::now());
            // A full socket means a wake-up is already pending.
            let _ = (&self.wake).write(&[0]);
        }
    }

    /// Counts the files and bytes `copy_tree` will copy.
    fn measure(&self, path: &Path) -> Result<(), String> {
        self.check()?;
        let meta = std::fs::symlink_metadata(path).map_err(io_error(path))?;
        self.counts.total_files.fetch_add(1, Ordering::Relaxed);
        if meta.is_dir() {
            for entry in std::fs::read_dir(path).map_err(io_error(path))? {
                self.measure(&entry.map_err(io_error(path))?.path())?;
            }
        } else if meta.is_file() {
            self.counts.total_bytes.fetch_add(meta.len(), Ordering::Relaxed);
        }
        Ok(())
    }
}

fn io_error(path: &Path) -> impl Fn(std::io::Error) -> String + '_ {
    move |e| format!("{}: {e}", path.display())
}

/// Copies a tree without following symbolic links.
fn copy_tree(from: &Path, to: &Path, p: &Progress) -> Result<(), String> {
    p.file()?;
    let meta = std::fs::symlink_metadata(from).map_err(io_error(from))?;
    let kind = meta.file_type();
    if kind.is_symlink() {
        let target = std::fs::read_link(from).map_err(io_error(from))?;
        std::os::unix::fs::symlink(target, to).map_err(io_error(to))
    } else if kind.is_dir() {
        std::fs::create_dir(to).map_err(io_error(to))?;
        for entry in std::fs::read_dir(from).map_err(io_error(from))? {
            let entry = entry.map_err(io_error(from))?;
            copy_tree(&entry.path(), &to.join(entry.file_name()), p)?;
        }
        std::fs::set_permissions(to, meta.permissions()).map_err(io_error(to))
    } else if kind.is_file() {
        let source = crate::open_regular(from).map_err(io_error(from))?;
        let mut target = std::fs::File::create_new(to).map_err(io_error(to))?;
        loop {
            p.check()?;
            let n = std::io::copy(&mut (&source).take(CHUNK), &mut target).map_err(io_error(to))?;
            if n == 0 {
                break;
            }
            p.bytes(n);
        }
        let permissions = std::fs::Permissions::from_mode(meta.permissions().mode() & 0o777);
        target.set_permissions(permissions).and_then(|_| target.sync_all()).map_err(io_error(to))
    } else {
        Err(format!("{} isn't a file, folder or link.", from.display()))
    }
}

fn remove_tree(path: &Path) -> std::io::Result<()> {
    if std::fs::symlink_metadata(path)?.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

fn rename_new(from: &Path, to: &Path) -> std::io::Result<()> {
    use rustix::fs::{renameat_with, RenameFlags, CWD};
    Ok(renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)?)
}

fn run(operation: Operation, from: &Path, to: &Path, p: &Progress) -> Result<(), String> {
    if operation != Operation::Delete && std::fs::symlink_metadata(to).is_ok() {
        return Err(format!("{} already exists.", to.display()));
    }
    let copy = |p: &Progress| {
        let parent = to.parent().ok_or("Missing destination folder")?;
        let parent = parent.canonicalize().map_err(io_error(parent))?;
        if std::fs::symlink_metadata(from).map_err(io_error(from))?.is_dir()
            && parent.starts_with(from.canonicalize().map_err(io_error(from))?)
        {
            return Err("A folder cannot be copied into itself.".into());
        }
        p.measure(from)?;
        p.counts.measured.store(true, Ordering::Relaxed);
        // Only remove our private staging tree if another process wins the name.
        let staging = tempfile::Builder::new().permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in(&parent).map_err(io_error(&parent))?;
        let contents = staging.path().join("contents");
        copy_tree(from, &contents, p)?;
        p.check()?;
        rename_new(&contents, to).map_err(io_error(to))
    };
    match operation {
        Operation::Delete => remove_tree(from).map_err(io_error(from)),
        Operation::Copy => copy(p),
        Operation::Move => match rename_new(from, to) {
            // Across file systems: copy, then delete.
            Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
                copy(p)?;
                remove_tree(from).map_err(io_error(from))
            }
            other => other.map_err(io_error(from)),
        },
    }
}

/// Local time as "YYYY-MM-DD HH:MM".
fn local_time(seconds: i64) -> String {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = seconds as libc::time_t;
    // SAFETY: both pointers are valid for the call; localtime_r is reentrant.
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return String::new();
    }
    format!("{:04}-{:02}-{:02} {:02}:{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min)
}

fn free_space(dir: &Path) -> Option<u64> {
    let path = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: a NUL-terminated path and a valid out pointer.
    (unsafe { libc::statvfs(path.as_ptr(), &mut s) } == 0).then(|| s.f_bavail as u64 * s.f_frsize as u64)
}

/// True for UTF-8 text without NUL bytes, judged from the first 8 KB.
fn is_text(path: &Path) -> bool {
    let mut head = [0; 8192];
    let Ok(n) = crate::open_regular(path).and_then(|mut f| f.read(&mut head)) else {
        return false;
    };
    let head = &head[..n];
    !head.contains(&0) && std::str::from_utf8(head).map_or_else(|e| e.error_len().is_none(), |_| true)
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains('/') && !name.contains('\0')
}

fn read_folder(dir: &Path, hidden: bool) -> std::io::Result<(Vec<Entry>, bool)> {
    use std::os::unix::fs::MetadataExt;
    let mut entries = Vec::new();
    let mut skipped = false;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            skipped = true;
            continue;
        };
        if !hidden && name.starts_with('.') {
            continue;
        }
        // Links show what they point at; broken ones show as files.
        let meta = std::fs::metadata(entry.path()).or_else(|_| entry.metadata())?;
        let regular = entry.file_type().is_ok_and(|kind| kind.is_file());
        entries.push(Entry { name, dir: meta.is_dir(), regular, size: meta.len(), modified: Some(meta.mtime()) });
    }
    entries.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Ok((entries, skipped))
}

pub struct Files {
    dir: PathBuf,
    /// The list's rows: ".." first when there is a parent, then `entries`.
    entries: Vec<Entry>,
    parent_row: bool,
    skipped: bool,
    hidden: bool,
    titlebar: TitleBar,
    tools: Toolbar,
    path: Field,
    list: List,
    status: StatusBar,
    dialog: Option<(Dialog, Pending)>,
    menu: Option<(Menu, Vec<Option<Choice>>)>,
    job: Option<Job>,
    transferring: bool,
    size: (i32, i32),
    title: String,
    relayout: bool,
}

impl Files {
    pub fn new(dir: &Path) -> Self {
        let mut list = List::new(vec![
            Column { title: "Name".into(), width: 0, right: false },
            Column { title: "Size".into(), width: 8, right: true },
            Column { title: "Modified".into(), width: 16, right: false },
        ]);
        list.set_focused(true);
        let mut f = Self {
            dir: PathBuf::from("/"),
            entries: Vec::new(),
            parent_row: false,
            skipped: false,
            hidden: false,
            titlebar: TitleBar::new("").with_icon(Icon::Folder),
            tools: Toolbar::new(&TOOLS),
            path: Field::new(""),
            list,
            status: StatusBar::new(),
            dialog: None,
            menu: None,
            job: None,
            transferring: false,
            size: (0, 0),
            title: String::new(),
            relayout: false,
        };
        if let Err(message) = f.go(dir, None) {
            let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from);
            let _ = f.go(&home, None);
            f.message(&message);
        }
        f
    }

    /// Shows `dir`, selecting `select` if it's there.
    fn go(&mut self, dir: &Path, select: Option<&str>) -> Result<(), String> {
        let dir = std::fs::canonicalize(dir).map_err(io_error(dir))?;
        if dir.to_str().is_none() {
            return Err("The folder path isn't UTF-8.".into());
        }
        let (entries, skipped) = read_folder(&dir, self.hidden).map_err(io_error(&dir))?;
        self.skipped = skipped;
        self.dir = dir;
        self.entries = entries;
        self.parent_row = self.dir.parent().is_some();
        let rows = self.parent_row.then(|| vec!["..".to_string(), String::new(), String::new()]).into_iter();
        let rows = rows.chain(self.entries.iter().map(|e| {
            let size = if e.dir { String::new() } else { human_size(e.size) };
            vec![e.name.clone(), size, e.modified.map(local_time).unwrap_or_default()]
        }));
        self.list.set_rows(rows.collect());
        // Folders and files tell apart by their icons, as on Windows.
        let parent = self.parent_row.then_some(Icon::Folder).into_iter();
        let icons = self.entries.iter().map(|e| if e.dir { Icon::Folder } else { Icon::Document });
        self.list.set_icons(parent.chain(icons).collect());
        if let Some(i) = select.and_then(|name| self.entries.iter().position(|e| e.name == name)) {
            self.list.set_selected(i + usize::from(self.parent_row));
        }
        self.path.set_text(&self.dir.to_string_lossy());
        self.status_text();
        Ok(())
    }

    fn reload(&mut self, select: Option<&str>) {
        let dir = self.dir.clone();
        let select = select.map(str::to_string).or_else(|| self.selected().map(|e| e.name.clone()));
        if let Err(message) = self.go(&dir, select.as_deref()) {
            self.message(&message);
        }
    }

    fn status_text(&mut self) {
        let text = match &self.job {
            Some(job) => {
                let verb = match job.operation {
                    Operation::Copy => "Copying",
                    Operation::Move => "Moving",
                    Operation::Delete => "Deleting",
                };
                let c = &job.counts;
                if !c.measured.load(Ordering::Relaxed) {
                    self.status.set_progress(None);
                    format!("{verb} {}…    Esc cancels", job.select)
                } else {
                    let (files, bytes) = (c.files.load(Ordering::Relaxed), c.bytes.load(Ordering::Relaxed));
                    let (total_files, total_bytes) = (c.total_files.load(Ordering::Relaxed), c.total_bytes.load(Ordering::Relaxed));
                    let done = if total_bytes > 0 { bytes as f64 / total_bytes as f64 } else { files as f64 / total_files.max(1) as f64 };
                    self.status.set_progress(Some(done));
                    format!(
                        "{verb} {}: {files} of {total_files} files, {} of {}    Esc cancels",
                        job.select,
                        human_size(bytes),
                        human_size(total_bytes)
                    )
                }
            }
            None => {
                self.status.set_progress(None);
                let free = free_space(&self.dir).map(|b| format!("    {} free", human_size(b))).unwrap_or_default();
                let hidden = if self.hidden { "    hidden files shown" } else { "" };
                let skipped = if self.skipped { "    non-UTF-8 names omitted" } else { "" };
                format!("{} items{free}{hidden}{skipped}", self.entries.len())
            }
        };
        self.status.set(&text);
    }

    fn selected(&self) -> Option<&Entry> {
        let row = self.list.selected()?;
        self.entries.get(row.checked_sub(usize::from(self.parent_row))?)
    }

    fn layout(&mut self) {
        let (w, h) = self.size;
        let bar = bar_height();
        let r = self.titlebar.layout(w, h);
        self.tools.place(Rect::new(r.x, r.y, r.w, bar));
        self.path.place(Rect::new(r.x, r.y + bar, r.w, bar));
        self.list.place(Rect::new(r.x, r.y + 2 * bar, r.w, r.h - 3 * bar));
        self.status.place(Rect::new(r.x, r.y + r.h - bar, r.w, bar));
        if let Some((d, _)) = &mut self.dialog {
            d.layout(Rect::new(0, 0, w, h));
        }
    }

    fn focus_path(&mut self, path: bool) {
        self.path.set_focused(path);
        self.list.set_focused(!path);
    }

    fn show(&mut self, dialog: Dialog, pending: Pending) {
        let mut dialog = dialog;
        dialog.layout(Rect::new(0, 0, self.size.0, self.size.1));
        self.list.set_focused(false);
        self.path.set_focused(false);
        self.dialog = Some((dialog, pending));
    }

    fn message(&mut self, text: &str) {
        self.show(Dialog::new("Files", text, None, &["OK"]), Pending::Message);
    }

    fn up(&mut self) {
        let Some(parent) = self.dir.parent().map(Path::to_path_buf) else {
            return;
        };
        let child = self.dir.file_name().map(|n| n.to_string_lossy().into_owned());
        if let Err(message) = self.go(&parent, child.as_deref()) {
            self.message(&message);
        }
    }

    fn activate(&mut self, row: usize, cx: &mut Context) {
        if self.parent_row && row == 0 {
            return self.up();
        }
        let Some(entry) = self.entries.get(row - usize::from(self.parent_row)).cloned() else {
            return;
        };
        let path = self.dir.join(&entry.name);
        if entry.dir {
            if let Err(message) = self.go(&path, None) {
                self.message(&message);
            }
        } else {
            let app = if is_text(&path) || entry.size == 0 { "notepad" } else { "default" };
            cx.open.push((app.into(), path.to_string_lossy().into_owned()));
        }
    }

    fn command(&mut self, index: usize, cx: &mut Context) {
        let name = self.selected().map(|e| e.name.clone());
        let folder = format!("{}/", self.dir.display());
        match (index, name) {
            (0, _) => self.up(),
            (1, _) => self.show(Dialog::new("New folder", "Name:", Some("New folder"), &["Create", "Cancel"]), Pending::NewFolder),
            (2, Some(name)) => self.show(Dialog::new("Rename", &format!("New name for {name}:"), Some(&name), &["Rename", "Cancel"]), Pending::Rename(name)),
            (3, Some(name)) => self.show(Dialog::new("Copy to", &format!("Copy {name} to the folder:"), Some(&folder), &["Copy", "Cancel"]), Pending::CopyTo(name)),
            (4, Some(name)) => self.show(Dialog::new("Move to", &format!("Move {name} to the folder:"), Some(&folder), &["Move", "Cancel"]), Pending::MoveTo(name)),
            (5, Some(name)) => {
                let text = format!("Delete {name}? This can't be undone.");
                self.show(Dialog::new("Delete", &text, None, &["Delete", "Cancel"]), Pending::Delete(name))
            }
            (6, _) => cx.open.push(("terminal".into(), self.dir.to_string_lossy().into_owned())),
            _ => {}
        }
    }

    /// The context menu for `row` (an entry), or for the folder itself.
    fn open_menu(&mut self, row: Option<usize>, x: i32, y: i32) {
        let entry = row.filter(|&r| !(self.parent_row && r == 0)).is_some();
        let hidden = if self.hidden { "Hide hidden files" } else { "Show hidden files" };
        let mut items: Vec<(&str, &str, Option<Choice>)> = Vec::new();
        if entry {
            items.push(("Open", "Enter", Some(Choice::Open)));
            if self.selected().is_some_and(|e| e.dir) {
                items.push(("Open in new window", "", Some(Choice::Window(true))));
            }
            items.extend([
                ("-", "", None),
                ("Rename", "F2", Some(Choice::Command(2))),
                ("Copy to…", "", Some(Choice::Command(3))),
                ("Move to…", "", Some(Choice::Command(4))),
            ]);
            if self.selected().is_some_and(|e| e.regular) {
                items.push(("Transfer to Client…", "", Some(Choice::Transfer)));
            }
            items.extend([
                ("Delete", "Del", Some(Choice::Command(5))),
                ("-", "", None),
            ]);
        }
        items.extend([
            ("New window", "Ctrl+N", Some(Choice::Window(false))),
            ("New folder", "Ctrl+Shift+N", Some(Choice::Command(1))),
            ("Paste", "Ctrl+V", Some(Choice::Paste)),
            ("Terminal here", "", Some(Choice::Command(6))),
            ("-", "", None),
            (hidden, "Ctrl+H", Some(Choice::Hidden)),
        ]);
        let mut menu = Menu::new(&items.iter().map(|&(l, s, _)| (l, s)).collect::<Vec<_>>());
        menu.open_at(x, y, Rect::new(0, 0, self.size.0, self.size.1));
        self.menu = Some((menu, items.into_iter().map(|i| i.2).collect()));
    }

    fn choose(&mut self, choice: Choice, cx: &mut Context) {
        match choice {
            Choice::Paste | Choice::Transfer => {
                if self.job.is_some() || self.transferring {
                    return self.message("A file operation is already in progress.");
                }
                cx.files = Some(if choice == Choice::Paste {
                    rdui::FileAction::Paste(self.dir.clone())
                } else {
                    let Some(entry) = self.selected().filter(|e| e.regular) else { return };
                    rdui::FileAction::Send(self.dir.join(&entry.name))
                });
                self.transferring = true;
                self.status.set("File transfer on your computer…    Esc cancels");
            }
            Choice::Open => {
                if let Some(row) = self.list.selected() {
                    self.activate(row, cx);
                }
            }
            Choice::Command(index) => self.command(index, cx),
            Choice::Window(selection) => {
                let dir = match self.selected() {
                    Some(e) if selection && e.dir => self.dir.join(&e.name),
                    _ => self.dir.clone(),
                };
                cx.open.push(("files".into(), dir.to_string_lossy().into_owned()));
            }
            Choice::Hidden => {
                self.hidden = !self.hidden;
                self.reload(None);
            }
        }
    }

    fn answer(&mut self, pending: Pending, action: DialogAction) {
        let DialogAction::Answer(0, text) = action else {
            return;
        };
        let target = |text: &str| -> Result<PathBuf, String> {
            let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from);
            let path = match text.strip_prefix('~') {
                Some(rest) => home.join(rest.trim_start_matches('/')),
                None => self.dir.join(text),
            };
            if path.is_dir() {
                Ok(path)
            } else {
                Err(format!("{} isn't a folder.", path.display()))
            }
        };
        let result = match pending {
            Pending::Message => Ok(()),
            Pending::NewFolder if valid_name(&text) => {
                std::fs::create_dir(self.dir.join(&text)).map(|_| self.reload(Some(&text))).map_err(io_error(&self.dir.join(&text)))
            }
            Pending::Rename(old) if valid_name(&text) => {
                let to = self.dir.join(&text);
                rename_new(&self.dir.join(&old), &to).map(|_| self.reload(Some(&text))).map_err(io_error(&to))
            }
            Pending::NewFolder | Pending::Rename(_) => Err(format!("\"{text}\" can't be a name.")),
            Pending::CopyTo(name) => target(&text).map(|to| self.start(Operation::Copy, &name, &to.join(&name))),
            Pending::MoveTo(name) => target(&text).map(|to| self.start(Operation::Move, &name, &to.join(&name))),
            Pending::Delete(name) => {
                self.start(Operation::Delete, &name, Path::new(""));
                Ok(())
            }
        };
        if let Err(message) = result {
            self.message(&message);
        }
    }

    fn start(&mut self, operation: Operation, name: &str, to: &Path) {
        let Ok((wake, worker_wake)) = UnixStream::pair() else {
            return self.message("Can't start a worker.");
        };
        let _ = wake.set_nonblocking(true);
        let _ = worker_wake.set_nonblocking(true);
        let progress = Progress { cancel: Arc::default(), counts: Arc::default(), wake: worker_wake, last_wake: Cell::new(Instant::now()) };
        let result: Arc<Mutex<Option<Result<(), String>>>> = Arc::default();
        let (from, to, done) = (self.dir.join(name), to.to_path_buf(), result.clone());
        let (cancel, counts) = (progress.cancel.clone(), progress.counts.clone());
        let thread = std::thread::Builder::new().name("rdapps-files".into()).spawn(move || {
            let outcome = run(operation, &from, &to, &progress);
            *done.lock().unwrap() = Some(outcome);
            let _ = (&progress.wake).write(&[1]);
        });
        match thread {
            Ok(thread) => {
                self.job = Some(Job { operation, select: name.into(), cancel, counts, result, wake, thread: Some(thread) });
                self.status_text();
            }
            Err(e) => self.message(&format!("Can't start a worker: {e}")),
        }
    }

    /// Takes the worker's news; reloads when it's done.
    fn job_progress(&mut self) {
        let Some(job) = &mut self.job else {
            return;
        };
        let mut sink = [0; 256];
        while matches!((&job.wake).read(&mut sink), Ok(n) if n > 0) {}
        let Some(outcome) = job.result.lock().unwrap().take() else {
            return self.status_text();
        };
        if let Some(thread) = job.thread.take() {
            let _ = thread.join();
        }
        let select = (job.operation == Operation::Copy).then(|| job.select.clone());
        self.job = None;
        self.reload(select.as_deref());
        if let Err(message) = outcome {
            self.message(&message);
        }
    }

    /// Selects the next entry starting with `c`, as Explorer does.
    fn type_ahead(&mut self, c: char) {
        let lower = c.to_lowercase().to_string();
        let first = usize::from(self.parent_row);
        let current = self.list.selected().unwrap_or(0);
        let count = self.entries.len();
        let found = (1..=count)
            .map(|i| (current.saturating_sub(first) + i) % count)
            .find(|&i| self.entries[i].name.to_lowercase().starts_with(&lower));
        if let Some(i) = found {
            self.list.set_selected(i + first);
        }
    }

    fn key(&mut self, key: Key, ctrl: bool, shift: bool, alt: bool, cx: &mut Context) -> bool {
        match (key, ctrl, shift, alt) {
            (Key::Backspace, false, false, false) | (Key::Up, false, false, true) => self.up(),
            (Key::F(2), ..) => self.command(2, cx),
            (Key::Delete, false, false, false) => self.command(5, cx),
            (Key::Char('v' | 'V'), true, false, false) => self.choose(Choice::Paste, cx),
            (Key::Char('n'), true, false, false) => self.choose(Choice::Window(false), cx),
            (Key::Char('n'), true, true, false) => self.command(1, cx),
            (Key::F(5), ..) => self.reload(None),
            (Key::Char('h'), true, false, false) => self.choose(Choice::Hidden, cx),
            (Key::F(10), false, true, false) => {
                let row = self.list.selected();
                let at = row.and_then(|r| self.list.row_rect(r)).unwrap_or(self.list.rect);
                self.open_menu(row, at.x + 4 * rdui::cell().0, at.y + at.h);
            }
            (Key::Char('l'), true, false, false) => self.focus_path(true),
            (Key::Char('w'), true, false, false) => cx.close = true,
            (Key::Escape, ..) if self.job.is_some() => {
                if let Some(job) = &self.job {
                    job.cancel.store(true, Ordering::Relaxed);
                }
            }
            (Key::Char(c), false, _, false) if self.list.focused && !c.is_control() => self.type_ahead(c),
            _ => return false,
        }
        true
    }

    fn refresh(&mut self, cx: &mut Context) {
        let title = format!("{} — Files", self.dir.display());
        if title != self.title {
            self.titlebar.set_title(&title);
            cx.title = Some(title.clone());
            self.title = title;
        }
    }
}

impl App for Files {
    fn title(&self) -> String {
        self.title.clone()
    }

    fn event(&mut self, e: &Event, cx: &mut Context) {
        match e {
            Event::Resize { width, height } => {
                self.size = (*width, *height);
                self.layout();
            }
            Event::Readable => self.job_progress(),
            Event::Close => cx.close = true,
            Event::Focus(focused) => self.titlebar.set_active(*focused),
            Event::FileFinished(result) if self.transferring => {
                self.transferring = false;
                self.reload(None);
                if let Err(message) = result {
                    self.message(message);
                }
            }
            Event::Key { key: Key::Escape, .. } if self.transferring => {
                cx.files = Some(rdui::FileAction::Cancel);
                self.status.set("Cancelling…");
            }
            _ if self.menu.is_some() => {
                let (mut menu, choices) = self.menu.take().unwrap();
                match menu.event(e) {
                    Some(action) => {
                        self.relayout = true;
                        if let MenuAction::Chosen(i) = action {
                            if let Some(choice) = choices[i] {
                                self.choose(choice, cx);
                            }
                        }
                    }
                    None => self.menu = Some((menu, choices)),
                }
            }
            _ if self.dialog.is_some() => {
                let (mut dialog, pending) = self.dialog.take().unwrap();
                match dialog.event(e, cx) {
                    Some(action) => {
                        self.relayout = true;
                        self.list.set_focused(true);
                        self.answer(pending, action);
                    }
                    None => self.dialog = Some((dialog, pending)),
                }
            }
            Event::Key { key, mods, .. } if !self.transferring && !self.path.focused
                && self.key(*key, mods.ctrl, mods.shift, mods.alt, cx) => {}
            _ => {
                match self.titlebar.event(e) {
                    Some(TitleAction::Close) => cx.close = true,
                    Some(TitleAction::Minimize) => cx.minimize = true,
                    Some(TitleAction::Maximize) => cx.maximize = true,
                    Some(TitleAction::Move) => cx.start_move = true,
                    None => {}
                }
                if self.transferring {
                    return;
                }
                if let Some(index) = self.tools.event(e) {
                    self.command(index, cx);
                }
                if let Event::Down { x, y, .. } = e {
                    if self.path.rect.contains(*x, *y) {
                        self.focus_path(true);
                    } else if self.list.rect.contains(*x, *y) {
                        self.focus_path(false);
                    }
                }
                match self.path.event(e, cx) {
                    Some(FieldAction::Enter) => {
                        let text = self.path.text().to_string();
                        let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from);
                        let dir = match text.strip_prefix('~') {
                            Some(rest) => home.join(rest.trim_start_matches('/')),
                            None => self.dir.join(text),
                        };
                        match self.go(&dir, None) {
                            Ok(()) => self.focus_path(false),
                            Err(message) => self.message(&message),
                        }
                    }
                    Some(FieldAction::Escape) => {
                        self.path.set_text(&self.dir.to_string_lossy());
                        self.focus_path(false);
                    }
                    _ => {}
                }
                match self.list.event(e) {
                    Some(ListAction::Activate(row)) => self.activate(row, cx),
                    Some(ListAction::Menu(row)) => {
                        if let Event::Down { x, y, .. } = e {
                            self.open_menu(row, *x, *y);
                        }
                    }
                    Some(ListAction::Select(_)) | None => {}
                }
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
        self.path.paint(c);
        self.list.paint(c);
        self.status.paint(c);
        if let Some((d, _)) = &mut self.dialog {
            d.paint(c);
        }
        if let Some((m, _)) = &mut self.menu {
            m.paint(c);
        }
    }

    fn ime(&self) -> Option<(Rect, Purpose)> {
        if self.menu.is_some() {
            return None;
        }
        let rect = match &self.dialog {
            Some((d, _)) => d.ime_rect(),
            None => self.path.ime_rect(),
        };
        rect.map(|r| (r, Purpose::Text))
    }

    fn fd(&self) -> Option<BorrowedFd<'_>> {
        self.job.as_ref().map(|j| j.wake.as_fd())
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        // A closed window cancels its job; the thread ends at the next file.
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rdui::Mods;

    fn dir(name: &str) -> PathBuf {
        let d = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tmp/rdapps-tests").join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::canonicalize(d).unwrap()
    }

    fn key(key: Key) -> Event {
        Event::Key { key, mods: Mods::default(), text: None }
    }

    fn files(d: &Path) -> (Files, Canvas) {
        let mut f = Files::new(d);
        f.event(&Event::Resize { width: 640, height: 400 }, &mut Context::default());
        let mut c = Canvas::new(640, 400);
        f.paint(&mut c);
        (f, c)
    }

    /// Answers the open dialog with `text` in its field.
    fn answer(f: &mut Files, text: &str) {
        let mut cx = Context::default();
        for _ in 0..300 {
            f.event(&key(Key::Backspace), &mut cx);
        }
        f.event(&Event::Input(text.into()), &mut cx);
        f.event(&key(Key::Enter), &mut cx);
    }

    /// Waits for the worker like the host would: Readable until it's done.
    fn finish(f: &mut Files) {
        for _ in 0..500 {
            if f.job.is_none() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            f.event(&Event::Readable, &mut Context::default());
        }
        panic!("the job didn't finish");
    }

    #[test]
    fn lists_folders_first_and_opens_by_kind() {
        let d = dir("list");
        std::fs::create_dir(d.join("b")).unwrap();
        std::fs::write(d.join("a.txt"), "text").unwrap();
        std::fs::write(d.join("c.bin"), [0, 1, 2]).unwrap();
        std::fs::write(d.join(".hidden"), "").unwrap();
        let (mut f, _) = files(&d);
        let names: Vec<_> = f.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["b", "a.txt", "c.bin"]);
        let mut cx = Context::default();
        f.event(&Event::Key { key: Key::Char('c'), mods: Mods::default(), text: Some("c".into()) }, &mut cx);
        f.event(&key(Key::Enter), &mut cx);
        f.event(&Event::Key { key: Key::Char('a'), mods: Mods::default(), text: Some("a".into()) }, &mut cx);
        f.event(&key(Key::Enter), &mut cx);
        let opened: Vec<_> = cx.open.iter().map(|(app, path)| (app.as_str(), Path::new(path).file_name().unwrap().to_str().unwrap())).collect();
        assert_eq!(opened, [("default", "c.bin"), ("notepad", "a.txt")]);
        f.event(&Event::Key { key: Key::Char('h'), mods: Mods { ctrl: true, ..Mods::default() }, text: None }, &mut cx);
        assert_eq!(f.entries.len(), 4);
        // Into b and back up: b stays selected.
        f.event(&Event::Key { key: Key::Char('b'), mods: Mods::default(), text: Some("b".into()) }, &mut cx);
        f.event(&key(Key::Enter), &mut cx);
        assert_eq!(f.dir, d.join("b"));
        f.event(&key(Key::Backspace), &mut cx);
        assert_eq!(f.selected().map(|e| e.name.as_str()), Some("b"));
        assert!(f.status.rect.w > 0 && local_time(0).len() == 16);
    }

    #[test]
    fn new_folder_rename_copy_move_and_delete() {
        let d = dir("ops");
        std::fs::create_dir_all(d.join("src/deep")).unwrap();
        std::fs::write(d.join("src/deep/f"), "x").unwrap();
        std::os::unix::fs::symlink("deep/f", d.join("src/link")).unwrap();
        let (mut f, mut c) = files(&d);
        let mut cx = Context::default();

        f.command(1, &mut cx);
        answer(&mut f, "dest");
        assert!(d.join("dest").is_dir());
        assert_eq!(f.selected().map(|e| e.name.as_str()), Some("dest"));
        f.paint(&mut c);

        f.type_ahead('s');
        f.command(3, &mut cx);
        answer(&mut f, "dest");
        finish(&mut f);
        assert_eq!(std::fs::read_to_string(d.join("dest/src/deep/f")).unwrap(), "x");
        assert_eq!(std::fs::read_link(d.join("dest/src/link")).unwrap(), Path::new("deep/f"));

        // Copying again fails: the target exists.
        f.type_ahead('s');
        f.command(3, &mut cx);
        answer(&mut f, "dest");
        finish(&mut f);
        assert!(matches!(f.dialog, Some((_, Pending::Message))));
        f.event(&key(Key::Enter), &mut cx);

        f.type_ahead('s');
        f.command(2, &mut cx);
        answer(&mut f, "moved");
        assert!(d.join("moved").is_dir());
        f.command(4, &mut cx);
        answer(&mut f, "nowhere");
        assert!(matches!(f.dialog, Some((_, Pending::Message))));
        f.event(&key(Key::Enter), &mut cx);
        f.type_ahead('m');
        f.command(4, &mut cx);
        answer(&mut f, "dest");
        finish(&mut f);
        assert!(d.join("dest/moved/deep/f").exists() && !d.join("moved").exists());

        f.type_ahead('d');
        f.command(5, &mut cx);
        f.event(&key(Key::Enter), &mut cx);
        finish(&mut f);
        assert!(!d.join("dest").exists());
        assert!(f.entries.is_empty());
    }

    #[test]
    fn file_transfer_only_offers_remote_paths_and_preserves_text_fields() {
        let folder = dir("transfer");
        let path = folder.join("note.txt");
        std::fs::write(&path, "text").unwrap();
        std::os::unix::fs::symlink(&path, folder.join("shortcut")).unwrap();
        let (mut f, mut canvas) = files(&folder);
        let mut cx = Context::default();
        let paste = Event::Key { key: Key::Char('v'), mods: Mods { ctrl: true, ..Mods::default() }, text: None };

        f.path.focused = true;
        f.event(&paste, &mut cx);
        assert!(cx.paste && cx.files.is_none());
        f.path.focused = false;
        cx.paste = false;
        f.event(&paste, &mut cx);
        assert!(!cx.paste && matches!(cx.files.take(), Some(rdui::FileAction::Paste(d)) if d == folder));
        f.event(&paste, &mut cx);
        assert!(cx.files.is_none());
        f.event(&key(Key::Escape), &mut cx);
        assert!(matches!(cx.files.take(), Some(rdui::FileAction::Cancel)));
        f.event(&Event::FileFinished(Ok(())), &mut cx);
        f.paint(&mut canvas);

        f.list.set_selected(2);
        f.open_menu(Some(2), 20, 90);
        let (_, choices) = f.menu.take().unwrap();
        assert!(!choices.contains(&Some(Choice::Transfer)));
        f.list.set_selected(1);
        f.open_menu(Some(1), 20, 90);
        let (_, choices) = f.menu.take().unwrap();
        assert!(choices.contains(&Some(Choice::Transfer)) && choices.contains(&Some(Choice::Paste)));
        f.choose(Choice::Transfer, &mut cx);
        assert!(matches!(cx.files.take(), Some(rdui::FileAction::Send(p)) if p == path));
        f.event(&Event::FileFinished(Ok(())), &mut cx);
        assert!(!f.transferring && f.job.is_none());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "text");
    }

    #[test]
    fn right_click_menus_act_on_the_row_or_the_folder() {
        let d = dir("menu");
        std::fs::write(d.join("a.txt"), "x").unwrap();
        let (mut f, mut c) = files(&d);
        let mut cx = Context::default();
        let row = f.list.row_rect(1).unwrap();
        let right = |x, y| Event::Down { x, y, button: rdui::Button::Right, clicks: 1 };
        f.event(&right(row.x + 5, row.y + 2), &mut cx);
        assert_eq!(f.selected().map(|e| e.name.as_str()), Some("a.txt"));
        f.paint(&mut c);
        // Open, Rename: Enter on the second item asks for the new name.
        f.event(&key(Key::Down), &mut cx);
        f.event(&key(Key::Down), &mut cx);
        f.event(&key(Key::Enter), &mut cx);
        assert!(f.menu.is_none());
        assert!(matches!(&f.dialog, Some((_, Pending::Rename(name))) if name == "a.txt"));
        f.event(&key(Key::Escape), &mut cx);
        // Below the rows: the folder's menu, without entry commands: New
        // window, then New folder.
        let below = right(row.x + 5, f.list.rect.y + f.list.rect.h - 4);
        f.event(&below, &mut cx);
        f.event(&key(Key::Down), &mut cx);
        f.event(&key(Key::Enter), &mut cx);
        assert_eq!(cx.open, [("files".to_string(), d.to_string_lossy().into_owned())]);
        f.event(&below, &mut cx);
        f.event(&key(Key::Down), &mut cx);
        f.event(&key(Key::Down), &mut cx);
        f.event(&key(Key::Enter), &mut cx);
        assert!(matches!(&f.dialog, Some((_, Pending::NewFolder))));
        f.event(&key(Key::Escape), &mut cx);
        // Shift+F10 opens it from the keyboard; Escape closes it.
        f.event(&Event::Key { key: Key::F(10), mods: Mods { shift: true, ..Mods::default() }, text: None }, &mut cx);
        assert!(f.menu.is_some());
        f.event(&key(Key::Escape), &mut cx);
        assert!(f.menu.is_none() && f.dialog.is_none());
        f.paint(&mut c);
    }

    #[test]
    fn new_windows_open_this_folder_or_the_selected_one() {
        let d = dir("windows");
        std::fs::create_dir(d.join("sub")).unwrap();
        let (mut f, _) = files(&d);
        let mut cx = Context::default();
        let ctrl_n = Event::Key { key: Key::Char('n'), mods: Mods { ctrl: true, ..Mods::default() }, text: None };
        f.event(&ctrl_n, &mut cx);
        // A folder's menu: Open, then Open in new window.
        let row = f.list.row_rect(1).unwrap();
        f.event(&Event::Down { x: row.x + 5, y: row.y + 2, button: rdui::Button::Right, clicks: 1 }, &mut cx);
        f.event(&key(Key::Down), &mut cx);
        f.event(&key(Key::Down), &mut cx);
        f.event(&key(Key::Enter), &mut cx);
        let path = |p: &std::path::Path| ("files".to_string(), p.to_string_lossy().into_owned());
        assert_eq!(cx.open, [path(&d), path(&d.join("sub"))]);
    }

    #[test]
    fn copies_and_moves_protect_existing_paths_and_reject_recursive_copies() {
        let d = dir("copy-safety");
        let (_wake, worker) = UnixStream::pair().unwrap();
        let p = Progress { cancel: Arc::default(), counts: Arc::default(), wake: worker, last_wake: Cell::new(Instant::now()) };
        let src = d.join("src");
        let link = d.join("link");
        std::fs::create_dir_all(src.join("child")).unwrap();
        std::fs::write(src.join("file"), "source").unwrap();
        std::os::unix::fs::symlink("missing", &link).unwrap();
        for op in [Operation::Copy, Operation::Move] {
            assert!(run(op, &src.join("file"), &link, &p).is_err());
        }
        assert!(rename_new(&src.join("file"), &link).is_err());
        assert!(link.is_symlink() && !d.join("missing").exists());
        assert!(src.join("file").exists());
        std::os::unix::fs::symlink("src/child", d.join("alias")).unwrap();
        assert!(run(Operation::Copy, &src, &d.join("alias/copy"), &p).is_err());
        assert_eq!(std::fs::read_dir(src.join("child")).unwrap().count(), 0);
    }

    #[test]
    fn unrepresentable_names_do_not_alias_utf8_files_and_pipes_are_not_text() {
        use std::os::unix::ffi::OsStrExt;
        let d = dir("file-names");
        let binary = d.join(std::ffi::OsStr::from_bytes(b"bad\xff"));
        std::fs::write(&binary, "raw name").unwrap();
        std::fs::write(d.join("bad\u{fffd}"), "valid name").unwrap();
        let (entries, skipped) = read_folder(&d, false).unwrap();
        assert!(skipped);
        assert_eq!(entries.len(), 1);
        assert_eq!(std::fs::read_to_string(d.join(&entries[0].name)).unwrap(), "valid name");
        let fifo = d.join("pipe");
        rustix::fs::mkfifoat(rustix::fs::CWD, &fifo, rustix::fs::Mode::RUSR).unwrap();
        assert!(!is_text(&fifo));
    }

    #[test]
    fn copies_count_bytes_in_chunks_and_cancel_cleans_up() {
        let d = dir("progress");
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::write(d.join("src/big"), vec![7u8; 2 * CHUNK as usize + 5]).unwrap();
        std::fs::write(d.join("src/small"), "x").unwrap();
        let (_wake, worker) = UnixStream::pair().unwrap();
        worker.set_nonblocking(true).unwrap();
        let p = Progress { cancel: Arc::default(), counts: Arc::default(), wake: worker, last_wake: Cell::new(Instant::now()) };
        run(Operation::Copy, &d.join("src"), &d.join("copy"), &p).unwrap();
        let c = &p.counts;
        assert!(c.measured.load(Ordering::Relaxed));
        assert_eq!((c.files.load(Ordering::Relaxed), c.total_files.load(Ordering::Relaxed)), (3, 3));
        assert_eq!(c.bytes.load(Ordering::Relaxed), 2 * CHUNK + 6);
        assert_eq!(c.total_bytes.load(Ordering::Relaxed), 2 * CHUNK + 6);
        assert_eq!(std::fs::read(d.join("copy/big")).unwrap(), std::fs::read(d.join("src/big")).unwrap());

        p.cancel.store(true, Ordering::Relaxed);
        assert_eq!(run(Operation::Copy, &d.join("src"), &d.join("again"), &p), Err("Cancelled.".into()));
        assert!(!d.join("again").exists());
    }
}
