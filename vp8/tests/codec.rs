// SPDX-License-Identifier: Apache-2.0
#![cfg(all(feature = "encoder", feature = "decoder"))]

use rdproto::{
    video::{self, Fragment, Region, Stream},
    wire,
};
use rdvp8::{Decoder, Encoder};

fn animation(frame: u32, w: u16, h: u16) -> Vec<u8> {
    let mut seed = 1234_u32;
    (0..u32::from(w) * u32::from(h))
        .flat_map(|i| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let x = i % u32::from(w);
            let pixel = if (x / 16 + frame) % 9 < 2 {
                0xf800
            } else {
                (seed >> 16) as u16
            };
            pixel.to_le_bytes()
        })
        .collect()
}

fn extracted_frames(region: Region) -> Vec<Vec<u8>> {
    let mut enc = Encoder::new(region.coded, 1200).unwrap();
    let mut parser = wire::Parser::default();
    let mut sequence = 0;
    let mut frames = Vec::new();
    for frame in 1..=6 {
        let src = animation(frame, region.width, region.height);
        let bytes = enc
            .encode(
                &src,
                (region.width, region.height),
                42,
                if frame < 4 { -8 } else { -16 },
                if frame < 4 { 1200 } else { 640 },
            )
            .unwrap();
        let mut extracted = Vec::new();
        for offset in (0..bytes.len()).step_by(113) {
            let data = region
                .fragment(frame, &bytes, offset, (bytes.len() - offset).min(113))
                .unwrap();
            sequence += 1;
            let packet = wire::frame(video::DATA, sequence, &data).unwrap();
            for mut chunk in packet.chunks(41) {
                if let Some(packet) = parser.feed(&mut chunk).unwrap() {
                    assert_eq!(packet.kind, video::DATA);
                    let f = Fragment::parse(&packet.payload).unwrap();
                    assert_eq!(
                        (f.frame, f.region, f.offset, f.total),
                        (frame, region, extracted.len(), bytes.len())
                    );
                    extracted.extend_from_slice(f.bytes);
                }
            }
        }
        assert_eq!(bytes, extracted);
        assert_eq!(video::check_frame(&extracted, region.coded), Ok(frame == 1));
        frames.push(extracted);
    }
    assert!(sequence > 6);
    frames
}

fn region(divisor: u16) -> Region {
    Region {
        stream: Stream {
            window: 1,
            epoch: 1,
            generation: 2,
        },
        x: 0,
        y: 0,
        width: 321,
        height: 181,
        coded: (321u16.div_ceil(divisor), 181u16.div_ceil(divisor)),
    }
}

#[test]
fn odd_edges_and_downscaled_frames_keep_their_reference_chain() {
    for divisor in [1, 2, 4] {
        let r = region(divisor);
        let packets = extracted_frames(r);
        let mut decoder = Decoder::new(r.coded).unwrap();
        assert!(decoder.decode(&packets[1]).is_err());
        for frame in &packets {
            decoder.decode(frame).unwrap();
            let pixels = decoder.bgra((r.width, r.height)).unwrap();
            assert_eq!(pixels.len(), r.width as usize * r.height as usize * 4);
            assert!(pixels.chunks_exact(4).all(|p| p[3] == 255));
        }
        let mut wrong = Decoder::new((320, 181)).unwrap();
        assert!(wrong.decode(&packets[0]).is_err());
    }
}

#[test]
fn primary_colours_survive_conversion() {
    for (pixel, channel) in [(0x001fu16, 0), (0x07e0, 1), (0xf800, 2)] {
        let mut encoder = Encoder::new((64, 32), 500).unwrap();
        let mut decoder = Decoder::new((64, 32)).unwrap();
        let frame = encoder
            .encode(&pixel.to_le_bytes().repeat(64 * 32), (64, 32), 40, -8, 500)
            .unwrap();
        decoder.decode(&frame).unwrap();
        assert!(decoder
            .bgra((64, 32))
            .unwrap()
            .chunks_exact(4)
            .all(|p| p[channel] >= 245));
    }
}

#[test]
#[ignore = "requires FFmpeg's native VP8 decoder"]
fn independent_ffmpeg_decoder_matches_all_extracted_planes() {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    let r = region(1);
    let frames = extracted_frames(r);
    let mut decoder = Decoder::new(r.coded).unwrap();
    let mut reference = Vec::new();
    // IVF supplies only packet boundaries and timestamps to the CLI.
    let mut ivf = b"DKIF\0\0\x20\0VP80".to_vec();
    ivf.extend_from_slice(&r.coded.0.to_le_bytes());
    ivf.extend_from_slice(&r.coded.1.to_le_bytes());
    for n in [24u32, 1, frames.len() as u32, 0] {
        ivf.extend_from_slice(&n.to_le_bytes());
    }
    for (index, frame) in frames.iter().enumerate() {
        reference.extend_from_slice(decoder.decode(frame).unwrap());
        ivf.extend_from_slice(&(frame.len() as u32).to_le_bytes());
        ivf.extend_from_slice(&(index as u64).to_le_bytes());
        ivf.extend_from_slice(frame);
    }
    let mut ffmpeg = Command::new("ffmpeg")
        .args([
            "-v", "error", "-xerror", "-f", "ivf", "-c:v", "vp8", "-i", "pipe:0", "-pix_fmt",
            "yuv420p", "-f", "rawvideo", "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = ffmpeg.stdin.take().unwrap();
    let writer = std::thread::spawn(move || stdin.write_all(&ivf));
    let out = ffmpeg.wait_with_output().unwrap();
    writer.join().unwrap().unwrap();
    assert!(out.status.success());
    assert_eq!(out.stdout.len(), reference.len());
    assert!(out.stdout == reference);
}
