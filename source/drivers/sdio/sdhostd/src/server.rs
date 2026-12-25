// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The service without its system: who may open the function, what an open does to the
//! card, the one pass over the rings, and the lines. Everything that touches the kernel or another
//! process is [`Machine`]'s.
//!
//! An open starts the card from power-on, also after a session that ended well: the function's
//! driver has one way to start, cold (ADR-0115). A session ends when its client breaks a ring or is
//! gone; nothing runs for it then. A card that does not answer any more leaves the session: what
//! the client has out, and all it still sends, is answered `bus gone`, and the card is not spoken
//! to again. Either way the bus word says it, and the next open starts over.
//!
//! INVARIANT: an object a controller was told of is let go only after a reset that read back.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0248 P2)
//! TEST_COVERAGE: tests/host/server.rs

use alloc::boxed::Box;
use alloc::format;

use nexus_abi::SharedMem;
use nexus_driverkit::sdio::control::{answer, Frame, Status, OP_OPEN, OP_STATS, OP_WAKE};
use nexus_driverkit::sdio::host::{HostSide, Next};
use nexus_driverkit::sdio::{object_bytes, Facts, BUS_UP};
use nexus_driverkit::{from_harness, CacheOps, DmaBuffer, DmaMemory};
use nexus_hal::Bus;
use storage_sdhci::sdio::port::{Area, Port};
use storage_sdhci::sdio::{Sdio, Speed};
use storage_sdhci::{Error, Host, Platform};

/// The object's data area.
pub const DATA_BYTES: usize = 1024 * 1024;
/// Lines about refused frames in one life of the service.
const REFUSED_LINES: u64 = 4;

/// What goes over with an answer.
pub enum Carried<'a, O> {
    Nothing,
    /// The session's object.
    Object(&'a O),
    /// The SEND half of the service's doorbell.
    Doorbell,
}

/// The system around the service.
pub trait Machine {
    type Bus: Bus;
    type Platform: Platform;
    type Table: DmaMemory;
    type Cache: CacheOps;
    /// The object as this side reads and writes it.
    type Object: SharedMem + Clone;
    /// The same object as the controller sees it.
    type Area: Area;
    /// The client's notify endpoint; dropping it closes it.
    type Peer;

    /// Takes the card's power away and gives it back, its reset line with it. `Err` = who did it
    /// said why not.
    fn power_cycle(&mut self) -> Result<(), u8>;
    /// Memory of `bytes`, zero, named to the page.
    fn object(&mut self, bytes: usize) -> Option<(Self::Object, Self::Area)>;
    /// Sends `frame` to the client, never waiting; `false` = it did not go.
    fn answer(&mut self, to: &Self::Peer, frame: &[u8], with: Carried<'_, Self::Object>) -> bool;
    /// One notify, never waiting; `false` = nobody receives there any more.
    fn notify(&mut self, to: &Self::Peer) -> bool;
    /// One line of the log.
    fn line(&mut self, line: &str);
}

/// What a request frame comes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asked {
    Done,
    /// The process ends now, no register written.
    Crash,
}

type PortOf<M> = Port<
    <M as Machine>::Bus,
    <M as Machine>::Platform,
    <M as Machine>::Area,
    <M as Machine>::Table,
    <M as Machine>::Cache,
>;
type HostOf<M> = Host<<M as Machine>::Bus, <M as Machine>::Platform>;
type CardOf<M> = Sdio<<M as Machine>::Bus, <M as Machine>::Platform>;
type TableOf<M> = DmaBuffer<<M as Machine>::Table, <M as Machine>::Cache>;

/// An opened function.
struct Session<M: Machine> {
    side: HostSide<M::Object>,
    port: PortOf<M>,
    object: M::Object,
    peer: M::Peer,
    /// The card does not answer any more: the client's operations are answered, none runs.
    gone: bool,
    /// It ended; its memory stays until the next reset of the host.
    ended: bool,
}

enum State<M: Machine> {
    /// No card answered.
    Cold(HostOf<M>),
    /// The card came up from power-on and nothing was opened on it.
    Fresh(CardOf<M>),
    Open(Box<Session<M>>),
}

/// Counters of the service's life.
#[derive(Clone, Copy, Debug, Default)]
struct Counts {
    doorbells: u64,
    irqs: u64,
    refused: u64,
}

/// The service.
pub struct Server<M: Machine> {
    machine: M,
    /// The fastest mode the board wires the function for.
    ceiling: Speed,
    /// `None` = the controller's memory was refused: nothing can be opened in this life.
    state: Option<State<M>>,
    table: Option<TableOf<M>>,
    /// An object whose controller did not read back quiet when it was to be let go. One at most: a
    /// new one is made only behind a proven reset, which frees it.
    parked: Option<M::Area>,
    /// The one service that may open the function.
    client: u64,
    /// This life of the service; not 0.
    epoch: u32,
    generation: u32,
    /// When a waiting operation is due (ns).
    due: Option<u64>,
    counts: Counts,
}

impl<M: Machine> Server<M> {
    /// The service over `host`, whose card has its power and was not spoken to, and may run at
    /// `ceiling`. `table` = one page of descriptors; `client` = the kernel's id of the function's
    /// driver.
    pub fn new(
        machine: M,
        host: HostOf<M>,
        ceiling: Speed,
        table: TableOf<M>,
        client: u64,
        epoch: u32,
    ) -> Self {
        let mut server = Self {
            machine,
            ceiling,
            state: None,
            table: Some(table),
            parked: None,
            client,
            epoch: epoch.max(1),
            generation: 0,
            due: None,
            counts: Counts::default(),
        };
        server.enumerate(host);
        server
    }

    /// The ready line's words about the card.
    pub fn found(&self) -> alloc::string::String {
        match &self.state {
            Some(State::Fresh(card)) => {
                let facts = card.facts();
                let volts = if facts.low_voltage { "1v8" } else { "3v3" };
                format!(
                    "fn={} id={:04x}:{:04x} mode={:?}-{volts} mhz={}",
                    facts.functions,
                    facts.vendor,
                    facts.device,
                    card.speed(),
                    card.host().clock_hz() / 1_000_000
                )
            }
            _ => "fn=0".into(),
        }
    }

    /// The frame that tells a client of an earlier life that what it holds is void.
    pub fn bus_gone(&self) -> ([u8; 8], usize) {
        Frame::BusGone { epoch: self.epoch }.encode()
    }

    /// The system, for its owner.
    pub fn machine(&self) -> &M {
        &self.machine
    }

    /// The client's doorbell; it carries no data, the pass is [`Self::drained`]'s.
    pub fn on_doorbell(&mut self) {
        self.counts.doorbells += 1;
    }

    /// The controller's line was delivered to the loop.
    pub fn on_irq(&mut self) {
        self.counts.irqs += 1;
        if let Some(platform) = self.platform() {
            platform.line_taken();
        }
    }

    /// When an operation that waits is due (ns).
    pub fn next_deadline(&self) -> Option<u64> {
        self.due
    }

    fn platform(&mut self) -> Option<&mut M::Platform> {
        Some(match self.state.as_mut()? {
            State::Cold(host) => host.platform_mut(),
            State::Fresh(card) => card.platform_mut(),
            State::Open(session) => session.port.platform_mut(),
        })
    }

    /// One frame from `sender`, by the kernel's word, with the capability it moved.
    pub fn request(&mut self, frame: &[u8], sender: u64, peer: Option<M::Peer>) -> Asked {
        let ours = sender == self.client;
        match (Frame::parse(frame), peer) {
            (Ok(Frame::Open { func, block_log2 }), Some(peer)) if ours => {
                self.open(func, block_log2, peer);
            }
            (Ok(Frame::Wake), None) if ours => self.wake(),
            (Ok(Frame::Stats), asker) => {
                self.say_stats();
                if let Some(asker) = asker {
                    self.answer(&asker, OP_STATS, Status::Ok);
                }
            }
            (Ok(Frame::SelftestCrash), None) if from_harness(sender) => {
                // What a fault leaves behind: no register is written, the client is not told.
                let ops = self.session().map_or(0, |s| s.side.stats().ops);
                let running = u8::from(self.session().is_some());
                self.machine
                    .line(&format!("sdhostd: selftest crash requested (open={running} ops={ops})"));
                return Asked::Crash;
            }
            (parsed, peer) => {
                self.refuse(match (&parsed, ours) {
                    (Err(_), _) => "not a frame",
                    (Ok(_), false) => "foreign sender",
                    (Ok(_), true) => "not a request",
                });
                if let (Ok(Frame::Open { .. }), Some(peer)) = (parsed, peer) {
                    self.answer(&peer, OP_OPEN, Status::Refused);
                }
            }
        }
        Asked::Done
    }

    fn refuse(&mut self, why: &str) {
        self.counts.refused += 1;
        if self.counts.refused <= REFUSED_LINES {
            self.machine.line(&format!("sdhostd: request refused ({why})"));
        }
    }

    fn answer(&mut self, peer: &M::Peer, op: u8, status: Status) {
        let _ = self.machine.answer(peer, &answer(op, status), Carried::Nothing);
    }

    fn session(&self) -> Option<&Session<M>> {
        match &self.state {
            Some(State::Open(session)) if !session.ended && !session.gone => Some(session),
            _ => None,
        }
    }

    /// The function from power-on, with a new object for `peer`.
    fn open(&mut self, func: u8, block_log2: u8, peer: M::Peer) {
        if !(1..=7).contains(&func) || !(2..=11).contains(&block_log2) {
            self.refuse("arguments");
            return self.answer(&peer, OP_OPEN, Status::Refused);
        }
        self.due = None;
        if !matches!(self.state, Some(State::Fresh(_))) {
            self.cold_start();
        }
        match self.open_fresh(func, 1 << block_log2, peer) {
            Ok(session) => {
                let ok = answer(OP_OPEN, Status::Ok);
                let sent =
                    self.machine.answer(&session.peer, &ok, Carried::Object(&session.object));
                let facts = session.port.card().facts();
                self.machine.line(&format!(
                    "sdhostd: open (fn={func} block={} id={:04x}:{:04x} handed={} missed={})",
                    1u32 << block_log2,
                    facts.vendor,
                    facts.device,
                    u8::from(sent),
                    u8::from(facts.missed)
                ));
                self.state = Some(State::Open(Box::new(Session { ended: !sent, ..session })));
            }
            Err((peer, status)) => self.answer(&peer, OP_OPEN, status),
        }
    }

    /// Power off, power on, and the card's start, then the object of the earlier session goes.
    fn cold_start(&mut self) {
        let (host, area) = match self.state.take() {
            None => return,
            Some(State::Cold(host)) => (host, None),
            Some(State::Fresh(card)) => (card.into_host(), None),
            Some(State::Open(session)) => {
                let (card, area, table) = session.port.into_parts();
                self.table = table;
                (card.into_host(), Some(area))
            }
        };
        if let Err(code) = self.machine.power_cycle() {
            self.machine.line(&format!("sdhostd: FAIL (step=power cc={code})"));
        }
        let quiet = self.enumerate(host);
        if quiet {
            self.parked = None;
        } else if area.is_some() {
            self.parked = area;
        }
    }

    /// The card's start on `host`; `true` = the controller was reset and read back quiet.
    fn enumerate(&mut self, host: HostOf<M>) -> bool {
        let (state, quiet) = match Sdio::init(host, self.ceiling) {
            Ok(card) => {
                self.generation = self.generation.wrapping_add(1) & 0x7F;
                (State::Fresh(card), true)
            }
            Err(failed) => {
                self.machine.line(&format!("sdhostd: FAIL (step=card error={:?})", failed.error));
                (State::Cold(failed.host), failed.reset.is_some())
            }
        };
        self.state = Some(state);
        quiet
    }

    fn open_fresh(
        &mut self,
        func: u8,
        block_bytes: u16,
        peer: M::Peer,
    ) -> Result<Session<M>, (M::Peer, Status)> {
        let mut card = match self.state.take() {
            Some(State::Fresh(card)) => card,
            other => {
                self.state = other;
                return Err((peer, Status::Absent));
            }
        };
        if let Err(error) = card.open(func, block_bytes) {
            if error == Error::NoFunction {
                // Nothing was written: the card is as fresh as before.
                self.state = Some(State::Fresh(card));
                return Err((peer, Status::Absent));
            }
            self.machine.line(&format!("sdhostd: FAIL (step=function error={error:?})"));
            self.state = Some(State::Cold(card.into_host()));
            return Err((peer, Status::Failed));
        }
        let facts = Facts {
            func,
            block_bytes,
            max_xfer: card.max_transfer(),
            vendor: card.facts().vendor,
            device: card.facts().device,
            epoch: self.epoch,
        };
        let made = object_bytes(DATA_BYTES).and_then(|bytes| self.machine.object(bytes));
        let side = made.and_then(|(object, area)| {
            let side = HostSide::create(object.clone(), facts, DATA_BYTES).ok()?;
            Some((object, area, side))
        });
        let Some((object, area, side)) = side else {
            self.machine.line("sdhostd: FAIL (step=object)");
            self.state = Some(State::Cold(card.into_host()));
            return Err((peer, Status::Failed));
        };
        let clock = card.host().clock_hz() / 100_000;
        let Some(table) = self.table.take() else {
            self.state = Some(State::Cold(card.into_host()));
            return Err((peer, Status::Failed));
        };
        match Port::new(card, func, area, table) {
            Ok(port) => {
                side.set_bus(BUS_UP | self.generation << 1 | clock << 8);
                Ok(Session { side, port, object, peer, gone: false, ended: false })
            }
            Err(error) => {
                // Memory the controller cannot reach is a fault of the wiring, not of this open.
                self.machine.line(&format!("sdhostd: FAIL (step=dma error={error:?})"));
                Err((peer, Status::Failed))
            }
        }
    }

    /// The doorbell for the session's client.
    fn wake(&mut self) {
        let Some(State::Open(session)) = &self.state else {
            return self.refuse("nothing open");
        };
        let ok = answer(OP_WAKE, Status::Ok);
        let _ = self.machine.answer(&session.peer, &ok, Carried::Doorbell);
    }

    /// The one pass of a wake, last before the park decision; `true` = the process may sleep.
    pub fn drained(&mut self) -> bool {
        self.due = None;
        let sleep = self.pass();
        if sleep {
            if let Some(platform) = self.platform() {
                platform.before_sleep();
            }
        }
        sleep
    }

    fn pass(&mut self) -> bool {
        let Some(State::Open(session)) = &mut self.state else {
            return true;
        };
        if session.ended {
            return true;
        }
        if !session.gone && session.port.take_card_irq() {
            session.side.on_card_irq();
        }
        let pass = match session.side.pass(&mut session.port) {
            Ok(pass) => pass,
            Err(broken) => {
                self.end(&format!("client broke its ring: {broken:?}"));
                return true;
            }
        };
        let lost = !session.gone && session.port.lost();
        if lost {
            // From here on the transport answers for the card; what the client has out comes back
            // with this notify and the next pass's.
            session.gone = true;
            nexus_driverkit::sdio::host::Card::card_irq(&mut session.port, false);
            let _ = session.side.bus_gone();
            let ops = session.side.stats().ops;
            self.machine.line(&format!("sdhostd: card gone (ops={ops})"));
        }
        if (pass.notify || lost) && !self.machine.notify(&session.peer) {
            self.end("client gone");
            return true;
        }
        if lost {
            return false;
        }
        // The controller may have shown the card's interrupt to an access of this very pass: the
        // line is masked then, and nothing else would wake the loop for it.
        if !session.gone && session.port.take_card_irq() {
            session.side.on_card_irq();
            return false;
        }
        match pass.next {
            Next::Again => false,
            Next::Sleep => true,
            Next::At(ns) => {
                self.due = Some(ns);
                true
            }
        }
    }

    /// The session is over: the card's interrupt is masked, the bus word says so, one notify.
    fn end(&mut self, why: &str) {
        let Some(State::Open(session)) = &mut self.state else {
            return;
        };
        session.ended = true;
        nexus_driverkit::sdio::host::Card::card_irq(&mut session.port, false);
        session.side.set_bus(0);
        let _ = self.machine.notify(&session.peer);
        let ops = session.side.stats().ops;
        self.machine.line(&format!("sdhostd: session ended ({why}; ops={ops})"));
    }

    fn say_stats(&mut self) {
        let (doorbells, irqs, refused) =
            (self.counts.doorbells, self.counts.irqs, self.counts.refused);
        let Some(State::Open(session)) = &self.state else {
            let line = format!("sdhostd: stats (open=0 notify_in={doorbells} refused={refused})");
            return self.machine.line(&line);
        };
        let (s, l) = (session.side.stats(), session.port.card().host().looks());
        let mean_ns = (l.total_us * 1000).checked_div(l.ended).unwrap_or(0);
        self.machine.line(&format!(
            "sdhostd: stats (open=1 ops={} seqs={} notify_in={doorbells} notify_out={} irq={irqs} \
             card_irq={} looks={} look_ns={mean_ns} look_max_us={} slept={} failed={} refused={})",
            s.ops,
            s.seqs,
            s.notify_out,
            s.card_irq,
            l.ended,
            l.longest_us,
            l.slept,
            s.failed,
            s.refused + refused
        ));
    }
}
