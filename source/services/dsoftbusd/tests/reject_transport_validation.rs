// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Rejection tests for dsoftbusd's socket events on contract v2 (RFC-0105 §2,
//! RFC-0128 D2.1c): which queued event wakes which part of the one loop, and the bus's
//! datagram bound. An edge of another socket or another kind wakes nothing.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Stable
//! TEST_COVERAGE: 5 tests
//!
//! TEST_SCOPE:
//!   - Address and session-end edges of the session socket
//!   - READABLE/ERROR edges of the discovery and session sockets
//!   - Edges of other sockets and kinds are ignored
//!   - Datagram length bound (1..=1200)
//!
//! TEST_SCENARIOS:
//!   - test_session_socket_edges(): ADDR → Address, CLOSED → SessionEnded, others ignored
//!   - test_socket_edges_wake_their_reader(): READABLE/ERROR of each bus socket
//!   - test_reject_an_edge_of_another_socket(): a foreign socket's READABLE wakes nothing
//!   - test_reject_an_edge_of_another_kind(): WRITABLE/CONNECTED/ACCEPTED wake nothing
//!   - test_reject_oversized_or_empty_datagram(): 0 and 1201 bytes are refused
//!
//! DEPENDENCIES:
//!   - ../src/os/net_rules.rs (via #[path])
//!
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md
#[path = "../src/os/net_rules.rs"]
mod net_rules;

use net_rules::{classify, is_valid_udp_payload_len, Wake, UDP_PAYLOAD_MAX};
use nexus_net::layout::{event, Event, SESSION_SOCK};

const DISC: u32 = 3;
const SESS: u32 = 4;

fn ev(kind: u8, sock: u32) -> Event {
    Event { kind, flags: 0, sock, a: 0, b: 0 }
}

fn wake(kind: u8, sock: u32) -> Wake {
    classify(&ev(kind, sock), Some(DISC), Some(SESS))
}

#[test]
fn test_session_socket_edges() {
    assert_eq!(wake(event::ADDR, SESSION_SOCK), Wake::Address);
    assert_eq!(wake(event::CLOSED, SESSION_SOCK), Wake::SessionEnded);
    assert_eq!(wake(event::READABLE, SESSION_SOCK), Wake::Other);
    // An ADDR or CLOSED naming a socket is not the session's.
    assert_eq!(wake(event::ADDR, SESS), Wake::Other);
    assert_eq!(wake(event::CLOSED, SESS), Wake::Other);
}

#[test]
fn test_socket_edges_wake_their_reader() {
    for kind in [event::READABLE, event::ERROR] {
        assert_eq!(wake(kind, DISC), Wake::Discovery);
        assert_eq!(wake(kind, SESS), Wake::Session);
    }
    // Before the sockets exist nothing but the session socket's edges counts.
    assert_eq!(classify(&ev(event::READABLE, DISC), None, None), Wake::Other);
}

#[test]
fn test_reject_an_edge_of_another_socket() {
    for sock in [0, 1, 5, 99] {
        assert_eq!(wake(event::READABLE, sock), Wake::Other, "socket {sock}");
    }
}

#[test]
fn test_reject_an_edge_of_another_kind() {
    for kind in [event::WRITABLE, event::CONNECTED, event::ACCEPTED, event::CLOSED] {
        assert_eq!(wake(kind, DISC), Wake::Other, "kind {kind}");
        assert_eq!(wake(kind, SESS), Wake::Other, "kind {kind}");
    }
}

#[test]
fn test_reject_oversized_or_empty_datagram() {
    assert!(is_valid_udp_payload_len(1));
    assert!(is_valid_udp_payload_len(UDP_PAYLOAD_MAX));
    assert!(!is_valid_udp_payload_len(0));
    assert!(!is_valid_udp_payload_len(UDP_PAYLOAD_MAX + 1));
    assert_eq!(UDP_PAYLOAD_MAX, 1200, "the bus's PMTU rule (RFC-0128 §3)");
}
