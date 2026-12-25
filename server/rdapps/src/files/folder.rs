// SPDX-License-Identifier: Apache-2.0
//! What a folder holds: its entries with their kinds, read on a thread of
//! their own so a slow disk never stalls the desktop, and their order.
use super::io_error;
use rdui::{natural, widgets::file_kind, Icon};
use std::cmp::Ordering;
use std::io::{Read, Write};
use std::os::unix::{fs::MetadataExt, net::UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub dir: bool,
    pub link: bool,
    /// A plain file, not reached through a link.
    pub regular: bool,
    pub size: u64,
    pub modified: Option<i64>,
    pub mode: u32,
    /// For the trash and searches: where it was, or where it is.
    pub place: String,
}

impl Entry {
    pub fn hidden(&self) -> bool {
        self.name.starts_with('.') || self.name.ends_with('~')
    }

    pub fn read(name: String, path: PathBuf) -> std::io::Result<Self> {
        let own = std::fs::symlink_metadata(&path)?;
        // Links show what they point at; broken ones show as files.
        let meta = if own.is_symlink() { std::fs::metadata(&path).unwrap_or_else(|_| own.clone()) } else { own.clone() };
        Ok(Self {
            name, path, dir: meta.is_dir(), link: own.is_symlink(), regular: own.is_file(),
            size: meta.len(), modified: Some(meta.mtime()), mode: meta.mode(), place: String::new(),
        })
    }

    /// The icon and the kind of thing it is, by its name.
    pub fn kind(&self) -> (Icon, &'static str) {
        if self.dir { (Icon::Folder, "Folder") } else { file_kind(&self.name, self.mode & 0o111 != 0 && self.regular) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Name,
    Size,
    Modified,
    Kind,
}

/// Folders first, then by `key`, with names to settle ties.
pub fn sort(entries: &mut [Entry], key: Key, descending: bool) {
    entries.sort_by(|a, b| {
        let order = match key {
            Key::Name => Ordering::Equal,
            Key::Size if a.dir => Ordering::Equal,
            Key::Size => a.size.cmp(&b.size),
            Key::Modified => a.modified.cmp(&b.modified),
            Key::Kind => a.kind().1.cmp(b.kind().1),
        };
        let order = order.then_with(|| natural(&a.name, &b.name));
        b.dir.cmp(&a.dir).then(if descending { order.reverse() } else { order })
    });
}

#[derive(Debug, Default, PartialEq)]
pub struct Listing {
    pub entries: Vec<Entry>,
    /// Names that aren't UTF-8 are left out.
    pub skipped: bool,
    /// Bytes free on the folder's disk.
    pub free: Option<u64>,
}

/// Every entry of a folder, unsorted.
pub fn read(dir: &Path) -> Result<Listing, String> {
    let mut listing = Listing { free: free_space(dir), ..Listing::default() };
    for entry in std::fs::read_dir(dir).map_err(io_error(dir))? {
        let entry = entry.map_err(io_error(dir))?;
        let Ok(name) = entry.file_name().into_string() else {
            listing.skipped = true;
            continue;
        };
        // One that vanished since is no longer there to show.
        listing.entries.extend(Entry::read(name, entry.path()));
    }
    Ok(listing)
}

/// Work on a thread that ends with one answer. Its socket wakes the host.
pub struct Pending<T> {
    answer: Receiver<T>,
    pub wake: UnixStream,
}

impl<T: Send + 'static> Pending<T> {
    pub fn start(work: impl FnOnce() -> T + Send + 'static) -> std::io::Result<Self> {
        let (wake, done) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        let (send, answer) = channel();
        std::thread::Builder::new().name("rdapps-read".into()).spawn(move || {
            if send.send(work()).is_ok() {
                let _ = (&done).write(&[1]);
            }
        })?;
        Ok(Self { answer, wake })
    }

    /// The answer, if it comes within `patience`; or an error if it never will.
    pub fn take(&self, patience: Duration) -> Option<Result<T, String>> {
        match self.answer.recv_timeout(patience) {
            Ok(answer) => Some(Ok(answer)),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(Err("The folder couldn't be read.".into())),
        }
    }
}

/// Everything below `root` whose name contains `query`, without following
/// links, up to `limit` of them.
pub fn search(root: &Path, query: &str, hidden: bool, limit: usize, cancel: &std::sync::atomic::AtomicBool) -> Listing {
    let query = query.to_lowercase();
    let mut listing = Listing::default();
    let mut folders = std::collections::VecDeque::from([root.to_path_buf()]);
    while let Some(folder) = folders.pop_front() {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) || listing.entries.len() >= limit {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                listing.skipped = true;
                continue;
            };
            if name.starts_with('.') && !hidden {
                continue;
            }
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                folders.push_back(entry.path());
            }
            if name.to_lowercase().contains(&query) {
                if let Ok(mut found) = Entry::read(name, entry.path()) {
                    found.place = folder.strip_prefix(root).unwrap_or(&folder).to_string_lossy().into_owned();
                    listing.entries.push(found);
                }
            }
        }
    }
    listing.entries.truncate(limit);
    listing
}

/// True for UTF-8 text without NUL bytes, judged from the first 8 KB.
pub fn is_text(path: &Path) -> bool {
    let mut head = [0; 8192];
    let Ok(n) = crate::open_regular(path).and_then(|mut f| f.read(&mut head)) else {
        return false;
    };
    let head = &head[..n];
    !head.contains(&0) && std::str::from_utf8(head).map_or_else(|e| e.error_len().is_none(), |_| true)
}

fn free_space(dir: &Path) -> Option<u64> {
    let path = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: a NUL-terminated path and a valid out pointer.
    (unsafe { libc::statvfs(path.as_ptr(), &mut s) } == 0).then(|| s.f_bavail as u64 * s.f_frsize as u64)
}

/// A user's or a group's name for its number, from /etc.
pub fn owner(file: &str, id: u32) -> String {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let found = text.lines().find_map(|line| {
        let mut fields = line.split(':');
        let name = fields.next()?;
        (fields.nth(1)?.parse() == Ok(id)).then(|| name.to_owned())
    });
    found.unwrap_or_else(|| id.to_string())
}

/// "rwxr-x---", as `ls` shows a mode.
pub fn permissions(mode: u32) -> String {
    (0..9).rev().map(|bit| if mode >> bit & 1 == 1 { ['x', 'w', 'r'][bit as usize % 3] } else { '-' }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(name: &str, mode: u32) -> Entry {
        Entry { name: name.into(), path: name.into(), dir: false, link: false, regular: true, size: name.len() as u64,
            modified: Some(0), mode, place: String::new() }
    }

    #[test]
    fn folders_stay_first_however_files_sort() {
        let mut entries = vec![named("bb", 0), Entry { dir: true, ..named("z", 0) }, named("a", 0)];
        sort(&mut entries, Key::Size, true);
        assert_eq!(entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["z", "bb", "a"]);
    }

    #[test]
    fn kinds_come_from_names_and_modes() {
        for (name, mode, icon) in [("a.RS", 0, Icon::CodeFile), ("run", 0o755, Icon::ProgramFile), ("run", 0o644, Icon::File)] {
            assert_eq!(named(name, mode).kind().0, icon, "{name}");
        }
        assert_eq!(permissions(0o640), "rw-r-----");
        assert_eq!(permissions(0o755), "rwxr-xr-x");
        assert_eq!(owner("/etc/passwd", 0), "root");
        assert_eq!(owner("/etc/passwd", 4_000_000_000), "4000000000");
    }
}
