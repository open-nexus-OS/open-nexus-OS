// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: Pacer of a QUIC-v2 session (RFC 9002 §7.7): a token bucket refilled at
//! 1.25 · cwnd / srtt with a burst of at most the initial window (12 000 B). An ack-eliciting
//! packet leaves only while a full datagram's worth of tokens is held, so the bytes sent at one
//! instant never exceed the burst. Sans-IO: the caller passes `now`; the next send time is a
//! returned deadline.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below; userspace/dsoftbus/core/tests/quic_v2_recovery.rs (burst ≤ 12 000 B)
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use super::{MAX_DATAGRAM, PACING_BURST, PACING_GAIN_DEN, PACING_GAIN_NUM};

const MDS: u64 = MAX_DATAGRAM as u64;

#[derive(Clone, Copy, Debug)]
pub struct Pacer {
    tokens: u64,
    /// The time `tokens` was last brought up to date.
    last: u64,
}

impl Default for Pacer {
    fn default() -> Self {
        Self::new()
    }
}

impl Pacer {
    pub const fn new() -> Self {
        Self { tokens: PACING_BURST, last: 0 }
    }

    /// Bytes earned over `dt` ns at 1.25 · cwnd / srtt.
    fn earned(dt: u64, cwnd: u64, srtt: u64) -> u64 {
        let num = u128::from(dt) * u128::from(cwnd) * u128::from(PACING_GAIN_NUM);
        let den = u128::from(srtt.max(1)) * u128::from(PACING_GAIN_DEN);
        u64::try_from(num / den).unwrap_or(u64::MAX)
    }

    fn refill(&mut self, now: u64, cwnd: u64, srtt: u64) {
        if now <= self.last {
            return;
        }
        let add = Self::earned(now - self.last, cwnd, srtt);
        if self.tokens.saturating_add(add) >= PACING_BURST {
            self.tokens = PACING_BURST;
            self.last = now;
        } else if add > 0 {
            // Fractions of a byte stay owed: the clock moves only by the time the whole bytes took.
            self.tokens += add;
            self.last += Self::time_for(add, cwnd, srtt).min(now - self.last);
        }
    }

    /// The time (floored) that earning `bytes` takes at 1.25 · cwnd / srtt.
    fn time_for(bytes: u64, cwnd: u64, srtt: u64) -> u64 {
        let num = u128::from(bytes) * u128::from(srtt.max(1)) * u128::from(PACING_GAIN_DEN);
        let den = u128::from(cwnd.max(1)) * u128::from(PACING_GAIN_NUM);
        u64::try_from(num / den).unwrap_or(u64::MAX)
    }

    /// May an ack-eliciting packet leave now?
    pub fn can_send(&mut self, now: u64, cwnd: u64, srtt: u64) -> bool {
        self.refill(now, cwnd, srtt);
        self.tokens >= MDS
    }

    pub fn on_sent(&mut self, bytes: u64) {
        self.tokens = self.tokens.saturating_sub(bytes);
    }

    /// When a full datagram's worth of tokens will be held.
    pub fn next_send_time(&self, cwnd: u64, srtt: u64) -> u64 {
        if self.tokens >= MDS {
            return self.last;
        }
        let need = u128::from(MDS - self.tokens);
        let num = need * u128::from(srtt.max(1)) * u128::from(PACING_GAIN_DEN);
        let den = u128::from(cwnd.max(1)) * u128::from(PACING_GAIN_NUM);
        let dt = u64::try_from(num.div_ceil(den)).unwrap_or(u64::MAX);
        self.last.saturating_add(dt)
    }

    pub fn tokens(&self) -> u64 {
        self.tokens
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{INITIAL_WINDOW, MS};

    #[test]
    fn burst_is_bounded_and_refill_meets_its_deadline() {
        let mut p = Pacer::new();
        let (cwnd, srtt) = (INITIAL_WINDOW, 40 * MS);
        let mut sent = 0;
        while p.can_send(0, cwnd, srtt) {
            p.on_sent(MDS);
            sent += MDS;
        }
        assert_eq!(sent, PACING_BURST);
        let t = p.next_send_time(cwnd, srtt);
        assert!(t > 0);
        assert!(!p.can_send(t - 1, cwnd, srtt));
        assert!(p.can_send(t, cwnd, srtt));
    }
}
