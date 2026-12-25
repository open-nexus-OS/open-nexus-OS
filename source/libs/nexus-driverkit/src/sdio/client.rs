// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The function driver's side of the SDIO transport (RFC-0135): hands sequences over, takes them
//! back when they ran, and brings what the card's interrupt read. Pure: the two endpoints are the
//! caller's ([`Host`]), so a model card runs the same chip code as the board.
//!
//! INVARIANTS:
//! - At most [`SLOTS`] operations are out (published and not taken back): neither ring ever fills.
//! - Sequences end in the order they were handed over; an interrupt's reads come between them.
//! - A completion that belongs to nothing that is out ends the object (`Broken`): no value of it
//!   is used.

use alloc::collections::VecDeque;

use nexus_abi::SharedMem;

use super::ops::{Done, Kind, Op, Status, DONE_BYTES, OP_BYTES};
use super::seq::{Delivery, Seq};
use super::{Facts, Header, OFF_BUS, SLOTS};
use crate::shared_ring::{Consumer, Producer, Ring, RingError};

/// Why the bus did not do what was asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BusError {
    /// The rings are not what they should be; the driver starts over.
    Broken,
    /// More operations than one sequence holds.
    TooLong,
    /// Too many operations are out; take events first.
    Full,
    /// The host service is gone, or its card.
    Gone,
    /// An operation of the sequence did not end well.
    Failed { op: Op, done: Done },
}

impl From<RingError> for BusError {
    fn from(_: RingError) -> Self {
        Self::Broken
    }
}

/// The host service, as the client reaches it.
pub trait Host {
    /// Sends it ONE notify, never blocking.
    fn notify(&mut self);
    /// Sleeps until its notify. `Err` = nothing will wake this side any more.
    fn sleep(&mut self) -> Result<(), BusError>;
}

/// A sequence handed over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket(u32);

/// What came back.
#[derive(Debug)]
pub enum Event {
    /// A sequence ran; [`Seq::failed`] says whether to its end.
    Ran(Ticket, Seq),
    /// The card's interrupt fired and its reads ran. The interrupt stays masked until the next
    /// [`Seq::on_irq`].
    Irq(Delivery),
}

struct Out {
    first: u32,
    seq: Seq,
}

/// The client's side; it holds a clone of the object.
pub struct ClientSide<M> {
    mem: M,
    header: Header,
    req: Producer<M>,
    done: Consumer<M>,
    next_tag: u32,
    out: u32,
    running: VecDeque<Out>,
    /// The first tag and the number of the operations that wait for the interrupt.
    held: Option<(u32, u32)>,
    delivery: Delivery,
    /// Events [`Self::run`] met while it waited for its own.
    later: VecDeque<Event>,
}

impl<M: SharedMem + Clone> ClientSide<M> {
    /// Reads the object's header once and takes the client's ends of its rings.
    pub fn attach(mem: M) -> Result<Self, RingError> {
        let header = Header::read(&mem)?;
        let req = Ring::attach(mem.clone(), header.req_at, OP_BYTES, SLOTS)?.into_producer();
        let done = Ring::attach(mem.clone(), header.done_at, DONE_BYTES, SLOTS)?.into_consumer();
        Ok(Self {
            mem,
            header,
            req,
            done,
            next_tag: 0,
            out: 0,
            running: VecDeque::new(),
            held: None,
            delivery: Delivery::default(),
            later: VecDeque::new(),
        })
    }
}

impl<M: SharedMem> ClientSide<M> {
    /// The function as the host opened it.
    pub fn facts(&self) -> Facts {
        self.header.facts
    }

    /// The bus word ([`super::BUS_UP`], a generation, the clock).
    pub fn bus(&self) -> u32 {
        self.mem.load32(OFF_BUS)
    }

    /// Bytes of the data area.
    pub fn data_bytes(&self) -> usize {
        self.header.data_bytes
    }

    /// Copies `src` into the data area at `at`; `false` (nothing written) outside it.
    pub fn data_write(&self, at: u32, src: &[u8]) -> bool {
        let inside = self.data_inside(at, src.len());
        if let Some(from) = inside {
            self.mem.write(from, src);
        }
        inside.is_some()
    }

    /// Copies from the data area at `at`; `false` (`out` untouched) outside it.
    pub fn data_read(&self, at: u32, out: &mut [u8]) -> bool {
        let inside = self.data_inside(at, out.len());
        if let Some(from) = inside {
            self.mem.read(from, out);
        }
        inside.is_some()
    }

    fn data_inside(&self, at: u32, len: usize) -> Option<usize> {
        let end = (at as usize).checked_add(len)?;
        (end <= self.header.data_bytes).then_some(self.header.data_at + at as usize)
    }

    /// Hands `seq` over. It comes back as [`Event::Ran`]; on an error at once.
    pub fn submit(
        &mut self,
        mut seq: Seq,
        host: &mut impl Host,
    ) -> Result<Ticket, (Seq, BusError)> {
        let n = seq.len() as u32;
        if !seq.whole() || n == 0 {
            return Err((seq, BusError::TooLong));
        }
        if self.out + n > SLOTS {
            return Err((seq, BusError::Full));
        }
        let first = self.next_tag;
        match self.publish(&seq, first) {
            Ok(true) => host.notify(),
            Ok(false) => {}
            Err(broken) => return Err((seq, broken)),
        }
        seq.begin();
        self.next_tag = first.wrapping_add(n);
        self.out += n;
        self.running.push_back(Out { first, seq });
        Ok(Ticket(first))
    }

    fn publish(&mut self, seq: &Seq, first: u32) -> Result<bool, BusError> {
        let n = seq.len() as u32;
        if self.req.free()? < n {
            return Err(BusError::Broken);
        }
        for (i, op) in seq.wire(self.header.facts.func, first).enumerate() {
            self.req.slot_write(i as u32, &op.encode())?;
        }
        Ok(self.req.publish(n)?)
    }

    /// The next thing that came back; `None` = nothing yet. Never blocks.
    pub fn next_event(&mut self) -> Result<Option<Event>, BusError> {
        match self.later.pop_front() {
            Some(event) => Ok(Some(event)),
            None => self.harvest(),
        }
    }

    fn harvest(&mut self) -> Result<Option<Event>, BusError> {
        while self.done.available()? > 0 {
            let mut raw = [0u8; DONE_BYTES];
            self.done.slot_read(0, &mut raw)?;
            // The host never waits for space: this side has no more out than the ring holds.
            self.done.consume(1)?;
            let done = Done::decode(&raw).ok_or(BusError::Broken)?;
            self.out = self.out.checked_sub(1).ok_or(BusError::Broken)?;
            let event = if done.from_irq() { self.take_held(done)? } else { self.take_ran(done)? };
            if event.is_some() {
                return Ok(event);
            }
        }
        Ok(None)
    }

    fn take_held(&mut self, done: Done) -> Result<Option<Event>, BusError> {
        let (first, n) = self.held.ok_or(BusError::Broken)?;
        let got = self.delivery.0.len() as u32;
        // In order, and the last one marked.
        if done.tag != first.wrapping_add(got) || done.ends() != (got + 1 == n) {
            return Err(BusError::Broken);
        }
        self.delivery.0.push(done);
        if !done.ends() {
            return Ok(None);
        }
        self.held = None;
        let delivery = core::mem::take(&mut self.delivery);
        // Dropped by `irq_off`: there was no interrupt.
        let dropped = delivery.0.first().is_some_and(|d| d.status == Status::Skipped);
        Ok((!dropped).then_some(Event::Irq(delivery)))
    }

    fn take_ran(&mut self, done: Done) -> Result<Option<Event>, BusError> {
        let running = self.running.front_mut().ok_or(BusError::Broken)?;
        let i = done.tag.wrapping_sub(running.first);
        let op = running.seq.op(i as usize).copied().ok_or(BusError::Broken)?;
        if !running.seq.complete(i as usize, done) {
            return Err(BusError::Broken);
        }
        if op.kind == Kind::OnIrq && done.status == Status::Ok {
            self.held = Some((done.tag.wrapping_add(1), op.a));
        }
        if !done.ends() {
            return Ok(None);
        }
        let ended = self.running.pop_front();
        Ok(ended.map(|out| Event::Ran(Ticket(out.first), out.seq)))
    }

    /// Runs `seq` to its end and gives it back with its values, sleeping in between: for the
    /// chip's start and its calibration. What else comes meanwhile waits for [`Self::next_event`].
    pub fn run(&mut self, seq: Seq, host: &mut impl Host) -> Result<Seq, BusError> {
        let mine = self.submit(seq, host).map_err(|(_, why)| why)?;
        loop {
            match self.harvest()? {
                Some(Event::Ran(ticket, seq)) if ticket == mine => {
                    return match seq.failed() {
                        None => Ok(seq),
                        Some((_, done)) if done.status == Status::BusGone => Err(BusError::Gone),
                        Some((i, done)) => {
                            let op = seq.op(i).copied().unwrap_or(Op::new(Kind::Delay));
                            Err(BusError::Failed { op, done })
                        }
                    };
                }
                Some(event) => self.later.push_back(event),
                None => {
                    if self.done.sleep_arm()? {
                        host.sleep()?;
                    }
                    self.done.sleep_disarm();
                }
            }
        }
    }

    /// Before parking: `true` = nothing came, sleep on the notify endpoint; `false` = take events
    /// first. Call [`Self::sleep_disarm`] on every wake.
    pub fn sleep_arm(&mut self) -> Result<bool, BusError> {
        Ok(self.later.is_empty() && self.done.sleep_arm()?)
    }

    /// Awake again: the host need not notify.
    pub fn sleep_disarm(&mut self) {
        self.done.sleep_disarm();
    }
}
