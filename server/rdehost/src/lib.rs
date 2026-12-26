// SPDX-License-Identifier: Apache-2.0
mod apps;
mod catalog_watch;
mod cursor;
pub mod builtin;
pub mod compositor;
pub mod config;
pub mod daemon;
pub mod delivery;
mod fonts;
mod keymaps;
mod notifications;
pub mod lifecycle;
mod pacing;
mod poller;
mod shm;
mod shell_catalog;
pub mod shown;
mod surface;
pub mod text_input;
pub mod window;
mod xwayland;
#[cfg(test)]
#[path = "../tests/support/mod.rs"]
mod test_support;
#[cfg(test)]
use test_support::account as test_account;
