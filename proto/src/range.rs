// SPDX-License-Identifier: Apache-2.0
//! An adaptive binary range coder. Whoever writes and whoever reads run the
//! same model over a `Coder`: where that writes, `bit` returns what it was
//! given, and where it reads, what the bytes say.

/// The odds that a bit is set, from -32768 for never to 32767 for always,
/// and how many bits they come from. Zero is even odds, so the many that a
/// packet never uses cost nothing to make.
pub(crate) type Bit = [i16; 2];

const STEPS: usize = 64;
/// How far a bit moves its odds, in 65536: much at first, then less.
const RATES: [i32; STEPS] = {
    let mut rates = [0; STEPS];
    let mut n = 0;
    while n < STEPS {
        rates[n] = 0x20000 / (2 * n as i32 + 3);
        n += 1;
    }
    rates
};

/// The odds in 65536.
#[inline]
fn odds(bit: &Bit) -> u32 {
    (i32::from(bit[0]) + 0x8000).clamp(32, 0xFFFF - 32) as u32
}

#[inline]
fn learn([odds, seen]: &mut Bit, bit: bool) {
    let goal = if bit { 0x7FFF } else { -0x8000 };
    let now = i32::from(*odds);
    *odds = (now + ((goal - now) * RATES[*seen as usize % STEPS] >> 16)) as i16;
    *seen += i16::from(*seen < STEPS as i16 - 1);
}

/// How far to trust a narrow context by the bits it has seen, in 16.
const WEIGHTS: [u32; STEPS] = {
    let mut weights = [0; STEPS];
    let mut n = 0;
    while n < STEPS {
        weights[n] = 14 * n as u32 / (n as u32 + 8);
        n += 1;
    }
    weights
};

/// The odds in 65536 that a sum of evidence stands for, for each half from 0
/// to 8. Below 0 they mirror these.
const LIKELY: [i32; 17] = [
    32768, 40793, 47911, 53581, 57724, 60565, 62428, 63615, 64357, 64816, 65097, 65269, 65374, 65438, 65476, 65500, 65514,
];

/// The odds for evidence in 256ths, from -2047 to 2047.
const fn squash(x: i32) -> i32 {
    let size = if x < 0 { -x } else { x };
    let (at, rest) = ((size >> 7) as usize, size & 127);
    let odds = LIKELY[at] + ((LIKELY[at + 1] - LIKELY[at]) * rest >> 7);
    if x < 0 { 65536 - odds } else { odds }
}

/// The evidence that odds stand for, by their upper 12 bits: the least that
/// gives as much.
static EVIDENCE: [i16; 4096] = {
    let mut evidence = [2047; 4096];
    let (mut x, mut at) = (-2047, 0);
    while x <= 2047 {
        while at <= squash(x) >> 4 {
            evidence[at as usize] = x as i16;
            at += 1;
        }
        x += 1;
    }
    evidence
};

pub(crate) trait Coder {
    const WRITES: bool;
    fn code(&mut self, odds: u32, bit: bool) -> bool;

    #[inline]
    fn bit(&mut self, p: &mut Bit, bit: bool) -> bool {
        let bit = self.code(odds(p), bit);
        learn(p, bit);
        bit
    }

    /// Codes with a wide context until the narrow one knows more.
    #[inline]
    fn both(&mut self, wide: &mut Bit, narrow: &mut Bit, bit: bool) -> bool {
        let weight = WEIGHTS[narrow[1] as usize % STEPS];
        let bit = self.code((odds(wide) * (16 - weight) + odds(narrow) * weight) >> 4, bit);
        learn(wide, bit);
        learn(narrow, bit);
        bit
    }

    /// Codes with the evidence of several contexts, weighed in 65536ths by
    /// how well each has done. `slow` says how slowly the weights change.
    #[inline]
    fn blend<const N: usize>(&mut self, bits: &mut [Bit], at: [usize; N], weights: &mut [i32; N], slow: u32, bit: bool) -> bool {
        let evidence = at.map(|i| i32::from(EVIDENCE[(i32::from(bits[i][0]) + 0x8000) as usize >> 4]));
        let sum: i64 = evidence.iter().zip(weights.iter()).map(|(&e, &w)| i64::from(e) * i64::from(w)).sum();
        let odds = squash((sum >> 16).clamp(-2047, 2047) as i32);
        let bit = self.code(odds.clamp(32, 0xFFFF - 32) as u32, bit);
        let error = (i32::from(bit) << 16) - odds;
        for (weight, e) in weights.iter_mut().zip(evidence) {
            *weight += e * error + (1 << (slow - 1)) >> slow;
        }
        for i in at {
            learn(&mut bits[i], bit);
        }
        bit
    }

    /// `bits` bits, the odds of each following from those before it.
    #[inline]
    fn tree(&mut self, odds: &mut [Bit], bits: u32, v: u32) -> u32 {
        let mut node = 1;
        for i in (0..bits).rev() {
            node = node << 1 | usize::from(self.bit(&mut odds[node], v >> i & 1 == 1));
        }
        node as u32 - (1 << bits)
    }
}

/// Numbers that each follow as a step from the one before, from -1 on. No
/// step can be 0.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Steps {
    back: Bit,
    length: [Bit; 16],
    low: [Bit; 16],
    last: i32,
}

impl Default for Steps {
    fn default() -> Self {
        Self { back: Bit::default(), length: Default::default(), low: Default::default(), last: -1 }
    }
}

impl Steps {
    /// Starts another list with what is known about steps.
    pub fn again(&mut self) {
        self.last = -1;
    }

    /// The next number.
    pub fn next<C: Coder>(&mut self, c: &mut C, number: usize) -> usize {
        let step = number as i32 - self.last;
        assert!(!C::WRITES || step != 0, "{number} twice");
        let back = c.bit(&mut self.back, step < 0);
        let size = step.unsigned_abs().max(1);
        let mut n = 0;
        while n < 16 && c.bit(&mut self.length[n], n < size.ilog2() as usize) {
            n += 1;
        }
        let mut out = 1;
        for i in (0..n).rev() {
            out = out << 1 | i32::from(c.bit(&mut self.low[i], size >> i & 1 == 1));
        }
        self.last += if back { -out } else { out };
        self.last as usize
    }
}

const TOP: u32 = 1 << 24;

/// A range coder with carries. Its first byte would always be zero, so it
/// leaves that out, and zeros at the end too.
pub(crate) struct Writer {
    out: Vec<u8>,
    low: u64,
    range: u32,
    /// The last byte, which a carry can still change, and how many 0xFF
    /// bytes follow it.
    held: Option<u8>,
    full: usize,
}

impl Writer {
    pub fn new() -> Self {
        Self { out: Vec::new(), low: 0, range: u32::MAX, held: None, full: 0 }
    }

    #[cold]
    fn shift(&mut self) {
        if self.low < 0xFF00_0000 || self.low > u64::from(u32::MAX) {
            let carry = (self.low >> 32) as u8;
            self.out.extend(self.held.map(|held| held.wrapping_add(carry)));
            self.out.extend(std::iter::repeat_n(0xFFu8.wrapping_add(carry), std::mem::take(&mut self.full)));
            self.held = Some((self.low >> 24) as u8);
        } else {
            self.full += 1;
        }
        self.low = (self.low & 0x00FF_FFFF) << 8;
    }

    /// The bytes so far, with the most that `finish` adds.
    pub fn size(&self) -> usize {
        self.out.len() + self.full + 5
    }

    pub fn finish(mut self) -> Vec<u8> {
        // The roundest number that is left in the range.
        let end = |bits: u32| (self.low + (1 << bits) - 1) >> bits << bits;
        self.low = [24, 16, 8, 0].map(end).into_iter().find(|end| end - self.low < u64::from(self.range)).unwrap();
        for _ in 0..5 {
            self.shift();
        }
        let len = self.out.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
        self.out.truncate(len);
        self.out
    }
}

impl Coder for Writer {
    const WRITES: bool = true;
    #[inline]
    fn code(&mut self, odds: u32, bit: bool) -> bool {
        let bound = (self.range >> 16) * odds;
        if bit {
            self.range = bound;
        } else {
            self.low += u64::from(bound);
            self.range -= bound;
        }
        while self.range < TOP {
            self.range <<= 8;
            self.shift();
        }
        bit
    }
}

pub(crate) struct Reader<'a> {
    input: &'a [u8],
    at: usize,
    code: u32,
    range: u32,
}

impl<'a> Reader<'a> {
    pub fn new(input: &'a [u8]) -> Self {
        let mut reader = Self { input, at: 0, code: 0, range: u32::MAX };
        (0..4).for_each(|_| reader.shift());
        reader
    }

    /// Whether the last bit took all of the input.
    pub fn done(&self) -> bool {
        self.at >= self.input.len()
    }

    fn shift(&mut self) {
        self.code = self.code << 8 | u32::from(self.input.get(self.at).copied().unwrap_or(0));
        self.at += 1;
    }
}

impl Coder for Reader<'_> {
    const WRITES: bool = false;
    #[inline]
    fn code(&mut self, odds: u32, _: bool) -> bool {
        let bound = (self.range >> 16) * odds;
        let bit = self.code < bound;
        if bit {
            self.range = bound;
        } else {
            self.code -= bound;
            self.range -= bound;
        }
        while self.range < TOP {
            self.range <<= 8;
            self.shift();
        }
        bit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carries_reach_back_through_full_bytes() {
        // Likely bits push `low` up against carries again and again.
        let mut out = Writer::new();
        let bits: Vec<_> = (0..40_000).map(|i| ((i as u32).wrapping_mul(0x9E37_79B1) >> 7) % 97 == 0).collect();
        let mut odds = [Bit::default(); 3];
        for (i, &bit) in bits.iter().enumerate() {
            out.bit(&mut odds[i % 3], bit);
        }
        let out = out.finish();
        let mut reader = Reader::new(&out);
        let mut odds = [Bit::default(); 3];
        for (i, &bit) in bits.iter().enumerate() {
            assert_eq!(reader.bit(&mut odds[i % 3], false), bit, "{i}");
        }
        assert!(reader.done() && reader.at <= out.len() + 5);
    }

    #[test]
    fn evidence_and_odds_turn_into_each_other() {
        for x in -2047..2047 {
            assert!(squash(x) <= squash(x + 1), "{x}");
            assert_eq!(squash(-x), 65536 - squash(x));
        }
        assert_eq!((EVIDENCE[0], EVIDENCE[2048], EVIDENCE[4095]), (-2047, 0, 2047));
        for (p, &x) in EVIDENCE.iter().enumerate().skip(2).take(4090) {
            assert!((0..64).contains(&(squash(x.into()) - p as i32 * 16)), "{p} {x}");
        }
    }

    #[test]
    fn a_blend_comes_to_trust_the_context_that_knows() {
        // One context foretells every bit, one is noise and one says nothing.
        let seen: Vec<_> = (0..20_000u32).map(|i| (i.wrapping_mul(0x9E37_79B1) >> 13 & 1 == 1, (i.wrapping_mul(0x85EB_CA77) >> 9 & 1) as usize)).collect();
        let at = |bit: bool, noise: usize| [usize::from(bit), 2 + noise, 4];
        let (mut out, mut bits, mut weights) = (Writer::new(), [Bit::default(); 5], [1 << 14; 3]);
        for &(bit, noise) in &seen {
            out.blend(&mut bits, at(bit, noise), &mut weights, 16, bit);
        }
        let out = out.finish();
        assert!(out.len() < 60 && weights[0] > 2 * weights[1].abs().max(weights[2].abs()), "{} bytes, {weights:?}", out.len());
        let (mut reader, mut bits, mut weights) = (Reader::new(&out), [Bit::default(); 5], [1 << 14; 3]);
        assert!(seen.iter().all(|&(bit, noise)| reader.blend(&mut bits, at(bit, noise), &mut weights, 16, false) == bit));
    }

    #[test]
    fn steps_go_both_ways_and_far() {
        let numbers = [0, 1, 2, 9, 3, 8191, 0, 65535, 65536, 70_000];
        let mut out = Writer::new();
        let mut steps = Steps::default();
        for round in 0..2 {
            for number in numbers {
                assert_eq!(steps.next(&mut out, number), number, "{round}");
            }
            steps.again();
        }
        let out = out.finish();
        let (mut reader, mut steps) = (Reader::new(&out), Steps::default());
        for _ in 0..2 {
            for number in numbers {
                assert_eq!(steps.next(&mut reader, 0), number);
            }
            steps.again();
        }
        assert!(reader.done());
    }
}
