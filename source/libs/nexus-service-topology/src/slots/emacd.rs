// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The board Ethernet MAC's driver process (`emacd`, RFC-0105 §1, TASK-0138 P1): the
//! shared net-driver table (`slots/netdriver.rs`: server, window, line, ring notify, the stack's
//! route) plus what this MAC needs beyond it — the one-shot of its `Device` deadline (soft reset
//! holds, MDIO, the link machine), the route to socd (its node's clocks, resets, glue words and
//! the PHY's reset pulse, RFC-0106), the route to i2cd (the MAC address cell in the EEPROM,
//! RFC-0130) and the read-only tree (its node, the PHY's, the nvmem cell). The compatibles it
//! binds are here so init (which resumes it) and nothing else reads them.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P1)
//! API_STABILITY: Internal — the numbers are the contract between init and emacd

pub use super::netdriver::*;
use super::SlotPair;

/// The tree nodes this driver binds (init resumes it only when the tree names one, enabled).
pub const COMPATIBLES: &[&str] = &["spacemit,k1-emac"];
/// The one-shot of the `Device` deadline — a waitset member beside the line and the ring notify.
pub const TIMER: SlotPair = SlotPair::new(0xFA, 0xF9);
/// The route to socd: `BRING_UP` of the MAC node and the PHY node, answered on the inbox.
pub const SOCD: SlotPair = SlotPair::new(0xFB, REPLY.recv);
/// The route to i2cd: `READ` of the MAC address cell by its tree path, answered on the inbox.
pub const I2CD: SlotPair = SlotPair::new(0xFC, REPLY.recv);
/// The read-only device tree (RFC-0098 C3).
pub const DEVICE_TREE: u32 = 0xFD;
