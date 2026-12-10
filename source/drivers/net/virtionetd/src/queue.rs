// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: One split virtqueue of 64 entries over shared memory — the driver's half. The
//! driver writes the descriptor table and the avail ring; the DEVICE writes the used ring, and
//! nothing it writes is used before it is bounded (TASK-0375 D3).
//! OWNERS: @runtime @drivers
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/queue.rs — a mock used ring: `test_reject_used_id_out_of_range`,
//!   `test_reject_used_id_not_lent`, `test_reject_used_len_beyond_buffer`,
//!   `test_reject_used_index_beyond_in_flight`, the wrap of the index
//!
//! LAYOUT (one page, the same for legacy and modern virtio-mmio; legacy `QueueAlign` = 4):
//! 0 descriptors `64 x {addr:u64, len:u32, flags:u16, next:u16}` · 1024 avail `{flags:u16,
//! idx:u16, ring:[u16; 64], used_event:u16}` · 1160 used `{flags:u16, idx:u16,
//! ring:[{id:u32, len:u32}; 64], avail_event:u16}`.
//!
//! INVARIANTS:
//! - The memory is touched only through [`SharedMem`]; an index is one aligned 32-bit word
//!   (`flags | idx << 16`), loaded or stored in one step — it cannot tear.
//! - A descriptor id is lent at most once: the private table `lent` says which ids are at the
//!   device, with the token and the bytes lent. The device's memory never says it.
//! - Every used element is checked before use: the used index moved by at most what is in
//!   flight (else the queue is dead); `id < 64`; the id is in flight; `len` is at most the
//!   bytes lent (a buffer the device may write). A rejected element changes nothing it names.
//! - One chain = one descriptor (no `NEXT`): the header and the frame share a buffer.

use nexus_abi::SharedMem;

/// Entries of a queue.
pub const QUEUE_SIZE: u16 = 64;
/// Bytes of memory one queue takes (a page, so a legacy device can be given its page number).
pub const QUEUE_BYTES: usize = 4096;

const N: usize = QUEUE_SIZE as usize;
const DESC_BYTES: usize = 16;
/// The avail ring's offset inside the queue's page.
pub const AVAIL_AT: usize = DESC_BYTES * N;
/// The used ring's offset inside the queue's page (4-aligned behind the avail ring).
pub const USED_AT: usize = (AVAIL_AT + 4 + 2 * N + 2).next_multiple_of(4);
const USED_END: usize = USED_AT + 4 + 8 * N + 2;
const DESC_F_WRITE: u16 = 2;

const _: () = assert!(USED_END <= QUEUE_BYTES && N == 64 && USED_AT % 4 == 0 && AVAIL_AT % 4 == 0);

/// What the device returned, bounded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Used {
    /// What the driver attached to the descriptor when it lent it.
    pub token: u16,
    /// Bytes the device wrote (at most the bytes lent).
    pub len: u32,
}

/// A used element (or the used index) the driver refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reject {
    /// The used index moved further than the driver has descriptors at the device. The queue
    /// is dead from here on: its owner resets the device.
    Index,
    /// `id >= 64`. Dropped; nothing is freed.
    IdOutOfRange(u32),
    /// An id the device does not hold. Dropped; nothing is freed.
    IdNotLent(u32),
    /// The device claims more bytes than it was lent. The descriptor is the driver's again
    /// (the device did return it); the buffer's content is not a frame.
    LenBeyondBuffer {
        /// The token of the returned descriptor.
        token: u16,
        /// The length the device claimed.
        len: u32,
    },
}

#[derive(Clone, Copy)]
struct Lent {
    token: u16,
    /// The most bytes the device may report for this descriptor.
    cap: u32,
}

/// The driver's half of one split virtqueue.
pub struct Virtqueue<M> {
    mem: M,
    base: usize,
    lent: [Option<Lent>; N],
    /// Bit `i` set = descriptor `i` is free.
    free: u64,
    avail_idx: u16,
    last_used: u16,
    in_flight: u16,
    dead: bool,
}

impl<M: SharedMem> Virtqueue<M> {
    /// A queue in the page at `base` of `mem` (zero memory; 4096-aligned inside the mapping).
    /// `None` when the page does not lie inside `mem`.
    pub fn new(mem: M, base: usize) -> Option<Self> {
        let end = base.checked_add(QUEUE_BYTES)?;
        if !base.is_multiple_of(QUEUE_BYTES) || end > mem.len() {
            return None;
        }
        // Flags 0 (interrupts wanted), index 0.
        mem.store32(base + AVAIL_AT, 0);
        Some(Self {
            mem,
            base,
            lent: [None; N],
            free: u64::MAX,
            avail_idx: 0,
            last_used: 0,
            in_flight: 0,
            dead: false,
        })
    }

    /// The offset of the queue's page in its memory (the descriptor table starts there).
    pub fn base(&self) -> usize {
        self.base
    }

    /// Descriptors that can be lent now.
    pub fn free(&self) -> usize {
        if self.dead {
            0
        } else {
            self.free.count_ones() as usize
        }
    }

    /// Descriptors at the device.
    pub fn in_flight(&self) -> u16 {
        self.in_flight
    }

    /// Whether the device broke the queue ([`Reject::Index`]).
    pub fn dead(&self) -> bool {
        self.dead
    }

    /// Lends the device `len` bytes at its address `addr`, to write (`writable`) or to read,
    /// and makes the descriptor available. `token` comes back with it. `false` = no
    /// descriptor is free (nothing changed). The caller notifies the device.
    pub fn lend(&mut self, addr: u64, len: u32, writable: bool, token: u16) -> bool {
        if self.free() == 0 {
            return false;
        }
        let id = self.free.trailing_zeros() as usize;
        let Some(slot) = self.lent.get_mut(id) else {
            return false;
        };
        let flags = if writable { DESC_F_WRITE } else { 0 };
        let mut desc = [0u8; DESC_BYTES];
        desc[0..8].copy_from_slice(&addr.to_le_bytes());
        desc[8..12].copy_from_slice(&len.to_le_bytes());
        desc[12..14].copy_from_slice(&flags.to_le_bytes());
        self.mem.write(self.base + id * DESC_BYTES, &desc);
        let ring_slot = usize::from(self.avail_idx) % N;
        self.mem.write(self.base + AVAIL_AT + 4 + 2 * ring_slot, &(id as u16).to_le_bytes());
        // A device that reads a buffer reports no bytes written; some report the chain's
        // length. Neither is used, so neither is bounded.
        *slot = Some(Lent { token, cap: if writable { len } else { u32::MAX } });
        self.free &= !(1u64 << id);
        self.in_flight += 1;
        self.avail_idx = self.avail_idx.wrapping_add(1);
        // The index last, in one store (flags stay 0): the device sees a whole entry.
        self.mem.store32(self.base + AVAIL_AT, u32::from(self.avail_idx) << 16);
        true
    }

    /// The next used element, bounded. `None` = the used ring is empty at this load (or the
    /// queue is dead). A [`Reject`] other than `Index` consumed one element.
    pub fn take_used(&mut self) -> Option<Result<Used, Reject>> {
        if self.dead {
            return None;
        }
        let used_idx = (self.mem.load32(self.base + USED_AT) >> 16) as u16;
        let pending = used_idx.wrapping_sub(self.last_used);
        if pending == 0 {
            return None;
        }
        if pending > self.in_flight {
            self.dead = true;
            return Some(Err(Reject::Index));
        }
        let at = self.base + USED_AT + 4 + 8 * (usize::from(self.last_used) % N);
        let (id, len) = (self.mem.load32(at), self.mem.load32(at + 4));
        self.last_used = self.last_used.wrapping_add(1);
        let Some(slot) = usize::try_from(id).ok().and_then(|i| self.lent.get_mut(i)) else {
            return Some(Err(Reject::IdOutOfRange(id)));
        };
        let Some(lent) = slot.take() else {
            return Some(Err(Reject::IdNotLent(id)));
        };
        self.free |= 1u64 << id;
        self.in_flight -= 1;
        if len > lent.cap {
            return Some(Err(Reject::LenBeyondBuffer { token: lent.token, len }));
        }
        Some(Ok(Used { token: lent.token, len }))
    }
}
