// SPDX-License-Identifier: Apache-2.0
//! What the user chose, kept for every window of an app in
//! `~/.config/rdehost/<app>.conf`: one `key=value` a line.
use std::path::PathBuf;

fn path(app: &str) -> Option<PathBuf> {
    // Tests leave the developer's own settings alone.
    if cfg!(test) {
        return None;
    }
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute())
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))?;
    Some(config.join("rdehost").join(format!("{app}.conf")))
}

/// The saved text; empty when there is none.
pub fn load(app: &str) -> String {
    path(app).and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default()
}

/// Replaces the saved text. A setting that can't be saved holds until the
/// window closes.
pub fn save(app: &str, text: &str) {
    let Some(path) = path(app) else { return };
    let _ = path.parent().map(std::fs::create_dir_all);
    let temporary = path.with_extension("conf.new");
    if std::fs::write(&temporary, text).is_ok() {
        let _ = std::fs::rename(temporary, path);
    }
}

pub fn pairs(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.lines().filter_map(|l| l.split_once('='))
}

pub fn yes(on: bool) -> &'static str {
    if on { "yes" } else { "no" }
}

/// Lines `key=path` for the paths a line can hold.
pub fn paths(key: &str, paths: &[PathBuf]) -> String {
    paths.iter().filter_map(|p| p.to_str()).filter(|p| !p.contains('\n')).map(|p| format!("{key}={p}\n")).collect()
}
