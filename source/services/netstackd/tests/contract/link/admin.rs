// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the interface's switch (RFC-0105 amendment 2026-12-17; the settings key
//! `net.ethernet`, `src/os/address.rs` `Admin`) on the link suite's wire. Proves: off while up
//! is the ONE park of the down path and keeps the address, off with the cable out parks
//! nothing more, nothing resumes while off, on is ONE resume; while off no frame leaves and a
//! received one goes back unread and counted; a value that is neither `on` nor `off` changes
//! nothing; a stack whose settings watch is registered asks the network nothing before the
//! key's first value, and a stack without settings is on.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: 5 tests, 2 of them rejects

use netstackd::Admin;

use super::*;

/// `LINK` events the client heard since the last call.
fn links(lan: &mut Lan) -> usize {
    lan.drain();
    let n = lan.others.iter().filter(|e| e.kind == event::LINK).count();
    lan.others.retain(|e| e.kind != event::LINK);
    n
}

#[test]
fn admin_down_is_one_park_and_admin_up_one_resume() {
    let mut lan = Lan::leased(DhcpScript::home(false));
    let _ = links(&mut lan);
    let before = lan.stack.engine().dhcp_runs(CABLE);

    lan.stack.admin_set(CABLE, "off");
    lan.step();
    assert_eq!(lan.stack.admin(CABLE), Admin::Off);
    assert_eq!(lan.stack.iface_state(CABLE), IfaceState::Down);
    assert_eq!(lan.stack.engine().dhcp_runs(CABLE).parks, before.parks + 1, "ONE park");
    assert_eq!(lan.lines("net: admin down"), 1);
    assert_eq!(lan.lines("net: link down"), 0, "the switch says its own line");
    assert_eq!(lan.causes(), [addr_cause::UNVERIFIED], "held, not lost");
    assert_eq!(
        lan.stack.engine().addr(CABLE).map(|s| s.addr),
        Some(LEASED),
        "never removed by the switch"
    );
    assert_eq!(links(&mut lan), 1, "one LINK for the switch");
    assert_eq!(lan.lines("net: state if=0 medium=eth admin=off link=up"), 1);

    // The cable leaves too, and the same value again: no second park, no second line.
    lan.set_link(false, 0);
    lan.stack.admin_set(CABLE, "off");
    lan.step();
    assert_eq!(lan.stack.engine().dhcp_runs(CABLE).parks, before.parks + 1);
    assert_eq!(lan.lines("net: admin down"), 1);
    assert_eq!(lan.lines("net: link down"), 0);

    // The cable is back while the switch is off: no resume, nothing asked.
    lan.asked.clear();
    lan.set_link(true, 1);
    for _ in 0..3 {
        lan.step();
    }
    assert_eq!(lan.stack.engine().dhcp_runs(CABLE).resumes, before.resumes, "no resume while off");
    assert!(lan.asked.is_empty() && !lan.stack.engine().dhcp_running(CABLE));
    assert_eq!(lan.stack.next_deadline().is_some(), lan.stack.engine().addr(CABLE).is_some());

    // On: ONE resume, the network is asked in that turn, the lease is revalidated.
    let _ = links(&mut lan);
    lan.stack.admin_set(CABLE, "on");
    lan.step();
    assert_eq!(lan.asked, [DISCOVER], "asked in the turn after the switch");
    assert_eq!(lan.stack.engine().dhcp_runs(CABLE).resumes, before.resumes + 1, "ONE resume");
    assert_eq!(lan.lines("net: admin up"), 1);
    assert_eq!(links(&mut lan), 1);
    lan.run(|l| l.stack.iface_state(CABLE) == IfaceState::Bound);
    assert_eq!(lan.lines("net: lease revalidated 10.0.0.9/24"), 1);
    assert_eq!(lan.lines("net: address lost"), 0);
}

#[test]
fn test_reject_frames_while_admin_down() {
    let mut lan = Lan::leased(DhcpScript::home(false));
    lan.peer = Some(Peer::new([10, 0, 0, 2]));
    let mut stream = lan.connect([10, 0, 0, 2]);
    lan.carry(&mut stream, 2_000);
    lan.quiesce();

    lan.stack.admin_set(CABLE, "off");
    settle(&mut lan.stack, lan.now);
    let _ = lan.wire.sent();
    let counters = |l: &Lan| l.stack.engine().device(CABLE).map(|d| d.counters()).expect("device");
    let before = counters(&lan);

    // The library has a stream to send and the wire has frames for it: none leaves, and what
    // arrives goes back unread.
    stream.write(1_500);
    let mut probe = vec![0xFFu8; 60];
    probe[12..14].copy_from_slice(&[8, 6]);
    for _ in 0..4 {
        assert!(lan.wire.deliver(&probe), "receive buffers stay lent");
        lan.now += 300_000_000;
        settle(&mut lan.stack, lan.now);
        lan.stack.deadline_taken();
        assert!(lan.wire.sent().is_empty(), "a frame left a switched-off interface");
    }
    let after = counters(&lan);
    assert_eq!(after.rx_closed - before.rx_closed, 4, "every received frame dropped and counted");
    assert!(after.tx_closed > before.tx_closed, "what the library built never reached the ring");
    assert_eq!((after.rx_frames, after.tx_frames), (before.rx_frames, before.tx_frames));

    // On again: the stream goes on where it stopped.
    lan.stack.admin_set(CABLE, "on");
    lan.run(|l| l.stack.iface_state(CABLE) == IfaceState::Bound);
    // The ack that bound it is the last frame read, and its number in the net-lease chain is
    // the driver's: the four frames given back unread are counted, not renumbered away.
    let bound = counters(&lan);
    let ack = lan.stack.sys().last_line_starting("netstackd: chain N5 rx n=").expect("an ack");
    let n: u64 = ack["netstackd: chain N5 rx n=".len()..]
        .split(' ')
        .next()
        .and_then(|n| n.parse().ok())
        .expect("a frame number");
    assert_eq!(n, bound.rx_frames + u64::from(bound.rx_closed), "{ack}");
    lan.carry(&mut stream, 1_000);
    assert_eq!(lan.peer.as_ref().map(|p| p.got), Some(stream.sent));
    assert!(!lan.ended(&stream), "no ERROR, no CLOSED: {:?}", lan.others);
}

#[test]
fn test_reject_admin_value_that_is_not_on_or_off() {
    let mut lan = Lan::leased(DhcpScript::home(false));
    let runs = lan.stack.engine().dhcp_runs(CABLE);
    for value in ["", "ON", "maybe", "0"] {
        lan.stack.admin_set(CABLE, value);
    }
    lan.step();
    assert_eq!(lan.stack.admin(CABLE), Admin::On, "the last state stays");
    assert_eq!(lan.stack.admin_refused(CABLE), 4);
    assert_eq!(lan.stack.iface_state(CABLE), IfaceState::Bound);
    assert_eq!(lan.stack.engine().dhcp_runs(CABLE).parks, runs.parks);
    assert_eq!(lan.lines("net: admin down"), 0);
}

#[test]
fn a_held_interface_asks_nothing_until_the_settings_say_on() {
    let mut lan = Lan::new(DhcpScript::home(false));
    lan.stack.admin_start(CABLE, true);
    for _ in 0..3 {
        lan.step();
    }
    assert_eq!(lan.stack.admin(CABLE), Admin::Held);
    assert!(lan.asked.is_empty(), "no DISCOVER before the preference is known");
    assert_eq!(lan.stack.engine().dhcp_runs(CABLE).resumes, 0);
    assert_eq!(lan.stack.next_deadline(), None, "held waits for the value, not for a clock");
    assert_eq!(lan.lines("net: admin held (settings)"), 1);
    assert_eq!(lan.lines("net: state if=0 medium=eth admin=held link=up"), 1);
    assert_eq!(lan.lines("netstackd: chain N1 link up"), 0);

    // The user had switched it off: the boot stays silent, the line says off.
    lan.stack.admin_set(CABLE, "off");
    lan.step();
    assert!(lan.asked.is_empty());
    assert_eq!(lan.lines("net: admin down"), 1);
    assert_eq!(lan.lines("net: state if=0 medium=eth admin=off link=up"), 1);

    lan.stack.admin_set(CABLE, "on");
    lan.run(|l| l.stack.iface_state(CABLE) == IfaceState::Bound);
    assert_eq!(lan.lines("net: admin up"), 1);
    assert_eq!(lan.lines("netstackd: chain N1 link up"), 1);
    assert_eq!(lan.lines("net: link up"), 0, "the boot's first up is not a flap");
}

#[test]
fn a_stack_without_settings_is_on() {
    let mut lan = Lan::new(DhcpScript::home(false));
    lan.stack.admin_start(CABLE, false);
    lan.run(|l| l.stack.iface_state(CABLE) == IfaceState::Bound);
    assert_eq!(lan.lines("net: admin up (no settings)"), 1);
}
