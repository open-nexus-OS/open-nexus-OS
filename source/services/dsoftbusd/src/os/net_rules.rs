// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The pure rules of dsoftbusd's socket events (socket contract v2, RFC-0105 §2): which
//! event of the netstackd session wakes which part of the one loop — the interface's address,
//! the discovery socket, the session socket, or the session's own end — and the bus's datagram
//! bound. Nothing here waits: the loop's drained hook classifies every queued event and acts.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/reject_transport_validation.rs` (host, via #[path])
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use nexus_net::layout::{event, Event, SESSION_SOCK};

/// The bus's datagram bound: a QUIC-v2 datagram or an NXSB announce (RFC-0128 §3).
pub(crate) const UDP_PAYLOAD_MAX: usize = 1200;

/// What one queued event asks of the loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wake {
    /// The interface's address level moved (`IF_INFO` is read again).
    Address,
    /// The discovery socket holds datagrams (or failed).
    Discovery,
    /// The session socket holds datagrams (or failed).
    Session,
    /// netstackd ended the session: no data plane from here on.
    SessionEnded,
    /// Nothing the bus acts on (another socket's edge, another kind).
    Other,
}

/// Classifies `e` for the bus whose discovery and session sockets are `discovery` / `session`.
pub(crate) fn classify(e: &Event, discovery: Option<u32>, session: Option<u32>) -> Wake {
    if e.sock == SESSION_SOCK {
        return match e.kind {
            event::CLOSED => Wake::SessionEnded,
            event::ADDR => Wake::Address,
            _ => Wake::Other,
        };
    }
    if !matches!(e.kind, event::READABLE | event::ERROR) {
        return Wake::Other;
    }
    if discovery == Some(e.sock) {
        Wake::Discovery
    } else if session == Some(e.sock) {
        Wake::Session
    } else {
        Wake::Other
    }
}

/// A datagram the bus may send or take: 1..=1200 bytes.
pub(crate) fn is_valid_udp_payload_len(len: usize) -> bool {
    len > 0 && len <= UDP_PAYLOAD_MAX
}
