//! The bit stream of a PRC section: most significant bit first, nothing
//! aligned, every value in one of the format's own encodings; an entity
//! has no length, its extent is known only by reading it, so every read
//! checks the end of the data. The encodings and the double table follow
//! prc-rs (MIT) as Caly.Rendering.Scene3D (MIT) ported them; see
//! THIRD_PARTY_LICENSES.md.

use super::double_table::{CODES, VALUES};
use super::{Error, Result, Vec3};

#[derive(Clone)]
pub struct BitReader<'a> {
    data: &'a [u8],
    pos: u64,
    /// The longest string built; a longer one fails the read.
    pub max_string: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> BitReader<'a> {
        BitReader { data, pos: 0, max_string: 1 << 20 }
    }

    pub fn position(&self) -> u64 {
        self.pos
    }

    pub fn bit_len(&self) -> u64 {
        self.data.len() as u64 * 8
    }

    pub fn bits_left(&self) -> u64 {
        self.bit_len() - self.pos
    }

    /// Back to a position, to read again what was peeked.
    pub fn seek(&mut self, pos: u64) -> Result<()> {
        if pos > self.bit_len() {
            return Err(truncated());
        }
        self.pos = pos;
        Ok(())
    }

    #[inline]
    pub fn bool(&mut self) -> Result<bool> {
        let index = (self.pos >> 3) as usize;
        let Some(&byte) = self.data.get(index) else { return Err(truncated()) };
        let bit = (byte >> (7 - (self.pos & 7))) & 1;
        self.pos += 1;
        Ok(bit != 0)
    }

    /// Up to 32 bits as an unsigned number, the first bit most significant.
    #[inline]
    pub fn bits(&mut self, count: u32) -> Result<u32> {
        if count == 0 {
            return Ok(0);
        }
        if count > 32 || self.bits_left() < u64::from(count) {
            return Err(truncated());
        }
        let index = (self.pos >> 3) as usize;
        let offset = (self.pos & 7) as u32;
        let window = match self.data.get(index..index + 8) {
            Some(b) => u64::from_be_bytes(b.try_into().expect("eight bytes")),
            None => {
                let mut w = 0u64;
                for (i, &b) in self.data[index..].iter().enumerate() {
                    w |= u64::from(b) << (56 - 8 * i);
                }
                w
            }
        };
        self.pos += u64::from(count);
        Ok(((window << offset) >> (64 - count)) as u32)
    }

    /// The format's unsigned integer: up to four bytes, least significant
    /// first, each announced by a set bit; a clear bit ends it.
    pub fn unsigned(&mut self) -> Result<u32> {
        let mut value = 0u32;
        let mut i = 0;
        while self.bool()? && i < 4 {
            value |= self.bits(8)? << (8 * i);
            i += 1;
        }
        Ok(value)
    }

    /// The format's signed integer: as the unsigned one, sign-extended
    /// from its last byte.
    pub fn integer(&mut self) -> Result<i32> {
        let mut value = 0i32;
        let mut count = 0;
        while self.bool()? {
            if count == 4 {
                return Err(Error::Invalid("a PRC integer has more than four bytes".into()));
            }
            value |= (self.bits(8)? as i32) << (8 * count);
            count += 1;
        }
        if count > 0 && count < 4 {
            let shift = (4 - count) * 8;
            value = (value << shift) >> shift;
        }
        Ok(value)
    }

    pub fn character(&mut self) -> Result<i8> {
        Ok(self.bits(8)? as u8 as i8)
    }

    pub fn unsigned_character(&mut self) -> Result<u8> {
        Ok(self.bits(8)? as u8)
    }

    pub fn unsigned_short(&mut self) -> Result<u16> {
        let low = self.bits(8)?;
        Ok((low | (self.bits(8)? << 8)) as u16)
    }

    /// A single-precision number stored as its four bytes, least
    /// significant first.
    pub fn float_as_bytes(&mut self) -> Result<f32> {
        Ok(f32::from_bits(self.bits(32)?.swap_bytes()))
    }

    /// A number of the given width, first bit most significant.
    pub fn unsigned_vbn(&mut self, bits: u32) -> Result<u32> {
        if bits > 32 {
            return Err(Error::Invalid(format!("a PRC value claims {bits} bits")));
        }
        self.bits(bits)
    }

    /// A sign bit, then the magnitude in one bit fewer than the width.
    pub fn integer_vbn(&mut self, bits: u32) -> Result<i32> {
        if bits > 32 {
            return Err(Error::Invalid(format!("a PRC value claims {bits} bits")));
        }
        let negative = self.bool()?;
        let magnitude = if bits <= 1 { 0 } else { self.bits(bits - 1)? };
        Ok(if negative { (magnitude as i32).wrapping_neg() } else { magnitude as i32 })
    }

    /// A compressed entity type: a flag; for a curve two bits (line 0,
    /// circle 1, B-spline 2, or 3 and two more bits: ellipse 12,
    /// composite 13); for anything else four bits (0–14).
    pub fn compressed_entity_type(&mut self) -> Result<(bool, u8)> {
        if !self.bool()? {
            let face = self.bits(4)?;
            if face > 14 {
                return Err(Error::Invalid(format!("a compressed PRC face type of {face}")));
            }
            return Ok((false, face as u8));
        }
        let curve = self.bits(2)?;
        if curve < 3 {
            return Ok((true, curve as u8));
        }
        match self.bits(2)? {
            0 => Ok((true, 12)),
            1 => Ok((true, 13)),
            rare => Err(Error::Invalid(format!("a compressed PRC curve type of 3/{rare}"))),
        }
    }

    /// A sign bit, then for a width over one bit the magnitude in `bits` −
    /// 1 bits, in multiples of `tolerance`; the width is 1 to 32.
    pub fn double_vbn(&mut self, bits: u32, tolerance: f64) -> Result<f64> {
        if bits == 0 || bits > 32 {
            return Err(Error::Invalid(format!("a PRC value claims {bits} bits")));
        }
        let negative = self.bool()?;
        if bits == 1 {
            return Ok(if negative { -0.0 } else { 0.0 });
        }
        let magnitude = f64::from(self.bits(bits - 1)?) * tolerance;
        Ok(if negative { -magnitude } else { magnitude })
    }

    pub fn point_vbn(&mut self, bits: u32, tolerance: f64) -> Result<Vec3> {
        let x = self.double_vbn(bits, tolerance)?;
        let y = self.double_vbn(bits, tolerance)?;
        let z = self.double_vbn(bits, tolerance)?;
        Ok([x, y, z])
    }

    /// A compressed point: six bits of width; none, the origin; up to 30,
    /// three numbers of that width at `tolerance`; more, three plain
    /// doubles (PDF Association issue #706).
    pub fn compressed_point(&mut self, tolerance: f64) -> Result<Vec3> {
        if tolerance.is_nan() || tolerance <= 0.0 || tolerance.is_infinite() {
            return Err(Error::Invalid("a compressed PRC body has a tolerance that is not a positive number".into()));
        }
        let width = self.bits(6)?;
        if width == 0 {
            return Ok([0.0; 3]);
        }
        if width <= 30 {
            return self.point_vbn(width, tolerance);
        }
        Ok([self.double()?, self.double()?, self.double()?])
    }

    /// Five bits of width, then a number of that width.
    pub fn bits_then_unsigned(&mut self) -> Result<u32> {
        let width = self.bits(5)?;
        self.bits(width)
    }

    /// A string: a bit saying whether there is one, then its length in
    /// bytes and the bytes; UTF-8, else read as Latin-1, as older writers
    /// wrote it.
    pub fn string(&mut self) -> Result<String> {
        if !self.bool()? {
            return Ok(String::new());
        }
        let len = self.length(8)?;
        if len == 0 {
            return Ok(String::new());
        }
        if len > self.max_string {
            return Err(Error::Limit(format!("a name in the PRC file is {len} bytes long")));
        }
        let mut bytes = vec![0u8; len];
        self.bytes(&mut bytes)?;
        Ok(match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(e) => e.into_bytes().iter().map(|&b| b as char).collect(),
        })
    }

    pub fn skip_string(&mut self) -> Result<()> {
        if self.bool()? {
            let len = self.length(8)? as u64;
            self.skip(len * 8)?;
        }
        Ok(())
    }

    /// User data: a bit count, then that many bits; never interpreted.
    pub fn skip_user_data(&mut self) -> Result<()> {
        let bits = u64::from(self.unsigned()?);
        self.skip(bits)
    }

    pub fn skip(&mut self, bits: u64) -> Result<()> {
        if self.bits_left() < bits {
            return Err(truncated());
        }
        self.pos += bits;
        Ok(())
    }

    /// Whole bytes at any bit offset.
    pub fn bytes(&mut self, out: &mut [u8]) -> Result<()> {
        if self.bits_left() < out.len() as u64 * 8 {
            return Err(truncated());
        }
        if self.pos & 7 == 0 {
            let start = (self.pos >> 3) as usize;
            out.copy_from_slice(&self.data[start..start + out.len()]);
            self.pos += out.len() as u64 * 8;
            return Ok(());
        }
        for b in out.iter_mut() {
            *b = self.bits(8)? as u8;
        }
        Ok(())
    }

    /// A count of things that each take at least `min_bits` bits, refused
    /// when the rest of the data could not hold them: nothing is
    /// allocated on a count alone.
    pub fn length(&mut self, min_bits: u32) -> Result<usize> {
        let count = self.unsigned()?;
        if count > i32::MAX as u32 || u64::from(count) * u64::from(min_bits) > self.bits_left() {
            return Err(Error::Truncated(format!("a PRC array of {count} entries does not fit in the {} bits left", self.bits_left())));
        }
        Ok(count as usize)
    }

    /// The PRC encoding of doubles: a prefix code of up to 22 bits names
    /// a whole frequent value or an exponent; after an exponent come the
    /// sign and optionally the mantissa, byte by byte from the most
    /// significant, each given or copied from one before it.
    pub fn double(&mut self) -> Result<f64> {
        let tree = double_tree();
        let mut node = 0usize;
        let mut entry = None;
        for _ in 0..MAX_DOUBLE_CODE {
            let next = tree[node * 2 + usize::from(self.bool()?)];
            if next < 0 {
                entry = Some((!next) as usize);
                break;
            }
            if next == 0 {
                break;
            }
            node = next as usize;
        }
        let Some(entry) = entry else { return Err(Error::Invalid("a PRC double starts with no known code".into())) };
        let code = CODES[entry];
        let mut bits = VALUES[entry];
        let is_exponent = code & 0x8000_0000 != 0;
        // The two-bit code 01 is zero, complete as it is.
        if !is_exponent && code & 0x1FFF_FFFF == (2 << 24) | 1 {
            return Ok(f64::from_bits(bits));
        }
        if self.bool()? {
            bits |= 0x8000_0000_0000_0000;
        } else {
            bits &= 0x7FFF_FFFF_FFFF_FFFF;
        }
        if !is_exponent || !self.bool()? {
            return Ok(f64::from_bits(bits));
        }
        // The mantissa: its top four bits, then bytes 5 down to 0.
        let mut bytes = bits.to_le_bytes();
        bytes[6] |= self.bits(4)? as u8;
        let mut last = 0i32;
        let mut current = 5i32;
        while current >= last {
            if self.bool()? {
                bytes[current as usize] = self.bits(8)? as u8;
            } else {
                let offset = self.bits(3)? as i32;
                if offset == 0 {
                    // Every remaining byte repeats the one before.
                    let repeated = bytes[current as usize + 1];
                    while current >= last {
                        bytes[current as usize] = repeated;
                        current -= 1;
                    }
                    break;
                }
                if offset == 6 {
                    // As above, but the last byte is given.
                    let repeated = bytes[current as usize + 1];
                    last += 1;
                    while current >= last {
                        bytes[current as usize] = repeated;
                        current -= 1;
                    }
                    bytes[current as usize] = self.bits(8)? as u8;
                    break;
                }
                if current + offset >= 8 {
                    return Err(Error::Invalid("a PRC double copies a byte from outside itself".into()));
                }
                bytes[current as usize] = bytes[(current + offset) as usize];
            }
            current -= 1;
        }
        Ok(f64::from_le_bytes(bytes))
    }
}

fn truncated() -> Error {
    Error::Truncated("the PRC data ends inside a value".into())
}

const MAX_DOUBLE_CODE: usize = 22;

/// The double encoding's prefix code as a binary tree in an array: for
/// node n, `[2n]` and `[2n + 1]` are where a 0 and a 1 lead; a value ≥ 0
/// is the next node, < 0 is `!entry`.
fn double_tree() -> &'static [i32] {
    static TREE: std::sync::OnceLock<Vec<i32>> = std::sync::OnceLock::new();
    TREE.get_or_init(|| {
        let mut tree = vec![0i32, 0];
        for (entry, &c) in CODES.iter().enumerate() {
            let length = (c >> 24) & 0x1F;
            let code = c & 0x3F_FFFF;
            let mut node = 0usize;
            for bit in (0..length).rev() {
                let slot = node * 2 + ((code >> bit) & 1) as usize;
                if tree[slot] < 0 {
                    // A shorter code already ends here; it is found first.
                    break;
                }
                if bit == 0 {
                    tree[slot] = !(entry as i32);
                } else {
                    if tree[slot] == 0 {
                        tree[slot] = (tree.len() / 2) as i32;
                        tree.extend_from_slice(&[0, 0]);
                    }
                    node = tree[slot] as usize;
                }
            }
        }
        tree
    })
}

/// The most elements of an array whose table has a single code of no
/// length: they take no bits, so nothing else bounds their number.
const MAX_FREE_ELEMENTS: u32 = 1 << 24;

/// The compressed arrays of PRC: small integers stored plainly or
/// Huffman-coded (a block of 32-bit words read as a bit stream of its
/// own, least significant bit first: the table, the count, the codes).
/// `has_bit`: a bit in the stream says whether it is coded, else
/// `coded_by_default`; `wide`: a plain element takes two bytes.
pub fn read_elements(r: &mut BitReader, has_bit: bool, bits_per_element: u32, coded_by_default: bool, sign_extend: bool, wide: bool) -> Result<Vec<i16>> {
    let coded = if has_bit { r.bool()? } else { coded_by_default };
    if !coded {
        let count = r.length(if wide { 16 } else { 8 })?;
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            out.push(if wide { r.unsigned_short()? as i16 } else { r.bits(8)? as u8 as i8 as i16 });
        }
        return Ok(out);
    }
    let words = r.length(32)?;
    if words == 0 {
        return Ok(Vec::new());
    }
    let mut block = vec![0u8; words * 4];
    r.bytes(&mut block)?;
    let in_last = r.unsigned()?;
    if in_last > 32 {
        return Err(Error::Invalid("a PRC Huffman block uses more than 32 bits of its last word".into()));
    }
    let total = block.len() as u64 * 8 - 32 + u64::from(in_last);
    huffman_decode(&block, total, bits_per_element, sign_extend)
}

/// Past such an array.
pub fn skip_elements(r: &mut BitReader, has_bit: bool, coded_by_default: bool, wide: bool) -> Result<()> {
    let coded = if has_bit { r.bool()? } else { coded_by_default };
    if !coded {
        let count = r.length(if wide { 16 } else { 8 })? as u64;
        return r.skip(count * if wide { 16 } else { 8 });
    }
    let words = r.length(32)? as u64;
    if words == 0 {
        return Ok(());
    }
    r.skip(words * 32)?;
    if r.unsigned()? > 32 {
        return Err(Error::Invalid("a PRC Huffman block uses more than 32 bits of its last word".into()));
    }
    Ok(())
}

fn width(w: i32) -> Result<u32> {
    if !(0..=32).contains(&w) {
        return Err(Error::Invalid(format!("a PRC compressed array gives a value {w} bits")));
    }
    Ok(w as u32)
}

/// A compressed array of integers: the width of each as a coded array of
/// 6-bit values, then each as a sign bit and its magnitude.
pub fn integer_array(r: &mut BitReader) -> Result<Vec<i32>> {
    let widths = read_elements(r, true, 6, true, true, false)?;
    let mut out = Vec::with_capacity(widths.len());
    for w in widths {
        out.push(r.integer_vbn(width(i32::from(w))?)?);
    }
    Ok(out)
}

/// A compressed array of indices: widths and values both stored as
/// differences from one to the next.
pub fn indice_array(r: &mut BitReader, has_bit: bool, coded_by_default: bool) -> Result<Vec<i32>> {
    let steps = read_elements(r, has_bit, 6, coded_by_default, true, false)?;
    let mut out = Vec::with_capacity(steps.len());
    let mut w = 0i32;
    let mut previous = 0i32;
    for step in steps {
        w += i32::from(step);
        let value = r.integer_vbn(width(w)?)?.wrapping_add(previous);
        if value < 0 {
            return Err(Error::Invalid("a PRC index array holds a negative index".into()));
        }
        out.push(value);
        previous = value;
    }
    Ok(out)
}

/// Bits from the least significant end of each byte.
struct LsbReader<'a> {
    data: &'a [u8],
    pos: u64,
}

impl LsbReader<'_> {
    fn read(&mut self, count: u32) -> Result<u32> {
        if count == 0 {
            return Ok(0);
        }
        if self.data.len() as u64 * 8 - self.pos < u64::from(count) {
            return Err(Error::Truncated("a PRC Huffman block ends inside a value".into()));
        }
        let index = (self.pos >> 3) as usize;
        let offset = (self.pos & 7) as u32;
        let window = match self.data.get(index..index + 8) {
            Some(b) => u64::from_le_bytes(b.try_into().expect("eight bytes")),
            None => {
                let mut w = 0u64;
                for (i, &b) in self.data[index..].iter().enumerate() {
                    w |= u64::from(b) << (8 * i);
                }
                w
            }
        };
        self.pos += u64::from(count);
        let value = window >> offset;
        Ok(if count == 32 { value as u32 } else { (value & ((1u64 << count) - 1)) as u32 })
    }
}

/// A Huffman block: the table (symbol, code length, code), the element
/// count, the codes.
pub fn huffman_decode(block: &[u8], total_bits: u64, bits_per_element: u32, sign_extend: bool) -> Result<Vec<i16>> {
    if !(1..=16).contains(&bits_per_element) {
        return Err(Error::Invalid(format!("a PRC Huffman array has elements of {bits_per_element} bits")));
    }
    let mut bits = LsbReader { data: block, pos: 0 };
    let leaves = bits.read(bits_per_element + 1)? as usize;
    if leaves == 0 {
        return Ok(Vec::new());
    }
    let max_code = bits.read(8)?;
    if !(1..=32).contains(&max_code) {
        return Err(Error::Invalid(format!("a PRC Huffman table has codes of up to {max_code} bits")));
    }
    // The code tree: for node n, [2n] and [2n + 1] are where a 0 and a 1
    // lead; > 0 a node, < 0 `!leaf`, 0 nothing.
    let mut tree: Vec<i32> = vec![0, 0];
    let mut symbols = Vec::with_capacity(leaves.min(1 << 16));
    let mut sole = None;
    for leaf in 0..leaves {
        let raw = bits.read(bits_per_element)?;
        symbols.push(if sign_extend { ((raw << (32 - bits_per_element)) as i32 >> (32 - bits_per_element)) as i16 } else { raw as i16 });
        let length = bits.read(max_code)?;
        if length > 32 {
            return Err(Error::Invalid("a PRC Huffman code is longer than 32 bits".into()));
        }
        if length == 0 {
            // A table of one symbol: every element is that symbol.
            if leaves != 1 {
                return Err(Error::Invalid("a PRC Huffman table has an empty code beside others".into()));
            }
            sole = Some(leaf);
            continue;
        }
        let code = bits.read(length)?;
        let mut node = 0usize;
        for bit in (0..length).rev() {
            let slot = node * 2 + ((code >> bit) & 1) as usize;
            if bit == 0 {
                if tree[slot] != 0 {
                    return Err(Error::Invalid("a PRC Huffman table gives two symbols one code".into()));
                }
                tree[slot] = !(leaf as i32);
            } else {
                if tree[slot] < 0 {
                    return Err(Error::Invalid("a PRC Huffman code continues past another code".into()));
                }
                if tree[slot] == 0 {
                    tree[slot] = (tree.len() / 2) as i32;
                    tree.extend_from_slice(&[0, 0]);
                }
                node = tree[slot] as usize;
            }
        }
    }
    let count = bits.read(32)?;
    let limit = if sole.is_some() { u64::from(MAX_FREE_ELEMENTS) } else { total_bits };
    if u64::from(count) > limit {
        return Err(Error::Invalid(format!("a PRC Huffman array claims {count} elements in a block of {total_bits} bits")));
    }
    if let Some(leaf) = sole {
        return Ok(vec![symbols[leaf]; count as usize]);
    }
    let mut out = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let mut node = 0usize;
        loop {
            let next = tree[node * 2 + bits.read(1)? as usize];
            if next < 0 {
                out.push(symbols[(!next) as usize]);
                break;
            }
            if next == 0 {
                return Err(Error::Invalid("a PRC Huffman array holds a code that is in no table".into()));
            }
            node = next as usize;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes bits most significant first, for the tests.
    struct Writer {
        bytes: Vec<u8>,
        bits: u64,
    }

    impl Writer {
        fn new() -> Writer {
            Writer { bytes: Vec::new(), bits: 0 }
        }

        fn bit(&mut self, b: bool) {
            if self.bits.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if b {
                *self.bytes.last_mut().unwrap() |= 0x80 >> (self.bits % 8);
            }
            self.bits += 1;
        }

        fn bits(&mut self, v: u64, n: u32) {
            for i in (0..n).rev() {
                self.bit((v >> i) & 1 != 0);
            }
        }

        fn unsigned(&mut self, mut v: u32) {
            while v != 0 {
                self.bit(true);
                self.bits(u64::from(v & 0xff), 8);
                v >>= 8;
            }
            self.bit(false);
        }
    }

    #[test]
    fn integers_read() {
        let mut w = Writer::new();
        w.unsigned(0);
        w.unsigned(300);
        w.unsigned(0x1234_5678);
        // -2 as a signed integer: one byte 0xFE, sign-extended.
        w.bit(true);
        w.bits(0xFE, 8);
        w.bit(false);
        w.bits(5, 5);
        w.bits(19, 5);
        let mut r = BitReader::new(&w.bytes);
        assert_eq!(r.unsigned().unwrap(), 0);
        assert_eq!(r.unsigned().unwrap(), 300);
        assert_eq!(r.unsigned().unwrap(), 0x1234_5678);
        assert_eq!(r.integer().unwrap(), -2);
        assert_eq!(r.bits_then_unsigned().unwrap(), 19);
        assert!(r.bits(8).is_err());
    }

    #[test]
    fn doubles_read() {
        // Zero is the two-bit code 01.
        let mut w = Writer::new();
        w.bits(0b01, 2);
        let mut r = BitReader::new(&w.bytes);
        assert_eq!(r.double().unwrap(), 0.0);
        // Every whole-value entry: its code then the sign bit 0 gives its value.
        for (entry, &c) in CODES.iter().enumerate().filter(|(_, c)| **c & 0x8000_0000 == 0).take(200) {
            let length = (c >> 24) & 0x1F;
            let value = f64::from_bits(VALUES[entry] & 0x7FFF_FFFF_FFFF_FFFF);
            let mut w = Writer::new();
            w.bits(u64::from(c & 0x3F_FFFF), length);
            if c & 0x1FFF_FFFF != (2 << 24) | 1 {
                w.bit(false);
            }
            let mut r = BitReader::new(&w.bytes);
            let got = r.double().unwrap();
            assert!(got == value || (got.is_nan() && value.is_nan()), "entry {entry}: {got} != {value}");
        }
        // An exponent with a mantissa: 1.5 is the exponent of 1 with
        // mantissa 0x8000000000000: top four bits 8, byte 5 given as 0,
        // then "repeat the byte before" for the rest.
        let one = 0x3FF0_0000_0000_0000u64;
        let entry = (0..CODES.len()).find(|&i| CODES[i] & 0x8000_0000 != 0 && VALUES[i] & 0x7FFF_FFFF_FFFF_FFFF == one).expect("exponent of 1");
        let c = CODES[entry];
        let mut w = Writer::new();
        w.bits(u64::from(c & 0x3F_FFFF), (c >> 24) & 0x1F);
        w.bit(false); // sign
        w.bit(true); // a mantissa follows
        w.bits(8, 4);
        w.bit(true); // byte 5 given:
        w.bits(0, 8);
        w.bit(false); // byte 4 not given:
        w.bits(0, 3); // it and the rest repeat the one before (0)
        let mut r = BitReader::new(&w.bytes);
        assert_eq!(r.double().unwrap(), 1.5);
    }

    /// prc-rs's test vectors (MIT), as Caly keeps them, when unpacked in
    /// `local/3d/caly-scene3d`.
    #[test]
    #[ignore]
    fn reference_vectors_read_back() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("local/3d/caly-scene3d/Caly.Rendering.Scene3D-master/Caly.Rendering.Scene3D.Tests/TestData/Prc");
        let Ok(ints) = std::fs::read(dir.join("read_ints.bin")) else { return };
        let mut r = BitReader::new(&ints);
        // i unsigned, i and -i signed, i as 32 raw bits with bytes swapped.
        for i in 0u32..66002 {
            assert_eq!(r.unsigned().unwrap(), i);
            assert_eq!(r.integer().unwrap(), i as i32);
            assert_eq!(r.integer().unwrap(), -(i as i32));
            assert_eq!(r.bits(32).unwrap().swap_bytes(), i);
        }
        assert!(r.bits_left() < 8);
        let doubles = std::fs::read(dir.join("read_doubles.bin")).unwrap();
        let mut r = BitReader::new(&doubles);
        for i in 0u32..6002 {
            assert_eq!(r.unsigned().unwrap(), i);
            assert_eq!(r.double().unwrap(), f64::from(i) * 1.15, "{i} * 1.15");
            assert_eq!(r.double().unwrap(), f64::from(i) * -1.11, "{i} * -1.11");
        }
        assert!(r.bits_left() < 8);
    }

    #[test]
    fn huffman_arrays_decode() {
        // A table of two 6-bit symbols, 3 (code 0) and -1 (code 1), and five elements.
        let mut lsb: Vec<bool> = Vec::new();
        let mut put = |v: u32, n: u32| {
            for i in 0..n {
                lsb.push((v >> i) & 1 != 0);
            }
        };
        put(2, 7); // leaves
        put(1, 8); // max code length
        put(3, 6);
        put(1, 1);
        put(0, 1); // symbol 3, length 1, code 0
        put(0x3F, 6);
        put(1, 1);
        put(1, 1); // symbol -1, length 1, code 1
        put(5, 32); // count
        for b in [0, 1, 1, 0, 0] {
            put(b, 1);
        }
        let mut block = vec![0u8; lsb.len().div_ceil(32) * 4];
        for (i, b) in lsb.iter().enumerate() {
            if *b {
                block[i / 8] |= 1 << (i % 8);
            }
        }
        let got = huffman_decode(&block, lsb.len() as u64, 6, true).unwrap();
        assert_eq!(got, vec![3, -1, -1, 3, 3]);
    }
}
