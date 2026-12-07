// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a JPEG Huffman table (ITU T.81 annex C, F.2.2.3): the canonical code of the
//! counts a DHT segment states, as lookups. The first nine bits of a code find it, or find the
//! table of the seven bits that follow — a long code costs a second lookup, not a search (the
//! standard's own AC tables give most of their symbols sixteen bits). A second pair of tables
//! answers a whole AC symbol that is only stepped over — its code, its value bits and how far
//! it advances — which is what a decode at an eighth does with every coefficient but the first.
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below; the JPEG conformance corpus; tests/reject.rs
//!   (`test_reject_bad_huffman_table`)

use super::bits::Bits;
use crate::Error;
use alloc::vec::Vec;

const LOOK_BITS: u32 = 9;
const LOOK_SIZE: usize = 1 << LOOK_BITS;
/// The bits of the longest code after the first nine, and the entries they select among.
const REST_BITS: u32 = 16 - LOOK_BITS;
const REST_SIZE: usize = 1 << REST_BITS;
/// An entry that names a table of the bits that follow.
const LONG: u16 = 0x8000;

#[derive(Clone)]
pub(crate) struct Huff {
    /// Under a code's first nine bits: `len << 8 | symbol`, or `LONG | n` for the `n`th table
    /// of `rest`, or 0 where no code begins so.
    look: [u16; LOOK_SIZE],
    /// Per long prefix, under the seven bits that follow it: `len << 8 | symbol`, or 0.
    rest: Vec<u16>,
    /// An AC symbol stepped over, laid out like `look` and `rest`: `bits << 8 | advance`
    /// (code and value bits; coefficients advanced, 0: end of block).
    step: [u16; LOOK_SIZE],
    step_rest: Vec<u16>,
    /// The largest symbol, for a DC table's bound.
    pub(crate) max_symbol: u8,
}

impl Default for Huff {
    /// A table without a code.
    fn default() -> Self {
        Self {
            look: [0; LOOK_SIZE],
            rest: Vec::new(),
            step: [0; LOOK_SIZE],
            step_rest: Vec::new(),
            max_symbol: 0,
        }
    }
}

/// What stepping over `symbol`, coded in `len` bits, takes and advances.
const fn stepped(len: u32, symbol: u8) -> u16 {
    let (run, size) = ((symbol >> 4) as u16, (symbol & 15) as u16);
    let len = len as u16;
    match (run, size) {
        (15, 0) => (len << 8) | 16,
        (_, 0) => len << 8,
        _ => ((len + size) << 8) | (run + 1),
    }
}

impl Huff {
    /// The table of `counts` (codes per length 1..=16) and their `symbols`.
    pub(crate) fn build(counts: &[u8], symbols: &[u8]) -> Result<Self, Error> {
        const BAD: Error = Error::Malformed("jpeg: huffman table");
        let total: usize = counts.iter().map(|&c| usize::from(c)).sum();
        if counts.len() != 16 || total > 256 || total != symbols.len() {
            return Err(BAD);
        }
        let mut table =
            Self { max_symbol: symbols.iter().copied().max().unwrap_or(0), ..Self::default() };
        let mut code = 0usize;
        let mut index = 0usize;
        for len in 1..=16u32 {
            let count = usize::from(counts[len as usize - 1]);
            if code + count > 1 << len {
                return Err(BAD);
            }
            for &symbol in &symbols[index..index + count] {
                let entry = ((len as u16) << 8) | u16::from(symbol);
                if len <= LOOK_BITS {
                    let first = code << (LOOK_BITS - len);
                    let last = first + (1 << (LOOK_BITS - len));
                    table.look[first..last].fill(entry);
                    table.step[first..last].fill(stepped(len, symbol));
                } else {
                    let prefix = code >> (len - LOOK_BITS);
                    if table.look[prefix] == 0 {
                        let n = table.rest.len() / REST_SIZE;
                        for list in [&mut table.rest, &mut table.step_rest] {
                            list.try_reserve(REST_SIZE).map_err(|_| Error::OutOfMemory)?;
                            list.resize((n + 1) * REST_SIZE, 0);
                        }
                        table.look[prefix] = LONG | n as u16;
                        table.step[prefix] = LONG | n as u16;
                    }
                    let n = usize::from(table.look[prefix] & !LONG);
                    let first = n * REST_SIZE + ((code << (16 - len)) & (REST_SIZE - 1));
                    let last = first + (1 << (16 - len));
                    table.rest[first..last].fill(entry);
                    table.step_rest[first..last].fill(stepped(len, symbol));
                }
                code += 1;
            }
            index += count;
            code <<= 1;
        }
        Ok(table)
    }

    /// The entry of the code at the reader's place, 32 bits of which are valid afterwards:
    /// `len << 8 | symbol`. The code is not consumed.
    #[inline]
    pub(crate) fn peek(&self, bits: &mut Bits<'_>) -> Result<(u32, u8), Error> {
        bits.refill();
        let mut entry = self.look[bits.peek(LOOK_BITS) as usize];
        if entry & LONG != 0 {
            let at =
                usize::from(entry & !LONG) * REST_SIZE + (bits.peek(16) as usize & (REST_SIZE - 1));
            entry = self.rest.get(at).copied().unwrap_or(0);
        }
        if entry == 0 {
            return Err(Error::Malformed("jpeg: huffman code"));
        }
        Ok((u32::from(entry >> 8), entry as u8))
    }

    /// The next symbol.
    #[inline]
    pub(crate) fn decode(&self, bits: &mut Bits<'_>) -> Result<u8, Error> {
        let (len, symbol) = self.peek(bits)?;
        bits.skip(len);
        Ok(symbol)
    }

    /// Steps over the next AC symbol of a sequential block; answers how many coefficients it
    /// advances (0: end of block).
    #[inline]
    pub(crate) fn step_over(&self, bits: &mut Bits<'_>) -> Result<usize, Error> {
        bits.refill();
        let mut entry = self.step[bits.peek(LOOK_BITS) as usize];
        if entry & LONG != 0 {
            let at =
                usize::from(entry & !LONG) * REST_SIZE + (bits.peek(16) as usize & (REST_SIZE - 1));
            entry = self.step_rest.get(at).copied().unwrap_or(0);
        }
        if entry == 0 {
            return Err(Error::Malformed("jpeg: huffman code"));
        }
        bits.skip(u32::from(entry >> 8));
        Ok(usize::from(entry & 0xFF))
    }
}

/// The value of `size` bits (at most 16) read as `bits` (ITU T.81 F.2.2.1, EXTEND): below
/// half the range it counts from the negative end. Without a branch — a sign is a coin toss.
#[inline]
pub(crate) const fn extend(bits: u32, size: u32) -> i32 {
    let value = bits as i32;
    let half = ((1u32 << size) >> 1) as i32;
    let negative = (value - half) >> 31;
    value + (negative & (1 - (1 << size)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The luminance DC table of the standard's annex K.
    const COUNTS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
    const SYMBOLS: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];

    #[test]
    fn the_standard_table_decodes_its_codes() {
        let table = Huff::build(&COUNTS, &SYMBOLS).unwrap();
        // 00 -> 0, 010 -> 1, 110 -> 5, 1110 -> 6, 111111110 -> 11.
        let data = [0b0001_0110, 0b1110_1111, 0b1111_0000, 0, 0, 0, 0, 0];
        let mut bits = Bits::new(&data, 0);
        let got: [u8; 5] = core::array::from_fn(|_| table.decode(&mut bits).unwrap());
        assert_eq!(got, [0, 1, 5, 6, 11]);
        assert_eq!(table.max_symbol, 11);
    }

    #[test]
    fn a_code_longer_than_the_first_lookup_is_found_by_the_second() {
        // One code of each length 1 to 16: 0, 10, 110, ...
        let symbols: [u8; 16] = core::array::from_fn(|i| 0x11 * i as u8);
        let table = Huff::build(&[1; 16], &symbols).unwrap();
        // The code of 12 bits (eleven ones and a zero), then the one of 16, then the first.
        // A byte of ones is followed by a zero in the stream (the reader takes it out).
        let stuffed = [0xFF, 0, 0b1110_1111, 0xFF, 0, 0b1110_0000, 0, 0, 0, 0];
        let mut bits = Bits::new(&stuffed, 0);
        assert_eq!(table.decode(&mut bits).unwrap(), symbols[11]);
        assert_eq!(table.decode(&mut bits).unwrap(), symbols[15]);
        assert_eq!(table.decode(&mut bits).unwrap(), symbols[0]);
        // Stepped over: symbol 0xBB is a run of 11 and a value of 11 bits.
        let mut bits = Bits::new(&stuffed, 0);
        assert_eq!(table.step_over(&mut bits).unwrap(), 12);
        // Sixteen ones are no code of this table.
        let ones = [0xFF, 0, 0xFF, 0, 0xFF, 0, 0xFF, 0, 0xFF, 0];
        assert!(table.decode(&mut Bits::new(&ones, 0)).is_err());
    }

    #[test]
    fn test_reject_bad_huffman_table() {
        // Three codes of one bit do not exist.
        let mut counts = [0u8; 16];
        counts[0] = 3;
        assert!(Huff::build(&counts, &[0, 1, 2]).is_err());
        // The counts and the symbols disagree.
        assert!(Huff::build(&COUNTS, &SYMBOLS[..11]).is_err());
    }

    #[test]
    fn a_value_extends_to_its_sign() {
        assert_eq!(extend(0, 0), 0);
        assert_eq!(extend(0, 1), -1);
        assert_eq!(extend(1, 1), 1);
        assert_eq!(extend(0b000, 3), -7);
        assert_eq!(extend(0b011, 3), -4);
        assert_eq!(extend(0b100, 3), 4);
        assert_eq!(extend(0, 16), -65535);
        assert_eq!(extend(0xFFFF, 16), 65535);
    }
}
