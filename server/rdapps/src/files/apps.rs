// SPDX-License-Identifier: Apache-2.0
//! Which installed apps open a file. The host lists the apps; the shared
//! MIME database gives a name's type.
use rdui::Icon;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// An app that takes files, by the ID of its desktop entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileApp {
    pub id: String,
    pub name: String,
    pub icon: Icon,
    pub types: Vec<String>,
}

thread_local! {
    static APPS: RefCell<Vec<FileApp>> = const { RefCell::new(Vec::new()) };
    static TYPES: RefCell<Option<HashMap<String, (u32, String)>>> = const { RefCell::new(None) };
}

/// The host found these apps installed.
pub fn set_apps(apps: Vec<FileApp>) {
    APPS.set(apps);
}

pub(super) fn all() -> Vec<FileApp> {
    APPS.with_borrow(Clone::clone)
}

/// The apps that say they open files of this name's type.
pub(super) fn for_file(name: &str) -> Vec<FileApp> {
    let kind = TYPES.with_borrow_mut(|types| {
        let types = types.get_or_insert_with(|| data_folders().iter().rev().fold(HashMap::new(), |mut found, folder| {
            found.extend(globs(&std::fs::read_to_string(folder.join("mime/globs2")).unwrap_or_default()));
            found
        }));
        find(types, name)
    });
    let Some(kind) = kind else { return Vec::new() };
    let fits = |t: &String| *t == kind || t == "text/plain" && kind.starts_with("text/");
    all().into_iter().filter(|app| app.types.iter().any(fits)).collect()
}

fn data_folders() -> Vec<PathBuf> {
    let home = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from)
        .or_else(|| Some(Path::new(&std::env::var_os("HOME")?).join(".local/share")));
    let shared = std::env::var_os("XDG_DATA_DIRS").filter(|d| !d.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    home.into_iter().chain(std::env::split_paths(&shared)).collect()
}

/// The types of names that end in ".x", from lines "weight:type:*.x".
fn globs(text: &str) -> HashMap<String, (u32, String)> {
    let mut types: HashMap<String, (u32, String)> = HashMap::new();
    for line in text.lines() {
        let mut fields = line.split(':');
        let (Some(weight), Some(kind), Some(glob)) = (fields.next().and_then(|w| w.parse().ok()), fields.next(), fields.next()) else { continue };
        let Some(end) = glob.strip_prefix("*.").filter(|e| !e.contains(['*', '?', '['])) else { continue };
        let known = types.entry(end.to_lowercase()).or_insert((0, String::new()));
        if weight > known.0 {
            *known = (weight, kind.into());
        }
    }
    types
}

/// The longest known ending decides: "tar.gz" before "gz".
fn find(types: &HashMap<String, (u32, String)>, name: &str) -> Option<String> {
    let name = name.to_lowercase();
    name.match_indices('.').find_map(|(i, _)| types.get(&name[i + 1..])).map(|(_, kind)| kind.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_come_from_the_longest_ending_and_the_heaviest_glob() {
        let types = globs("# comment\n50:image/png:*.png\n40:text/x-other:*.png\n50:application/x-compressed-tar:*.tar.gz\n50:application/gzip:*.gz\n50:text/x-csrc:*.c:cs\n50:text/x-make:[Mm]akefile\n");
        assert_eq!(find(&types, "A.PNG").as_deref(), Some("image/png"));
        assert_eq!(find(&types, "my.src.tar.gz").as_deref(), Some("application/x-compressed-tar"));
        assert_eq!(find(&types, "log.gz").as_deref(), Some("application/gzip"));
        assert_eq!(find(&types, "none"), None);
        TYPES.set(Some(types));
        let app = |id: &str, types: &[&str]| FileApp { id: id.into(), name: id.into(), icon: Icon::App, types: types.iter().map(|t| t.to_string()).collect() };
        set_apps(vec![app("viewer", &["image/png", "image/jpeg"]), app("editor", &["text/plain"])]);
        let ids = |name| for_file(name).into_iter().map(|a| a.id).collect::<Vec<_>>();
        assert_eq!(ids("x.png"), ["viewer"]);
        assert_eq!(ids("x.c"), ["editor"], "source code is text");
        assert!(ids("x.gz").is_empty());
    }
}
