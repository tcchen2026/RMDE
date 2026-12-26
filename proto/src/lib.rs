// SPDX-License-Identifier: Apache-2.0
#![forbid(unsafe_code)]

/// The two executables built together report the same source revision.
pub fn version() -> String {
    let revision = option_env!("RMDE_REVISION").unwrap_or("dev");
    let build = option_env!("RMDE_BUILD").unwrap_or("0");
    format!("{} ({revision}) build {build} protocol {}", env!("CARGO_PKG_VERSION"), wire::PROTOCOL_VERSION)
}

pub mod cells;
pub mod color;
pub mod cursor;
pub mod desktop;
pub mod draw;
pub mod files;
pub mod history;
pub mod keyboard;
mod range;
pub mod scene;
pub mod tile;
pub mod video;
pub mod wire;
