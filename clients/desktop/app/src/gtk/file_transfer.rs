// SPDX-License-Identifier: Apache-2.0
use crate::file_transfer::{self, LOCAL_ONLY, NO_FILES};
use gtk::{gdk, glib, prelude::*};
use gtk4 as gtk;
use rdcore::{FileOffer, FileRequest, Session};
use std::{path::PathBuf, sync::Arc, time::Duration};

const TYPES: [&str; 2] = ["text/uri-list", "x-special/gnome-copied-files"];

pub fn has_files(clipboard: &gdk::Clipboard) -> bool {
    let formats = clipboard.formats();
    TYPES.iter().any(|t| formats.contain_mime_type(t))
}

fn paths(text: &str, gnome: bool) -> Result<Vec<PathBuf>, String> {
    let mut lines = text.lines();
    if text.contains('\0') || gnome && !matches!(lines.next(), Some("copy" | "cut")) {
        return Err(NO_FILES.into());
    }
    let mut files = Vec::new();
    for uri in lines.filter(|line| !line.is_empty() && !line.starts_with('#')) {
        let (path, host) = glib::filename_from_uri(uri).map_err(|_| LOCAL_ONLY)?;
        if host.is_some_and(|h| !h.is_empty() && !h.eq_ignore_ascii_case("localhost")) {
            return Err(LOCAL_ONLY.into());
        }
        files.push(path);
        if files.len() > rdcore::MAX_FILES {
            break;
        }
    }
    Ok(files)
}

async fn clipboard_files(clipboard: &gdk::Clipboard) -> Result<Vec<PathBuf>, String> {
    if !has_files(clipboard) {
        return Err(NO_FILES.into());
    }
    let (input, mime) = clipboard
        .read_future(&TYPES, glib::Priority::DEFAULT)
        .await
        .map_err(|_| NO_FILES)?;
    let mut bytes = Vec::new();
    loop {
        let chunk = input
            .read_bytes_future(8192, glib::Priority::DEFAULT)
            .await
            .map_err(|e| e.to_string())?;
        if chunk.is_empty() {
            break;
        }
        if bytes.len() + chunk.len() > 256 * 1024 {
            return Err("The clipboard file list is too large.".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    paths(
        std::str::from_utf8(&bytes).map_err(|_| LOCAL_ONLY)?,
        mime == TYPES[1],
    )
}

fn notice(owner: &gtk::Window, message: &str) {
    super::dialog(
        Some(owner),
        Some("RMDE File Transfer"),
        message,
        None,
        &["_OK"],
        0,
        |_| {},
    );
}

async fn choose(
    owner: &gtk::Window,
    host: &str,
    session: &Arc<Session>,
    offer: FileOffer,
) -> Result<(), String> {
    match &offer.request {
        FileRequest::Upload { folder } => {
            let clipboard = owner.clipboard();
            let paths =
                glib::future_with_timeout(Duration::from_secs(5), clipboard_files(&clipboard))
                    .await
                    .map_err(|_| "Timed out reading the clipboard.")??;
            let (title, list) = file_transfer::upload_prompt(host, folder, &paths)?;
            let text = gtk::TextView::builder()
                .editable(false)
                .cursor_visible(false)
                .wrap_mode(gtk::WrapMode::WordChar)
                .top_margin(8)
                .bottom_margin(8)
                .left_margin(10)
                .right_margin(10)
                .pixels_below_lines(4)
                .build();
            text.buffer().set_text(&list);
            let scroll = gtk::ScrolledWindow::builder()
                .has_frame(true)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .height_request(196)
                .width_request(464)
                .child(&text)
                .build();
            let (session, window) = (session.clone(), owner.clone());
            super::dialog(
                Some(owner),
                Some(&title),
                file_transfer::KEEP_BOTH,
                Some(scroll.upcast_ref()),
                &["_Send", "_Cancel"],
                1,
                move |answer| {
                    if answer == Some(0) {
                        if let Err(e) = file_transfer::accept(&session, &offer, paths.clone()) {
                            notice(&window, &e);
                        }
                    } else {
                        session.decline_file(&offer);
                    }
                },
            );
        }
        FileRequest::Download { path } => {
            let dialog = gtk::FileChooserNative::new(
                Some(&format!("Save from {host} — {path}")),
                Some(owner),
                gtk::FileChooserAction::Save,
                Some("_Save"),
                Some("_Cancel"),
            );
            dialog.set_modal(true);
            dialog.set_current_name(path.rsplit('/').next().unwrap());
            if dialog.run_future().await == gtk::ResponseType::Accept {
                let path = dialog.file().and_then(|f| f.path()).ok_or(LOCAL_ONLY)?;
                file_transfer::accept(session, &offer, vec![path])?;
            } else {
                session.decline_file(&offer);
            }
        }
    }
    Ok(())
}

pub fn handle(owner: &gtk::Window, host: &str, session: &Arc<Session>) {
    if let Some(error) = session.take_file_error() {
        notice(owner, &error);
    }
    if let Some(offer) = session.take_file_offer() {
        let (window, host, session) = (owner.clone(), host.to_owned(), session.clone());
        glib::MainContext::default().spawn_local(async move {
            if let Err(e) = choose(&window, &host, &session, offer.clone()).await {
                session.decline_file(&offer);
                notice(&window, &e);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_accepts_only_native_local_file_urls() {
        assert_eq!(
            paths(
                "# Files\r\nfile:///home/test/a%20b\r\nfile://localhost/tmp/a\r\n",
                false
            )
            .unwrap(),
            [PathBuf::from("/home/test/a b"), PathBuf::from("/tmp/a")]
        );
        assert_eq!(
            paths("copy\nfile:///tmp/name", true).unwrap(),
            [PathBuf::from("/tmp/name")]
        );
        for invalid in [
            "not a file",
            "https://example.org/",
            "file://server/tmp/a",
            "file:///a\0b",
        ] {
            assert!(paths(invalid, false).is_err());
        }
    }
}
