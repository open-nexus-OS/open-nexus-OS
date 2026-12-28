// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The key service's (`keystored`) declared slots (TASK-0324 P4f-2) — split out of
//! `slots/mod.rs` by the structure gate when the session's leg joined them (RFC-0138). Its
//! policyd leg used to land on 9 only because the optional logd leg was transferred first;
//! without logd it would have been 8 while keystored's policy check asked slot 9 — the slot
//! rngd's leg would then occupy. Declared, every leg is fixed.
//! OWNERS: @runtime
//! STATUS: Production
//! API_STABILITY: Stable within the workspace — the numbers are the contract between init and
//! keystored
//! TEST_COVERAGE: `scripts/check-slot-ssot.sh`; the crate's spec tests (no slot used twice)

use super::SlotPair;

/// keystored's own server endpoint.
pub const SERVER: SlotPair = crate::SERVER_SLOTS;
/// The shared CAP_MOVE reply inbox.
pub const REPLY: SlotPair = SlotPair::new(6, 5);
/// The sealed key store.
pub const STATEFSD: SlotPair = SlotPair::new(7, REPLY.recv);
/// Structured logs (optional target).
pub const LOGD: SlotPair = SlotPair::new(8, REPLY.recv);
/// Delegated capability checks.
pub const POLICYD: SlotPair = SlotPair::new(9, REPLY.recv);
/// Entropy for keys and for the vault's nonces.
pub const RNGD: SlotPair = SlotPair::new(0x0A, REPLY.recv);
/// Who is logged in: the vault writes the active user into an item (RFC-0138). keystored only
/// subscribes; it asks sessiond nothing.
pub const SESSIOND: SlotPair = SlotPair::new(0x0B, REPLY.recv);
/// The session's push channel: the SEND half moves to sessiond, the RECV half is a waitset member.
pub const SESSION_WATCH: SlotPair = SlotPair::new(0x0D, 0x0C);
/// The end of a grant (RFC-0138 part 2): the one-shot of the loop's one declared deadline.
pub const TIMER: SlotPair = SlotPair::new(0x0F, 0x0E);
