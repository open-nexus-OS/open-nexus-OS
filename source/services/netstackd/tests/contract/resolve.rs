// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `RESOLVE` through netstackd's control plane (RFC-0105 §2 amendment 2026-12-14):
//! the name's bounds and syntax before anything, a name server known, `net.connect` of the
//! kernel's sender id to every known server on port 53, the table of 16 — then one `RESOLVED`
//! event on `SESSION_SOCK` carrying the client's tag; a session's queries die with it.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0138 P2)
//! API_STABILITY: Unstable

use netstackd::CABLE;
use nexus_abi::policyd::ABI_CLASS_NET_CONNECT;
use nexus_net::layout::{event, SESSION_SOCK};
use nexus_net::wire::{self, status, ResolveBody};
use nexus_net_os::dns::MAX_QUERIES;
use nexus_net_os::scripted::{ANSWER, SERVER};

use super::common::*;

const A: u64 = 0xA11CE;

fn query(tag: u32, name: &[u8]) -> Vec<u8> {
    let mut v = tag.to_le_bytes().to_vec();
    v.push(name.len() as u8);
    v.extend_from_slice(name);
    v
}

fn resolve(
    c: &Client,
    stack: &mut netstackd::Stack<FakeSys>,
    now: u64,
    tag: u32,
    name: &[u8],
) -> u8 {
    c.call(stack, now, wire::OP_RESOLVE, &query(tag, name)).status
}

/// Runs the peers until `alice` holds a `RESOLVED` event; returns those events.
fn until_resolved(
    stack: &mut netstackd::Stack<FakeSys>,
    wire: &mut Wire,
    now: u64,
    alice: &mut Client,
) -> Vec<nexus_net::layout::Event> {
    let mut got = Vec::new();
    run_peers(stack, wire, now, true, |_| {
        got.extend(alice.events().into_iter().filter(|e| e.kind == event::RESOLVED));
        !got.is_empty()
    });
    got
}

fn name_server_question(subject: u64) -> Asked {
    Asked { subject, class: ABI_CLASS_NET_CONNECT, addr_class: 0, port: 53, addr: SERVER }
}

#[test]
fn a_name_resolves_into_one_event_with_the_clients_tag() {
    let mut stack = stack();
    let (mut wire, now) = leased(&mut stack);
    let mut alice = open(&mut stack, A, 1, 7);
    let mut out = [0u8; 64];
    let n = ResolveBody { tag: 41, name: b"example.org" }.encode(&mut out).expect("encode");
    assert_eq!(alice.call(&mut stack, now, wire::OP_RESOLVE, &out[..n]).status, status::OK);
    assert!(stack.sys().asked.contains(&name_server_question(A)), "net.connect to the server:53");
    let resolved = until_resolved(&mut stack, &mut wire, now, &mut alice);
    assert_eq!(resolved.len(), 1, "{resolved:?}");
    let e = resolved[0];
    assert_eq!(
        (e.flags, e.sock, e.a, e.b),
        (status::OK, SESSION_SOCK, 41, u32::from_le_bytes(ANSWER))
    );
}

#[test]
fn a_silent_server_ends_in_not_found_at_the_give_up() {
    let mut stack = stack();
    let (mut wire, now) = leased(&mut stack);
    let mut alice = open(&mut stack, A, 1, 7);
    assert_eq!(resolve(&alice, &mut stack, now, 9, b"silent.example.org"), status::OK);
    let resolved = until_resolved(&mut stack, &mut wire, now, &mut alice);
    assert_eq!(
        resolved.iter().map(|e| (e.flags, e.a)).collect::<Vec<_>>(),
        [(status::NOT_FOUND, 9)]
    );
}

#[test]
fn test_reject_resolve_name_too_long() {
    let mut stack = stack();
    let alice = open(&mut stack, A, 1, 7);
    let mut long = vec![b'a'; 63];
    for _ in 0..3 {
        long.push(b'.');
        long.extend_from_slice(&[b'a'; 63]);
    }
    assert_eq!(long.len(), 255);
    assert_eq!(resolve(&alice, &mut stack, 0, 1, &long), status::MALFORMED);
    assert_eq!(resolve(&alice, &mut stack, 0, 1, b""), status::MALFORMED);
    // A length byte that disagrees with the body.
    let mut short = query(1, b"example.org");
    short.pop();
    assert_eq!(alice.call(&mut stack, 0, wire::OP_RESOLVE, &short).status, status::MALFORMED);
    assert!(stack.sys().asked.is_empty(), "bounds before the authority");
}

#[test]
fn test_reject_resolve_bad_label() {
    let mut stack = stack();
    let alice = open(&mut stack, A, 1, 7);
    for bad in
        [&b"exa mple.org"[..], b"example..org", b"-example.org", b"exam_ple.org", b"\xc3\xa9.org"]
    {
        assert_eq!(resolve(&alice, &mut stack, 0, 1, bad), status::MALFORMED, "{bad:?}");
    }
    assert!(stack.sys().asked.is_empty());
}

#[test]
fn test_reject_resolve_without_name_server() {
    let mut stack = stack();
    let alice = open(&mut stack, A, 1, 7);
    // No device at all, then a device with the declared static profile (no name server).
    assert_eq!(resolve(&alice, &mut stack, 0, 1, b"example.org"), status::NOT_FOUND);
    let _wire = attach(&mut stack, 100, NODE_A);
    settle(&mut stack, 0);
    assert!(stack.engine().addr(CABLE).is_some(), "the static address is applied");
    assert_eq!(resolve(&alice, &mut stack, 0, 1, b"example.org"), status::NOT_FOUND);
}

#[test]
fn test_reject_resolve_without_net_connect() {
    let mut stack = stack();
    let (_wire, now) = leased(&mut stack);
    stack.sys_mut().deny.push(name_server_question(A));
    let alice = open(&mut stack, A, 1, 7);
    assert_eq!(resolve(&alice, &mut stack, now, 1, b"example.org"), status::DENY);
    // The refusal took no slot: with the rule gone, the whole table is free.
    stack.sys_mut().deny.clear();
    for tag in 0..MAX_QUERIES as u32 {
        assert_eq!(resolve(&alice, &mut stack, now, tag, b"silent.example.org"), status::OK);
    }
}

#[test]
fn test_reject_resolve_table_full() {
    let mut stack = stack();
    let (_wire, now) = leased(&mut stack);
    let alice = open(&mut stack, A, 1, 7);
    for tag in 0..MAX_QUERIES as u32 {
        assert_eq!(resolve(&alice, &mut stack, now, tag, b"silent.example.org"), status::OK);
    }
    assert_eq!(resolve(&alice, &mut stack, now, 99, b"example.org"), status::NO_BUFS);
    // The session's queries die with it: another session finds the table empty.
    assert_eq!(alice.call(&mut stack, now, wire::OP_CLOSE_SESSION, &[]).status, status::OK);
    let bob = open(&mut stack, A + 1, 1, 8);
    for tag in 0..MAX_QUERIES as u32 {
        assert_eq!(resolve(&bob, &mut stack, now, tag, b"silent.example.org"), status::OK);
    }
}
