// SPDX-License-Identifier: Apache-2.0
//! The viewer approves local paths and drives SFTP. The desktop connection
//! sees the request number when the operation ends, never the local paths.
use super::{Session, Shared, State};
use crate::{sftp::Sftp, transport::Spawned, FileOffer, FileRequest, Target};
use rdproto::{files, wire};
use serde_json::json;
use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Default)]
struct Progress {
    cancel: AtomicBool,
    bytes: AtomicU64,
    total: AtomicU64,
}

impl Progress {
    fn check(&self) -> io::Result<()> {
        if self.cancel.load(Ordering::Acquire) {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        Ok(())
    }

    fn update(&self, bytes: u64, total: u64) -> io::Result<()> {
        self.check()?;
        self.total.store(total, Ordering::Relaxed);
        self.bytes.store(bytes, Ordering::Relaxed);
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Transfers {
    pub(super) target: Option<Target>,
    current: Option<FileOffer>,
    prompt: Option<u32>,
    progress: Option<Arc<Progress>>,
    pub(super) worker: Option<JoinHandle<()>>,
    error: Option<String>,
}

impl Transfers {
    pub(super) fn cancel(&mut self) {
        self.current = None;
        if let Some(p) = self.progress.take() {
            p.cancel.store(true, Ordering::Release);
        }
    }

    pub(super) fn cancel_if(&mut self, id: u32) {
        if self.current.as_ref().is_some_and(|offer| offer.id == id) {
            self.cancel();
        }
    }

    pub(super) fn offer(&mut self, offer: FileOffer) -> wire::Result<()> {
        // A withdrawal invalidates approval but cannot dismiss every native
        // picker. Never let a peer stack a second dialog on top of it.
        if self.current.is_some() || self.prompt.is_some() {
            return Err("overlapping file requests".into());
        }
        self.current = Some(offer);
        Ok(())
    }
}

impl Session {
    pub fn file_progress(&self) -> Option<(u64, u64)> {
        let state = self.shared.connection.lock().unwrap();
        let p = state.files.progress.as_ref()?;
        Some((
            p.bytes.load(Ordering::Relaxed),
            p.total.load(Ordering::Relaxed),
        ))
    }

    pub fn take_file_offer(&self) -> Option<FileOffer> {
        let mut state = self.shared.connection.lock().unwrap();
        if state.files.prompt.is_some()
            || state.files.progress.is_some()
            || state.state != State::Attached
        {
            return None;
        }
        let offer = state.files.current.clone()?;
        state.files.prompt = Some(offer.id);
        Some(offer)
    }

    pub fn take_file_error(&self) -> Option<String> {
        self.shared.connection.lock().unwrap().files.error.take()
    }

    pub fn decline_file(&self, offer: &FileOffer) {
        let _ = self.input(|s| {
            if s.files.prompt != Some(offer.id) {
                return Ok(());
            }
            s.files.prompt = None;
            if s.files.current.as_ref() != Some(offer) {
                return Ok(());
            }
            s.files.cancel();
            s.command(json!({"op":"file_done","id":offer.id}), false)
        });
    }

    /// The paths are the approved clipboard snapshot, or one Save As result.
    pub fn transfer_files(&self, offer: &FileOffer, paths: Vec<PathBuf>) -> wire::Result<()> {
        let mut state = self.shared.connection.lock().unwrap();
        state.attached()?;
        let max_bps = state.model.max_bps;
        let t = &mut state.files;
        if t.prompt != Some(offer.id) || t.current.as_ref() != Some(offer) || t.progress.is_some() {
            return Err("This file request is no longer active.".into());
        }
        let mut target = t.target.clone().ok_or("File transfers are disabled.")?;
        target.max_bps = target.max_bps.min(max_bps);
        if paths.is_empty()
            || paths.len() > crate::MAX_FILES
            || paths.iter().any(|p| !valid_local_file(p))
            || matches!(offer.request, FileRequest::Download { .. }) && paths.len() != 1
        {
            return Err("Invalid local file selection.".into());
        }
        let (shared, offer) = (self.shared.clone(), offer.clone());
        let progress = Arc::new(Progress::default());
        let p = progress.clone();
        let worker = thread::Builder::new()
            .name("rmde-files".into())
            .spawn(move || {
                let result = run(&target, &offer.request, paths, &p, &shared);
                finish(&shared, &offer, result);
            })
            .map_err(|e| e.to_string())?;
        t.prompt = None;
        t.progress = Some(progress);
        t.worker = Some(worker);
        Ok(())
    }
}

fn finish(shared: &Shared, offer: &FileOffer, result: io::Result<()>) {
    let mut s = shared.connection.lock().unwrap();
    if s.files.current.as_ref() != Some(offer) {
        return;
    }
    s.files.cancel();
    if let Err(error) = result {
        s.files.error = Some(format!("File transfer failed. {error}"));
    }
    let queued = s.command(json!({"op":"file_done","id":offer.id}), false);
    drop(s);
    if let Err(reason) = queued {
        return shared.abort(reason);
    }
    shared.changed.notify_all();
    shared.notifications.notify();
}

/// Clipboard paths and Save As results must name ordinary local files.
/// Check the spelling before even looking up metadata on the filesystem.
pub fn valid_local_file(path: &Path) -> bool {
    if !path.is_absolute() || path.file_name().is_none() {
        return false;
    }
    path.components().all(|part| match part {
        Component::RootDir => true,
        Component::Normal(s) => s.to_str().is_some_and(|name| {
            #[cfg(windows)]
            if !windows_name(name) {
                return false;
            }
            files::valid_name(name)
        }),
        #[cfg(windows)]
        Component::Prefix(p) => matches!(p.kind(), std::path::Prefix::Disk(_)),
        _ => false,
    })
}

#[cfg(any(windows, test))]
fn windows_name(name: &str) -> bool {
    if name.ends_with([' ', '.']) || name.contains(['<', '>', '"', '|', '?', '*']) {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap()
        .trim_end()
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "AUX" | "PRN" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return false;
    }
    !stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

fn open_local(path: &Path) -> io::Result<(String, u64, File)> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|name| files::valid_name(name))
        .ok_or_else(|| io::Error::other("Invalid file name."))?;
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(io::Error::other(
            "Select regular files only. Folders and links cannot be transferred.",
        ));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other("Cannot send a reparse point."));
        }
    }
    if !meta.is_file() {
        return Err(io::Error::other("Select a regular file."));
    }
    Ok((name.to_owned(), meta.len(), file))
}

#[cfg(windows)]
fn mark_download(path: &Path) -> io::Result<tempfile::TempPath> {
    use std::io::Write;

    let mut name = path.as_os_str().to_owned();
    name.push(":Zone.Identifier");
    let mut stream = File::create_new(&name)?;
    // NTFS moves the stream with the file. Clean up its old name on
    // filesystems that represent streams as separate files.
    let cleanup = tempfile::TempPath::try_from_path(name)?;
    stream.write_all(b"[ZoneTransfer]\r\nZoneId=3\r\n")?;
    Ok(cleanup)
}

fn run(
    target: &Target,
    request: &FileRequest,
    paths: Vec<PathBuf>,
    p: &Progress,
    shared: &Shared,
) -> io::Result<()> {
    p.check()?;
    // Validate the whole selection before copying any of it.
    let mut sources = Vec::new();
    let mut total = 0u64;
    match request {
        FileRequest::Upload { .. } => {
            for path in &paths {
                p.check()?;
                let (name, size, file) = open_local(path)?;
                total = total
                    .checked_add(size)
                    .ok_or_else(|| io::Error::other("Selection too large."))?;
                sources.push((name, size, file));
            }
        }
        FileRequest::Download { .. } => {
            if paths[0].symlink_metadata().is_ok() {
                return Err(io::Error::other(
                    "That file already exists. Choose a new name.",
                ));
            }
        }
    }
    p.check()?;
    let Spawned {
        mut child,
        stdin,
        stdout,
        mut stderr,
        stop_reads,
        stop_writer,
    } = target.sftp()?;
    thread::spawn(move || {
        let _ = io::copy(&mut stderr, &mut io::sink());
    });
    // Keep part of the selected connection budget free for interactive traffic.
    let rate = target.profile.max_bps(target.max_bps, 10_000_000) / 2;
    thread::scope(|scope| {
        let worker = scope.spawn(move || {
            let mut sftp = Sftp::connect(stdout, stdin, rate)?;
            match request {
                FileRequest::Upload { folder } => {
                    let mut sent = 0;
                    for (name, size, mut file) in sources {
                        p.check()?;
                        sftp.upload(folder, &name, &mut file, size, |n| {
                            p.update(sent + n, total)
                        })?;
                        sent += size;
                    }
                }
                FileRequest::Download { path } => {
                    let local = &paths[0];
                    let parent = local
                        .parent()
                        .ok_or_else(|| io::Error::other("Choose a local destination."))?;
                    let mut temp = tempfile::Builder::new()
                        .prefix(".rmde-")
                        .tempfile_in(parent)?;
                    sftp.download(path, temp.as_file_mut(), |n, size| p.update(n, size))?;
                    temp.as_file().sync_all()?;
                    #[cfg(windows)]
                    let _zone = mark_download(temp.path())?;
                    p.check()?;
                    temp.persist_noclobber(local).map_err(|e| e.error)?;
                }
            }
            Ok(())
        });
        let mut deadline = Instant::now() + target.welcome_timeout();
        let mut last = 0;
        while !worker.is_finished() && Instant::now() < deadline {
            thread::park_timeout(Duration::from_millis(100));
            if p.cancel.load(Ordering::Acquire) {
                // Give SFTP a chance to unlink its unfinished temporary file.
                deadline = deadline.min(Instant::now() + Duration::from_secs(1));
            } else {
                let now = p.bytes.load(Ordering::Relaxed);
                if now != last {
                    last = now;
                    deadline = Instant::now() + Duration::from_secs(60);
                    shared.notifications.notify();
                }
            }
        }
        let _ = child.kill();
        stop_reads();
        stop_writer();
        let _ = child.wait();
        worker
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("Transfer worker stopped.")))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_active_request_and_matching_cancel() {
        let offer = FileOffer {
            id: 7,
            request: FileRequest::Upload { folder: "/".into() },
        };
        let mut t = Transfers::default();
        t.offer(offer.clone()).unwrap();
        let p = Arc::new(Progress::default());
        t.progress = Some(p.clone());
        assert!(t.offer(offer.clone()).is_err());
        t.cancel_if(6);
        assert_eq!(t.current, Some(offer));
        p.check().unwrap();
        t.cancel_if(7);
        assert!(t.current.is_none() && p.check().is_err());
    }

    #[test]
    fn local_names_cannot_be_devices_or_hidden_streams() {
        for name in [
            "aux.log", "nul", "CoM1", "lpt9.bin", "LPT²", "x.", "x ", "x|y", "con .txt", "conin$",
        ] {
            assert!(!windows_name(name));
        }
        for name in ["my data.txt", "LPT10", "client.iso", "dot.file", ".notes"] {
            assert!(windows_name(name));
        }
        let dir = std::env::temp_dir();
        assert!(valid_local_file(&dir.join("demo.txt")));
        for name in [
            "..",
            "../a.txt",
            "app.exe:info",
            "x\nreport",
            "x\u{202e}exe",
        ] {
            assert!(!valid_local_file(&dir.join(name)));
        }
        assert!(!valid_local_file(Path::new("relative")));
        #[cfg(windows)]
        for path in [r"\\server\share\file", r"\\.\NUL", r"\\?\C:\temp\file"] {
            assert!(!valid_local_file(Path::new(path)));
        }
    }

    #[test]
    #[cfg(unix)]
    fn uploads_open_only_regular_files() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("data.bin");
        fs::write(&path, [0, 1, 0]).unwrap();
        assert_eq!(open_local(&path).unwrap().1, 3);
        let link = root.path().join("link");
        symlink(&path, &link).unwrap();
        assert!(open_local(&link).is_err());
        assert!(open_local(root.path()).is_err());
        assert!(open_local(Path::new("/dev/null")).is_err());
    }
}
