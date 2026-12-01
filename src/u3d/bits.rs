//! The data section of one U3D block (ECMA-363 clause 10, Annex A.3):
//! plain values and arithmetic-coded symbols share one bit stream, bits
//! taken least significant first within each byte. While the coder is in
//! its initial state (it returns there after every uncompressed byte and
//! leaves it once a compressed symbol narrows the interval) an
//! uncompressed value is just the next bits. Contexts at most `STATIC_FULL`
//! adapt (a histogram each, reset with every block); above, `context -
//! STATIC_FULL` equally likely symbols; from `MAX_RANGE` up, nothing is
//! compressed. A port of Caly.Rendering.Scene3D's `U3DBitReader` and
//! `U3DContexts` (MIT), which follow the reference decoder: shared
//! leading bits and underflow bits are counted at once rather than a bit
//! at a time, and the histograms keep a Fenwick tree for their running
//! totals.

use super::{Error, Result};

/// The context of uncompressed bytes.
pub const CONTEXT8: u32 = 0;
/// Contexts above are static: `context - STATIC_FULL` symbols.
pub const STATIC_FULL: u32 = 0x400;
/// Contexts from here up are not compressed at all.
pub const MAX_RANGE: u32 = STATIC_FULL + 0x3FFF;

/// Bits a stream may be read past its data (look-ahead and flush).
const SLACK_BITS: u64 = 32;

const ELEPHANT: u32 = 0x1FFF;
const MAX_SYMBOL_IN_HISTOGRAM: u32 = 0xFFFF;
const MIN_HISTOGRAM: usize = 32;

/// How often each symbol of a dynamic context has occurred.
#[derive(Default)]
struct Histogram {
    count: Vec<u16>,
    /// `tree[i]`, `i` from 1: the sum of the `i & -i` counts ending with the i-th.
    tree: Vec<u32>,
    total: u32,
}

impl Histogram {
    fn grow(&mut self, needed: usize) {
        let length = needed.max(MIN_HISTOGRAM).max(self.count.len() * 2);
        self.count.resize(length, 0);
        self.rebuild();
    }

    fn rebuild(&mut self) {
        let length = self.count.len();
        self.tree.clear();
        self.tree.resize(length + 1, 0);
        for i in 1..=length {
            self.tree[i] = u32::from(self.count[i - 1]);
        }
        for i in 1..=length {
            let parent = i + (i & i.wrapping_neg());
            if parent <= length {
                self.tree[parent] += self.tree[i];
            }
        }
    }
}

/// The adaptive histograms of one block's dynamic contexts.
pub struct Contexts {
    histograms: Vec<Option<Histogram>>,
    used: Vec<usize>,
}

impl Default for Contexts {
    fn default() -> Contexts {
        Contexts { histograms: (0..=STATIC_FULL).map(|_| None).collect(), used: Vec::new() }
    }
}

/// Following the reference decoder, `STATIC_FULL` itself (a static range of
/// no symbols) is dynamic.
fn is_dynamic(context: u32) -> bool {
    context <= STATIC_FULL && context != CONTEXT8
}

impl Contexts {
    /// Forgets every histogram.
    pub fn reset(&mut self) {
        for &c in &self.used {
            self.histograms[c] = None;
        }
        self.used.clear();
    }

    fn add_symbol(&mut self, context: u32, symbol: u32) {
        if !is_dynamic(context) || symbol > MAX_SYMBOL_IN_HISTOGRAM {
            return;
        }
        let symbol = symbol as usize;
        let slot = &mut self.histograms[context as usize];
        let h = match slot {
            Some(h) => {
                if symbol >= h.count.len() {
                    h.grow(symbol + 1);
                }
                h
            }
            None => {
                // A new context holds only the escape symbol.
                self.used.push(context as usize);
                let mut h = Histogram::default();
                h.count.resize((symbol + 1).max(MIN_HISTOGRAM), 0);
                h.count[0] = 1;
                h.total = 1;
                h.rebuild();
                slot.insert(h)
            }
        };
        if h.total >= ELEPHANT {
            // Halved, so that the totals stay within 16 bits and the model keeps adapting.
            let mut total = 0u32;
            for c in &mut h.count {
                *c >>= 1;
                total += u32::from(*c);
            }
            h.count[0] += 1;
            h.total = total + 1;
            h.rebuild();
        }
        h.count[symbol] += 1;
        h.total += 1;
        let length = h.count.len();
        let mut i = symbol + 1;
        while i <= length {
            h.tree[i] += 1;
            i += i & i.wrapping_neg();
        }
    }

    fn total(&self, context: u32) -> u32 {
        self.histograms[context as usize].as_ref().map_or(1, |h| h.total)
    }

    fn frequency(&self, context: u32, symbol: u32) -> u32 {
        match &self.histograms[context as usize] {
            Some(h) if (symbol as usize) < h.count.len() => u32::from(h.count[symbol as usize]),
            Some(_) => 0,
            None => u32::from(symbol == 0),
        }
    }

    /// How often the symbols below `symbol` have occurred.
    fn cumulative(&self, context: u32, symbol: u32) -> u32 {
        let Some(h) = &self.histograms[context as usize] else { return 0 };
        if symbol as usize >= h.count.len() {
            return h.total;
        }
        let mut below = 0;
        let mut i = symbol as usize;
        while i > 0 {
            below += h.tree[i];
            i -= i & i.wrapping_neg();
        }
        below
    }

    /// The last symbol below which no more than `frequency` occurrences lie.
    fn symbol_of(&self, context: u32, frequency: u32) -> u32 {
        let Some(h) = &self.histograms[context as usize] else { return 0 };
        if frequency == 0 || h.total < frequency {
            return 0;
        }
        let length = h.count.len();
        let (mut position, mut remaining) = (0usize, frequency);
        let mut step = (length + 1).next_power_of_two() >> 1;
        while step > 0 {
            let next = position + step;
            if next <= length && h.tree[next] <= remaining {
                position = next;
                remaining -= h.tree[next];
            }
            step >>= 1;
        }
        position.min(length - 1) as u32
    }
}

/// A reader over one block's data.
pub struct Bits<'a> {
    data: &'a [u8],
    contexts: &'a mut Contexts,
    no_compression: bool,
    bit_length: u64,
    position: u64,
    high: u32,
    low: u32,
    underflow: u32,
}

fn truncated() -> Error {
    Error::Truncated("a U3D block ends before its content".into())
}

fn corrupt() -> Error {
    Error::Invalid("a U3D block holds corrupt arithmetic-coded data".into())
}

fn reverse8(v: u32) -> u32 {
    (v as u8).reverse_bits() as u32
}

fn reverse16(v: u32) -> u32 {
    (v as u16).reverse_bits() as u32
}

impl<'a> Bits<'a> {
    /// Starts with fresh contexts.
    pub fn new(data: &'a [u8], contexts: &'a mut Contexts, no_compression: bool) -> Bits<'a> {
        contexts.reset();
        Bits { data, contexts, no_compression, bit_length: data.len() as u64 * 8, position: 0, high: 0xFFFF, low: 0, underflow: 0 }
    }

    /// Whole bytes not consumed yet.
    pub fn remaining_bytes(&self) -> u64 {
        self.bit_length.saturating_sub(self.position) >> 3
    }

    fn direct(&self) -> bool {
        self.high == 0xFFFF && self.low == 0 && self.underflow == 0
    }

    /// `count` bits (at most 32) from `at`, the first in the lowest place;
    /// past the data, zeros.
    fn peek(&self, at: u64, count: u32) -> u32 {
        let byte = (at >> 3) as usize;
        let shift = (at & 7) as u32;
        let mut window = 0u64;
        for i in 0..8 {
            if let Some(&b) = self.data.get(byte + i) {
                window |= u64::from(b) << (i * 8);
            }
        }
        let mask = if count == 32 { 0xFFFF_FFFF } else { (1u64 << count) - 1 };
        ((window >> shift) & mask) as u32
    }

    fn take(&mut self, count: u32) -> Result<u32> {
        if self.position + u64::from(count) > self.bit_length {
            return Err(truncated());
        }
        let v = self.peek(self.position, count);
        self.position += u64::from(count);
        Ok(v)
    }

    pub fn u8(&mut self) -> Result<u8> {
        if self.direct() {
            return Ok(self.take(8)? as u8);
        }
        let symbol = self.symbol(CONTEXT8)? - 1;
        Ok(reverse8(symbol) as u8)
    }

    pub fn u16(&mut self) -> Result<u16> {
        if self.direct() {
            return Ok(self.take(16)? as u16);
        }
        let low = u16::from(self.u8()?);
        Ok(low | (u16::from(self.u8()?) << 8))
    }

    pub fn u32(&mut self) -> Result<u32> {
        if self.direct() {
            return self.take(32);
        }
        let low = u32::from(self.u16()?);
        Ok(low | (u32::from(self.u16()?) << 16))
    }

    pub fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_bits(self.u32()?))
    }

    pub fn f32s(&mut self, out: &mut [f32]) -> Result<()> {
        for v in out {
            *v = self.f32()?;
        }
        Ok(())
    }

    /// A 16-bit byte count and UTF-8 bytes.
    pub fn string(&mut self) -> Result<String> {
        let length = self.u16()? as usize;
        let mut bytes = Vec::with_capacity(length);
        for _ in 0..length {
            bytes.push(self.u8()?);
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    pub fn compressed_u32(&mut self, context: u32) -> Result<u32> {
        if self.no_compression || context == CONTEXT8 || context >= MAX_RANGE {
            return self.u32();
        }
        let symbol = self.symbol(context)?;
        if symbol != 0 {
            return Ok(symbol - 1);
        }
        // The escape: the value follows uncompressed and joins the histogram.
        let value = self.u32()?;
        self.contexts.add_symbol(context, value.wrapping_add(1));
        Ok(value)
    }

    pub fn compressed_u16(&mut self, context: u32) -> Result<u16> {
        if self.no_compression || context == CONTEXT8 || context >= MAX_RANGE {
            return self.u16();
        }
        let symbol = self.symbol(context)?;
        if symbol != 0 {
            return Ok((symbol - 1) as u16);
        }
        let value = self.u16()?;
        self.contexts.add_symbol(context, u32::from(value) + 1);
        Ok(value)
    }

    pub fn compressed_u8(&mut self, context: u32) -> Result<u8> {
        if self.no_compression || context == CONTEXT8 || context >= MAX_RANGE {
            return self.u8();
        }
        let symbol = self.symbol(context)?;
        if symbol != 0 {
            return Ok((symbol - 1) as u8);
        }
        let value = self.u8()?;
        self.contexts.add_symbol(context, u32::from(value) + 1);
        Ok(value)
    }

    /// One symbol: 0 is a dynamic context's escape; a static context of N
    /// symbols gives 1..=N, the byte context 1..=256.
    fn symbol(&mut self, context: u32) -> Result<u32> {
        // The 16-bit code word: the next bit, then, past the underflow bits, the fifteen after.
        let mut code = self.peek(self.position, 1) << 15;
        code |= reverse16(self.peek(self.position + 1 + u64::from(self.underflow), 15)) >> 1;
        let (mut low, mut high) = (self.low, self.high);
        let range = high + 1 - low;
        if range == 0 || code < low || code > high {
            return Err(corrupt());
        }
        let dynamic = is_dynamic(context);
        let total = if dynamic {
            self.contexts.total(context)
        } else if context == CONTEXT8 {
            256
        } else {
            context - STATIC_FULL
        };
        let code_cumulative = (total * (1 + code - low) - 1) / range;
        let (symbol, cumulative, frequency) = if dynamic {
            let symbol = self.contexts.symbol_of(context, code_cumulative);
            let cumulative = self.contexts.cumulative(context, symbol);
            let frequency = self.contexts.frequency(context, symbol);
            if frequency == 0 {
                return Err(corrupt());
            }
            (symbol, cumulative, frequency)
        } else {
            // Equally likely symbols: the cumulative frequency is the symbol itself.
            (code_cumulative + 1, code_cumulative, 1)
        };
        high = low.wrapping_sub(1).wrapping_add(range * (cumulative + frequency) / total);
        low += range * cumulative / total;
        if dynamic {
            self.contexts.add_symbol(context, symbol);
        }
        // Shift out the leading bits the ends now share: zeros come in under
        // low, ones under high (equal ends share all sixteen).
        let mut bit_count = (((low ^ high) << 16) | 0x8000).leading_zeros();
        low = (low << bit_count) & 0xFFFF;
        high = ((high << bit_count) | ((1 << bit_count) - 1)) & 0xFFFF;
        let (saved_low, saved_high) = (0x8000 & low, 0x8000 & high);
        if bit_count > 0 {
            bit_count += self.underflow;
            self.underflow = 0;
        }
        // Underflow: the ends straddle the middle (low 01…, high 10…); every
        // further place where low has a one and high a zero is dropped.
        let underflow = (!((low & !high) << 17)).leading_zeros();
        low = ((low & 0x7FFF) << underflow) & 0x7FFF;
        high = (((high & 0x7FFF) << underflow) | ((1 << underflow) - 1)) & 0x7FFF;
        self.underflow += underflow;
        self.low = low | saved_low;
        self.high = high | saved_high;
        self.position += u64::from(bit_count);
        if self.position > self.bit_length + SLACK_BITS {
            return Err(truncated());
        }
        Ok(symbol)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_values_are_read_least_significant_bit_first() {
        let data = [0x34, 0x12, 0x78, 0x56, 0x00, 0x00, 0x80, 0x3F, 2, 0, b'h', b'i'];
        let mut contexts = Contexts::default();
        let mut r = Bits::new(&data, &mut contexts, false);
        assert_eq!(r.u16().unwrap(), 0x1234);
        assert_eq!(r.u16().unwrap(), 0x5678);
        assert_eq!(r.f32().unwrap(), 1.0);
        assert_eq!(r.string().unwrap(), "hi");
        assert!(r.u8().is_err());
    }

    #[test]
    fn a_histogram_counts_and_finds_its_symbols() {
        let mut c = Contexts::default();
        for s in [3, 3, 5, 1] {
            c.add_symbol(7, s);
        }
        // Escape 1, symbol 1 once, 3 twice, 5 once.
        assert_eq!(c.total(7), 5);
        assert_eq!(c.cumulative(7, 3), 2);
        assert_eq!(c.frequency(7, 3), 2);
        assert_eq!(c.symbol_of(7, 0), 0);
        assert_eq!(c.symbol_of(7, 1), 1);
        assert_eq!(c.symbol_of(7, 3), 3);
        assert_eq!(c.symbol_of(7, 4), 5);
        // A symbol far past the length grows the histogram.
        c.add_symbol(7, 1000);
        assert_eq!(c.cumulative(7, 1000), 5);
        assert_eq!(c.symbol_of(7, 5), 1000);
        c.reset();
        assert_eq!(c.total(7), 1);
    }
}
