// SPDX-License-Identifier: Apache-2.0
//! The BBR advice (job B1). A host whose TCP congestion control isn't BBR
//! gets a message after its session, unless the user hid it for that
//! computer; hidden computers are kept, for 30 days each, in
//! `rdeclient/bbr.json` under the platform's settings directory.
use serde_json::{json, Map, Value};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const HIDE_SECONDS: u64 = 30 * 24 * 3600;

pub fn path() -> Option<PathBuf> {
    crate::connections::path().map(|p| p.with_file_name("bbr.json"))
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Whether `host`, which uses `congestion`, should get the advice at `now`.
pub fn due(path: &Path, host: &str, congestion: &str, now: u64) -> bool {
    congestion != "bbr" && load(path).get(host).and_then(Value::as_u64).unwrap_or(0) <= now
}

/// Hides the advice for `host` for 30 days from `now`.
pub fn hide(path: &Path, host: &str, now: u64) -> io::Result<()> {
    let mut hidden = load(path);
    hidden.retain(|_, until| until.as_u64().is_some_and(|until| until > now));
    hidden.insert(host.to_owned(), json!(now + HIDE_SECONDS));
    crate::connections::write(path, &json!({"version": 1, "hidden": hidden}))
}

/// Each hidden computer and when its advice comes back; an unreadable
/// file hides nothing.
fn load(path: &Path) -> Map<String, Value> {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|mut value| match value["hidden"].take() {
            Value::Object(hidden) => Some(hidden),
            _ => None,
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_per_computer_for_thirty_days() {
        let directory = std::env::temp_dir().join(format!("rdeclient-bbr-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        let path = directory.join("rdeclient/bbr.json");
        let day = 24 * 3600;
        assert!(due(&path, "vps", "cubic", 1000));
        assert!(!due(&path, "vps", "bbr", 1000));
        hide(&path, "vps", 1000).unwrap();
        assert!(!due(&path, "vps", "cubic", 1000 + 29 * day));
        assert!(due(&path, "vps", "cubic", 1000 + 30 * day));
        assert!(due(&path, "other", "reno", 1000));
        // Expired entries go when the file is next written.
        hide(&path, "other", 1000 + 31 * day).unwrap();
        let hidden = load(&path);
        assert_eq!(hidden.keys().collect::<Vec<_>>(), ["other"]);
        fs::write(&path, "{\"hidden\":[1]}").unwrap();
        assert!(due(&path, "other", "cubic", 0));
        let _ = fs::remove_dir_all(&directory);
    }
}
