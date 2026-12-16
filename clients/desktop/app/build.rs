// SPDX-License-Identifier: Apache-2.0
//! On Windows, links the manifest (Common Controls 6, per-monitor DPI)
//! and the icon, drawn here, into rdeclient.exe through mingw's windres;
//! nothing on other targets.
use std::{env, path::PathBuf, process::Command};

#[path = "windows/icon.rs"]
mod icon;

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("windows");
    for name in ["rdeclient.rc", "rdeclient.manifest", "icon.rs"] {
        println!("cargo:rerun-if-changed={}", dir.join(name).display());
    }
    println!("cargo:rerun-if-env-changed=RDECLIENT_WINDRES");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("rdeclient.ico"), icon::ico()).expect("rdeclient.ico");
    let object = out.join("rdeclient-resource.o");
    let windres = env::var("RDECLIENT_WINDRES").unwrap_or_else(|_| "x86_64-w64-mingw32-windres".into());
    let status = Command::new(&windres)
        .current_dir(&dir)
        .arg("--include-dir")
        .arg(&out)
        .args(["rdeclient.rc", "-O", "coff", "-o"])
        .arg(&object)
        .status()
        .unwrap_or_else(|e| panic!("{windres}: {e}"));
    assert!(status.success(), "{windres} failed");
    println!("cargo:rustc-link-arg-bins={}", object.display());
}
