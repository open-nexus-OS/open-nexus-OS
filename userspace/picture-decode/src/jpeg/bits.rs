// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the bit reader of a JPEG scan (ITU T.81 §F.2.2.5): bits most significant first,
//! a stuffed `FF 00` read as `FF`, a marker ending the feed. 32 bits are refilled at a time
//! when four bytes hold no `FF` (nearly always), so a symbol costs one refill check.
//!
//! Past the data the reader feeds zeroes and counts them: a scan that consumed one of them read
//! bits its file does not have, and its decode is refused ([`Bits::overran`]).
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below; the JPEG conformance corpus; tests/reject.rs

use crate::Error;

pub(crate) struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    /// The next bit is bit 63.
    acc: u64,
    count: u32,
    /// Zero bits fed past the data's end or a marker, in `count`.
    pad: u32,
    /// The feed stopped at a marker or the end.
    stopped: bool,
}

impl<'a> Bits<'a> {
    pub(crate) const fn new(data: &'a [u8], pos: usize) -> Self {
        Self { data, pos, acc: 0, count: 0, pad: 0, stopped: false }
    }

    /// At least 32 bits are valid afterwards (zeroes past the data).
    #[inline]
    pub(crate) fn refill(&mut self) {
        if self.count >= 32 {
            return;
        }
        if !self.stopped {
            if let Some(four) = self.data.get(self.pos..self.pos + 4) {
                let word = u32::from_be_bytes([four[0], four[1], four[2], four[3]]);
                let inverse = !word;
                if inverse.wrapping_sub(0x0101_0101) & !inverse & 0x8080_8080 == 0 {
                    self.acc |= u64::from(word) << (32 - self.count);
                    self.count += 32;
                    self.pos += 4;
                    return;
                }
            }
        }
        self.refill_slow();
    }

    #[cold]
    fn refill_slow(&mut self) {
        while self.count <= 56 {
            if self.stopped {
                // The low bits of `acc` are zero already.
                self.pad += 32;
                self.count += 32;
                return;
            }
            let Some(&byte) = self.data.get(self.pos) else {
                self.stopped = true;
                continue;
            };
            if byte == 0xFF {
                match self.data.get(self.pos + 1) {
                    Some(0) => self.pos += 2,
                    Some(_) | None => {
                        self.stopped = true;
                        continue;
                    }
                }
            } else {
                self.pos += 1;
            }
            self.acc |= u64::from(byte) << (56 - self.count);
            self.count += 8;
        }
    }

    /// The next `n` bits (1..=32), not consumed. Refill first.
    #[inline]
    pub(crate) const fn peek(&self, n: u32) -> u32 {
        (self.acc >> (64 - n)) as u32
    }

    /// Consumes `n` bits (at most 32) that a refill made valid.
    #[inline]
    pub(crate) fn skip(&mut self, n: u32) {
        self.acc <<= n;
        self.count -= n;
    }

    /// The `size` bits (0..=16) that follow the next `len` bits, none of them consumed. A
    /// refill made `len + size` (at most 32) valid.
    #[inline]
    pub(crate) const fn value_after(&self, len: u32, size: u32) -> u32 {
        (((self.acc << len) >> 1) >> (63 - size)) as u32
    }

    /// The next `n` bits (0..=16), consumed.
    #[inline]
    pub(crate) fn get(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        if self.count < n {
            self.refill();
        }
        let value = self.peek(n);
        self.skip(n);
        value
    }

    /// Whether a bit was consumed that the file does not hold.
    pub(crate) const fn overran(&self) -> bool {
        self.pad > self.count
    }

    /// The refusal of an overrun: the file ended, or a marker stands inside the data.
    pub(crate) fn overrun_error(&self) -> Error {
        if self.pos >= self.data.len() {
            Error::Truncated
        } else {
            Error::Malformed("jpeg: marker inside the scan data")
        }
    }

    /// The restart marker `RSTm` (`index` mod 8) stands here: the reader starts again behind it.
    pub(crate) fn restart(&mut self, index: u32) -> Result<(), Error> {
        if self.overran() {
            return Err(self.overrun_error());
        }
        let mut pos = self.pos;
        if self.data.get(pos) != Some(&0xFF) {
            return Err(if pos >= self.data.len() {
                Error::Truncated
            } else {
                Error::Malformed("jpeg: restart marker")
            });
        }
        while self.data.get(pos + 1) == Some(&0xFF) {
            pos += 1;
        }
        match self.data.get(pos + 1) {
            Some(&marker) if marker == 0xD0 + (index & 7) as u8 => {}
            None => return Err(Error::Truncated),
            Some(_) => return Err(Error::Malformed("jpeg: restart marker")),
        }
        *self = Self::new(self.data, pos + 2);
        Ok(())
    }

    /// Where the feed stands: at the marker that follows the scan's data, once the scan's last
    /// bits are consumed.
    pub(crate) const fn position(&self) -> usize {
        self.pos
    }
}

/// The position of the marker that ends the entropy-coded data starting at `pos`.
pub(crate) fn skip_scan_data(data: &[u8], mut pos: usize) -> usize {
    while let Some(&byte) = data.get(pos) {
        if byte == 0xFF {
            match data.get(pos + 1) {
                Some(0 | 0xFF | 0xD0..=0xD7) => {}
                Some(_) | None => return pos,
            }
        }
        pos += 1;
    }
    pos
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bits_come_most_significant_first_and_a_stuffed_ff_is_one_byte() {
        let data = [0b1010_0000, 0xFF, 0x00, 0x12, 0x34, 0x56, 0x78, 0x9A, 0xFF, 0xD9];
        let mut bits = Bits::new(&data, 0);
        assert_eq!(bits.get(3), 0b101);
        assert_eq!(bits.get(5), 0);
        assert_eq!(bits.get(8), 0xFF);
        assert_eq!(bits.get(16), 0x1234);
        assert_eq!(bits.get(16), 0x5678);
        assert_eq!(bits.get(8), 0x9A);
        assert!(!bits.overran());
        assert_eq!(bits.position(), 8);
        // One bit more is a bit the file does not hold.
        bits.get(1);
        assert!(bits.overran());
    }

    #[test]
    fn a_restart_marker_is_stepped_over_and_a_wrong_one_refused() {
        let data = [0xAB, 0xFF, 0xD3, 0xCD, 0xFF, 0xD9];
        let mut bits = Bits::new(&data, 0);
        assert_eq!(bits.get(8), 0xAB);
        assert!(bits.restart(4).is_err());
        let mut bits = Bits::new(&data, 0);
        assert_eq!(bits.get(8), 0xAB);
        bits.restart(3).unwrap();
        assert_eq!(bits.get(8), 0xCD);
    }

    #[test]
    fn the_scan_data_ends_at_the_next_marker_that_is_no_restart() {
        let data = [1, 0xFF, 0x00, 2, 0xFF, 0xD1, 3, 0xFF, 0xC4, 9];
        assert_eq!(skip_scan_data(&data, 0), 7);
    }
}
