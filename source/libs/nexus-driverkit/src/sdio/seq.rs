// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! A sequence: operations that run in order and have one outcome (RFC-0135). The chip driver writes
//! its register work as sequences; only a read whose value decides the NEXT register ends one.
//! After an operation that did not end well the rest does not run. Pure.

use alloc::vec::Vec;

use super::ops::{self, Done, Kind, Op, Status};

/// The most operations of one sequence.
pub const MAX_OPS: usize = 128;

/// The value an operation brings back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Val(u16);

/// A value read when the card's interrupt fires.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Held(u8);

/// A run of operations and, once it ran, how each ended. Reused after [`Self::clear`].
#[derive(Debug, Default)]
pub struct Seq {
    ops: Vec<Op>,
    done: Vec<Option<Done>>,
    /// Operations the ring's bound had no room for.
    beyond: usize,
}

impl Seq {
    /// No operation yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Empty again; its memory stays.
    pub fn clear(&mut self) {
        self.ops.clear();
        self.done.clear();
        self.beyond = 0;
    }

    /// Operations in it.
    pub fn len(&self) -> usize {
        self.ops.len()
    }

    /// Whether it has none.
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// Whether `more` operations still fit.
    pub fn has_room(&self, more: usize) -> bool {
        self.ops.len() + more <= MAX_OPS
    }

    fn push(&mut self, op: Op) -> Val {
        if !self.has_room(1) {
            self.beyond += 1;
            return Val(u16::MAX);
        }
        self.ops.push(op);
        Val((self.ops.len() - 1) as u16)
    }

    fn reg(&mut self, kind: Kind, addr: u32, len: u32, a: u32, b: u32) -> Val {
        self.push(Op { addr, len, a, b, ..Op::new(kind) })
    }

    /// CMD52: reads one byte.
    pub fn get8(&mut self, addr: u32) -> Val {
        self.push(Op { addr, ..Op::new(Kind::Rw8) })
    }

    /// CMD52: writes one byte.
    pub fn put8(&mut self, addr: u32, value: u8) {
        self.push(Op { addr, a: value.into(), flags: ops::WRITE, ..Op::new(Kind::Rw8) });
    }

    /// Reads one byte.
    pub fn rd8(&mut self, addr: u32) -> Val {
        self.reg(Kind::Rd, addr, 1, 0, 0)
    }

    /// Reads two bytes.
    pub fn rd16(&mut self, addr: u32) -> Val {
        self.reg(Kind::Rd, addr, 2, 0, 0)
    }

    /// Reads four bytes.
    pub fn rd32(&mut self, addr: u32) -> Val {
        self.reg(Kind::Rd, addr, 4, 0, 0)
    }

    /// Writes one byte.
    pub fn wr8(&mut self, addr: u32, value: u8) {
        self.reg(Kind::Wr, addr, 1, value.into(), 0);
    }

    /// Writes two bytes.
    pub fn wr16(&mut self, addr: u32, value: u16) {
        self.reg(Kind::Wr, addr, 2, value.into(), 0);
    }

    /// Writes four bytes.
    pub fn wr32(&mut self, addr: u32, value: u32) {
        self.reg(Kind::Wr, addr, 4, value, 0);
    }

    /// Reads one byte, clears `clear`, sets `set`, writes it back.
    pub fn masked8(&mut self, addr: u32, clear: u8, set: u8) -> Val {
        self.reg(Kind::Masked, addr, 1, set.into(), clear.into())
    }

    /// The same for two bytes.
    pub fn masked16(&mut self, addr: u32, clear: u16, set: u16) -> Val {
        self.reg(Kind::Masked, addr, 2, set.into(), clear.into())
    }

    /// The same for four bytes.
    pub fn masked32(&mut self, addr: u32, clear: u32, set: u32) -> Val {
        self.reg(Kind::Masked, addr, 4, set, clear)
    }

    /// Reads `len` (1, 2, 4) bytes until `value & mask == want`: at most `tries` reads,
    /// `gap_us` apart. A wait that is not met ends the sequence. One byte is read by CMD52.
    pub fn until(
        &mut self,
        addr: u32,
        len: u32,
        mask: u32,
        want: u32,
        tries: u16,
        gap_us: u16,
    ) -> Val {
        let c = u32::from(tries) | u32::from(gap_us) << 16;
        self.push(Op { addr, len, a: mask, b: want, c, ..Op::new(Kind::Until) })
    }

    /// Waits `us` microseconds.
    pub fn delay_us(&mut self, us: u32) {
        self.push(Op { a: us, ..Op::new(Kind::Delay) });
    }

    /// Reads `len` bytes from `addr` into the data area at `at`; `queue`: the address stays.
    pub fn rd_data(&mut self, addr: u32, queue: bool, at: u32, len: u32) -> Val {
        self.data(Kind::RdData, addr, queue, at, len)
    }

    /// Writes `len` bytes of the data area at `at` to `addr`; `queue`: the address stays.
    pub fn wr_data(&mut self, addr: u32, queue: bool, at: u32, len: u32) -> Val {
        self.data(Kind::WrData, addr, queue, at, len)
    }

    fn data(&mut self, kind: Kind, addr: u32, queue: bool, at: u32, len: u32) -> Val {
        let flags = if queue { ops::FIXED } else { 0 };
        self.push(Op { addr, len, a: at, flags, ..Op::new(kind) })
    }

    /// Arms the card's interrupt once: when it fires the host runs what `reads` adds and brings
    /// the values with the wake. What `reads` returns (its [`Held`]s) comes back.
    pub fn on_irq<R>(&mut self, reads: impl FnOnce(&mut HeldOps<'_>) -> R) -> R {
        let at = self.push(Op::new(Kind::OnIrq));
        let mut held = HeldOps { seq: self, n: 0 };
        let back = reads(&mut held);
        let n = held.n;
        if let Some(op) = self.ops.get_mut(usize::from(at.0)) {
            op.a = n.into();
        }
        back
    }

    /// Masks the card's interrupt and drops what waits for it.
    pub fn irq_off(&mut self) {
        self.push(Op::new(Kind::IrqOff));
    }

    /// The value of an operation that ran; 0 for one that did not.
    pub fn value(&self, v: Val) -> u32 {
        self.done.get(usize::from(v.0)).copied().flatten().map_or(0, |d| d.value)
    }

    /// The completion of an operation that ended.
    pub fn done(&self, v: Val) -> Option<Done> {
        self.done.get(usize::from(v.0)).copied().flatten()
    }

    /// The first operation that did not end well, by its place.
    pub fn failed(&self) -> Option<(usize, Done)> {
        let bad = |d: &Done| !matches!(d.status, Status::Ok | Status::Skipped);
        self.done.iter().enumerate().find_map(|(i, d)| d.filter(bad).map(|d| (i, d)))
    }

    /// Operation `i` as written, for a log line about a failure.
    pub fn op(&self, i: usize) -> Option<&Op> {
        self.ops.get(i)
    }

    /// Whether everything asked for is in it (nothing was dropped at the bound).
    pub(super) fn whole(&self) -> bool {
        self.beyond == 0
    }

    /// The operations on the wire: function, tags from `first` on, the last one marked.
    pub(super) fn wire(&self, func: u8, first: u32) -> impl Iterator<Item = Op> + '_ {
        let last = self.ops.len().saturating_sub(1);
        self.ops.iter().enumerate().map(move |(i, op)| Op {
            func: if matches!(op.kind, Kind::Delay | Kind::OnIrq | Kind::IrqOff) {
                0
            } else {
                func
            },
            tag: first.wrapping_add(i as u32),
            flags: op.flags | if i == last { ops::END } else { 0 },
            ..*op
        })
    }

    pub(super) fn begin(&mut self) {
        self.done.clear();
        self.done.resize(self.ops.len(), None);
    }

    /// Takes a completion of operation `i`; `false` = it is not one of this sequence's.
    pub(super) fn complete(&mut self, i: usize, done: Done) -> bool {
        match self.done.get_mut(i) {
            Some(slot) => {
                *slot = Some(done);
                true
            }
            None => false,
        }
    }
}

/// The reads that run when the interrupt fires.
pub struct HeldOps<'s> {
    seq: &'s mut Seq,
    n: u8,
}

impl HeldOps<'_> {
    fn held(&mut self) -> Held {
        self.n += 1;
        Held(self.n - 1)
    }

    /// Reads four bytes.
    pub fn rd32(&mut self, addr: u32) -> Held {
        self.seq.rd32(addr);
        self.held()
    }

    /// Reads two bytes.
    pub fn rd16(&mut self, addr: u32) -> Held {
        self.seq.rd16(addr);
        self.held()
    }

    /// Writes four bytes (an acknowledge).
    pub fn wr32(&mut self, addr: u32, value: u32) -> Held {
        self.seq.wr32(addr, value);
        self.held()
    }

    /// Reads into the data area.
    pub fn rd_data(&mut self, addr: u32, queue: bool, at: u32, len: u32) -> Held {
        self.seq.rd_data(addr, queue, at, len);
        self.held()
    }
}

/// What came with one interrupt of the card.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Delivery(pub(super) Vec<Done>);

impl Delivery {
    /// The value of a held read; `None` when it did not end well.
    pub fn value(&self, h: Held) -> Option<u32> {
        self.0.get(usize::from(h.0)).filter(|d| d.status == Status::Ok).map(|d| d.value)
    }

    /// Whether every held operation ended well.
    pub fn ok(&self) -> bool {
        self.0.iter().all(|d| d.status == Status::Ok)
    }
}
