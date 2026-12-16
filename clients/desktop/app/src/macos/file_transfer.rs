// SPDX-License-Identifier: Apache-2.0
use super::alert;
use crate::file_transfer::{self, LOCAL_ONLY, NO_FILES};
use objc2::{MainThreadOnly, Message};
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

fn notice(window: &NSWindow, error: &str) {
    let message = alert(window.mtm(), "RMDE File Transfer", error, &["OK"]);
    message.beginSheetModalForWindow_completionHandler(window, None);
}

fn choose(
    window: &NSWindow,
    host: &str,
    session: Arc<Session>,
    offer: FileOffer,
) -> Result<(), String> {
    let mtm = window.mtm();
    let owner = window.retain();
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
            super::sheet(window, &dialog, move |answer| {
                if answer == NSAlertSecondButtonReturn {
                    if let Err(error) = file_transfer::accept(&session, &offer, paths.clone()) {
                        notice(&owner, &error);
                    }
                } else {
                    session.decline_file(&offer);
                }
            });
        }
        FileRequest::Download { path } => {
            let picker = NSSavePanel::savePanel(mtm);
            picker.setMessage(Some(&NSString::from_str(&format!(
                "Save from {host} — {path}"
            ))));
            picker.setNameFieldStringValue(&NSString::from_str(path.rsplit('/').next().unwrap()));
            let panel = picker.clone();
            let completion = block2::RcBlock::new(move |answer: NSModalResponse| {
                if answer != NSModalResponseOK {
                    session.decline_file(&offer);
                    return;
                }
                let Some(local) = panel.URL().and_then(|url| url.path()) else {
                    session.decline_file(&offer);
                    return notice(&owner, LOCAL_ONLY);
                };
                if let Err(error) =
                    file_transfer::accept(&session, &offer, vec![PathBuf::from(local.to_string())])
                {
                    notice(&owner, &error);
                }
            });
            picker.beginSheetModalForWindow_completionHandler(window, &completion);
        }
    }
    Ok(())
}

pub fn handle(window: &NSWindow, host: &str, session: &Arc<Session>) {
    if let Some(error) = session.take_file_error() {
        notice(window, &error);
    }
    if let Some(offer) = session.take_file_offer() {
        if let Err(error) = choose(window, host, session.clone(), offer.clone()) {
            session.decline_file(&offer);
            notice(window, &error);
        }
    }
}
