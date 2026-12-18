// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: emacd's start — the soft reset as a step machine on the loop's `Device` deadline
//! (the fact sheet: set the bit, hold 10 ms, write 0, hold 10 ms; no status bit is documented),
//! then the ONE program step. A restarted driver takes the device over in any state (a previous
//! owner may have left its DMA running on stale ring bases), so before the reset was observed
//! complete only stopping words are written: interrupt enable 0, MAC TX/RX off, DMA control 0,
//! the reset bit. [`program`] takes a [`ResetDone`], which only [`Start::step`] makes, at the
//! read that showed the reset bit clear: no ring base, no run bit, no poll demand and no armed
//! descriptor exists before it.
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
//! TEST_COVERAGE: tests/host/device.rs (`test_start_names_nothing_before_the_reset_completed`,
//!   `test_reject_reset_that_never_completes`, the measured idle words,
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
    MULTICAST_HASH, MULTICAST_HASH_ALL, RX_JABBER_SIZE, RX_MITIGATION, RX_MITIGATION_STOCK,
    RX_RING_BASE, RX_START_STOCK, RX_START_THRESHOLD, TX_FIFO_ALMOST_FULL,
    TX_FIFO_ALMOST_FULL_STOCK, TX_JABBER_SIZE, TX_RING_BASE, TX_START_STOCK, TX_START_THRESHOLD,
};
use crate::rings::{FrameCache, Rings, RingsError};

/// Each of the soft reset's two fixed holds (the fact sheet: 9-10 ms).
pub const RESET_HOLD_NS: u64 = 10_000_000;
/// Reads of the reset bit, one hold apart, from the end of the second hold on; still set at
/// the last one: the reset never completed (`step=reset`).
pub const RESET_CHECKS: u32 = 4;

/// Proof that the reset bit was read clear after the holds — what [`program`] takes.
pub(super) struct ResetDone(());

/// What a due step did.
pub(super) enum Step {
    /// Nothing due, or the next hold began.
    Waiting,
    /// The reset bit read clear: program the MAC now.
    Complete(ResetDone),
    /// The reset bit stayed set through every check.
    NeverCleared,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// `begin` not called yet: nothing written.
    Idle,
    /// The reset bit is set; at `at` it is written 0.
    Held { at: u64 },
    /// The bit was written 0; at `at` it is read (`left` more reads after that one).
    Released { at: u64, left: u32 },
    /// The reset was observed complete.
    Running,
    /// The reset bit never read clear.
    Failed,
}

/// The reset machine.
pub(super) struct Start {
    phase: Phase,
}

impl Start {
    pub(super) const fn new() -> Self {
        Start { phase: Phase::Idle }
    }

    /// `true` once the reset was observed complete.
    pub(super) const fn running(&self) -> bool {
        matches!(self.phase, Phase::Running)
    }

    /// The end of the hold in progress.
    pub(super) const fn deadline(&self) -> Option<u64> {
        match self.phase {
            Phase::Held { at } | Phase::Released { at, .. } => Some(at),
            Phase::Idle | Phase::Running | Phase::Failed => None,
        }
    }

    /// Stops what a previous owner left running and sets the reset bit — nothing else. Only
    /// from `Idle`.
    pub(super) fn begin<B: Bus>(&mut self, bus: &B, now: u64) {
        if self.phase != Phase::Idle {
            return;
        }
        bus.write(DMA_IRQ_ENABLE, 0);
        bus.write(MAC_TX_CONTROL, 0);
        bus.write(MAC_RX_CONTROL, 0);
        bus.write(DMA_CONTROL, 0);
        bus.write(DMA_CONFIG, DMA_CONFIG_SOFT_RESET);
        self.phase = Phase::Held { at: now.saturating_add(RESET_HOLD_NS) };
    }

    /// The due step: release the bit after the first hold, read it after the second (and
    /// after each further hold, `RESET_CHECKS` reads in all).
    pub(super) fn step<B: Bus>(&mut self, bus: &B, now: u64) -> Step {
        match self.phase {
            Phase::Held { at } if now >= at => {
                bus.write(DMA_CONFIG, 0);
                let at = now.saturating_add(RESET_HOLD_NS);
                self.phase = Phase::Released { at, left: RESET_CHECKS - 1 };
                Step::Waiting
            }
            Phase::Released { at, left } if now >= at => {
                if bus.read(DMA_CONFIG) & DMA_CONFIG_SOFT_RESET == 0 {
                    self.phase = Phase::Running;
                    return Step::Complete(ResetDone(()));
                }
                if left == 0 {
                    self.phase = Phase::Failed;
                    return Step::NeverCleared;
                }
                let at = now.saturating_add(RESET_HOLD_NS);
                self.phase = Phase::Released { at, left: left - 1 };
                Step::Waiting
            }
            _ => Step::Waiting,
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
    _done: ResetDone,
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
