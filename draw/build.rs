// SPDX-License-Identifier: Apache-2.0
//! Embeds the VibeOffice Mono strike built by `make fonts`; both binaries
//! must draw from the same bytes.
use sha2::{Digest, Sha256};
use std::{env, fs, path::PathBuf};

fn main() {
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let path = env::var_os("RDE_STRIKE")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("../build/fonts/vibeoffice-mono-14.rdf"));
    println!("cargo:rerun-if-changed={}", path.display());
    println!("cargo:rerun-if-env-changed=RDE_STRIKE");
    let bytes = fs::read(&path).unwrap_or_else(|e| {
        panic!("{}: {e}; run `make fonts` first", path.display())
    });
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("strike.rdf"), &bytes).unwrap();
    let digest: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    fs::write(out.join("strike.sha256"), digest).unwrap();
}
