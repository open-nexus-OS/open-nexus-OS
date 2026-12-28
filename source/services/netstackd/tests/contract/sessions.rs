// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: sessions of socket contract v2 (RFC-0105 §2 "Session"): who may open one, that a
//! request reaches only the sender's own session and a handle only that session's own socket,
//! and the bounds (4 per identity, 32 in all, 64 sockets, the longest idle gives way).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: 11 tests, 6 of them rejects

use nexus_abi::shared_mem::SharedMem;
use nexus_net::layout::{event, SESSION_SOCK};
use nexus_net::wire::{self, status, PingBody, WireAddr};

use crate::common::{call, frame, grant, open, open_raw, settle, stack, SESSION};
use netstackd::Incoming;

const A: u64 = 0xA11CE;
const B: u64 = 0xB0B;

fn lo(port: u16) -> WireAddr {
    WireAddr { ip: [127, 0, 0, 1], port }
}

#[test]
fn open_answers_on_the_event_endpoint_and_marks_the_facade_up_once() {
    let mut stack = stack();
    assert!(!stack.sys().has_line("netstackd: facade up"), "not before an OPEN was served");
    let _first = open(&mut stack, A, 1, 100);
    assert!(stack.sys().has_line("netstackd: facade up"));
    let _second = open(&mut stack, A, 2, 101);
    assert_eq!(stack.sys().lines_starting("netstackd: facade up"), 1);
    assert_eq!(stack.sessions(), 2);
}

#[test]
fn test_reject_open_without_event_endpoint() {
    let mut stack = stack();
    assert!(open_raw(&mut stack, A, 1, None).is_none(), "nothing to answer on");
    assert_eq!(stack.sessions(), 0);
    assert_eq!(stack.counters().open_refused, 1);
    assert!(!stack.sys().has_line("netstackd: facade up"), "no OPEN was served");
    // The number it asked for is nobody's session.
    assert_eq!(call(&mut stack, 0, A, 1, wire::OP_IF_INFO, &[]).status, status::NOT_FOUND);
}

#[test]
fn test_reject_open_from_an_unattributed_sender() {
    let mut stack = stack();
    let (answer, object) = open_raw(&mut stack, 0, 1, Some(100)).expect("told why");
    assert_eq!(answer.status, status::DENY);
    assert!(object.is_none(), "no session object without a session");
    assert_eq!(stack.sessions(), 0);
    assert_eq!(stack.sys().closed, vec![100], "the endpoint is closed");
}

#[test]
fn test_reject_a_session_number_of_another_client() {
    let mut stack = stack();
    let alice = open(&mut stack, A, 1, 100);
    // Bob names Alice's number: with HIS identity it is no session at all.
    assert_eq!(call(&mut stack, 0, B, 1, wire::OP_IF_INFO, &[]).status, status::NOT_FOUND);
    assert_eq!(call(&mut stack, 0, B, 1, wire::OP_CLOSE_SESSION, &[]).status, status::NOT_FOUND);
    assert_eq!(stack.counters().foreign_session, 2);
    assert_eq!(stack.sessions(), 1, "Alice's session stands");
    assert_eq!(alice.call(&mut stack, 0, wire::OP_IF_INFO, &[]).status, status::OK);
}

#[test]
fn test_reject_socket_handle_of_another_session() {
    let mut stack = stack();
    let alice = open(&mut stack, A, 1, 100);
    let alice_too = open(&mut stack, A, 2, 101);
    let bob = open(&mut stack, B, 1, 102);
    let bound = alice.bind(&mut stack, lo(5000));
    assert_eq!(bound.status, status::OK);
    let handle = bound.sock().to_le_bytes();
    // The handle is a place in Alice's session 1 — in any other session it names nothing,
    // another identity's or her own.
    assert_eq!(bob.call(&mut stack, 0, wire::OP_CLOSE, &handle).status, status::NOT_FOUND);
    assert_eq!(bob.call(&mut stack, 0, wire::OP_SHUTDOWN, &handle).status, status::NOT_FOUND);
    assert_eq!(bob.call(&mut stack, 0, wire::OP_TCP_ACCEPT, &handle).status, status::NOT_FOUND);
    assert_eq!(alice_too.call(&mut stack, 0, wire::OP_CLOSE, &handle).status, status::NOT_FOUND);
    assert_eq!(stack.counters().foreign_socket, 4);
    // Alice's socket is untouched: its port is still taken.
    assert_eq!(bob.bind(&mut stack, lo(5000)).status, status::ADDR_IN_USE);
    // Bob's own socket may carry the same handle value; closing it closes HIS.
    let bobs = bob.bind(&mut stack, lo(5001));
    assert_eq!(bobs.sock(), bound.sock(), "handles are per session");
    assert_eq!(bob.call(&mut stack, 0, wire::OP_CLOSE, &handle).status, status::OK);
    assert_eq!(bob.bind(&mut stack, lo(5000)).status, status::ADDR_IN_USE, "Alice's stands");
    assert_eq!(bob.bind(&mut stack, lo(5001)).status, status::OK, "Bob's was closed");
    // A closed handle is stale: the place's next socket has another generation.
    assert_eq!(alice.call(&mut stack, 0, wire::OP_CLOSE, &handle).status, status::OK);
    assert_eq!(alice.call(&mut stack, 0, wire::OP_CLOSE, &handle).status, status::NOT_FOUND);
    let again = alice.bind(&mut stack, lo(5000));
    assert_eq!(again.status, status::OK);
    assert_ne!(again.sock(), bound.sock());
}

#[test]
fn test_reject_kick_for_a_socket_of_another_session() {
    let mut stack = stack();
    // Alice holds four sessions; 2 is the one she used longest ago.
    let mut held: Vec<_> = (1..=4).map(|n| open(&mut stack, A, n, 100 + n)).collect();
    for n in [1, 3, 4] {
        assert_eq!(held[n - 1].call(&mut stack, 0, wire::OP_IF_INFO, &[]).status, status::OK);
    }
    // Bob kicks "session 2": a fire-and-forget frame, not his session.
    let kick = frame(wire::OP_KICK, 2, &[]);
    let outcome = stack.on_request(0, Incoming { sender: B, frame: &kick, cap: None });
    assert!(outcome.reply.is_none() && !outcome.cap_taken);
    assert_eq!(stack.counters().foreign_session, 1, "counted");
    // It changed nothing — not even how idle Alice's session 2 is: it still gives way first.
    let _fifth = open(&mut stack, A, 5, 105);
    let gone = held[1].events();
    assert!(gone.iter().any(|e| e.kind == event::CLOSED && e.sock == SESSION_SOCK));
    // Her own kick is hers: session 3 is refreshed, so 1 is the next to give way.
    let own = frame(wire::OP_KICK, 3, &[]);
    let _ = stack.on_request(0, Incoming { sender: A, frame: &own, cap: None });
    assert_eq!(stack.counters().foreign_session, 1);
    for n in [4, 5] {
        assert_eq!(call(&mut stack, 0, A, n, wire::OP_IF_INFO, &[]).status, status::OK);
    }
    let _sixth = open(&mut stack, A, 6, 106);
    assert!(held[0].events().iter().any(|e| e.kind == event::CLOSED && e.sock == SESSION_SOCK));
    assert!(held[2].events().iter().all(|e| e.kind != event::CLOSED));
}

#[test]
fn the_longest_idle_session_of_the_identity_gives_way_with_closed_on_the_session() {
    let mut stack = stack();
    let mut alice: Vec<_> = (1..=4).map(|n| open(&mut stack, A, n, 100 + n)).collect();
    let bob = open(&mut stack, B, 1, 200);
    assert_eq!(alice[1].bind(&mut stack, lo(6000)).status, status::OK);
    // Every session of Alice but 1 was used after it.
    for n in [2, 3, 4] {
        assert_eq!(alice[n - 1].call(&mut stack, 0, wire::OP_IF_INFO, &[]).status, status::OK);
    }
    assert!(alice[0].sleep(), "the client of session 1 sleeps on its ring");
    let _fifth = open(&mut stack, A, 5, 105);
    assert_eq!(stack.counters().evicted, 1);
    assert_eq!(stack.sessions(), 5, "four of Alice, one of Bob");
    let last = alice[0].events();
    assert_eq!(last.len(), 1);
    assert_eq!((last[0].kind, last[0].sock, last[0].a), (event::CLOSED, 0xFFFF_FFFF, 0));
    assert!(stack.sys().notified.contains(&101), "woken for its last event");
    assert!(stack.sys().closed.contains(&101), "then its endpoint is closed");
    assert_eq!(alice[0].call(&mut stack, 0, wire::OP_IF_INFO, &[]).status, status::NOT_FOUND);
    // Degraded, not refused — and never at another identity's cost.
    assert_eq!(bob.call(&mut stack, 0, wire::OP_IF_INFO, &[]).status, status::OK);
    assert_eq!(
        alice[1].bind(&mut stack, lo(6000)).status,
        status::ADDR_IN_USE,
        "2 kept its socket"
    );
}

#[test]
fn sessions_are_bounded_in_all_and_per_identity() {
    let mut stack = stack();
    for identity in 1..=8u64 {
        for number in 1..=4u32 {
            let cap = (identity * 10) as u32 + number;
            let _ = open(&mut stack, identity, number, cap);
        }
    }
    assert_eq!(stack.sessions(), 32);
    // A ninth identity displaces nobody: refused, told why, its endpoint closed.
    grant(&mut stack, 9, SESSION);
    let (answer, object) = open_raw(&mut stack, 9, 1, Some(999)).expect("told why");
    assert_eq!(answer.status, status::NO_BUFS);
    assert!(object.is_none());
    assert!(stack.sys().closed.contains(&999));
    assert_eq!(stack.sessions(), 32);
    // An identity at its bound gets its new session at its own oldest one's cost.
    let _ = open(&mut stack, 3, 5, 35);
    assert_eq!(stack.sessions(), 32);
    assert_eq!(stack.counters().evicted, 1);
    assert_eq!(call(&mut stack, 0, 3, 1, wire::OP_IF_INFO, &[]).status, status::NOT_FOUND);
    assert_eq!(call(&mut stack, 0, 4, 1, wire::OP_IF_INFO, &[]).status, status::OK);
}

#[test]
fn sockets_are_bounded_per_session() {
    let mut stack = stack();
    let alice = open(&mut stack, A, 1, 100);
    for port in 0..64u16 {
        assert_eq!(alice.bind(&mut stack, lo(7000 + port)).status, status::OK, "socket {port}");
    }
    assert_eq!(alice.bind(&mut stack, lo(7064)).status, status::NO_BUFS);
    // The bound is the session's: her second session has its own 64.
    let second = open(&mut stack, A, 2, 101);
    assert_eq!(second.bind(&mut stack, lo(7064)).status, status::OK);
}

#[test]
fn a_second_open_of_the_same_pair_replaces_the_session_and_its_sockets() {
    let mut stack = stack();
    let old = open(&mut stack, A, 1, 100);
    assert_eq!(old.bind(&mut stack, lo(5000)).status, status::OK);
    let new = open(&mut stack, A, 1, 101);
    assert_eq!(stack.sessions(), 1);
    assert!(stack.sys().closed.contains(&100), "the old endpoint is closed");
    assert_eq!(new.bind(&mut stack, lo(5000)).status, status::OK, "the old socket went with it");
}

#[test]
fn test_reject_a_broken_event_ring_closes_only_that_session() {
    let mut stack = stack();
    let alice = open(&mut stack, A, 1, 100);
    let bob = open(&mut stack, B, 1, 200);
    // Alice scribbles over her ring's header: her consumer index is out of every bound.
    for at in (0..192).step_by(4) {
        alice.mem.store32(at, 0xFFFF_FFF0);
    }
    for client in [&alice, &bob] {
        let ping = PingBody { ip: [127, 0, 0, 1], seq: 1, give_up_ms: 100 }.encode();
        assert_eq!(client.call(&mut stack, 0, wire::OP_PING, &ping).status, status::OK);
    }
    settle(&mut stack, 0);
    assert_eq!(stack.counters().sessions_broken, 1);
    assert_eq!(stack.sessions(), 1);
    assert!(stack.sys().closed.contains(&100));
    assert_eq!(alice.call(&mut stack, 0, wire::OP_IF_INFO, &[]).status, status::NOT_FOUND);
    let mut bob = bob;
    assert!(bob.events().iter().any(|e| e.kind == event::PING), "Bob's ping answered");
}
