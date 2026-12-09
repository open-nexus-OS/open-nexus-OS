// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the inflater of a PNG's zlib stream (RFC 1950, RFC 1951), pulled: the caller asks
//! for the next bytes ([`Inflate::fill`], [`Inflate::take`]) and nothing is inflated beyond
//! what it asks for — a stream that expands without end expands into nobody's memory. The
//! compressed bytes arrive in pieces ([`Feed`]: a PNG's IDAT chunks), the output lives in one
//! buffer that keeps the 32 KiB of history a match may reach back into.
//!
//! Codes are decoded through a 10-bit table (one lookup for almost every symbol) and a
//! canonical walk for the longer ones; 56 bits are refilled once per symbol, which covers the
//! longest length-and-distance pair (48 bits).
//! OWNERS: @ui
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: tests/inflate.rs through the PNG path (stored, fixed and dynamic blocks,
//!   matches across a compaction, every reject); the PNG conformance corpus

use crate::budget::Budget;
use crate::checksum::Adler;
use crate::Error;
use alloc::boxed::Box;
use alloc::vec::Vec;

/// Where the compressed bytes come from, piece by piece. `None` is the end, and stays the end.
pub(crate) trait Feed<'a> {
    fn next(&mut self) -> Result<Option<&'a [u8]>, Error>;
}

const WINDOW: usize = 32 * 1024;
/// What one symbol may write past the asked-for position (the longest match).
const SLACK: usize = 258;
const FAST_BITS: u32 = 10;
const FAST_SIZE: usize = 1 << FAST_BITS;
const MAX_BITS: usize = 15;

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] =
    [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
const CODE_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

/// One Huffman code: the table of its short codes and the canonical lists of all of them.
struct Table {
    /// `len << 12 | symbol` under the code's bits, reversed; 0: longer than the table.
    fast: [u16; FAST_SIZE],
    count: [u16; MAX_BITS + 1],
    symbol: [u16; 288],
}

impl Table {
    fn empty() -> Box<Self> {
        Box::new(Self { fast: [0; FAST_SIZE], count: [0; MAX_BITS + 1], symbol: [0; 288] })
    }

    /// Builds the code of `lengths` (a length per symbol, 0: unused). An over-subscribed set is
    /// refused; an incomplete one decodes what it defines.
    fn build(&mut self, lengths: &[u8]) -> Result<(), Error> {
        self.fast = [0; FAST_SIZE];
        self.count = [0; MAX_BITS + 1];
        for &len in lengths {
            self.count[usize::from(len)] += 1;
        }
        self.count[0] = 0;
        let mut left = 1i32;
        for &count in &self.count[1..=MAX_BITS] {
            left = (left << 1) - i32::from(count);
            if left < 0 {
                return Err(Error::Malformed("inflate: code lengths"));
            }
        }
        let mut offset = [0u16; MAX_BITS + 2];
        for len in 1..=MAX_BITS {
            offset[len + 1] = offset[len] + self.count[len];
        }
        // The first code of each length, by the standard's recurrence.
        let mut next_code = [0u32; MAX_BITS + 2];
        let mut code = 0u32;
        for (next, &count) in next_code.iter_mut().zip(&self.count).skip(1).take(MAX_BITS) {
            *next = code;
            code = (code + u32::from(count)) << 1;
        }
        for (sym, &len) in lengths.iter().enumerate() {
            let len = usize::from(len);
            if len == 0 {
                continue;
            }
            self.symbol[usize::from(offset[len])] = sym as u16;
            offset[len] += 1;
            let code = next_code[len];
            next_code[len] += 1;
            if len as u32 <= FAST_BITS {
                let reversed = (code.reverse_bits() >> (32 - len)) as usize;
                let entry = ((len as u16) << 12) | sym as u16;
                let mut at = reversed;
                while at < FAST_SIZE {
                    self.fast[at] = entry;
                    at += 1 << len;
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Header,
    BlockStart,
    Stored(usize),
    Codes,
    Trailer,
    Done,
}

/// A zlib stream being inflated on demand.
pub(crate) struct Inflate<'a, F: Feed<'a>> {
    feed: F,
    cur: &'a [u8],
    pos: usize,
    acc: u64,
    bits: u32,
    buf: Vec<u8>,
    /// `buf[read..write]` is inflated and not yet taken.
    read: usize,
    write: usize,
    /// `buf[..hashed]` is in the checksum.
    hashed: usize,
    adler: Adler,
    state: State,
    last: bool,
    chunk: usize,
    lit: Box<Table>,
    dist: Box<Table>,
}

impl<'a, F: Feed<'a>> Inflate<'a, F> {
    /// An inflater whose caller takes at most `chunk` bytes at a time.
    pub(crate) fn new(feed: F, chunk: usize, budget: &mut Budget) -> Result<Self, Error> {
        let cap = WINDOW + chunk + SLACK + 64;
        Ok(Self {
            feed,
            cur: &[],
            pos: 0,
            acc: 0,
            bits: 0,
            buf: budget.vec(cap)?,
            read: 0,
            write: 0,
            hashed: 0,
            adler: Adler::new(),
            state: State::Header,
            last: false,
            chunk,
            lit: Table::empty(),
            dist: Table::empty(),
        })
    }

    /// The feed, for what it knows after the stream (a PNG's last chunks).
    pub(crate) fn feed_mut(&mut self) -> &mut F {
        &mut self.feed
    }

    /// Inflates until `min` bytes (at most the chunk) wait to be taken or the stream has ended;
    /// answers how many wait.
    pub(crate) fn fill(&mut self, min: usize) -> Result<usize, Error> {
        let min = min.min(self.chunk);
        loop {
            let have = self.write - self.read;
            if have >= min || self.state == State::Done {
                return Ok(have);
            }
            self.make_room(min);
            let target = self.read + min;
            match self.state {
                State::Header => self.header()?,
                State::BlockStart => self.block_start()?,
                State::Stored(left) => self.stored(left, target)?,
                State::Codes => {
                    if self.codes(target)? {
                        self.state = State::BlockStart;
                    }
                }
                State::Trailer => self.trailer()?,
                State::Done => {}
            }
        }
    }

    /// The next `len` inflated bytes; [`Error::Truncated`] when the stream ends before them.
    pub(crate) fn take(&mut self, len: usize) -> Result<&[u8], Error> {
        if self.fill(len)? < len {
            return Err(Error::Truncated);
        }
        let at = self.read;
        self.read += len;
        Ok(&self.buf[at..at + len])
    }

    /// The stream must end here: its last block closed, its checksum right, no byte left over.
    pub(crate) fn finish(&mut self) -> Result<(), Error> {
        if self.fill(1)? != 0 {
            return Err(Error::Malformed("inflate: data after the picture"));
        }
        Ok(())
    }

    fn hash(&mut self) {
        self.adler.update(&self.buf[self.hashed..self.write]);
        self.hashed = self.write;
    }

    /// Makes space for `min` bytes after `read` plus one symbol's slack, keeping the window.
    fn make_room(&mut self, min: usize) {
        if self.read + min + SLACK + 8 <= self.buf.len() {
            return;
        }
        self.hash();
        let keep_from = self.read.min(self.write.saturating_sub(WINDOW));
        self.buf.copy_within(keep_from..self.write, 0);
        self.read -= keep_from;
        self.write -= keep_from;
        self.hashed -= keep_from;
    }

    fn refill(&mut self) -> Result<(), Error> {
        while self.bits <= 56 {
            if self.pos == self.cur.len() {
                match self.feed.next()? {
                    Some(piece) => {
                        self.cur = piece;
                        self.pos = 0;
                        continue;
                    }
                    None => return Ok(()),
                }
            }
            if let Some(word) = self.cur.get(self.pos..self.pos + 8) {
                let word = u64::from_le_bytes([
                    word[0], word[1], word[2], word[3], word[4], word[5], word[6], word[7],
                ]);
                self.acc |= word << self.bits;
                let take = (63 - self.bits) / 8;
                self.pos += take as usize;
                self.bits += take * 8;
                return Ok(());
            }
            self.acc |= u64::from(self.cur[self.pos]) << self.bits;
            self.pos += 1;
            self.bits += 8;
        }
        Ok(())
    }

    #[inline]
    fn take_bits(&mut self, count: u32) -> Result<u32, Error> {
        if self.bits < count {
            return Err(Error::Truncated);
        }
        let value = (self.acc & ((1u64 << count) - 1)) as u32;
        self.acc >>= count;
        self.bits -= count;
        Ok(value)
    }

    #[inline]
    fn decode(&mut self, lit: bool) -> Result<usize, Error> {
        let table = if lit { &self.lit } else { &self.dist };
        let entry = table.fast[(self.acc as usize) & (FAST_SIZE - 1)];
        if entry != 0 {
            let len = u32::from(entry >> 12);
            if self.bits < len {
                return Err(Error::Truncated);
            }
            self.acc >>= len;
            self.bits -= len;
            return Ok(usize::from(entry & 0x0FFF));
        }
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..=MAX_BITS {
            if self.bits == 0 {
                return Err(Error::Truncated);
            }
            code |= (self.acc & 1) as i32;
            self.acc >>= 1;
            self.bits -= 1;
            let table = if lit { &self.lit } else { &self.dist };
            let count = i32::from(table.count[len]);
            if code - count < first {
                return Ok(usize::from(table.symbol[(index + (code - first)) as usize]));
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err(Error::Malformed("inflate: code"))
    }

    fn header(&mut self) -> Result<(), Error> {
        self.refill()?;
        let cmf = self.take_bits(8)?;
        let flg = self.take_bits(8)?;
        if cmf & 0x0F != 8 || cmf >> 4 > 7 || ((cmf << 8) | flg) % 31 != 0 || flg & 0x20 != 0 {
            return Err(Error::Malformed("zlib header"));
        }
        self.state = State::BlockStart;
        Ok(())
    }

    fn block_start(&mut self) -> Result<(), Error> {
        if self.last {
            self.state = State::Trailer;
            return Ok(());
        }
        self.refill()?;
        self.last = self.take_bits(1)? == 1;
        match self.take_bits(2)? {
            0 => {
                let drop = self.bits % 8;
                self.take_bits(drop)?;
                self.refill()?;
                let len = self.take_bits(16)?;
                let inverse = self.take_bits(16)?;
                if len != !inverse & 0xFFFF {
                    return Err(Error::Malformed("inflate: stored length"));
                }
                self.state = State::Stored(len as usize);
            }
            1 => {
                let mut lengths = [8u8; 288];
                lengths[144..256].fill(9);
                lengths[256..280].fill(7);
                self.lit.build(&lengths)?;
                self.dist.build(&[5u8; 30])?;
                self.state = State::Codes;
            }
            2 => {
                self.dynamic()?;
                self.state = State::Codes;
            }
            _ => return Err(Error::Malformed("inflate: block type")),
        }
        Ok(())
    }

    fn dynamic(&mut self) -> Result<(), Error> {
        self.refill()?;
        let lit_count = self.take_bits(5)? as usize + 257;
        let dist_count = self.take_bits(5)? as usize + 1;
        let code_count = self.take_bits(4)? as usize + 4;
        if lit_count > 286 || dist_count > 30 {
            return Err(Error::Malformed("inflate: code counts"));
        }
        let mut code_lengths = [0u8; 19];
        for &slot in CODE_ORDER.iter().take(code_count) {
            self.refill()?;
            code_lengths[slot] = self.take_bits(3)? as u8;
        }
        // The code-length code is decoded through the literal table's storage, then replaced.
        self.lit.build(&code_lengths)?;
        let mut lengths = [0u8; 286 + 30];
        let total = lit_count + dist_count;
        let mut at = 0;
        while at < total {
            self.refill()?;
            let sym = self.decode(true)?;
            let (value, repeat) = match sym {
                0..=15 => (sym as u8, 1),
                16 => {
                    if at == 0 {
                        return Err(Error::Malformed("inflate: repeat without a length"));
                    }
                    (lengths[at - 1], 3 + self.take_bits(2)? as usize)
                }
                17 => (0, 3 + self.take_bits(3)? as usize),
                _ => (0, 11 + self.take_bits(7)? as usize),
            };
            if at + repeat > total {
                return Err(Error::Malformed("inflate: too many lengths"));
            }
            lengths[at..at + repeat].fill(value);
            at += repeat;
        }
        if lengths[256] == 0 {
            return Err(Error::Malformed("inflate: no end code"));
        }
        self.lit.build(&lengths[..lit_count])?;
        self.dist.build(&lengths[lit_count..total])?;
        Ok(())
    }

    fn stored(&mut self, mut left: usize, target: usize) -> Result<(), Error> {
        while left > 0 && self.write < target {
            self.refill()?;
            if self.bits < 8 {
                return Err(Error::Truncated);
            }
            let count = ((self.bits / 8) as usize).min(left).min(target - self.write);
            for _ in 0..count {
                self.buf[self.write] = self.acc as u8;
                self.acc >>= 8;
                self.bits -= 8;
                self.write += 1;
            }
            left -= count;
        }
        self.state = if left == 0 { State::BlockStart } else { State::Stored(left) };
        Ok(())
    }

    /// Decodes symbols until `target` bytes are written or the block ends (`true`).
    fn codes(&mut self, target: usize) -> Result<bool, Error> {
        while self.write < target {
            self.refill()?;
            let sym = self.decode(true)?;
            if sym < 256 {
                self.buf[self.write] = sym as u8;
                self.write += 1;
                continue;
            }
            if sym == 256 {
                return Ok(true);
            }
            let slot = sym - 257;
            if slot >= LEN_BASE.len() {
                return Err(Error::Malformed("inflate: length symbol"));
            }
            let len =
                usize::from(LEN_BASE[slot]) + self.take_bits(u32::from(LEN_EXTRA[slot]))? as usize;
            let slot = self.decode(false)?;
            if slot >= DIST_BASE.len() {
                return Err(Error::Malformed("inflate: distance symbol"));
            }
            let dist = usize::from(DIST_BASE[slot])
                + self.take_bits(u32::from(DIST_EXTRA[slot]))? as usize;
            if dist > self.write {
                return Err(Error::Malformed("inflate: distance before the stream"));
            }
            let from = self.write - dist;
            if dist >= len {
                self.buf.copy_within(from..from + len, self.write);
            } else {
                for i in 0..len {
                    self.buf[self.write + i] = self.buf[from + i];
                }
            }
            self.write += len;
        }
        Ok(false)
    }

    fn trailer(&mut self) -> Result<(), Error> {
        let drop = self.bits % 8;
        self.take_bits(drop)?;
        let mut stored = 0u32;
        for _ in 0..4 {
            self.refill()?;
            stored = (stored << 8) | self.take_bits(8)?;
        }
        self.hash();
        if stored != self.adler.value() {
            return Err(Error::BadChecksum);
        }
        self.state = State::Done;
        Ok(())
    }
}
