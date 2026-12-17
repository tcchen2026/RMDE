// SPDX-License-Identifier: Apache-2.0
use std::{env, process::Command};

fn main() {
    for file in ["build.rs", "build.sh", "codec.c"] {
        println!("cargo:rerun-if-changed={file}");
    }
    for name in ["SDKROOT", "MACOSX_DEPLOYMENT_TARGET", "RMDE_CHECK_ONLY"] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    // Cross-target cargo check does not require an Apple SDK or linker.
    if env::var_os("RMDE_CHECK_ONLY").is_some() {
        return;
    }
    assert!(
        Command::new("sh")
            .arg("build.sh")
            .status()
            .expect("a POSIX shell is required to build libvpx")
            .success(),
        "failed to build libvpx"
    );
    println!(
        "cargo:rustc-link-search=native={}",
        env::var("OUT_DIR").unwrap()
    );
    println!("cargo:rustc-link-lib=static=rmde_vp8");
    println!("cargo:rustc-link-lib=static=vpx");
}
