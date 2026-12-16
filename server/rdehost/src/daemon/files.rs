// SPDX-License-Identifier: Apache-2.0
//! Only control messages cross RMDE. The client owns the transfer.
use super::{Host, Result};
use rdproto::{
    files::{Offer, Request},
    wire,
};
use rdui::{Event, FileAction};
use serde_json::json;

impl Host {
    pub(super) fn file_action(&mut self, window: u64, action: FileAction) {
        if matches!(action, FileAction::Cancel) || !self.compositor.builtins.contains_key(&window) {
            if self.transfer == Some(window) {
                self.cancel_transfer();
            }
            return;
        }
        if let Err(error) = self.offer_file(window, action) {
            self.compositor
                .builtin_send(window, Event::FileFinished(Err(error.to_string())));
        }
    }

    fn offer_file(&mut self, window: u64, action: FileAction) -> Result<()> {
        if self.transfer.is_some() {
            return Err("Another file transfer is in progress.".into());
        }
        let c = self
            .active
            .and_then(|id| self.connections.get_mut(&id))
            .filter(|c| c.files)
            .ok_or("Reconnect with Clipboard and files enabled in RMDE.")?;
        let request = match action {
            FileAction::Paste(path) => Request::Upload {
                folder: path.to_str().ok_or("Invalid folder name.")?.into(),
            },
            FileAction::Send(path) => Request::Download {
                path: path.to_str().ok_or("Invalid file name.")?.into(),
            },
            FileAction::Cancel => unreachable!(),
        };
        let id = self
            .file_id
            .checked_add(1)
            .ok_or("File request limit reached.")?;
        let message = Offer { id, request }.json(c.generation);
        Offer::parse(id, &message, c.generation)?;
        c.send(wire::FILE, id, message)?;
        self.file_id = id;
        self.transfer = Some(window);
        Ok(())
    }

    pub(super) fn cancel_transfer(&mut self) {
        if self.transfer.is_none() {
            return;
        }
        if let Some(c) = self.active.and_then(|id| self.connections.get_mut(&id)) {
            let _ = c.send(
                wire::FILE,
                self.file_id,
                json!({"generation":c.generation,"op":"cancel"}),
            );
        }
        self.finish_transfer();
    }

    pub(super) fn finish_transfer(&mut self) {
        if let Some(window) = self.transfer.take() {
            self.compositor
                .builtin_send(window, Event::FileFinished(Ok(())));
        }
    }
}
