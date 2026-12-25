// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The SDIO transport (RFC-0135): the driver of an SDIO function is a client of the service that
//! owns the SD host. One object carries it — a header, a ring of operations, a ring of completions,
//! a data area the bulk transfers go straight through. No kernel call per register access.
//!
//! CONTEXT: the SD host service holds [`host::HostSide`] (it made the object out of its device
//! claim), the function's driver holds [`client::ClientSide`]. The driver parses frames from the
//! air, so the host trusts nothing it reads here: every operation is copied out once and checked
//! ([`ops::Limits::check`]) before a register is touched.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0248 P1)
//! TEST_COVERAGE: `sdio/tests.rs` — both sides against a model card, every reject of RFC-0135 by
//!   name, the notify counts
//!
//! LAYOUT: page 0 = header, little-endian u32 words, written once by the host (magic last), read
//! once by the client: 0 magic "NXSB" · 4 version · 8 function · 12 block_bytes · 16 max_xfer ·
//! 20 offset of `req` · 24 offset of `done` · 28 offset of the data area · 32 its bytes ·
//! 36 vendor (low half) and device · 40 epoch. One live word, 64 `bus` (the host writes: bit0 up,
//! bits 1..=7 a generation that moves at every enumeration, bits 8.. the clock in 100 kHz).
//! Rings (RFC-0125): `req` S = 32, N = 256, client to host; `done` S = 16, N = 256, back.

use nexus_abi::SharedMem;

use crate::shared_ring::{ring_bytes, RingError};

/// The function driver's side.
pub mod client;
/// The two control frames' bytes.
pub mod control;
/// The SD host service's side.
pub mod host;
/// Both sides in one process, for a chip's host tests.
#[cfg(nexus_env = "host")]
pub mod model;
/// One operation, one completion: their bytes and their bounds.
pub mod ops;
/// A run of operations with one outcome.
pub mod seq;

#[cfg(test)]
mod tests;

/// "NXSB", the first word of the object.
pub const MAGIC: u32 = 0x4253_584E;
/// The layout this code speaks.
pub const VERSION: u32 = 1;
/// The largest address of a function's register space (17 bits).
pub const MAX_ADDR: u32 = 0x1_FFFF;
/// The most blocks of one CMD53.
pub const MAX_BLOCKS: u32 = 511;
/// Slots of each ring.
pub const SLOTS: u32 = 256;
/// The data area's bounds; whole pages.
pub const MIN_DATA: usize = 64 * 1024;
/// See [`MIN_DATA`].
pub const MAX_DATA: usize = 4 * 1024 * 1024;

/// The bus word: the function is enumerated and answers.
pub const BUS_UP: u32 = 1;

const PAGE: usize = 4096;
const OFF_BUS: usize = 64;
const STATIC_WORDS: usize = 11;

/// What the host says about the function, fixed for the object's life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Facts {
    /// The function number, 1..=7.
    pub func: u8,
    /// The block size set for it; a power of two, 4..=2048.
    pub block_bytes: u16,
    /// The most bytes one data operation moves.
    pub max_xfer: u32,
    pub vendor: u16,
    pub device: u16,
    /// The host's life: a client of another epoch holds a void object.
    pub epoch: u32,
}

impl Facts {
    /// Whether the numbers are inside the contract.
    pub const fn valid(&self) -> bool {
        let block = self.block_bytes as u32;
        self.func >= 1
            && self.func <= 7
            && block.is_power_of_two()
            && block >= 4
            && block <= 2048
            && self.max_xfer >= block
            && self.max_xfer <= MAX_BLOCKS * block
            && self.max_xfer.is_multiple_of(block)
    }
}

/// Where the parts of an object with `data_bytes` of data lie: `req`, `done`, the data, the end.
const fn layout(data_bytes: usize) -> Option<[usize; 4]> {
    if data_bytes < MIN_DATA || data_bytes > MAX_DATA || !data_bytes.is_multiple_of(PAGE) {
        return None;
    }
    let (Some(req), Some(done)) =
        (ring_bytes(ops::OP_BYTES, SLOTS), ring_bytes(ops::DONE_BYTES, SLOTS))
    else {
        return None;
    };
    let data = (PAGE + req + done).next_multiple_of(PAGE);
    Some([PAGE, PAGE + req, data, data + data_bytes])
}

/// Bytes of the object for `data_bytes` of data; `None` outside the contract.
pub const fn object_bytes(data_bytes: usize) -> Option<usize> {
    match layout(data_bytes) {
        Some([_, _, _, end]) => Some(end),
        None => None,
    }
}

/// The header as one side holds it privately.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Header {
    facts: Facts,
    req_at: usize,
    done_at: usize,
    data_at: usize,
    data_bytes: usize,
}

impl Header {
    /// The host's: writes it into `mem`, zero otherwise, the magic last.
    fn create(mem: &impl SharedMem, facts: Facts, data_bytes: usize) -> Result<Self, RingError> {
        let plan = if facts.valid() { layout(data_bytes) } else { None };
        let [req_at, done_at, data_at, end] = plan.ok_or(RingError::Range)?;
        if end > mem.len() {
            return Err(RingError::Range);
        }
        let words: [u32; STATIC_WORDS] = [
            MAGIC,
            VERSION,
            facts.func.into(),
            facts.block_bytes.into(),
            facts.max_xfer,
            req_at as u32,
            done_at as u32,
            data_at as u32,
            data_bytes as u32,
            u32::from(facts.vendor) | u32::from(facts.device) << 16,
            facts.epoch,
        ];
        mem.store32(OFF_BUS, 0);
        for (i, word) in words.into_iter().enumerate().rev() {
            mem.store32(4 * i, word);
        }
        Ok(Self { facts, req_at, done_at, data_at, data_bytes })
    }

    /// The client's: read once, checked against the mapping.
    fn read(mem: &impl SharedMem) -> Result<Self, RingError> {
        if mem.len() < PAGE {
            return Err(RingError::BadHeader);
        }
        let mut w = [0u32; STATIC_WORDS];
        for (i, word) in w.iter_mut().enumerate() {
            *word = mem.load32(4 * i);
        }
        let narrow = |v: u32| u16::try_from(v).map_err(|_| RingError::BadHeader);
        let facts = Facts {
            func: u8::try_from(w[2]).map_err(|_| RingError::BadHeader)?,
            block_bytes: narrow(w[3])?,
            max_xfer: w[4],
            vendor: w[9] as u16,
            device: (w[9] >> 16) as u16,
            epoch: w[10],
        };
        let data_bytes = w[8] as usize;
        // The offsets are the contract's own, not the peer's choice.
        let Some([req_at, done_at, data_at, end]) = layout(data_bytes) else {
            return Err(RingError::BadHeader);
        };
        let placed = [w[5], w[6], w[7]] == [req_at as u32, done_at as u32, data_at as u32];
        if w[0] != MAGIC || w[1] != VERSION || !facts.valid() || !placed || end > mem.len() {
            return Err(RingError::BadHeader);
        }
        Ok(Self { facts, req_at, done_at, data_at, data_bytes })
    }

    fn limits(&self) -> ops::Limits {
        ops::Limits {
            func: self.facts.func,
            block_bytes: self.facts.block_bytes.into(),
            max_xfer: self.facts.max_xfer,
            data_bytes: self.data_bytes as u32,
        }
    }
}
