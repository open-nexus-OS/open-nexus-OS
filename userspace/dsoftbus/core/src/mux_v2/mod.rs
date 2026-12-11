// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: Mux v2 — named, prioritized, credit-controlled streams over a session's one ordered QUIC-v2
//! stream (RFC-0060 + amendment 2026-12-10, RFC-0128 §6): typed domains, deterministic bounded rejects,
//! DATA carries the payload bytes, OPEN carries an optional trace context, no keepalive (liveness is the
//! transport's idle timeout). Split: `session` (the credit/state machine), `endpoint` (queues + bytes),
//! `wire` (the frame codec).
//! OWNERS: @runtime
//! STATUS: Functional (host contract and integration surfaces; the daemon wiring is CW5)
//! API_STABILITY: Unstable
//! TEST_COVERAGE: userspace/dsoftbus/tests/mux_contract_rejects_and_bounds.rs, userspace/dsoftbus/tests/mux_frame_state_keepalive_contract.rs, userspace/dsoftbus/tests/mux_open_accept_data_rst_integration.rs, userspace/dsoftbus/core/tests/trace_ctx.rs
//! ADR: docs/adr/0005-dsoftbus-architecture.md

mod endpoint;
mod session;
pub mod wire;

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

pub use endpoint::MuxHostEndpoint;
pub use session::MuxSessionState;

use crate::trace_ctx::TraceContext;

pub const MAX_STREAM_COUNT: usize = 128;
pub const MAX_FRAME_PAYLOAD_BYTES: usize = 32 * 1024;
pub const MAX_BUFFERED_BYTES_PER_STREAM: usize = 256 * 1024;
pub const DEFAULT_INITIAL_STREAM_CREDIT: u32 = 64 * 1024;
/// Session-wide credit (HTTP/2-style connection window): the bytes a sender may have sent and not yet
/// had returned by window updates, summed over all streams; also the receiver's cap on unread bytes.
/// Bound to the transport's receive window so the mux never asks the transport to hold more.
pub const MAX_SESSION_CREDIT: u32 = 64 * 1024;
pub const HIGH_PRIORITY_BURST_LIMIT: u8 = 8;

const _: () = assert!(MAX_SESSION_CREDIT as usize <= crate::transport::RECV_WINDOW);
const _: () = assert!(DEFAULT_INITIAL_STREAM_CREDIT <= MAX_SESSION_CREDIT);
const _: () = assert!(MAX_FRAME_PAYLOAD_BYTES <= MAX_SESSION_CREDIT as usize);
const _: () = assert!(MAX_FRAME_PAYLOAD_BYTES <= u16::MAX as usize);
const _: () = assert!(MAX_SESSION_CREDIT as usize <= MAX_BUFFERED_BYTES_PER_STREAM);

pub const REJECT_FRAME_OVERSIZE: &str = "mux.reject.frame_oversize";
pub const REJECT_INVALID_STREAM_STATE_TRANSITION: &str =
    "mux.reject.invalid_stream_state_transition";
pub const REJECT_WINDOW_CREDIT_OVERFLOW_OR_UNDERFLOW: &str =
    "mux.reject.window_credit_overflow_or_underflow";
pub const REJECT_UNKNOWN_STREAM_FRAME: &str = "mux.reject.unknown_stream_frame";
pub const REJECT_UNAUTHENTICATED_SESSION: &str = "mux.reject.unauthenticated_session";
pub const REJECT_STREAM_LIMIT_EXCEEDED: &str = "mux.reject.stream_limit_exceeded";
pub const REJECT_DUPLICATE_STREAM_NAME: &str = "mux.reject.duplicate_stream_name";
pub const REJECT_INVALID_STREAM_NAME: &str = "mux.reject.invalid_stream_name";
/// A context TLV with a bad length (or a malformed TLV area) on OPEN: the stream resets.
pub const REJECT_BAD_CONTEXT: &str = "mux.reject.bad_context";
/// A TLV on any frame but OPEN: the stream resets.
pub const REJECT_CONTEXT_ON_NON_OPEN: &str = "mux.reject.context_on_non_open";
/// A frame header the codec cannot frame (unknown kind, stream 0, priority > 7, TLV area too long)
/// or a body of the wrong shape.
pub const REJECT_MALFORMED_FRAME: &str = "mux.reject.malformed_frame";

/// Why a stream was reset (RFC-0128 §6, D2.23): one byte in the RST body; an empty body is
/// `UNSPECIFIED`. A code above `MAX` decodes as `UNSPECIFIED` (bounded, never trusted further).
pub mod rst_reason {
    pub const UNSPECIFIED: u8 = 0;
    /// The codec or the state machine refused a frame of the stream.
    pub const PROTOCOL: u8 = 1;
    /// The remote principal lacks the stream's right at the policy authority.
    pub const ACL: u8 = 2;
    /// The principal's request bucket is empty.
    pub const RATE_LIMIT: u8 = 3;
    /// The serving side has no room for the request (handles, pending calls).
    pub const BUSY: u8 = 4;
    /// The local service behind the stream did not answer.
    pub const UNAVAILABLE: u8 = 5;
    /// No service of the stream's name.
    pub const UNKNOWN_SERVICE: u8 = 6;
    /// The largest defined code.
    pub const MAX: u8 = UNKNOWN_SERVICE;

    /// The label a line prints for `reason` (ids and labels only, never payload).
    #[must_use]
    pub const fn label(reason: u8) -> &'static str {
        match reason {
            PROTOCOL => "protocol",
            ACL => "acl",
            RATE_LIMIT => "rate_limit",
            BUSY => "busy",
            UNAVAILABLE => "unavailable",
            UNKNOWN_SERVICE => "unknown_service",
            _ => "unspecified",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct StreamId(u32);

impl StreamId {
    pub fn new(raw: u32) -> Option<Self> {
        if raw == 0 {
            None
        } else {
            Some(Self(raw))
        }
    }

    pub const fn get(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct PriorityClass(u8);

impl PriorityClass {
    pub const HIGHEST: u8 = 0;
    pub const LOWEST: u8 = 7;

    pub fn new(raw: u8) -> Option<Self> {
        if raw <= Self::LOWEST {
            Some(Self(raw))
        } else {
            None
        }
    }

    pub const fn get(self) -> u8 {
        self.0
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct StreamName(String);

impl StreamName {
    pub const MAX_LEN: usize = 64;

    pub fn new(raw: impl Into<String>) -> Result<Self, MuxReject> {
        let value = raw.into();
        if value.is_empty() || value.len() > Self::MAX_LEN {
            return Err(MuxReject::new(REJECT_INVALID_STREAM_NAME));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WindowCredit(u32);

impl WindowCredit {
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    pub const fn as_u32(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MuxReject {
    label: &'static str,
}

impl MuxReject {
    const fn new(label: &'static str) -> Self {
        Self { label }
    }

    pub const fn label(self) -> &'static str {
        self.label
    }
}

impl fmt::Display for MuxReject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.label)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamState {
    Open,
    HalfClosedLocal,
    HalfClosedRemote,
    Closed,
    Reset,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StreamTransition {
    SendClose,
    ReceiveClose,
    Reset,
}

#[must_use]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransitionOutcome {
    pub next_state: StreamState,
}

#[must_use]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SendBudgetOutcome {
    Sent { remaining_credit: WindowCredit },
    WouldBlock { remaining_credit: WindowCredit },
}

/// The accounting view of an inbound frame (bytes are the endpoint's; the state machine sees lengths).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InboundFrame {
    Open,
    OpenAck,
    Data { payload_len: usize },
    WindowUpdate { delta: i64 },
    Rst,
    Close,
}

#[must_use]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameApplyOutcome {
    StreamOpened { state: StreamState },
    OpenAcked { state: StreamState },
    DataAccepted { buffered_bytes: usize, remaining_credit: WindowCredit },
    WindowUpdated { credit: WindowCredit },
    StreamTransitioned { state: StreamState },
}

/// One mux frame as the endpoint queues and ingests it; [`wire`] maps it to bytes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MuxWireEvent {
    Open {
        stream_id: StreamId,
        priority: PriorityClass,
        name: StreamName,
        /// The optional trace context (RFC-0128 §6); only OPEN may carry one.
        context: Option<TraceContext>,
    },
    OpenAck {
        stream_id: StreamId,
        priority: PriorityClass,
    },
    Data {
        stream_id: StreamId,
        priority: PriorityClass,
        /// The payload bytes, at most [`MAX_FRAME_PAYLOAD_BYTES`].
        payload: Vec<u8>,
    },
    WindowUpdate {
        stream_id: StreamId,
        priority: PriorityClass,
        delta: i64,
    },
    Rst {
        stream_id: StreamId,
        priority: PriorityClass,
    },
    /// RST carrying an explicit reason (`rst_reason`, 1..=MAX); `Rst` is the reason-less form.
    RstWithReason {
        stream_id: StreamId,
        priority: PriorityClass,
        reason: u8,
    },
    Close {
        stream_id: StreamId,
        priority: PriorityClass,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AcceptedStream {
    pub stream_id: StreamId,
    pub priority: PriorityClass,
    pub name: StreamName,
    /// The context the opener sent (None: absent, or an unknown version that was ignored).
    pub context: Option<TraceContext>,
}

#[derive(Debug)]
pub struct PriorityScheduler {
    queues: [VecDeque<StreamId>; 8],
    consecutive_high_priority: u8,
    lower_priority_cursor: usize,
}

impl Default for PriorityScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl PriorityScheduler {
    pub fn new() -> Self {
        Self {
            queues: core::array::from_fn(|_| VecDeque::new()),
            consecutive_high_priority: 0,
            lower_priority_cursor: 1,
        }
    }

    pub fn enqueue(&mut self, priority: PriorityClass, stream_id: StreamId) {
        self.queues[priority.get() as usize].push_back(stream_id);
    }

    #[must_use]
    pub fn dequeue_next(&mut self) -> Option<StreamId> {
        if self.queues[0].is_empty() {
            self.consecutive_high_priority = 0;
            return self.dequeue_from_lower_priorities();
        }

        let lower_pending = self.queues[1..].iter().any(|q| !q.is_empty());
        if lower_pending && self.consecutive_high_priority >= HIGH_PRIORITY_BURST_LIMIT {
            self.consecutive_high_priority = 0;
            if let Some(id) = self.dequeue_from_lower_priorities() {
                return Some(id);
            }
        }

        let id = self.queues[0].pop_front()?;
        self.consecutive_high_priority = self.consecutive_high_priority.saturating_add(1);
        Some(id)
    }

    /// Forgets every queued entry of `stream_id` (the stream was released).
    pub fn forget(&mut self, stream_id: StreamId) {
        for q in &mut self.queues {
            q.retain(|id| *id != stream_id);
        }
    }

    fn dequeue_from_lower_priorities(&mut self) -> Option<StreamId> {
        let lower_count = self.queues.len() - 1;
        for offset in 0..lower_count {
            let idx = 1 + ((self.lower_priority_cursor - 1 + offset) % lower_count);
            if let Some(id) = self.queues[idx].pop_front() {
                self.lower_priority_cursor = if idx + 1 >= self.queues.len() { 1 } else { idx + 1 };
                return Some(id);
            }
        }
        None
    }
}

pub fn validate_frame_payload_len(payload_len: usize, max_payload: usize) -> Result<(), MuxReject> {
    if payload_len > max_payload {
        Err(MuxReject::new(REJECT_FRAME_OVERSIZE))
    } else {
        Ok(())
    }
}

pub fn apply_window_delta(current: WindowCredit, delta: i64) -> Result<WindowCredit, MuxReject> {
    let overflow = || MuxReject::new(REJECT_WINDOW_CREDIT_OVERFLOW_OR_UNDERFLOW);
    if delta >= 0 {
        let add = u32::try_from(delta).map_err(|_| overflow())?;
        let next = current.as_u32().checked_add(add).ok_or_else(overflow)?;
        Ok(WindowCredit::new(next))
    } else {
        let debit = u32::try_from(delta.unsigned_abs()).map_err(|_| overflow())?;
        let next = current.as_u32().checked_sub(debit).ok_or_else(overflow)?;
        Ok(WindowCredit::new(next))
    }
}

pub fn apply_stream_transition(
    state: StreamState,
    transition: StreamTransition,
) -> Result<TransitionOutcome, MuxReject> {
    let next_state = match (state, transition) {
        (StreamState::Open, StreamTransition::SendClose) => StreamState::HalfClosedLocal,
        (StreamState::Open, StreamTransition::ReceiveClose) => StreamState::HalfClosedRemote,
        (StreamState::HalfClosedLocal, StreamTransition::ReceiveClose) => StreamState::Closed,
        (StreamState::HalfClosedRemote, StreamTransition::SendClose) => StreamState::Closed,
        (
            StreamState::Open | StreamState::HalfClosedLocal | StreamState::HalfClosedRemote,
            StreamTransition::Reset,
        ) => StreamState::Reset,
        (StreamState::Reset, StreamTransition::Reset) => StreamState::Reset,
        _ => return Err(MuxReject::new(REJECT_INVALID_STREAM_STATE_TRANSITION)),
    };
    Ok(TransitionOutcome { next_state })
}
