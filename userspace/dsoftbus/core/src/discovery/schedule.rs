// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: The announce schedule (RFC-0128 §5, D2.13): on start and on every address change announce
//! at 0, then after 250 ms doubling up to 96 s (RFC 6762 §8.3), then every 96 s (80 % of the 120 s TTL,
//! RFC 6762 §5.2). Sans-IO: the next announce is a returned deadline (the loop's `announce` source).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: userspace/dsoftbus/core/tests/discovery_hardening.rs
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use super::{MS, PEER_TTL_NS};

/// The first gap after the immediate announce.
pub const ANNOUNCE_FIRST_GAP_NS: u64 = 250 * MS;
/// The steady gap: 80 % of the TTL.
pub const ANNOUNCE_STEADY_GAP_NS: u64 = 96_000 * MS;

const _: () = assert!(ANNOUNCE_STEADY_GAP_NS * 5 == PEER_TTL_NS * 4);
const _: () = assert!(ANNOUNCE_FIRST_GAP_NS < ANNOUNCE_STEADY_GAP_NS);

/// When the next announce is due.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnnounceSchedule {
    next_at: u64,
    gap: u64,
}

impl AnnounceSchedule {
    /// A schedule whose first announce is due at `now`.
    #[must_use]
    pub const fn start(now: u64) -> Self {
        Self { next_at: now, gap: ANNOUNCE_FIRST_GAP_NS }
    }

    /// The address changed: start over (announce now, then the doubling burst).
    pub fn restart(&mut self, now: u64) {
        *self = Self::start(now);
    }

    /// The deadline of the next announce.
    #[must_use]
    pub const fn next_at(&self) -> u64 {
        self.next_at
    }

    /// `true` if an announce is due at `now`; the schedule then advances one step. The next time is
    /// counted from the scheduled time (no drift); a loop that woke later than one gap skips ahead.
    pub fn fire(&mut self, now: u64) -> bool {
        if now < self.next_at {
            return false;
        }
        let mut next = self.next_at.saturating_add(self.gap);
        if next <= now {
            next = now.saturating_add(self.gap);
        }
        self.next_at = next;
        self.gap = self.gap.saturating_mul(2).min(ANNOUNCE_STEADY_GAP_NS);
        true
    }
}
