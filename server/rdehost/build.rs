// SPDX-License-Identifier: Apache-2.0
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn fonts(out: &Path) {
    let source =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../../build/fonts");
    let mut assets = "static ASSETS: &[Asset] = &[\n".to_owned();
    for name in [
        "vibeoffice-mono.ttf",
        "vibeoffice-mono-cjk.ttf",
        "LICENSE-Apache-2.0.txt",
    ] {
        let path = source.join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        let bytes =
            fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}; run make fonts", path.display()));
        let digest: [u8; 32] = Sha256::digest(&bytes).into();
        fs::write(
            out.join(format!("{name}.lz4")),
            lz4_flex::block::compress(&bytes),
        )
        .unwrap();
        assets.push_str(&format!("Asset {{ name: {name:?}, len: {}, sha256: {digest:?}, data: include_bytes!(concat!(env!(\"OUT_DIR\"), \"/{name}.lz4\")) }},\n", bytes.len()));
    }
    assets.push_str("];\n");
    fs::write(out.join("fonts.rs"), assets).unwrap();
}

fn main() {
    println!("cargo:rerun-if-changed=static/keymap.c");
    println!("cargo:rerun-if-changed=static/linker.sh");
    println!("cargo:rerun-if-changed=/usr/share/X11/xkb");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fonts(&out);
    let flags = Command::new("pkg-config")
        .args(["--cflags", "--libs", "xkbcommon"])
        .output()
        .expect("native pkg-config is needed to compile keymaps");
    assert!(flags.status.success(), "native libxkbcommon is required");
    let generator = out.join("keymap-generator");
    assert!(Command::new("cc")
        .args(["-O2", "-Wall", "-Wextra", "static/keymap.c", "-o"])
        .arg(&generator)
        .args(String::from_utf8(flags.stdout).unwrap().split_whitespace())
        .status()
        .expect("native C compiler is required")
        .success());
    for layout in ["us", "de", "fr", "gb", "es", "it", "jp", "ru", "cn"] {
        assert!(Command::new(&generator)
            .arg(layout)
            .arg(out.join(format!("{layout}.xkb")))
            .status()
            .unwrap()
            .success());
    }
    // Apply to native and test binaries too: Smithay must survive absent XKB data.
    for symbol in ["xkb_context_new", "xkb_keymap_new_from_names"] {
        println!("cargo:rustc-link-arg=-Wl,--wrap={symbol}");
    }
}
