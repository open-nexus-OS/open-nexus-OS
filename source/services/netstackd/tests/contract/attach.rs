// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the driver's `ATTACH` (RFC-0105 §1 "Control") and what follows from it: who may
//! attach a device, the three frames against a real device object, the declared address
//! profile and its markers, `SELFTEST: net iface ok` only once the device is attached, wired
//! and up, `IF_INFO`, the `ADDR` event.
//! OWNERS: @runtime @drivers
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: 7 tests, 4 of them rejects

use netstackd::os::address::profile_for;
use netstackd::{Moved, CABLE};
use nexus_abi::shared_mem::SharedMem;
use nexus_driverkit::netring::control::{OP_ATTACH, OP_NOTIFY, OP_RING};
use nexus_driverkit::netring::{object_bytes, MAX_BUFFERS, STATE_ATTACHED};
use nexus_net::layout::{event, SESSION_SOCK};
use nexus_net::wire::{self, status};
use nexus_net_os::dhcp::AddrProfile;
use nexus_net_os::store::SharedObject;

use crate::common::{
    attach, device, device_frame, driver_id, open, settle, stack, NODE_A, OTHER_MAC,
};

const IFACE_OK: &str = "SELFTEST: net iface ok";

#[test]
fn test_reject_attach_from_a_non_driver() {
    let mut stack = stack();
    let impostor = nexus_abi::service_id_from_name(b"netstackd-fan");
    let wire = device(&mut stack, 500, NODE_A);
    for (op, cap) in [(OP_ATTACH, 500), (OP_NOTIFY, 501), (OP_RING, 502)] {
        let outcome = device_frame(&mut stack, impostor, op, Some(cap));
        assert!(outcome.reply.is_none(), "not answered");
        assert!(outcome.cap_taken, "its capability is closed here");
    }
    assert_eq!(stack.sys().closed, vec![500, 501, 502]);
    assert!(stack.sys().mapped.is_empty(), "the object is closed UNMAPPED");
    assert_eq!(stack.counters().attach_refused, 3);
    assert_eq!(
        stack
            .sys()
            .lines_starting("netstackd: attach refused (the sender is not a net plane driver)"),
        3
    );
    assert!(stack.engine().device(CABLE).is_none());
    assert_ne!(wire.side.stack_state(), STATE_ATTACHED);
    settle(&mut stack, 0);
    assert!(!stack.sys().has_line(IFACE_OK));
    // An unattributed sender is nobody's driver either.
    let outcome = device_frame(&mut stack, 0, OP_ATTACH, Some(503));
    assert!(outcome.cap_taken && stack.sys().closed.contains(&503));
}

#[test]
fn test_reject_attach_beyond_iface_bound() {
    // One interface per medium: the driver that attached first holds it. The Net plane's other
    // driver of the cable is a driver, but its device would be a second cable.
    let mut stack = stack();
    let first = attach(&mut stack, 500, OTHER_MAC);
    settle(&mut stack, 0);
    let other = nexus_abi::service_id_from_name(b"emacd");
    assert_ne!(other, driver_id());
    let second = device(&mut stack, 700, NODE_A);
    for (op, cap) in [(OP_ATTACH, 700), (OP_NOTIFY, 701), (OP_RING, 702)] {
        let outcome = device_frame(&mut stack, other, op, Some(cap));
        assert!(outcome.reply.is_none() && outcome.cap_taken, "refused, its capability closed");
    }
    assert!(!stack.sys().mapped.contains(&700), "the second object is closed UNMAPPED");
    assert_eq!(stack.counters().attach_refused, 3);
    assert_eq!(
        stack
            .sys()
            .lines_starting("netstackd: attach refused (another driver holds the interface)"),
        3
    );
    assert_ne!(second.side.stack_state(), STATE_ATTACHED);
    // The interface is untouched: its device, its doorbell, its DHCP unit (one resume).
    assert!(stack.engine().device(CABLE).is_some_and(|d| d.mac() == OTHER_MAC));
    assert_eq!(first.side.stack_state(), STATE_ATTACHED);
    assert!(!stack.sys().closed.contains(&502));
    assert_eq!(stack.sys().lines_starting("net: link down"), 0);
    let runs = stack.engine().dhcp_runs(CABLE);
    assert_eq!((runs.resumes, runs.parks), (1, 0));
}

#[test]
fn the_driver_attaches_in_three_frames_and_the_declared_address_comes_up() {
    let mut stack = stack();
    let mut early = open(&mut stack, 7, 1, 100);
    let driver = driver_id();
    let wire = device(&mut stack, 500, NODE_A);
    // Frame 1: the object. Attached, but not wired: the stack cannot wake the driver yet.
    let first = device_frame(&mut stack, driver, OP_ATTACH, Some(500));
    assert!(first.cap_taken && first.reply.is_none());
    assert_eq!(stack.sys().mapped, vec![500]);
    assert_eq!(wire.side.stack_state(), STATE_ATTACHED);
    settle(&mut stack, 0);
    assert!(!stack.sys().has_line(IFACE_OK), "no doorbell yet");
    // Frame 2: the answer moves the stack's notify endpoint.
    let second = device_frame(&mut stack, driver, OP_NOTIFY, Some(501));
    let reply = second.reply.expect("answered");
    assert_eq!(reply.bytes(), [b'N', b'D', 1, 0x82, 0, 0, 0, 0]);
    assert_eq!(reply.moved, Moved::DeviceNotify);
    // Frame 3: the doorbell — one notify on it, at once.
    let third = device_frame(&mut stack, driver, OP_RING, Some(502));
    assert!(third.cap_taken);
    assert_eq!(stack.sys().notified.iter().filter(|c| **c == 502).count(), 1);
    settle(&mut stack, 0);
    assert_eq!(stack.sys().lines_starting(IFACE_OK), 1);
    // Node A's address is declared, not leased, and never a fallback.
    assert!(stack.sys().has_line("net: static address 10.42.0.10/24 (profile os2vm)"));
    assert!(stack.sys().has_line("net: smoltcp iface up 10.42.0.10"));
    assert_eq!(stack.sys().lines_starting("net: dhcp"), 0);
    assert_eq!(stack.sys().settled, 1);
    // The address is an event for the session that was open …
    let addr = u32::from_le_bytes([10, 42, 0, 10]);
    let seen = early.events();
    assert!(seen
        .iter()
        .any(|e| (e.kind, e.sock, e.a, e.b) == (event::ADDR, SESSION_SOCK, addr, 24 | 1 << 8)));
    // … and the first edge of one opened later.
    let mut late = open(&mut stack, 8, 1, 200);
    let first_event = late.events();
    assert_eq!((first_event[0].kind, first_event[0].a), (event::ADDR, addr));
    // `IF_INFO` reads the same levels.
    let info = late.call(&mut stack, 0, wire::OP_IF_INFO, &[]);
    assert_eq!(info.status, status::OK);
    assert_eq!(info.body.len(), wire::IF_INFO_REPLY_LEN);
    assert_eq!(info.body[28..36], [0; 8], "a declared address names no time server");
    assert_eq!(info.body[0..4], 1u32.to_le_bytes(), "link up");
    assert_eq!(info.body[4..10], NODE_A);
    assert_eq!(
        (info.body[10], info.body[11]),
        (24, 1),
        "prefix; configured, not leased, no gateway"
    );
    assert_eq!(info.body[12..16], [10, 42, 0, 10]);
}

#[test]
fn a_nic_nobody_declared_asks_for_a_lease_and_gets_no_fallback() {
    assert!(matches!(
        profile_for(NODE_A),
        AddrProfile::Static { addr: [10, 42, 0, 10], prefix: 24, gateway: None }
    ));
    let node_b = [0x52, 0x54, 0x00, 0x12, 0x34, 0x0b];
    assert!(matches!(
        profile_for(node_b),
        AddrProfile::Static { addr: [10, 42, 0, 11], prefix: 24, gateway: None }
    ));
    assert!(matches!(profile_for(OTHER_MAC), AddrProfile::Dhcp));
    let mut stack = stack();
    let _wire = attach(&mut stack, 500, OTHER_MAC);
    // No server answers on this wire. The clock moves only by the stack's own deadline; after
    // a minute of the library's retries there is still no address and no line that claims one.
    let mut now = 0u64;
    for _ in 0..200 {
        settle(&mut stack, now);
        match stack.next_deadline() {
            Some(at) if at <= 60_000_000_000 => now = at.max(now + 1_000_000),
            _ => break,
        }
    }
    assert!(stack.sys().has_line(IFACE_OK), "the link is up without an address");
    // The only `net:` lines are the level's: it asks, and says it has no address.
    assert_eq!(
        stack.sys().lines_starting("net: "),
        stack.sys().lines_starting(wire::STATE_LINE_PREFIX)
    );
    assert!(stack.sys().lines.iter().all(|l| !l.contains("state=bound")));
    assert!(stack.sys().lines.iter().any(|l| l.contains("state=acquiring addr=none")));
    assert!(stack.engine().addr(CABLE).is_none());
    assert_eq!(stack.sys().settled, 0);
}

#[test]
fn test_reject_a_device_object_of_no_contract_size() {
    let mut stack = stack();
    let driver = driver_id();
    let _wire = device(&mut stack, 500, NODE_A);
    // The kernel says the object is larger than the largest device object.
    let largest = object_bytes(MAX_BUFFERS).expect("layout");
    stack.sys_mut().lens.insert(500, largest + 4096);
    let outcome = device_frame(&mut stack, driver, OP_ATTACH, Some(500));
    assert!(outcome.cap_taken);
    assert_eq!(stack.sys().closed, vec![500]);
    assert!(stack.sys().mapped.is_empty(), "bounded BEFORE it is mapped");
    assert_eq!(stack.counters().attach_refused, 1);
    // A capability that is no memory object at all.
    let outcome = device_frame(&mut stack, driver, OP_ATTACH, Some(600));
    assert!(outcome.cap_taken && stack.sys().closed.contains(&600));
    assert!(stack.engine().device(CABLE).is_none());
}

#[test]
fn test_reject_a_device_object_without_a_device_header() {
    let mut stack = stack();
    let driver = driver_id();
    let len = object_bytes(64).expect("layout");
    let zeros = SharedObject::new(len).expect("object");
    let view = zeros.peer_view();
    stack.sys_mut().objects.insert(500, zeros);
    stack.sys_mut().lens.insert(500, len);
    let outcome = device_frame(&mut stack, driver, OP_ATTACH, Some(500));
    assert!(outcome.cap_taken);
    assert_eq!(stack.sys().mapped, vec![500]);
    assert!(stack
        .sys()
        .has_line("netstackd: attach refused (the device header is not a device ring)"));
    assert!(stack.engine().device(CABLE).is_none());
    assert_eq!(view.load32(128), 0, "nothing was written into what is no device object");
    // The driver's next frame is told: no notify endpoint moves.
    let second = device_frame(&mut stack, driver, OP_NOTIFY, Some(501));
    let reply = second.reply.expect("answered");
    assert_eq!(reply.bytes(), [b'N', b'D', 1, 0x82, 1, 0, 0, 0]);
    assert_eq!(reply.moved, Moved::None);
    // A doorbell without a device is closed, not kept.
    let third = device_frame(&mut stack, driver, OP_RING, Some(502));
    assert!(third.cap_taken && stack.sys().closed.contains(&502));
    assert!(stack.sys().notified.is_empty());
}

#[test]
fn a_second_attach_replaces_the_device_and_sockets_live_on() {
    let mut stack = stack();
    let client = open(&mut stack, 7, 1, 100);
    let _old = attach(&mut stack, 500, NODE_A);
    settle(&mut stack, 0);
    let local = wire::WireAddr { ip: [0; 4], port: 5000 };
    assert_eq!(client.bind(&mut stack, local).status, status::OK);
    // The driver restarted: its new object, its new doorbell.
    let new = attach(&mut stack, 600, NODE_A);
    settle(&mut stack, 0);
    assert!(stack.sys().closed.contains(&502), "the old doorbell is closed");
    assert_eq!(new.side.stack_state(), STATE_ATTACHED);
    assert_eq!(stack.sys().lines_starting(IFACE_OK), 1, "said once per boot");
    assert_eq!(client.bind(&mut stack, local).status, status::ADDR_IN_USE, "the socket lived on");
    assert!(stack.engine().device(CABLE).is_some_and(|d| d.mac() == NODE_A));
}
