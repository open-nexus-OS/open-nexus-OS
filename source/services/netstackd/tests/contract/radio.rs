// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the radio driver's desk in the stack (RFC-0105 §1 frame `DESK`, §2 op `RADIO`;
//! RFC-0136): the stack keeps ONE capability of the radio's driver and hands a clone to a
//! session whose sender policyd grants `net.survey`. Proves the custody (who may give a desk,
//! one owner, closed exactly once, void after a re-attach and a dead driver, every change
//! raises `LINK`) and the gate (kernel sender id, fail closed, before anything that says
//! whether a radio exists).
//! OWNERS: @runtime @security
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: 14 tests, 9 of them rejects

use netstackd::{Cap, Moved, Outcome, Stack, CABLE, RADIO};
use nexus_driverkit::netring::control::OP_DESK;
use nexus_net::layout::event;
use nexus_net::wire::{self, decode_radio_reply, encode_radio, status};

use crate::common::{
    attach, attach_as, call, device_frame, open, open_raw, settle, stack, Answer, Client, FakeSys,
    Wire, OTHER_MAC,
};

/// A station's address (synthetic).
const RADIO_MAC: [u8; 6] = [2, 0, 0, 0, 0, 9];
/// The radio driver's capabilities at its first start: object, inbox, doorbell.
const BASE: Cap = 200;
const DOORBELL: Cap = BASE + 2;
/// The desk it names.
const DESK: Cap = 300;
/// A client's kernel sender id.
const APP: u64 = 0xC11E;
const SURVEY: &str = "net.survey";

fn radio_driver() -> u64 {
    nexus_abi::service_id_from_name(b"wifid")
}

/// The Net plane's other driver of a radio.
fn second_radio_driver() -> u64 {
    nexus_abi::service_id_from_name(b"wlansimd")
}

fn cable_driver() -> u64 {
    nexus_abi::service_id_from_name(b"virtionetd")
}

/// A stack whose radio is attached (no desk yet).
fn with_radio() -> (Stack<FakeSys>, Wire) {
    let mut stack = stack();
    let wire = attach_as(&mut stack, radio_driver(), BASE, RADIO_MAC);
    (stack, wire)
}

fn desk(stack: &mut Stack<FakeSys>, sender: u64, cap: Option<Cap>) -> Outcome {
    device_frame(stack, sender, OP_DESK, cap)
}

/// The radio's driver names `cap` as its desk, and the stack keeps it.
fn give(stack: &mut Stack<FakeSys>, cap: Cap) -> u32 {
    let outcome = desk(stack, radio_driver(), Some(cap));
    assert!(outcome.cap_taken && outcome.reply.is_none(), "`DESK` is kept and has no answer");
    let (generation, held) = stack.desk(RADIO).expect("the desk is held");
    assert_eq!(held, cap);
    generation
}

/// A refused `DESK`: its capability is closed once, nothing is held for it, it is counted.
fn assert_refused(stack: &mut Stack<FakeSys>, sender: u64, cap: Cap) {
    let before = stack.counters().attach_refused;
    let outcome = desk(stack, sender, Some(cap));
    assert!(outcome.cap_taken && outcome.reply.is_none(), "closed by the stack, not answered");
    assert_eq!(closes(stack, cap), 1, "the refused capability is closed exactly once");
    assert_eq!(stack.counters().attach_refused, before + 1);
    assert!(stack.desk(CABLE).is_none(), "the cable never has a desk");
}

fn closes(stack: &Stack<FakeSys>, cap: Cap) -> usize {
    stack.sys().closed.iter().filter(|c| **c == cap).count()
}

fn grant(stack: &mut Stack<FakeSys>, subject: u64) {
    stack.sys_mut().caps.push((subject, SURVEY.to_string()));
}

fn radio(client: &Client, stack: &mut Stack<FakeSys>, have: u32) -> Answer {
    client.call(stack, 0, wire::OP_RADIO, &encode_radio(have))
}

/// The `LINK` edges of the radio in what the client heard since it last looked.
fn radio_links(client: &mut Client) -> usize {
    client.events().iter().filter(|e| e.kind == event::LINK && e.b == 1).count()
}

/// The refusal lines of the gate.
fn deny_lines(stack: &Stack<FakeSys>) -> Vec<&str> {
    let of = |l: &&String| l.starts_with("!cap-deny: enforcer=netstackd cap=net.survey");
    stack.sys().witnesses.iter().filter(of).map(String::as_str).collect()
}

// ----- custody ---------------------------------------------------------------------------

#[test]
fn test_reject_desk_from_a_non_driver() {
    let (mut stack, _wire) = with_radio();
    // A client, the unattributed sender, a service of another plane: none is a net driver.
    for (i, sender) in
        [APP, 0, nexus_abi::service_id_from_name(b"netstackd")].into_iter().enumerate()
    {
        assert_refused(&mut stack, sender, DESK + i as Cap);
        assert!(stack.desk(RADIO).is_none(), "nothing is held for a stranger");
    }
    assert!(stack.sys().witnesses.iter().all(|l| !l.starts_with("netstackd: radio desk")));
}

#[test]
fn test_reject_desk_from_a_cable_driver() {
    let (mut stack, _radio) = with_radio();
    let _cable = attach(&mut stack, 100, OTHER_MAC);
    // An attached driver that owns its interface — but the interface is no radio.
    assert_refused(&mut stack, cable_driver(), DESK);
    assert!(stack.desk(RADIO).is_none(), "a cable's driver cannot name the radio's desk");
    // Nor can it replace the one the radio's driver gave.
    let generation = give(&mut stack, DESK + 1);
    assert_refused(&mut stack, cable_driver(), DESK + 2);
    assert_eq!(stack.desk(RADIO), Some((generation, DESK + 1)));
    assert_eq!(closes(&stack, DESK + 1), 0);
}

#[test]
fn test_reject_desk_before_attach() {
    let mut stack = stack();
    // The radio's declared driver, but no device of its is attached.
    assert_refused(&mut stack, radio_driver(), DESK);
    assert!(stack.desk(RADIO).is_none());
    // Attached, but the frame moved no capability: nothing to keep, nothing to close.
    let _wire = attach_as(&mut stack, radio_driver(), BASE, RADIO_MAC);
    let outcome = desk(&mut stack, radio_driver(), None);
    assert!(!outcome.cap_taken && outcome.reply.is_none());
    assert!(stack.desk(RADIO).is_none());
    assert_eq!(stack.counters().attach_refused, 2);
}

#[test]
fn test_reject_desk_from_a_second_radio_driver() {
    let (mut stack, _wire) = with_radio();
    let generation = give(&mut stack, DESK);
    // Another declared driver of a radio: the interface is the first one's.
    assert_refused(&mut stack, second_radio_driver(), DESK + 1);
    assert_eq!(stack.desk(RADIO), Some((generation, DESK)), "the owner's desk stays");
    assert_eq!(closes(&stack, DESK), 0);
}

#[test]
fn a_reattach_voids_the_desk() {
    let (mut stack, _wire) = with_radio();
    grant(&mut stack, APP);
    let client = open(&mut stack, APP, 1, 50);
    let first = give(&mut stack, DESK);
    assert_ne!(first, 0, "0 names no generation");
    assert_eq!(decode_radio_reply(&radio(&client, &mut stack, 0).body), Some(first));

    // The driver's restart: a new object. What it gave before is void at once.
    let _wire = attach_as(&mut stack, radio_driver(), 400, RADIO_MAC);
    assert!(stack.desk(RADIO).is_none(), "no desk of the driver before");
    assert_eq!(closes(&stack, DESK), 1, "the old desk is closed exactly once");
    let answer = radio(&client, &mut stack, first);
    assert_eq!((answer.status, answer.moved), (status::EMPTY, Moved::None));

    // Its new desk has another generation: the client that held the first gets the new one.
    let second = give(&mut stack, DESK + 1);
    assert!(second != first && second != 0);
    let answer = radio(&client, &mut stack, first);
    assert_eq!((answer.status, answer.moved), (status::OK, Moved::Desk(RADIO)));
    assert_eq!(decode_radio_reply(&answer.body), Some(second));
    assert_eq!(closes(&stack, DESK), 1);
    assert_eq!(closes(&stack, DESK + 1), 0);
}

#[test]
fn every_desk_change_raises_link() {
    let (mut stack, _wire) = with_radio();
    let mut client = open(&mut stack, APP, 1, 50);
    let _ = client.events();

    let first = give(&mut stack, DESK);
    assert_eq!(radio_links(&mut client), 1, "a desk taken: one edge");
    assert_eq!(
        stack.sys().witnesses.last().map(String::as_str),
        Some("netstackd: radio desk (gen=1)")
    );
    let second = give(&mut stack, DESK + 1);
    assert_eq!(radio_links(&mut client), 1, "a desk replaced: one edge");
    assert_eq!(second, first + 1);
    assert_eq!(closes(&stack, DESK), 1);

    // A re-attach with a desk raises exactly one edge more than one without.
    let _wire = attach_as(&mut stack, radio_driver(), 400, RADIO_MAC);
    let with_desk = radio_links(&mut client);
    let _wire = attach_as(&mut stack, radio_driver(), 500, RADIO_MAC);
    let without = radio_links(&mut client);
    assert_eq!(with_desk, without + 1, "a desk voided: one edge; none held: no edge");

    // A cable driver's attach and re-attach say nothing about the radio.
    for base in [100, 600] {
        let _cable = attach(&mut stack, base, OTHER_MAC);
        assert_eq!(radio_links(&mut client), 0);
    }
    assert!(stack.desk(CABLE).is_none());
}

#[test]
fn every_capability_is_closed_exactly_once() {
    // attach → desk → new desk → driver gone → re-attach → desk.
    let (mut stack, mut wire) = with_radio();
    give(&mut stack, DESK);
    give(&mut stack, DESK + 1);
    assert_eq!((closes(&stack, DESK), closes(&stack, DESK + 1)), (1, 0));

    // The driver dies parked: the stack learns it at the doorbell, with its first frame.
    assert_eq!(wire.side.sleep_arm_for(false), Ok(true), "the driver parked");
    stack.sys_mut().dead.push(DOORBELL);
    settle(&mut stack, 0);
    assert!(stack.sys().has_line("net: link down (driver gone) if=1"));
    assert!(stack.desk(RADIO).is_none(), "nobody is introduced to a dead driver");

    let _wire = attach_as(&mut stack, radio_driver(), 400, RADIO_MAC);
    give(&mut stack, DESK + 2);
    settle(&mut stack, 1);

    let sys = stack.sys();
    // Gone with their driver or replaced: closed once. Held now: not closed.
    for cap in [DOORBELL, DESK, DESK + 1] {
        assert_eq!(closes(&stack, cap), 1, "capability {cap}");
    }
    for cap in [402, DESK + 2] {
        assert_eq!(closes(&stack, cap), 0, "capability {cap} is held");
    }
    // The objects went into their mappings, the reply inboxes stayed their caller's.
    assert_eq!(sys.mapped, [BASE, 400]);
    let mut closed = sys.closed.clone();
    closed.sort_unstable();
    assert_eq!(closed, [DOORBELL, DESK, DESK + 1], "nothing else, nothing twice");
    assert_eq!(stack.desk(RADIO).map(|(_, held)| held), Some(DESK + 2));
}

// ----- the gate --------------------------------------------------------------------------

#[test]
fn test_reject_radio_without_net_survey() {
    // No radio at all: the refusal says nothing about that.
    let mut bare = stack();
    let client = open(&mut bare, APP, 1, 50);
    let answer = radio(&client, &mut bare, 0);
    assert_eq!((answer.status, answer.moved), (status::DENY, Moved::None));

    let (mut stack, _wire) = with_radio();
    give(&mut stack, DESK);
    let client = open(&mut stack, APP, 1, 50);
    // Another subject's grant is not this one's.
    grant(&mut stack, APP + 1);
    for _ in 0..6 {
        let answer = radio(&client, &mut stack, 0);
        assert_eq!((answer.status, answer.moved), (status::DENY, Moved::None));
        assert!(answer.body.is_empty(), "a refusal names no generation");
    }
    assert_eq!(stack.counters().denied, 6, "every refusal is counted");
    assert_eq!(stack.sys().cap_asked, vec![(APP, SURVEY.to_string()); 6], "and asked again");
    let lines = deny_lines(&stack);
    assert_eq!(lines.len(), 4, "the lines are bounded");
    assert_eq!(lines[0], "!cap-deny: enforcer=netstackd cap=net.survey subject=0x000000000000c11e");
    assert_eq!(closes(&stack, DESK), 0);
}

#[test]
fn test_reject_radio_from_an_unattributed_sender() {
    let (mut stack, _wire) = with_radio();
    give(&mut stack, DESK);
    // Even a policyd that would say yes to subject 0 is never asked: no session is id 0's.
    grant(&mut stack, 0);
    let opened = open_raw(&mut stack, 0, 1, Some(50));
    assert!(opened.is_none_or(|(answer, _)| answer.status != status::OK));
    let answer = call(&mut stack, 0, 0, 1, wire::OP_RADIO, &encode_radio(0));
    assert_eq!((answer.status, answer.moved), (status::NOT_FOUND, Moved::None));
    assert!(stack.sys().cap_asked.is_empty());
}

#[test]
fn test_reject_radio_when_policyd_is_unreachable() {
    let (mut stack, _wire) = with_radio();
    let generation = give(&mut stack, DESK);
    grant(&mut stack, APP);
    let client = open(&mut stack, APP, 1, 50);
    stack.sys_mut().policyd_down = true;
    let answer = radio(&client, &mut stack, 0);
    assert_eq!((answer.status, answer.moved), (status::DENY, Moved::None));
    assert_eq!(stack.counters().denied, 1);
    assert_eq!(deny_lines(&stack).len(), 1);

    // The refusal was not remembered: policyd back, the same sender is admitted.
    stack.sys_mut().policyd_down = false;
    let answer = radio(&client, &mut stack, 0);
    assert_eq!((answer.status, answer.moved), (status::OK, Moved::Desk(RADIO)));
    assert_eq!(decode_radio_reply(&answer.body), Some(generation));
    // The admission is remembered for the boot: no further question.
    let asked = stack.sys().cap_asked.len();
    stack.sys_mut().policyd_down = true;
    assert_eq!(radio(&client, &mut stack, generation).status, status::OK);
    assert_eq!(stack.sys().cap_asked.len(), asked);
    assert_eq!(stack.counters().denied, 1);
}

#[test]
fn test_reject_radio_outside_a_session() {
    let (mut stack, _wire) = with_radio();
    give(&mut stack, DESK);
    grant(&mut stack, APP);
    grant(&mut stack, APP + 1);
    let client = open(&mut stack, APP, 1, 50);
    // A number the sender never opened, and another sender naming the client's number.
    for (sender, number) in [(APP, 2), (APP + 1, client.number)] {
        let answer = call(&mut stack, 0, sender, number, wire::OP_RADIO, &encode_radio(0));
        assert_eq!((answer.status, answer.moved), (status::NOT_FOUND, Moved::None));
    }
    assert_eq!(stack.counters().foreign_session, 2);
    assert!(stack.sys().cap_asked.is_empty(), "the gate is a session's");
}

#[test]
fn test_reject_radio_body_of_a_wrong_length() {
    let (mut stack, _wire) = with_radio();
    give(&mut stack, DESK);
    grant(&mut stack, APP);
    let client = open(&mut stack, APP, 1, 50);
    for body in [&[][..], &[1, 0, 0], &[1, 0, 0, 0, 0]] {
        let answer = client.call(&mut stack, 0, wire::OP_RADIO, body);
        assert_eq!((answer.status, answer.moved), (status::MALFORMED, Moved::None));
    }
    assert_eq!(stack.counters().malformed, 3);
    assert!(stack.sys().cap_asked.is_empty(), "a body that is none asks nobody");
}

#[test]
fn radio_answers_same_for_the_held_generation() {
    let (mut stack, _wire) = with_radio();
    let generation = give(&mut stack, DESK);
    grant(&mut stack, APP);
    let client = open(&mut stack, APP, 1, 50);

    // The client holds none, or an older one: the capability moves (a clone of the held one).
    for have in [0, generation.wrapping_add(7)] {
        let answer = radio(&client, &mut stack, have);
        assert_eq!((answer.status, answer.moved), (status::OK, Moved::Desk(RADIO)));
        assert_eq!(decode_radio_reply(&answer.body), Some(generation));
    }
    // It holds the one that is: the same generation, no capability.
    let answer = radio(&client, &mut stack, generation);
    assert_eq!((answer.status, answer.moved), (status::OK, Moved::None));
    assert_eq!(decode_radio_reply(&answer.body), Some(generation));
    // The stack's own never left and was never closed.
    assert_eq!(stack.desk(RADIO), Some((generation, DESK)));
    assert_eq!(closes(&stack, DESK), 0);
}

#[test]
fn radio_answers_empty_without_a_radio() {
    let mut stack = stack();
    grant(&mut stack, APP);
    let client = open(&mut stack, APP, 1, 50);
    let empty = |stack: &mut Stack<FakeSys>| {
        let answer = radio(&client, stack, 0);
        assert_eq!((answer.status, answer.moved), (status::EMPTY, Moved::None));
        assert!(answer.body.is_empty());
    };
    // No device at all; a cable alone; a radio whose driver named no desk yet.
    empty(&mut stack);
    let _cable = attach(&mut stack, 100, OTHER_MAC);
    empty(&mut stack);
    let _radio = attach_as(&mut stack, radio_driver(), BASE, RADIO_MAC);
    empty(&mut stack);
    assert_eq!(stack.counters().denied, 0);
}
