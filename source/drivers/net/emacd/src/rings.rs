// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the MAC's two descriptor rings (1024 x 16 bytes each, one DMA object per ring)
//! between the stack's device ring (`netring::DriverSide`) and the device: lent buffers are
//! armed for receive, the stack's frames are handed to transmit, and what the device returns
//! is completed into the done rings — a frame never leaves its buffer. Pure over
//! `DmaShared`, `SharedMem` and [`FrameCache`], so the host model drives the code the service
//! runs.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P1)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/host/rings.rs — both directions against `netring::StackSide` under the
//!   non-coherent cache model, the seeded property test of the block discipline, the rejects
//!
//! INVARIANTS (the block discipline — `DmaShared`'s "no cache block holds bytes of two
//! writers", held in time; a block is four descriptors, one 64-byte cache line):
//! - The CPU stores into a block only while the device owns none of its descriptors, seen in
//!   memory (`observe`, then the four ownership words). The device only ever gives ownership
//!   up, so a block seen free stays free until the CPU hands it over ([`DescRing::write`]).
//! - The device walks a ring in order and stops at the first descriptor it does not own. The
//!   lowest descriptor written in a block is therefore its gate: every other word is stored
//!   first, the gate's ownership word last, then the block is published. A line written back
//!   early (an eviction, a preemption between a store and its `clean`) shows the device a
//!   block it cannot enter; so a line is dirty only while the device cannot write it, and no
//!   write-back puts back a descriptor the device has changed.
//! - The CPU reads device-written words only after `observe` of their block.
//! - Receive is armed four descriptors at a time, when all four of a block are consumed (at
//!   most 3 wait); `rx_free` is only touched while such a block waits. Transmit cuts a batch
//!   at the first block in flight; its last descriptor asks for the completion interrupt, so
//!   frames waiting behind that block get their wake.
//! - Buffers: transmit `clean` over the frame (after zero-padding it to the wire minimum),
//!   receive `flush` over the armed bytes before the device gets them and over the frame
//!   before the stack does.
//! - A buffer enters only out of `rx_take` / `tx_take` and leaves only through `rx_complete`
//!   / `tx_complete`, once. Reaping reads only descriptors this side armed, in order; every
//!   length the device wrote passes `desc::received`; no bus address comes from the stack or
//!   from a device register — each is an index through the objects' runs, below 2^32.

use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;

use nexus_abi::{DmaRun, SharedMem};
use nexus_driverkit::netring::hops::{FrameSum, Hop, Hops, Sums};
use nexus_driverkit::netring::{self, Descriptor, DriverSide, BUF_BYTES};
use nexus_driverkit::shared_ring::RingError;
use nexus_driverkit::{CacheOps, DmaMemory, DmaShared};

use crate::desc::{self, DescError, Received, RxDrop, DESC_BYTES, DESC_PER_BLOCK};

mod desc_ring;

pub use desc_ring::DescRing;
use desc_ring::{reachable, returned};

/// Descriptors of one ring (the stock geometry).
pub const RING_DESCS: usize = 1024;
/// Bytes of one ring object.
pub const RING_BYTES: usize = RING_DESCS * DESC_BYTES;
/// Bytes of one block of the discipline.
pub const BLOCK_BYTES: usize = DESC_PER_BLOCK * DESC_BYTES;
/// Bytes a receive descriptor is armed with, from its buffer's first byte (the stock size).
pub const RX_BUFFER: usize = 1536;
/// One past the highest address a descriptor or a ring base register can name.
const REACH: u64 = 1 << 32;

const _: () = assert!(BLOCK_BYTES == 64 && RING_DESCS.is_multiple_of(DESC_PER_BLOCK));
const _: () = assert!(RX_BUFFER <= BUF_BYTES && RX_BUFFER <= desc::MAX_BUFFER);

/// Why the rings were not made, or why they stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RingsError {
    /// A ring object is not one run of [`RING_BYTES`] aligned to its size.
    RingMemory,
    /// A run of an object ends beyond 2^32: the device cannot address it.
    Reach,
    /// The harts' cache block does not divide a descriptor block.
    CacheBlock,
    /// A packet buffer does not lie inside one run of the device ring object.
    BufferRuns,
    /// A write to a block the device owns a descriptor of, or not inside one block.
    BlockInFlight,
    /// A descriptor the driver could not build.
    Desc(DescError),
    /// The driver's own table holds no buffer for a descriptor it armed (a bug, never input).
    Table,
    /// The stack broke the device ring.
    Ring(RingError),
}

/// Cache maintenance over the device ring object's packet buffers, by object offset (the
/// object is reachable only through `SharedMem`, so there is no slice to hand to `CacheOps`).
/// A coherent device's implementation does nothing.
pub trait FrameCache {
    /// Write `len` bytes at `at` back: the device will read them.
    fn clean(&self, at: usize, len: usize);
    /// Write `len` bytes at `at` back and drop them: the device will write them, or wrote.
    fn flush(&self, at: usize, len: usize);
}

/// The device's address of `len` bytes at object offset `at`, inside ONE run (driverkit's
/// translation, narrowed to the descriptors' 32-bit address field).
fn bus_at(runs: &[DmaRun], at: usize, len: usize) -> Option<u32> {
    u32::try_from(netring::bus_at(runs, at, len)?).ok()
}

/// A frame taken from the stack that waits for its descriptor: padded, written back.
#[derive(Clone, Copy)]
struct TxFrame {
    buffer: u16,
    bus: u32,
    len: usize,
}

/// Frames that reached nobody, by reason.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Drops {
    /// Receive descriptors the device returned with an error bit.
    pub rx_error: u64,
    /// Receive descriptors of a frame that did not fit one buffer (each one counts).
    pub rx_spanning: u64,
    /// Receive lengths below a header and the FCS.
    pub rx_too_short: u64,
    /// Receive lengths beyond the armed bytes, or beyond what the stack's geometry allows.
    pub rx_beyond_buffer: u64,
    /// The stack's frames given back unsent: link down, too long, no room to pad in place.
    pub tx_unsent: u64,
}

/// What a receive reap did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[must_use]
pub struct RxReap {
    /// Frames completed to the stack.
    pub frames: u32,
    /// Descriptors that delivered nothing (counted in [`Drops`]); their buffers are re-armed.
    pub dropped: u32,
    /// Send the stack ONE notify.
    pub notify: bool,
    /// Write the RX poll demand: descriptors were armed for a device that had none left.
    pub poll_demand: bool,
}

/// What a transmit submit did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[must_use]
pub struct TxSubmit {
    /// Frames handed to the device.
    pub frames: u32,
    /// Batches published (0 or 1): each ends in one completion interrupt.
    pub batches: u32,
    /// Frames given back unsent.
    pub unsent: u32,
    /// Send the stack ONE notify.
    pub notify: bool,
    /// Write the TX poll demand.
    pub poll_demand: bool,
}

/// What a transmit reap did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[must_use]
pub struct TxReap {
    /// Frames the device sent, their buffers back with the stack.
    pub frames: u32,
    /// Send the stack ONE notify.
    pub notify: bool,
}

/// Both descriptor rings and the device ring they serve.
pub struct Rings<D: DmaMemory, C: CacheOps, M, F> {
    tx: DescRing<D, C>,
    rx: DescRing<D, C>,
    ring: DriverSide<M>,
    shared: M,
    frames: F,
    /// The bus address of every packet buffer, by index.
    buf_bus: Vec<u32>,
    /// Transmit: `tx_flight` descriptors from `tx_head` on are the device's or wait for a reap.
    tx_head: usize,
    tx_flight: usize,
    tx_buf: Vec<Option<u16>>,
    tx_wait: VecDeque<TxFrame>,
    /// Receive: `rx_armed` descriptors from `rx_head` on; their end is block-aligned.
    rx_head: usize,
    rx_armed: usize,
    rx_buf: Vec<Option<u16>>,
    /// Buffers held for receive that are not armed: of dropped frames, of a block still short.
    spare: VecDeque<u16>,
    drops: Drops,
    /// Measurement (the `net-lease` chain): frames taken from the stack, frames completed to
    /// it, and the sums of those in the open window.
    tx_taken: u64,
    rx_done: u64,
    sums: Sums,
}

impl<D: DmaMemory, C: CacheOps, M: SharedMem + Clone, F: FrameCache> Rings<D, C, M, F> {
    /// The rings over their two objects and the device ring `ring` made in `shared`, which
    /// the device addresses through `runs` (`frames` maintains its buffers). Every run of every
    /// object must end at or below 2^32 and every buffer lie inside one run. The device must
    /// not be running: it is given [`Self::tx_base`] and [`Self::rx_base`] afterwards.
    pub fn new(
        tx: DmaShared<D, C>,
        rx: DmaShared<D, C>,
        ring: DriverSide<M>,
        shared: M,
        runs: &[DmaRun],
        frames: F,
    ) -> Result<Self, RingsError> {
        if !runs.iter().all(reachable) {
            return Err(RingsError::Reach);
        }
        let mut buf_bus = Vec::new();
        while let Some(at) = u16::try_from(buf_bus.len()).ok().and_then(|i| ring.buffer_at(i)) {
            buf_bus.push(bus_at(runs, at, BUF_BYTES).ok_or(RingsError::BufferRuns)?);
        }
        Ok(Self {
            tx: DescRing::new(tx)?,
            rx: DescRing::new(rx)?,
            ring,
            shared,
            frames,
            buf_bus,
            tx_head: 0,
            tx_flight: 0,
            tx_buf: vec![None; RING_DESCS],
            tx_wait: VecDeque::new(),
            rx_head: 0,
            rx_armed: 0,
            rx_buf: vec![None; RING_DESCS],
            spare: VecDeque::new(),
            drops: Drops::default(),
            tx_taken: 0,
            rx_done: 0,
            sums: Sums::default(),
        })
    }

    /// What the TX ring base register is written with.
    pub fn tx_base(&self) -> u32 {
        self.tx.base()
    }

    /// What the RX ring base register is written with.
    pub fn rx_base(&self) -> u32 {
        self.rx.base()
    }

    /// The device ring, to read: the link word, the stack's state, its bad descriptors.
    pub fn ring(&self) -> &DriverSide<M> {
        &self.ring
    }

    /// Opens the sums' window with the one `hops` just opened.
    pub fn open_sums(&mut self, hops: &Hops) {
        self.sums.open(hops);
    }

    /// Frame `hop`'s sum as this side saw it: transmit as taken from the stack, receive as
    /// the device wrote it (read after the flush). `None` outside the window.
    pub fn frame_sum(&self, hop: Hop) -> Option<u32> {
        self.sums.get(hop)
    }

    /// Records frame `hop`'s sum over `len` bytes at object offset `at`, read in pieces, when
    /// it lies in the window (nothing is read otherwise).
    fn note(&mut self, hop: Hop, at: usize, len: usize) {
        if !self.sums.wants(hop) {
            return;
        }
        let (mut sum, mut chunk, mut p) = (FrameSum::default(), [0u8; 64], at);
        while p < at + len {
            let n = (at + len - p).min(chunk.len());
            self.shared.read(p, &mut chunk[..n]);
            sum.feed(&chunk[..n]);
            p += n;
        }
        self.sums.record(hop, sum.value());
    }

    /// Frames that reached nobody.
    pub fn drops(&self) -> Drops {
        self.drops
    }

    /// Transmit descriptors the device has not returned, or a reap has not seen yet.
    pub fn tx_in_flight(&self) -> usize {
        self.tx_flight
    }

    /// The stack's frames that wait for a descriptor (behind a block in flight or a full ring).
    pub fn tx_waiting(&self) -> usize {
        self.tx_wait.len()
    }

    /// Receive descriptors armed and not reaped.
    pub fn rx_armed(&self) -> usize {
        self.rx_armed
    }

    /// Measurement: the bus addresses of the descriptors the driver reaps next (transmit,
    /// receive) — set beside the device's current-descriptor registers.
    pub fn heads(&self) -> (u32, u32) {
        let at = |base: u32, index: usize| base.wrapping_add((index * DESC_BYTES) as u32);
        (at(self.tx.base(), self.tx_head), at(self.rx.base(), self.rx_head))
    }

    /// Whether a wholly consumed block waits for buffers — the only time a buffer the stack
    /// lends must wake the driver (after [`Self::arm_rx`], `rx_free` was empty then).
    pub fn rx_starved(&self) -> bool {
        RING_DESCS - self.rx_armed >= DESC_PER_BLOCK
    }

    /// Before parking: `true` = park on the driver's notify endpoint. `tx` is always armed (the
    /// rings drain it into their waiting frames); `rx_free` only while [`Self::rx_starved`] —
    /// otherwise its lent buffers wait for a whole consumed block and need no wake.
    pub fn sleep_arm(&mut self) -> Result<bool, RingsError> {
        self.ring.sleep_arm_for(self.rx_starved()).map_err(RingsError::Ring)
    }

    /// [`Self::sleep_arm`] with the receive wake chosen by the caller: `rx` = false is right
    /// only while enough descriptors stay armed to wait for the next receive interrupt.
    pub fn sleep_arm_for(&mut self, rx: bool) -> Result<bool, RingsError> {
        self.ring.sleep_arm_for(rx).map_err(RingsError::Ring)
    }

    /// Awake again (every wake).
    pub fn sleep_disarm(&mut self) {
        self.ring.sleep_disarm();
    }

    /// The object offset and the bus address of `buffer`.
    fn buffer(&self, buffer: u16) -> Result<(usize, u32), RingsError> {
        let bus = self.buf_bus.get(usize::from(buffer)).copied();
        self.ring.buffer_at(buffer).zip(bus).ok_or(RingsError::BufferRuns)
    }

    /// Arms every wholly consumed block four buffers are found for: the spares first, then
    /// `rx_free` — taken only here, while such a block waits; what the stack lent beyond that
    /// stays in its ring. `true` = write the RX poll demand: the device had used up every
    /// descriptor armed before and may stand at the first new one.
    pub fn arm_rx(&mut self) -> Result<bool, RingsError> {
        let had = self.rx_armed;
        let tail = (self.rx_head + had) % RING_DESCS;
        while self.rx_starved() {
            while self.spare.len() < DESC_PER_BLOCK {
                let Some(buffer) = self.ring.rx_take().map_err(RingsError::Ring)? else { break };
                self.spare.push_back(buffer);
            }
            if self.spare.len() < DESC_PER_BLOCK {
                break;
            }
            let first = (self.rx_head + self.rx_armed) % RING_DESCS;
            let mut words = [desc::idle(false); DESC_PER_BLOCK];
            for (i, (word, buffer)) in words.iter_mut().zip(self.spare.iter()).enumerate() {
                let (at, bus) = self.buffer(*buffer)?;
                let end = first + i == RING_DESCS - 1;
                *word = desc::rx(bus, RX_BUFFER, end).map_err(RingsError::Desc)?;
                self.frames.flush(at, RX_BUFFER);
            }
            self.rx.write(first, &words)?;
            for slot in first..first + DESC_PER_BLOCK {
                self.rx_buf[slot] = self.spare.pop_front();
            }
            self.rx_armed += DESC_PER_BLOCK;
        }
        if self.rx_armed == had {
            return Ok(false);
        }
        // Read after the new blocks are published: a device that had not finished the old
        // ones by now finds the new ones by itself.
        let last = (tail + RING_DESCS - 1) % RING_DESCS;
        Ok(had == 0 || returned(&mut self.rx, last, &mut None).is_some())
    }

    /// Completes what the device returned, in order, until a descriptor is still its own: a
    /// whole frame goes to the stack, anything else is counted and its buffer kept for the
    /// next arming. Then arms what became free ([`Self::arm_rx`]).
    pub fn reap_rx(&mut self) -> Result<RxReap, RingsError> {
        let mut out = RxReap::default();
        let mut seen = None;
        while self.rx_armed > 0 {
            let index = self.rx_head;
            let Some(words) = returned(&mut self.rx, index, &mut seen) else { break };
            let Some(buffer) = self.rx_buf.get_mut(index).and_then(Option::take) else {
                return Err(RingsError::Table);
            };
            (self.rx_head, self.rx_armed) = ((index + 1) % RING_DESCS, self.rx_armed - 1);
            let dropped = match desc::received(&words, RX_BUFFER) {
                Received::Frame { len } => {
                    let (at, _) = self.buffer(buffer)?;
                    self.frames.flush(at, len);
                    self.note(Hop::Rx(self.rx_done + 1), at, len);
                    let frame = u16::try_from(len).ok().map(|len| (0, len));
                    match self.ring.rx_complete(buffer, frame) {
                        Ok(notify) => {
                            self.rx_done += 1;
                            (out.frames, out.notify) = (out.frames + 1, out.notify | notify);
                            continue;
                        }
                        // The stack's tail room is the stack's bound.
                        Err(RingError::Range) => RxDrop::BeyondBuffer,
                        Err(e) => return Err(RingsError::Ring(e)),
                    }
                }
                Received::Dropped(why) => why,
            };
            let count = match dropped {
                RxDrop::Error => &mut self.drops.rx_error,
                RxDrop::Spanning => &mut self.drops.rx_spanning,
                RxDrop::TooShort => &mut self.drops.rx_too_short,
                RxDrop::BeyondBuffer => &mut self.drops.rx_beyond_buffer,
            };
            *count = count.saturating_add(1);
            out.dropped += 1;
            self.spare.push_back(buffer);
        }
        out.poll_demand = self.arm_rx()?;
        Ok(out)
    }

    /// A frame of the stack made ready for the wire, in place: zero-padded to the shortest
    /// wire frame (no byte the stack did not write leaves the machine), written back. `None`
    /// for a frame the MAC does not send or the buffer has no room to pad.
    fn prepare(&mut self, d: &Descriptor) -> Option<TxFrame> {
        let (offset, len) = (usize::from(d.offset), usize::from(d.len));
        let wire = len.max(desc::MIN_WIRE_FRAME);
        let sendable = (desc::ETH_HEADER..=desc::MAX_TX_FRAME).contains(&len);
        if !sendable || offset + wire > BUF_BYTES {
            return None;
        }
        let (at, bus) = self.buffer(d.buffer).ok()?;
        let bus = bus.checked_add(u32::from(d.offset))?;
        if wire > len {
            self.shared.write(at + offset + len, &[0u8; desc::MIN_WIRE_FRAME][..wire - len]);
        }
        self.frames.clean(at + offset, wire);
        Some(TxFrame { buffer: d.buffer, bus, len: wire })
    }

    /// Gives a frame's buffer back unsent.
    fn unsent(&mut self, buffer: u16, out: &mut TxSubmit) -> Result<(), RingsError> {
        self.drops.tx_unsent = self.drops.tx_unsent.saturating_add(1);
        out.unsent += 1;
        out.notify |= self.ring.tx_complete(buffer, false).map_err(RingsError::Ring)?;
        Ok(())
    }

    /// Takes the stack's frames and hands the device as many as its ring takes now, block by
    /// block; the rest wait for [`Self::reap_tx`]'s interrupt. `link_up` = false: every frame,
    /// the waiting ones too, goes back at once, unsent — nothing is queued for a dead link.
    pub fn submit_tx(&mut self, link_up: bool) -> Result<TxSubmit, RingsError> {
        let mut out = TxSubmit::default();
        for _ in 0..self.buf_bus.len() {
            let Some(d) = self.ring.tx_take().map_err(RingsError::Ring)? else { break };
            self.tx_taken += 1;
            let (offset, len) = (usize::from(d.offset), usize::from(d.len));
            if let (Ok((at, _)), true) = (self.buffer(d.buffer), offset + len <= BUF_BYTES) {
                self.note(Hop::Tx(self.tx_taken), at + offset, len);
            }
            match link_up.then(|| self.prepare(&d)).flatten() {
                Some(frame) => self.tx_wait.push_back(frame),
                None => self.unsent(d.buffer, &mut out)?,
            }
        }
        if !link_up {
            while let Some(frame) = self.tx_wait.pop_front() {
                self.unsent(frame.buffer, &mut out)?;
            }
            return Ok(out);
        }
        // The batch: what waits and has a descriptor, cut at the first block in flight — and
        // before it would come round to the block it started in, which is in flight by then.
        let tail = (self.tx_head + self.tx_flight) % RING_DESCS;
        let room = (RING_DESCS - self.tx_flight).min(RING_DESCS - tail % DESC_PER_BLOCK);
        let want = self.tx_wait.len().min(room);
        let mut count = 0;
        while count < want && self.tx.block_free(tail + count) {
            count += DESC_PER_BLOCK - (tail + count) % DESC_PER_BLOCK;
        }
        let count = count.min(want);
        let mut done = 0;
        while done < count {
            let first = (tail + done) % RING_DESCS;
            let n = (DESC_PER_BLOCK - first % DESC_PER_BLOCK).min(count - done);
            let mut words = [desc::idle(false); DESC_PER_BLOCK];
            let frames = self.tx_wait.iter().take(n);
            for (i, (word, frame)) in words.iter_mut().zip(frames).enumerate() {
                let (irq, end) = (done + i + 1 == count, first + i == RING_DESCS - 1);
                *word = desc::tx(frame.bus, frame.len, irq, end).map_err(RingsError::Desc)?;
            }
            self.tx.write(first, &words[..n])?;
            for slot in first..first + n {
                self.tx_buf[slot] = self.tx_wait.pop_front().map(|frame| frame.buffer);
            }
            (done, self.tx_flight) = (done + n, self.tx_flight + n);
        }
        (out.frames, out.batches) = (count as u32, u32::from(count > 0));
        out.poll_demand = count > 0;
        Ok(out)
    }

    /// Gives back the buffers of the frames the device sent, in order, until a descriptor is
    /// still its own. Completion is ownership alone.
    pub fn reap_tx(&mut self) -> Result<TxReap, RingsError> {
        let mut out = TxReap::default();
        let mut seen = None;
        while self.tx_flight > 0 {
            let index = self.tx_head;
            if returned(&mut self.tx, index, &mut seen).is_none() {
                break;
            }
            let Some(buffer) = self.tx_buf.get_mut(index).and_then(Option::take) else {
                return Err(RingsError::Table);
            };
            (self.tx_head, self.tx_flight) = ((index + 1) % RING_DESCS, self.tx_flight - 1);
            out.notify |= self.ring.tx_complete(buffer, true).map_err(RingsError::Ring)?;
            out.frames += 1;
        }
        Ok(out)
    }
}
