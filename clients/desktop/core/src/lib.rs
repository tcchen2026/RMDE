// SPDX-License-Identifier: Apache-2.0
#![forbid(unsafe_code)]

mod clipboard;
mod install;
mod lanes;
mod model;
mod protocol;
mod queue;
mod cursor;
mod session;
mod sftp;
use rdproto::tile;
mod transport;

pub use clipboard::ClipboardAction;
pub use lanes::LaneStatus;
pub use install::{BundledServer, ServerArch, ServerImage};
pub use model::{Field, Frame, Purpose, Rect};
pub use rdproto::desktop::DesktopSize;
pub use rdproto::keyboard::Keyboard;
pub use rdproto::wire::{Profile, PROTOCOL_VERSION};
pub use rdproto::version;
pub use rdproto::files::{Offer as FileOffer, Request as FileRequest};
pub use session::files::valid_local_file;
pub const MAX_FILES: usize = 64;
pub use cursor::Cursor;
pub use session::{ConnectPrompt, Input, RectObservation, RectWatch, Session, State, Status};
pub use transport::Target;

#[cfg(test)]
mod tests;
