// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: Host contract tests for deterministic mux rejects and bounded behavior
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Stable
//! TEST_COVERAGE: 12 tests
//!
//! TEST_SCOPE:
//!   - deterministic reject labels
//!   - bounded flow-control and backpressure behavior (per stream and the 64 KiB session pool)
//!   - scheduler starvation bounds
//!
//! TEST_SCENARIOS:
//!   - test_reject_mux_frame_oversize(): reject oversize outbound frames
//!   - test_reject_invalid_stream_state_transition(): reject illegal state transitions
//!   - test_reject_window_credit_overflow_or_underflow(): reject credit overflow and underflow
//!   - test_reject_unknown_stream_frame(): reject data for unknown stream id
//!   - test_reject_unauthenticated_session(): fail-closed when session is unauthenticated
//!   - test_reject_inbound_data_over_session_window(): receiver caps unread bytes at 64 KiB per session
//!   - backpressure_returns_would_block_when_credit_exhausted(): enforce bounded send budget
//!   - session_credit_pool_bounds_all_streams(): the sum over streams never passes 64 KiB in flight
//!   - scheduler_enforces_bounded_starvation(): release lower priority stream within budget
//!   - scheduler_prevents_low_priority_starvation_with_mixed_classes(): avoid starvation across mixed lower classes
//!   - stream_name_rejects_empty_and_oversized_values(): reject invalid stream naming inputs
//!   - duplicate_stream_name_rejects_endpoint_open(): reject duplicate local stream name registration
//!
//! ADR: docs/adr/0005-dsoftbus-architecture.md

#![cfg(nexus_env = "host")]

use dsoftbus::{
    apply_stream_transition, apply_window_delta, InboundFrame, MuxHostEndpoint, MuxSessionState,
    PriorityClass, PriorityScheduler, SendBudgetOutcome, StreamId, StreamName, StreamState,
    StreamTransition, WindowCredit, HIGH_PRIORITY_BURST_LIMIT, MAX_FRAME_PAYLOAD_BYTES,
    MAX_SESSION_CREDIT, REJECT_DUPLICATE_STREAM_NAME, REJECT_FRAME_OVERSIZE,
    REJECT_INVALID_STREAM_NAME, REJECT_INVALID_STREAM_STATE_TRANSITION,
    REJECT_UNAUTHENTICATED_SESSION, REJECT_UNKNOWN_STREAM_FRAME,
    REJECT_WINDOW_CREDIT_OVERFLOW_OR_UNDERFLOW,
};

fn stream_id(raw: u32) -> StreamId {
    StreamId::new(raw).expect("stream id")
}

fn priority(raw: u8) -> PriorityClass {
    PriorityClass::new(raw).expect("priority class")
}

fn stream_name(raw: &str) -> StreamName {
    StreamName::new(raw).expect("stream name")
}

#[test]
fn test_reject_mux_frame_oversize() {
    let mut session = MuxSessionState::new_authenticated();
    session
        .open_stream(stream_id(1), priority(0), WindowCredit::new(u32::MAX))
        .expect("open stream");

    let err = session
        .send_data(stream_id(1), MAX_FRAME_PAYLOAD_BYTES + 1)
        .expect_err("oversize must reject");
    assert_eq!(err.label(), REJECT_FRAME_OVERSIZE);
}

#[test]
fn test_reject_invalid_stream_state_transition() {
    let err = apply_stream_transition(StreamState::Closed, StreamTransition::SendClose)
        .expect_err("invalid transition must reject");
    assert_eq!(err.label(), REJECT_INVALID_STREAM_STATE_TRANSITION);
}

#[test]
fn test_reject_window_credit_overflow_or_underflow() {
    let underflow =
        apply_window_delta(WindowCredit::new(0), -1).expect_err("underflow must reject");
    assert_eq!(underflow.label(), REJECT_WINDOW_CREDIT_OVERFLOW_OR_UNDERFLOW);

    let overflow =
        apply_window_delta(WindowCredit::new(u32::MAX), 1).expect_err("overflow must reject");
    assert_eq!(overflow.label(), REJECT_WINDOW_CREDIT_OVERFLOW_OR_UNDERFLOW);
}

#[test]
fn test_reject_unknown_stream_frame() {
    let mut session = MuxSessionState::new_authenticated();
    session.open_stream(stream_id(1), priority(0), WindowCredit::new(64)).expect("open stream");

    let err = session.send_data(stream_id(42), 4).expect_err("unknown stream must reject");
    assert_eq!(err.label(), REJECT_UNKNOWN_STREAM_FRAME);
}

#[test]
fn test_reject_unauthenticated_session() {
    let mut session = MuxSessionState::new_unauthenticated();
    let err = session
        .open_stream(stream_id(1), priority(0), WindowCredit::new(64))
        .expect_err("unauthenticated session must reject stream open");
    assert_eq!(err.label(), REJECT_UNAUTHENTICATED_SESSION);
}

#[test]
fn backpressure_returns_would_block_when_credit_exhausted() {
    let mut session = MuxSessionState::new_authenticated();
    session.open_stream(stream_id(1), priority(0), WindowCredit::new(4)).expect("open stream");

    let outcome = session.send_data(stream_id(1), 8).expect("backpressure should not reject");
    assert_eq!(outcome, SendBudgetOutcome::WouldBlock { remaining_credit: WindowCredit::new(4) });
}

#[test]
fn session_credit_pool_bounds_all_streams() {
    let half = MAX_FRAME_PAYLOAD_BYTES;
    assert_eq!(2 * half, MAX_SESSION_CREDIT as usize);
    let mut session = MuxSessionState::new_authenticated();
    let (a, b) = (stream_id(1), stream_id(2));
    session.open_stream(a, priority(0), WindowCredit::new(64 * 1024)).expect("open a");
    session.open_stream(b, priority(1), WindowCredit::new(64 * 1024)).expect("open b");

    assert!(matches!(session.send_data(a, half), Ok(SendBudgetOutcome::Sent { .. })));
    assert!(matches!(session.send_data(b, half), Ok(SendBudgetOutcome::Sent { .. })));
    // Stream a still holds 32 KiB of its own credit, but the session pool is spent.
    assert_eq!(session.session_credit(), WindowCredit::new(0));
    let blocked = session.send_data(a, 1).expect("pool backpressure is not a reject");
    assert_eq!(
        blocked,
        SendBudgetOutcome::WouldBlock { remaining_credit: WindowCredit::new(32 * 1024) }
    );

    // The receiver read 4 KiB of b and returned it: the pool refills by exactly that much.
    let _ = session
        .apply_inbound_frame(b, priority(1), InboundFrame::WindowUpdate { delta: 4096 })
        .expect("window update");
    assert_eq!(session.session_credit(), WindowCredit::new(4096));
    assert!(matches!(session.send_data(a, 4096), Ok(SendBudgetOutcome::Sent { .. })));
    // A return beyond what was sent saturates at the session cap.
    let _ = session
        .apply_inbound_frame(a, priority(0), InboundFrame::WindowUpdate { delta: 1 << 20 })
        .expect("window update");
    assert_eq!(session.session_credit(), WindowCredit::new(MAX_SESSION_CREDIT));
}

#[test]
fn test_reject_inbound_data_over_session_window() {
    let mut session = MuxSessionState::new_authenticated();
    let (a, b, c) = (stream_id(1), stream_id(2), stream_id(3));
    for (sid, pri) in [(a, 0), (b, 1), (c, 2)] {
        let _ = session.apply_inbound_frame(sid, priority(pri), InboundFrame::Open).expect("open");
    }
    let full = InboundFrame::Data { payload_len: MAX_FRAME_PAYLOAD_BYTES };
    let _ = session.apply_inbound_frame(a, priority(0), full).expect("first 32 KiB");
    let _ = session.apply_inbound_frame(b, priority(1), full).expect("second 32 KiB");
    assert_eq!(session.received_unread(), MAX_SESSION_CREDIT as usize);
    let err = session
        .apply_inbound_frame(c, priority(2), InboundFrame::Data { payload_len: 1 })
        .expect_err("a 64 KiB + 1 unread session must reject");
    assert_eq!(err.label(), REJECT_WINDOW_CREDIT_OVERFLOW_OR_UNDERFLOW);
    assert_eq!(session.stream_buffered_bytes(c), Some(0), "the refused frame left no bytes");

    // Reading frees the window again.
    assert_eq!(session.release_received(a, 1024), 1024);
    let _ = session
        .apply_inbound_frame(c, priority(2), InboundFrame::Data { payload_len: 1024 })
        .expect("room after the read");
}

#[test]
fn scheduler_enforces_bounded_starvation() {
    let mut scheduler = PriorityScheduler::new();
    let high = stream_id(1);
    let low = stream_id(2);

    scheduler.enqueue(priority(0), high);
    scheduler.enqueue(priority(1), low);

    // Keep high-priority work continuously available to prove the starvation bound.
    for step in 0..=HIGH_PRIORITY_BURST_LIMIT {
        let next = scheduler.dequeue_next().expect("dequeue");
        if next == low {
            return;
        }
        assert_eq!(next, high, "only high-priority stream expected before low stream release");
        scheduler.enqueue(priority(0), high);
        assert!(
            step < HIGH_PRIORITY_BURST_LIMIT,
            "low-priority stream must be released by starvation budget"
        );
    }

    panic!("low-priority stream was starved past the configured burst budget");
}

#[test]
fn scheduler_prevents_low_priority_starvation_with_mixed_classes() {
    let mut scheduler = PriorityScheduler::new();
    let high = stream_id(11);
    let medium = stream_id(12);
    let low = stream_id(13);

    scheduler.enqueue(priority(0), high);
    scheduler.enqueue(priority(2), medium);
    scheduler.enqueue(priority(7), low);

    let mut low_seen = false;
    let bound = ((HIGH_PRIORITY_BURST_LIMIT as usize) + 1) * 2;
    for _step in 0..=bound {
        let next = scheduler.dequeue_next().expect("dequeue");
        if next == high {
            scheduler.enqueue(priority(0), high);
        } else if next == medium {
            scheduler.enqueue(priority(2), medium);
        } else if next == low {
            low_seen = true;
            break;
        }
    }

    assert!(
        low_seen,
        "low-priority stream must be released under sustained mixed-priority pressure"
    );
}

#[test]
fn stream_name_rejects_empty_and_oversized_values() {
    let empty = StreamName::new("").expect_err("empty stream name must reject");
    assert_eq!(empty.label(), REJECT_INVALID_STREAM_NAME);

    let oversized_raw = "a".repeat(StreamName::MAX_LEN + 1);
    let oversized = StreamName::new(oversized_raw).expect_err("oversized stream name must reject");
    assert_eq!(oversized.label(), REJECT_INVALID_STREAM_NAME);
}

#[test]
fn duplicate_stream_name_rejects_endpoint_open() {
    let mut endpoint = MuxHostEndpoint::new_authenticated();
    endpoint
        .open_stream(stream_id(20), priority(1), stream_name("rpc"), WindowCredit::new(64))
        .expect("first stream open");

    let err = endpoint
        .open_stream(stream_id(21), priority(1), stream_name("rpc"), WindowCredit::new(64))
        .expect_err("duplicate stream name must reject");
    assert_eq!(err.label(), REJECT_DUPLICATE_STREAM_NAME);
}
