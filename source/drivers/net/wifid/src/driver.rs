// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The chip under one loop: started once, then driven by what comes back over the transport. A wake
//! brings the interrupt's reason and the length of what waits; one sequence reads all of it and arms
//! the interrupt again; the packets are looked at in this process's own memory.
//!
//! INVARIANTS:
//! - One read is out at a time: the place it lands in is not written again before it was copied.
//! - Every error ends the driver ([`Stop`]); none is repaired here.
//! - A command that asked for its answer has a deadline; it is judged after what came was taken,
//!   and never while a read is out.

use alloc::format;
use alloc::vec::Vec;

use nexus_abi::SharedMem;
use nexus_driverkit::sdio::client::{BusError, ClientSide, Event, Host, Ticket};
use nexus_driverkit::sdio::ops::{Kind, Op};
use nexus_driverkit::sdio::seq::{Delivery, Seq};
use nexus_driverkit::sdio::BUS_UP;
use wlan_chip::bus::{Io, Sdio};
use wlan_chip::channel::{self, Commands, Receive, Waiting};
use wlan_chip::wire::{self, Acks, Answer, Command, RxKind};
use wlan_chip::{Error, DEVICE, VENDOR};

use crate::firmware;

/// How long a command may take to be carried out: what the open driver of the chip family gives it.
/// Measured on the stock system: 1.2 ms.
const ANSWER_NS: u64 = 100_000_000;
/// Events taken in one pass before the loop's other members get their turn.
const EVENTS: usize = 16;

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
}

impl From<Error> for Stop {
    fn from(error: Error) -> Self {
        match error {
            Error::Bus(BusError::Gone) => Self::BusGone,
            other => Self::Chip(other),
        }
    }
}

impl From<BusError> for Stop {
    fn from(error: BusError) -> Self {
        Error::Bus(error).into()
    }
}

/// What came in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Interrupts taken and reads of the queue.
    pub irqs: u64,
    pub reads: u64,
    pub bytes: u64,
    /// Events the driver knows, and those it does not.
    pub events: u64,
    pub unknown: u64,
    /// Frames and reports: nothing takes them yet.
    pub others: u64,
    /// Reads whose packets did not fit their own lengths.
    pub bad: u64,
}

/// A command whose answer is awaited.
struct Awaited {
    command: Command,
    sequence: u8,
    until_ns: u64,
}

/// See the module.
pub struct Driver<M, P> {
    io: Io<Sdio<M, P>>,
    commands: Commands,
    receive: Receive,
    /// The read that is out, and its bytes (0 = the interrupt was only armed again).
    reading: Option<(Ticket, u32)>,
    packets: Vec<u8>,
    awaited: Option<Awaited>,
    began_ns: u64,
    ready: bool,
    stats: Stats,
}

impl<M: SharedMem, P: Process> Driver<M, P> {
    /// From an opened function to a chip that runs and was asked for its first answer. It blocks in
    /// [`Host::sleep`] while the sequences run. `began_ns` = when the function was asked for.
    pub fn start(client: ClientSide<M>, process: P, began_ns: u64) -> Result<Self, Stop> {
        let facts = client.facts();
        if (facts.vendor, facts.device) != (VENDOR, DEVICE) {
            return Err(Stop::Function { vendor: facts.vendor, device: facts.device });
        }
        let mut io = Io::new(Sdio { client, host: process });
        let running = wlan_chip::start(&mut io, &firmware::IMAGE)?;
        channel::open(&mut io)?;
        let mut arm = Seq::new();
        let receive = Receive::arm(&mut arm);
        let bus = io.bus_mut()?;
        bus.client.run(arm, &mut bus.host)?;
        let ([major, minor, sub, index], cut) = (running.firmware, running.cut);
        let ms = millis(began_ns, bus.host.now_ns());
        bus.host.line(&format!(
            "wifid: firmware up (version={major}.{minor}.{sub}.{index} cut={cut} ms={ms})"
        ));
        let mut driver = Self {
            io,
            commands: Commands::default(),
            receive,
            reading: None,
            packets: Vec::new(),
            awaited: None,
            began_ns,
            ready: false,
            stats: Stats::default(),
        };
        driver.ask(Command::ROLE, &wire::station())?;
        Ok(driver)
    }

    /// Sends a command and awaits how it went. One is awaited at a time.
    fn ask(&mut self, command: Command, body: &[u8]) -> Result<(), Stop> {
        let sequence = self.commands.send(&mut self.io, command, Acks::DONE, body)?;
        let until_ns = self.io.bus_mut()?.host.now_ns().saturating_add(ANSWER_NS);
        self.awaited = Some(Awaited { command, sequence, until_ns });
        Ok(())
    }

    /// When an answer is overdue; not while a read is out, which may bring it and always ends.
    pub fn next_deadline(&self) -> Option<u64> {
        let reads = matches!(self.reading, Some((_, 1..)));
        self.awaited.as_ref().filter(|_| !reads).map(|awaited| awaited.until_ns)
    }

    /// What came in so far.
    pub fn stats(&self) -> Stats {
        self.stats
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

    /// The one pass of a wake; `true` = nothing is left, the process may sleep on the doorbell.
    pub fn pass(&mut self) -> Result<bool, Stop> {
        let ended = self.work();
        // Behind a card that is gone every error is that one.
        match ended {
            Err(_) if self.io.bus().client.bus() & BUS_UP == 0 => Err(Stop::BusGone),
            ended => ended,
        }
    }

    fn work(&mut self) -> Result<bool, Stop> {
        self.io.bus_mut()?.client.sleep_disarm();
        for _ in 0..EVENTS {
            match self.io.bus_mut()?.client.next_event()? {
                Some(Event::Irq(delivery)) => self.interrupt(&delivery)?,
                Some(Event::Ran(ticket, seq)) => self.ran(ticket, &seq)?,
                None => {
                    let bus = self.io.bus_mut()?;
                    let now = bus.host.now_ns();
                    let sleeps = bus.client.sleep_arm()?;
                    let overdue = sleeps && self.next_deadline().is_some_and(|due| due <= now);
                    return match &self.awaited {
                        Some(awaited) if overdue => Err(Stop::NoAnswer(awaited.command)),
                        _ => Ok(sleeps),
                    };
                }
            }
        }
        Ok(false)
    }

    /// The interrupt's reason and length are here: read what waits, arm it again.
    fn interrupt(&mut self, delivery: &Delivery) -> Result<(), Stop> {
        self.stats.irqs += 1;
        let mut seq = Seq::new();
        let bytes = match self.receive.waiting(delivery)? {
            Waiting::Nothing => 0,
            Waiting::Bytes(bytes) => {
                Receive::read(&mut seq, bytes);
                bytes
            }
        };
        self.receive = Receive::arm(&mut seq);
        let bus = self.io.bus_mut()?;
        let ticket = bus.client.submit(seq, &mut bus.host).map_err(|(_, why)| why)?;
        self.reading = Some((ticket, bytes));
        Ok(())
    }

    /// The read ran.
    fn ran(&mut self, ticket: Ticket, seq: &Seq) -> Result<(), Stop> {
        if let Some((i, done)) = seq.failed() {
            let op = seq.op(i).copied().unwrap_or(Op::new(Kind::Delay));
            return Err(BusError::Failed { op, done }.into());
        }
        let bytes = match self.reading.take() {
            Some((mine, bytes)) if mine == ticket => bytes,
            _ => return Err(BusError::Broken.into()),
        };
        if bytes == 0 {
            return Ok(());
        }
        let mut packets = core::mem::take(&mut self.packets);
        if !Receive::take(&self.io, bytes, &mut packets) {
            return Err(Error::Length(bytes).into());
        }
        self.stats.reads += 1;
        self.stats.bytes += u64::from(bytes);
        let taken = wire::received(&packets).try_for_each(|rx| self.packet(rx));
        self.packets = packets;
        taken
    }

    fn packet(&mut self, rx: Result<wire::Rx<'_>, wire::Bad>) -> Result<(), Stop> {
        match rx.map(|rx| (rx.kind, wire::Event::parse(rx.packet))) {
            Err(_) => self.stats.bad += 1,
            Ok((RxKind::Event, Ok(event))) => {
                self.stats.events += 1;
                if let Some(answer) = Answer::of(&event) {
                    return self.answered(answer);
                }
            }
            Ok((RxKind::Event, Err(_))) => self.stats.unknown += 1,
            Ok(_) => self.stats.others += 1,
        }
        Ok(())
    }

    fn answered(&mut self, answer: Answer) -> Result<(), Stop> {
        let ours = |awaited: &Awaited| {
            (awaited.command, awaited.sequence) == (answer.command, answer.sequence)
        };
        let (Some(result), true) = (answer.result, self.awaited.as_ref().is_some_and(ours)) else {
            // Of a command nobody waits for, or only that one arrived.
            return Ok(());
        };
        self.awaited = None;
        if result != 0 {
            return Err(Stop::Refused { command: answer.command, result });
        }
        if !self.ready {
            self.ready = true;
            let host = &mut self.io.bus_mut()?.host;
            let ms = millis(self.began_ns, host.now_ns());
            host.ready(&format!("wifid: ready (first event ms={ms})"));
        }
        Ok(())
    }
}

fn millis(from_ns: u64, to_ns: u64) -> u64 {
    to_ns.saturating_sub(from_ns) / 1_000_000
}
