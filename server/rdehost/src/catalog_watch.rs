// SPDX-License-Identifier: Apache-2.0
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{CString, OsStr, OsString},
    fs,
    io::{self, Read},
    os::{
        fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd},
        unix::ffi::OsStrExt,
    },
    path::PathBuf,
    time::{Duration, Instant},
};

struct Watch {
    id: i32,
    children: Option<BTreeSet<OsString>>,
}

pub struct CatalogWatch {
    fd: fs::File,
    roots: Vec<PathBuf>,
    watched: BTreeMap<PathBuf, Watch>,
    pending: Option<Instant>,
}

impl CatalogWatch {
    pub fn new(roots: Vec<PathBuf>) -> io::Result<Self> {
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut watch = Self {
            fd: unsafe { fs::File::from_raw_fd(fd) },
            roots,
            watched: BTreeMap::new(),
            pending: None,
        };
        watch.refresh()?;
        Ok(watch)
    }
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
    pub fn deadline(&self) -> Option<Instant> {
        self.pending
    }

    pub fn rescan(&mut self, now: Instant) -> io::Result<bool> {
        if !self.pending.is_some_and(|at| now >= at) {
            return Ok(false);
        }
        self.refresh()?;
        self.pending = None;
        Ok(true)
    }

    fn refresh(&mut self) -> io::Result<()> {
        let mut wanted: BTreeMap<PathBuf, Option<BTreeSet<OsString>>> = BTreeMap::new();
        for root in &self.roots {
            let applications = root.join("applications");
            let mut parent = applications.clone();
            while !parent.is_dir() {
                if !parent.pop() {
                    break;
                }
            }
            if parent.is_dir() && parent != applications {
                let next = applications.strip_prefix(&parent).unwrap()
                    .components().next().unwrap().as_os_str().to_owned();
                if let Some(children) = wanted.entry(parent).or_insert_with(|| Some(BTreeSet::new())) {
                    children.insert(next);
                }
            }
            let mut pending = vec![applications];
            while let Some(directory) = pending.pop() {
                if !directory.is_dir() {
                    continue;
                }
                wanted.insert(directory.clone(), None);
                if let Ok(entries) = fs::read_dir(directory) {
                    pending.extend(
                        entries
                            .flatten()
                            .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
                            .map(|entry| entry.path()),
                    );
                }
            }
        }
        self.watched.retain(|path, watch| {
            if let Some(children) = wanted.get(path) {
                watch.children = children.clone();
                true
            } else {
                unsafe {
                    libc::inotify_rm_watch(self.fd.as_raw_fd(), watch.id);
                }
                false
            }
        });
        let mask = libc::IN_CLOSE_WRITE
            | libc::IN_CREATE
            | libc::IN_DELETE
            | libc::IN_MOVED_FROM
            | libc::IN_MOVED_TO
            | libc::IN_DELETE_SELF
            | libc::IN_MOVE_SELF
            | libc::IN_ATTRIB;
        for (directory, children) in wanted {
            if self.watched.contains_key(&directory) {
                continue;
            }
            let name = CString::new(directory.as_os_str().as_bytes())?;
            let id = unsafe { libc::inotify_add_watch(self.fd.as_raw_fd(), name.as_ptr(), mask) };
            if id < 0 {
                return Err(io::Error::last_os_error());
            }
            self.watched.insert(directory, Watch { id, children });
        }
        Ok(())
    }

    pub fn changed(&mut self, now: Instant) -> io::Result<()> {
        let mut changed = false;
        let mut bytes = [0; 8192];
        for _ in 0..8 {
            let n = match self.fd.read(&mut bytes) {
                Ok(n) => n,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(error),
            };
            let mut offset = 0;
            while offset + 16 <= n {
                let id = i32::from_ne_bytes(bytes[offset..offset + 4].try_into().unwrap());
                let mask = u32::from_ne_bytes(bytes[offset + 4..offset + 8].try_into().unwrap());
                let len = u32::from_ne_bytes(bytes[offset + 12..offset + 16].try_into().unwrap())
                    as usize;
                if offset + 16 + len > n {
                    return Err(io::Error::other("truncated catalog watch event"));
                }
                if mask & libc::IN_IGNORED != 0 {
                    let count = self.watched.len();
                    self.watched.retain(|_, watch| watch.id != id);
                    changed |= self.watched.len() != count;
                } else if mask & libc::IN_Q_OVERFLOW != 0 {
                    changed = true;
                } else if let Some(watch) = self.watched.values().find(|watch| watch.id == id) {
                    let name = &bytes[offset + 16..offset + 16 + len];
                    let name = OsStr::from_bytes(name.split(|b| *b == 0).next().unwrap());
                    if mask & (libc::IN_MOVE_SELF | libc::IN_DELETE_SELF) != 0 {
                        // A moved watch still follows its old inode; resolve the path again.
                        unsafe { libc::inotify_rm_watch(self.fd.as_raw_fd(), id); }
                        self.watched.retain(|_, watch| watch.id != id);
                        changed = true;
                    } else {
                        changed |= watch.children.as_ref().is_none_or(|children| {
                            mask & (libc::IN_CREATE | libc::IN_MOVED_TO) != 0
                                && children.contains(name)
                        });
                    }
                }
                offset += 16 + len;
            }
        }
        if changed {
            self.pending = Some(now + Duration::from_secs(1));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parent_watch_follows_only_the_next_missing_component() {
        let root = PathBuf::from(std::env::var_os("TMPDIR").expect("TMPDIR"))
            .join(format!("catalog-parent-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let result = (|| -> io::Result<()> {
            let mut watch = CatalogWatch::new(vec![root.join("local/share"), root.join("other")])?;
            let now = Instant::now();
            fs::create_dir(root.join("unrelated"))?;
            watch.changed(now)?;
            assert_eq!(watch.deadline(), None);
            for path in ["local", "local/share", "local/share/applications", "other", "other/applications"] {
                fs::create_dir(root.join(path))?;
                watch.changed(now)?;
                assert!(watch.rescan(now + Duration::from_secs(1))?, "{path}");
                watch.changed(now)?;
                assert_eq!(watch.deadline(), None);
            }
            fs::write(root.join("unrelated/file"), "ignored")?;
            watch.changed(now)?;
            assert_eq!(watch.deadline(), None);
            fs::write(root.join("other/applications/new.desktop"), "entry")?;
            watch.changed(now)?;
            assert!(watch.rescan(now + Duration::from_secs(1))?);
            Ok(())
        })();
        let _ = fs::remove_dir_all(root);
        result.unwrap();
    }

    #[test]
    fn discovers_new_application_directories_and_replacements() {
        let root = PathBuf::from(std::env::var_os("TMPDIR").expect("TMPDIR"))
            .join(format!("catalog-watch-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let result = (|| -> io::Result<()> {
            let mut watch = CatalogWatch::new(vec![root.clone()])?;
            let now = Instant::now();
            watch.changed(now)?;
            assert_eq!(watch.deadline(), None);
            // A watch on a data root must ignore unrelated writes in that root.
            fs::write(root.join("unrelated"), "one")?;
            watch.changed(now)?;
            assert_eq!(watch.deadline(), None);
            let apps = root.join("applications");
            fs::create_dir(&apps)?;
            watch.changed(now)?;
            assert!(!watch.rescan(now + Duration::from_millis(999))?);
            assert!(watch.rescan(now + Duration::from_secs(1))?);
            fs::write(apps.join("sample.desktop"), "one")?;
            watch.changed(now)?;
            assert_eq!(watch.deadline(), Some(now + Duration::from_secs(1)));
            fs::write(apps.join("new"), "two")?;
            fs::rename(apps.join("new"), apps.join("sample.desktop"))?;
            watch.changed(now + Duration::from_millis(500))?;
            assert!(!watch.rescan(now + Duration::from_secs(1))?);
            assert!(watch.rescan(now + Duration::from_millis(1500))?);
            fs::remove_file(apps.join("sample.desktop"))?;
            fs::remove_dir(&apps)?;
            watch.changed(now)?;
            assert!(watch.rescan(now + Duration::from_secs(1))?);
            // IN_IGNORED from retiring a watch must not trigger an idle loop.
            watch.changed(now)?;
            assert_eq!(watch.deadline(), None);
            fs::create_dir(&apps)?;
            watch.changed(now)?;
            assert!(watch.rescan(now + Duration::from_secs(1))?);
            Ok(())
        })();
        let _ = fs::remove_dir_all(root);
        result.unwrap();
    }
}
