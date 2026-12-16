// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: one MDIO transaction (clause 22) inside the MAC's window, as a step machine: `start`
//! writes the data and command words, each `poll` reads the busy bit once, and the caller holds
//! the next poll on its loop's `Device` deadline (100 us) — no wait inside a handler
//! (TASK-0370). A transaction that stays busy for `MAX_POLLS` polls (10 ms, the fact sheet's
//! bound) ends as `TimedOut`; nothing spins.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P1)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/mdio.rs (read, write, the bound)

use nexus_hal::Bus;

use crate::regs::{mdio_command, MDIO_CONTROL, MDIO_DATA, MDIO_START};

/// The interval between two polls of the busy bit, in nanoseconds (the fact sheet's 100 us).
pub const POLL_NS: u64 = 100_000;
/// Polls before a transaction is given up (10 ms).
pub const MAX_POLLS: u32 = 100;

/// One clause-22 operation on the PHY at `phy`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Read { phy: u8, reg: u8 },
    Write { phy: u8, reg: u8, value: u16 },
}

/// What one poll found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Poll {
    /// Still busy: poll again after `POLL_NS`.
    Busy,
    /// Done; a read carries the register's value.
    Done(Option<u16>),
    /// Busy past the bound.
    TimedOut,
}

/// The transaction in flight, if any.
#[derive(Debug, Default)]
pub struct Mdio {
    pending: Option<(Op, u32)>,
}

impl Mdio {
    pub const fn new() -> Self {
        Mdio { pending: None }
    }

    /// `true` while a transaction waits for its completion.
    pub const fn busy(&self) -> bool {
        self.pending.is_some()
    }

    /// Start `op`. A transaction already in flight is never overwritten: `false`.
    pub fn start<B: Bus>(&mut self, bus: &B, op: Op) -> bool {
        if self.pending.is_some() {
            return false;
        }
        match op {
            Op::Read { phy, reg } => {
                bus.write(MDIO_DATA, 0);
                bus.write(MDIO_CONTROL, mdio_command(phy, reg, true));
            }
            Op::Write { phy, reg, value } => {
                bus.write(MDIO_DATA, u32::from(value));
                bus.write(MDIO_CONTROL, mdio_command(phy, reg, false));
            }
        }
        self.pending = Some((op, 0));
        true
    }

    /// Read the busy bit once. With nothing in flight: `Done(None)`.
    pub fn poll<B: Bus>(&mut self, bus: &B) -> Poll {
        let Some((op, polls)) = self.pending else { return Poll::Done(None) };
        if bus.read(MDIO_CONTROL) & MDIO_START == 0 {
            self.pending = None;
            return Poll::Done(match op {
                Op::Read { .. } => Some((bus.read(MDIO_DATA) & 0xffff) as u16),
                Op::Write { .. } => None,
            });
        }
        if polls + 1 >= MAX_POLLS {
            self.pending = None;
            return Poll::TimedOut;
        }
        self.pending = Some((op, polls + 1));
        Poll::Busy
    }
}
