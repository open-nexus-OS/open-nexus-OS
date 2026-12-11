// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: Receiver-side ACK state of a QUIC-v2 session (RFC 9000 §13.2): the received packet
//! numbers as at most 1 + MAX_ACK_RANGES descending intervals (the oldest are forgotten), and when
//! to acknowledge — at once on every 2nd ack-eliciting packet or on reordering, else within
//! max_ack_delay (25 ms). Only packets whose frames were committed are recorded.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below; userspace/dsoftbus/core/tests/quic_v2_rejects.rs (range overflow)
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use super::packet::{AckFrame, PnRange};
use super::{MAX_ACK_DELAY_NS, MAX_ACK_RANGES};

const SLOTS: usize = MAX_ACK_RANGES + 1;

#[derive(Clone, Copy, Debug)]
pub struct AckTracker {
    /// Descending, disjoint, non-adjacent.
    ranges: [PnRange; SLOTS],
    count: usize,
    largest_recv_time: u64,
    largest_eliciting: Option<u32>,
    eliciting_unacked: u32,
    /// When the pending ACK must leave (`now` for "at once").
    due: Option<u64>,
}

impl Default for AckTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl AckTracker {
    pub const fn new() -> Self {
        Self {
            ranges: [PnRange { lo: 0, hi: 0 }; SLOTS],
            count: 0,
            largest_recv_time: 0,
            largest_eliciting: None,
            eliciting_unacked: 0,
            due: None,
        }
    }

    /// Records a committed packet. `pn` is fresh (the replay window refused repeats).
    pub fn on_packet(&mut self, pn: u32, ack_eliciting: bool, now: u64) {
        if self.count == 0 || pn > self.ranges[0].hi {
            self.largest_recv_time = now;
        }
        self.insert(pn);
        if !ack_eliciting {
            return;
        }
        // RFC 9000 §13.2.1: reordering (older than an eliciting packet, or a gap above it) → at once.
        let out_of_order = match self.largest_eliciting {
            Some(l) => pn < l || pn > l.saturating_add(1),
            None => false,
        };
        if self.largest_eliciting.is_none_or(|l| pn > l) {
            self.largest_eliciting = Some(pn);
        }
        self.eliciting_unacked = self.eliciting_unacked.saturating_add(1);
        if self.eliciting_unacked >= 2 || out_of_order {
            self.due = Some(now);
        } else if self.due.is_none() {
            self.due = Some(now.saturating_add(MAX_ACK_DELAY_NS));
        }
    }

    fn insert(&mut self, pn: u32) {
        let p = u64::from(pn);
        let mut at = self.count;
        for i in 0..self.count {
            let r = self.ranges[i];
            if p > u64::from(r.hi) + 1 {
                at = i;
                break;
            }
            if p == u64::from(r.hi) + 1 {
                self.ranges[i].hi = pn;
                if i > 0 && u64::from(self.ranges[i - 1].lo) == p + 1 {
                    self.ranges[i - 1].lo = self.ranges[i].lo;
                    self.remove(i);
                }
                return;
            }
            if pn >= r.lo {
                return;
            }
            if p + 1 == u64::from(r.lo) {
                self.ranges[i].lo = pn;
                if i + 1 < self.count && u64::from(self.ranges[i + 1].hi) + 1 == p {
                    self.ranges[i].lo = self.ranges[i + 1].lo;
                    self.remove(i + 1);
                }
                return;
            }
        }
        if at >= SLOTS {
            return; // older than every kept range and no room: forgotten.
        }
        let end = self.count.min(SLOTS - 1);
        let mut j = end;
        while j > at {
            self.ranges[j] = self.ranges[j - 1];
            j -= 1;
        }
        self.ranges[at] = PnRange { lo: pn, hi: pn };
        self.count = end + 1;
    }

    fn remove(&mut self, i: usize) {
        for j in i..self.count.saturating_sub(1) {
            self.ranges[j] = self.ranges[j + 1];
        }
        self.count = self.count.saturating_sub(1);
    }

    /// An ack-eliciting packet has not been acknowledged yet (piggyback on the next packet).
    pub fn has_unacked(&self) -> bool {
        self.eliciting_unacked > 0
    }

    pub fn is_due(&self, now: u64) -> bool {
        self.due.is_some_and(|d| now >= d)
    }

    pub fn deadline(&self) -> Option<u64> {
        self.due
    }

    /// The ACK frame to send now (the ack delay is measured from the largest's arrival).
    pub fn frame(&self, now: u64) -> Option<AckFrame> {
        let delay_us = now.saturating_sub(self.largest_recv_time) / 1_000;
        let delay_us = u16::try_from(delay_us).unwrap_or(u16::MAX);
        AckFrame::from_intervals(delay_us, &self.ranges[..self.count])
    }

    pub fn on_ack_sent(&mut self) {
        self.eliciting_unacked = 0;
        self.due = None;
    }

    pub fn ranges(&self) -> &[PnRange] {
        &self.ranges[..self.count]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_and_forgets_the_oldest() {
        let mut t = AckTracker::new();
        for pn in [1u32, 2, 3, 5, 4] {
            t.on_packet(pn, false, 0);
        }
        assert_eq!(t.ranges(), &[PnRange { lo: 1, hi: 5 }]);
        for k in 0..20u32 {
            t.on_packet(10 + 2 * k, false, 0);
        }
        assert_eq!(t.ranges().len(), SLOTS);
        assert_eq!(t.ranges()[0], PnRange { lo: 48, hi: 48 });
        // The oldest kept is the 9th newest single packet.
        assert_eq!(t.ranges()[SLOTS - 1], PnRange { lo: 32, hi: 32 });
    }

    #[test]
    fn second_eliciting_packet_is_due_at_once() {
        let mut t = AckTracker::new();
        t.on_packet(0, true, 100);
        assert_eq!(t.deadline(), Some(100 + MAX_ACK_DELAY_NS));
        t.on_packet(1, true, 200);
        assert_eq!(t.deadline(), Some(200));
    }

    #[test]
    fn gap_is_due_at_once() {
        let mut t = AckTracker::new();
        t.on_packet(0, true, 100);
        t.on_ack_sent();
        t.on_packet(2, true, 150);
        assert_eq!(t.deadline(), Some(150));
    }
}
