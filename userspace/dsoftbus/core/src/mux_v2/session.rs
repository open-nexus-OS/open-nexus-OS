// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: The mux credit/state machine of one session: per-stream state and credit (unchanged rules),
//! the session-wide credit pool (≤ 64 KiB, RFC-0128 §3) and the receiver's unread cap. It sees lengths,
//! never bytes, and no time: there is no keepalive (the transport's idle timeout owns liveness).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: userspace/dsoftbus/tests/mux_contract_rejects_and_bounds.rs, userspace/dsoftbus/tests/mux_frame_state_keepalive_contract.rs
//! ADR: docs/adr/0005-dsoftbus-architecture.md

use alloc::collections::BTreeMap;

use super::{
    apply_stream_transition, apply_window_delta, validate_frame_payload_len, FrameApplyOutcome,
    InboundFrame, MuxReject, PriorityClass, PriorityScheduler, SendBudgetOutcome, StreamId,
    StreamState, StreamTransition, TransitionOutcome, WindowCredit, DEFAULT_INITIAL_STREAM_CREDIT,
    MAX_BUFFERED_BYTES_PER_STREAM, MAX_FRAME_PAYLOAD_BYTES, MAX_SESSION_CREDIT, MAX_STREAM_COUNT,
    REJECT_INVALID_STREAM_STATE_TRANSITION, REJECT_STREAM_LIMIT_EXCEEDED,
    REJECT_UNAUTHENTICATED_SESSION, REJECT_UNKNOWN_STREAM_FRAME,
    REJECT_WINDOW_CREDIT_OVERFLOW_OR_UNDERFLOW,
};

#[derive(Debug)]
struct StreamContext {
    state: StreamState,
    open_acked: bool,
    priority: PriorityClass,
    credit: WindowCredit,
    /// Bytes held in the mux for this stream: sent-not-yet-drained plus received-not-yet-read.
    buffered_bytes: usize,
    /// The received-not-yet-read part of `buffered_bytes`.
    recv_unread: usize,
}

#[derive(Debug)]
pub struct MuxSessionState {
    authenticated: bool,
    streams: BTreeMap<StreamId, StreamContext>,
    scheduler: PriorityScheduler,
    max_streams: usize,
    max_frame_payload_bytes: usize,
    max_buffered_bytes_per_stream: usize,
    /// Send side: credit left in the session pool (≤ `MAX_SESSION_CREDIT`).
    session_credit: u32,
    /// Receive side: unread bytes over all streams (≤ `MAX_SESSION_CREDIT`).
    recv_unread_total: usize,
}

impl MuxSessionState {
    pub fn new_authenticated() -> Self {
        Self::new(true)
    }

    pub fn new_unauthenticated() -> Self {
        Self::new(false)
    }

    fn new(authenticated: bool) -> Self {
        Self {
            authenticated,
            streams: BTreeMap::new(),
            scheduler: PriorityScheduler::new(),
            max_streams: MAX_STREAM_COUNT,
            max_frame_payload_bytes: MAX_FRAME_PAYLOAD_BYTES,
            max_buffered_bytes_per_stream: MAX_BUFFERED_BYTES_PER_STREAM,
            session_credit: MAX_SESSION_CREDIT,
            recv_unread_total: 0,
        }
    }

    pub fn open_stream(
        &mut self,
        stream_id: StreamId,
        priority: PriorityClass,
        initial_credit: WindowCredit,
    ) -> Result<(), MuxReject> {
        self.require_authenticated()?;
        if self.streams.len() >= self.max_streams {
            return Err(MuxReject::new(REJECT_STREAM_LIMIT_EXCEEDED));
        }
        if self.streams.contains_key(&stream_id) {
            return Err(MuxReject::new(REJECT_INVALID_STREAM_STATE_TRANSITION));
        }

        let context = StreamContext {
            state: StreamState::Open,
            open_acked: false,
            priority,
            credit: initial_credit,
            buffered_bytes: 0,
            recv_unread: 0,
        };
        self.streams.insert(stream_id, context);
        self.scheduler.enqueue(priority, stream_id);
        Ok(())
    }

    pub fn apply_transition(
        &mut self,
        stream_id: StreamId,
        transition: StreamTransition,
    ) -> Result<TransitionOutcome, MuxReject> {
        self.require_authenticated()?;
        let context = self.stream_mut(stream_id)?;
        let outcome = apply_stream_transition(context.state, transition)?;
        context.state = outcome.next_state;
        Ok(outcome)
    }

    /// Debits `payload_len` from the stream's credit AND the session pool; `WouldBlock` if either is
    /// short or the stream's buffer would pass its bound.
    pub fn send_data(
        &mut self,
        stream_id: StreamId,
        payload_len: usize,
    ) -> Result<SendBudgetOutcome, MuxReject> {
        self.require_authenticated()?;
        validate_frame_payload_len(payload_len, self.max_frame_payload_bytes)?;
        let session_credit = self.session_credit as usize;
        let max_buffered = self.max_buffered_bytes_per_stream;

        let context = self
            .streams
            .get_mut(&stream_id)
            .ok_or_else(|| MuxReject::new(REJECT_UNKNOWN_STREAM_FRAME))?;

        if !matches!(context.state, StreamState::Open | StreamState::HalfClosedRemote) {
            return Err(MuxReject::new(REJECT_INVALID_STREAM_STATE_TRANSITION));
        }

        let current_credit = context.credit.as_u32() as usize;
        if payload_len > current_credit || payload_len > session_credit {
            return Ok(SendBudgetOutcome::WouldBlock { remaining_credit: context.credit });
        }

        let projected = context
            .buffered_bytes
            .checked_add(payload_len)
            .ok_or_else(|| MuxReject::new(REJECT_WINDOW_CREDIT_OVERFLOW_OR_UNDERFLOW))?;
        if projected > max_buffered {
            return Ok(SendBudgetOutcome::WouldBlock { remaining_credit: context.credit });
        }

        // Both subtractions are bounded by the checks above (payload_len ≤ 32 KiB ≤ each credit).
        let debit = payload_len as u32;
        context.credit = WindowCredit::new(context.credit.as_u32() - debit);
        context.buffered_bytes = projected;
        let remaining_credit = context.credit;
        let priority = context.priority;
        self.session_credit -= debit;
        self.scheduler.enqueue(priority, stream_id);

        Ok(SendBudgetOutcome::Sent { remaining_credit })
    }

    /// Applies a peer's window update to the stream (unchanged checked arithmetic); a positive delta
    /// also returns credit to the session pool, saturating at `MAX_SESSION_CREDIT`.
    pub fn apply_window_update(
        &mut self,
        stream_id: StreamId,
        delta: i64,
    ) -> Result<WindowCredit, MuxReject> {
        self.require_authenticated()?;
        let context = self.stream_mut(stream_id)?;
        let next = apply_window_delta(context.credit, delta)?;
        context.credit = next;
        if delta > 0 {
            let back = u32::try_from(delta).unwrap_or(u32::MAX);
            self.session_credit = self.session_credit.saturating_add(back).min(MAX_SESSION_CREDIT);
        }
        Ok(next)
    }

    pub fn apply_inbound_frame(
        &mut self,
        stream_id: StreamId,
        priority: PriorityClass,
        frame: InboundFrame,
    ) -> Result<FrameApplyOutcome, MuxReject> {
        self.require_authenticated()?;
        match frame {
            InboundFrame::Open => {
                self.open_stream(
                    stream_id,
                    priority,
                    WindowCredit::new(DEFAULT_INITIAL_STREAM_CREDIT),
                )?;
                Ok(FrameApplyOutcome::StreamOpened { state: StreamState::Open })
            }
            InboundFrame::OpenAck => {
                let context = self
                    .streams
                    .get_mut(&stream_id)
                    .ok_or_else(|| MuxReject::new(REJECT_INVALID_STREAM_STATE_TRANSITION))?;
                // The opener may close its side before the ack arrives (a request sent whole —
                // OPEN, DATA, FIN in one flight — is the normal remote call), so the ack is valid
                // in HalfClosedLocal too; once, and never on a stream already Closed or Reset.
                if context.open_acked
                    || !matches!(context.state, StreamState::Open | StreamState::HalfClosedLocal)
                {
                    return Err(MuxReject::new(REJECT_INVALID_STREAM_STATE_TRANSITION));
                }
                context.open_acked = true;
                Ok(FrameApplyOutcome::OpenAcked { state: context.state })
            }
            InboundFrame::Data { payload_len } => {
                validate_frame_payload_len(payload_len, self.max_frame_payload_bytes)?;
                let max_buffered = self.max_buffered_bytes_per_stream;
                let unread_total = self
                    .recv_unread_total
                    .checked_add(payload_len)
                    .filter(|t| *t <= MAX_SESSION_CREDIT as usize)
                    .ok_or_else(|| MuxReject::new(REJECT_WINDOW_CREDIT_OVERFLOW_OR_UNDERFLOW))?;
                let context = self
                    .streams
                    .get_mut(&stream_id)
                    .ok_or_else(|| MuxReject::new(REJECT_UNKNOWN_STREAM_FRAME))?;
                if !matches!(context.state, StreamState::Open | StreamState::HalfClosedLocal) {
                    return Err(MuxReject::new(REJECT_INVALID_STREAM_STATE_TRANSITION));
                }
                let projected = context
                    .buffered_bytes
                    .checked_add(payload_len)
                    .ok_or_else(|| MuxReject::new(REJECT_WINDOW_CREDIT_OVERFLOW_OR_UNDERFLOW))?;
                if projected > max_buffered {
                    return Err(MuxReject::new(REJECT_WINDOW_CREDIT_OVERFLOW_OR_UNDERFLOW));
                }
                context.buffered_bytes = projected;
                context.recv_unread += payload_len;
                let remaining_credit = context.credit;
                self.recv_unread_total = unread_total;
                Ok(FrameApplyOutcome::DataAccepted { buffered_bytes: projected, remaining_credit })
            }
            // A positive update for a stream this side already released (its answer was sent and
            // the stream forgotten) still returns the SESSION credit the peer consumed; the
            // pool saturates at its cap, so a peer can never raise it above MAX_SESSION_CREDIT.
            InboundFrame::WindowUpdate { delta }
                if delta > 0 && !self.streams.contains_key(&stream_id) =>
            {
                let back = u32::try_from(delta).unwrap_or(u32::MAX);
                self.session_credit =
                    self.session_credit.saturating_add(back).min(MAX_SESSION_CREDIT);
                Ok(FrameApplyOutcome::WindowUpdated { credit: WindowCredit::new(0) })
            }
            InboundFrame::WindowUpdate { delta } => {
                let credit = self.apply_window_update(stream_id, delta)?;
                Ok(FrameApplyOutcome::WindowUpdated { credit })
            }
            InboundFrame::Rst => {
                let transition = self.apply_transition(stream_id, StreamTransition::Reset)?;
                Ok(FrameApplyOutcome::StreamTransitioned { state: transition.next_state })
            }
            InboundFrame::Close => {
                let transition =
                    self.apply_transition(stream_id, StreamTransition::ReceiveClose)?;
                Ok(FrameApplyOutcome::StreamTransitioned { state: transition.next_state })
            }
        }
    }

    /// `n` sent bytes left the mux (handed to the transport): the stream's buffer shrinks.
    pub fn release_sent(&mut self, stream_id: StreamId, n: usize) {
        if let Some(ctx) = self.streams.get_mut(&stream_id) {
            let sent_part = ctx.buffered_bytes.saturating_sub(ctx.recv_unread);
            ctx.buffered_bytes -= n.min(sent_part);
        }
    }

    /// The reader consumed `n` received bytes of the stream; returns how many were released.
    pub fn release_received(&mut self, stream_id: StreamId, n: usize) -> usize {
        let Some(ctx) = self.streams.get_mut(&stream_id) else {
            return 0;
        };
        let n = n.min(ctx.recv_unread);
        ctx.recv_unread -= n;
        ctx.buffered_bytes = ctx.buffered_bytes.saturating_sub(n);
        self.recv_unread_total = self.recv_unread_total.saturating_sub(n);
        n
    }

    /// Removes a finished (Closed or Reset) stream so its id, name and slot can be reused.
    pub fn remove_stream(&mut self, stream_id: StreamId) -> Result<(), MuxReject> {
        let ctx = self
            .streams
            .get(&stream_id)
            .ok_or_else(|| MuxReject::new(REJECT_UNKNOWN_STREAM_FRAME))?;
        if !matches!(ctx.state, StreamState::Closed | StreamState::Reset) {
            return Err(MuxReject::new(REJECT_INVALID_STREAM_STATE_TRANSITION));
        }
        self.recv_unread_total = self.recv_unread_total.saturating_sub(ctx.recv_unread);
        self.streams.remove(&stream_id);
        self.scheduler.forget(stream_id);
        Ok(())
    }

    #[must_use]
    pub fn dequeue_next_stream(&mut self) -> Option<StreamId> {
        self.scheduler.dequeue_next()
    }

    pub fn stream_state(&self, stream_id: StreamId) -> Option<StreamState> {
        self.streams.get(&stream_id).map(|ctx| ctx.state)
    }

    pub fn stream_priority(&self, stream_id: StreamId) -> Option<PriorityClass> {
        self.streams.get(&stream_id).map(|ctx| ctx.priority)
    }

    pub fn stream_buffered_bytes(&self, stream_id: StreamId) -> Option<usize> {
        self.streams.get(&stream_id).map(|ctx| ctx.buffered_bytes)
    }

    /// Credit left in the session pool (send side).
    pub fn session_credit(&self) -> WindowCredit {
        WindowCredit::new(self.session_credit)
    }

    /// Unread received bytes over all streams (receive side).
    pub fn received_unread(&self) -> usize {
        self.recv_unread_total
    }

    fn stream_mut(&mut self, stream_id: StreamId) -> Result<&mut StreamContext, MuxReject> {
        self.streams.get_mut(&stream_id).ok_or_else(|| MuxReject::new(REJECT_UNKNOWN_STREAM_FRAME))
    }

    fn require_authenticated(&self) -> Result<(), MuxReject> {
        if self.authenticated {
            Ok(())
        } else {
            Err(MuxReject::new(REJECT_UNAUTHENTICATED_SESSION))
        }
    }
}
