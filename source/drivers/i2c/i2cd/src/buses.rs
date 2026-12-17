// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the controllers i2cd drives (RFC-0130, TASK-0299 P2) — at most `BUS_MAX` buses,
//! each its controller's register address (the tree's `reg`: what a device's parent names), its
//! interrupt line, its register window and its own `Engine`. Both keys are unique (`insert`
//! refuses a second bus with the same controller or the same line), so every event has ONE
//! bus: a request goes to the bus of its device's parent controller (none: `NOT_FOUND`), an
//! interrupt frame to the bus whose line the kernel named in it — and only that line is handed
//! back for completion — and the loop's one deadline is the earliest of all engines, each of
//! which runs only when its own is due. A controller whose bring-up failed is never inserted:
//! only its devices are not found. All of it is pure; the OS half feeds it frames and time.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0299 P2)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/host/buses.rs (`two_buses_interleaved_complete_on_their_own_lines`,
//!   `the_deadline_is_the_earliest_of_all_buses`, `a_failed_bus_leaves_only_its_devices_not_found`,
//!   `test_reject_i2c_irq_frame_unknown_line`, `test_reject_i2c_irq_frame_malformed`,
//!   `test_reject_i2c_bus_twice_or_beyond_the_bound`)

extern crate alloc;

use alloc::boxed::Box;

use nexus_hal::Bus as Mmio;
use nexus_wire::i2c::{STATUS_IO, STATUS_NOT_FOUND};

use crate::engine::{Done, Engine, Job, Refused};

/// Controllers driven at most (the topology's bound: one declared window slot each).
pub const BUS_MAX: usize = nexus_service_topology::slots::i2cd::BUS_MAX;

/// The kernel's interrupt notification: the message header's type (`OP_IRQ_FIRED`, kernel
/// `core/irq.rs`); its payload is the line that fired, a `u32` little-endian, and nothing else.
pub const OP_IRQ_FIRED: u16 = 0x70;

/// The line an interrupt notification names; `None` for any other message type, any other
/// payload length, or line 0 (no line).
pub fn irq_line(op: u16, payload: &[u8]) -> Option<u32> {
    if op != OP_IRQ_FIRED {
        return None;
    }
    let bytes: [u8; 4] = payload.try_into().ok()?;
    match u32::from_le_bytes(bytes) {
        0 => None,
        line => Some(line),
    }
}

/// One driven controller.
pub struct Bus<M, R> {
    /// The controller's register address (`reg`): the parent of the devices on it.
    pub controller: u64,
    /// Its interrupt line (never 0).
    pub line: u32,
    /// Its registers.
    pub regs: M,
    pub engine: Engine<R>,
}

/// Why a bus was not taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The bus names no line.
    NoLine,
    /// A bus with this controller address is already driven.
    Controller,
    /// A bus with this line is already driven (its interrupts would be ambiguous).
    Line,
    /// `BUS_MAX` buses are driven.
    Full,
}

/// The driven buses.
pub struct Buses<M, R> {
    // Boxed: an engine carries its queue's write data (kilobytes); the set never moves them.
    buses: [Option<Box<Bus<M, R>>>; BUS_MAX],
}

impl<M, R> Default for Buses<M, R> {
    fn default() -> Self {
        Buses { buses: [const { None }; BUS_MAX] }
    }
}

impl<M, R> Buses<M, R> {
    /// Buses driven.
    pub fn count(&self) -> usize {
        self.buses.iter().flatten().count()
    }

    /// Whether the controller at `controller` is driven (a device on another answers
    /// `NOT_FOUND`).
    pub fn drives(&self, controller: u64) -> bool {
        self.buses.iter().flatten().any(|bus| bus.controller == controller)
    }

    /// Whether a driven bus has `line`.
    pub fn has_line(&self, line: u32) -> bool {
        self.buses.iter().flatten().any(|bus| bus.line == line)
    }

    /// Whether `bus` would be taken — asked before its line is bound, so no line is ever bound
    /// for a bus that is then refused.
    pub fn admits(&self, controller: u64, line: u32) -> Result<(), Refusal> {
        if line == 0 {
            return Err(Refusal::NoLine);
        }
        if self.drives(controller) {
            return Err(Refusal::Controller);
        }
        if self.has_line(line) {
            return Err(Refusal::Line);
        }
        if self.count() == BUS_MAX {
            return Err(Refusal::Full);
        }
        Ok(())
    }

    /// Takes `bus`; a refused one is dropped.
    pub fn insert(&mut self, bus: Box<Bus<M, R>>) -> Result<(), Refusal> {
        self.admits(bus.controller, bus.line)?;
        match self.buses.iter_mut().find(|slot| slot.is_none()) {
            Some(free) => {
                *free = Some(bus);
                Ok(())
            }
            None => Err(Refusal::Full),
        }
    }

    /// The earliest deadline of all engines, if any has one.
    pub fn next_deadline(&self) -> Option<u64> {
        self.buses.iter().flatten().filter_map(|bus| bus.engine.next_deadline()).min()
    }
}

impl<M: Mmio, R> Buses<M, R> {
    /// Queues `job` on the bus of `controller`. Without that bus the job comes back with
    /// `STATUS_NOT_FOUND`, from a full queue with `STATUS_IO`; no other bus is touched.
    pub fn submit(
        &mut self,
        controller: u64,
        now: u64,
        job: Job<R>,
        on_done: &mut impl FnMut(Done<'_, R>),
    ) -> Result<(), (u8, Refused<R>)> {
        let Some(bus) = self.buses.iter_mut().flatten().find(|bus| bus.controller == controller)
        else {
            let Job { reply, nonce, transfer, .. } = job;
            return Err((STATUS_NOT_FOUND, Refused { reply, nonce, read: transfer.read }));
        };
        let Bus { regs, engine, .. } = &mut **bus;
        engine.submit(&*regs, now, job, on_done).map_err(|refused| (STATUS_IO, refused))
    }

    /// One interrupt notification: the engine of the bus whose line it names advances, on its
    /// own registers, and that line is returned — the caller completes it, once. Anything else
    /// (another message type, a malformed payload, a line no bus has) advances nothing and
    /// returns `None`.
    pub fn on_irq(
        &mut self,
        op: u16,
        payload: &[u8],
        now: u64,
        on_done: &mut impl FnMut(Done<'_, R>),
    ) -> Option<u32> {
        let line = irq_line(op, payload)?;
        let bus = self.buses.iter_mut().flatten().find(|bus| bus.line == line)?;
        let Bus { regs, engine, .. } = &mut **bus;
        engine.on_irq(&*regs, now, on_done);
        Some(line)
    }

    /// The deadline source ran at `now`: every engine whose own deadline is due runs (an
    /// engine not yet due ignores the call).
    pub fn on_deadline(&mut self, now: u64, on_done: &mut impl FnMut(Done<'_, R>)) {
        for bus in self.buses.iter_mut().flatten() {
            let Bus { regs, engine, .. } = &mut **bus;
            if engine.next_deadline().is_some_and(|at| now >= at) {
                engine.on_deadline(&*regs, now, on_done);
            }
        }
    }
}
