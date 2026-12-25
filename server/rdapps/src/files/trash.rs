// SPDX-License-Identifier: Apache-2.0
//! The freedesktop.org trash, shared with other desktops: `files/` holds
//! what was deleted and `info/` where each came from and when. Files on
//! another file system go to that file system's own trash, so nothing is
//! copied to be deleted.
use super::{folder::Entry, io_error, ops::rename_new};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// Tests never touch the developer's own trash.
#[cfg(test)]
pub fn home() -> PathBuf {
    super::tests::trash()
}

/// The user's own trash, where a file of their home goes.
#[cfg(not(test))]
pub fn home() -> PathBuf {
    let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from);
    std::env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()).map_or_else(|| home.join(".local/share"), PathBuf::from).join("Trash")
}

/// The top folder of the file system `path` is on.
fn top(path: &Path) -> std::io::Result<PathBuf> {
    let device = std::fs::metadata(path)?.dev();
    let mut top = path;
    while let Some(parent) = top.parent() {
        if std::fs::metadata(parent)?.dev() != device {
            break;
        }
        top = parent;
    }
    Ok(top.to_path_buf())
}

/// The trash for a file in `folder`, and the folder its paths start from.
fn trash_for(folder: &Path) -> Result<(PathBuf, Option<PathBuf>), String> {
    let own = home();
    make(&own)?;
    let device = |p: &Path| std::fs::metadata(p).map(|m| m.dev()).map_err(io_error(p));
    if device(&own)? == device(folder)? {
        return Ok((own, None));
    }
    let top = top(folder).map_err(io_error(folder))?;
    // SAFETY: getuid has no failure and touches no memory.
    let trash = top.join(format!(".Trash-{}", unsafe { libc::getuid() }));
    make(&trash)?;
    Ok((trash, Some(top)))
}

fn make(trash: &Path) -> Result<(), String> {
    for part in ["files", "info"] {
        let folder = trash.join(part);
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&folder).map_err(io_error(&folder))?;
    }
    Ok(())
}

fn escape(path: &Path) -> String {
    path.as_os_str().as_encoded_bytes().iter().map(|&b| {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) { char::from(b).to_string() } else { format!("%{b:02X}") }
    }).collect()
}

fn unescape(text: &str) -> Option<PathBuf> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.bytes();
    while let Some(b) = rest.next() {
        bytes.push(if b == b'%' {
            let hex = [rest.next()?, rest.next()?];
            u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?
        } else {
            b
        });
    }
    String::from_utf8(bytes).ok().map(PathBuf::from)
}

/// Moves `path` to the trash.
pub fn put(path: &Path) -> Result<(), String> {
    let (folder, name) = path.parent().zip(path.file_name()).ok_or("This can't be deleted.")?;
    let (trash, top) = trash_for(folder)?;
    if trash.starts_with(path) {
        return Err(format!("{} holds the trash.", path.display()));
    }
    let name = name.to_string_lossy();
    let origin = top.and_then(|t| path.strip_prefix(&t).ok().map(Path::to_path_buf)).unwrap_or_else(|| path.to_path_buf());
    let when = crate::local_time(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs() as i64);
    for n in 1.. {
        let unique = if n == 1 { name.to_string() } else { format!("{name}.{n}") };
        let info = trash.join("info").join(format!("{unique}.trashinfo"));
        // Creating the note claims the name.
        let mut note = match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&info) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            note => note.map_err(io_error(&info))?,
        };
        let text = format!("[Trash Info]\nPath={}\nDeletionDate={}:00\n", escape(&origin), when.replace(' ', "T"));
        let moved = note.write_all(text.as_bytes()).and_then(|()| rename_new(path, &trash.join("files").join(&unique)));
        match moved {
            Ok(()) => return Ok(()),
            Err(e) => {
                let _ = std::fs::remove_file(&info);
                // A leftover without a note has the name.
                if e.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(io_error(path)(e));
                }
            }
        }
    }
    unreachable!()
}

/// The trashes there are: the user's, and those of mounted file systems.
fn trashes() -> Vec<(PathBuf, Option<PathBuf>)> {
    let mut found = vec![(home(), None)];
    // SAFETY: as above.
    let name = format!(".Trash-{}", unsafe { libc::getuid() });
    for (_, folder) in if cfg!(test) { vec![] } else { mounts() } {
        found.push((folder.join(&name), Some(folder)));
    }
    found.retain(|(trash, _)| trash.join("info").is_dir());
    found
}

/// Mounted disks and shares, by name: what `/proc/mounts` lists under the
/// usual places.
pub fn mounts() -> Vec<(String, PathBuf)> {
    let text = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    let mut mounts: Vec<_> = text.lines().filter_map(|line| {
        let folder = PathBuf::from(line.split(' ').nth(1)?.replace("\\040", " "));
        let usual = ["/media", "/mnt", "/run/media", "/srv", "/data"].iter().any(|p| folder.starts_with(p));
        let name = folder.file_name()?.to_string_lossy().into_owned();
        usual.then_some((name, folder))
    }).collect();
    mounts.sort();
    mounts.dedup();
    mounts
}

/// The original place an entry of the trash came from.
fn origin(info: &Path, top: Option<&Path>) -> Option<(PathBuf, String)> {
    let text = std::fs::read_to_string(info).ok()?;
    let value = |key: &str| text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('='));
    let path = unescape(value("Path")?)?;
    let when = value("DeletionDate").unwrap_or("").replace('T', " ").chars().take(16).collect();
    Some((top.map_or(path.clone(), |t| t.join(&path)), when))
}

/// What the trash holds. An entry's `path` is where it is now, and its
/// `place` where it was.
pub fn list() -> Vec<(Entry, String)> {
    let mut items = Vec::new();
    for (trash, top) in trashes() {
        let Ok(entries) = std::fs::read_dir(trash.join("files")) else { continue };
        for entry in entries.flatten() {
            let Ok(stored) = entry.file_name().into_string() else { continue };
            let info = trash.join("info").join(format!("{stored}.trashinfo"));
            let Some((from, when)) = origin(&info, top.as_deref()) else { continue };
            let name = from.file_name().map_or(stored, |n| n.to_string_lossy().into_owned());
            let Ok(mut entry) = Entry::read(name, entry.path()) else { continue };
            entry.place = from.parent().map_or(String::new(), |p| p.to_string_lossy().into_owned());
            items.push((entry, when));
        }
    }
    items.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.name.cmp(&b.0.name)));
    items
}

/// The note beside a trashed file.
fn note(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_str()?;
    Some(path.parent()?.parent()?.join("info").join(format!("{name}.trashinfo")))
}

/// Puts an entry back where it was, or beside what took its place.
pub fn restore(entry: &Entry) -> Result<PathBuf, String> {
    let folder = PathBuf::from(&entry.place);
    std::fs::create_dir_all(&folder).map_err(io_error(&folder))?;
    let mut to = folder.join(&entry.name);
    if std::fs::symlink_metadata(&to).is_ok() {
        to = super::ops::free_name(&folder, &entry.name, entry.dir);
    }
    rename_new(&entry.path, &to).map_err(io_error(&to))?;
    if let Some(note) = note(&entry.path) {
        let _ = std::fs::remove_file(note);
    }
    Ok(to)
}

/// Deletes a trashed file for good, with its note.
pub fn erase(path: &Path) -> std::io::Result<()> {
    super::ops::remove_tree(path)?;
    match note(path) {
        Some(note) => std::fs::remove_file(note),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_escape_every_name() {
        let path = Path::new("/home/a b/中文%.txt");
        assert_eq!(escape(path), "/home/a%20b/%E4%B8%AD%E6%96%87%25.txt");
        assert_eq!(unescape(&escape(path)).as_deref(), Some(path));
        assert_eq!(unescape("bad%2"), None);
    }
}
