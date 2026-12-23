// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: emacd's device — the pure heart the OS half drives from ONE `ServiceLoop`
//! (RFC-0105 §1 "the driver process", architect 4.5 + F4): the reset-first start (`start`), the
//! pass over the interrupt status and both descriptor rings, and the link machine (`link`).
//! Generic over the register bus and the rings' memory, so the host model drives the code the
//! service runs; no syscall, no IPC, no formatting, no allocation.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P1)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/host/device.rs — the start against a device left running, the pass on
//!   a level and an edge line, the stuck bit, the link edges, the idle gate;
//!   tests/host/link_reset.rs — the reset at the first link up
//!
//! INVARIANTS:
//! - A [`Device`] does not exist before the MAC's reset was observed complete: until then there
//!   is a [`Reset`], which holds no ring and writes only stopping words (`start.rs`).
//! - The MAC runs from the first link up on, not before: the PHY's clock is there then, so the
//!   MAC is reset on it, programmed, and only then the link word says up. While that reset is
//!   held no register is read (such a read stops the board): the status is asked only while a
//!   source is enabled, the measurement reads only while the MAC runs.
//! - The pass rule: notify handlers only record ([`Wake`]); one [`Device::pass`] per wake reads
//!   the enabled status, acknowledges it (write 1 to clear, only bits that read set, as the
//!   stock driver does), reaps transmit, reaps receive (and re-arms), submits transmit — at
//!   most [`MAX_ROUNDS`] times while the status reads non-zero.
//!   The line is completed only with the `Drained` made after the last round, and the status
//!   is read ONCE more after the completion: non-zero = run again (a level and an edge line).
//! - A bit set after its acknowledge in two rounds in a row with no descriptor work in either
//!   is masked, counted and returned once — never spun on. The two data bits (transmit and
//!   receive done) have a ring behind them whose descriptor can become visible after the bit:
//!   one of them is masked only after [`STUCK_PASSES`] passes in a row that saw it so and moved
//!   no descriptor, and enabled again at the next link up — bounded per link up, never spun on.
//!   (Board 2026-12-16: receive done read set from the start on because the mitigation word 0
//!   holds it; the stock word is written — `regs::RX_MITIGATION_STOCK`.)
//! - `empty` counts exactly the passes that read no enabled status bit, moved no descriptor and
//!   had no due deadline.
//! - The link word is written only by `link`; this module never touches a descriptor or a
//!   frame (the block discipline lives in `rings`).

mod link;
mod start;

use nexus_abi::SharedMem;
use nexus_driverkit::netring::Drained;
use nexus_driverkit::{CacheOps, DmaMemory};
use nexus_hal::Bus;

use crate::phy::Event;
use crate::regs::{
    DMA_CONFIG, DMA_CONTROL, DMA_CONTROL_RX_RUN, DMA_CONTROL_TX_RUN, DMA_IRQ_ENABLE, DMA_STATUS,
    IRQ_RX_DONE, IRQ_TX_DONE, MAC_RX_CONTROL, MAC_TX_CONTROL, RX_CURRENT_DESC, RX_POLL_DEMAND,
    TX_CURRENT_DESC, TX_POLL_DEMAND,
};
use crate::rings::{Drops, FrameCache, Rings, RingsError, RING_DESCS};
use nexus_driverkit::netring::hops::Hops;

pub use link::{link_word, GENERATION_MASK};
pub use start::{Found, Reset, ResetDone, RxFilter, Step, RESET_CHECKS, RESET_HOLD_NS};
use start::{Progress, SoftReset};

/// Acknowledge-drain rounds of one pass (RFC-0105 §1).
pub const MAX_ROUNDS: u32 = 8;
/// Passes in a row a data bit may read set after its acknowledge with no descriptor moved
/// before it is masked (each pass is bounded by [`MAX_ROUNDS`]).
pub const STUCK_PASSES: u32 = 16;
/// The status bits with a descriptor ring behind them.
const DATA_BITS: u32 = IRQ_TX_DONE | IRQ_RX_DONE;
/// Below this many armed receive descriptors a buffer the stack lends wakes the driver; at or
/// above it the lent buffers wait for the next receive interrupt, whose reap arms them (the
/// device has hundreds of descriptors left, far more than one interrupt's coalescing count).
pub const RX_LOW_WATER: usize = RING_DESCS / 2;

/// What the loop's handlers recorded since the last pass. All false: a pass the hook asked for
/// again (`Pass::again`, or `sleep_arm` said not to park), not a wake.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Wake {
    /// The interrupt line was delivered (the kernel masks it until it is completed).
    pub irq: bool,
    /// The stack's doorbell.
    pub ring: bool,
    /// The `Device` deadline ran.
    pub deadline: bool,
}

/// Why the device was closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// The rings stopped: the stack broke the device ring, or the driver's own table.
    Rings(RingsError),
    /// The reset at the first link up never read complete; what the last read showed.
    Reset {
        /// The reset bit read set.
        held: bool,
        /// The DMA side at that read.
        left: Found,
    },
}

/// Whether the MAC runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mac {
    /// Stopped by the start's reset; no link was seen yet.
    Idle,
    /// The first link up was seen (`up`, not published yet): the MAC in its reset on that link's
    /// clock.
    Resetting { reset: SoftReset, up: Event },
    /// Programmed.
    Running,
}

/// The wake and traffic counters (the stats line; the idle gate is `empty == 0` and
/// `wakes <= rx + 2 * tx_batches + deadline`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Passes with at least one recorded source.
    pub wakes: u64,
    pub irq: u64,
    pub ring: u64,
    pub deadline: u64,
    /// Passes that found no enabled status bit, moved no descriptor and had no deadline due.
    pub empty: u64,
    /// Frames completed to the stack.
    pub rx: u64,
    /// Frames the device sent.
    pub tx: u64,
    /// Transmit batches published (each ends in one completion interrupt).
    pub tx_batches: u64,
    /// Status bits masked because they did not clear.
    pub stuck: u64,
    pub drops: Drops,
}

/// What one pass asks of the OS half.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[must_use]
pub struct Pass {
    /// Send the stack ONE notify (frames, buffers, or the link word changed).
    pub notify: bool,
    /// Run another pass before parking: the status read after the completion was not zero.
    pub again: bool,
    /// Status bits masked in this pass (name them once: `emacd: irq bit stuck (bits=0x..)`).
    pub stuck: u32,
    /// Measurement: the bits that still read set right after their own acknowledge in this
    /// pass (a held bit; a bit a new event set again reads clear there).
    pub held: u32,
    /// Data bits enabled again in this pass (at a link up).
    pub unmasked: u32,
    /// `DMA_IRQ_ENABLE` as written at the end of the pass.
    pub enabled: u32,
    /// Measurement: the whole status word (the DMA state fields 18:16 and 23:20 too) when a
    /// bit was masked in this pass.
    pub raw: u32,
    /// The link edge of this pass, if any.
    pub link: Option<Event>,
    /// The MAC was programmed in this pass (the first link up): its receive filter as read back.
    pub filter: Option<RxFilter>,
}

/// Measurement: the device's current descriptors beside the driver's heads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Positions {
    pub tx_device: u32,
    pub tx_head: u32,
    pub tx_flight: usize,
    pub rx_device: u32,
    pub rx_head: u32,
    pub rx_armed: usize,
    pub status: u32,
}

/// The MAC, its rings and its link.
pub struct Device<B, D: DmaMemory, C: CacheOps, M, F> {
    bus: B,
    rings: Rings<D, C, M, F>,
    link: link::Link,
    mac: Mac,
    /// The address the MAC filters for.
    address: [u8; 6],
    /// `DMA_IRQ_ENABLE` as written (0 until the MAC runs).
    enabled: u32,
    /// The line was delivered and not completed yet.
    line_owed: bool,
    /// Passes in a row in which a data bit stayed set with no descriptor moved.
    data_suspect: u32,
    /// Data bits masked since the last link up (enabled again at the next).
    data_masked: u32,
    stats: Stats,
    closed: bool,
}

impl<B, D, C, M, F> Device<B, D, C, M, F>
where
    B: Bus,
    D: DmaMemory,
    C: CacheOps,
    M: SharedMem + Clone,
    F: FrameCache,
{
    /// Takes the MAC that was just reset (`done`) with its `rings` and begins to probe the PHY at
    /// MDIO address `phy_addr`. The MAC itself runs from the first link up on ([`Pass::filter`]),
    /// filtering for `address`.
    pub fn start(
        done: ResetDone<B>,
        rings: Rings<D, C, M, F>,
        address: [u8; 6],
        phy_addr: u8,
        now: u64,
    ) -> Self {
        let mut dev = Device {
            bus: done.bus,
            rings,
            link: link::Link::new(phy_addr),
            mac: Mac::Idle,
            address,
            enabled: 0,
            line_owed: false,
            data_suspect: 0,
            data_masked: 0,
            stats: Stats::default(),
            closed: false,
        };
        // The first probe only begins here: an edge comes from a later pass.
        let _ = dev.link.begin(&dev.bus, now);
        dev
    }

    /// The absolute time the loop's `Device` deadline wants the next pass: an MDIO poll, the
    /// PHY's backoff, the holds of the reset at the first link up, or an up link's silence (moved
    /// by every received frame).
    pub fn next_deadline(&self) -> Option<u64> {
        match &self.mac {
            _ if self.closed => None,
            Mac::Resetting { reset, .. } => Some(reset.deadline()),
            Mac::Idle | Mac::Running => self.link.deadline(),
        }
    }

    /// The counters; `drops` as the rings count them.
    pub fn stats(&self) -> Stats {
        Stats { drops: self.rings.drops(), ..self.stats }
    }

    /// The rings, to read (in flight, armed, the stack's state).
    pub fn rings(&self) -> &Rings<D, C, M, F> {
        &self.rings
    }

    /// Whether the MAC was programmed and not closed since: only then its registers are asked
    /// for a measurement ([`Self::positions`], [`Self::counters`]).
    pub fn programmed(&self) -> bool {
        !self.closed && self.mac == Mac::Running
    }

    /// Measurement: where the device and the driver stand in both rings, and the whole
    /// status word (`emacd: rings` lines).
    pub fn positions(&self) -> Positions {
        let (tx_head, rx_head) = self.rings.heads();
        Positions {
            tx_device: self.bus.read(TX_CURRENT_DESC),
            tx_head,
            tx_flight: self.rings.tx_in_flight(),
            rx_device: self.bus.read(RX_CURRENT_DESC),
            rx_head,
            rx_armed: self.rings.rx_armed(),
            status: self.bus.read(DMA_STATUS),
        }
    }

    /// Measurement: the MAC's own counters (`emacd: mac counters` lines).
    pub fn counters(&self) -> crate::counters::Counters {
        crate::counters::read(&self.bus)
    }

    /// Measurement (the `net-lease` chain): the frame sums follow the window `hops` opened.
    pub fn open_sums(&mut self, hops: &Hops) {
        self.rings.open_sums(hops);
    }

    /// Whether the published link word says up.
    pub fn link_up(&self) -> bool {
        self.link.up()
    }

    /// Whether the MAC's DMA runs now. Only reads, and nothing before the MAC was programmed.
    pub fn running(&self) -> bool {
        self.mac == Mac::Running
            && self.bus.read(DMA_CONTROL) & (DMA_CONTROL_TX_RUN | DMA_CONTROL_RX_RUN) != 0
    }

    /// Whether a fault closed the device.
    pub fn closed(&self) -> bool {
        self.closed
    }

    /// One pass per wake (the drained hook). `complete` completes the interrupt line; it is
    /// called at most once, with the proof made after the last acknowledge-drain round, and
    /// only when the line was delivered. On a fault the device is closed and the line stays
    /// masked.
    pub fn pass(
        &mut self,
        now: u64,
        wake: Wake,
        complete: impl FnOnce(Drained),
    ) -> Result<Pass, Fault> {
        let s = &mut self.stats;
        s.wakes += u64::from(wake.irq || wake.ring || wake.deadline);
        s.irq += u64::from(wake.irq);
        s.ring += u64::from(wake.ring);
        s.deadline += u64::from(wake.deadline);
        self.line_owed |= wake.irq;
        if self.closed {
            return Ok(Pass::default());
        }
        let mut out = Pass::default();
        match self.turn(now, &mut out, complete) {
            Ok(()) => Ok(out),
            Err(fault) => {
                self.close();
                Err(fault)
            }
        }
    }

    /// Before parking: `true` = park. The transmit ring is armed always, the receive ring only
    /// below [`RX_LOW_WATER`].
    pub fn sleep_arm(&mut self) -> Result<bool, Fault> {
        if self.closed {
            return Ok(true);
        }
        let rx = self.rings.rx_armed() < RX_LOW_WATER;
        self.rings.sleep_arm_for(rx).map_err(|e| {
            self.close();
            Fault::Rings(e)
        })
    }

    /// Stops the device and takes the link down. Buffers at the device are never completed:
    /// the stack forgets what it lent when the device goes.
    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.enabled = 0;
        if matches!(self.mac, Mac::Resetting { .. }) {
            // Stopped already; the reset bit is not left set for the next driver.
            self.bus.write(DMA_CONFIG, 0);
        } else {
            self.bus.write(DMA_IRQ_ENABLE, 0);
            self.bus.write(MAC_TX_CONTROL, 0);
            self.bus.write(MAC_RX_CONTROL, 0);
            self.bus.write(DMA_CONTROL, 0);
        }
        self.link.close(self.rings.ring());
    }

    fn turn(
        &mut self,
        now: u64,
        out: &mut Pass,
        complete: impl FnOnce(Drained),
    ) -> Result<(), Fault> {
        self.rings.sleep_disarm();
        let due = self.next_deadline().is_some_and(|at| at <= now);
        if due {
            let before = (self.link.up(), self.link.generation());
            out.link = self.due_step(now, out)?;
            if let Some(event) = out.link {
                self.link.publish(&self.bus, self.rings.ring(), event);
            }
            self.on_link_edge(out);
            out.notify |= before != (self.link.up(), self.link.generation());
        }
        let (mut seen, mut work, mut suspect, mut data_stuck) = (0, false, 0, 0);
        let mut status = self.status();
        for _ in 0..MAX_ROUNDS {
            if status != 0 {
                self.bus.write(DMA_STATUS, status);
                // Measurement only (board 2026-12-15): held through its own acknowledge, or
                // set again by a new event (reads clear here)?
                out.held |= self.status() & status;
            }
            seen |= status;
            let did = self.drain(now, out)?;
            work |= did;
            let acked = status;
            status = self.status();
            if status == 0 {
                break;
            }
            if did {
                suspect = 0;
                continue;
            }
            // Set again after its acknowledge with nothing behind it, twice in a row. A data
            // bit is only noted: its descriptor may not be visible yet (judged per pass below).
            let stuck = suspect & status & acked;
            suspect = status & acked & !stuck;
            data_stuck |= stuck & DATA_BITS;
            let hard = stuck & !DATA_BITS;
            if hard != 0 {
                self.mask(hard, out);
                status &= !hard;
            }
            if status == 0 || (stuck != 0 && status & !data_stuck == 0) {
                break;
            }
        }
        if work || data_stuck == 0 {
            self.data_suspect = 0;
        } else {
            self.data_suspect += 1;
            if self.data_suspect >= STUCK_PASSES {
                self.data_suspect = 0;
                self.data_masked |= data_stuck;
                self.mask(data_stuck, out);
                status &= !data_stuck;
            }
        }
        if self.line_owed {
            self.line_owed = false;
            complete(Drained::after_acknowledge_and_drain());
            status = self.status();
        }
        out.again |= status != 0;
        out.enabled = self.enabled;
        self.stats.empty += u64::from(seen == 0 && !work && !due);
        Ok(())
    }

    /// The due deadline's step: the link machine's, or that of the reset the first link up
    /// begins. Returns the edge to publish now: the first up is held back until the MAC runs.
    fn due_step(&mut self, now: u64, out: &mut Pass) -> Result<Option<Event>, Fault> {
        if let Mac::Resetting { reset, up } = &mut self.mac {
            let up = *up;
            return match reset.step(&self.bus, now) {
                Progress::Waiting => Ok(None),
                Progress::Done => {
                    let (enabled, filter) =
                        start::program(&self.bus, &mut self.rings, self.address)
                            .map_err(Fault::Rings)?;
                    self.enabled = enabled;
                    self.mac = Mac::Running;
                    out.filter = Some(filter);
                    Ok(Some(up))
                }
                Progress::NeverCleared { held, left } => Err(Fault::Reset { held, left }),
            };
        }
        let edge = self.link.step(&self.bus, now);
        if let (Mac::Idle, Some(up @ Event::Up { .. })) = (self.mac, edge) {
            self.mac = Mac::Resetting { reset: SoftReset::begin(&self.bus, now), up };
            return Ok(None);
        }
        Ok(edge)
    }

    /// One round over both rings; `true` = a descriptor moved.
    fn drain(&mut self, now: u64, out: &mut Pass) -> Result<bool, Fault> {
        let armed = self.rings.rx_armed();
        let tx = self.rings.reap_tx().map_err(Fault::Rings)?;
        let rx = self.rings.reap_rx().map_err(Fault::Rings)?;
        // A MAC that does not run yet starts at the ring's base: no poll demand is owed.
        if rx.poll_demand && self.mac == Mac::Running {
            self.bus.write(RX_POLL_DEMAND, 1);
        }
        let sub = self.rings.submit_tx(self.link.up()).map_err(Fault::Rings)?;
        if sub.poll_demand {
            self.bus.write(TX_POLL_DEMAND, 1);
        }
        if rx.frames + rx.dropped > 0 {
            self.link.heard(now);
        }
        let s = &mut self.stats;
        s.rx += u64::from(rx.frames);
        s.tx += u64::from(tx.frames);
        s.tx_batches += u64::from(sub.batches);
        out.notify |= tx.notify | rx.notify | sub.notify;
        let moved = tx.frames + rx.frames + rx.dropped + sub.frames + sub.unsent;
        Ok(moved > 0 || self.rings.rx_armed() != armed)
    }

    /// The enabled status bits. With no source enabled nothing is read: the MAC may be in its
    /// reset.
    fn status(&self) -> u32 {
        match self.enabled {
            0 => 0,
            enabled => self.bus.read(DMA_STATUS) & enabled,
        }
    }

    /// A link up enables the data bits masked before it again: what the MAC raised on a link
    /// that was down says nothing about the rings of this one.
    fn on_link_edge(&mut self, out: &mut Pass) {
        if matches!(out.link, Some(Event::Up { .. })) && self.data_masked != 0 {
            out.unmasked |= core::mem::take(&mut self.data_masked);
            self.enabled |= out.unmasked;
            self.data_suspect = 0;
            let set = self.bus.read(DMA_STATUS) & DATA_BITS;
            if set != 0 {
                self.bus.write(DMA_STATUS, set);
            }
            self.bus.write(DMA_IRQ_ENABLE, self.enabled);
        }
    }

    /// Removes `bits` from the interrupt enable (data bits: until the next link up).
    fn mask(&mut self, bits: u32, out: &mut Pass) {
        out.raw = self.bus.read(DMA_STATUS);
        self.enabled &= !bits;
        self.bus.write(DMA_IRQ_ENABLE, self.enabled);
        self.stats.stuck += u64::from(bits.count_ones());
        out.stuck |= bits;
    }
}
