// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the MAC's DMA-facing registers for the device suites (architect 5.1, F4.3, F5.3):
//! the interrupt status as write-1-to-clear (optionally with bits that never clear), set from
//! what the DMA engine did; the soft reset bit, which stops the engine and reads set for `n`
//! reads (or forever) before it reads clear, and which clears the two current-descriptor words
//! but not the two ring bases (measured on the stock system, 2026-12-22); a transmitter that a
//! reset leaves dead when the PHY gave no clock (measured 2026-12-23; here no clock without an up
//! link, the worst case a driver must survive); the engine started only
//! by both run bits on two ring bases written after the last reset (a base of 0 names no ring);
//! the poll demands; and the interrupt line, level or
//! edge: delivery masks it until the driver completes it, an edge while masked is lost (the
//! worst case a driver must survive). The group filter is modelled as far as it is known: a
//! frame to a group address (not broadcast) is dropped while the four hash words are zero and
//! taken when all four are `0xffff`; any other value fails the test, because the MAC's hash
//! function is not measured. Every other register (MDIO and the PHY included) is the plain
//! register file [`Model`]. Every access is logged in order.
//! OWNERS: @runtime @drivers

use std::cell::RefCell;
use std::rc::Rc;

use emacd::regs::{
    DMA_CONFIG, DMA_CONFIG_SOFT_RESET, DMA_CONTROL, DMA_CONTROL_RX_RUN, DMA_CONTROL_TX_RUN,
    DMA_IRQ_ENABLE, DMA_STATUS, IRQ_RX_DONE, IRQ_RX_MISSED, IRQ_RX_UNAVAILABLE, IRQ_TX_DONE,
    MULTICAST_HASH, RX_CURRENT_DESC, RX_MITIGATION, RX_POLL_DEMAND, RX_RING_BASE, TX_CURRENT_DESC,
    TX_POLL_DEMAND, TX_RING_BASE,
};
use nexus_hal::Bus;

use super::dma::{Arrival, Dma};
use super::{Machine, Model};

/// How the line signals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line {
    Level,
    Edge,
}

/// One register access of the driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read(usize, u32),
    Write(usize, u32),
}

#[derive(Default)]
struct State {
    status: u32,
    /// Status bits a write of 1 does not clear.
    stuck: u32,
    /// Receive done held by a mitigation word whose frame count is 0 (board 2026-12-16, a status
    /// read after each start step: the write of 0 to the mitigation register set receive done,
    /// and no acknowledge cleared it, even with the receive DMA stopped). Only the reset clears
    /// it.
    held: u32,
    /// Writes of a status bit that did not read set at the write (the stock driver writes back
    /// only what it read set; a write of a clear bit is this driver's fault).
    blind: u32,
    /// Reads that show the reset bit after it was set (`None`: it never clears).
    reset_reads: Option<u32>,
    /// The reset does not reach the DMA side: the current-descriptor words stay.
    deaf: bool,
    /// The ring bases take no write of 0.
    sticky_bases: bool,
    /// The last reset ran without the PHY's clock.
    tx_dead: bool,
    /// The reset bit is written 1: the bus answers no read (board 2026-12-22).
    unanswered: bool,
    /// While in reset: the reads left before it clears.
    resetting: Option<Option<u32>>,
    log: Vec<Access>,
    edge: bool,
    masked: bool,
    pending: bool,
    level: bool,
    tx_base: Option<u32>,
    rx_base: Option<u32>,
    /// The engine's counters already turned into status bits.
    seen: (u64, u64, usize),
}

/// The MAC as the driver sees it.
pub struct Mac {
    pub file: Model,
    pub m: Rc<RefCell<Machine>>,
    s: RefCell<State>,
}

/// The driver's handle on the window.
#[derive(Clone)]
pub struct MacBus(pub Rc<Mac>);

impl Bus for MacBus {
    fn read(&self, addr: usize) -> u32 {
        self.0.read(addr)
    }

    fn write(&self, addr: usize, value: u32) {
        self.0.write(addr, value);
    }
}

impl Mac {
    /// `reset_reads`: reads the reset bit stays set for (`None`: forever).
    pub fn new(file: Model, m: Rc<RefCell<Machine>>, line: Line, reset_reads: Option<u32>) -> Self {
        let s = State { reset_reads, edge: line == Line::Edge, ..State::default() };
        Mac { file, m, s: RefCell::new(s) }
    }

    pub fn word(&self, addr: usize) -> u32 {
        match addr {
            DMA_STATUS => self.s.borrow().status,
            _ => self.file.word(addr),
        }
    }

    pub fn log(&self) -> Vec<Access> {
        self.s.borrow().log.clone()
    }

    pub fn log_len(&self) -> usize {
        self.s.borrow().log.len()
    }

    /// A previous owner's engine runs on `tx` and `rx`, as it left it.
    pub fn left_running(&self, tx: u32, rx: u32) {
        self.file.write(TX_RING_BASE, tx);
        self.file.write(RX_RING_BASE, rx);
        self.file.write(TX_CURRENT_DESC, tx);
        self.file.write(RX_CURRENT_DESC, rx);
        self.file.write(DMA_CONTROL, DMA_CONTROL_TX_RUN | DMA_CONTROL_RX_RUN);
        self.m.borrow_mut().dma = Some(Dma::new(tx, rx));
    }

    /// What a driver that died inside its reset leaves: the reset bit set.
    pub fn left_in_reset(&self) {
        self.file.write(DMA_CONFIG, DMA_CONFIG_SOFT_RESET);
        self.s.borrow_mut().unanswered = true;
    }

    /// The soft reset does not reach the DMA side.
    pub fn deafen_the_reset(&self) {
        self.s.borrow_mut().deaf = true;
    }

    /// The ring bases keep their value when 0 is written.
    pub fn stick_the_bases(&self) {
        self.s.borrow_mut().sticky_bases = true;
    }

    /// The reset in progress never reads clear.
    pub fn hold_the_reset(&self) {
        self.s.borrow_mut().resetting = Some(None);
    }

    /// Whether the engine runs.
    pub fn dma_running(&self) -> bool {
        self.m.borrow().dma.is_some()
    }

    /// Status bits the driver wrote while they read clear (none, if it writes back only what
    /// it read set).
    pub fn blind_writes(&self) -> u32 {
        self.s.borrow().blind
    }

    /// Makes `bits` never clear and raises them.
    pub fn stick(&self, bits: u32) {
        {
            let mut s = self.s.borrow_mut();
            s.stuck |= bits;
            s.status |= bits;
        }
        self.sync();
    }

    /// `bits` clear again on their acknowledge (what a link that came up again does to a bit
    /// the MAC raised while it was down).
    pub fn unstick(&self, bits: u32) {
        self.s.borrow_mut().stuck &= !bits;
        self.sync();
    }

    /// Whether the group filter passes `frame`. Unicast and broadcast are not its business.
    fn group_filter_passes(&self, frame: &[u8]) -> bool {
        let group = frame.first().is_some_and(|b| b & 1 != 0);
        let broadcast = frame.len() >= 6 && frame[..6] == [0xff; 6];
        if !group || broadcast {
            return true;
        }
        let words = MULTICAST_HASH.map(|addr| self.file.word(addr));
        match words {
            [0, 0, 0, 0] => false,
            [0xffff, 0xffff, 0xffff, 0xffff] => true,
            other => panic!("the hash function is not measured: {other:x?}"),
        }
    }

    /// A frame from the wire; the engine takes it at once (lost when it does not run, or when
    /// the group filter does not pass it).
    pub fn arrive(&self, frame: Vec<u8>) {
        if !self.group_filter_passes(&frame) {
            return;
        }
        {
            let mut m = self.m.borrow_mut();
            let Some(dma) = &mut m.dma else { return };
            dma.incoming.push_back(Arrival { frame, error: false });
        }
        self.settle();
    }

    /// The engine works until nothing moves, then the status follows.
    pub fn settle(&self) {
        self.m.borrow_mut().device(u64::MAX);
        self.sync();
    }

    /// The kernel delivers the line: `true` once per assertion; masked until [`Self::complete`].
    pub fn deliver(&self) -> bool {
        self.sync();
        let mut s = self.s.borrow_mut();
        if !s.pending {
            return false;
        }
        (s.pending, s.masked) = (false, true);
        true
    }

    /// The driver completed the line.
    pub fn complete(&self) {
        self.s.borrow_mut().masked = false;
        self.sync();
    }

    /// Whether the kernel would deliver the line now.
    pub fn line_pending(&self) -> bool {
        self.sync();
        self.s.borrow().pending
    }

    /// The status from what the engine did, then the line from the status.
    pub fn sync(&self) {
        let m = self.m.borrow();
        let mut s = self.s.borrow_mut();
        if let Some(dma) = &m.dma {
            let (tx, rx, missed) = s.seen;
            let mut bits = 0;
            if dma.tx_irqs > tx {
                bits |= IRQ_TX_DONE;
            }
            if dma.rx_frames > rx {
                bits |= IRQ_RX_DONE;
            }
            if dma.missed.len() > missed {
                bits |= IRQ_RX_MISSED | IRQ_RX_UNAVAILABLE;
            }
            s.status |= bits;
            s.seen = (dma.tx_irqs, dma.rx_frames, dma.missed.len());
        }
        // A request, once latched, stays pending until delivered (the controller's pending bit),
        // even if the status drops meanwhile: a spurious delivery is the driver's empty wake.
        let level = s.status & self.file.word(DMA_IRQ_ENABLE) != 0;
        if !s.masked && level && (!s.edge || !s.level) {
            s.pending = true;
        }
        s.level = level;
    }

    fn read(&self, addr: usize) -> u32 {
        assert!(!self.s.borrow().unanswered, "a read of {addr:#x} in reset stops the board");
        let value = match addr {
            DMA_STATUS => self.s.borrow().status,
            DMA_CONFIG => self.reset_read(),
            _ => self.file.read(addr),
        };
        self.s.borrow_mut().log.push(Access::Read(addr, value));
        value
    }

    fn reset_read(&self) -> u32 {
        let stored = self.file.word(DMA_CONFIG) & !DMA_CONFIG_SOFT_RESET;
        let mut s = self.s.borrow_mut();
        match s.resetting {
            None => stored,
            Some(None) => stored | DMA_CONFIG_SOFT_RESET,
            Some(Some(0)) => {
                s.resetting = None;
                stored
            }
            Some(Some(n)) => {
                s.resetting = Some(Some(n - 1));
                stored | DMA_CONFIG_SOFT_RESET
            }
        }
    }

    fn write(&self, addr: usize, value: u32) {
        self.s.borrow_mut().log.push(Access::Write(addr, value));
        match addr {
            DMA_STATUS => {
                let mut s = self.s.borrow_mut();
                s.blind |= value & !s.status;
                let clear = value & !s.stuck & !s.held;
                s.status &= !clear;
            }
            DMA_CONFIG => {
                self.file.write(addr, value);
                self.s.borrow_mut().unanswered = value & DMA_CONFIG_SOFT_RESET != 0;
                if value & DMA_CONFIG_SOFT_RESET != 0 {
                    self.m.borrow_mut().dma = None;
                    let mut s = self.s.borrow_mut();
                    s.resetting = Some(s.reset_reads);
                    s.tx_dead = !self.file.phy.borrow().linked();
                    (s.status, s.tx_base, s.rx_base) = (s.stuck, None, None);
                    s.held = 0;
                    self.file.write(DMA_CONTROL, 0);
                    if !s.deaf {
                        self.file.write(TX_CURRENT_DESC, 0);
                        self.file.write(RX_CURRENT_DESC, 0);
                    }
                }
            }
            RX_MITIGATION => {
                self.file.write(addr, value);
                if value & 0xff == 0 {
                    let mut s = self.s.borrow_mut();
                    s.held |= IRQ_RX_DONE;
                    s.status |= IRQ_RX_DONE;
                }
            }
            TX_RING_BASE | RX_RING_BASE => {
                let mut s = self.s.borrow_mut();
                if value != 0 || !s.sticky_bases {
                    self.file.write(addr, value);
                }
                let base = if addr == TX_RING_BASE { &mut s.tx_base } else { &mut s.rx_base };
                *base = (value != 0).then_some(value);
            }
            DMA_CONTROL => {
                self.file.write(addr, value);
                self.start_engine(value);
            }
            TX_POLL_DEMAND | RX_POLL_DEMAND => {
                if let Some(dma) = &mut self.m.borrow_mut().dma {
                    if addr == TX_POLL_DEMAND {
                        dma.poll_tx();
                    } else {
                        dma.poll_rx();
                    }
                }
            }
            _ => self.file.write(addr, value),
        }
        self.sync();
    }

    /// Both run bits on two bases written since the last reset start the engine at them.
    fn start_engine(&self, control: u32) {
        let run = DMA_CONTROL_TX_RUN | DMA_CONTROL_RX_RUN;
        let mut m = self.m.borrow_mut();
        let mut s = self.s.borrow_mut();
        if control & run == 0 {
            m.dma = None;
            return;
        }
        let (Some(tx), Some(rx)) = (s.tx_base, s.rx_base) else { return };
        if control & run == run && m.dma.is_none() && s.resetting.is_none() {
            let mut dma = Dma::new(tx, rx);
            dma.tx_dead = s.tx_dead;
            m.dma = Some(dma);
            s.seen = (0, 0, 0);
        }
    }
}
