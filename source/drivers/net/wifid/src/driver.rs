// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The chip under one loop: started once, then driven by what comes back over the transport and by
//! the stack's ring. A wake brings the interrupt's reason and the length of what waits; one sequence
//! reads all of it and arms the interrupt again; the packets are looked at in this process's own
//! memory. The stack's frames go down in one sequence a pass, and nobody waits for it.
//!
//! INVARIANTS:
//! - One read is out at a time: the place it lands in is not written again before it was copied.
//! - Every error ends the driver ([`Stop`]); none is repaired here.
//! - A command that asked for its answer, and a scan, have a deadline; it is judged after what came
//!   was taken, and never while a read is out.
//! - Nothing the desk decided reaches the chip before its first answer.
//! - The stack's link comes up only when the chip answered every command before it: a frame handed
//!   down while a key is still on its way is lost, and nobody says so.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::vec::Vec;

use nexus_abi::SharedMem;
use nexus_driverkit::netring::shell::Passed;
use nexus_driverkit::sdio::client::{BusError, ClientSide, Event, Host, Ticket};
use nexus_driverkit::sdio::ops::{Kind, Op};
use nexus_driverkit::sdio::seq::{Delivery, Seq};
use nexus_driverkit::sdio::BUS_UP;
use nexus_driverkit::shared_ring::RingError;
use wlan_chip::bus::{Io, Sdio};
use wlan_chip::channel::{self, Commands, Receive, Waiting, RX_BYTES};
use wlan_chip::station::Sent;
use wlan_chip::transmit::Batch;
use wlan_chip::wire::{self, Answer, Command, RxKind};
use wlan_chip::{Error, Running, DEVICE, VENDOR};
use wlan_driver::desk::Desk;
use wlan_driver::port::{self, Port, Sender};

use crate::air::{Air, ScanLost};
use crate::firmware;
use crate::path::Lost;
use crate::quiet::Quiet;

/// How long a command may take to be carried out: what the open driver of the chip family gives it.
/// Measured on the stock system: 1.2 ms.
const ANSWER_NS: u64 = 100_000_000;
/// Events taken in one pass before the loop's other members get their turn.
const EVENTS: usize = 16;
/// The chip has no room and nothing is under way that would say when: the next look. A frame of
/// 1,500 bytes takes it 0.1 ms on a fast channel.
const LOOK_NS: u64 = 1_000_000;

/// The process around the driver, beside the endpoints of [`Host`].
pub trait Process: Host {
    /// The clock.
    fn now_ns(&self) -> u64;
    /// One line of the log.
    fn line(&mut self, line: &str);
    /// The chip answered; `line` is the readiness marker.
    fn ready(&mut self, line: &str);
}

/// Why the driver ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// The host service or its card is gone: not this process's fault.
    BusGone,
    /// The opened function is not the chip.
    Function { vendor: u16, device: u16 },
    /// The chip, or the bus to it.
    Chip(Error),
    /// The firmware did not say how a command went.
    NoAnswer(Command),
    /// It says that it did not carry one out.
    Refused { command: Command, result: u8 },
    /// A scan began and never ended.
    ScanLost,
    /// The stack broke the device ring.
    Stack(RingError),
}

impl From<Error> for Stop {
    fn from(error: Error) -> Self {
        match error {
            Error::Bus(BusError::Gone) => Self::BusGone,
            other => Self::Chip(other),
        }
    }
}

impl From<ScanLost> for Stop {
    fn from(_: ScanLost) -> Self {
        Self::ScanLost
    }
}

impl From<RingError> for Stop {
    fn from(error: RingError) -> Self {
        Self::Stack(error)
    }
}

impl From<BusError> for Stop {
    fn from(error: BusError) -> Self {
        Error::Bus(error).into()
    }
}

/// What came in, and what went out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Interrupts taken and reads of the queue.
    pub irqs: u64,
    pub reads: u64,
    pub bytes: u64,
    /// Events the driver knows, and those it does not.
    pub events: u64,
    pub unknown: u64,
    /// Management frames the station got, and those whose report did not come.
    pub frames: u64,
    pub unreported: u64,
    /// What nobody takes: damaged frames, packets of other kinds.
    pub others: u64,
    /// Reads whose packets did not fit their own lengths.
    pub bad: u64,
    /// Sequences of frames that went down, and looks for room between them.
    pub batches: u64,
    pub looks: u64,
    /// How long the bus had something of this driver to do, and the longest at once.
    pub bus_ns: u64,
    pub bus_max_ns: u64,
    /// Frames of the network that went no further.
    pub lost: Lost,
    /// The stack's ring.
    pub port: port::Stats,
}

/// A command whose answer is awaited: the last one that asked for it.
struct Awaited {
    sent: Sent,
    until_ns: u64,
}

/// What a chip that came up leaves to the loop.
struct Up {
    commands: Commands,
    air: Air,
    receive: Receive,
    asked: Sent,
}

/// The way of the stack's frames to the chip, for one pass.
struct Down<'a, M, P> {
    air: &'a mut Air,
    io: &'a mut Io<Sdio<M, P>>,
    /// The rules, the channel and the chip's room let a frame go; no more when one failed.
    open: bool,
    blocked: bool,
    error: Option<Error>,
}

impl<M: SharedMem, P: Process> Sender for Down<'_, M, P> {
    fn room(&mut self) -> bool {
        let room = self.open && self.error.is_none() && self.air.path().out().room();
        self.blocked |= !room;
        room
    }

    fn send(&mut self, ethernet: &[u8]) {
        self.error = self.air.path().send(self.io, ethernet).err();
    }
}

/// See the module.
pub struct Driver<M, P> {
    io: Io<Sdio<M, P>>,
    /// The stack's ring.
    port: Port<M>,
    commands: Commands,
    air: Air,
    receive: Receive,
    /// The read that is out, and the bytes that waited (0 = the interrupt was only armed again).
    reading: Option<(Ticket, u32)>,
    /// What the last read brought of a packet its end cut.
    packets: Vec<u8>,
    /// The frames under way to the chip, in the order they went.
    batches: VecDeque<(Ticket, Batch)>,
    /// Since when the bus has something to do.
    busy_ns: Option<u64>,
    /// The stack may have a frame for which the chip has no room.
    blocked: bool,
    /// The next look for it.
    look_ns: Option<u64>,
    awaited: Option<Awaited>,
    /// The stack may send and receive.
    open: bool,
    began_ns: u64,
    ready: bool,
    stats: Stats,
    quiet: Quiet,
}

impl<M: SharedMem + Clone, P: Process> Driver<M, P> {
    /// From an opened function to a radio that is a station and was asked for its first answer. It
    /// blocks in [`Host::sleep`] while the sequences run. `ring` = the memory of the stack's ring
    /// ([`Port::new`]), `began_ns` = when the function was asked for.
    pub fn start(client: ClientSide<M>, process: P, ring: M, began_ns: u64) -> Result<Self, Stop> {
        let facts = client.facts();
        if (facts.vendor, facts.device) != (VENDOR, DEVICE) {
            return Err(Stop::Function { vendor: facts.vendor, device: facts.device });
        }
        let mut io = Io::new(Sdio { client, host: process });
        let running = wlan_chip::start(&mut io, &firmware::IMAGE)?;
        let up = Self::bring_up(&mut io, running, began_ns).map_err(|why| behind(&mut io, why))?;
        let Up { commands, air, receive, asked } = up;
        let mut driver = Self {
            io,
            port: Port::new(ring, air.address())?,
            commands,
            air,
            receive,
            reading: None,
            packets: Vec::new(),
            batches: VecDeque::new(),
            busy_ns: None,
            blocked: false,
            look_ns: None,
            awaited: None,
            open: false,
            began_ns,
            ready: false,
            stats: Stats::default(),
            quiet: Quiet::default(),
        };
        driver.wait_for(asked)?;
        Ok(driver)
    }

    /// Behind the firmware's start: the radio, the first interrupt armed.
    fn bring_up(io: &mut Io<Sdio<M, P>>, running: Running, began_ns: u64) -> Result<Up, Stop> {
        channel::open(io)?;
        let ([major, minor, sub, index], cut) = (running.firmware, running.cut);
        let host = &mut io.bus_mut()?.host;
        let ms = millis(began_ns, host.now_ns());
        host.line(&format!(
            "wifid: firmware up (version={major}.{minor}.{sub}.{index} cut={cut} ms={ms})"
        ));

        let mut commands = Commands::default();
        let (air, failed, asked) = Air::start(io, &mut commands, cut)?;
        let host = &mut io.bus_mut()?.host;
        let ms = millis(began_ns, host.now_ns());
        let bad = |parts: [bool; 2]| parts.into_iter().filter(|bad| *bad).count();
        let (balance, predistortion) = (bad(failed.balance), bad(failed.predistortion));
        host.line(&format!(
            "wifid: radio up (paths=2 no-balance={balance} no-predistortion={predistortion} ms={ms})"
        ));

        let mut arm = Seq::new();
        let receive = Receive::arm(&mut arm);
        let bus = io.bus_mut()?;
        bus.client.run(arm, &mut bus.host)?;
        Ok(Up { commands, air, receive, asked })
    }

    /// Awaits how a command went. One is awaited at a time: the last one, whose answer is the last.
    fn wait_for(&mut self, sent: Sent) -> Result<(), Stop> {
        let until_ns = self.io.bus_mut()?.host.now_ns().saturating_add(ANSWER_NS);
        self.awaited = Some(Awaited { sent, until_ns });
        Ok(())
    }

    /// When an answer is overdue or the station has something to do; not while a read is out, which
    /// may bring what is waited for and always ends.
    pub fn next_deadline(&self) -> Option<u64> {
        if matches!(self.reading, Some((_, 1..))) {
            return None;
        }
        let awaited = self.awaited.as_ref().map(|awaited| awaited.until_ns);
        let station = self.air.next_deadline().filter(|_| self.ready);
        [awaited, station, self.look_ns].into_iter().flatten().min()
    }

    /// What came in and went out so far.
    pub fn stats(&self) -> Stats {
        let (frames, unreported) = self.air.counts();
        let (lost, port) = (self.air.lost(), self.port.stats());
        Stats { frames, unreported, lost, port, ..self.stats }
    }

    /// The desk every WiFi driver has.
    pub fn desk(&mut self) -> &mut Desk {
        self.air.desk()
    }

    /// The stack's word in the ring.
    pub fn stack_state(&self) -> u32 {
        self.port.stack_state()
    }

    /// The first answer came.
    pub fn is_ready(&self) -> bool {
        self.ready
    }

    /// The object's epoch.
    pub fn epoch(&self) -> u32 {
        self.io.bus().client.facts().epoch
    }

    /// The process around it.
    pub fn process(&self) -> &P {
        &self.io.bus().host
    }

    /// The one pass of a wake.
    pub fn pass(&mut self) -> Result<Passed, Stop> {
        self.work().map_err(|why| behind(&mut self.io, why))
    }

    /// `true` = nothing is left, the process may sleep on its doorbells.
    pub fn sleep_arm(&mut self) -> Result<bool, Stop> {
        // Without room for a frame the chip's own event is what the process wakes for.
        Ok(self.port.sleep_arm(!self.blocked)? && self.io.bus_mut()?.client.sleep_arm()?)
    }

    fn work(&mut self) -> Result<Passed, Stop> {
        self.io.bus_mut()?.client.sleep_disarm();
        self.port.sleep_disarm();
        let (mut again, mut found) = (true, false);
        for _ in 0..EVENTS {
            let event = self.io.bus_mut()?.client.next_event()?;
            found |= event.is_some();
            match event {
                Some(Event::Irq(delivery)) => self.interrupt(&delivery)?,
                Some(Event::Ran(ticket, seq)) => self.ran(ticket, &seq)?,
                None => {
                    if !self.due()? {
                        again = false;
                        break;
                    }
                }
            }
        }
        // What the settings and the surfaces decided since the last pass.
        self.carry_out()?;
        // The station opens the port once; the keys it gave are in place when the chip says so.
        self.open = self.air.port() && (self.open || self.awaited.is_none());
        let link = self.port.follow(self.open, self.air.address());
        let sent = self.batches.len();
        let notify = self.exchange()? | link.is_some();
        found |= notify || again || self.batches.len() != sent;
        let host = &mut self.io.bus_mut()?.host;
        let now = host.now_ns();
        let stats = self.stats();
        if let Some(line) = self.quiet.passed(found, self.open, now, stats) {
            self.io.bus_mut()?.host.line(&line);
        }
        Ok(Passed { notify, again, link_up: link == Some(true), ..Passed::default() })
    }

    /// The frames of both sides cross; `true` = tell the stack.
    fn exchange(&mut self) -> Result<bool, Stop> {
        for frame in self.air.path().take_packets() {
            // Nothing reaches the stack before the keys are in place.
            if self.open {
                self.port.deliver(frame);
            }
        }
        let mut notify = self.port.give()?;
        let sends = self.air.may_send(self.io.bus_mut()?.host.now_ns());
        let mut down =
            Down { air: &mut self.air, io: &mut self.io, open: sends, blocked: false, error: None };
        notify |= self.port.take(&mut down)?;
        self.blocked = down.blocked;
        if let Some(error) = down.error {
            return Err(error.into());
        }
        if let Some((seq, batch)) = self.air.path().out().close(&mut self.io) {
            self.stats.batches += 1;
            self.submit(seq, batch)?;
        }
        if !self.blocked || !sends || !self.batches.is_empty() {
            // Room, or something else says when there is some.
            self.look_ns = None;
        } else if self.look_ns.is_none() {
            self.look_ns = Some(self.io.bus_mut()?.host.now_ns().saturating_add(LOOK_NS));
        }
        Ok(notify)
    }

    fn submit(&mut self, seq: Seq, batch: Batch) -> Result<(), Stop> {
        let ticket = self.on_the_bus(seq)?;
        self.batches.push_back((ticket, batch));
        Ok(())
    }

    /// A sequence goes to the host service; the bus is busy until none of ours is out.
    fn on_the_bus(&mut self, seq: Seq) -> Result<Ticket, Stop> {
        let bus = self.io.bus_mut()?;
        self.busy_ns.get_or_insert_with(|| bus.host.now_ns());
        bus.client.submit(seq, &mut bus.host).map_err(|(_, why)| why.into())
    }

    /// The last sequence that was out came back.
    fn off_the_bus(&mut self) -> Result<(), Stop> {
        let now = self.io.bus_mut()?.host.now_ns();
        if let Some(since) = self.busy_ns.take() {
            let busy = now.saturating_sub(since);
            self.stats.bus_ns += busy;
            self.stats.bus_max_ns = self.stats.bus_max_ns.max(busy);
        }
        Ok(())
    }

    /// Everything that came was taken: what the clock asks for is done now. `true` = there was
    /// something to do.
    fn due(&mut self) -> Result<bool, Stop> {
        let now = self.io.bus_mut()?.host.now_ns();
        if self.next_deadline().is_none_or(|due| now < due) {
            return Ok(false);
        }
        // What the chip put down in the meantime lies in the ring: it counts.
        if !self.io.bus_mut()?.client.sleep_arm()? {
            return Ok(true);
        }
        self.io.bus_mut()?.client.sleep_disarm();
        if let Some(late) = self.awaited.as_ref().filter(|awaited| awaited.until_ns <= now) {
            return Err(Stop::NoAnswer(late.sent.command));
        }
        if self.look_ns.is_some_and(|due| due <= now) {
            self.look_ns = None;
            self.stats.looks += 1;
            let (seq, batch) = self.air.path().out().look(&mut self.io)?;
            self.submit(seq, batch)?;
        }
        if self.ready {
            self.air.tick(now)?;
            self.carry_out()?;
        }
        Ok(true)
    }

    /// What the desk made of the last events goes to the chip.
    fn carry_out(&mut self) -> Result<(), Stop> {
        if !self.ready {
            // Kept until then: what is decided is no reason to run another pass.
            self.air.keep();
            return Ok(());
        }
        let now = self.io.bus_mut()?.host.now_ns();
        let asked = self.air.carry_out(&mut self.io, &mut self.commands, now)?;
        asked.map_or(Ok(()), |sent| self.wait_for(sent))
    }

    /// The interrupt's reason and length are here: read what waits, arm it again.
    fn interrupt(&mut self, delivery: &Delivery) -> Result<(), Stop> {
        self.stats.irqs += 1;
        match self.receive.waiting(delivery)? {
            Waiting::Nothing => self.fetch(0),
            Waiting::Stopped => Err(Error::Interrupt.into()),
            Waiting::Bytes(bytes) => self.fetch(bytes),
        }
    }

    /// Reads what waits, or a part of it. The interrupt is armed behind the last part: the chip
    /// says nothing new before all it spoke of was taken.
    fn fetch(&mut self, bytes: u32) -> Result<(), Stop> {
        let mut seq = Seq::new();
        if bytes > 0 {
            Receive::read(&mut seq, bytes);
        }
        if bytes <= RX_BYTES {
            self.receive = Receive::arm(&mut seq);
        }
        let ticket = self.on_the_bus(seq)?;
        self.reading = Some((ticket, bytes));
        Ok(())
    }

    /// The read ran.
    fn ran(&mut self, ticket: Ticket, seq: &Seq) -> Result<(), Stop> {
        if let Some((i, done)) = seq.failed() {
            let op = seq.op(i).copied().unwrap_or(Op::new(Kind::Delay));
            return Err(BusError::Failed { op, done }.into());
        }
        let batch = self.batches.pop_front_if(|(mine, _)| *mine == ticket);
        let read = if batch.is_none() { self.reading.take() } else { None };
        if self.batches.is_empty() && self.reading.is_none() {
            self.off_the_bus()?;
        }
        if let Some((_, batch)) = batch {
            self.air.path().out().ran(&batch, seq);
            return Ok(());
        }
        let bytes = match read {
            Some((mine, bytes)) if mine == ticket => bytes,
            _ => return Err(BusError::Broken.into()),
        };
        if bytes == 0 {
            return Ok(());
        }
        let mut held = core::mem::take(&mut self.packets);
        let read =
            Receive::take(&self.io, bytes, &mut held).ok_or(Stop::Chip(Error::Length(bytes)))?;
        self.stats.reads += 1;
        self.stats.bytes += u64::from(read);
        let now = self.io.bus_mut()?.host.now_ns();
        let mut packets = wire::received(&held);
        for rx in &mut packets {
            if rx.is_err() && read < bytes {
                // The end of the read cut it: its other part comes first in the next.
                break;
            }
            self.packet(rx, now)?;
        }
        let whole = held.len() - if read < bytes { packets.cut().len() } else { 0 };
        held.drain(..whole);
        self.packets = held;
        if read < bytes {
            self.fetch(bytes - read)?;
        }
        self.carry_out()
    }

    fn packet(&mut self, rx: Result<wire::Rx<'_>, wire::Bad>, now: u64) -> Result<(), Stop> {
        let Ok(rx) = rx else {
            self.stats.bad += 1;
            return Ok(());
        };
        match rx.kind {
            RxKind::Frame => {
                self.quiet.frame(rx.packet);
                self.stats.others += u64::from(!self.air.frame(&rx, now));
            }
            RxKind::Reception => self.air.report(&rx, now),
            RxKind::Event => return self.event(rx.packet, now),
            RxKind::Other(_) => self.stats.others += 1,
        }
        Ok(())
    }

    fn event(&mut self, packet: &[u8], now: u64) -> Result<(), Stop> {
        let Ok(event) = wire::Event::parse(packet) else {
            self.stats.unknown += 1;
            return Ok(());
        };
        self.stats.events += 1;
        self.air.event(&event, now);
        Answer::of(&event).map_or(Ok(()), |answer| self.answered(answer))
    }

    fn answered(&mut self, answer: Answer) -> Result<(), Stop> {
        // `None`: it only arrived.
        let Some(result) = answer.result else { return Ok(()) };
        if result != 0 {
            return Err(Stop::Refused { command: answer.command, result });
        }
        let sent = Sent { command: answer.command, sequence: answer.sequence };
        if self.awaited.as_ref().is_none_or(|awaited| awaited.sent != sent) {
            return Ok(());
        }
        self.awaited = None;
        if !self.ready {
            self.ready = true;
            let host = &mut self.io.bus_mut()?.host;
            let now = host.now_ns();
            host.ready(&format!("wifid: ready (first event ms={})", millis(self.began_ns, now)));
        }
        Ok(())
    }
}

/// What is behind an error once the firmware ran: a card that is gone, or a firmware that stopped,
/// explains every other.
fn behind<M: SharedMem, P: Process>(io: &mut Io<Sdio<M, P>>, why: Stop) -> Stop {
    if io.bus().client.bus() & BUS_UP == 0 {
        return Stop::BusGone;
    }
    if matches!(why, Stop::BusGone | Stop::Chip(Error::Bus(_))) {
        return why;
    }
    match channel::halt(io) {
        Ok(Some(number)) => Stop::Chip(Error::Halted(number)),
        _ => why,
    }
}

fn millis(from_ns: u64, to_ns: u64) -> u64 {
    to_ns.saturating_sub(from_ns) / 1_000_000
}
