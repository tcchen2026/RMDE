// SPDX-License-Identifier: Apache-2.0
//! Write the desktop client's RMDE icon as PNG representations in an ICNS.
#[allow(dead_code)]
#[path = "../windows/icon.rs"]
mod icon;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or("Expected the output .icns path")?;
    let mut file = b"icns\0\0\0\0".to_vec();
    for (kind, size) in [
        (b"icp4", 16),
        (b"icp5", 32),
        (b"icp6", 64),
        (b"ic07", 128),
        (b"ic08", 256),
        (b"ic09", 512),
        (b"ic10", 1024),
    ] {
        let mut pixels = icon::draw(size);
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        let mut image = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut image, size, size);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.write_header()?.write_image_data(&pixels)?;
        }
        file.extend(kind);
        file.extend((8 + image.len() as u32).to_be_bytes());
        file.extend(image);
    }
    let length = (file.len() as u32).to_be_bytes();
    file[4..8].copy_from_slice(&length);
    std::fs::write(path, file)?;
    Ok(())
}
