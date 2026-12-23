// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: emacd's start — the soft reset as a step machine on the loop's `Device` deadline
//! (the fact sheet: set the bit, hold 10 ms, write 0, hold 10 ms; no status bit is documented),
//! then the ONE program step. A restarted driver takes the device over in any state: a previous
//! owner may have left its DMA running on stale ring bases, or have died with the reset bit set —
//! and a register read in that state never returns, which stops the whole board (measured
//! 2026-12-22). So the first word is a write that clears the bit, one hold passes, and only then
//! is anything read. Before the reset was observed complete only stopping words follow: interrupt
//! enable 0, MAC TX/RX off, DMA control 0, the reset bit. The reset clears the two
//! current-descriptor words and leaves the two ring bases (measured 2026-12-22), so the first are
//! what shows it and the second are cleared here. The order is a type (RFC-0134): [`Reset`] holds
//! the registers and no memory; [`Reset::step`] makes a [`ResetDone`] at the read that showed the
//! MAC reset; the driver claims the MAC with it, makes the rings, and `Device::start` takes both.
//!
//! That reset proves the MAC quiet, not that it will send. The transmitter runs on the PHY's
//! clock, and a MAC reset before the PHY gives it (measured 2026-12-23: 58 ms after the PHY's own
//! reset hold, not yet; 133 ms, yes) takes the first descriptors and sends nothing, until the next
//! reset. So the MAC is reset once more at the first link up, where the PHY has shown its clock
//! ([`SoftReset`], run by the device), and only then programmed.
//!
//! The group filter (TASK-0331 P1): the MAC accepts every group frame — the four hash words are
//! all ones — and the stack is the filter (it drops a datagram to a group it did not join;
//! RFC-0105 §1: a driver delivers the group frames the link carries, membership is the stack's).
//! All ones and all zeros are the two settings whose meaning does not depend on the MAC's hash
//! function, which is not measured. An exact filter replaces the constant when the driver
//! contract carries the joined groups and the function was measured on the stock system (a
//! join-and-diff, `docs/board/measurements/2026-12-14-ethernet-entropy-clock/README.md`). The
//! address filter stays filter 1 only — never promiscuous.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P1)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/host/reset.rs (`test_start_makes_no_memory_before_the_reset_completed`,
//!   `test_reject_reset_that_never_completes`, `test_reject_a_reset_the_dma_side_did_not_see`,
//!   `test_reject_a_ring_base_that_does_not_clear`, `a_dead_drivers_ring_bases_are_cleared`,
//!   `a_mac_left_in_reset_is_released_before_it_is_read`), tests/host/device.rs (the measured
//!   idle words,
//!   `a_group_frame_reaches_the_ring_after_start`, `the_group_filter_is_set_before_receive_runs`)

use nexus_abi::SharedMem;
use nexus_driverkit::{CacheOps, DmaMemory};
use nexus_hal::Bus;

use crate::regs::{
    address_words, DMA_CONFIG, DMA_CONFIG_RUN, DMA_CONFIG_SOFT_RESET, DMA_CONTROL,
    DMA_CONTROL_RX_RUN, DMA_CONTROL_TX_RUN, DMA_IRQ_ENABLE, DMA_STATUS, IRQ_ALL, IRQ_ENABLED,
    JABBER_STOCK, MAC_ADDRESS1_HIGH, MAC_ADDRESS1_LOW, MAC_ADDRESS1_MED, MAC_ADDRESS_CONTROL,
    MAC_ADDRESS_FILTER1, MAC_IRQ_ENABLE, MAC_RX_CONTROL, MAC_RX_ENABLE, MAC_RX_STORE_FORWARD,
    MAC_TX_AUTO_RETRY, MAC_TX_CONTROL, MAC_TX_ENABLE, MAX_FRAME_SIZE, MAX_FRAME_STOCK,
    MULTICAST_HASH, MULTICAST_HASH_ALL, RX_CURRENT_DESC, RX_JABBER_SIZE, RX_MITIGATION,
    RX_MITIGATION_STOCK, RX_RING_BASE, RX_START_STOCK, RX_START_THRESHOLD, TX_CURRENT_DESC,
    TX_FIFO_ALMOST_FULL, TX_FIFO_ALMOST_FULL_STOCK, TX_JABBER_SIZE, TX_RING_BASE, TX_START_STOCK,
    TX_START_THRESHOLD,
};
use crate::rings::{FrameCache, Rings, RingsError};

/// Each of the soft reset's two fixed holds (the fact sheet: 9-10 ms).
pub const RESET_HOLD_NS: u64 = 10_000_000;
/// Reads of the reset bit, one hold apart, from the end of the second hold on; still set at
/// the last one: the reset never completed (`step=reset`).
pub const RESET_CHECKS: u32 = 4;

/// What the MAC's DMA side held before this driver stopped it (`emacd: found`): at a cold start
/// nothing, after a driver that died what that one left running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    /// A DMA run bit read set.
    pub running: bool,
    /// A current-descriptor word read non-zero: the DMA ran since the MAC's last reset.
    pub current: bool,
    /// A ring base read non-zero.
    pub bases: bool,
}

impl Found {
    fn read<B: Bus>(bus: &B) -> Self {
        Found {
            running: bus.read(DMA_CONTROL) & (DMA_CONTROL_TX_RUN | DMA_CONTROL_RX_RUN) != 0,
            current: bus.read(TX_CURRENT_DESC) != 0 || bus.read(RX_CURRENT_DESC) != 0,
            bases: bus.read(TX_RING_BASE) != 0 || bus.read(RX_RING_BASE) != 0,
        }
    }

    /// The DMA side as the reset leaves it: no run bit, no current descriptor.
    fn reset(&self) -> bool {
        !self.running && !self.current
    }
}

/// Proof that the MAC's soft reset completed and that no register names memory of a driver before
/// this one: the reset bit read clear after the holds, no run bit, both current-descriptor words
/// zero (read-only words that only the reset itself clears: without them the proof would be this
/// driver reading its own writes), and then both ring bases, which the reset leaves, written 0
/// and read back 0. What the MAC is claimed with (RFC-0134) and started from
/// ([`super::Device::start`]); it owns the registers, so nothing else writes them in between.
/// Made by [`Reset::step`] alone.
pub struct ResetDone<B> {
    pub(super) bus: B,
}

impl<B> nexus_abi::Quiesced for ResetDone<B> {}

/// What a due step did.
#[must_use]
pub enum Step<B> {
    /// Nothing due, or the next hold began.
    Waiting(Reset<B>),
    /// The MAC answered: what a previous owner left. It is stopped and in its reset now.
    Found(Reset<B>, Found),
    /// The reset was observed complete: claim the MAC, make its memory, start it.
    Complete(ResetDone<B>),
    /// The MAC never read as reset, through every check; what the last one read.
    NeverCleared {
        /// The reset bit read set.
        held: bool,
        /// The DMA side at that read.
        left: Found,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// The reset bit is set; at `at` it is written 0. No register is read in this hold.
    Held { at: u64 },
    /// The bit was written 0; at `at` it is read (`left` more reads after that one).
    Released { at: u64, left: u32 },
}

/// The soft reset itself, over registers its owner keeps: set, held, released, read back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SoftReset {
    phase: Phase,
}

/// Where a soft reset stands after a step.
pub(super) enum Progress {
    Waiting,
    /// Read back complete, both ring bases cleared.
    Done,
    /// As [`Step::NeverCleared`].
    NeverCleared {
        held: bool,
        left: Found,
    },
}

impl SoftReset {
    /// Stops the MAC and sets the reset bit. Until [`Progress::Done`] no register is read but by
    /// [`Self::step`]: a read while the bit is set never returns.
    pub(super) fn begin<B: Bus>(bus: &B, now: u64) -> Self {
        bus.write(DMA_IRQ_ENABLE, 0);
        bus.write(MAC_TX_CONTROL, 0);
        bus.write(MAC_RX_CONTROL, 0);
        bus.write(DMA_CONTROL, 0);
        bus.write(DMA_CONFIG, DMA_CONFIG_SOFT_RESET);
        SoftReset { phase: Phase::Held { at: now.saturating_add(RESET_HOLD_NS) } }
    }

    /// The end of the hold in progress.
    pub(super) const fn deadline(&self) -> u64 {
        match self.phase {
            Phase::Held { at } | Phase::Released { at, .. } => at,
        }
    }

    /// The due step: after the first hold release the bit, after the second read the MAC (and
    /// after each further hold, [`RESET_CHECKS`] reads in all).
    pub(super) fn step<B: Bus>(&mut self, bus: &B, now: u64) -> Progress {
        if now < self.deadline() {
            return Progress::Waiting;
        }
        let at = now.saturating_add(RESET_HOLD_NS);
        self.phase = match self.phase {
            Phase::Held { .. } => {
                bus.write(DMA_CONFIG, 0);
                Phase::Released { at, left: RESET_CHECKS - 1 }
            }
            Phase::Released { left, .. } => {
                let held = bus.read(DMA_CONFIG) & DMA_CONFIG_SOFT_RESET != 0;
                let mut found = Found::read(bus);
                if !held && found.reset() {
                    // The reset leaves the bases written before it.
                    bus.write(TX_RING_BASE, 0);
                    bus.write(RX_RING_BASE, 0);
                    found = Found::read(bus);
                    if found.reset() && !found.bases {
                        return Progress::Done;
                    }
                }
                match left.checked_sub(1) {
                    Some(left) => Phase::Released { at, left },
                    None => return Progress::NeverCleared { held, left: found },
                }
            }
        };
        Progress::Waiting
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// The reset bit was cleared, in case a dead driver had set it; from `at` on the MAC answers.
    Taken {
        at: u64,
    },
    Soft(SoftReset),
}

/// The MAC in its reset: the registers and the holds, no ring and no memory.
pub struct Reset<B> {
    bus: B,
    stage: Stage,
}

impl<B: Bus> Reset<B> {
    /// Clears the reset bit a driver before this one may have died with, and reads nothing: the
    /// word is the one a running MAC holds, so to every other state the write changes nothing.
    pub fn begin(bus: B, now: u64) -> Self {
        bus.write(DMA_CONFIG, DMA_CONFIG_RUN);
        Reset { bus, stage: Stage::Taken { at: now.saturating_add(RESET_HOLD_NS) } }
    }

    /// The end of the hold in progress.
    pub fn deadline(&self) -> u64 {
        match &self.stage {
            Stage::Taken { at } => *at,
            Stage::Soft(soft) => soft.deadline(),
        }
    }

    /// The due step: after the first hold read what was left, stop it and begin the soft reset;
    /// from then on that reset's steps.
    pub fn step(mut self, now: u64) -> Step<B> {
        if now < self.deadline() {
            return Step::Waiting(self);
        }
        match &mut self.stage {
            Stage::Taken { .. } => {
                let found = Found::read(&self.bus);
                self.stage = Stage::Soft(SoftReset::begin(&self.bus, now));
                Step::Found(self, found)
            }
            Stage::Soft(soft) => match soft.step(&self.bus, now) {
                Progress::Waiting => Step::Waiting(self),
                Progress::Done => Step::Complete(ResetDone { bus: self.bus }),
                Progress::NeverCleared { held, left } => Step::NeverCleared { held, left },
            },
        }
    }
}

/// The receive filter as the MAC holds it after [`program`], read back from its registers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RxFilter {
    /// The four hash words as the reset left them (read before they were written).
    pub reset: [u16; 4],
    /// The four hash words read back after the write.
    pub hash: [u16; 4],
    /// The address control word read back.
    pub control: u32,
}

impl RxFilter {
    /// Every group frame passes the MAC: all four words read all ones.
    #[must_use]
    pub fn all_groups(&self) -> bool {
        self.hash == [MULTICAST_HASH_ALL as u16; 4]
    }
}

fn hash_words<B: Bus>(bus: &B) -> [u16; 4] {
    MULTICAST_HASH.map(|addr| bus.read(addr) as u16)
}

/// Programs the MAC from the stock words (the fact sheet's order: DMA configuration, address,
/// sizes, thresholds, the ring bases, receive armed, then transmit and receive run, interrupt
/// enable last). The group filter belongs to the address block: all ones, before receive is
/// enabled. Returns the interrupt sources enabled and the receive filter as read back.
pub(super) fn program<B, D, C, M, F>(
    bus: &B,
    rings: &mut Rings<D, C, M, F>,
    mac: [u8; 6],
) -> Result<(u32, RxFilter), RingsError>
where
    B: Bus,
    D: DmaMemory,
    C: CacheOps,
    M: SharedMem + Clone,
    F: FrameCache,
{
    bus.write(DMA_CONFIG, DMA_CONFIG_RUN);
    bus.write(RX_MITIGATION, RX_MITIGATION_STOCK);
    let [high, med, low] = address_words(mac);
    bus.write(MAC_ADDRESS1_HIGH, high);
    bus.write(MAC_ADDRESS1_MED, med);
    bus.write(MAC_ADDRESS1_LOW, low);
    bus.write(MAC_ADDRESS_CONTROL, MAC_ADDRESS_FILTER1);
    let reset = hash_words(bus);
    for word in MULTICAST_HASH {
        bus.write(word, MULTICAST_HASH_ALL);
    }
    let filter = RxFilter { reset, hash: hash_words(bus), control: bus.read(MAC_ADDRESS_CONTROL) };
    bus.write(MAX_FRAME_SIZE, MAX_FRAME_STOCK);
    bus.write(TX_JABBER_SIZE, JABBER_STOCK);
    bus.write(RX_JABBER_SIZE, JABBER_STOCK);
    bus.write(TX_FIFO_ALMOST_FULL, TX_FIFO_ALMOST_FULL_STOCK);
    bus.write(TX_START_THRESHOLD, TX_START_STOCK);
    bus.write(RX_START_THRESHOLD, RX_START_STOCK);
    bus.write(MAC_IRQ_ENABLE, 0);
    // What a previous owner left in the status is not this driver's event (cleared before the
    // DMA runs, so no event of this driver's is lost to it). Only bits that read set are
    // written: the stock driver writes back only what it read set.
    let left = bus.read(DMA_STATUS) & IRQ_ALL;
    if left != 0 {
        bus.write(DMA_STATUS, left);
    }
    bus.write(TX_RING_BASE, rings.tx_base());
    bus.write(RX_RING_BASE, rings.rx_base());
    // The receive DMA does not run yet: it starts at the base, so no poll demand is owed.
    let _ = rings.arm_rx()?;
    bus.write(MAC_TX_CONTROL, MAC_TX_ENABLE | MAC_TX_AUTO_RETRY);
    bus.write(DMA_CONTROL, DMA_CONTROL_TX_RUN);
    bus.write(MAC_RX_CONTROL, MAC_RX_ENABLE | MAC_RX_STORE_FORWARD);
    bus.write(DMA_CONTROL, DMA_CONTROL_TX_RUN | DMA_CONTROL_RX_RUN);
    bus.write(DMA_IRQ_ENABLE, IRQ_ENABLED);
    Ok((IRQ_ENABLED, filter))
}
