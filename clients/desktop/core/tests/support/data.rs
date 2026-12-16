// SPDX-License-Identifier: Apache-2.0
pub const GOLDEN: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../apple/Tests/RDCoreTests/Fixtures/golden.rdh"
));
pub const BGRA: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../apple/Tests/RDCoreTests/Fixtures/golden.bgra"
));
pub type Entry = (u32, u32, i32, i32, u16, u16, u8);
pub const ENTRIES: [Entry; 3] = [
    (2, 1, 74, 44, 70, 48, 1),
    (1, 1, 0, 0, 128, 96, 0),
    (3, 1, 240, 120, 64, 64, 0),
];

pub fn frame(kind: u8, seq: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = b"RDH1".to_vec();
    out.extend([1, kind, 0, 0]);
    out.extend(seq.to_be_bytes());
    out.extend((payload.len() as u32).to_be_bytes());
    out.extend(payload);
    out
}

pub fn welcome() -> Vec<u8> {
    let length = u32::from_be_bytes(GOLDEN[12..16].try_into().unwrap()) as usize;
    GOLDEN[..length + 16].to_vec()
}

pub fn scene(seq: u32, revision: u32, entries: &[Entry]) -> Vec<u8> {
    let mut bytes = revision.to_be_bytes().to_vec();
    bytes.extend((entries.len() as u32).to_be_bytes());
    for &(id, epoch, x, y, w, h, a) in entries {
        bytes.extend(id.to_be_bytes());
        bytes.extend(epoch.to_be_bytes());
        bytes.extend(x.to_be_bytes());
        bytes.extend(y.to_be_bytes());
        bytes.extend(w.to_be_bytes());
        bytes.extend(h.to_be_bytes());
        bytes.push(a);
    }
    frame(12, seq, &bytes)
}

pub fn tile(id: u32, epoch: u32, x: u16, y: u16, w: u16, h: u16, fmt: u8, data: &[u8]) -> Vec<u8> {
    let mut bytes = id.to_be_bytes().to_vec();
    bytes.extend(epoch.to_be_bytes());
    for n in [x, y, w, h] {
        bytes.extend(n.to_be_bytes());
    }
    bytes.push(fmt);
    bytes.extend(data);
    frame(13, 17, &bytes)
}

pub struct BadCase {
    pub name: &'static str,
    pub prefix: Vec<u8>,
    pub bad: Vec<u8>,
}

pub fn bad_cases() -> Vec<BadCase> {
    let mut cases = vec![
        ("media-gap", scene(18, 4, &ENTRIES)),
        ("revision-gap", scene(17, 5, &ENTRIES)),
        (
            "xor-without-base",
            tile(3, 1, 0, 0, 64, 32, 2, &vec![0; 2048]),
        ),
        (
            "unknown-window",
            tile(99, 1, 0, 0, 64, 32, 0, &vec![0; 2048]),
        ),
        ("unknown-epoch", tile(1, 2, 0, 0, 64, 32, 0, &vec![0; 2048])),
        (
            "bad-tile-origin",
            tile(1, 1, 1, 0, 64, 32, 0, &vec![0; 2048]),
        ),
        (
            "bad-edge-size",
            tile(2, 1, 64, 0, 64, 32, 0, &vec![0; 4096]),
        ),
        (
            "bad-tile-format",
            tile(1, 1, 0, 0, 64, 32, 8, &vec![0; 2048]),
        ),
        ("raw-size", tile(1, 1, 0, 0, 64, 32, 0, &[0])),
        ("lz4-size", tile(1, 1, 0, 0, 64, 32, 1, &[0x10, 0])),
        ("lz4-invalid", tile(1, 1, 0, 0, 64, 32, 1, &[0, 0, 0])),
        ("short-tile", frame(13, 17, &[0])),
        ("short-scene", frame(12, 17, &[0])),
        ("unknown-kind", frame(14, 0, b"{}")),
        ("unexpected-kind", frame(3, 17, &[0; 16])),
        ("second-welcome", welcome()),
    ];
    let mut entries = ENTRIES;
    entries[1].4 = 129;
    cases.push(("same-epoch-resize", scene(17, 4, &entries)));
    entries = ENTRIES;
    entries[1].6 = 1;
    cases.push(("same-epoch-alpha", scene(17, 4, &entries)));
    entries = ENTRIES;
    entries[1].0 = 2;
    cases.push(("duplicate-id", scene(17, 4, &entries)));
    entries = ENTRIES;
    entries[1].4 = 0;
    cases.push(("zero-size", scene(17, 4, &entries)));
    entries = ENTRIES;
    entries[1].2 = -32769;
    cases.push(("scene-position", scene(17, 4, &entries)));
    cases.push((
        "too-many-windows",
        scene(17, 4, &vec![(9, 1, 0, 0, 1, 1, 0); 129]),
    ));
    cases.push((
        "cache-overflow",
        scene(17, 4, &[(9, 1, 0, 0, 8192, 8192, 1)]),
    ));
    let mut flags = frame(9, 0, b"{}");
    flags[7] = 1;
    cases.push(("flags", flags));
    let mut oversized = frame(9, 0, b"");
    oversized[12..16].copy_from_slice(&131073u32.to_be_bytes());
    cases.push(("oversize", oversized));
    let mut magic = frame(9, 0, b"{}");
    magic[0] = b'X';
    cases.push(("magic", magic));
    let mut version = frame(9, 0, b"{}");
    version[4] = 2;
    cases.push(("version", version));
    let mut out: Vec<_> = cases
        .into_iter()
        .map(|(name, bad)| BadCase {
            name,
            prefix: vec![],
            bad,
        })
        .collect();
    entries = ENTRIES;
    entries[1].1 = 2;
    out.push(BadCase {
        name: "smaller-epoch",
        prefix: scene(17, 4, &entries),
        bad: scene(18, 5, &ENTRIES),
    });
    out
}
