// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Pure orchestration step helpers for runner-near tests — announce cadence, discovery polling, identity binding matching, and handshake failure actions.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Stable
//! TEST_COVERAGE: No tests
//! ADR: docs/adr/0005-dsoftbus-architecture.md
//! Pure orchestration step helpers for runner-near tests.

use super::fsm::SessionFsm;

/// What makes a node announce (TASK-0370 P1: discovery is driven by events, not a clock tick).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AnnounceCause {
    /// A session setup round begins (the listener already stands).
    SetupStart,
    /// The expected peer's announce arrived.
    PeerAnnounced,
    /// The initiator's dial failed.
    DialFailed,
}

/// The responder answers its peer's announce (a node that came up later learns of us); the
/// initiator asks again after a failed dial (its peer answers, which re-arms the dial). Neither
/// answers an answer, so the exchange ends.
#[inline]
pub(crate) fn should_send_announce(is_initiator: bool, cause: AnnounceCause) -> bool {
    match cause {
        AnnounceCause::SetupStart => true,
        AnnounceCause::PeerAnnounced => !is_initiator,
        AnnounceCause::DialFailed => is_initiator,
    }
}

/// The initiator dials when no dial is out and the round just began or its peer announced.
#[inline]
pub(crate) fn should_dial(
    is_initiator: bool,
    dial_out: bool,
    round_start: bool,
    peer_announced: bool,
) -> bool {
    is_initiator && !dial_out && (round_start || peer_announced)
}

#[inline]
pub(crate) fn identity_binding_matches(
    discovered_noise_static: Option<[u8; 32]>,
    expected_noise_static: [u8; 32],
) -> bool {
    // Preserve existing behavior: if discovery mapping is absent, do not fail hard here.
    discovered_noise_static.map(|v| v == expected_noise_static).unwrap_or(true)
}

pub(crate) struct HandshakeFailureAction<S> {
    pub(crate) close_sid: Option<S>,
    pub(crate) retry: bool,
}

#[inline]
pub(crate) fn on_handshake_failure<S: Copy>(fsm: &mut SessionFsm<S>) -> HandshakeFailureAction<S> {
    HandshakeFailureAction { close_sid: fsm.begin_reconnect(), retry: true }
}
