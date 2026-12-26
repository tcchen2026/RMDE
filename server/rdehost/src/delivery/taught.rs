// SPDX-License-Identifier: Apache-2.0
//! What packets have taught the viewer. It holds a few states by slot, and
//! the next packet in a slot goes on from the last one's. All windows share
//! them, so a new one starts with what others taught, and however many there
//! are, they take no more memory.
use super::{Flow, Record, SCREEN};
use rdproto::cells::{Shape, State, NO_SLOT};

struct Slot {
    /// None if the viewer may have another one there.
    state: Option<State>,
    /// The window and epoch whose packet used it last, and that packet's lane
    /// and number while it is on the way.
    window: (u32, u32),
    last: Option<(usize, u32)>,
    /// When that was, in packets.
    used: u64,
}

#[derive(Default)]
pub(super) struct Taught {
    slots: Vec<Slot>,
    packets: u64,
}

/// How many states there may be, and how many patterns each has as a power of
/// two. One takes 0.5 MB, and most hosts have little to spare.
const MOST: usize = 2;
const BITS: u32 = 17;

/// No window has this ID.
const GONE: (u32, u32) = (0, 0);
/// The patterns of a packet that leaves nothing.
const ALONE: u32 = 13;

impl Taught {
    /// The slot for a window's next packet, what that goes on from, and
    /// whether to learn the patterns of old pixels, since others taught it.
    /// The packet changes the state, so it is gone until `give`.
    pub fn take(&mut self, rec: &Record, shape: Shape, flow: &Flow) -> (usize, State, bool) {
        self.settle(flow);
        // What saves nothing here mustn't spoil it for others.
        let slot = if rec.worth.some() { self.slot((rec.id, rec.epoch)) } else { None };
        let Some(i) = slot else {
            return (NO_SLOT, State::new(shape.format, ALONE), true);
        };
        let slot = &mut self.slots[i];
        let state = slot.state.take().filter(|state| state.suits(shape));
        let study = state.is_none() || slot.window != (rec.id, rec.epoch);
        (i, state.unwrap_or_else(|| State::new(shape.format, BITS)), study)
    }

    /// A window's own slot, since the viewer gets its packets in order. For
    /// another's, no packet in the slot may be on the way. Then one whose
    /// window is gone comes first, the last to be used, then one that none
    /// has used, and then the one used longest ago.
    fn slot(&mut self, window: (u32, u32)) -> Option<usize> {
        if let Some(own) = self.slots.iter().position(|slot| slot.window == window) {
            return Some(own);
        }
        let free = |slot: &&(usize, &Slot)| slot.1.last.is_none();
        let slots: Vec<_> = self.slots.iter().enumerate().collect();
        let left = slots.iter().filter(free).filter(|(_, slot)| slot.window == GONE).max_by_key(|(_, slot)| slot.used);
        if let Some(&(i, _)) = left {
            return Some(i);
        }
        if self.slots.len() < MOST {
            self.slots.push(Slot { state: None, window: GONE, last: None, used: 0 });
            return Some(self.slots.len() - 1);
        }
        slots.iter().filter(free).min_by_key(|(_, slot)| slot.used).map(|&(i, _)| i)
    }

    /// Keeps what a packet leaves, now that it is sure to get there.
    pub fn give(&mut self, slot: usize, state: State, rec: &Record, flow: &Flow) {
        self.packets += 1;
        if let Some(slot) = self.slots.get_mut(slot) {
            let last = Some((rec.lane, flow.lanes[rec.lane].sequence));
            *slot = Slot { state: Some(state), window: (rec.id, rec.epoch), last, used: self.packets };
        }
    }

    pub fn settle(&mut self, flow: &Flow) {
        for slot in &mut self.slots {
            slot.last = slot.last.filter(|&(lane, sequence)| sequence > flow.lanes[lane].ack);
        }
    }

    /// The viewer starts over.
    pub fn clear(&mut self) {
        self.slots.iter_mut().for_each(|slot| slot.state = None);
    }

    /// The screen lane is gone, with what it carried.
    pub fn screen_reset(&mut self) {
        for slot in self.slots.iter_mut().filter(|slot| slot.last.is_some_and(|(lane, _)| lane == SCREEN)) {
            (slot.state, slot.last) = (None, None);
        }
    }

    /// Some windows and epochs are gone. The SCENE that says so can overtake
    /// the screen lane, and then the viewer drops what that has for them.
    pub fn scene(&mut self, exists: impl Fn((u32, u32)) -> bool) {
        for slot in self.slots.iter_mut().filter(|slot| !exists(slot.window)) {
            slot.window = GONE;
            if slot.last.is_some_and(|(lane, _)| lane == SCREEN) {
                slot.state = None;
            }
        }
    }
}
