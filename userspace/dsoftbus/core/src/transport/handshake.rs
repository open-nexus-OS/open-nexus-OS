// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: The Noise XK handshake of a QUIC-v2 session as a sans-IO state machine: MSG1 → MSG2 →
//! MSG3, each the payload of an unprotected datagram. The initiator retransmits its flight (MSG1,
//! then MSG3) on a PTO with max_ack_delay 0 (999 ms initially, doubling) until the first protected
//! packet from the responder confirms the handshake; the responder only answers (a duplicate MSG1
//! re-sends MSG2). Give-up 10 s after the first MSG1 (RFC-0128 §4). Noise state is dropped as soon
//! as the keys exist.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: userspace/dsoftbus/core/tests/quic_v2_recovery.rs (give-up, PTO doubling), quic_v2_rejects.rs
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use nexus_noise_xk::{
    StaticKeypair, TransportKeys, XkInitiator, XkResponder, MSG1_LEN, MSG2_LEN, MSG3_LEN,
};

use super::packet::PacketType;
use super::{Reject, HANDSHAKE_GIVE_UP_NS};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Initiator,
    Responder,
}

/// The static identity of one end and the pinned static key of the other (XK: the initiator
/// knows the responder's key up front; the responder expects exactly one initiator key).
/// `eph_seed` seeds the ephemeral key (bring-up; see `nexus_noise_xk`).
#[derive(Clone, Copy)]
pub struct Identity {
    pub local: StaticKeypair,
    pub remote_static: [u8; 32],
    pub eph_seed: [u8; 32],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    /// Initiator: MSG1 is the flight.
    AwaitMsg2,
    /// Initiator: MSG3 is the flight; keys exist, waiting for the responder's first packet.
    AwaitConfirm,
    /// Responder: nothing received yet.
    AwaitMsg1,
    /// Responder: MSG2 is the flight.
    AwaitMsg3,
    Done,
    Failed,
}

/// The keys of a finished exchange and, when the flight was sent exactly once (Karn), the RTT
/// sample from its first send to the answer.
pub struct Keys {
    pub keys: TransportKeys,
    pub rtt_sample: Option<u64>,
}

pub enum Msg3Outcome {
    Established(Keys),
    /// The MSG3 accepted before arrived again: the initiator is still unconfirmed.
    Duplicate,
}

pub struct Handshake {
    role: Role,
    step: Step,
    init: Option<XkInitiator>,
    resp: Option<XkResponder>,
    msg1: [u8; MSG1_LEN],
    msg2: [u8; MSG2_LEN],
    msg3: [u8; MSG3_LEN],
    /// The first MSG1 (sent by the initiator, received by the responder): the give-up base.
    started: Option<u64>,
    flight_first_send: Option<u64>,
    flight_last_send: Option<u64>,
    flight_sends: u32,
    pto_count: u32,
    pending: bool,
}

impl Handshake {
    pub fn initiator(id: &Identity) -> Self {
        let mut xk = XkInitiator::new(id.local, id.remote_static, id.eph_seed);
        let mut msg1 = [0u8; MSG1_LEN];
        xk.write_msg1(&mut msg1);
        Self::new(Role::Initiator, Step::AwaitMsg2, Some(xk), None, msg1, true)
    }

    pub fn responder(id: &Identity) -> Self {
        let xk = XkResponder::new(id.local, id.remote_static, id.eph_seed);
        Self::new(Role::Responder, Step::AwaitMsg1, None, Some(xk), [0u8; MSG1_LEN], false)
    }

    fn new(
        role: Role,
        step: Step,
        init: Option<XkInitiator>,
        resp: Option<XkResponder>,
        msg1: [u8; MSG1_LEN],
        pending: bool,
    ) -> Self {
        Self {
            role,
            step,
            init,
            resp,
            msg1,
            msg2: [0u8; MSG2_LEN],
            msg3: [0u8; MSG3_LEN],
            started: None,
            flight_first_send: None,
            flight_last_send: None,
            flight_sends: 0,
            pto_count: 0,
            pending,
        }
    }

    pub fn role(&self) -> Role {
        self.role
    }

    /// Keys exist and the peer is known to hold them.
    pub fn is_confirmed(&self) -> bool {
        self.step == Step::Done
    }

    fn fail(&mut self) -> Reject {
        self.step = Step::Failed;
        self.init = None;
        self.resp = None;
        self.pending = false;
        Reject::HandshakeFailed
    }

    /// Drops the Noise state (and with it the ephemeral secret) when the session closes.
    pub fn abandon(&mut self) {
        self.init = None;
        self.resp = None;
        self.pending = false;
    }

    fn new_flight(&mut self) {
        self.flight_first_send = None;
        self.flight_last_send = None;
        self.flight_sends = 0;
        self.pto_count = 0;
        self.pending = true;
    }

    fn karn_sample(&self, now: u64) -> Option<u64> {
        match (self.flight_sends, self.flight_first_send) {
            (1, Some(t)) => Some(now.saturating_sub(t)),
            _ => None,
        }
    }

    /// Responder: the first MSG1 computes MSG2; the same MSG1 again re-sends it.
    pub fn on_msg1(&mut self, now: u64, payload: &[u8]) -> Result<(), Reject> {
        if self.role != Role::Responder || payload.len() != MSG1_LEN {
            return Err(Reject::UnexpectedHandshake);
        }
        match self.step {
            Step::AwaitMsg1 => {
                let Some(xk) = self.resp.as_mut() else {
                    return Err(self.fail());
                };
                if xk.read_msg1_write_msg2(payload, &mut self.msg2).is_err() {
                    return Err(self.fail());
                }
                self.msg1.copy_from_slice(payload);
                self.started = Some(now);
                self.step = Step::AwaitMsg3;
                self.new_flight();
                Ok(())
            }
            Step::AwaitMsg3 if payload == self.msg1 => {
                self.pending = true;
                Ok(())
            }
            _ => Err(Reject::UnexpectedHandshake),
        }
    }

    /// Initiator: MSG2 yields the keys and MSG3 (the new flight).
    pub fn on_msg2(&mut self, now: u64, payload: &[u8]) -> Result<Keys, Reject> {
        if self.role != Role::Initiator || self.step != Step::AwaitMsg2 || payload.len() != MSG2_LEN
        {
            return Err(Reject::UnexpectedHandshake);
        }
        let Some(xk) = self.init.as_mut() else {
            return Err(self.fail());
        };
        // A MSG2 that does not authenticate (forged by an off-path sender who knows the cid) is
        // dropped like any unauthenticated packet: the Noise step is transactional, the real
        // MSG2 still completes the handshake, and the give-up deadline bounds the wait.
        let Ok(keys) = xk.read_msg2_write_msg3(payload, &mut self.msg3) else {
            return Err(Reject::Aead);
        };
        self.init = None;
        let rtt_sample = self.karn_sample(now);
        self.step = Step::AwaitConfirm;
        self.new_flight();
        Ok(Keys { keys, rtt_sample })
    }

    /// Responder: MSG3 finishes the exchange; the accepted MSG3 again is a duplicate.
    pub fn on_msg3(&mut self, now: u64, payload: &[u8]) -> Result<Msg3Outcome, Reject> {
        if self.role != Role::Responder || payload.len() != MSG3_LEN {
            return Err(Reject::UnexpectedHandshake);
        }
        match self.step {
            Step::AwaitMsg3 => {
                let Some(xk) = self.resp.as_mut() else {
                    return Err(self.fail());
                };
                // Dropped like MSG2 above: a forged MSG3 changes nothing.
                let Ok(keys) = xk.read_msg3_finish(payload) else {
                    return Err(Reject::Aead);
                };
                self.resp = None;
                let rtt_sample = self.karn_sample(now);
                self.msg3.copy_from_slice(payload);
                self.step = Step::Done;
                self.pending = false;
                Ok(Msg3Outcome::Established(Keys { keys, rtt_sample }))
            }
            Step::Done if payload == self.msg3 => Ok(Msg3Outcome::Duplicate),
            _ => Err(Reject::UnexpectedHandshake),
        }
    }

    /// Initiator: the first authenticated packet from the responder ends the handshake.
    pub fn confirm(&mut self) {
        if self.step == Step::AwaitConfirm {
            self.step = Step::Done;
            self.pending = false;
        }
    }

    /// The flight to (re)send now, if any.
    pub fn pending_flight(&self) -> Option<(PacketType, &[u8])> {
        if !self.pending {
            return None;
        }
        match self.step {
            Step::AwaitMsg2 => Some((PacketType::Msg1, &self.msg1)),
            Step::AwaitConfirm => Some((PacketType::Msg3, &self.msg3)),
            Step::AwaitMsg3 => Some((PacketType::Msg2, &self.msg2)),
            _ => None,
        }
    }

    /// Returns the handshake pn of this send (the transmission count; unauthenticated, diagnostic).
    pub fn on_flight_sent(&mut self, now: u64) -> u32 {
        self.flight_first_send.get_or_insert(now);
        self.flight_last_send = Some(now);
        self.flight_sends = self.flight_sends.saturating_add(1);
        self.pending = false;
        if self.role == Role::Initiator && self.step == Step::AwaitMsg2 {
            self.started.get_or_insert(now);
        }
        self.flight_sends
    }

    /// Initiator retransmission deadline: last send + PTO·2^count (PTO with max_ack_delay 0).
    pub fn retransmit_deadline(&self, pto_base: u64) -> Option<u64> {
        if self.role != Role::Initiator || self.pending {
            return None;
        }
        if !matches!(self.step, Step::AwaitMsg2 | Step::AwaitConfirm) {
            return None;
        }
        let last = self.flight_last_send?;
        Some(last.saturating_add(pto_base.saturating_mul(1u64 << self.pto_count.min(20))))
    }

    pub fn give_up_deadline(&self) -> Option<u64> {
        if matches!(self.step, Step::Done | Step::Failed) {
            return None;
        }
        self.started.map(|s| s.saturating_add(HANDSHAKE_GIVE_UP_NS))
    }

    /// Fires the retransmission timer if due.
    pub fn on_deadline(&mut self, now: u64, pto_base: u64) {
        if self.retransmit_deadline(pto_base).is_some_and(|d| now >= d) {
            self.pto_count = self.pto_count.saturating_add(1);
            self.pending = true;
        }
    }

    pub fn pto_count(&self) -> u32 {
        self.pto_count
    }

    /// Unit tests of the session install keys directly; this marks the exchange finished.
    #[cfg(test)]
    pub(crate) fn force_done(&mut self) {
        self.abandon();
        self.step = Step::Done;
    }
}
