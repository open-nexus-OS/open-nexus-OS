// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The transport without an operating system: the host's side runs in place whenever the client
//! sleeps. A chip's host tests run its real code over the real rings, with only the card made up.
//!
//! OWNERS: @drivers
//! STATUS: Experimental (TASK-0248 P1)
//! TEST_COVERAGE: `sdio/tests.rs` stands on it

use alloc::sync::Arc;

use super::client::{BusError, ClientSide, Host};
use super::host::{Card, HostSide, Next, Stats};
use super::{object_bytes, Facts, BUS_UP};
use crate::shared_ring::{HostMem, RingError};

/// A card made up for a test.
pub trait ModelCard: Card {
    /// The object it moves data in and out of; called once.
    fn attach(&mut self, mem: Arc<HostMem>);
    /// Lets time pass until `ns`.
    fn advance_to(&mut self, ns: u64);
    /// Whether its interrupt line is up. The model asks when nothing else is to do; only an
    /// interrupt that is let through counts.
    fn irq_line(&mut self) -> bool;
}

/// The host service in place of its process.
pub struct Model<C> {
    pub card: C,
    host: HostSide<Arc<HostMem>>,
    doorbell: bool,
    /// Notifies the client sent.
    pub notify_in: u64,
    /// Passes the host's loop made.
    pub passes: u64,
}

/// Both sides of a function on `card`, with `data_bytes` of data.
pub fn open<C: ModelCard>(
    mut card: C,
    facts: Facts,
    data_bytes: usize,
) -> Result<(ClientSide<Arc<HostMem>>, Model<C>), RingError> {
    let mem = Arc::new(HostMem::new(object_bytes(data_bytes).ok_or(RingError::Range)?));
    let host = HostSide::create(mem.clone(), facts, data_bytes)?;
    host.set_bus(BUS_UP);
    card.attach(mem.clone());
    let client = ClientSide::attach(mem)?;
    Ok((client, Model { card, host, doorbell: false, notify_in: 0, passes: 0 }))
}

impl<C: ModelCard> Model<C> {
    /// The host's counters.
    pub fn stats(&self) -> Stats {
        self.host.stats()
    }

    /// The card is gone.
    pub fn pull(&mut self) -> Result<bool, RingError> {
        self.host.bus_gone()
    }

    /// Runs the host's loop until it notifies (`true`) or has nothing to do (`false`).
    pub fn turn(&mut self) -> Result<bool, RingError> {
        loop {
            self.passes += 1;
            self.doorbell = false;
            if self.card.irq_line() {
                self.host.on_card_irq();
            }
            let pass = self.host.pass(&mut self.card)?;
            if let Next::At(ns) = pass.next {
                self.card.advance_to(ns);
            }
            if pass.notify {
                return Ok(true);
            }
            if pass.next == Next::Sleep && !self.doorbell && !self.card.irq_line() {
                return Ok(false);
            }
        }
    }
}

impl<C: ModelCard> Host for Model<C> {
    fn notify(&mut self) {
        self.notify_in += 1;
        self.doorbell = true;
    }

    fn sleep(&mut self) -> Result<(), BusError> {
        // Nothing would ever wake the client: on the board that is a hang, here it is an error.
        if self.turn()? {
            Ok(())
        } else {
            Err(BusError::Gone)
        }
    }
}
