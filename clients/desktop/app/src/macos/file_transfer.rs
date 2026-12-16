// SPDX-License-Identifier: Apache-2.0
use super::alert;
use crate::file_transfer::{self, LOCAL_ONLY, NO_FILES};
use objc2::MainThreadMarker;
use objc2_app_kit::*;
use objc2_foundation::{NSArray, NSSize, NSString, NSURL};
use rdcore::{FileOffer, FileRequest, Session};
use std::{path::PathBuf, sync::Arc};

pub fn has_files() -> bool {
    let types = NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]);
    NSPasteboard::generalPasteboard()
        .availableTypeFromArray(&types)
        .is_some()
}

fn clipboard_files() -> Result<Vec<PathBuf>, String> {
    let items = NSPasteboard::generalPasteboard()
        .pasteboardItems()
        .ok_or(NO_FILES)?;
    if items.count() > rdcore::MAX_FILES {
        return Err(format!(
            "Select up to {} files at a time.",
            rdcore::MAX_FILES
        ));
    }
    let mut paths = Vec::new();
    for item in items.iter() {
        let value = item
            .stringForType(unsafe { NSPasteboardTypeFileURL })
            .ok_or(NO_FILES)?;
        let url = NSURL::URLWithString(&value).ok_or(LOCAL_ONLY)?;
        if !url.isFileURL()
            || url.host().is_some_and(|host| {
                let name = host.to_string();
                !name.is_empty() && !name.eq_ignore_ascii_case("localhost")
            })
        {
            return Err(LOCAL_ONLY.into());
        }
        paths.push(PathBuf::from(url.path().ok_or(LOCAL_ONLY)?.to_string()));
    }
    Ok(paths)
}

fn choose(
    mtm: MainThreadMarker,
    host: &str,
    session: &Session,
    offer: &FileOffer,
) -> Result<(), String> {
    match &offer.request {
        FileRequest::Upload { folder } => {
            let paths = clipboard_files()?;
            let (title, list) = file_transfer::upload_prompt(host, folder, &paths)?;
            let dialog = alert(mtm, &title, file_transfer::KEEP_BOTH, &["Cancel", "Send"]);
            let scroll = NSTextView::scrollableTextView(mtm);
            scroll.setFrameSize(NSSize::new(400.0, 180.0));
            let text = scroll
                .documentView()
                .and_then(|v| v.downcast::<NSTextView>().ok())
                .ok_or("Cannot show file list.")?;
            text.setEditable(false);
            text.setRichText(false);
            text.setString(&NSString::from_str(&list));
            dialog.setAccessoryView(Some(&scroll));
            if dialog.runModal() == NSAlertSecondButtonReturn {
                file_transfer::accept(session, offer, paths)?;
            } else {
                session.decline_file(offer);
            }
        }
        FileRequest::Download { path } => {
            let picker = NSSavePanel::savePanel(mtm);
            picker.setMessage(Some(&NSString::from_str(&format!(
                "Save from {host} — {path}"
            ))));
            picker.setNameFieldStringValue(&NSString::from_str(path.rsplit('/').next().unwrap()));
            if picker.runModal() == NSModalResponseOK {
                let local = picker.URL().and_then(|url| url.path()).ok_or(LOCAL_ONLY)?;
                file_transfer::accept(session, offer, vec![PathBuf::from(local.to_string())])?;
            } else {
                session.decline_file(offer);
            }
        }
    }
    Ok(())
}

pub fn handle(mtm: MainThreadMarker, host: &str, session: &Arc<Session>) {
    if let Some(error) = session.take_file_error() {
        alert(mtm, "RMDE File Transfer", &error, &["OK"]).runModal();
    }
    if let Some(offer) = session.take_file_offer() {
        if let Err(error) = choose(mtm, host, session, &offer) {
            session.decline_file(&offer);
            alert(mtm, "RMDE File Transfer", &error, &["OK"]).runModal();
        }
    }
}
