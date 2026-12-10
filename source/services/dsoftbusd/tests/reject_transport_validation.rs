// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Rejection tests for dsoftbusd's socket waits on contract v2 (TASK-0370 P1). The v1
//! RPC frame checks (nonce, opcode, zero-length read) left with the v1 wire — framing and its
//! rejects are `nexus_net::wire`'s now; what dsoftbusd itself decides is which event ends which
//! wait and what a socket's levels say next.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Stable
//! TEST_COVERAGE: 7 tests
//!
//! TEST_SCOPE:
//!   - An edge of another socket or another kind never ends a wait (it stays queued)
//!   - The session's own end fails every wait; an address edge is recognised
//!   - Read/write/dial levels decide again / wait / over
//!   - Payload length boundary validation
//!
//! TEST_SCENARIOS:
//!   - test_reject_an_edge_of_another_socket(): an event naming another socket ends no wait
//!   - test_reject_an_edge_of_another_kind(): WRITABLE ends no read, READABLE no accept
//!   - test_session_end_ends_every_wait(): CLOSED on the session socket ends any wait
//!   - test_reject_oversized_udp_payload(): Oversized (>256 byte) UDP payloads are rejected
//!   - test_empty_read_waits_until_the_stream_is_over(): EOF/reset/error with nothing left = over
//!   - test_full_write_waits_for_a_lease(): no room = wait, shut/reset/error = over
//!   - test_dial_levels(): pending, connected, failed by status, reset or early FIN
//!
//! DEPENDENCIES:
//!   - ../src/os/netstack/rules.rs (via #[path])
//!
//! ADR: docs/adr/0005-dsoftbus-architecture.md
#[path = "../src/os/netstack/rules.rs"]
mod rules;

use nexus_net::layout::{event, tcp, Event, SESSION_SOCK};
use nexus_net::wire::status;

fn ev(kind: u8, sock: u32) -> Event {
    Event { kind, flags: 0, sock, a: 0, b: 0 }
}

#[test]
fn test_reject_an_edge_of_another_socket() {
    for kinds in [rules::READ_ENDS, rules::WRITE_ENDS, rules::DIAL_ENDS, rules::UDP_ENDS] {
        for kind in kinds {
            assert!(rules::ends(5, kinds, &ev(*kind, 5)));
            assert!(!rules::ends(5, kinds, &ev(*kind, 6)), "kind {kind} of socket 6");
        }
    }
    assert!(!rules::stale(5, event::READABLE, &ev(event::READABLE, 6)));
}

#[test]
fn test_reject_an_edge_of_another_kind() {
    assert!(!rules::ends(5, rules::READ_ENDS, &ev(event::WRITABLE, 5)));
    assert!(!rules::ends(5, rules::WRITE_ENDS, &ev(event::READABLE, 5)));
    assert!(!rules::ends(5, rules::ACCEPT_ENDS, &ev(event::READABLE, 5)));
    assert!(!rules::ends(5, rules::DIAL_ENDS, &ev(event::ACCEPTED, 5)));
    assert!(!rules::stale(5, event::READABLE, &ev(event::CLOSED, 5)), "a CLOSED is no stale edge");
    assert!(!rules::address_changed(&ev(event::ADDR, 5)), "ADDR names the session socket");
}

#[test]
fn test_session_end_ends_every_wait() {
    let gone = ev(event::CLOSED, SESSION_SOCK);
    assert!(rules::session_closed(&gone));
    for kinds in [rules::READ_ENDS, rules::WRITE_ENDS, rules::DIAL_ENDS, rules::ACCEPT_ENDS] {
        assert!(rules::ends(5, kinds, &gone));
    }
    assert!(rules::address_changed(&ev(event::ADDR, SESSION_SOCK)));
    assert!(
        !rules::session_closed(&ev(event::CLOSED, 5)),
        "a socket's CLOSED is not the session's"
    );
}

#[test]
fn test_reject_oversized_udp_payload() {
    assert!(rules::is_valid_udp_payload_len(rules::UDP_PAYLOAD_MAX));
    assert!(!rules::is_valid_udp_payload_len(rules::UDP_PAYLOAD_MAX + 1));
    assert!(rules::is_valid_udp_payload_len(0));
}

#[test]
fn test_empty_read_waits_until_the_stream_is_over() {
    use rules::Next;
    assert_eq!(rules::after_empty_read(tcp::ESTABLISHED, 0, 0), Next::Wait);
    assert_eq!(rules::after_empty_read(tcp::ESTABLISHED, 0, 3), Next::Again);
    // Bytes that arrived with the FIN are read before the stream counts as over.
    assert_eq!(rules::after_empty_read(tcp::ESTABLISHED | tcp::RX_EOF, 0, 3), Next::Again);
    assert_eq!(rules::after_empty_read(tcp::ESTABLISHED | tcp::RX_EOF, 0, 0), Next::Over);
    assert_eq!(rules::after_empty_read(tcp::RESET, 0, 0), Next::Over);
    assert_eq!(rules::after_empty_read(tcp::ESTABLISHED, status::IO, 0), Next::Over);
}

#[test]
fn test_full_write_waits_for_a_lease() {
    use rules::Next;
    assert_eq!(rules::after_full_write(tcp::ESTABLISHED, 0, false), Next::Wait);
    assert_eq!(rules::after_full_write(tcp::ESTABLISHED, 0, true), Next::Again);
    assert_eq!(rules::after_full_write(tcp::ESTABLISHED | tcp::TX_SHUT, 0, true), Next::Over);
    assert_eq!(rules::after_full_write(tcp::RESET, 0, false), Next::Over);
    assert_eq!(rules::after_full_write(tcp::ESTABLISHED, status::TIMED_OUT, true), Next::Over);
}

#[test]
fn test_dial_levels() {
    use rules::Dial;
    assert_eq!(rules::dial_state(0, 0), Dial::Pending);
    assert_eq!(rules::dial_state(tcp::ESTABLISHED, 0), Dial::Connected);
    assert_eq!(rules::dial_state(0, status::TIMED_OUT), Dial::Failed(status::TIMED_OUT));
    assert_eq!(rules::dial_state(0, status::DENY), Dial::Failed(status::DENY));
    assert_eq!(rules::dial_state(tcp::RESET, 0), Dial::Failed(status::IO));
    assert_eq!(rules::dial_state(tcp::RX_EOF, 0), Dial::Failed(status::IO));
    // An error level wins over a stale ESTABLISHED.
    assert_eq!(rules::dial_state(tcp::ESTABLISHED, status::IO), Dial::Failed(status::IO));
}
