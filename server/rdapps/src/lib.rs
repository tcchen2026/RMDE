// SPDX-License-Identifier: Apache-2.0
//! RemoteDE's built-in apps (docs/NATIVE.md). Each is an `rdui::App`; the
//! host owns their windows and feeds them events.
pub mod files;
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
