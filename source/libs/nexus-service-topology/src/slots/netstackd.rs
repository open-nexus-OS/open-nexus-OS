// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The network stack's (`netstackd`) declared slots (TASK-0324 P4f-4) — split out of
//! `slots/mod.rs` by the structure gate when the device ring's notify endpoint joined the table
//! (RFC-0105 §1, TASK-0375). Its facade listened on 5/6 while the pair distributed at spawn
//! landed on 3/4, so init handed netstackd the SAME server pair twice (order at 3/4, pinned at
//! 5/6). Declared once, at the fleet convention, read by the stack and by init.
//! OWNERS: @runtime
//! STATUS: Production
//! API_STABILITY: Stable within the workspace — the numbers are the contract between init and
//! netstackd

use super::SlotPair;

/// netstackd's own server endpoint: the socket contract's control calls (RFC-0105 §2) and the
/// driver's `ATTACH` (§1) arrive here.
pub const SERVER: SlotPair = crate::SERVER_SLOTS;
/// The seam's `@reply` pair.
pub const REPLY: SlotPair = SlotPair::new(6, 5);
/// RFC-0091 seam: connect/listen/bind evaluated at policyd.
pub const POLICYD: SlotPair = SlotPair::new(7, REPLY.recv);
/// Timer-notify endpoint (TASK-0054C P2-b): the network stack's poll cadence (timers,
/// retransmits, DHCP) — a periodic timer on a waitset beside the facade endpoint.
pub const TIMER: SlotPair = SlotPair::new(9, 8);
/// The device ring's notify endpoint (RFC-0105 §1): RECV is a waitset member — the driver
/// signals `rx_done`, `tx_done` and a link change here; the SEND half is moved once to the
/// plane's driver in the answer to its `ATTACH`.
pub const DEVICE_NOTIFY: SlotPair = SlotPair::new(0x0B, 0x0A);
/// settingsd: the `WATCH` of the interface's switch (`net.ethernet`, RFC-0105 amendment
/// 2026-12-17). Nothing is answered on this leg: the values arrive on [`WATCH`].
pub const SETTINGSD: SlotPair = SlotPair::new(0x0C, REPLY.recv);
/// settingsd's watch channel: RECV is a waitset member, the SEND half moves to settingsd with
/// the `WATCH`.
pub const WATCH: SlotPair = SlotPair::new(0x0E, 0x0D);
