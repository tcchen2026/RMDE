// SPDX-License-Identifier: Apache-2.0
//! Makes `color::rgb332`'s table: every RGB565 colour's nearest RGB332.
include!("src/color_pick.rs");

fn main() {
    println!("cargo:rerun-if-changed=src/color_pick.rs");
    let table: Vec<u8> = (0..=u16::MAX).map(pick).collect();
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("rgb332.bin"), table).unwrap();
}
