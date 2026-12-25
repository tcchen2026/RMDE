// SPDX-License-Identifier: Apache-2.0
//! RemoteDE's built-in apps (docs/NATIVE.md). Each is an `rdui::App`; the
//! host owns their windows and feeds them events.
pub mod files;
mod settings;
pub mod notepad;
pub mod shell;
pub mod terminal;

/// Text previews and document loads must never wait for a pipe writer.
fn open_regular(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new().read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY).open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("Expected a regular file"));
    }
    Ok(file)
}

/// Local time as "YYYY-MM-DD HH:MM".
fn local_time(seconds: i64) -> String {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = seconds as _;
    // SAFETY: both pointers are valid for the call; localtime_r is reentrant.
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return String::new();
    }
    format!("{:04}-{:02}-{:02} {:02}:{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min)
}
