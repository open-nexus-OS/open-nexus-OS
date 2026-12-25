// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The SD host service (`sdhostd`, ADR-0114, RFC-0135, TASK-0248 P2): the one owner of the
//! register page the SDIO host lies in, every host in that page included. Its loop waits on its
//! server endpoint, the host's line, the client's doorbell and one deadline; a transfer longer than
//! the short wait in place sleeps on the line with a one-shot beside it. Outbound: socd (the node's
//! clocks, resets and pads, RFC-0106) and the function's driver (`BUS_GONE`: what it holds is
//! void). High slots on purpose, as every driver's.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0248 P2)
//! API_STABILITY: Internal — the numbers are the contract between init and sdhostd

use super::SlotPair;

/// The SD hosts this service drives. init grants the page of the one the tree gives to an SDIO
/// function (`no-sd` and `no-mmc`), with every enabled neighbour in the page.
pub const COMPATIBLES: &[&str] = &["spacemit,k1-sdhci"];
/// sdhostd's own server endpoint: `OPEN`, `WAKE`, `STATS` of the transport.
pub const SERVER: SlotPair = crate::SERVER_SLOTS;
/// The page's window (`device.mmio.sdio`), its line the SDIO host's.
pub const MMIO: u32 = crate::DEVICE_MMIO_SLOT;
/// RECV half of the line's notify endpoint (`irq_bind` target).
pub const IRQ_NOTIFY: u32 = 0xF3;
/// The client's doorbell: RECV is a waitset member, a clone of SEND goes over with the answer to
/// `WAKE`.
pub const REQ_NOTIFY: SlotPair = SlotPair::new(0xF5, 0xF4);
/// The CAP_MOVE reply inbox of its outbound calls.
pub const REPLY: SlotPair = SlotPair::new(0xF7, 0xF6);
/// The route to socd: `BRING_UP` of the hosts' nodes.
pub const SOCD: SlotPair = SlotPair::new(0xF8, REPLY.recv);
/// The one-shot of the loop's `Device` deadline: a gap or a delay the client asked for.
pub const TIMER: SlotPair = SlotPair::new(0xFA, 0xF9);
/// The route to the function's driver: `BUS_GONE`, answered by nothing.
pub const WIFID: SlotPair = SlotPair::new(0xFB, REPLY.recv);
/// The read-only device tree (RFC-0098 C3): the hosts of the page.
pub const DEVICE_TREE: u32 = 0xFC;
/// The one-shot that ends a transfer's sleep on the line when the controller never answers.
pub const WATCHDOG: SlotPair = SlotPair::new(0xFE, 0xFD);
