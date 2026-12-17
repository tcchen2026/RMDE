// SPDX-License-Identifier: Apache-2.0
//! One software VP8 codec context per stream. The native handles never leave
//! their owning thread and no borrowed native image escapes a codec call.
use rdproto::{video, wire::Result};
use std::{ffi::c_void, ptr::NonNull};

type Size = (u16, u16);

fn i420_len((w, h): Size) -> usize {
    let (w, h) = (usize::from(w), usize::from(h));
    w * h + 2 * w.div_ceil(2) * h.div_ceil(2)
}

#[cfg(feature = "encoder")]
mod encode;
#[cfg(feature = "encoder")]
pub use encode::Encoder;

#[cfg(feature = "decoder")]
mod decode;
#[cfg(feature = "decoder")]
pub use decode::Decoder;
