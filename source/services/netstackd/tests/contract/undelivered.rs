// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: an answer that cannot be handed over (RFC-0105 §2 "Control"): what it was to move has
//! no clone to give, or its endpoint died and the kernel moves it for nobody. The client waits for
//! an answer without a clock, so it gets one that moves nothing; what the answer made is undone.
//! Board, 2026-12-28: three of four starts ended with a desktop waiting for the radio's driver
//! that had died a moment before.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: 5 tests

use netstackd::{Cap, Incoming, Moved, Stack, RADIO};
use nexus_driverkit::netring::control::{
    answer, OP_DESK, OP_NOTIFY, STATUS_REFUSED as NOTIFY_REFUSED,
};
use nexus_net::layout::event;
use nexus_net::wire::{self, encode_radio, status, BindBody, WireAddr};

use crate::common::{
    attach_as, device_frame, driver_id, frame, open, settle, stack, Client, FakeSys, OTHER_MAC,
};

const APP: u64 = 0xC11E;
/// The radio driver's capabilities: object, inbox, doorbell; its desk.
const BASE: Cap = 200;
const DOORBELL: Cap = BASE + 2;
const DESK: Cap = 300;
/// The client's reply inbox.
const INBOX: Cap = 9000;

/// A stack with a radio, its desk, and a client that may be introduced to it.
fn with_desk() -> (Stack<FakeSys>, Client) {
    let mut stack = stack();
    let driver = nexus_abi::service_id_from_name(b"wifid");
    let _wire = attach_as(&mut stack, driver, BASE, [2, 0, 0, 0, 0, 9]);
    let _ = device_frame(&mut stack, driver, OP_DESK, Some(DESK));
    stack.sys_mut().caps.push((APP, "net.survey".to_string()));
    let client = open(&mut stack, APP, 1, 50);
    (stack, client)
}

/// One call as the service carries it out: the request in, the answer out on its inbox. What the
/// client reads: the one frame's status, and whether something moved with it.
fn call(stack: &mut Stack<FakeSys>, client: &Client, op: u8, body: &[u8]) -> (u8, bool) {
    let before = stack.sys().replies.len();
    let request = frame(op, client.number, body);
    let incoming = Incoming { sender: client.sender, frame: &request, cap: Some(INBOX) };
    let reply = stack.on_request(0, incoming).reply.expect("a call is answered");
    stack.answer(0, Some(INBOX), &reply);
    let [(inbox, bytes, moved)] = &stack.sys().replies[before..] else {
        panic!("the client waits for exactly one answer")
    };
    assert_eq!(*inbox, INBOX);
    let (status, body) = wire::decode_reply(bytes, op).expect("an answer to its op");
    assert!(status == status::OK || body.is_empty(), "what it does not hold is not named");
    (status, *moved)
}

#[test]
fn test_reject_a_client_left_waiting_for_a_dead_drivers_desk() {
    let (mut stack, mut client) = with_desk();
    let _ = client.events();
    // The driver died a moment ago: the kernel moves its endpoint for nobody, and nobody told the
    // stack.
    stack.sys_mut().unmovable.push(DESK);
    stack.sys_mut().dead.push(DOORBELL);
    let answer = call(&mut stack, &client, wire::OP_RADIO, &encode_radio(0));
    assert_eq!(answer, (status::EMPTY, false), "there is no radio");
    assert!(stack.desk(RADIO).is_none(), "nobody else is introduced to it");
    for cap in [DESK, DOORBELL] {
        assert_eq!(stack.sys().closed.iter().filter(|c| **c == cap).count(), 1);
    }
    settle(&mut stack, 0);
    assert!(stack.sys().has_line("net: link down (driver gone) if=1"));
    // The edge the next driver raises as well makes the client ask again.
    assert!(client.events().iter().any(|e| e.kind == event::LINK && e.b == 1));
    let again = call(&mut stack, &client, wire::OP_RADIO, &encode_radio(0));
    assert_eq!(again, (status::EMPTY, false));
}

#[test]
fn a_desk_that_was_not_handed_over_stays_with_a_living_driver() {
    let (mut stack, client) = with_desk();
    // No room for a clone: not the driver's end. The client is told to keep what it has.
    stack.sys_mut().no_clone = true;
    let answer = call(&mut stack, &client, wire::OP_RADIO, &encode_radio(0));
    assert_eq!(answer, (status::NO_BUFS, false));
    assert_eq!(stack.desk(RADIO).map(|(_, held)| held), Some(DESK));
    assert!(!stack.sys().closed.contains(&DESK));
    stack.sys_mut().no_clone = false;
    let answer = call(&mut stack, &client, wire::OP_RADIO, &encode_radio(0));
    assert_eq!(answer, (status::OK, true));
}

#[test]
fn a_socket_nobody_got_is_closed_and_the_client_is_told() {
    let mut stack = stack();
    let client = open(&mut stack, APP, 1, 50);
    let at = WireAddr { ip: [127, 0, 0, 1], port: 0 };
    let body = BindBody { addr: at, rx_log2: 12, tx_log2: 12 }.encode();
    stack.sys_mut().no_clone = true;
    // More often than a session has places: each one was given back.
    for _ in 0..100 {
        let answer = call(&mut stack, &client, wire::OP_UDP_BIND, &body);
        assert_eq!(answer, (status::NO_BUFS, false));
    }
    stack.sys_mut().no_clone = false;
    assert_eq!(call(&mut stack, &client, wire::OP_UDP_BIND, &body), (status::OK, true));
}

#[test]
fn a_driver_that_did_not_get_the_stacks_endpoint_hears_a_refusal() {
    let mut stack = stack();
    let _wire = attach_as(&mut stack, driver_id(), 100, OTHER_MAC);
    let outcome = device_frame(&mut stack, driver_id(), OP_NOTIFY, Some(INBOX));
    let reply = outcome.reply.expect("NOTIFY is answered");
    assert_eq!(reply.moved, Moved::DeviceNotify);
    stack.sys_mut().no_clone = true;
    stack.answer(0, Some(INBOX), &reply);
    let refused = answer(OP_NOTIFY, NOTIFY_REFUSED).to_vec();
    assert_eq!(stack.sys().replies, [(INBOX, refused, false)]);
}

#[test]
fn a_call_without_an_inbox_leaves_nothing_behind() {
    let mut stack = stack();
    let client = open(&mut stack, APP, 1, 50);
    let at = WireAddr { ip: [127, 0, 0, 1], port: 0 };
    let body = BindBody { addr: at, rx_log2: 12, tx_log2: 12 }.encode();
    for _ in 0..100 {
        let request = frame(wire::OP_UDP_BIND, client.number, &body);
        let incoming = Incoming { sender: client.sender, frame: &request, cap: None };
        let reply = stack.on_request(0, incoming).reply.expect("a reply that goes nowhere");
        stack.answer(0, None, &reply);
    }
    assert!(stack.sys().replies.is_empty());
    assert_eq!(call(&mut stack, &client, wire::OP_UDP_BIND, &body), (status::OK, true));
}
