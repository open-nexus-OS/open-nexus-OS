// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: The mux endpoint of one session: the stream registry (names), the outbound frame queue, the
//! accept queue and the received bytes per stream. DATA carries bytes; the reader's consumption returns
//! credit to the peer as a window update. Sans-IO: the daemon moves frames through `wire`.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: userspace/dsoftbus/tests/mux_open_accept_data_rst_integration.rs, userspace/dsoftbus/core/tests/trace_ctx.rs
//! ADR: docs/adr/0005-dsoftbus-architecture.md

use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::{
    AcceptedStream, FrameApplyOutcome, InboundFrame, MuxReject, MuxSessionState, MuxWireEvent,
    PriorityClass, SendBudgetOutcome, StreamId, StreamName, StreamState, StreamTransition,
    TransitionOutcome, WindowCredit, REJECT_DUPLICATE_STREAM_NAME, REJECT_UNKNOWN_STREAM_FRAME,
};
use crate::trace_ctx::TraceContext;

#[derive(Debug)]
pub struct MuxHostEndpoint {
    session: MuxSessionState,
    outbound: VecDeque<MuxWireEvent>,
    accepted: VecDeque<AcceptedStream>,
    inbound: BTreeMap<StreamId, VecDeque<u8>>,
    stream_names_by_id: BTreeMap<StreamId, StreamName>,
    stream_ids_by_name: BTreeMap<String, StreamId>,
    /// The reason of an RST the peer sent (D2.23), until the stream is released.
    reset_reasons: BTreeMap<StreamId, u8>,
}

impl MuxHostEndpoint {
    pub fn new_authenticated() -> Self {
        Self::with_session(MuxSessionState::new_authenticated())
    }

    pub fn new_unauthenticated() -> Self {
        Self::with_session(MuxSessionState::new_unauthenticated())
    }

    fn with_session(session: MuxSessionState) -> Self {
        Self {
            session,
            outbound: VecDeque::new(),
            accepted: VecDeque::new(),
            inbound: BTreeMap::new(),
            stream_names_by_id: BTreeMap::new(),
            stream_ids_by_name: BTreeMap::new(),
            reset_reasons: BTreeMap::new(),
        }
    }

    pub fn open_stream(
        &mut self,
        stream_id: StreamId,
        priority: PriorityClass,
        name: StreamName,
        initial_credit: WindowCredit,
    ) -> Result<(), MuxReject> {
        self.open_stream_with_context(stream_id, priority, name, initial_credit, None)
    }

    /// Opens a stream whose OPEN carries `context` (RFC-0128 §6).
    pub fn open_stream_with_context(
        &mut self,
        stream_id: StreamId,
        priority: PriorityClass,
        name: StreamName,
        initial_credit: WindowCredit,
        context: Option<TraceContext>,
    ) -> Result<(), MuxReject> {
        if self.stream_ids_by_name.contains_key(name.as_str()) {
            return Err(MuxReject::new(REJECT_DUPLICATE_STREAM_NAME));
        }
        self.session.open_stream(stream_id, priority, initial_credit)?;
        self.register(stream_id, &name);
        self.outbound.push_back(MuxWireEvent::Open { stream_id, priority, name, context });
        Ok(())
    }

    /// Queues `payload` as one DATA frame if the stream's credit and the session pool allow it.
    pub fn send_data(
        &mut self,
        stream_id: StreamId,
        priority: PriorityClass,
        payload: &[u8],
    ) -> Result<SendBudgetOutcome, MuxReject> {
        let outcome = self.session.send_data(stream_id, payload.len())?;
        if matches!(outcome, SendBudgetOutcome::Sent { .. }) {
            self.outbound.push_back(MuxWireEvent::Data {
                stream_id,
                priority,
                payload: payload.to_vec(),
            });
        }
        Ok(outcome)
    }

    pub fn close_stream(
        &mut self,
        stream_id: StreamId,
        priority: PriorityClass,
    ) -> Result<TransitionOutcome, MuxReject> {
        let outcome = self.session.apply_transition(stream_id, StreamTransition::SendClose)?;
        self.outbound.push_back(MuxWireEvent::Close { stream_id, priority });
        Ok(outcome)
    }

    pub fn reset_stream(
        &mut self,
        stream_id: StreamId,
        priority: PriorityClass,
    ) -> Result<TransitionOutcome, MuxReject> {
        let outcome = self.session.apply_transition(stream_id, StreamTransition::Reset)?;
        self.outbound.push_back(MuxWireEvent::Rst { stream_id, priority });
        Ok(outcome)
    }

    /// Resets `stream_id` and tells the peer why (`rst_reason`, D2.23): an authorization or rate
    /// refusal of an accepted stream is explicit, never a silent close.
    pub fn reset_stream_with_reason(
        &mut self,
        stream_id: StreamId,
        priority: PriorityClass,
        reason: u8,
    ) -> Result<TransitionOutcome, MuxReject> {
        let outcome = self.session.apply_transition(stream_id, StreamTransition::Reset)?;
        self.outbound.push_back(MuxWireEvent::RstWithReason { stream_id, priority, reason });
        Ok(outcome)
    }

    /// The reason of the RST the peer sent on `stream_id` (`None`: none, or a reason-less RST).
    pub fn reset_reason(&self, stream_id: StreamId) -> Option<u8> {
        self.reset_reasons.get(&stream_id).copied()
    }

    /// The codec refused one frame of `stream_id` (`wire::Decoded::ResetStream`): a known stream goes
    /// to Reset, and an RST is queued either way (for a refused OPEN there is no local stream).
    pub fn reset_rejected(&mut self, stream_id: StreamId, priority: PriorityClass) {
        if self.session.stream_state(stream_id).is_some() {
            // A stream already Closed cannot reset; it needs no RST either.
            if self.session.apply_transition(stream_id, StreamTransition::Reset).is_err() {
                return;
            }
        }
        self.outbound.push_back(MuxWireEvent::Rst { stream_id, priority });
    }

    pub fn accept_stream(&mut self) -> Option<AcceptedStream> {
        self.accepted.pop_front()
    }

    /// Hands every queued frame to the caller; DATA bytes leave the stream's buffer.
    pub fn drain_outbound(&mut self) -> Vec<MuxWireEvent> {
        let events: Vec<MuxWireEvent> = self.outbound.drain(..).collect();
        for event in &events {
            if let MuxWireEvent::Data { stream_id, payload, .. } = event {
                self.session.release_sent(*stream_id, payload.len());
            }
        }
        events
    }

    pub fn ingest(&mut self, event: MuxWireEvent) -> Result<FrameApplyOutcome, MuxReject> {
        match event {
            MuxWireEvent::Open { stream_id, priority, name, context } => {
                if self.stream_ids_by_name.contains_key(name.as_str()) {
                    return Err(MuxReject::new(REJECT_DUPLICATE_STREAM_NAME));
                }
                let outcome =
                    self.session.apply_inbound_frame(stream_id, priority, InboundFrame::Open)?;
                self.register(stream_id, &name);
                self.accepted.push_back(AcceptedStream { stream_id, priority, name, context });
                self.outbound.push_back(MuxWireEvent::OpenAck { stream_id, priority });
                Ok(outcome)
            }
            MuxWireEvent::OpenAck { stream_id, priority } => {
                self.session.apply_inbound_frame(stream_id, priority, InboundFrame::OpenAck)
            }
            MuxWireEvent::Data { stream_id, priority, payload } => {
                let frame = InboundFrame::Data { payload_len: payload.len() };
                let outcome = self.session.apply_inbound_frame(stream_id, priority, frame)?;
                self.inbound.entry(stream_id).or_default().extend(payload);
                Ok(outcome)
            }
            MuxWireEvent::WindowUpdate { stream_id, priority, delta } => self
                .session
                .apply_inbound_frame(stream_id, priority, InboundFrame::WindowUpdate { delta }),
            MuxWireEvent::Rst { stream_id, priority } => {
                self.session.apply_inbound_frame(stream_id, priority, InboundFrame::Rst)
            }
            MuxWireEvent::RstWithReason { stream_id, priority, reason } => {
                let outcome =
                    self.session.apply_inbound_frame(stream_id, priority, InboundFrame::Rst)?;
                self.reset_reasons.insert(stream_id, reason);
                Ok(outcome)
            }
            MuxWireEvent::Close { stream_id, priority } => {
                self.session.apply_inbound_frame(stream_id, priority, InboundFrame::Close)
            }
        }
    }

    /// Reads received bytes of `stream_id` into `out`. The consumed bytes return to the peer as a
    /// window update in every state but Reset: after the peer's FIN the update no longer opens
    /// the stream, but it gives back the peer's SESSION credit (one request/answer stream per
    /// call would otherwise drain the 64 KiB pool by its request and answer sizes).
    pub fn read(&mut self, stream_id: StreamId, out: &mut [u8]) -> Result<usize, MuxReject> {
        let state = self
            .session
            .stream_state(stream_id)
            .ok_or_else(|| MuxReject::new(REJECT_UNKNOWN_STREAM_FRAME))?;
        let Some(buf) = self.inbound.get_mut(&stream_id) else {
            return Ok(0);
        };
        let n = out.len().min(buf.len());
        for (dst, src) in out.iter_mut().zip(buf.drain(..n)) {
            *dst = src;
        }
        let released = self.session.release_received(stream_id, n);
        if released > 0 && !matches!(state, StreamState::Reset) {
            if let Some(priority) = self.session.stream_priority(stream_id) {
                self.outbound.push_back(MuxWireEvent::WindowUpdate {
                    stream_id,
                    priority,
                    delta: released as i64,
                });
            }
        }
        Ok(n)
    }

    /// Received bytes of `stream_id` not yet read.
    pub fn readable(&self, stream_id: StreamId) -> usize {
        self.inbound.get(&stream_id).map_or(0, VecDeque::len)
    }

    /// Forgets a Closed or Reset stream (its id and name become reusable; unread bytes are dropped).
    pub fn release_stream(&mut self, stream_id: StreamId) -> Result<(), MuxReject> {
        self.session.remove_stream(stream_id)?;
        self.inbound.remove(&stream_id);
        self.reset_reasons.remove(&stream_id);
        if let Some(name) = self.stream_names_by_id.remove(&stream_id) {
            self.stream_ids_by_name.remove(name.as_str());
        }
        Ok(())
    }

    pub fn stream_state(&self, stream_id: StreamId) -> Option<StreamState> {
        self.session.stream_state(stream_id)
    }

    pub fn buffered_bytes(&self, stream_id: StreamId) -> Option<usize> {
        self.session.stream_buffered_bytes(stream_id)
    }

    /// Credit left in the session pool (send side).
    pub fn session_credit(&self) -> WindowCredit {
        self.session.session_credit()
    }

    fn register(&mut self, stream_id: StreamId, name: &StreamName) {
        self.stream_ids_by_name.insert(name.as_str().to_string(), stream_id);
        self.stream_names_by_id.insert(stream_id, name.clone());
    }
}
