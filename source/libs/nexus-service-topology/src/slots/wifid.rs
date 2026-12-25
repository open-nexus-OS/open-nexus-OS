// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The WiFi chip's driver process (`wifid`, ADR-0115, RFC-0135, TASK-0248 P2): a Net plane
//! driver that holds no window, no line and no DMA memory. The chip is behind the SD host service,
//! so in the shared net-driver table the line's place is taken by the host's doorbell. The rest is
//! every net driver's: server, ring notify, reply inbox, the stack's route; plus the one-shot of its
//! `Device` deadline and the route to the SD host service.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0248 P2)
//! API_STABILITY: Internal — the numbers are the contract between init and wifid

use super::netdriver::IRQ_NOTIFY;
pub use super::netdriver::{NETSTACKD, REPLY, RING_NOTIFY, SERVER};
use super::SlotPair;

/// The SD host's doorbell: RECV is a waitset member where another net driver has its line; the SEND
/// half is moved once with `OPEN`. The host's answers and its end arrive here too.
pub const BUS_NOTIFY: SlotPair = SlotPair::new(0xFC, IRQ_NOTIFY);
/// The one-shot of the `Device` deadline.
pub const TIMER: SlotPair = SlotPair::new(0xFA, 0xF9);
/// The route to the SD host service: the transport's control frames, answered on [`BUS_NOTIFY`].
pub const SDHOSTD: SlotPair = SlotPair::new(0xFB, REPLY.recv);
