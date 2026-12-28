// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the kind of a session (RFC-0105 §2, amendment 2026-12-28; TASK-0139 P3): `OPEN`
//! asks policyd which one the kernel's sender id gets — `net.session` a full session,
//! `net.status` a status session, neither none. A status session hears `STATUS` (link,
//! addressed, medium per interface) and may do nothing: these tests pin every refusal, that its
//! ring never holds an address or a hardware address, and that every stack client the topology
//! and the app manifests name holds the right its policy row must give it. Addresses are the
//! scripted server's (RFC 1918), hardware addresses locally administered.
//! OWNERS: @runtime @security
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: 9 tests, 6 of them rejects

use nexus_abi::shared_mem::SharedMem;
use nexus_driverkit::netring::control::OP_DESK;
use nexus_net::layout::{event, Event, IfStatus, SESSION_BYTES, SESSION_SOCK};
use nexus_net::wire::{
    self, encode_radio, medium, status, BindBody, ConnectBody, ListenBody, PingBody, WireAddr,
};
use nexus_net_os::scripted::{LEASED, SERVER};
use nexus_service_topology::{drivers_of, DevicePlane, ServiceId, REQUIRED_ROUTES};

use crate::common::{
    attach_as, device_frame, grant, leased, open, open_as, open_raw, settle, stack, Client,
    FakeSys, OTHER_MAC, SESSION, STATUS,
};
use netstackd::{Moved, Stack};

/// The lock screen's process, and a process no row names.
const GREETER: u64 = 0x6EE7;
const NOBODY: u64 = 0xB0D1;
const RADIO_MAC: [u8; 6] = [2, 0, 0, 0, 0, 9];

fn radio_driver() -> u64 {
    nexus_abi::service_id_from_name(b"wifid")
}

/// A status session of the greeter.
fn status_session(stack: &mut Stack<FakeSys>) -> Client {
    grant(stack, GREETER, STATUS);
    open_as(stack, GREETER, 1, 70, 0)
}

fn deny_lines(stack: &Stack<FakeSys>) -> usize {
    let line = format!("!cap-deny: enforcer=netstackd cap=net.session subject=0x{GREETER:016x}");
    stack.sys().witnesses.iter().filter(|l| **l == line).count()
}

fn lo(port: u16) -> WireAddr {
    WireAddr { ip: [127, 0, 0, 1], port }
}

/// The `STATUS` events in `events`, decoded; anything else fails the test.
fn statuses(events: &[Event]) -> Vec<(IfStatus, u32)> {
    events
        .iter()
        .map(|e| {
            assert_eq!((e.kind, e.sock, e.flags), (event::STATUS, SESSION_SOCK, 0), "{e:?}");
            (IfStatus::from_word(e.a).expect("a status word of the contract"), e.b)
        })
        .collect()
}

#[test]
fn test_reject_status_session_opens_a_socket() {
    let mut stack = stack();
    let greeter = status_session(&mut stack);
    let connect =
        ConnectBody { addr: lo(80), flags: 0, rx_log2: 12, tx_log2: 12, give_up_ms: 0 }.encode();
    let bind = BindBody { addr: lo(5000), rx_log2: 12, tx_log2: 12 }.encode();
    let listen =
        ListenBody { addr: lo(5353), backlog: 1, rx_log2: 12, tx_log2: 12, flags: 0 }.encode();
    let ping = PingBody { ip: [127, 0, 0, 1], seq: 1, give_up_ms: 100 }.encode();
    let ops: [(u8, &[u8]); 4] = [
        (wire::OP_TCP_CONNECT, &connect),
        (wire::OP_UDP_BIND, &bind),
        (wire::OP_TCP_LISTEN, &listen),
        (wire::OP_PING, &ping),
    ];
    for (op, body) in ops {
        let answer = greeter.call(&mut stack, 0, op, body);
        assert_eq!((answer.status, answer.moved), (status::DENY, Moved::None), "op {op:#x}");
        assert!(answer.body.is_empty(), "a refusal carries no handle");
    }
    // The refusal is the session's kind: no `net.connect` or `net.bind` question was asked on
    // the greeter's behalf, and the engine holds no socket for it.
    assert!(stack.sys().asked.is_empty());
    assert_eq!(stack.counters().denied, 4, "each one is counted");
    assert_eq!(deny_lines(&stack), 4);
    // Every other op too — one the table does not know as well; the lines are bounded, the
    // count is not.
    for op in [wire::OP_TCP_ACCEPT, wire::OP_UDP_JOIN, wire::OP_RESOLVE, wire::OP_CLOSE, 0x7E] {
        assert_eq!(greeter.call(&mut stack, 0, op, &[]).status, status::DENY, "op {op:#x}");
    }
    assert_eq!((stack.counters().denied, deny_lines(&stack)), (9, 4));
    assert_eq!(stack.counters().malformed, 0, "no body of a status session is read");
    // It may end itself.
    assert_eq!(greeter.call(&mut stack, 0, wire::OP_CLOSE_SESSION, &[]).status, status::OK);
    assert_eq!(stack.sessions(), 0);
}

#[test]
fn test_reject_status_session_reads_if_info() {
    let mut stack = stack();
    let (_wire, now) = leased(&mut stack);
    let greeter = status_session(&mut stack);
    for body in [&[][..], &[0], &[1]] {
        let answer = greeter.call(&mut stack, now, wire::OP_IF_INFO, body);
        assert_eq!(answer.status, status::DENY);
        assert!(answer.body.is_empty(), "no level, so no address and no hardware address");
    }
    assert_eq!(stack.counters().denied, 3);
    // The same question in a full session is answered: the refusal is the kind's.
    let full = open(&mut stack, 0xC11E, 1, 50);
    assert_eq!(full.call(&mut stack, now, wire::OP_IF_INFO, &[]).status, status::OK);
}

#[test]
fn test_reject_status_session_asks_for_the_radio() {
    let mut stack = stack();
    let _radio = attach_as(&mut stack, radio_driver(), 200, RADIO_MAC);
    let desk = device_frame(&mut stack, radio_driver(), OP_DESK, Some(0xD35C));
    assert!(desk.cap_taken && stack.desk(netstackd::RADIO).is_some(), "a desk is held");
    // Even a subject policyd would admit to the radio gets nothing through a status session:
    // the gate is not asked, and nothing says whether a radio exists.
    grant(&mut stack, GREETER, "net.survey");
    let greeter = status_session(&mut stack);
    let answer = greeter.call(&mut stack, 0, wire::OP_RADIO, &encode_radio(0));
    assert_eq!((answer.status, answer.moved), (status::DENY, Moved::None));
    assert!(answer.body.is_empty());
    assert!(stack.sys().cap_asked.is_empty(), "`net.survey` is never asked for it");
    assert_eq!((stack.counters().denied, deny_lines(&stack)), (1, 1));
}

#[test]
fn test_reject_open_without_a_session_right() {
    let mut stack = stack();
    for round in 1..=2u32 {
        let (answer, object) = open_raw(&mut stack, NOBODY, 1, Some(80 + round)).expect("told");
        assert_eq!((answer.status, answer.slots, answer.max_sockets), (status::DENY, 0, 0));
        assert!(object.is_none(), "no session object without a right");
        assert!(stack.sys().closed.contains(&(80 + round)), "its endpoint is closed");
        assert_eq!(stack.sessions(), 0);
        assert_eq!((stack.counters().denied, stack.counters().open_refused), (round, round));
    }
    // Both rights were asked for the kernel's sender id, both times: a refusal is not remembered.
    let asked: Vec<_> = [SESSION, STATUS, SESSION, STATUS].map(|c| (NOBODY, c.to_string())).into();
    assert_eq!(stack.sys().open_asked, asked);
    let line = format!("!cap-deny: enforcer=netstackd cap=net.session subject=0x{NOBODY:016x}");
    assert_eq!(stack.sys().witnesses, [line.clone(), line]);
    // A call on the session that was never made finds none.
    let answer = crate::common::call(&mut stack, 0, NOBODY, 1, wire::OP_IF_INFO, &[]);
    assert_eq!(answer.status, status::NOT_FOUND);
    // The right, once given, is the kernel id's — and nothing in the request picks the kind.
    grant(&mut stack, NOBODY, STATUS);
    let client = open_as(&mut stack, NOBODY, 1, 90, 0);
    assert_eq!(client.call(&mut stack, 0, wire::OP_IF_INFO, &[]).status, status::DENY);
    // An unattributed sender is refused without a question.
    let before = stack.sys().open_asked.len();
    let (answer, _) = open_raw(&mut stack, 0, 1, Some(91)).expect("told");
    assert_eq!(answer.status, status::DENY);
    assert_eq!(stack.sys().open_asked.len(), before);
}

#[test]
fn test_reject_open_when_policyd_is_unreachable() {
    let mut stack = stack();
    grant(&mut stack, 0xC11E, SESSION);
    grant(&mut stack, GREETER, STATUS);
    stack.sys_mut().policyd_down = true;
    for (sender, cap) in [(0xC11E, 60), (GREETER, 61)] {
        let (answer, object) = open_raw(&mut stack, sender, 1, Some(cap)).expect("told");
        assert_eq!((answer.status, answer.max_sockets), (status::DENY, 0), "fail closed");
        assert!(object.is_none() && stack.sys().closed.contains(&cap));
    }
    assert_eq!((stack.sessions(), stack.counters().denied), (0, 2));
    // policyd back: nothing of the outage was remembered, each gets its own kind.
    stack.sys_mut().policyd_down = false;
    let _full = open_as(&mut stack, 0xC11E, 1, 62, 64);
    let _status = open_as(&mut stack, GREETER, 1, 63, 0);
    // The admission is remembered for the boot, with its kind: no further question.
    let asked = stack.sys().open_asked.len();
    stack.sys_mut().policyd_down = true;
    let _full = open_as(&mut stack, 0xC11E, 2, 64, 64);
    let _status = open_as(&mut stack, GREETER, 2, 65, 0);
    assert_eq!(stack.sys().open_asked.len(), asked);
}

#[test]
fn test_reject_a_status_holder_never_becomes_full_by_asking_again() {
    let mut stack = stack();
    let first = status_session(&mut stack);
    // The same pair again, another number, a body that asks for more: the kind stays.
    let again = open_as(&mut stack, GREETER, 1, 71, 0);
    let other = open_as(&mut stack, GREETER, 2, 72, 0);
    let request = crate::common::frame(wire::OP_OPEN, 3, &[1]);
    let incoming = netstackd::Incoming { sender: GREETER, frame: &request, cap: Some(73) };
    assert!(stack.on_request(0, incoming).cap_taken);
    assert_eq!(stack.sessions(), 2, "an `OPEN` with a body makes no session");
    for client in [&first, &again, &other] {
        assert_eq!(client.bind(&mut stack, lo(0)).status, status::DENY);
    }
}

#[test]
fn status_session_hears_link_and_medium_and_no_address() {
    let mut stack = stack();
    let (cable, now) = leased(&mut stack);
    let _radio = attach_as(&mut stack, radio_driver(), 200, RADIO_MAC);
    settle(&mut stack, now);
    let mut full = open(&mut stack, 0xC11E, 1, 50);
    let mut greeter = status_session(&mut stack);

    // At `OPEN`: one level per interface, in the order of their numbers.
    let heard = statuses(&greeter.events());
    let (wired, radio) = (heard[0].0, heard[1].0);
    assert_eq!(heard.len(), 2);
    assert_eq!(
        wired,
        IfStatus { ifindex: 0, present: true, link: true, addressed: true, medium: 1 }
    );
    assert_eq!((radio.ifindex, radio.present, radio.medium), (1, true, medium::WLAN));
    assert!(!radio.addressed, "nobody leased the radio an address");

    // The cable is pulled: one `STATUS` for that interface, its counter moved.
    cable.side.set_link(0);
    settle(&mut stack, now);
    let after = statuses(&greeter.events());
    assert_eq!(after.len(), 1, "one event per change of the word");
    assert_eq!(
        after[0].0,
        IfStatus { ifindex: 0, present: true, link: false, addressed: false, medium: 1 }
    );
    assert!(after[0].1 > heard[0].1, "the counter moves with the word");
    // Nothing changed: nothing is said.
    settle(&mut stack, now);
    assert!(greeter.events().is_empty());

    // The full session heard the address and the link edge, and no `STATUS`.
    let others = full.events();
    assert!(
        others.iter().any(|e| e.kind == event::ADDR)
            && others.iter().any(|e| e.kind == event::LINK)
    );
    assert!(others.iter().all(|e| e.kind != event::STATUS));

    // The status session's object, byte for byte: no address of the lease, no server, no
    // hardware address of either device — while the full session's ring does hold the address.
    let holds = |client: &Client, needle: &[u8]| {
        let mut raw = vec![0u8; SESSION_BYTES];
        client.mem.read(0, &mut raw);
        raw.windows(needle.len()).any(|w| w == needle)
    };
    assert!(holds(&full, &LEASED), "the scan finds an address where one was written");
    for needle in [&LEASED[..], &SERVER[..], &OTHER_MAC[..], &RADIO_MAC[..]] {
        assert!(!holds(&greeter, needle), "the status ring holds {needle:?}");
    }
}

/// The `[allow]` row of `subject` in the policy tree's base file.
fn policy_row(subject: &str) -> Vec<String> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../policies/base.toml");
    let base = std::fs::read_to_string(path).expect("policies/base.toml");
    let allow = base.split("\n[").next().expect("the [allow] table comes first");
    let row = allow.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        (key.trim().trim_matches('"') == subject).then_some(value)
    });
    let caps = row.unwrap_or_else(|| panic!("policies/base.toml has no [allow] row for {subject}"));
    caps.split('"').skip(1).step_by(2).map(str::to_string).collect()
}

/// Every service the topology gives a leg to the stack opens a session there, the plane's
/// drivers excepted (they `ATTACH`) and execd (it hands its leg to an app, checked below): its
/// policy row must name `net.session`, or `OPEN` refuses it on the next boot.
#[test]
fn every_stack_client_of_the_topology_holds_net_session() {
    let mut clients = 0;
    for (from, to) in REQUIRED_ROUTES {
        let driver = drivers_of(DevicePlane::Net).any(|d| d == *from);
        if *to != ServiceId::Netstackd || driver || *from == ServiceId::Execd {
            continue;
        }
        clients += 1;
        let row = policy_row(from.name());
        assert!(
            row.iter().any(|c| c == SESSION),
            "{} has a leg to netstackd and no `net.session` in policies/base.toml",
            from.name()
        );
    }
    assert!(clients >= 5, "time-syncd, fetchd, ingressd, dsoftbusd, selftest-client at least");
}

/// An app that declares `NETWORK` holds `net.session`; one that declares `NETWORK_STATUS` holds
/// `net.status` and nothing else of the network (the process that takes the password).
#[test]
fn every_app_with_a_network_permission_holds_its_right() {
    let apps = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../userspace/apps");
    let (mut full, mut status_only) = (0, 0);
    for entry in std::fs::read_dir(apps).expect("userspace/apps").flatten() {
        let Ok(manifest) = std::fs::read_to_string(entry.path().join("manifest.toml")) else {
            continue;
        };
        let caps = manifest.lines().find(|l| l.starts_with("caps")).unwrap_or("");
        let name = entry.file_name().to_string_lossy().into_owned();
        if caps.contains("\"nexus.permission.NETWORK\"") {
            full += 1;
            let row = policy_row(&format!("app:{name}"));
            assert!(row.iter().any(|c| c == SESSION), "app:{name} lacks `net.session`");
        }
        if caps.contains("\"nexus.permission.NETWORK_STATUS\"") {
            status_only += 1;
            let row = policy_row(&format!("app:{name}"));
            assert!(row.iter().any(|c| c == STATUS), "app:{name} lacks `net.status`");
            let more: Vec<_> =
                row.iter().filter(|c| c.starts_with("net.") && *c != STATUS).collect();
            assert!(more.is_empty(), "app:{name} holds {more:?} beside `net.status`");
            assert!(!caps.contains("\"nexus.permission.NETWORK\""), "{name} declares both");
        }
    }
    assert!(full >= 2 && status_only >= 1, "Settings, the shell and the greeter at least");
}
