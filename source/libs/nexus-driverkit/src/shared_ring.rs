// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The shared ring (RFC-0125): a single-producer/single-consumer ring of fixed slots in memory
//! two processes share. No kernel call per item while both sides run; the caller sends one
//! notify when `publish`/`consume` say so, and nothing wakes when the ring is idle.
//!
//! CONTEXT: the network device ring and the socket rings of RFC-0105 stand on this, later audio
//! periods and camera frames. `SubmitRing` beside it is in-process slot bookkeeping — a
//! different thing. The memory is a [`SharedMem`]: `nexus_abi::MappedMem` on the OS, [`HostMem`]
//! in host tests; this module is safe code over it.
//! OWNERS: @runtime @drivers
//! STATUS: Functional (TASK-0375 P1)
//! TEST_COVERAGE: `tests` below — every reject of RFC-0125, `no_lost_wake_two_threads`, miri.
//!
//! INVARIANTS (the peer is not trusted; there is no lock, the state below replaces it):
//! - Private truth. A side keeps its own index (`mine`), the peer's index as last accepted
//!   (`peer`) and the slots it may touch now (`ready`: free for the producer, available for the
//!   consumer). It publishes its index and never loads it back.
//! - One load, then bounds. The peer's index is loaded once; it may advance by at most
//!   `N - ready` (what this side handed over). Backwards, beyond capacity, beyond what was
//!   published — all fail that one test; the ring is then dead for this side (`PeerIndex` on
//!   every call, counted) and no slot is touched.
//! - Static words once. `attach` loads the first header line once and keeps private copies.
//! - No lost wake. Sleeper: store need-wake, THEN reload the peer's index. Waker: store its
//!   index, THEN swap need-wake to 0. All SeqCst: one of the two sees the other. The swap
//!   consumes the flag, so an armed sleep costs at most one notify, a running peer none.
//! - A slot is copied out once (`slot_read`); what its bytes mean is the consumer protocol's
//!   to bound.

#[cfg(nexus_env = "host")]
use alloc::boxed::Box;
#[cfg(nexus_env = "host")]
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use nexus_abi::SharedMem;

/// "NXR1", the first word of a ring.
pub const MAGIC: u32 = 0x3152_584E;
/// The layout version this code speaks.
pub const VERSION: u32 = 1;
/// The header: three 64-byte lines — static words, the producer's line, the consumer's line.
pub const HEADER_BYTES: usize = 192;
/// The largest slot.
pub const MAX_SLOT_BYTES: usize = 64;
/// The most slots a ring may have.
pub const MAX_RING_SLOTS: u32 = 1 << 24;

const LINE: usize = 64;
const OFF_MAGIC: usize = 0;
/// `version` (low 16 bits) and `header_bytes` (high 16 bits).
const OFF_VERSION: usize = 4;
const OFF_SLOT_BYTES: usize = 8;
const OFF_SLOTS: usize = 12;
const OFF_DATA: usize = 16;
const OFF_HEAD: usize = 64;
const OFF_PROD_WAKE: usize = 68;
const OFF_TAIL: usize = 128;
const OFF_CONS_WAKE: usize = 132;
const VERSION_WORD: u32 = VERSION | ((HEADER_BYTES as u32) << 16);

const _: () = {
    assert!(HEADER_BYTES == 3 * LINE && HEADER_BYTES <= u16::MAX as usize);
    assert!(OFF_DATA + 4 <= LINE, "the static words fit the first line");
    assert!(OFF_HEAD / LINE == 1 && OFF_PROD_WAKE / LINE == 1, "the producer's line");
    assert!(OFF_TAIL / LINE == 2 && OFF_CONS_WAKE / LINE == 2, "the consumer's line");
    assert!(MAX_SLOT_BYTES as u64 * MAX_RING_SLOTS as u64 <= 1 << 30, "S * N <= 2^30");
};

/// Why a ring call was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RingError {
    /// The header in shared memory is not a ring this side accepts (attach).
    BadHeader,
    /// The peer's index moved backwards or beyond what this side handed over. The ring is dead
    /// for this side; its owner closes what the ring stands for.
    PeerIndex,
    /// The caller's own argument: a slot it may not touch, a wrong length, a bad geometry.
    Range,
}

const fn geometry_ok(slot_bytes: usize, slots: u32) -> bool {
    slot_bytes.is_power_of_two()
        && slot_bytes <= MAX_SLOT_BYTES
        && slots.is_power_of_two()
        && slots >= 2
        && slots <= MAX_RING_SLOTS
}

/// Bytes a ring occupies (header and slots, whole lines); `None` for a refused geometry.
pub const fn ring_bytes(slot_bytes: usize, slots: u32) -> Option<usize> {
    if !geometry_ok(slot_bytes, slots) {
        return None;
    }
    Some(HEADER_BYTES + (slot_bytes * slots as usize).next_multiple_of(LINE))
}

/// A ring whose geometry this side holds privately; becomes one of its two ends.
pub struct Ring<M> {
    mem: M,
    base: usize,
    slot_bytes: usize,
    slots: u32,
    data_at: usize,
}

impl<M: SharedMem> Ring<M> {
    /// The creator writes the header at `base` (a multiple of 64) of an empty ring and keeps
    /// the geometry it wrote — it does not read it back.
    pub fn init(mem: M, base: usize, slot_bytes: usize, slots: u32) -> Result<Self, RingError> {
        let bytes = ring_bytes(slot_bytes, slots).ok_or(RingError::Range)?;
        let end = base.checked_add(bytes).ok_or(RingError::Range)?;
        if !base.is_multiple_of(LINE) || end > mem.len() {
            return Err(RingError::Range);
        }
        let live = [OFF_HEAD, OFF_PROD_WAKE, OFF_TAIL, OFF_CONS_WAKE];
        for at in (OFF_DATA + 4..LINE).step_by(4).chain(live) {
            mem.store32(base + at, 0);
        }
        mem.store32(base + OFF_SLOT_BYTES, slot_bytes as u32);
        mem.store32(base + OFF_SLOTS, slots);
        mem.store32(base + OFF_DATA, HEADER_BYTES as u32);
        mem.store32(base + OFF_VERSION, VERSION_WORD);
        mem.store32(base + OFF_MAGIC, MAGIC);
        Ok(Self { mem, base, slot_bytes, slots, data_at: base + HEADER_BYTES })
    }

    /// Reads the header at `base` ONCE and checks it: magic, version, slots of
    /// `expect_slot_bytes`, a power of two of at most `max_slots` of them, the data behind the
    /// header and inside the mapping. Rewriting the header afterwards changes nothing here.
    pub fn attach(
        mem: M,
        base: usize,
        expect_slot_bytes: usize,
        max_slots: u32,
    ) -> Result<Self, RingError> {
        let end = base.checked_add(HEADER_BYTES).ok_or(RingError::Range)?;
        let aligned = base.is_multiple_of(LINE);
        if !aligned || end > mem.len() || !geometry_ok(expect_slot_bytes, 2) {
            return Err(RingError::Range);
        }
        let magic = mem.load32(base + OFF_MAGIC);
        let version = mem.load32(base + OFF_VERSION);
        let slot_bytes = mem.load32(base + OFF_SLOT_BYTES) as usize;
        let slots = mem.load32(base + OFF_SLOTS);
        let data_offset = mem.load32(base + OFF_DATA) as usize;
        let header_ok = magic == MAGIC
            && version == VERSION_WORD
            && slot_bytes == expect_slot_bytes
            && geometry_ok(slot_bytes, slots)
            && slots <= max_slots
            && data_offset >= HEADER_BYTES
            && data_offset.is_multiple_of(LINE);
        if !header_ok {
            return Err(RingError::BadHeader);
        }
        // Bounded above: `slot_bytes * slots <= 2^30`, so the product cannot overflow.
        let data_at = base.checked_add(data_offset).ok_or(RingError::BadHeader)?;
        let data_end = data_at.checked_add(slot_bytes * slots as usize);
        if data_end.is_none_or(|end| end > mem.len()) {
            return Err(RingError::BadHeader);
        }
        Ok(Self { mem, base, slot_bytes, slots, data_at })
    }

    /// Slots in the ring (N).
    pub fn slots(&self) -> u32 {
        self.slots
    }

    /// This side writes slots. A ring has ONE producer; its index starts at 0.
    pub fn into_producer(self) -> Producer<M> {
        let ready = self.slots;
        Producer(self.end(OFF_HEAD, OFF_TAIL, OFF_PROD_WAKE, OFF_CONS_WAKE, ready))
    }

    /// This side reads slots. A ring has ONE consumer; its index starts at 0.
    pub fn into_consumer(self) -> Consumer<M> {
        Consumer(self.end(OFF_TAIL, OFF_HEAD, OFF_CONS_WAKE, OFF_PROD_WAKE, 0))
    }

    fn end(self, mine: usize, peer: usize, sleep: usize, wake: usize, ready: u32) -> End<M> {
        End {
            mem: self.mem,
            data_at: self.data_at,
            slot_bytes: self.slot_bytes,
            slots: self.slots,
            mine_at: self.base + mine,
            peer_at: self.base + peer,
            sleep_at: self.base + sleep,
            wake_at: self.base + wake,
            mine: 0,
            peer: 0,
            ready,
            dead: false,
            faults: 0,
        }
    }
}

/// One end of a ring. Both ends are the same machine: `ready` slots are this side's to touch,
/// the other `slots - ready` are the peer's, and that is exactly how far its index may move.
struct End<M> {
    mem: M,
    data_at: usize,
    slot_bytes: usize,
    slots: u32,
    /// Where this side publishes its index, and where it reads the peer's.
    mine_at: usize,
    peer_at: usize,
    /// The need-wake word this side stores before it sleeps, and the one it swaps for the peer.
    sleep_at: usize,
    wake_at: usize,
    mine: u32,
    peer: u32,
    ready: u32,
    dead: bool,
    faults: u32,
}

impl<M: SharedMem> End<M> {
    fn fault(&mut self) -> RingError {
        self.faults = self.faults.saturating_add(1);
        RingError::PeerIndex
    }

    fn check(&mut self) -> Result<(), RingError> {
        if self.dead {
            return Err(self.fault());
        }
        Ok(())
    }

    /// Loads the peer's index once and accepts it only inside what this side handed over.
    fn refresh(&mut self) -> Result<u32, RingError> {
        self.check()?;
        let seen = self.mem.load32(self.peer_at);
        let step = seen.wrapping_sub(self.peer);
        if step > self.slots - self.ready {
            self.dead = true;
            return Err(self.fault());
        }
        self.peer = seen;
        self.ready += step;
        Ok(self.ready)
    }

    /// The byte offset of the `i`-th slot this side may touch, for a copy of `len` bytes.
    fn slot(&mut self, i: u32, len: usize) -> Result<usize, RingError> {
        self.check()?;
        if i >= self.ready || len != self.slot_bytes {
            return Err(RingError::Range);
        }
        let position = self.mine.wrapping_add(i) & (self.slots - 1);
        Ok(self.data_at + position as usize * self.slot_bytes)
    }

    /// Hands `n` slots to the peer: publish the index, then take the peer's need-wake flag.
    fn advance(&mut self, n: u32) -> Result<bool, RingError> {
        self.check()?;
        if n > self.ready {
            return Err(RingError::Range);
        }
        if n == 0 {
            return Ok(false);
        }
        self.mine = self.mine.wrapping_add(n);
        self.ready -= n;
        self.mem.store32(self.mine_at, self.mine);
        Ok(self.mem.swap32(self.wake_at, 0) != 0)
    }

    /// Stores need-wake, THEN looks again: `true` = nothing there, park; `false` = do not.
    fn arm(&mut self) -> Result<bool, RingError> {
        self.check()?;
        self.mem.store32(self.sleep_at, 1);
        match self.refresh() {
            Ok(0) => Ok(true),
            other => {
                self.mem.store32(self.sleep_at, 0);
                other.map(|_| false)
            }
        }
    }

    fn disarm(&mut self) {
        self.mem.store32(self.sleep_at, 0);
    }
}

/// The writing end of a ring.
pub struct Producer<M>(End<M>);

impl<M: SharedMem> Producer<M> {
    /// Slots free to write now (one load of the consumer's index, bounded).
    pub fn free(&mut self) -> Result<u32, RingError> {
        self.0.refresh()
    }

    /// Writes the `i`-th free slot (`i` below the last [`Self::free`]); `bytes` is one slot.
    pub fn slot_write(&mut self, i: u32, bytes: &[u8]) -> Result<(), RingError> {
        let at = self.0.slot(i, bytes.len())?;
        self.0.mem.write(at, bytes);
        Ok(())
    }

    /// Publishes the first `n` written slots. `true` = the consumer sleeps: send ONE
    /// zero-length, non-blocking notify to its endpoint (a full queue already holds the wake).
    pub fn publish(&mut self, n: u32) -> Result<bool, RingError> {
        self.0.advance(n)
    }

    /// Before parking for space: `true` = still full, park on this side's notify endpoint;
    /// `false` = space appeared, do not. Call [`Self::wait_space_disarm`] on every wake.
    pub fn wait_space_arm(&mut self) -> Result<bool, RingError> {
        self.0.arm()
    }

    /// Awake again: the consumer need not notify.
    pub fn wait_space_disarm(&mut self) {
        self.0.disarm();
    }

    /// Slots in the ring (N).
    pub fn slots(&self) -> u32 {
        self.0.slots
    }

    /// Calls refused because the consumer's index was invalid (not 0 = the ring is dead).
    pub fn faults(&self) -> u32 {
        self.0.faults
    }
}

/// The reading end of a ring.
pub struct Consumer<M>(End<M>);

impl<M: SharedMem> Consumer<M> {
    /// Slots there to read now (one load of the producer's index, bounded).
    pub fn available(&mut self) -> Result<u32, RingError> {
        self.0.refresh()
    }

    /// Copies the `i`-th available slot (`i` below the last [`Self::available`]) into `out`,
    /// one slot long. Parse the copy, never the ring.
    pub fn slot_read(&mut self, i: u32, out: &mut [u8]) -> Result<(), RingError> {
        let at = self.0.slot(i, out.len())?;
        self.0.mem.read(at, out);
        Ok(())
    }

    /// Gives the first `n` read slots back. `true` = the producer sleeps for space: send ONE
    /// zero-length, non-blocking notify to its endpoint.
    pub fn consume(&mut self, n: u32) -> Result<bool, RingError> {
        self.0.advance(n)
    }

    /// Before parking: `true` = still empty, park on this side's notify endpoint; `false` =
    /// items appeared, do not. Call [`Self::sleep_disarm`] on every wake, whatever woke.
    pub fn sleep_arm(&mut self) -> Result<bool, RingError> {
        self.0.arm()
    }

    /// Awake again: the producer need not notify.
    pub fn sleep_disarm(&mut self) {
        self.0.disarm();
    }

    /// Slots in the ring (N).
    pub fn slots(&self) -> u32 {
        self.0.slots
    }

    /// Calls refused because the producer's index was invalid (not 0 = the ring is dead).
    pub fn faults(&self) -> u32 {
        self.0.faults
    }
}

/// Shared memory on the host, safe: 64-bit atomic cells; a narrower word or a byte is merged
/// into its cell in one compare-exchange, so every access is atomic and none tears — what the
/// mapped object gives on the OS. Refusals are counted like `MappedMem`'s.
#[cfg(nexus_env = "host")]
pub struct HostMem {
    cells: Box<[AtomicU64]>,
    len: usize,
    refused: AtomicU32,
}

#[cfg(nexus_env = "host")]
impl HostMem {
    /// `len` zero bytes.
    pub fn new(len: usize) -> Self {
        let cells = (0..len.div_ceil(8)).map(|_| AtomicU64::new(0)).collect();
        Self { cells, len, refused: AtomicU32::new(0) }
    }

    /// Accesses refused or clamped so far.
    pub fn refused(&self) -> u32 {
        self.refused.load(Ordering::Relaxed)
    }

    fn holds(&self, at: usize, width: usize) -> bool {
        let ok = nexus_abi::shared_mem::holds(self.len, at, width);
        if !ok {
            self.refused.fetch_add(1, Ordering::Relaxed);
        }
        ok
    }

    fn span(&self, at: usize, want: usize) -> usize {
        let n = nexus_abi::shared_mem::span(self.len, at, want);
        if n != want {
            self.refused.fetch_add(1, Ordering::Relaxed);
        }
        n
    }

    /// The `width` bytes at `at` (inside one cell), little-endian.
    fn get(&self, at: usize, width: usize) -> u64 {
        let Some(cell) = self.cells.get(at / 8) else { return 0 };
        (cell.load(Ordering::SeqCst) >> ((at % 8) * 8)) & (u64::MAX >> (64 - 8 * width))
    }

    /// Replaces the `width` bytes at `at` in one step; returns what they held.
    fn put(&self, at: usize, width: usize, v: u64) -> u64 {
        let Some(cell) = self.cells.get(at / 8) else { return 0 };
        let (shift, field) = ((at % 8) * 8, u64::MAX >> (64 - 8 * width));
        let mut old = cell.load(Ordering::SeqCst);
        loop {
            let new = (old & !(field << shift)) | ((v & field) << shift);
            match cell.compare_exchange_weak(old, new, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => return (old >> shift) & field,
                Err(seen) => old = seen,
            }
        }
    }
}

#[cfg(nexus_env = "host")]
impl SharedMem for HostMem {
    fn len(&self) -> usize {
        self.len
    }
    fn load32(&self, at: usize) -> u32 {
        (if self.holds(at, 4) { self.get(at, 4) } else { 0 }) as u32
    }
    fn store32(&self, at: usize, v: u32) {
        if self.holds(at, 4) {
            self.put(at, 4, v.into());
        }
    }
    fn swap32(&self, at: usize, v: u32) -> u32 {
        (if self.holds(at, 4) { self.put(at, 4, v.into()) } else { 0 }) as u32
    }
    fn load64(&self, at: usize) -> u64 {
        if self.holds(at, 8) {
            self.get(at, 8)
        } else {
            0
        }
    }
    fn store64(&self, at: usize, v: u64) {
        if self.holds(at, 8) {
            self.put(at, 8, v);
        }
    }
    fn read(&self, at: usize, out: &mut [u8]) {
        let n = self.span(at, out.len());
        for (i, byte) in out[..n].iter_mut().enumerate() {
            *byte = self.get(at + i, 1) as u8;
        }
    }
    fn write(&self, at: usize, src: &[u8]) {
        let n = self.span(at, src.len());
        for (i, byte) in src[..n].iter().enumerate() {
            self.put(at + i, 1, (*byte).into());
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
