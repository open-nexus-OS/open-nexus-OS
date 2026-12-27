// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The settings authority's (`settingsd`) declared slots (TASK-0324 P4f-1a) — split
//! out of `slots/mod.rs` by the structure gate when the write gate's policy leg joined the
//! table (RFC-0078 amendment 2026-12-17, TASK-0139). Declared once, read by settingsd and by
//! init.
//! OWNERS: @runtime
//! STATUS: Production
//! API_STABILITY: Stable within the workspace — the numbers are the contract between init and
//! settingsd
//! TEST_COVERAGE: `scripts/check-slot-ssot.sh`; the crate's spec tests (no slot used twice)

use super::SlotPair;

/// settingsd's own server endpoint.
pub const SERVER: SlotPair = crate::SERVER_SLOTS;
/// The shared CAP_MOVE reply inbox.
pub const REPLY: SlotPair = SlotPair::new(6, 5);
/// Preference persistence.
pub const STATEFSD: SlotPair = SlotPair::new(7, REPLY.recv);
/// The write gate (RFC-0078 amendment 2026-12-17): whether the sender of a SET holds the
/// key's write capability (`net.ethernet` → `net.configure`).
pub const POLICYD: SlotPair = SlotPair::new(8, REPLY.recv);
/// The vault (RFC-0138): a known network's key and passphrase, one item (RFC-0136).
pub const KEYSTORED: SlotPair = SlotPair::new(9, REPLY.recv);
/// Entropy for the station's address in a network that is saved.
pub const RNGD: SlotPair = SlotPair::new(0x0A, REPLY.recv);
/// Timer-notify endpoint (TASK-0324 P7-d): RECV half, a waitset member (the persist
/// floor + backoff are paced by a kernel one-shot timer, not by a recv timeout).
pub const TIMER_RECV: u32 = 0x20;
/// Timer-notify endpoint: SEND half the kernel timer cap is bound to.
pub const TIMER_SEND: u32 = 0x21;
/// The pair as one value (`nexus_ipc::timer::NotifyTimer::bind`).
pub const TIMER: SlotPair = SlotPair::new(TIMER_SEND, TIMER_RECV);
