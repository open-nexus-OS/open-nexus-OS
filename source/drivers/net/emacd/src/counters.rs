// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the MAC's own frame counters, read for the board's measurement lines — what the
//! MAC itself counted on the wire against what the rings delivered (the `net-lease` chain,
//! 2026-12-15: an answer the router may have sent that never reached the receive ring).
//! The statistics block: write a counter's index with bit 15 to the control word, wait
//! until bit 15 clears, read the counter as two 16-bit halves (high, low). 12 transmit and
//! 25 receive counters in hardware order; their names are not documented, so they are
//! printed in order and named from their deltas against the driver's own counts. The missed
//! frame counter (0x024) and the stop/flush counter (0x028) are plain reads.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P2, measurement)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/host/device.rs (a read against the model: the order, a busy counter)
//!
//! INVARIANTS:
//! - Bounded: at most [`BUSY_READS`] reads of a control word per counter; a counter whose
//!   read did not complete reads [`BUSY`], never a guess.
//! - Read-only towards the frames: nothing here touches a ring, an enable or a status bit.

use nexus_hal::Bus;

use crate::regs::MISSED_FRAMES;

/// Transmit counters of the statistics block.
pub const TX_COUNTERS: usize = 12;
/// Receive counters of the statistics block.
pub const RX_COUNTERS: usize = 25;
/// Control-word reads a counter may take before it reads [`BUSY`].
pub const BUSY_READS: u32 = 256;
/// A counter whose read did not complete.
pub const BUSY: u32 = u32::MAX;

const STOP_FLUSH: usize = 0x028;
const RX_CONTROL: usize = 0x1a8;
const TX_CONTROL: usize = 0x1b4;
const START: u32 = 1 << 15;

/// The MAC's counters at one moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Counters {
    pub tx: [u32; TX_COUNTERS],
    pub rx: [u32; RX_COUNTERS],
    pub missed: u32,
    pub stop_flush: u32,
}

/// Reads every counter once.
pub fn read<B: Bus>(bus: &B) -> Counters {
    let mut c = Counters { tx: [0; TX_COUNTERS], rx: [0; RX_COUNTERS], missed: 0, stop_flush: 0 };
    for (i, v) in c.tx.iter_mut().enumerate() {
        *v = one(bus, TX_CONTROL, i as u32);
    }
    for (i, v) in c.rx.iter_mut().enumerate() {
        *v = one(bus, RX_CONTROL, i as u32);
    }
    c.missed = bus.read(MISSED_FRAMES);
    c.stop_flush = bus.read(STOP_FLUSH);
    c
}

/// One counter: index + start, wait for the start bit to clear, high and low half.
fn one<B: Bus>(bus: &B, control: usize, index: u32) -> u32 {
    bus.write(control, (index & 0x1f) | START);
    for _ in 0..BUSY_READS {
        if bus.read(control) & START == 0 {
            let high = bus.read(control + 4) & 0xffff;
            let low = bus.read(control + 8) & 0xffff;
            return (high << 16) | low;
        }
    }
    BUSY
}
