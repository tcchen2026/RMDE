// SPDX-License-Identifier: Apache-2.0
#![allow(dead_code)]
use std::{fs, os::unix::fs::MetadataExt, path::PathBuf};
pub mod account;

pub fn scratch() -> PathBuf {
    let uid = account::require_uid(unsafe { libc::getuid() }, unsafe { libc::geteuid() });
    let path = PathBuf::from(
        std::env::var_os("RDEHOST_TEST_TMP")
            .expect("RDEHOST_TEST_TMP must name the test account's scratch directory"),
    );
    let metadata = fs::symlink_metadata(&path).expect("test scratch directory is missing");
    assert!(
        metadata.is_dir() && metadata.uid() == uid && metadata.mode() & 0o077 == 0,
        "test scratch must be a private directory owned by the selected account"
    );
    path
}

pub fn fixture(name: &str) -> PathBuf {
    scratch();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../build")
        .join(name);
    assert!(
        path.is_file(),
        "build test tools before running host tests: {}",
        path.display()
    );
    path
}
