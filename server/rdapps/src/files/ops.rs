// SPDX-License-Identifier: Apache-2.0
//! Copies, moves, deletions and archives, on a worker thread that touches
//! only the file system and wakes the host through a socket. Nothing is
//! ever overwritten: what is replaced goes to the trash.
use super::{io_error, trash};
use std::cell::Cell;
use std::io::{Read, Write};
use std::os::unix::{fs::PermissionsExt, net::UnixStream, process::CommandExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// What to do with a name that is taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clash {
    /// Leave both, the new one with a number.
    Both,
    /// Move the old one to the trash.
    Replace,
    Skip,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Task {
    Copy { from: Vec<PathBuf>, to: PathBuf, clash: Clash },
    Move { from: Vec<PathBuf>, to: PathBuf, clash: Clash },
    Trash(Vec<PathBuf>),
    /// For good.
    Delete(Vec<PathBuf>),
    Restore(Vec<super::folder::Entry>),
    /// Deletes these from the trash.
    Erase(Vec<PathBuf>),
    /// Deletes everything from the trash.
    Empty,
    Extract { archive: PathBuf, to: PathBuf },
    Compress { from: Vec<PathBuf>, to: PathBuf },
}

impl Task {
    pub fn verb(&self) -> &'static str {
        match self {
            Task::Copy { .. } => "Copying",
            Task::Move { .. } | Task::Trash(_) => "Moving",
            Task::Delete(_) | Task::Erase(_) | Task::Empty => "Deleting",
            Task::Restore(_) => "Restoring",
            Task::Extract { .. } => "Extracting",
            Task::Compress { .. } => "Compressing",
        }
    }

    /// What it works on, in a few words.
    pub fn subject(&self) -> String {
        let name = |p: &Path| p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned());
        let some = |paths: &[PathBuf]| if let [one] = paths { name(one) } else { format!("{} items", paths.len()) };
        match self {
            Task::Copy { from, .. } | Task::Move { from, .. } | Task::Compress { from, .. } => some(from),
            Task::Trash(paths) | Task::Delete(paths) | Task::Erase(paths) => some(paths),
            Task::Empty => "everything in the trash".into(),
            Task::Restore(entries) => if let [one] = &entries[..] { one.name.clone() } else { format!("{} items", entries.len()) },
            Task::Extract { archive, .. } => name(archive),
        }
    }
}

/// What a task did: the files it made, to select them, and what went wrong.
#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    pub made: Vec<PathBuf>,
    pub errors: Vec<String>,
}

/// A task on its worker thread. Dropping it cancels it.
pub struct Job {
    pub task: Task,
    pub counts: Arc<Counts>,
    pub wake: UnixStream,
    cancel: Arc<AtomicBool>,
    result: Arc<Mutex<Option<Outcome>>>,
    thread: Option<JoinHandle<()>>,
}

impl Job {
    pub fn start(task: Task) -> std::io::Result<Self> {
        let (wake, worker) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        worker.set_nonblocking(true)?;
        let progress = Progress::new(worker);
        let (cancel, counts) = (progress.cancel.clone(), progress.counts.clone());
        let result: Arc<Mutex<Option<Outcome>>> = Arc::default();
        let (done, work) = (result.clone(), task.clone());
        let thread = std::thread::Builder::new().name("rdapps-files".into()).spawn(move || {
            let outcome = run(work, &progress);
            *done.lock().unwrap() = Some(outcome);
            let _ = (&progress.wake).write(&[1]);
        })?;
        Ok(Self { task, counts, wake, cancel, result, thread: Some(thread) })
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Takes the worker's news; its outcome once it has ended.
    pub fn poll(&mut self) -> Option<Outcome> {
        let mut sink = [0; 256];
        while matches!((&self.wake).read(&mut sink), Ok(n) if n > 0) {}
        let outcome = self.result.lock().unwrap().take()?;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        Some(outcome)
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// A copy's progress: what's done, and the totals once the tree is measured.
#[derive(Default)]
pub struct Counts {
    pub files: AtomicU64,
    pub bytes: AtomicU64,
    pub total_files: AtomicU64,
    pub total_bytes: AtomicU64,
    pub measured: AtomicBool,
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
const CANCELLED: &str = "Cancelled.";

impl Progress {
    fn new(wake: UnixStream) -> Self {
        Self { cancel: Arc::default(), counts: Arc::default(), wake, last_wake: Cell::new(Instant::now()) }
    }

    fn check(&self) -> Result<(), String> {
        if self.cancel.load(Ordering::Relaxed) { Err(CANCELLED.into()) } else { Ok(()) }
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

/// Copies a tree without following symbolic links, keeping permissions and
/// modification times.
fn copy_tree(from: &Path, to: &Path, p: &Progress) -> Result<(), String> {
    p.file()?;
    let meta = std::fs::symlink_metadata(from).map_err(io_error(from))?;
    let kind = meta.file_type();
    let times = |file: &std::fs::File| match meta.modified() {
        Ok(modified) => file.set_times(std::fs::FileTimes::new().set_modified(modified)),
        Err(_) => Ok(()),
    };
    if kind.is_symlink() {
        let target = std::fs::read_link(from).map_err(io_error(from))?;
        std::os::unix::fs::symlink(target, to).map_err(io_error(to))
    } else if kind.is_dir() {
        std::fs::create_dir(to).map_err(io_error(to))?;
        for entry in std::fs::read_dir(from).map_err(io_error(from))? {
            let entry = entry.map_err(io_error(from))?;
            copy_tree(&entry.path(), &to.join(entry.file_name()), p)?;
        }
        std::fs::File::open(to).and_then(|dir| times(&dir)).map_err(io_error(to))?;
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
        target.set_permissions(permissions).and_then(|()| times(&target)).map_err(io_error(to))
    } else {
        Err(format!("{} isn't a file, folder or link.", from.display()))
    }
}

pub fn remove_tree(path: &Path) -> std::io::Result<()> {
    if std::fs::symlink_metadata(path)?.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

pub fn rename_new(from: &Path, to: &Path) -> std::io::Result<()> {
    use rustix::fs::{renameat_with, RenameFlags, CWD};
    Ok(renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)?)
}

/// `name` in `folder`, with a number if it is taken: "Report (2).pdf".
pub fn free_name(folder: &Path, name: &str, dir: bool) -> PathBuf {
    let plain = folder.join(name);
    if std::fs::symlink_metadata(&plain).is_err() {
        return plain;
    }
    // "archive.tar.gz" keeps both of its extensions.
    let split = if dir { name.len() } else {
        let stem = name.strip_suffix(".gz").or(name.strip_suffix(".xz")).or(name.strip_suffix(".zst")).or(name.strip_suffix(".bz2"))
            .filter(|s| s.ends_with(".tar")).map_or(name, |s| &s[..s.len() - 4]);
        if stem.len() < name.len() { stem.len() } else { name.rfind('.').filter(|&i| i > 0).unwrap_or(name.len()) }
    };
    let (stem, extension) = name.split_at(split);
    let stem = match stem.strip_suffix(')').and_then(|s| s.rsplit_once(" (")) {
        Some((stem, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => stem,
        _ => stem,
    };
    (2..).map(|n| folder.join(format!("{stem} ({n}){extension}")))
        .find(|p| std::fs::symlink_metadata(p).is_err()).expect("a free name")
}

fn staging(folder: &Path) -> Result<tempfile::TempDir, String> {
    tempfile::Builder::new().prefix(".rmde-").permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(folder).map_err(io_error(folder))
}

/// One item of a copy or a move, to its folder. None if it was skipped.
fn transfer(from: &Path, folder: &Path, moving: bool, clash: Clash, p: &Progress) -> Result<Option<PathBuf>, String> {
    p.check()?;
    let name = from.file_name().ok_or("This can't be copied.")?;
    let meta = std::fs::symlink_metadata(from).map_err(io_error(from))?;
    let folder = folder.canonicalize().map_err(io_error(folder))?;
    if meta.is_dir() && folder.starts_with(from.canonicalize().map_err(io_error(from))?) {
        return Err("A folder can't be put into itself.".into());
    }
    let mut to = folder.join(name);
    let here = from.parent().and_then(|f| f.canonicalize().ok()).is_some_and(|f| f == folder);
    if moving && here {
        return Ok(None);
    }
    let taken = std::fs::symlink_metadata(&to).is_ok();
    if taken && !here && clash == Clash::Skip {
        return Ok(None);
    }
    if taken && (here || clash == Clash::Both) {
        to = free_name(&folder, &name.to_string_lossy(), meta.is_dir());
    }
    let publish = |ready: &Path, to: &Path| {
        if taken && !here && clash == Clash::Replace {
            trash::put(to)?;
        }
        rename_new(ready, to).map_err(io_error(to))
    };
    if moving {
        match publish(from, &to) {
            Ok(()) => return Ok(Some(to)),
            // Across file systems: copy, then delete.
            Err(_) if different_disks(from, &folder) => {}
            Err(e) => return Err(e),
        }
        p.measure(from)?;
        p.counts.measured.store(true, Ordering::Relaxed);
    }
    // Only remove our private staging tree if another process wins the name.
    let staging = staging(&folder)?;
    let contents = staging.path().join("contents");
    copy_tree(from, &contents, p)?;
    p.check()?;
    if moving && taken && clash == Clash::Replace && std::fs::symlink_metadata(&to).is_err() {
        // The first attempt already moved the old one away.
        rename_new(&contents, &to).map_err(io_error(&to))?;
    } else {
        publish(&contents, &to)?;
    }
    if moving {
        // The copy must be on the disk before the original goes.
        if let Ok(folder) = std::fs::File::open(&folder) {
            let _ = rustix::fs::syncfs(&folder);
        }
        remove_tree(from).map_err(io_error(from))?;
    }
    Ok(Some(to))
}

fn different_disks(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let device = |p: &Path| std::fs::symlink_metadata(p).map(|m| m.dev());
    matches!((device(a), device(b)), (Ok(a), Ok(b)) if a != b)
}

fn run(task: Task, p: &Progress) -> Outcome {
    let mut outcome = Outcome::default();
    // Each item stands alone: one that fails doesn't stop the others.
    let mut each = |result: Result<Option<PathBuf>, String>| -> bool {
        match result {
            Ok(made) => outcome.made.extend(made),
            Err(error) => {
                let stop = error == CANCELLED;
                outcome.errors.push(error);
                return !stop;
            }
        }
        true
    };
    match task {
        Task::Copy { from, to, clash } => {
            // What can't be read shows up as an error of the copy itself.
            let _ = from.iter().try_for_each(|f| p.measure(f));
            p.counts.measured.store(true, Ordering::Relaxed);
            from.iter().all(|f| each(transfer(f, &to, false, clash, p)));
        }
        Task::Move { from, to, clash } => { from.iter().all(|f| each(transfer(f, &to, true, clash, p))); }
        Task::Trash(paths) => { paths.iter().all(|f| each(p.file().and_then(|()| trash::put(f)).map(|()| None))); }
        Task::Delete(paths) => { paths.iter().all(|f| each(p.file().and_then(|()| remove_tree(f).map_err(io_error(f))).map(|()| None))); }
        Task::Erase(_) | Task::Empty => {
            let paths = if let Task::Erase(paths) = task { paths } else { trash::list().into_iter().map(|(e, _)| e.path).collect() };
            paths.iter().all(|f| each(p.file().and_then(|()| trash::erase(f).map_err(io_error(f))).map(|()| None)));
        }
        Task::Restore(entries) => { entries.iter().all(|e| each(p.file().and_then(|()| trash::restore(e)).map(Some))); }
        Task::Extract { archive, to } => { each(extract(&archive, &to, p).map(Some)); }
        Task::Compress { from, to } => { each(compress(&from, &to, p).map(Some)); }
    }
    outcome
}

/// The names that are taken in `folder`, of the items going there.
pub fn clashes(from: &[PathBuf], folder: &Path) -> usize {
    let elsewhere = |f: &&PathBuf| f.parent() != Some(folder);
    from.iter().filter(elsewhere).filter(|f| f.file_name().is_some_and(|n| std::fs::symlink_metadata(folder.join(n)).is_ok())).count()
}

/// The program that extracts an archive, by its name.
pub fn extractor(archive: &Path) -> Option<Vec<&'static str>> {
    let name = archive.file_name()?.to_str()?.to_ascii_lowercase();
    let ends = |all: &[&str]| all.iter().any(|e| name.ends_with(e));
    let found = |program: &str| std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(program).is_file()));
    if ends(&[".tar", ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.bz2", ".tbz", ".tbz2", ".tar.zst", ".tzst"]) && found("tar") {
        return Some(vec!["tar", "-xf"]);
    }
    if ends(&[".zip", ".jar"]) && found("unzip") {
        return Some(vec!["unzip", "-q", "-o"]);
    }
    (ends(&[".zip", ".7z", ".rar", ".iso", ".cab", ".deb", ".rpm"]) && found("7z")).then(|| vec!["7z", "x", "-y", "-bd"])
}

/// Runs a program in `folder`. The host reaps every child, so a shell
/// reports the status; the output's end says it is over.
fn tool(argv: &[&std::ffi::OsStr], folder: &Path, p: &Progress) -> Result<(), String> {
    let mut child = Command::new("/bin/sh")
        .args(["-c", "\"$@\" 2>&1 >/dev/null </dev/null; printf '\\n%s' \"$?\"", "sh"]).args(argv)
        .current_dir(folder).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null())
        .process_group(0).spawn().map_err(|e| e.to_string())?;
    let mut output = child.stdout.take().expect("a pipe");
    let _ = rustix::io::ioctl_fionbio(&output, true);
    let mut text = Vec::new();
    let ended = loop {
        let mut buffer = [0; 4096];
        match output.read(&mut buffer) {
            Ok(0) => break Ok(()),
            // Enough to say what went wrong.
            Ok(n) => {
                text.extend(&buffer[..n]);
                let extra = text.len().saturating_sub(8192);
                text.drain(..extra);
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => {
                if let Err(cancelled) = p.check() {
                    // SAFETY: the group is this child's own, made above.
                    unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGTERM) };
                    break Err(cancelled);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => break Err(e.to_string()),
        }
    };
    let _ = child.wait();
    ended?;
    let text = String::from_utf8_lossy(&text);
    let (message, status) = text.rsplit_once('\n').unwrap_or(("", ""));
    if status == "0" {
        return Ok(());
    }
    let last = message.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("The archive program failed.");
    Err(last.trim().to_owned())
}

/// Extracts beside the archive. Several top items get a folder of its name.
fn extract(archive: &Path, to: &Path, p: &Progress) -> Result<PathBuf, String> {
    let program = extractor(archive).ok_or("No program here can extract this archive.")?;
    let staging = staging(to)?;
    let contents = staging.path().join("contents");
    std::fs::create_dir(&contents).map_err(io_error(&contents))?;
    let argv: Vec<&std::ffi::OsStr> = program.iter().map(|s| (*s).as_ref()).chain([archive.as_os_str()]).collect();
    tool(&argv, &contents, p)?;
    p.check()?;
    let mut top: Vec<_> = std::fs::read_dir(&contents).map_err(io_error(&contents))?.flatten().collect();
    let name = archive.file_name().unwrap_or_default().to_string_lossy();
    let (ready, name, dir) = match top.len() {
        0 => return Err("The archive is empty.".into()),
        1 => {
            let item = top.pop().unwrap();
            (item.path(), item.file_name().to_string_lossy().into_owned(), item.file_type().is_ok_and(|t| t.is_dir()))
        }
        _ => {
            let stem = name.split_once(".tar").map_or_else(|| name.rsplit_once('.').map_or(&*name, |n| n.0), |n| n.0);
            (contents.clone(), stem.to_owned(), true)
        }
    };
    let target = free_name(to, &name, dir);
    rename_new(&ready, &target).map_err(io_error(&target))?;
    Ok(target)
}

/// A search can select identically named entries in different folders.
/// Store their paths relative to their nearest shared parent.
fn compress(from: &[PathBuf], to: &Path, p: &Progress) -> Result<PathBuf, String> {
    let first = from.first().and_then(|f| f.parent()).ok_or("There is nothing to compress.")?;
    let folder = first.ancestors().find(|root| from.iter().all(|f| f != root && f.starts_with(root)))
        .ok_or("The selected items have no shared folder.")?;
    let (dir, name) = to.parent().zip(to.file_name()).ok_or("Missing archive name.")?;
    // Keep the output and its staging directory outside any selected tree.
    let dir = if from.iter().any(|f| dir.starts_with(f)) { folder } else { dir };
    let target = free_name(dir, &name.to_string_lossy(), false);
    let staging = staging(dir)?;
    let zip = target.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"));
    let made = staging.path().join(if zip { "archive.zip" } else { "archive.tar.gz" });
    // A selected folder already includes its descendants. Prefix each
    // argument with "./" so a leading dash stays part of the name.
    let mut names: Vec<_> = from.iter().map(|f| Path::new(".").join(f.strip_prefix(folder).unwrap())).collect();
    names.sort_unstable();
    names.dedup_by(|path, previous| path.starts_with(&*previous));
    let program: &[&str] = if zip { &["zip", "-q", "-r", "-y", "-nw", "-MM"] } else { &["tar", "-czf"] };
    let argv: Vec<&std::ffi::OsStr> = program.iter().map(|s| (*s).as_ref())
        .chain([made.as_os_str()]).chain(names.iter().map(|n| n.as_os_str())).collect();
    tool(&argv, folder, p)?;
    p.check()?;
    rename_new(&made, &target).map_err(io_error(&target))?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::super::tests::dir;
    use super::*;

    fn progress() -> (UnixStream, Progress) {
        let (ours, worker) = UnixStream::pair().unwrap();
        worker.set_nonblocking(true).unwrap();
        (ours, Progress::new(worker))
    }

    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(folder).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    #[test]
    fn taken_names_get_a_number_before_the_extension() {
        let d = dir("free-name");
        for name in ["a.txt", "a (2).txt", "b.tar.gz", "c.d", ".rc", "e (9).txt"] {
            std::fs::write(d.join(name), "").unwrap();
        }
        let free = |name, dir| free_name(&d, name, dir).file_name().unwrap().to_str().unwrap().to_owned();
        assert_eq!(free("new", false), "new");
        assert_eq!(free("a.txt", false), "a (3).txt");
        assert_eq!(free("a (2).txt", false), "a (3).txt");
        assert_eq!(free("b.tar.gz", false), "b (2).tar.gz");
        assert_eq!(free("c.d", true), "c.d (2)");
        assert_eq!(free(".rc", false), ".rc (2)");
        assert_eq!(free("e (9).txt", false), "e (2).txt");
    }

    #[test]
    fn copies_and_moves_never_overwrite_and_reject_recursion() {
        let d = dir("copy-safety");
        let (_wake, p) = progress();
        let (src, dest) = (d.join("src"), d.join("dest"));
        std::fs::create_dir_all(src.join("child")).unwrap();
        std::fs::create_dir(&dest).unwrap();
        std::fs::write(src.join("file"), "source").unwrap();
        std::os::unix::fs::symlink("missing", dest.join("file")).unwrap();
        let from = || vec![src.join("file")];
        assert_eq!(clashes(&from(), &dest), 1, "a dangling link has the name");
        let skipped = run(Task::Move { from: from(), to: dest.clone(), clash: Clash::Skip }, &p);
        assert_eq!(skipped, Outcome::default());
        let both = run(Task::Copy { from: from(), to: dest.clone(), clash: Clash::Both }, &p);
        assert_eq!(both, Outcome { made: vec![dest.join("file (2)")], errors: vec![] });
        assert!(dest.join("file").is_symlink() && !dest.join("missing").exists());
        // In its own folder, a copy is a duplicate and a move is nothing.
        let same = run(Task::Copy { from: from(), to: src.clone(), clash: Clash::Replace }, &p);
        assert_eq!(same.made, [src.join("file (2)")]);
        assert_eq!(run(Task::Move { from: from(), to: src.clone(), clash: Clash::Replace }, &p), Outcome::default());
        std::os::unix::fs::symlink("src/child", d.join("alias")).unwrap();
        for to in [src.clone(), src.join("child"), d.join("alias")] {
            let looped = run(Task::Copy { from: vec![src.clone()], to, clash: Clash::Both }, &p);
            assert_eq!(looped.errors.len(), 1);
        }
        assert_eq!(names(&src.join("child")), Vec::<String>::new());
        assert_eq!(names(&src), ["child", "file", "file (2)"]);
    }

    #[test]
    fn copies_keep_times_count_bytes_and_clean_up_when_cancelled() {
        let d = dir("progress");
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::create_dir_all(d.join("to")).unwrap();
        std::fs::write(d.join("src/big"), vec![7u8; 2 * CHUNK as usize + 5]).unwrap();
        std::fs::write(d.join("src/small"), "x").unwrap();
        let old = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        std::fs::File::open(d.join("src/small")).unwrap().set_times(std::fs::FileTimes::new().set_modified(old)).unwrap();
        let (_wake, p) = progress();
        let copy = || Task::Copy { from: vec![d.join("src")], to: d.join("to"), clash: Clash::Both };
        assert_eq!(run(copy(), &p).made, [d.join("to/src")]);
        let c = &p.counts;
        assert!(c.measured.load(Ordering::Relaxed));
        assert_eq!((c.files.load(Ordering::Relaxed), c.total_files.load(Ordering::Relaxed)), (3, 3));
        assert_eq!(c.bytes.load(Ordering::Relaxed), 2 * CHUNK + 6);
        assert_eq!(c.total_bytes.load(Ordering::Relaxed), 2 * CHUNK + 6);
        assert_eq!(std::fs::read(d.join("to/src/big")).unwrap(), std::fs::read(d.join("src/big")).unwrap());
        assert_eq!(std::fs::metadata(d.join("to/src/small")).unwrap().modified().unwrap(), old);
        p.cancel.store(true, Ordering::Relaxed);
        assert_eq!(run(copy(), &p).errors, [CANCELLED]);
        assert_eq!(names(&d.join("to")), ["src"]);
    }

    #[test]
    fn archives_round_trip_and_failures_leave_nothing() {
        let d = dir("archives");
        std::fs::create_dir_all(d.join("-odd/deep")).unwrap();
        std::fs::write(d.join("-odd/deep/f"), "x").unwrap();
        std::fs::write(d.join("other"), "y").unwrap();
        let (_wake, p) = progress();
        let pack = Task::Compress { from: vec![d.join("-odd"), d.join("other")], to: d.join("both.tar.gz") };
        assert_eq!(run(pack, &p), Outcome { made: vec![d.join("both.tar.gz")], errors: vec![] });
        let unpacked = run(Task::Extract { archive: d.join("both.tar.gz"), to: d.clone() }, &p);
        assert_eq!(unpacked, Outcome { made: vec![d.join("both")], errors: vec![] });
        assert_eq!(std::fs::read_to_string(d.join("both/-odd/deep/f")).unwrap(), "x");
        let one = run(Task::Compress { from: vec![d.join("-odd")], to: d.join("one.tar.gz") }, &p);
        let one = run(Task::Extract { archive: one.made[0].clone(), to: d.clone() }, &p);
        assert_eq!(one.made, [d.join("-odd (2)")], "a single item keeps its name");
        std::fs::write(d.join("broken.tar"), "not an archive").unwrap();
        let broken = run(Task::Extract { archive: d.join("broken.tar"), to: d.clone() }, &p);
        assert_eq!((broken.made.len(), broken.errors.len()), (0, 1), "{broken:?}");
        assert!(names(&d).iter().all(|n| !n.starts_with(".rmde-")), "{:?}", names(&d));
    }
}
