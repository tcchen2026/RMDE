// SPDX-License-Identifier: Apache-2.0
use super::dialog::{self, Extra};
use crate::file_transfer::{self, LOCAL_ONLY, NO_FILES};
use rdcore::{FileOffer, FileRequest, Session};
use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf, sync::Arc};
use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::{
    Foundation::HWND,
    System::DataExchange::{
        CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    },
    UI::{
        Controls::Dialogs::*,
        Shell::{DragQueryFileW, HDROP},
    },
};

const CF_HDROP: u32 = 15;

pub fn has_files() -> bool {
    unsafe { IsClipboardFormatAvailable(CF_HDROP).is_ok() }
}

fn clipboard_files(owner: HWND) -> Result<Vec<PathBuf>, String> {
    unsafe {
        OpenClipboard(Some(owner)).map_err(|e| e.to_string())?;
        let result = (|| {
            let list = HDROP(GetClipboardData(CF_HDROP).map_err(|_| NO_FILES)?.0);
            let count = DragQueryFileW(list, u32::MAX, None);
            if count as usize > rdcore::MAX_FILES {
                return Err(format!(
                    "Select up to {} files at a time.",
                    rdcore::MAX_FILES
                ));
            }
            let mut paths = Vec::new();
            for i in 0..count {
                let n = DragQueryFileW(list, i, None) as usize;
                if !(1..32768).contains(&n) {
                    return Err(LOCAL_ONLY.into());
                }
                let mut wide = vec![0u16; n + 1];
                if DragQueryFileW(list, i, Some(&mut wide)) as usize != n {
                    return Err(LOCAL_ONLY.into());
                }
                paths.push(PathBuf::from(OsString::from_wide(&wide[..n])));
            }
            Ok(paths)
        })();
        let _ = CloseClipboard();
        result
    }
}

fn save_as(owner: HWND, host: &str, remote: &str) -> Result<Option<PathBuf>, String> {
    // Never let a remote path choose a drive or a directory in the picker.
    let mut name = remote
        .rsplit('/')
        .next()
        .unwrap()
        .replace(['<', '>', '"', '|', '?', '*'], "_");
    if !rdcore::valid_local_file(&PathBuf::from(r"C:\").join(&name)) {
        name = "download".into();
    }
    let mut file = vec![0u16; 32768];
    for (slot, unit) in file.iter_mut().zip(name.encode_utf16()) {
        *slot = unit;
    }
    let title = HSTRING::from(format!("Save from {host} — {remote}"));
    let mut chooser = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFile: PWSTR(file.as_mut_ptr()),
        nMaxFile: file.len() as u32,
        lpstrTitle: PCWSTR(title.as_ptr()),
        Flags: OFN_EXPLORER
            | OFN_PATHMUSTEXIST
            | OFN_NOCHANGEDIR
            | OFN_HIDEREADONLY
            | OFN_NODEREFERENCELINKS
            | OFN_NOTESTFILECREATE,
        ..Default::default()
    };
    if unsafe { GetSaveFileNameW(&mut chooser) }.as_bool() {
        let n = file.iter().position(|&c| c == 0).ok_or(LOCAL_ONLY)?;
        return Ok(Some(PathBuf::from(OsString::from_wide(&file[..n]))));
    }
    let code = unsafe { CommDlgExtendedError() }.0;
    if code == 0 {
        Ok(None)
    } else {
        Err(format!("Cannot open Save As ({code})."))
    }
}

fn choose(owner: HWND, host: &str, session: &Arc<Session>, offer: FileOffer) -> Result<(), String> {
    match &offer.request {
        FileRequest::Upload { folder } => {
            let paths = clipboard_files(owner)?;
            let (title, list) = file_transfer::upload_prompt(host, folder, &paths)?;
            let session = session.clone();
            dialog::show(
                Some(owner),
                Some(&title),
                file_transfer::KEEP_BOTH,
                Extra::FileList(list),
                &["&Send", "Cancel"],
                1,
                move |result| {
                    if result.button == Some(0) {
                        if let Err(error) = file_transfer::accept(&session, &offer, paths.clone()) {
                            dialog::notice(owner, &error);
                        }
                    } else {
                        session.decline_file(&offer);
                    }
                },
            );
        }
        FileRequest::Download { path } => match save_as(owner, host, path)? {
            Some(local) => file_transfer::accept(session, &offer, vec![local])?,
            None => session.decline_file(&offer),
        },
    }
    Ok(())
}

pub fn handle(owner: HWND, host: &str, session: &Arc<Session>) {
    if let Some(error) = session.take_file_error() {
        dialog::notice(owner, &error);
    }
    if let Some(offer) = session.take_file_offer() {
        if let Err(error) = choose(owner, host, session, offer.clone()) {
            session.decline_file(&offer);
            dialog::notice(owner, &error);
        }
    }
}
