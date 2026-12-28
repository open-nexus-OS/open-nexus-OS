// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The ONE walker of a container v3 journal region (RFC-0139).
//! Replay, fsck, the snapshot repair and `locate` are its consumers. It
//! yields a record only if every block the record touches is `Live` for the
//! scanned generation AND the record starts where a block header says a
//! record starts (or right behind a yielded record of the same block).
//! After a bad record or a non-Live block it never looks at bytes: it walks
//! block HEADERS forward to the next block that names a record start. A
//! block of another generation ends the walk at once.
//! OWNERS: @runtime
//! STATUS: Functional (host-first)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/damage/ (768-case matrix, tests 4-8, 13-18, 22,
//! 25, 27, 28); unit tests of the consumers

use alloc::vec;
use alloc::vec::Vec;

use storage::BlockDevice;

use crate::frame::{self, BlockClass, BLOCK_HEADER_LEN, NO_RECORD};
use crate::journal_v2::{checked_record_len, parse_record, JournalRecord};
use crate::{StatefsError, RECORD_HEADER_SIZE};

/// Non-Live blocks in a row a resync walks over before it ends the journal
/// there (degraded, counted, never refused).
pub const MAX_DAMAGE_RUN_BLOCKS: usize = 16;
const _: () = assert!(MAX_DAMAGE_RUN_BLOCKS >= 2);

/// How the journal of a region ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ScanEnd {
    /// Stream position of the write head.
    pub(crate) head: usize,
    /// A record was cut at the head and no bad block was seen behind it:
    /// crash residue, not damage.
    pub(crate) torn_tail: bool,
    /// A bad block was seen at or behind the head.
    pub(crate) tail_damage: bool,
}

/// One step of the walk.
pub(crate) enum ScanEvent {
    /// A valid record at stream position `pos`.
    Record {
        pos: usize,
        record: JournalRecord,
    },
    /// The records in `[from, to)` are lost; a valid record starts at `to`.
    Gap {
        from: usize,
        to: usize,
    },
    End(ScanEnd),
}

enum Parsed {
    Record {
        len: usize,
        record: JournalRecord,
    },
    /// Zero magic at a record start: nothing was written here.
    Zeros,
    Bad,
}

/// Read `block` into `buf`. `Ok(true)` = read; `Ok(false)` = the block is
/// unreadable (read twice) while the probe block answers — a bad block;
/// `Err(IoError)` = the probe fails too: the transport is gone. The one
/// place that tells a damaged block from a device that stopped answering.
pub(crate) fn read_checked<D: BlockDevice>(
    device: &D,
    block: u64,
    probe: u64,
    buf: &mut [u8],
) -> Result<bool, StatefsError> {
    if device.read_block(block, buf).is_ok() || device.read_block(block, buf).is_ok() {
        return Ok(true);
    }
    if block != probe && device.read_block(probe, buf).is_ok() {
        return Ok(false);
    }
    Err(StatefsError::IoError)
}

/// Streaming walker over one region for one generation.
pub(crate) struct RegionScanner<'a, D: BlockDevice> {
    device: &'a D,
    first: u64,
    blocks: u64,
    generation: u32,
    probe: u64,
    payload: usize,
    /// Payloads of consecutive Live blocks, starting at block `buf_block`.
    buf: Vec<u8>,
    buf_block: u64,
    /// `first_rec` of each block held in `buf`.
    firsts: Vec<u16>,
    block: Vec<u8>,
    pos: usize,
    /// The block in which `pos` already stands on a named record chain.
    named_block: Option<u64>,
    stash: Option<(usize, usize, JournalRecord)>,
    end: Option<ScanEnd>,
    /// Blocks counted as lost (bad, or blank inside a confirmed gap).
    pub(crate) bad_blocks: usize,
    /// A resync gave up after `MAX_DAMAGE_RUN_BLOCKS` non-Live blocks in a
    /// row, at least one of them bad: records may lie behind them.
    pub(crate) run_exceeded: bool,
}

impl<'a, D: BlockDevice> RegionScanner<'a, D> {
    /// `payload` must be the geometry's (`block_size - 20`, nonzero).
    pub(crate) fn new(
        device: &'a D,
        geometry: &frame::Geometry,
        region_first: u64,
        generation: u32,
        probe: u64,
    ) -> Self {
        Self {
            device,
            first: region_first,
            blocks: geometry.region_blocks,
            generation,
            probe,
            payload: core::cmp::max(geometry.payload, 1),
            buf: Vec::new(),
            buf_block: 0,
            firsts: Vec::new(),
            block: vec![0u8; geometry.block_size],
            pos: 0,
            named_block: None,
            stash: None,
            end: None,
            bad_blocks: 0,
            run_exceeded: false,
        }
    }

    /// The next event. `Err(IoError)` = the transport stopped answering.
    pub(crate) fn next_event(&mut self) -> Result<ScanEvent, StatefsError> {
        if let Some(end) = self.end {
            return Ok(ScanEvent::End(end));
        }
        if let Some((pos, len, record)) = self.stash.take() {
            self.advance(pos, len);
            return Ok(ScanEvent::Record { pos, record });
        }
        let pos = self.pos;
        let blk = (pos / self.payload) as u64;
        if blk >= self.blocks {
            // The region's end ends the journal.
            return Ok(self.finish(false, false));
        }
        if !self.loaded(blk) {
            self.buf.clear();
            self.firsts.clear();
            self.buf_block = blk;
            match self.read_class(blk)? {
                BlockClass::Live(first) => self.push_block(first),
                // A block of another generation is never passed.
                BlockClass::Foreign => return Ok(self.finish(false, false)),
                class => return self.resync(Some(class), false),
            }
        } else if blk > self.buf_block {
            // Drop the blocks the walk has left behind.
            let drop_blocks = (blk - self.buf_block) as usize;
            self.buf.drain(..drop_blocks.saturating_mul(self.payload));
            self.firsts.drain(..drop_blocks);
            self.buf_block = blk;
        }
        match self.parse_at(pos)? {
            Parsed::Zeros => Ok(self.finish(false, false)),
            Parsed::Bad => self.resync(None, true),
            Parsed::Record { len, record } => {
                self.advance(pos, len);
                Ok(ScanEvent::Record { pos, record })
            }
        }
    }

    fn advance(&mut self, pos: usize, len: usize) {
        let end = pos.saturating_add(len);
        self.pos = end;
        self.named_block =
            if end.is_multiple_of(self.payload) { None } else { Some((end / self.payload) as u64) };
    }

    fn finish(&mut self, torn_tail: bool, tail_damage: bool) -> ScanEvent {
        let end = ScanEnd { head: self.pos, torn_tail, tail_damage };
        self.end = Some(end);
        ScanEvent::End(end)
    }

    fn loaded(&self, blk: u64) -> bool {
        blk >= self.buf_block && blk - self.buf_block < self.firsts.len() as u64
    }

    fn read_class(&mut self, index: u64) -> Result<BlockClass, StatefsError> {
        let block = self.first.saturating_add(index);
        if read_checked(self.device, block, self.probe, &mut self.block)? {
            Ok(frame::classify(&self.block, self.generation, index))
        } else {
            Ok(BlockClass::Bad)
        }
    }

    /// Append the payload of the block just read (it was `Live`).
    fn push_block(&mut self, first_rec: u16) {
        self.buf.extend_from_slice(&self.block[BLOCK_HEADER_LEN..]);
        self.firsts.push(first_rec);
    }

    /// Load the block behind the buffered ones. `false` = it is not Live
    /// (or the region ends): the bytes the caller waits for do not exist.
    fn load_next(&mut self) -> Result<bool, StatefsError> {
        let index = self.buf_block.saturating_add(self.firsts.len() as u64);
        if index >= self.blocks {
            return Ok(false);
        }
        match self.read_class(index)? {
            BlockClass::Live(first) => {
                self.push_block(first);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Parse the record at stream position `pos`; its block is loaded.
    fn parse_at(&mut self, pos: usize) -> Result<Parsed, StatefsError> {
        let p = self.payload;
        let blk = (pos / p) as u64;
        let off = pos - (self.buf_block as usize).saturating_mul(p);
        if off >= self.buf.len() {
            return Ok(Parsed::Bad);
        }
        // Zero magic: the record magic has no zero byte, so zeros at a
        // record start mean "nothing written here".
        let probe_len = core::cmp::min(4, self.buf.len() - off);
        if self.buf[off..off + probe_len].iter().all(|&b| b == 0) {
            return Ok(Parsed::Zeros);
        }
        // The start must be named by the block's header, or follow a
        // yielded record inside the same block.
        if self.named_block != Some(blk) {
            let named = self.firsts.get((blk - self.buf_block) as usize).copied();
            if named.map(usize::from) != Some(pos % p) || named == Some(NO_RECORD) {
                return Ok(Parsed::Bad);
            }
        }
        while self.buf.len() - off < RECORD_HEADER_SIZE {
            if !self.load_next()? {
                return Ok(Parsed::Bad);
            }
        }
        // Caps and shape are checked before any further byte is waited for.
        let Some(len) = checked_record_len(&self.buf[off..off + RECORD_HEADER_SIZE]) else {
            return Ok(Parsed::Bad);
        };
        while self.buf.len() - off < len {
            if !self.load_next()? {
                return Ok(Parsed::Bad);
            }
        }
        let record = match parse_record(&self.buf[off..off + len]) {
            Ok(Some((record, consumed))) if consumed == len => record,
            _ => return Ok(Parsed::Bad),
        };
        // Every block the record crosses must say so in its header.
        let end = pos + len;
        let last = ((end - 1) / p) as u64;
        let mut b = blk + 1;
        while b <= last {
            let want = frame::first_rec_for((b as usize).saturating_mul(p), p, end);
            if self.firsts.get((b - self.buf_block) as usize).copied() != Some(want) {
                return Ok(Parsed::Bad);
            }
            b += 1;
        }
        Ok(Parsed::Record { len, record })
    }

    /// Walk block headers forward from the block behind `pos` to the next
    /// block that names a record start. `at_pos` is the class of the block
    /// at `pos` when that block itself is not Live; `record_seen` says that
    /// bytes of a record lie at `pos`.
    fn resync(
        &mut self,
        at_pos: Option<BlockClass>,
        record_seen: bool,
    ) -> Result<ScanEvent, StatefsError> {
        let p = self.payload;
        let from = self.pos;
        let mut saw_bad = at_pos == Some(BlockClass::Bad);
        let mut bad = usize::from(saw_bad);
        let mut blank = usize::from(at_pos == Some(BlockClass::Blank));
        let mut run = usize::from(at_pos.is_some());
        // A live block behind `pos` that leads to no record: bytes of an
        // append were here (its earlier blocks did not land, or are gone).
        let mut saw_live = false;
        let mut k = (from / p) as u64 + 1;
        while k < self.blocks {
            match self.read_class(k)? {
                BlockClass::Foreign => break,
                BlockClass::Live(NO_RECORD) => {
                    saw_live = true;
                    run = 0;
                }
                BlockClass::Live(first) => {
                    saw_live = true;
                    self.buf.clear();
                    self.firsts.clear();
                    self.buf_block = k;
                    self.push_block(first);
                    self.named_block = Some(k);
                    let to = (k as usize).saturating_mul(p) + usize::from(first);
                    match self.parse_at(to)? {
                        Parsed::Record { len, record } => {
                            self.bad_blocks += bad + blank;
                            self.pos = to;
                            self.stash = Some((to, len, record));
                            return Ok(ScanEvent::Gap { from, to });
                        }
                        // A live block whose named start holds nothing:
                        // the journal provably ends at `to`, and what was
                        // lost lies in front of it. The next event is the
                        // clean end there.
                        Parsed::Zeros => {
                            self.bad_blocks += bad + blank;
                            self.pos = to;
                            return Ok(ScanEvent::Gap { from, to });
                        }
                        Parsed::Bad => run += 1,
                    }
                }
                class => {
                    if class == BlockClass::Bad {
                        saw_bad = true;
                        bad += 1;
                    } else {
                        blank += 1;
                    }
                    run += 1;
                }
            }
            if run > MAX_DAMAGE_RUN_BLOCKS {
                // A run of blank blocks is what an unused region looks
                // like; only a run with a bad block in it is a give-up.
                self.run_exceeded = saw_bad;
                break;
            }
            k += 1;
        }
        self.bad_blocks += bad;
        self.named_block = None;
        Ok(self.finish((record_seen || saw_live) && !saw_bad, saw_bad))
    }
}
