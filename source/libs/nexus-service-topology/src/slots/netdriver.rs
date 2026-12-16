// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The declared slots every network driver process shares (RFC-0105 §1 amendment
//! 2026-12-14, ADR-0106 addendum): one table for virtionetd and the board's MAC driver. The
//! device window is the fleet-wide `DEVICE_MMIO_SLOT` (`device.mmio.net`; the window capability
//! carries the device's line); the loop waits on the server endpoint, the device's interrupt
//! endpoint and the stack's ring notify. High slots on purpose (as xhcid's): the DMA objects the
//! driver makes take the lowest free slots, and init pins these before the driver runs. A driver
//! that needs more (a timer, a socd route, the tree alias) adds them in its own module.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal — the numbers are the contract between init and every net driver

use super::SlotPair;

/// The driver's own server endpoint (the loop's request member).
pub const SERVER: SlotPair = crate::SERVER_SLOTS;
/// The device's window (`device.mmio.net`), granted by init from the device tree before the
/// driver runs — the fleet-wide slot, named here so the driver reads it from its own table.
pub const MMIO: u32 = crate::DEVICE_MMIO_SLOT;
/// RECV half of the device's interrupt notify endpoint (`irq_bind` target).
pub const IRQ_NOTIFY: u32 = 0xF3;
/// The ring notify endpoint (RFC-0105 §1): RECV is a waitset member — the stack signals
/// `rx_free` and `tx` here; the SEND half is moved once to netstackd in the message after
/// `ATTACH`.
pub const RING_NOTIFY: SlotPair = SlotPair::new(0xF5, 0xF4);
/// The CAP_MOVE reply inbox of its outbound calls: netstackd's answer to `ATTACH` (with the
/// stack's device-notify SEND half moved along).
pub const REPLY: SlotPair = SlotPair::new(0xF7, 0xF6);
/// The route to the stack: `ATTACH` (the device ring object moved along), then the ring notify's
/// SEND half.
pub const NETSTACKD: SlotPair = SlotPair::new(0xF8, REPLY.recv);
