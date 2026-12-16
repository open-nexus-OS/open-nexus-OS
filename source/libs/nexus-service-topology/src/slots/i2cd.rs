// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The I2C controller owner's (`i2cd`, RFC-0130, TASK-0138 P2) declared slots: the
//! controller window is the fleet-wide `DEVICE_MMIO_SLOT` (`device.mmio.i2c`, the line in the
//! window capability); its loop waits on its server endpoint, the controller's line and the
//! one-shot of a transfer's deadline. Outbound: policyd (does the requester hold the device's
//! class, `i2c.<class>`?) and socd (the controller node's clock, reset and pads, RFC-0106).
//! High slots on purpose, as every driver's. The compatibles it binds are here so init (which
//! resumes it) and i2cd (which resolves a device path to its controller) read one list.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P2)
//! API_STABILITY: Internal — the numbers are the contract between init and i2cd

use super::SlotPair;

/// The controller nodes this driver binds (init resumes it only when the tree names one,
/// enabled; v1 drives the first).
pub const COMPATIBLES: &[&str] = &["spacemit,k1-i2c"];
/// i2cd's own server endpoint: `READ` / `WRITE` of a device named by its tree path.
pub const SERVER: SlotPair = crate::SERVER_SLOTS;
/// The controller's window (`device.mmio.i2c`), granted by init before i2cd runs.
pub const MMIO: u32 = crate::DEVICE_MMIO_SLOT;
/// RECV half of the controller's interrupt notify endpoint (`irq_bind` target).
pub const IRQ_NOTIFY: u32 = 0xF3;
/// The one-shot of a transfer's deadline and the bus recovery's pulses.
pub const TIMER: SlotPair = SlotPair::new(0xF5, 0xF4);
/// The CAP_MOVE reply inbox of its outbound calls.
pub const REPLY: SlotPair = SlotPair::new(0xF8, 0xF7);
/// Delegated policy checks of a requester (kernel-attributed) for the device's class.
pub const POLICYD: SlotPair = SlotPair::new(0xF9, REPLY.recv);
/// The route to socd: `BRING_UP` of the controller node.
pub const SOCD: SlotPair = SlotPair::new(0xFA, REPLY.recv);
/// The read-only device tree (RFC-0098 C3): the controller, its devices and their classes.
pub const DEVICE_TREE: u32 = 0xFB;
