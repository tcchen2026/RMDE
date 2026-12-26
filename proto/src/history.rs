// SPDX-License-Identifier: Apache-2.0
//! WINDOW_TILE encodings 9 and 10: cells that the viewer keeps for later,
//! and those that a window shows again. The host alone decides which cell
//! goes to which slot. docs/WINDOW_PROTOCOL.md has the format.
use crate::{
    range::{Bit, Coder, Reader, Steps, Writer},
    wire::Result,
};
use std::ops::Range;

/// Copies cells of the window to slots.
pub const KEEP: u8 = 9;
/// Copies slots to cells of the window.
pub const RECALL: u8 = 10;
/// How many slots a viewer has, for all windows together.
pub const SLOTS: usize = 8192;
/// The most cells of one packet.
pub const MAX_CELLS: usize = 1024;

/// The body for some cells, in rising order, and their slots. Equal cells
/// can share one.
pub fn encode(pairs: &[(usize, usize)]) -> Vec<u8> {
    assert!((1..=MAX_CELLS).contains(&pairs.len()));
    let mut out = Writer::new();
    let (mut more, mut again) = (Bit::default(), Bit::default());
    let (mut cells, mut slots) = (Steps::default(), Steps::default());
    let mut last = None;
    for &(cell, slot) in pairs {
        out.bit(&mut more, true);
        cells.next(&mut out, cell);
        if !out.bit(&mut again, last == Some(slot)) {
            slots.next(&mut out, slot);
        }
        last = Some(slot);
    }
    if pairs.len() < MAX_CELLS {
        out.bit(&mut more, false);
    }
    out.finish()
}

/// The cells of a body, all of them among `cells`, and their slots.
pub fn decode(data: &[u8], cells: Range<usize>) -> Result<Vec<(usize, usize)>> {
    let mut input = Reader::new(data);
    let (mut more, mut again) = (Bit::default(), Bit::default());
    let (mut steps, mut slots) = (Steps::default(), Steps::default());
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    while pairs.len() < MAX_CELLS && input.bit(&mut more, false) {
        let cell = steps.next(&mut input, 0);
        let slot = match (input.bit(&mut again, false), pairs.last()) {
            (true, Some(last)) => last.1,
            (true, None) => return Err("no slot before the first".into()),
            _ => slots.next(&mut input, 0),
        };
        if !cells.contains(&cell) || pairs.last().is_some_and(|last| cell <= last.0) || slot >= SLOTS {
            return Err("invalid cell or slot".into());
        }
        pairs.push((cell, slot));
    }
    if pairs.is_empty() || !input.done() {
        return Err("invalid list of slots".into());
    }
    Ok(pairs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_cost_next_to_nothing() {
        // A page of 30 cells by 34 with blank margins.
        let page: Vec<_> = (0..1020).filter(|cell| (4..26).contains(&(cell % 30))).zip((8000..SLOTS).chain(0..)).collect();
        let body = encode(&page);
        assert!(body.len() < 60, "{} bytes", body.len());
        assert_eq!(decode(&body, 0..1020).unwrap(), page);
        let full: Vec<_> = (0..MAX_CELLS).map(|cell| (cell, cell)).collect();
        assert_eq!(decode(&encode(&full), 0..MAX_CELLS).unwrap(), full);
    }

    #[test]
    fn the_format_stays_as_it_is() {
        // server/tests/reference/test_protocol.py reads the same bytes.
        let body = encode(&[(0, 0), (1, 8191), (2, 7), (4, 7), (5, 8)]);
        assert_eq!(body.iter().map(|b| format!("{b:02x}")).collect::<String>(), "7db907bb10cd87324b");
    }

    #[test]
    fn lists_are_whole_and_within_bounds() {
        let pairs = [(3, 0), (4, 1), (7, 1), (8, 1), (9, 8191), (10, 7)];
        let body = encode(&pairs);
        assert_eq!(decode(&body, 3..11).unwrap(), pairs);
        assert!(decode(&body, 4..11).is_err());
        assert!(decode(&body, 3..10).is_err());
        assert!(decode(&[&body[..], &[1; 6]].concat(), 3..11).is_err());
        assert!(decode(&encode(&[(0, SLOTS)]), 0..4).is_err());
        assert!(decode(&[], 0..4).is_err());
        // Whatever comes, it is refused or lists rising cells.
        for seed in 0..2000u32 {
            let body: Vec<u8> = (0..seed % 40).map(|i| ((seed * 40 + i).wrapping_mul(0x9E37_79B1) >> 13) as u8).collect();
            if let Ok(pairs) = decode(&body, 5..500) {
                assert!(pairs.is_sorted_by_key(|p| p.0) && pairs.iter().all(|p| (5..500).contains(&p.0) && p.1 < SLOTS));
            }
        }
    }
}
