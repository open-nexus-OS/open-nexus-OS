// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the TCP window protocol of socket contract v2 (RFC-0105 §2 "RX = a ring", "TX = a
//! lease"), pure over [`SharedMem`]: [`StackWindow`] is the stack's half of one TCP socket
//! object, [`ClientWindow`] the client's. The object's RX and TX storage ARE the stack library's
//! socket buffers; these two types only move the header words that say which bytes belong to
//! whom (`layout::tcp`).
//!
//! Rules both halves keep:
//! - A side never loads a word it publishes: everything it stored lives in a private shadow, so
//!   the other side scribbling over it changes nothing here.
//! - The stack honours a client word only inside what it published: `rx_tail` is clamped to the
//!   published head, a commit to the open lease's length and epoch — the clamped value is what
//!   the library may be asked for (the library asserts on more).
//! - A lease `(epoch, off, len)` is stored offset and length first, epoch LAST; within an epoch
//!   only `len` grows. The client commits ONCE per lease and then writes nothing until the epoch
//!   moves; the stack issues the next lease only after applying that commit — the library's TX
//!   geometry may change only in that gap.
//! - Positions are u64 stream offsets; a byte's place in storage is `position mod 2^log2`.
//!
//! Wake words (RFC-0105): the client kicks after `consume` only when the stack set
//! `rx_want_kick`, and after every `commit`, each time only if [`take_kick`] finds the session's
//! `stack_need_kick` armed. The events' edges ([`StackWindow::publish_rx_head`],
//! [`StackWindow::issue_lease`], [`StackWindow::grow_lease`]) store first and load the client's
//! word after, so a client that stores and then re-checks is never left without an edge.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `window/tests.rs` (rejects, shadows, wrap, the lease cycle); the smoltcp
//!   property test in `nexus-net-os/tests/`

use nexus_abi::shared_mem::SharedMem;

use crate::layout::{tcp, tcp_rx_at, tcp_tx_at, tx_commit, tx_commit_parts, SESSION_NEED_KICK};
use crate::wire::{LOG2_MAX, LOG2_MIN};

#[cfg(test)]
mod tests;

/// Client values the stack refused for one socket (each one clamped or ignored, counted).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowRejects {
    /// `rx_tail` beyond the published head (or behind the applied tail): clamped to the head.
    pub rx_tail_beyond_head: u32,
    /// A commit of more bytes than the lease holds: clamped to the lease.
    pub tx_commit_beyond_lease: u32,
    /// A commit naming neither the open lease nor the last applied one: ignored.
    pub tx_commit_stale_epoch: u32,
}

/// A lease as the stack published it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lease {
    pub epoch: u32,
    /// Physical offset of the first free TX byte.
    pub off: u32,
    /// Free bytes from `off`, wrapping.
    pub len: u32,
}

fn in_range(log2: u8) -> bool {
    (LOG2_MIN..=LOG2_MAX).contains(&log2)
}

/// The stack's half of one TCP socket object.
pub struct StackWindow {
    rx_cap: u64,
    tx_cap: u32,
    /// RX: the stream position up to which bytes were handed back to the library.
    applied: u64,
    /// RX: the last `rx_head` stored.
    published: u64,
    /// RX: the last `rx_want_kick` stored.
    want_kick: bool,
    /// TX: the last lease stored (epoch 0 = none yet) and whether it is open.
    lease: Lease,
    open: bool,
    /// TX: the epoch of the last applied commit (its word stays in place until the next one).
    last_applied: u32,
    /// TX: the last commit word seen (to count one stale value once, not once per turn).
    seen_commit: u64,
    rejects: WindowRejects,
}

impl StackWindow {
    /// The window of a socket object with `2^rx_log2` RX and `2^tx_log2` TX bytes; `None` outside
    /// the contract's range. Starts as the zeroed object does: nothing published, no lease.
    pub fn new(rx_log2: u8, tx_log2: u8) -> Option<Self> {
        if !in_range(rx_log2) || !in_range(tx_log2) {
            return None;
        }
        Some(Self {
            rx_cap: 1u64 << rx_log2,
            tx_cap: 1u32 << tx_log2,
            applied: 0,
            published: 0,
            want_kick: false,
            lease: Lease { epoch: 0, off: 0, len: 0 },
            open: false,
            last_applied: 0,
            seen_commit: 0,
            rejects: WindowRejects::default(),
        })
    }

    /// RX storage bytes.
    pub fn rx_capacity(&self) -> usize {
        self.rx_cap as usize
    }

    /// TX storage bytes.
    pub fn tx_capacity(&self) -> usize {
        self.tx_cap as usize
    }

    /// The RX stream position handed back to the library so far.
    pub fn rx_applied(&self) -> u64 {
        self.applied
    }

    /// Where the library's next readable byte must sit: `applied mod 2^r`.
    pub fn rx_phys(&self) -> usize {
        (self.applied & (self.rx_cap - 1)) as usize
    }

    /// Before a poll: the bytes the client finished reading since the last call — `rx_tail −
    /// applied`, clamped to what was published (counted when it had to be). The caller hands
    /// exactly this many back to the library; `applied` already includes them.
    pub fn apply_rx_tail<M: SharedMem + ?Sized>(&mut self, mem: &M) -> usize {
        let room = self.published.wrapping_sub(self.applied);
        let mut d = mem.load64(tcp::RX_TAIL).wrapping_sub(self.applied);
        if d > room {
            self.rejects.rx_tail_beyond_head = self.rejects.rx_tail_beyond_head.wrapping_add(1);
            d = room;
        }
        self.applied = self.applied.wrapping_add(d);
        // `room` never exceeds the RX capacity (`publish_rx_head` bounds the head).
        d as usize
    }

    /// After a poll: `pos` = `applied` + the library's readable bytes. Stores `rx_head` when it
    /// grew and `rx_want_kick` when it changed (set while less than half the buffer is free).
    /// Returns the READABLE edge: the head grew while the client's tail stood at the old head.
    pub fn publish_rx_head<M: SharedMem + ?Sized>(&mut self, mem: &M, pos: u64) -> bool {
        let fill = pos.wrapping_sub(self.applied).min(self.rx_cap);
        let want = fill > self.rx_cap / 2;
        if want != self.want_kick {
            mem.store32(tcp::RX_WANT_KICK, u32::from(want));
            self.want_kick = want;
        }
        let old = self.published;
        if fill <= old.wrapping_sub(self.applied) {
            return false;
        }
        self.published = self.applied.wrapping_add(fill);
        mem.store64(tcp::RX_HEAD, self.published);
        mem.load64(tcp::RX_TAIL) == old
    }

    /// Before a poll: the bytes of the client's commit for the open lease, clamped to the
    /// lease's length (counted). `Some` closes the lease — the caller applies the bytes and
    /// issues the next lease after the poll (also for `Some(0)`, a commit clamped to nothing).
    /// `None`: no new commit; a word naming a foreign epoch is counted once.
    pub fn take_commit<M: SharedMem + ?Sized>(&mut self, mem: &M) -> Option<u32> {
        let word = mem.load64(tcp::TX_COMMIT);
        let (epoch, n) = tx_commit_parts(word);
        if self.open && epoch == self.lease.epoch {
            if n == 0 {
                return None;
            }
            let n = if n > self.lease.len {
                self.rejects.tx_commit_beyond_lease =
                    self.rejects.tx_commit_beyond_lease.wrapping_add(1);
                self.lease.len
            } else {
                n
            };
            self.open = false;
            self.last_applied = epoch;
            self.seen_commit = word;
            return Some(n);
        }
        let normal = epoch == 0 || epoch == self.last_applied || epoch == self.lease.epoch;
        if !normal && word != self.seen_commit {
            self.rejects.tx_commit_stale_epoch = self.rejects.tx_commit_stale_epoch.wrapping_add(1);
        }
        self.seen_commit = word;
        None
    }

    /// Issues the next lease: `off` = the library's write position, `len` = its free bytes.
    /// Stores offset and length, then the epoch LAST (never 0). Refused (returns `false`, no
    /// store) while a lease is open. Returns the WRITABLE edge (the client set `tx_want`).
    pub fn issue_lease<M: SharedMem + ?Sized>(&mut self, mem: &M, off: usize, len: usize) -> bool {
        if self.open {
            return false;
        }
        let off = (off as u32) & (self.tx_cap - 1);
        let len = len.min(self.tx_cap as usize) as u32;
        let mut epoch = self.lease.epoch.wrapping_add(1);
        if epoch == 0 {
            epoch = 1;
        }
        mem.store32(tcp::TX_OFF, off);
        mem.store32(tcp::TX_LEN, len);
        mem.store32(tcp::TX_EPOCH, epoch);
        self.lease = Lease { epoch, off, len };
        self.open = true;
        mem.load32(tcp::TX_WANT) != 0
    }

    /// The open lease's free bytes grew to `len` (ACKs). Stores `tx_len` only when it grows;
    /// returns the WRITABLE edge.
    pub fn grow_lease<M: SharedMem + ?Sized>(&mut self, mem: &M, len: usize) -> bool {
        let len = len.min(self.tx_cap as usize) as u32;
        if !self.open || len <= self.lease.len {
            return false;
        }
        mem.store32(tcp::TX_LEN, len);
        self.lease.len = len;
        mem.load32(tcp::TX_WANT) != 0
    }

    /// No commit applies from now on (the stream may no longer send); no lease follows.
    pub fn close_lease(&mut self) {
        self.open = false;
    }

    /// The open lease, if any.
    pub fn lease(&self) -> Option<Lease> {
        self.open.then_some(self.lease)
    }

    /// Whether a lease was ever issued.
    pub fn leased_once(&self) -> bool {
        self.lease.epoch != 0
    }

    /// What the client stored that had to be clamped or ignored.
    pub fn rejects(&self) -> WindowRejects {
        self.rejects
    }
}

/// The stack, before it parks: arms the session's `stack_need_kick`.
pub fn arm_kick<M: SharedMem + ?Sized>(session: &M) {
    session.store32(SESSION_NEED_KICK, 1);
}

/// The client, after it changed a socket word the stack waits for: `true` = send `KICK` (the
/// stack had armed the word; this disarms it, so one kick answers one park).
pub fn take_kick<M: SharedMem + ?Sized>(session: &M) -> bool {
    session.swap32(SESSION_NEED_KICK, 0) == 1
}

/// The client's lease: the stack's triple plus how much of it the client filled.
#[derive(Clone, Copy)]
struct Held {
    lease: Lease,
    filled: u32,
}

/// The client's half of one TCP socket object.
pub struct ClientWindow {
    rx_cap: u64,
    tx_cap: u32,
    rx_at: usize,
    tx_at: usize,
    /// The last `rx_tail` stored.
    tail: u64,
    held: Option<Held>,
    /// The epoch of the last commit stored (0 = none): no writing until the epoch moves on.
    committed: u32,
    /// The last `tx_want` stored.
    want: bool,
}

impl ClientWindow {
    /// The window of a socket object with `2^rx_log2` RX and `2^tx_log2` TX bytes (the values
    /// the connect/accept reply named); `None` outside the contract's range.
    pub fn new(rx_log2: u8, tx_log2: u8) -> Option<Self> {
        if !in_range(rx_log2) || !in_range(tx_log2) {
            return None;
        }
        Some(Self {
            rx_cap: 1u64 << rx_log2,
            tx_cap: 1u32 << tx_log2,
            rx_at: tcp_rx_at(),
            tx_at: tcp_tx_at(rx_log2),
            tail: 0,
            held: None,
            committed: 0,
            want: false,
        })
    }

    /// Bytes readable in place: `[rx_tail, rx_head)`; 0 for a head outside one buffer's reach.
    pub fn readable<M: SharedMem + ?Sized>(&self, mem: &M) -> usize {
        let d = mem.load64(tcp::RX_HEAD).wrapping_sub(self.tail);
        if d > self.rx_cap {
            0
        } else {
            d as usize
        }
    }

    /// Copies up to `out.len()` readable bytes from the stream position `rx_tail` (not
    /// consumed). Returns how many.
    pub fn read<M: SharedMem + ?Sized>(&self, mem: &M, out: &mut [u8]) -> usize {
        let n = out.len().min(self.readable(mem));
        let at = (self.tail & (self.rx_cap - 1)) as usize;
        let first = n.min(self.rx_cap as usize - at);
        mem.read(self.rx_at + at, &mut out[..first]);
        mem.read(self.rx_at, &mut out[first..n]);
        n
    }

    /// Hands `n` read bytes back (at most what is readable): stores `rx_tail`. `true` = the
    /// stack asked for a kick (`rx_want_kick`) — then [`take_kick`] on the session.
    pub fn consume<M: SharedMem + ?Sized>(&mut self, mem: &M, n: usize) -> bool {
        let n = n.min(self.readable(mem));
        if n == 0 {
            return false;
        }
        self.tail = self.tail.wrapping_add(n as u64);
        mem.store64(tcp::RX_TAIL, self.tail);
        mem.load32(tcp::RX_WANT_KICK) != 0
    }

    /// The bytes the current lease still takes; `None` while no lease is out, the last commit
    /// waits for its next epoch, or a lease is being replaced (ask again). Picks up a grown
    /// `tx_len` within the epoch. The epoch is read first and re-checked after the triple.
    pub fn lease<M: SharedMem + ?Sized>(&mut self, mem: &M) -> Option<usize> {
        let epoch = mem.load32(tcp::TX_EPOCH);
        if epoch == 0 || epoch == self.committed {
            return None;
        }
        let off = mem.load32(tcp::TX_OFF) & (self.tx_cap - 1);
        let len = mem.load32(tcp::TX_LEN).min(self.tx_cap);
        if mem.load32(tcp::TX_EPOCH) != epoch {
            return None;
        }
        let held = match self.held {
            Some(mut h) if h.lease.epoch == epoch => {
                h.lease.len = h.lease.len.max(len);
                h
            }
            _ => Held { lease: Lease { epoch, off, len }, filled: 0 },
        };
        self.held = Some(held);
        Some((held.lease.len - held.filled) as usize)
    }

    /// Writes up to the lease's remaining bytes of `src` at `(tx_off + filled + i) mod 2^t`.
    /// Returns how many (0 without a lease — call [`Self::lease`] first).
    pub fn write<M: SharedMem + ?Sized>(&mut self, mem: &M, src: &[u8]) -> usize {
        let Some(held) = self.held.as_mut() else {
            return 0;
        };
        let n = src.len().min((held.lease.len - held.filled) as usize);
        let at = ((held.lease.off + held.filled) & (self.tx_cap - 1)) as usize;
        let first = n.min(self.tx_cap as usize - at);
        mem.write(self.tx_at + at, &src[..first]);
        mem.write(self.tx_at, &src[first..n]);
        held.filled += n as u32;
        n
    }

    /// Bytes written into the current lease and not yet committed.
    pub fn filled(&self) -> usize {
        self.held.map_or(0, |h| h.filled as usize)
    }

    /// The ONE commit of the current lease: stores `tx_commit = (epoch, filled)`. `true` = stored
    /// — then [`take_kick`] on the session; no writing until [`Self::lease`] sees the next epoch.
    /// Nothing written → `false`, the lease stays.
    pub fn commit<M: SharedMem + ?Sized>(&mut self, mem: &M) -> bool {
        match self.held {
            Some(h) if h.filled > 0 => {
                mem.store64(tcp::TX_COMMIT, tx_commit(h.lease.epoch, h.filled));
                self.committed = h.lease.epoch;
                self.held = None;
                true
            }
            _ => false,
        }
    }

    /// Asks for (or stops asking for) WRITABLE events. After asking, check [`Self::lease`] once
    /// more before waiting — the stack's edge loads this word after its own store.
    pub fn want_writable<M: SharedMem + ?Sized>(&mut self, mem: &M, on: bool) {
        if on != self.want {
            mem.store32(tcp::TX_WANT, u32::from(on));
            self.want = on;
        }
    }
}
