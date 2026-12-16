// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: rngd's declared slots (TASK-0324 P4f-1a; TASK-0194 P1, ADR-0108). Its device window
//! is the fleet-wide `DEVICE_MMIO_SLOT` (`device.mmio.rng`: the virtio-rng transport, else the
//! SoC TRNG's node). Low slots for its first legs (logd, policyd — declared, every leg fixed);
//! high slots for what the entropy pipeline added: the one-shot that steps the TRNG on the loop's
//! `Device` deadline, the route to socd (the TRNG node's clock and reset, RFC-0106) and the
//! read-only tree (which node its window is, the data register's offset inside the page).
//! OWNERS: @runtime @security
//! STATUS: Functional
//! API_STABILITY: Internal — the numbers are the contract between init and rngd

use super::SlotPair;

/// The SoC TRNG nodes rngd drives when the tree names no virtio-rng transport (init grants the
/// first enabled one as the rng plane; rngd finds the same node in its tree alias).
pub const TRNG_COMPATIBLES: &[&str] = &["spacemit,hw_crng"];

/// rngd's own server endpoint.
pub const SERVER: SlotPair = crate::SERVER_SLOTS;
/// The shared CAP_MOVE reply inbox.
pub const REPLY: SlotPair = SlotPair::new(6, 5);
/// Log sink (optional target).
pub const LOGD: SlotPair = SlotPair::new(7, REPLY.recv);
/// Delegated policy checks.
pub const POLICYD: SlotPair = SlotPair::new(8, REPLY.recv);
/// The one-shot of the `Device` deadline: one TRNG step per firing until the generator is
/// seeded, then only to gather a reseed block.
pub const TIMER: SlotPair = SlotPair::new(0xF5, 0xF4);
/// The route to socd: `BRING_UP` of the TRNG node (its clock and reset).
pub const SOCD: SlotPair = SlotPair::new(0xF6, REPLY.recv);
/// The read-only device tree (RFC-0098 C3).
pub const DEVICE_TREE: u32 = 0xF7;
