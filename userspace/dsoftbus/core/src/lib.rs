// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: no_std + alloc DSoftBus core crate (RFC-0128): transport-neutral contracts, the mux (bytes,
//! trace context, no keepalive), the sans-IO QUIC-v2 transport, the discovery/admission core, the trace
//! context and the obs paging codecs. Sans-IO throughout: time is an argument, timers are returned
//! deadlines, no clock, no sleep, no RNG.
//! OWNERS: @runtime
//! STATUS: Functional (TASK-0022 extraction seam; B3.9 host cores — the daemon wiring is CW5)
//! API_STABILITY: Unstable
//! TEST_COVERAGE: userspace/dsoftbus/tests/core_contract_rejects.rs + mux contract suites; userspace/dsoftbus/core/tests/{quic_v2_recovery,quic_v2_rejects,discovery_hardening,trace_ctx,obs_codec}.rs
//! ADR: docs/adr/0005-dsoftbus-architecture.md

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod core_contract;
pub mod diag;
pub mod discovery;
pub mod mux_v2;
pub mod obs;
pub mod trace_ctx;
pub mod transport;

pub use core_contract::{
    validate_payload_identity_spoof_vs_sender_service_id, validate_record_bounds,
    BorrowedFrameTransport, CoreReject, CorrelationNonce, CorrelationWindow, OwnedRecord,
    PayloadIdentityClaim, SenderServiceId, REJECT_INVALID_STATE_TRANSITION,
    REJECT_NONCE_MISMATCH_OR_STALE_REPLY, REJECT_OVERSIZE_FRAME_OR_RECORD,
    REJECT_PAYLOAD_IDENTITY_SPOOF_VS_SENDER_SERVICE_ID, REJECT_UNAUTHENTICATED_MESSAGE_PATH,
};
pub use mux_v2::*;
