// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: NewReno congestion control of a QUIC-v2 session (RFC 9002 §7, Appendix B): initial
//! window 12 000 B, minimum 2 400 B, clamp 64 KiB; slow start, then one max datagram per cwnd of
//! acknowledged bytes; halve once per recovery period; persistent congestion → minimum window.
//! No growth from packets sent while application-limited (§7.8).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: userspace/dsoftbus/core/tests/quic_v2_recovery.rs (halving, CA growth)
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use super::{INITIAL_WINDOW, MAX_CWND, MAX_DATAGRAM, MIN_WINDOW};

const MDS: u64 = MAX_DATAGRAM as u64;

#[derive(Clone, Copy, Debug)]
pub struct NewReno {
    cwnd: u64,
    ssthresh: u64,
    bytes_in_flight: u64,
    /// `congestion_recovery_start_time`: packets sent at or before it do not grow or shrink cwnd.
    recovery_start: Option<u64>,
    /// Bytes acknowledged in congestion avoidance since the last one-datagram increase.
    ca_acked: u64,
    congestion_events: u64,
    persistent_congestion: u64,
}

impl Default for NewReno {
    fn default() -> Self {
        Self::new()
    }
}

impl NewReno {
    pub const fn new() -> Self {
        Self {
            cwnd: INITIAL_WINDOW,
            ssthresh: u64::MAX,
            bytes_in_flight: 0,
            recovery_start: None,
            ca_acked: 0,
            congestion_events: 0,
            persistent_congestion: 0,
        }
    }

    pub fn cwnd(&self) -> u64 {
        self.cwnd
    }

    pub fn ssthresh(&self) -> u64 {
        self.ssthresh
    }

    pub fn bytes_in_flight(&self) -> u64 {
        self.bytes_in_flight
    }

    /// Room for new in-flight bytes.
    pub fn available(&self) -> u64 {
        self.cwnd.saturating_sub(self.bytes_in_flight)
    }

    pub fn congestion_events(&self) -> u64 {
        self.congestion_events
    }

    pub fn persistent_congestion_events(&self) -> u64 {
        self.persistent_congestion
    }

    pub fn in_recovery(&self, time_sent: u64) -> bool {
        self.recovery_start.is_some_and(|start| time_sent <= start)
    }

    pub fn on_sent(&mut self, bytes: u64) {
        self.bytes_in_flight = self.bytes_in_flight.saturating_add(bytes);
    }

    /// An in-flight packet was acknowledged.
    pub fn on_acked(&mut self, bytes: u64, time_sent: u64, app_limited: bool) {
        self.bytes_in_flight = self.bytes_in_flight.saturating_sub(bytes);
        if self.in_recovery(time_sent) || app_limited {
            return;
        }
        if self.cwnd < self.ssthresh {
            self.cwnd = self.cwnd.saturating_add(bytes);
        } else {
            self.ca_acked = self.ca_acked.saturating_add(bytes);
            if self.ca_acked >= self.cwnd {
                self.ca_acked -= self.cwnd;
                self.cwnd = self.cwnd.saturating_add(MDS);
            }
        }
        self.cwnd = self.cwnd.min(MAX_CWND);
    }

    /// An in-flight packet was declared lost (its bytes leave the flight).
    pub fn on_lost(&mut self, bytes: u64) {
        self.bytes_in_flight = self.bytes_in_flight.saturating_sub(bytes);
    }

    /// A loss of a packet sent at `time_sent`: halves once per recovery period.
    pub fn on_congestion_event(&mut self, time_sent: u64, now: u64) {
        if self.in_recovery(time_sent) {
            return;
        }
        self.recovery_start = Some(now);
        self.ssthresh = (self.cwnd / 2).max(MIN_WINDOW);
        self.cwnd = self.ssthresh;
        self.ca_acked = 0;
        self.congestion_events = self.congestion_events.saturating_add(1);
    }

    /// RFC 9002 §7.6.2: collapse to the minimum window.
    pub fn on_persistent_congestion(&mut self) {
        self.cwnd = MIN_WINDOW;
        self.recovery_start = None;
        self.ca_acked = 0;
        self.persistent_congestion = self.persistent_congestion.saturating_add(1);
    }
}
