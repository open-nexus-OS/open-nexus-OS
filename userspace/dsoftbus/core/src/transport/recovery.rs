// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: Loss detection of a QUIC-v2 session (RFC 9002 §5–§6, Appendix A): RTT estimation,
//! a bounded pn-ordered ring of tracked ack-eliciting packets (128), packet threshold 3 and time
//! threshold 9/8·max(srtt, latest_rtt) ≥ 1 ms, PTO = srtt + max(4·rttvar, 1 ms) + max_ack_delay
//! doubling per consecutive PTO, persistent congestion over 3·PTO (§7.6). Lost DATA ranges go to
//! the send stream's retransmission queue. Times are arguments; the timer is a returned deadline.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: userspace/dsoftbus/core/tests/quic_v2_recovery.rs, quic_v2_rejects.rs (ack of unsent pn)
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use super::cc::NewReno;
use super::packet::AckFrame;
use super::stream::{Range, SendStream};
use super::{
    Reject, K_GRANULARITY_NS, K_INITIAL_RTT_NS, K_PACKET_THRESHOLD,
    K_PERSISTENT_CONGESTION_THRESHOLD, K_TIME_THRESHOLD_DEN, K_TIME_THRESHOLD_NUM,
    MAX_ACK_DELAY_NS, MAX_TRACKED,
};

/// RFC 9002 §5.
#[derive(Clone, Copy, Debug)]
pub struct RttEstimator {
    latest: u64,
    smoothed: u64,
    rttvar: u64,
    min: u64,
    first_sample_time: Option<u64>,
}

impl Default for RttEstimator {
    fn default() -> Self {
        Self::new()
    }
}

impl RttEstimator {
    pub const fn new() -> Self {
        Self {
            latest: 0,
            smoothed: K_INITIAL_RTT_NS,
            rttvar: K_INITIAL_RTT_NS / 2,
            min: 0,
            first_sample_time: None,
        }
    }

    /// One RTT sample; the peer's ack delay is capped at max_ack_delay.
    pub fn update(&mut self, latest: u64, ack_delay: u64, now: u64) {
        self.latest = latest;
        if self.first_sample_time.is_none() {
            self.first_sample_time = Some(now);
            self.min = latest;
            self.smoothed = latest;
            self.rttvar = latest / 2;
            return;
        }
        self.min = self.min.min(latest);
        let ack_delay = ack_delay.min(MAX_ACK_DELAY_NS);
        let adjusted =
            if latest >= self.min.saturating_add(ack_delay) { latest - ack_delay } else { latest };
        // Saturating: a caller's clock that jumps must not panic the core.
        let var = self.rttvar.saturating_mul(3).saturating_add(self.smoothed.abs_diff(adjusted));
        self.rttvar = var / 4;
        self.smoothed = self.smoothed.saturating_mul(7).saturating_add(adjusted) / 8;
    }

    pub fn smoothed(&self) -> u64 {
        self.smoothed
    }

    pub fn rttvar(&self) -> u64 {
        self.rttvar
    }

    pub fn min(&self) -> u64 {
        self.min
    }

    /// srtt + max(4·rttvar, kGranularity) + max_ack_delay (without backoff).
    pub fn pto_base(&self, max_ack_delay: u64) -> u64 {
        self.smoothed
            .saturating_add((4 * self.rttvar).max(K_GRANULARITY_NS))
            .saturating_add(max_ack_delay)
    }

    /// max(kTimeThreshold · max(srtt, latest_rtt), kGranularity).
    fn loss_delay(&self) -> u64 {
        let base = self.smoothed.max(self.latest);
        (base.saturating_mul(K_TIME_THRESHOLD_NUM) / K_TIME_THRESHOLD_DEN).max(K_GRANULARITY_NS)
    }
}

/// A tracked ack-eliciting packet (every one of them counts in flight).
#[derive(Clone, Copy, Debug)]
pub struct SentPacket {
    pub pn: u32,
    pub time_sent: u64,
    pub size: u16,
    pub data: Option<Range>,
    pub app_limited: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotState {
    InFlight,
    Acked,
    Lost,
}

#[derive(Clone, Copy, Debug)]
struct Slot {
    state: SlotState,
    pkt: SentPacket,
}

const EMPTY: Slot = Slot {
    state: SlotState::Lost,
    pkt: SentPacket { pn: 0, time_sent: 0, size: 0, data: None, app_limited: false },
};

/// The send stream's retransmission queue overflowed (excluded by `RETX_QUEUE`'s bound); the
/// session closes rather than lose data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetxOverflow;

/// What the loss-detection timer asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerAction {
    None,
    /// PTO fired: send up to two ack-eliciting probes, bypassing the congestion window.
    Probe,
}

pub struct Recovery {
    /// pn-ordered ring; tombstones (`Acked`/`Lost`) stay until the oldest in-flight packet resolves.
    slots: [Slot; MAX_TRACKED],
    head: usize,
    len: usize,
    in_flight: usize,
    largest_sent: Option<u32>,
    largest_acked: Option<u32>,
    loss_time: Option<u64>,
    pto_count: u32,
    last_ack_eliciting: Option<u64>,
    rtt: RttEstimator,
    cc: NewReno,
    lost_total: u64,
    pto_total: u64,
}

impl Default for Recovery {
    fn default() -> Self {
        Self::new()
    }
}

impl Recovery {
    pub const fn new() -> Self {
        Self {
            slots: [EMPTY; MAX_TRACKED],
            head: 0,
            len: 0,
            in_flight: 0,
            largest_sent: None,
            largest_acked: None,
            loss_time: None,
            pto_count: 0,
            last_ack_eliciting: None,
            rtt: RttEstimator::new(),
            cc: NewReno::new(),
            lost_total: 0,
            pto_total: 0,
        }
    }

    pub fn rtt(&self) -> &RttEstimator {
        &self.rtt
    }

    pub fn cc(&self) -> &NewReno {
        &self.cc
    }

    /// A handshake round trip (no ack delay involved).
    pub fn on_handshake_rtt(&mut self, sample: u64, now: u64) {
        self.rtt.update(sample, 0, now);
    }

    pub fn can_track(&self) -> bool {
        self.len < MAX_TRACKED
    }

    pub fn has_in_flight(&self) -> bool {
        self.in_flight > 0
    }

    pub fn pto_count(&self) -> u32 {
        self.pto_count
    }

    pub fn pto_total(&self) -> u64 {
        self.pto_total
    }

    pub fn lost_total(&self) -> u64 {
        self.lost_total
    }

    /// Every protected packet's pn, tracked or not (the bound for "ack of an unsent pn").
    pub fn note_sent_pn(&mut self, pn: u32) {
        if self.largest_sent.is_none_or(|l| pn > l) {
            self.largest_sent = Some(pn);
        }
    }

    /// Tracks an ack-eliciting packet. The caller checked `can_track`.
    pub fn on_sent(&mut self, pkt: SentPacket) {
        if self.len >= MAX_TRACKED {
            return;
        }
        let idx = (self.head + self.len) % MAX_TRACKED;
        self.slots[idx] = Slot { state: SlotState::InFlight, pkt };
        self.len += 1;
        self.in_flight += 1;
        self.last_ack_eliciting = Some(pkt.time_sent);
        self.cc.on_sent(u64::from(pkt.size));
    }

    /// RFC 9000 §13.1: an ACK of a pn never sent is a protocol violation.
    pub fn validate_ack(&self, ack: &AckFrame) -> Result<(), Reject> {
        match self.largest_sent {
            Some(l) if ack.largest() <= l => Ok(()),
            _ => Err(Reject::AckOfUnsent),
        }
    }

    /// Applies a validated ACK. Returns whether anything was newly acknowledged.
    pub fn on_ack(
        &mut self,
        ack: &AckFrame,
        now: u64,
        max_ack_delay: u64,
        stream: &mut SendStream,
    ) -> Result<bool, RetxOverflow> {
        let largest = ack.largest();
        if self.largest_acked.is_none_or(|l| largest > l) {
            self.largest_acked = Some(largest);
        }
        let mut newly = false;
        let mut largest_pkt = None;
        for i in 0..self.len {
            let idx = (self.head + i) % MAX_TRACKED;
            let slot = self.slots[idx];
            if slot.state != SlotState::InFlight {
                continue;
            }
            let pn = slot.pkt.pn;
            if !ack.ranges().iter().any(|r| r.lo <= pn && pn <= r.hi) {
                continue;
            }
            self.slots[idx].state = SlotState::Acked;
            self.in_flight -= 1;
            newly = true;
            self.cc.on_acked(u64::from(slot.pkt.size), slot.pkt.time_sent, slot.pkt.app_limited);
            if pn == largest {
                largest_pkt = Some(slot.pkt);
            }
        }
        if !newly {
            return Ok(false);
        }
        if let Some(p) = largest_pkt {
            let ack_delay = u64::from(ack.delay_us) * 1_000;
            self.rtt.update(now.saturating_sub(p.time_sent), ack_delay, now);
        }
        let r = self.detect_lost(now, max_ack_delay, stream);
        self.pto_count = 0;
        stream.advance_acked(self.min_data_off());
        r.map(|()| true)
    }

    /// RFC 9002 §6.1 + §7.6: declares packets lost, queues their data, signals congestion.
    pub fn detect_lost(
        &mut self,
        now: u64,
        max_ack_delay: u64,
        stream: &mut SendStream,
    ) -> Result<(), RetxOverflow> {
        self.loss_time = None;
        let Some(largest_acked) = self.largest_acked else {
            return Ok(());
        };
        let loss_delay = self.rtt.loss_delay();
        let pc_duration =
            self.rtt.pto_base(max_ack_delay).saturating_mul(K_PERSISTENT_CONGESTION_THRESHOLD);
        let first_sample = self.rtt.first_sample_time;
        let mut overflow = false;
        let mut latest_lost: Option<u64> = None;
        let mut run_start: Option<u64> = None;
        let mut persistent = false;
        for i in 0..self.len {
            let idx = (self.head + i) % MAX_TRACKED;
            let slot = self.slots[idx];
            match slot.state {
                SlotState::Acked => {
                    run_start = None;
                    continue;
                }
                SlotState::Lost => continue,
                SlotState::InFlight => {}
            }
            let p = slot.pkt;
            if p.pn > largest_acked {
                break;
            }
            let by_time = p.time_sent.saturating_add(loss_delay) <= now;
            let by_count =
                u64::from(largest_acked) >= u64::from(p.pn) + u64::from(K_PACKET_THRESHOLD);
            if !(by_time || by_count) {
                let t = p.time_sent.saturating_add(loss_delay);
                self.loss_time = Some(self.loss_time.map_or(t, |l| l.min(t)));
                continue;
            }
            self.slots[idx].state = SlotState::Lost;
            self.in_flight -= 1;
            self.lost_total += 1;
            self.cc.on_lost(u64::from(p.size));
            if let Some(d) = p.data {
                if !stream.on_lost(d) {
                    overflow = true;
                }
            }
            latest_lost = Some(latest_lost.map_or(p.time_sent, |t| t.max(p.time_sent)));
            if first_sample.is_some_and(|f| f < p.time_sent) {
                match run_start {
                    None => run_start = Some(p.time_sent),
                    Some(s) if p.time_sent.saturating_sub(s) > pc_duration => persistent = true,
                    Some(_) => {}
                }
            }
        }
        if let Some(t) = latest_lost {
            self.cc.on_congestion_event(t, now);
            if persistent {
                self.cc.on_persistent_congestion();
            }
        }
        self.trim();
        if overflow {
            Err(RetxOverflow)
        } else {
            Ok(())
        }
    }

    /// Drops resolved slots from the ring's front.
    fn trim(&mut self) {
        while self.len > 0 && self.slots[self.head].state != SlotState::InFlight {
            self.head = (self.head + 1) % MAX_TRACKED;
            self.len -= 1;
        }
    }

    fn in_flight_slots(&self) -> impl Iterator<Item = &SentPacket> {
        (0..self.len)
            .map(move |i| &self.slots[(self.head + i) % MAX_TRACKED])
            .filter(|s| s.state == SlotState::InFlight)
            .map(|s| &s.pkt)
    }

    /// The lowest stream offset carried by an unacknowledged tracked packet.
    pub fn min_data_off(&self) -> Option<u64> {
        self.in_flight_slots().filter_map(|p| p.data.map(|d| d.off)).min()
    }

    /// The oldest in-flight data range (a PTO probe may resend it).
    pub fn oldest_in_flight_data(&self) -> Option<Range> {
        self.in_flight_slots().find_map(|p| p.data)
    }

    /// The loss time if armed, else the PTO deadline while ack-eliciting packets are in flight.
    pub fn deadline(&self, max_ack_delay: u64) -> Option<u64> {
        if let Some(t) = self.loss_time {
            return Some(t);
        }
        if self.in_flight == 0 {
            return None;
        }
        let base = self.last_ack_eliciting?;
        let pto = self.rtt.pto_base(max_ack_delay).saturating_mul(1u64 << self.pto_count.min(30));
        Some(base.saturating_add(pto))
    }

    /// Fires the loss-detection timer if due.
    pub fn on_deadline(
        &mut self,
        now: u64,
        max_ack_delay: u64,
        stream: &mut SendStream,
    ) -> Result<TimerAction, RetxOverflow> {
        let Some(due) = self.deadline(max_ack_delay) else {
            return Ok(TimerAction::None);
        };
        if now < due {
            return Ok(TimerAction::None);
        }
        if self.loss_time.is_some() {
            self.detect_lost(now, max_ack_delay, stream)?;
            stream.advance_acked(self.min_data_off());
            return Ok(TimerAction::None);
        }
        self.pto_count = self.pto_count.saturating_add(1);
        self.pto_total += 1;
        Ok(TimerAction::Probe)
    }
}
