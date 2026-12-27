// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The declared slots every WiFi driver holds beyond a net driver's (`slots/netdriver.rs`):
//! what a radio needs of the system to join a network (RFC-0136). It follows the user's settings,
//! takes a known network's key from the vault (RFC-0138) and its randomness from the entropy
//! authority, and has the one-shot of its `Device` deadline. One table for the board's chip and the
//! simulated radio.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0249 P3)
//! API_STABILITY: Internal — the numbers are the contract between init and every WiFi driver

pub use super::netdriver::{NETSTACKD, REPLY, RING_NOTIFY, SERVER};
use super::SlotPair;

/// The one-shot of the `Device` deadline.
pub const TIMER: SlotPair = SlotPair::new(0xFA, 0xF9);
/// The settings' push channel: RECV is a waitset member, SEND is cloned to settingsd with `WATCH`.
pub const WATCH: SlotPair = SlotPair::new(0xEB, 0xEA);
/// The settings authority: the watch, and the list of known networks.
pub const SETTINGSD: SlotPair = SlotPair::new(0xEF, REPLY.recv);
/// The vault: a known network's key, for the driver it was put there for.
pub const KEYSTORED: SlotPair = SlotPair::new(0xEE, REPLY.recv);
/// The entropy authority: the seed of the station's nonces.
pub const RNGD: SlotPair = SlotPair::new(0xED, REPLY.recv);
/// The SEND half of the driver's own request endpoint: moved once to the stack, which introduces
/// the driver to the surfaces (`DESK`, RFC-0105 §1).
pub const OWN_REQUEST: u32 = 0xEC;
