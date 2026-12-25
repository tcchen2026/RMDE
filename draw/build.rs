// SPDX-License-Identifier: Apache-2.0
//! Embeds the RMDE Mono strike built by `make fonts` and the icons, drawn
//! here from their paths. Both binaries must draw from the same bytes.
#![allow(dead_code)]
use sha2::{Digest, Sha256};
use std::{env, fs, path::PathBuf};

mod raster {
    include!("src/raster.rs");
}
mod icons {
    include!("src/icons.rs");
}
include!("src/sizes.rs");

fn main() {
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let path = env::var_os("RDE_STRIKE")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("../build/fonts/rmde-mono-14.rdf"));
    println!("cargo:rerun-if-changed={}", path.display());
    println!("cargo:rerun-if-env-changed=RDE_STRIKE");
    for source in ["build.rs", "src/raster.rs", "src/icons.rs", "src/sizes.rs"] {
        println!("cargo:rerun-if-changed={source}");
    }
    let bytes = fs::read(&path).unwrap_or_else(|e| {
        panic!("{}: {e}; run `make fonts` first", path.display())
    });
    // Each icon's parts in order at each size, two pixels to a byte.
    let mut masks = Vec::new();
    for parts in icons::PARTS {
        for size in ICON_SIZES {
            for (_, width, path) in *parts {
                let mask = raster::coverage(path, i64::from(*width), size);
                masks.extend(mask.chunks_exact(2).map(|p| p[0] << 4 | p[1]));
            }
        }
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("strike.rdf"), &bytes).unwrap();
    fs::write(out.join("icons.bin"), &masks).unwrap();
    let mut hash = Sha256::new();
    hash.update(&bytes);
    hash.update(&masks);
    // The colours too: they are part of what an ICON command draws.
    hash.update(format!("{:?}", icons::PARTS));
    let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    fs::write(out.join("art.sha256"), digest).unwrap();
}
