// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the interface's level as its readers get it (RFC-0105 amendment 2026-12-17;
//! `src/os/level.rs`): `IF_INFO` v2 per state, the `LINK` edge a session hears when no address
//! is held, the console's state line — said once per level, never with an address in it — and
//! the configuration counter. Addresses are the scripted server's (RFC 1918), never a device's.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: 8 tests, 3 of them rejects

use nexus_net::layout::event;
use nexus_net::wire::{
    self, if_state, medium, status, AddrSource, Admin, IfInfo, PingBody, StateLine, IF_CONFIGURED,
    IF_LEASED, NO_TIME, STATE_LINE_PREFIX,
};
use nexus_net_os::scripted::{LEASED, SERVER};

use crate::common::{attach, leased, open, settle, stack, Client, FakeSys, NODE_A, OTHER_MAC};
use netstackd::Stack;

/// The link word: bit0 up, the speed in bits 8...
const UP_1000: u32 = 1 | (1000 << 8);

fn info(client: &Client, stack: &mut Stack<FakeSys>, now: u64, body: &[u8]) -> IfInfo {
    let answer = client.call(stack, now, wire::OP_IF_INFO, body);
    assert_eq!(answer.status, status::OK);
    IfInfo::decode(&answer.body).expect("the 56-byte level")
}

fn state_lines(stack: &Stack<FakeSys>) -> Vec<StateLine> {
    stack
        .sys()
        .lines
        .iter()
        .filter(|l| l.starts_with(STATE_LINE_PREFIX))
        .map(|l| StateLine::parse(l).expect("every state line parses"))
        .collect()
}

#[test]
fn before_a_driver_attached_the_interface_is_absent() {
    let mut stack = stack();
    let client = open(&mut stack, 0xC11E, 1, 50);
    settle(&mut stack, 0);
    let level = info(&client, &mut stack, 0, &[]);
    assert_eq!((level.state, level.medium, level.link), (if_state::ABSENT, medium::NOT_SAID, 0));
    assert_eq!((level.ifindex, level.ifaces), (0, 2));
    let radio = info(&client, &mut stack, 0, &[1]);
    assert_eq!((radio.ifindex, radio.state, radio.medium), (1, if_state::ABSENT, medium::NOT_SAID));
    assert!(state_lines(&stack).iter().all(|l| l.ifindex == 0), "no radio, no line about one");
    assert_eq!((level.flags, level.t1_s, level.expiry_s), (0, NO_TIME, NO_TIME));
}

#[test]
fn the_level_of_a_lease_names_its_state_its_medium_and_its_times() {
    let mut stack = stack();
    let client = open(&mut stack, 0xC11E, 1, 50);
    let (wire, now) = leased(&mut stack);
    wire.side.set_link(UP_1000);
    let level = info(&client, &mut stack, now, &[]);
    assert_eq!((level.state, level.medium), (if_state::BOUND, medium::ETHERNET));
    assert!(level.link_up());
    assert_eq!(level.mbit(), 1000);
    assert_eq!(level.flags & (IF_CONFIGURED | IF_LEASED), IF_CONFIGURED | IF_LEASED);
    assert_eq!((level.addr, level.lease_server), (LEASED, SERVER));
    // The scripted lease is an hour; the acknowledgement is at most a few turns old.
    assert!((3_500..=3_600).contains(&level.expiry_s), "expiry_s = {}", level.expiry_s);
    // Interface 0 by its index is the same level.
    assert_eq!(info(&client, &mut stack, now, &[0]), level);
    // The countdown moves with the clock, the counter does not.
    let later = info(&client, &mut stack, now + 100_000_000_000, &[]);
    assert_eq!(later.expiry_s, level.expiry_s - 100);
    assert_eq!(later.config, level.config);
}

#[test]
fn a_declared_address_has_no_lease_and_no_times() {
    let mut stack = stack();
    let client = open(&mut stack, 0xC11E, 1, 50);
    let _wire = attach(&mut stack, 100, NODE_A);
    settle(&mut stack, 0);
    let level = info(&client, &mut stack, 0, &[]);
    assert_eq!(level.state, if_state::BOUND);
    assert_eq!(level.flags & (IF_CONFIGURED | IF_LEASED), IF_CONFIGURED);
    assert_eq!((level.lease_server, level.t1_s, level.expiry_s), ([0; 4], NO_TIME, NO_TIME));
    let last = *state_lines(&stack).last().expect("a state line");
    assert_eq!(
        (last.addr, last.lease_s, last.state),
        (AddrSource::Declared, None, if_state::BOUND)
    );
}

#[test]
fn a_link_edge_without_an_address_raises_link_for_every_session() {
    let mut stack = stack();
    let mut first = open(&mut stack, 0xC11E, 1, 50);
    let mut second = open(&mut stack, 0xB0B, 1, 60);
    // No server on this wire: the interface never holds an address.
    let wire = attach(&mut stack, 100, OTHER_MAC);
    settle(&mut stack, 0);
    wire.side.set_link(0);
    settle(&mut stack, 1);
    wire.side.set_link(UP_1000 | (1 << 1));
    settle(&mut stack, 2);
    for client in [&mut first, &mut second] {
        let events = client.events();
        assert!(events.iter().all(|e| e.kind != event::ADDR), "no address, no ADDR edge");
        let links: Vec<(u8, bool)> = events
            .iter()
            .filter(|e| e.kind == event::LINK)
            .map(|e| (e.flags, e.a & 1 != 0))
            .collect();
        // Attached (down), the first up, the cable out, the cable in again.
        assert_eq!(
            links,
            [
                (if_state::DOWN, true),
                (if_state::ACQUIRING, true),
                (if_state::DOWN, false),
                (if_state::ACQUIRING, true),
            ]
        );
        assert!(events.iter().filter(|e| e.kind == event::LINK).all(|e| e.b == 0));
    }
    // The same word again is no edge.
    settle(&mut stack, 3);
    assert!(first.events().is_empty());
}

#[test]
fn the_state_line_is_said_once_per_level_and_names_no_address() {
    let mut stack = stack();
    let client = open(&mut stack, 0xC11E, 1, 50);
    let (wire, now) = leased(&mut stack);
    for turn in 0..5 {
        settle(&mut stack, now + turn);
    }
    let lines = state_lines(&stack);
    let bound: Vec<_> = lines.iter().filter(|l| l.state == if_state::BOUND).collect();
    assert_eq!(bound.len(), 1, "one line for the bound level, however many turns");
    assert_eq!((bound[0].addr, bound[0].admin, bound[0].prefix), (AddrSource::Dhcp, Admin::On, 24));
    assert!(bound[0].link_up && bound[0].lease_s.is_some());
    for line in stack.sys().lines.iter().filter(|l| l.starts_with(STATE_LINE_PREFIX)) {
        assert!(!line.contains("10.0.0"), "an address in {line}");
        assert!(!line.contains("52:54") && !line.contains("5254"), "a MAC in {line}");
    }
    // The counter moves with the level: the cable out is another level and another line.
    let before = info(&client, &mut stack, now, &[]).config;
    wire.side.set_link(0);
    settle(&mut stack, now + 10);
    let after = info(&client, &mut stack, now + 10, &[]);
    assert_ne!(after.config, before);
    assert_eq!(after.state, if_state::DOWN);
    let last = *state_lines(&stack).last().expect("a line");
    assert_eq!((last.state, last.link_up, last.addr), (if_state::DOWN, false, AddrSource::Dhcp));
}

#[test]
fn test_reject_if_info_for_an_interface_that_is_not_there() {
    let mut stack = stack();
    let client = open(&mut stack, 0xC11E, 1, 50);
    for index in [2u8, 7, 255] {
        let answer = client.call(&mut stack, 0, wire::OP_IF_INFO, &[index]);
        assert_eq!(answer.status, status::NOT_FOUND);
        assert!(answer.body.is_empty());
    }
}

#[test]
fn test_reject_if_info_body_longer_than_one_byte() {
    let mut stack = stack();
    let client = open(&mut stack, 0xC11E, 1, 50);
    for body in [&[0u8, 0][..], &[0u8; 4][..]] {
        assert_eq!(client.call(&mut stack, 0, wire::OP_IF_INFO, body).status, status::MALFORMED);
    }
}

#[test]
fn test_reject_an_unprofiled_subject_reads_the_level_and_connects_nowhere() {
    // The level asks no policy (its route is the gate, ADR-0111); the network seam still does.
    let mut stack = stack();
    let watcher = open(&mut stack, 0xA44, 1, 50);
    stack.sys_mut().ungoverned.push(0xA44);
    let (_wire, now) = leased(&mut stack);
    assert_eq!(info(&watcher, &mut stack, now, &[]).state, if_state::BOUND);
    assert!(stack.sys().asked.is_empty(), "reading the level asked nobody");
    let ping = PingBody { ip: SERVER, seq: 1, give_up_ms: 100 }.encode();
    assert_eq!(watcher.call(&mut stack, now, wire::OP_PING, &ping).status, status::DENY);
}
