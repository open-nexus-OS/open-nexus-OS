// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: fetchd's declared slots (ADR-0112, RFC-0129, TASK-0194 P2): an HTTPS GET for a
//! caller holding `net.fetch`. One reply inbox for its five legs — the stack's session, timed
//! (certificate dates), rngd (the handshake's entropy), policyd (the caller's capability) and
//! vfsd (the image's trust set under `pkg:/trust/tls/`); the stack's socket events and one
//! one-shot are waitset members of its loop.
//! OWNERS: @networking
//! STATUS: Experimental (TASK-0194 P2)
//! API_STABILITY: Internal — the numbers are the contract between init and fetchd

use super::SlotPair;

/// fetchd's own server endpoint: `OP_GET`.
pub const SERVER: SlotPair = crate::SERVER_SLOTS;
/// The CAP_MOVE reply inbox of its outbound calls.
pub const REPLY: SlotPair = SlotPair::new(6, 5);
/// The netstackd facade: one session, `RESOLVE`, one TCP client socket at a time.
pub const NETSTACKD: SlotPair = SlotPair::new(7, REPLY.recv);
/// timed: `OP_GET_WALLTIME` (no trusted time, no connection).
pub const TIMED: SlotPair = SlotPair::new(8, REPLY.recv);
/// rngd: `OP_GET_ENTROPY` under `rng.entropy`.
pub const RNGD: SlotPair = SlotPair::new(9, REPLY.recv);
/// policyd: whether a request's sender holds `net.fetch`.
pub const POLICYD: SlotPair = SlotPair::new(0x0A, REPLY.recv);
/// vfsd: the two trust bundles, read once.
pub const VFSD: SlotPair = SlotPair::new(0x0B, REPLY.recv);
/// The session's socket event endpoint (RFC-0105 §2): RECV a waitset member, SEND moved with
/// `OPEN`.
pub const NET_EVENTS: SlotPair = SlotPair::new(0x0D, 0x0C);
/// The one-shot of its loop's one declared deadline (an accepted request's answer).
pub const TIMER: SlotPair = SlotPair::new(0x0F, 0x0E);
