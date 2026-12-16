// SPDX-License-Identifier: Apache-2.0
//! cursor-v1: the client draws the pointer; the host says what it looks
//! like (`server/docs/WINDOW_PROTOCOL.md`).

pub const EXTENSION: &str = "cursor-v1";
/// CURSOR, host to client: `{"shape"}`, `{"image"}` or `{"hidden": true}`.
pub const KIND: u8 = 14;
/// The largest image's side.
pub const MAX_SIDE: u32 = 64;
/// Distinct images in one attachment; the host sends `default` after.
pub const MAX_IMAGES: usize = 512;
