// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The SD host service's side of the SDIO transport (RFC-0135): takes the client's operations out
//! of the ring, checks each against the function's bounds, runs it on the [`Card`] and answers.
//! Pure over the card, so the model card and the controller run the same code.
//!
//! INVARIANTS:
//! - An operation is copied out once and passes [`Limits::check`] before the card is asked anything.
//! - Every operation gets exactly one completion, and its slot is reserved before it is taken: a
//!   client with more operations out than the ring has slots broke the contract, nobody waits.
//! - After an operation that did not end well the rest of its sequence is answered `Skipped`.
//! - Completions are published at the end of a sequence, with an interrupt's reads, and when the
//!   request ring is empty; so a sequence costs at most one notify out.
//! - The card's interrupt is masked before the held operations run and stays masked until the next
//!   `OnIrq`; they never run in the middle of a sequence.
//! - One pass touches the card at most [`PASS_OPS`] times (and once for each held operation) and
//!   never waits longer than [`SPIN_US`] in place: a longer gap is a time the loop comes back at.

use alloc::vec::Vec;

use nexus_abi::SharedMem;

use super::ops::{self, Done, Kind, Limits, Op, Refused, Status, DONE_BYTES, OP_BYTES};
use super::{Facts, Header, OFF_BUS, SLOTS};
use crate::shared_ring::{Consumer, Producer, Ring, RingError};

/// The most operations of one pass.
pub const PASS_OPS: u32 = 64;
/// The longest gap waited for in place, below the cost of a hop to another process.
pub const SPIN_US: u32 = 20;

/// Where an access goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct At {
    pub func: u8,
    pub addr: u32,
    /// The address stays while the bytes move.
    pub fixed: bool,
}

/// Why an access did not end well. The card has recovered its line already; it never repeats an
/// access by itself, because it cannot know which address is a queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fail {
    pub status: Status,
    pub aux: u32,
}

/// The enumerated card behind its controller. Every argument is inside the function's bounds.
pub trait Card {
    /// CMD52; with `write` the byte is written, with `back` the register is read after it.
    fn byte(&mut self, at: At, write: Option<u8>, back: bool) -> Result<u8, Fail>;
    /// CMD53, 1, 2 or 4 bytes.
    fn read(&mut self, at: At, len: u32) -> Result<u32, Fail>;
    /// CMD53, 1, 2 or 4 bytes.
    fn write(&mut self, at: At, len: u32, value: u32) -> Result<(), Fail>;
    /// CMD53 into the object at byte `offset`, no copy.
    fn read_data(&mut self, at: At, offset: usize, len: u32) -> Result<(), Fail>;
    /// CMD53 out of the object at byte `offset`, no copy.
    fn write_data(&mut self, at: At, offset: usize, len: u32) -> Result<(), Fail>;
    /// Lets the card's interrupt through, or masks it.
    fn card_irq(&mut self, on: bool);
    /// Whether the bus was tuned again since the last call.
    fn take_retuned(&mut self) -> bool {
        false
    }
    /// The time (ns).
    fn now(&self) -> u64;
    /// Waits in place, at most [`SPIN_US`].
    fn pause_us(&mut self, us: u32);
}

/// What the loop does after a pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Nothing to do: sleep until a notify or the card's interrupt.
    Sleep,
    /// More is waiting.
    Again,
    /// An operation waits until this time (ns); a notify or the interrupt does not hurry it.
    At(u64),
}

/// The outcome of a pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub struct Pass {
    /// Send the client ONE notify.
    pub notify: bool,
    pub next: Next,
}

/// The counters of the service's stats line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub ops: u64,
    pub seqs: u64,
    pub notify_out: u64,
    pub card_irq: u64,
    pub failed: u64,
    pub refused: u64,
}

/// An operation that waits for a time.
#[derive(Clone, Copy)]
struct Waiting {
    op: Op,
    tries: u32,
    until: u64,
}

/// The operations that run with the card's interrupt.
#[derive(Default)]
struct Group {
    /// Their `OnIrq`, until all it announced are here.
    arming: Option<Op>,
    held: Vec<Op>,
    armed: bool,
}

/// The host's side; it made the object.
pub struct HostSide<M> {
    mem: M,
    limits: Limits,
    data_at: usize,
    req: Consumer<M>,
    done: Producer<M>,
    /// Completions written and not published.
    staged: u32,
    notify: bool,
    /// Card accesses left in this pass.
    budget: u32,
    /// A sequence began and its end was not answered.
    open: bool,
    skipping: bool,
    gone: bool,
    irq: bool,
    waiting: Option<Waiting>,
    group: Group,
    stats: Stats,
}

impl<M: SharedMem + Clone> HostSide<M> {
    /// Writes the header and two empty rings into `mem` ([`super::object_bytes`] long, zero).
    /// Share the object only afterwards.
    pub fn create(mem: M, facts: Facts, data_bytes: usize) -> Result<Self, RingError> {
        let header = Header::create(&mem, facts, data_bytes)?;
        let req = Ring::init(mem.clone(), header.req_at, OP_BYTES, SLOTS)?.into_consumer();
        let done = Ring::init(mem.clone(), header.done_at, DONE_BYTES, SLOTS)?.into_producer();
        Ok(Self {
            mem,
            limits: header.limits(),
            data_at: header.data_at,
            req,
            done,
            staged: 0,
            notify: false,
            budget: 0,
            open: false,
            skipping: false,
            gone: false,
            irq: false,
            waiting: None,
            group: Group::default(),
            stats: Stats::default(),
        })
    }
}

impl<M: SharedMem> HostSide<M> {
    /// Publishes the bus word of a function that answers (then notify the client).
    pub fn set_bus(&self, word: u32) {
        self.mem.store32(OFF_BUS, word);
    }

    /// The card is gone for good: whatever waits is answered `BusGone`, and so is all that comes.
    /// `true` = send the client ONE notify.
    pub fn bus_gone(&mut self) -> Result<bool, RingError> {
        self.gone = true;
        self.mem.store32(OFF_BUS, 0);
        if let Some(w) = self.waiting.take() {
            self.answer(&w.op, Status::BusGone, 0, 0)?;
        }
        self.drop_held(Status::BusGone)?;
        self.flush()?;
        Ok(self.take_notify())
    }

    /// The counters so far.
    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// The card's interrupt fired; what is held runs in the next pass. Mask the line first.
    pub fn on_card_irq(&mut self) {
        self.irq = true;
    }

    /// One pass. `Err` = the client broke a ring or its bound: the object is void for good.
    pub fn pass(&mut self, card: &mut impl Card) -> Result<Pass, RingError> {
        self.req.sleep_disarm();
        self.budget = PASS_OPS;
        let next = self.run(card)?;
        Ok(Pass { notify: self.take_notify(), next })
    }

    fn take_notify(&mut self) -> bool {
        let notify = core::mem::take(&mut self.notify);
        self.stats.notify_out += u64::from(notify);
        notify
    }

    fn run(&mut self, card: &mut impl Card) -> Result<Next, RingError> {
        while self.budget > 0 {
            if let Some(w) = self.waiting {
                if card.now() < w.until {
                    return Ok(Next::At(w.until));
                }
                self.waiting = None;
                self.resume(w, card)?;
                continue;
            }
            if self.irq && self.group.armed && !self.open {
                self.deliver(card)?;
                continue;
            }
            if self.req.available()? == 0 {
                self.flush()?;
                return Ok(if self.req.sleep_arm()? { Next::Sleep } else { Next::Again });
            }
            if self.done.free()? <= self.staged + self.owed() {
                return Err(RingError::PeerIndex);
            }
            let mut raw = [0u8; OP_BYTES];
            self.req.slot_read(0, &mut raw)?;
            // The client never waits for space: its ring holds all it may have out.
            self.req.consume(1)?;
            self.budget -= 1;
            self.take(&raw, card)?;
        }
        Ok(Next::Again)
    }

    /// Operations taken that are answered later.
    fn owed(&self) -> u32 {
        self.group.held.len() as u32 + u32::from(self.group.arming.is_some())
    }

    fn take(&mut self, raw: &[u8; OP_BYTES], card: &mut impl Card) -> Result<(), RingError> {
        self.stats.ops += 1;
        self.open = true;
        let checked = self.limits.check(raw);
        // Of a refused one: its tag, and whether the sequence ends here. Enough to answer it.
        let op = checked.unwrap_or_else(|Refused { tag, ends }| {
            let flags = if ends { ops::END } else { 0 };
            Op { tag, flags, ..Op::new(Kind::Delay) }
        });
        if self.skipping {
            return self.answer(&op, Status::Skipped, 0, 0);
        }
        if checked.is_err() {
            return self.refuse(&op);
        }
        if self.gone {
            self.drop_arming()?;
            return self.answer(&op, Status::BusGone, 0, 0);
        }
        match self.group.arming {
            None => self.execute(op, card),
            Some(on) if op.kind.can_be_held() => self.hold(on, op, card),
            Some(_) => self.refuse(&op),
        }
    }

    fn refuse(&mut self, op: &Op) -> Result<(), RingError> {
        self.stats.refused += 1;
        self.drop_arming()?;
        self.answer(op, Status::Refused, 0, 0)
    }

    /// Takes one operation for the interrupt. With the last one the line is let through and the
    /// `OnIrq` answered, as the end of its sequence when the last one was.
    fn hold(&mut self, on: Op, op: Op, card: &mut impl Card) -> Result<(), RingError> {
        let n = self.group.held.len() as u32 + 1;
        if n < on.a && op.ends() {
            // The sequence ends before all that was announced came.
            return self.refuse(&op);
        }
        self.group.held.push(op);
        if n < on.a {
            return Ok(());
        }
        self.group.arming = None;
        self.group.armed = true;
        self.irq = false;
        card.card_irq(true);
        self.answer(&Op { flags: op.flags & ops::END, ..on }, Status::Ok, 0, 0)
    }

    fn execute(&mut self, op: Op, card: &mut impl Card) -> Result<(), RingError> {
        match op.kind {
            // One group at a time, and one that nothing can follow is none.
            Kind::OnIrq if self.group.armed || op.ends() => self.refuse(&op),
            Kind::OnIrq => {
                self.group.arming = Some(op);
                Ok(())
            }
            Kind::IrqOff => {
                card.card_irq(false);
                self.drop_held(Status::Skipped)?;
                self.answer(&op, Status::Ok, 0, 0)
            }
            Kind::Until => self.resume(Waiting { op, tries: 0, until: 0 }, card),
            Kind::Delay if op.a <= SPIN_US => {
                card.pause_us(op.a);
                self.answer(&op, Status::Ok, 0, 0)
            }
            Kind::Delay => {
                self.waiting = Some(Waiting { op, tries: 0, until: after(card.now(), op.a) });
                Ok(())
            }
            _ => {
                let end = access(&op, self.data_at, card);
                self.settle(&op, end, card)
            }
        }
    }

    /// The due step of an operation that waits: the delay is over, or the next reads of a wait.
    fn resume(&mut self, mut w: Waiting, card: &mut impl Card) -> Result<(), RingError> {
        let op = w.op;
        if op.kind == Kind::Delay {
            return self.answer(&op, Status::Ok, 0, 0);
        }
        let (tries, gap) = op.tries_and_gap();
        loop {
            w.tries += 1;
            self.budget = self.budget.saturating_sub(1);
            // One byte goes by CMD52: a function whose power is off answers nothing else.
            let read = match op.len {
                1 => card.byte(at(&op), None, false).map(u32::from),
                len => card.read(at(&op), len),
            };
            let value = match read {
                Ok(value) => value,
                Err(fail) => return self.settle(&op, Err(fail), card),
            };
            if value & op.a == op.b {
                return self.settle(&op, Ok((value, w.tries)), card);
            }
            if w.tries >= tries {
                return self.answer(&op, Status::NotMet, value, w.tries);
            }
            if gap > SPIN_US || self.budget == 0 {
                self.waiting = Some(Waiting { until: after(card.now(), gap), ..w });
                return Ok(());
            }
            card.pause_us(gap);
        }
    }

    /// Runs what waited for the interrupt; the first that fails ends it for the rest.
    fn deliver(&mut self, card: &mut impl Card) -> Result<(), RingError> {
        card.card_irq(false);
        self.irq = false;
        self.group.armed = false;
        self.stats.card_irq += 1;
        let held = core::mem::take(&mut self.group.held);
        let mut failed = false;
        for (i, op) in held.iter().enumerate() {
            let end = if failed {
                Err(Fail { status: Status::Skipped, aux: 0 })
            } else {
                access(op, self.data_at, card)
            };
            self.stats.failed += u64::from(!failed && end.is_err());
            failed |= end.is_err();
            self.stage(outcome(op.tag, end, irq_flags(i, held.len()) | retuned(card)))?;
        }
        self.flush()
    }

    /// Answers what waits for an interrupt that will not come any more.
    fn drop_held(&mut self, status: Status) -> Result<(), RingError> {
        if !core::mem::take(&mut self.group.armed) {
            return Ok(());
        }
        self.irq = false;
        let held = core::mem::take(&mut self.group.held);
        for (i, op) in held.iter().enumerate() {
            let end = Err(Fail { status, aux: 0 });
            self.stage(outcome(op.tag, end, irq_flags(i, held.len())))?;
        }
        Ok(())
    }

    /// An `OnIrq` that does not come about: it and what was taken for it are answered.
    fn drop_arming(&mut self) -> Result<(), RingError> {
        let Some(on) = self.group.arming.take() else { return Ok(()) };
        let end = Err(Fail { status: Status::Skipped, aux: 0 });
        self.stage(outcome(on.tag, end, 0))?;
        for op in core::mem::take(&mut self.group.held) {
            self.stage(outcome(op.tag, end, 0))?;
        }
        Ok(())
    }

    fn settle(
        &mut self,
        op: &Op,
        end: Result<(u32, u32), Fail>,
        card: &mut impl Card,
    ) -> Result<(), RingError> {
        self.finish(op, outcome(op.tag, end, retuned(card)))
    }

    fn answer(&mut self, op: &Op, status: Status, value: u32, aux: u32) -> Result<(), RingError> {
        self.finish(op, Done { tag: op.tag, status, flags: 0, value, aux })
    }

    /// The completion of a sequence's operation; with its last one the sequence is published.
    fn finish(&mut self, op: &Op, mut done: Done) -> Result<(), RingError> {
        if !matches!(done.status, Status::Ok | Status::Skipped) {
            self.stats.failed += 1;
            self.skipping = true;
        }
        if !op.ends() {
            return self.stage(done);
        }
        done.flags |= ops::END;
        self.stage(done)?;
        self.open = false;
        self.skipping = false;
        self.stats.seqs += 1;
        self.flush()
    }

    fn stage(&mut self, done: Done) -> Result<(), RingError> {
        self.done.slot_write(self.staged, &done.encode())?;
        self.staged += 1;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), RingError> {
        let n = core::mem::take(&mut self.staged);
        self.notify |= self.done.publish(n)?;
        Ok(())
    }
}

fn after(now: u64, us: u32) -> u64 {
    now.saturating_add(u64::from(us) * 1000)
}

fn at(op: &Op) -> At {
    At { func: op.func, addr: op.addr, fixed: op.flags & ops::FIXED != 0 }
}

fn irq_flags(i: usize, n: usize) -> u16 {
    ops::FROM_IRQ | if i + 1 == n { ops::END } else { 0 }
}

fn retuned(card: &mut impl Card) -> u16 {
    if card.take_retuned() {
        ops::RETUNED
    } else {
        0
    }
}

fn outcome(tag: u32, end: Result<(u32, u32), Fail>, flags: u16) -> Done {
    match end {
        Ok((value, aux)) => Done { tag, status: Status::Ok, flags, value, aux },
        Err(Fail { status, aux }) => Done { tag, status, flags, value: 0, aux },
    }
}

/// The accesses that end at once: a value and an auxiliary number.
fn access(op: &Op, data_at: usize, card: &mut impl Card) -> Result<(u32, u32), Fail> {
    let to = at(op);
    let offset = data_at + op.a as usize;
    match op.kind {
        Kind::Rw8 => {
            let write = (op.flags & ops::WRITE != 0).then_some(op.a as u8);
            let value = card.byte(to, write, op.flags & ops::READ_BACK != 0)?;
            Ok((value.into(), 0))
        }
        Kind::Rd => Ok((card.read(to, op.len)?, 0)),
        Kind::Wr => card.write(to, op.len, op.a).map(|()| (0, 0)),
        Kind::Masked => {
            let value = card.read(to, op.len)? & !op.b | op.a;
            card.write(to, op.len, value).map(|()| (value, 0))
        }
        Kind::RdData => card.read_data(to, offset, op.len).map(|()| (0, op.len)),
        Kind::WrData => card.write_data(to, offset, op.len).map(|()| (0, op.len)),
        // Not accesses: `execute` runs them.
        Kind::Until | Kind::Delay | Kind::OnIrq | Kind::IrqOff => Ok((0, 0)),
    }
}
