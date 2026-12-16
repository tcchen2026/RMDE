// SPDX-License-Identifier: Apache-2.0
//! Native windows choose local paths. Only the user's approval releases
//! the clipboard snapshot to the SSH worker.
use rdcore::{FileOffer, Session, MAX_FILES};
use std::path::PathBuf;

pub const NO_FILES: &str =
    "Copy files in your local file manager, then choose Paste in RMDE Files.";
pub const LOCAL_ONLY: &str = "Choose files on this computer. Remote URLs are not supported.";

pub fn upload_prompt(
    host: &str,
    folder: &str,
    paths: &[PathBuf],
) -> Result<(String, String), String> {
    if paths.is_empty() {
        return Err(NO_FILES.into());
    }
    if paths.len() > MAX_FILES {
        return Err(format!("Select up to {MAX_FILES} files at a time."));
    }
    let mut list = format!("Destination folder\n{folder}\n\nFiles on this computer");
    for path in paths {
        if !rdcore::valid_local_file(path) {
            return Err("Choose local files with valid names.".into());
        }
        list.push('\n');
        list.push_str(path.to_str().ok_or(LOCAL_ONLY)?);
    }
    let count = if paths.len() == 1 {
        "1 file".into()
    } else {
        format!("{} files", paths.len())
    };
    Ok((format!("Send {count} to {host}?"), list))
}

pub const KEEP_BOTH: &str = "Files with the same name will be kept as separate copies.";

pub fn percent(session: &Session) -> Option<u8> {
    session
        .file_progress()
        .map(|(done, total)| (u128::from(done) * 100 / u128::from(total.max(1))).min(100) as u8)
}

pub fn accept(session: &Session, offer: &FileOffer, paths: Vec<PathBuf>) -> Result<(), String> {
    session
        .transfer_files(offer, paths)
        .inspect_err(|_| session.decline_file(offer))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_lists_every_path_in_the_original_order() {
        let root = std::env::temp_dir();
        let mut paths: Vec<_> = (0..MAX_FILES)
            .map(|i| root.join(format!("folder {i}/notes.txt")))
            .collect();
        let (title, list) = upload_prompt("alice@host", "/remote/folder", &paths).unwrap();
        assert!(title.contains("alice@host") && list.contains("/remote/folder"));
        let lines = list.split_once("Files on this computer\n").unwrap().1;
        assert!(lines.lines().eq(paths.iter().map(|p| p.to_str().unwrap())));
        paths.push(root.join("extra"));
        assert!(upload_prompt("host", "/", &paths).is_err());
        assert!(upload_prompt("host", "/", &[]).is_err());
        assert!(upload_prompt("host", "/", &[root.join("bad\nname")]).is_err());
    }
}
