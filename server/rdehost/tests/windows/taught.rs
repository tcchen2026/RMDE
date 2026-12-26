// SPDX-License-Identifier: Apache-2.0
//! What joint packets teach the viewer, in slots that all windows share.
use super::history::{noise, Link};
use super::*;
use rdehost::delivery::SCREEN;

/// Paints lines of shaded letters, always the same twenty.
fn letters(w: &mut Window, page: u32) {
    let width = usize::from(w.signature.width);
    for (i, pixel) in Arc::make_mut(&mut w.pixels).chunks_exact_mut(2).enumerate() {
        let (x, y) = ((i % width) as u32, (i / width) as u32);
        let letter = noise(x / 8 + page * 977, y / 14) % 20;
        let (x, y) = (x % 8, y % 14);
        let shade = if letter > 3 && x < 6 && y < 10 { noise(x + letter * 8, y + letter) % 8 } else { 0 };
        pixel.copy_from_slice(&[0xFFFFu16, 0xFFFF, 0xFFFF, 0xC618, 0x8C51, 0x4A49, 0x18E3, 0xF800][shade as usize].to_le_bytes());
    }
}

fn open(l: &mut Link, key: u64, page: u32) {
    l.open(key, 640, 256, 0);
    letters(l.h.windows.last_mut().unwrap(), page);
}

/// For each joint packet on its way: the slot it uses, whether it goes on
/// from that, and whether it learns patterns from old pixels.
fn heads(l: &Link) -> Vec<(u8, bool, bool)> {
    let packets = l.wire.iter().flatten().filter(|p| joint(p));
    packets.map(|p| (p.payload[17] >> 5, p.payload[17] & 8 != 0, p.payload[17] & 16 != 0)).collect()
}

#[test]
fn a_new_window_starts_with_what_another_one_taught() {
    let mut l = Link::new();
    open(&mut l, 1, 1);
    l.pass();
    assert_eq!(heads(&l), [(0, false, true)]);
    l.settle();
    let first = l.bytes(&[cells::TAG]);
    // It can be gone by then.
    l.h.windows.clear();
    l.settle();
    l.sent.clear();
    open(&mut l, 2, 2);
    l.pass();
    assert_eq!(heads(&l), [(0, true, true)]);
    l.settle();
    let second = l.bytes(&[cells::TAG]);
    assert!(second * 10 < first * 9, "{second} after {first} bytes");
    // Its own packets need no patterns of what they have sent.
    l.change(0, |w| letters(w, 3));
    l.pass();
    assert_eq!(heads(&l), [(0, true, false)]);
    l.settle();
    l.check();
}

#[test]
fn windows_share_a_slot_only_when_no_packet_of_it_is_on_the_way() {
    let mut l = Link::new();
    for key in 1..=4 {
        open(&mut l, key, key as u32);
    }
    for _ in 0..4 {
        l.pass();
    }
    // Two slots are all there is. The others leave nothing.
    let window = |p: &protocol::Packet| u32::from_be_bytes(p.payload[..4].try_into().unwrap());
    let used: BTreeSet<_> = l.wire.iter().flatten().filter(|p| joint(p)).map(|p| (window(p), p.payload[17] >> 5)).collect();
    assert_eq!(used, BTreeSet::from([(1, 0), (2, 1), (3, 7), (4, 7)]));
    l.settle();
    l.check();
    // Each goes on with its own, and the others with the one used last.
    for index in [0, 3, 1] {
        l.change(index, |w| letters(w, 5 + index as u32));
        l.pass();
        l.settle();
    }
    l.check();
    for index in 0..4 {
        l.change(index, |w| letters(w, 10 + index as u32));
    }
    for _ in 0..4 {
        l.pass();
    }
    let slots: BTreeSet<_> = heads(&l).iter().filter(|head| head.1).map(|head| head.0).collect();
    assert_eq!(slots, BTreeSet::from([0, 1]));
    l.settle();
    l.check();
}

#[test]
fn nothing_goes_on_from_a_packet_that_may_be_lost() {
    let mut l = Link::new();
    open(&mut l, 1, 1);
    l.settle();
    // The lane dies with a packet on it. It may have arrived or not.
    for some in [0, 1] {
        l.change(0, |w| letters(w, 2 + some as u32));
        l.pass();
        assert_eq!(heads(&l), [(0, true, false)]);
        l.lose_screen(some);
        l.pass();
        assert_eq!(heads(&l), [(0, false, true)]);
        l.settle();
        l.check();
    }
    // The window goes, and the SCENE without it overtakes its packet.
    l.change(0, |w| letters(w, 5));
    l.pass();
    l.h.windows.clear();
    open(&mut l, 2, 6);
    l.pass();
    l.arrive(CONTROL, usize::MAX, true);
    let sent = heads(&l);
    assert!(sent.iter().all(|head| head.0 != 0 || head == &(0, true, false)), "{sent:?}");
    l.settle();
    l.change(0, |w| letters(w, 7));
    l.pass();
    l.settle();
    l.check();
    // The user asks for true pixels.
    l.h.stream.refresh();
    l.pass();
    assert!(heads(&l).iter().all(|head| !head.1));
    l.settle();
    l.check();
    assert_eq!(l.wire[SCREEN].len(), 0);
}
