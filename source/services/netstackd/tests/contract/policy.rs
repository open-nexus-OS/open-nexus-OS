// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the policy seam at the control plane (RFC-0105 §2 "Policy", RFC-0091): deny by
//! default through policyd for the kernel's sender id; a refusal is never remembered, an
//! admission is; an unattributed sender and an unreachable policyd are refused; a UDP record's
//! destination meets policy at its first use on a socket; an un-profiled subject is refused;
//! port 0 (the echo) never reaches policy from a transport op; a client UDP socket (port 0)
//! asks no `net.bind` and hears only from the remotes it was admitted to reach.
//! OWNERS: @runtime @security
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: 10 tests, 8 of them rejects

use nexus_abi::policyd::{ABI_CLASS_NET_BIND, ABI_CLASS_NET_CONNECT};
use nexus_abi::shared_mem::SharedMem;
use nexus_net::layout::{udp as udp_word, EPHEMERAL_FIRST};
use nexus_net::wire::{self, status, ConnectBody, ListenBody, PingBody, WireAddr};

use crate::common::{call, frame, open, settle, stack, Asked, UdpClient};
use netstackd::{Incoming, Moved};

const A: u64 = 7;

fn lo(port: u16) -> WireAddr {
    WireAddr { ip: [127, 0, 0, 1], port }
}

fn connect(to: WireAddr) -> Vec<u8> {
    ConnectBody { addr: to, flags: 0, rx_log2: 12, tx_log2: 12, give_up_ms: 0 }.encode().to_vec()
}

fn connect_to(subject: u64, to: WireAddr) -> Asked {
    Asked { subject, class: ABI_CLASS_NET_CONNECT, addr_class: 0, port: to.port, addr: to.ip }
}

#[test]
fn test_reject_unattributed_connect() {
    let mut stack = stack();
    let _alice = open(&mut stack, A, 1, 100);
    // A frame without a kernel identity names Alice's session number: it is nobody's session,
    // nothing is made, policyd is not even asked.
    let request = frame(wire::OP_TCP_CONNECT, 1, &connect(lo(80)));
    let outcome = stack.on_request(0, Incoming { sender: 0, frame: &request, cap: Some(9000) });
    let reply = outcome.reply.expect("answered");
    assert_eq!(
        wire::decode_reply(reply.bytes(), wire::OP_TCP_CONNECT),
        Some((status::NOT_FOUND, &[][..]))
    );
    assert_eq!(reply.moved, Moved::None, "no socket object leaves");
    assert!(stack.sys().asked.is_empty());
    assert_eq!(stack.counters().foreign_session, 1);
    // Nor can it hold a session of its own to connect from (`sessions.rs`:
    // `test_reject_open_from_an_unattributed_sender`); the seam's own rule for id 0 is
    // `authz`'s unit test.
}

#[test]
fn test_reject_connect_denied_by_policy_is_asked_again_and_an_admission_is_remembered() {
    let mut stack = stack();
    let alice = open(&mut stack, A, 1, 100);
    let to = lo(80);
    stack.sys_mut().deny.push(connect_to(A, to));
    for asked in 1..=2 {
        let refused = alice.call(&mut stack, 0, wire::OP_TCP_CONNECT, &connect(to));
        assert_eq!(refused.status, status::DENY);
        assert_eq!(refused.moved, Moved::None);
        assert!(refused.body.is_empty());
        assert_eq!(stack.sys().asked.len(), asked, "a refusal is never cached");
    }
    assert_eq!(stack.counters().denied, 2);
    assert_eq!(
        stack.sys().witnesses[0],
        "!cap-deny: enforcer=netstackd class=net.connect dst=127.0.0.1:80 subject=0x0000000000000007"
    );
    // Policy changes: the next attempt is evaluated and admitted; after that it is remembered.
    stack.sys_mut().deny.clear();
    for _ in 0..3 {
        let made = alice.call(&mut stack, 0, wire::OP_TCP_CONNECT, &connect(to));
        assert_eq!(made.status, status::OK);
        assert!(matches!(made.moved, Moved::Tcp(_)));
    }
    assert_eq!(stack.sys().asked.len(), 3, "an admission is asked once");
    // The cache is per sender: another identity's first connect is its own question.
    let bob = open(&mut stack, 8, 1, 200);
    assert_eq!(bob.call(&mut stack, 0, wire::OP_TCP_CONNECT, &connect(to)).status, status::OK);
    assert_eq!(stack.sys().asked.len(), 4);
    assert_eq!(stack.sys().asked[3].subject, 8);
}

#[test]
fn test_reject_bind_and_listen_denied_by_policy() {
    let mut stack = stack();
    let alice = open(&mut stack, A, 1, 100);
    let loopback_5353 =
        Asked { subject: A, class: ABI_CLASS_NET_BIND, addr_class: 0, port: 5353, addr: [0; 4] };
    stack.sys_mut().deny.push(loopback_5353);
    assert_eq!(alice.bind(&mut stack, lo(5353)).status, status::DENY);
    let listen = ListenBody { addr: lo(5353), backlog: 1, rx_log2: 12, tx_log2: 12, flags: 0 };
    let refused = alice.call(&mut stack, 0, wire::OP_TCP_LISTEN, &listen.encode());
    assert_eq!(refused.status, status::DENY);
    assert_eq!(stack.sys().asked.len(), 2);
    assert_eq!(
        stack.sys().witnesses[0],
        "!cap-deny: enforcer=netstackd class=net.bind port=5353 addr=loopback subject=0x0000000000000007"
    );
    // The address class is part of the question: 0.0.0.0 is `any`, another rule.
    let any = WireAddr { ip: [0; 4], port: 5353 };
    assert_eq!(alice.bind(&mut stack, any).status, status::OK);
    assert_eq!(stack.sys().asked[2].addr_class, 1);
}

#[test]
fn test_reject_udp_record_to_unadmitted_destination() {
    let mut stack = stack();
    let alice = open(&mut stack, A, 1, 100);
    let (from, to, refused) = (lo(7000), lo(7001), lo(7002));
    let sender = alice.bind(&mut stack, from);
    let receiver = alice.bind(&mut stack, to);
    let questions = stack.sys().asked.len();
    let (mut tx, mut rx) =
        (UdpClient::of(&stack, sender.moved), UdpClient::of(&stack, receiver.moved));
    stack.sys_mut().deny.push(connect_to(A, refused));
    tx.send(refused, b"never");
    tx.send(to, b"first");
    settle(&mut stack, 0);
    // The refused record is dropped and counted on ITS socket; the next one arrives.
    assert_eq!(rx.recv(), Some((from, b"first".to_vec())));
    assert_eq!(rx.recv(), None);
    assert_eq!(tx.view.load32(udp_word::DROPPED), 1);
    assert_eq!(stack.counters().denied, 1);
    assert!(stack
        .sys()
        .witnesses
        .iter()
        .any(|w| w.contains("class=net.connect dst=127.0.0.1:7002")));
    assert_eq!(stack.sys().asked[questions..], [connect_to(A, refused), connect_to(A, to)]);
    // A refusal is asked again for every record; an admitted destination is asked once.
    tx.send(refused, b"never");
    tx.send(to, b"second");
    tx.send(to, b"third");
    settle(&mut stack, 0);
    assert_eq!(stack.sys().asked[questions + 2..], [connect_to(A, refused)]);
    assert_eq!(tx.view.load32(udp_word::DROPPED), 2);
    assert_eq!(rx.recv(), Some((from, b"second".to_vec())));
    assert_eq!(rx.recv(), Some((from, b"third".to_vec())));
}

#[test]
fn test_reject_ping_denied_by_policy() {
    let mut stack = stack();
    let mut alice = open(&mut stack, A, 1, 100);
    let target = WireAddr { ip: [10, 0, 2, 2], port: 0 };
    stack.sys_mut().deny.push(connect_to(A, target));
    let ping = PingBody { ip: target.ip, seq: 1, give_up_ms: 100 }.encode();
    assert_eq!(alice.call(&mut stack, 0, wire::OP_PING, &ping).status, status::DENY);
    settle(&mut stack, 0);
    assert!(alice.events().is_empty(), "no echo was started");
}

#[test]
fn test_reject_connect_to_port_zero_never_asks_policy() {
    // Port 0 is `PING`'s echo in the matcher: a transport op naming it is malformed before
    // policy, so a `ports = ["echo"]` rule can never open a TCP connection.
    let mut stack = stack();
    let alice = open(&mut stack, A, 1, 100);
    let to = WireAddr { ip: [10, 0, 2, 2], port: 0 };
    let refused = alice.call(&mut stack, 0, wire::OP_TCP_CONNECT, &connect(to));
    assert_eq!(refused.status, status::MALFORMED);
    assert_eq!(refused.moved, Moved::None);
    assert!(stack.sys().asked.is_empty(), "policy was not asked");
    assert!(stack.sys().witnesses.is_empty());
}

#[test]
fn test_reject_unprofiled_subject_at_the_network_seam() {
    // An un-profiled subject (`STATUS_UNSUPPORTED`) is refused like a deny: connect, a fixed
    // bind, ping. A client socket asks nothing — but every record it sends is refused.
    let mut stack = stack();
    let alice = open(&mut stack, A, 1, 100);
    let bob = open(&mut stack, 8, 1, 200);
    stack.sys_mut().ungoverned.push(A);
    let connect_80 = connect(lo(80));
    assert_eq!(alice.call(&mut stack, 0, wire::OP_TCP_CONNECT, &connect_80).status, status::DENY);
    assert_eq!(alice.bind(&mut stack, lo(5000)).status, status::DENY);
    let ping = PingBody { ip: [10, 0, 2, 2], seq: 1, give_up_ms: 100 }.encode();
    assert_eq!(alice.call(&mut stack, 0, wire::OP_PING, &ping).status, status::DENY);
    assert_eq!(stack.counters().denied, 3);
    let client = alice.bind(&mut stack, lo(0));
    assert_eq!(client.status, status::OK, "a client socket is no bind");
    assert_eq!(stack.sys().asked.len(), 3);
    let receiver = bob.bind(&mut stack, lo(7001));
    let (mut tx, mut rx) =
        (UdpClient::of(&stack, client.moved), UdpClient::of(&stack, receiver.moved));
    tx.send(lo(7001), b"never");
    settle(&mut stack, 0);
    assert_eq!(rx.recv(), None);
    assert_eq!(tx.view.load32(udp_word::DROPPED), 1);
    assert_eq!(stack.counters().denied, 4);
    assert_eq!(stack.sys().asked.last(), Some(&connect_to(A, lo(7001))));
}

fn local_of(client: &UdpClient) -> WireAddr {
    let mut bytes = [0u8; wire::ADDR_LEN];
    client.view.read(udp_word::LOCAL, &mut bytes);
    WireAddr::decode(&bytes).expect("LOCAL holds an address")
}

#[test]
fn client_udp_bind_asks_no_net_bind_and_picks_an_ephemeral_port() {
    let mut stack = stack();
    let alice = open(&mut stack, A, 1, 100);
    let mut ports = Vec::new();
    for ip in [[0, 0, 0, 0], [127, 0, 0, 1], [0, 0, 0, 0]] {
        let made = alice.bind(&mut stack, WireAddr { ip, port: 0 });
        assert_eq!(made.status, status::OK);
        let local = local_of(&UdpClient::of(&stack, made.moved));
        assert_eq!(local.ip, ip);
        assert!(local.port >= EPHEMERAL_FIRST, "port {} is ephemeral", local.port);
        ports.push(local.port);
    }
    assert!(stack.sys().asked.is_empty(), "no net.bind for a client socket");
    ports.sort_unstable();
    ports.dedup();
    assert_eq!(ports.len(), 3, "each client socket has its own port");
    // A fixed port still asks `net.bind`.
    assert_eq!(alice.bind(&mut stack, lo(5000)).status, status::OK);
    assert_eq!(stack.sys().asked.len(), 1);
    assert_eq!(stack.sys().asked[0].class, ABI_CLASS_NET_BIND);
}

#[test]
fn test_reject_client_udp_socket_hears_only_admitted_remotes() {
    let mut stack = stack();
    let alice = open(&mut stack, A, 1, 100);
    let bob = open(&mut stack, 8, 1, 200);
    let client = alice.bind(&mut stack, lo(0));
    let (server, other) = (bob.bind(&mut stack, lo(7001)), bob.bind(&mut stack, lo(7002)));
    let mut c = UdpClient::of(&stack, client.moved);
    let (mut s, mut o) = (UdpClient::of(&stack, server.moved), UdpClient::of(&stack, other.moved));
    let me = local_of(&c);
    // Nobody reaches the client before it sent anything.
    o.send(me, b"knock");
    settle(&mut stack, 0);
    assert_eq!(c.recv(), None);
    assert_eq!(stack.stats().unsolicited, 1);
    // It asks the server; the server's answer arrives, another port's datagram does not.
    c.send(lo(7001), b"ask");
    settle(&mut stack, 0);
    assert_eq!(s.recv(), Some((me, b"ask".to_vec())));
    s.send(me, b"answer");
    o.send(me, b"spoof");
    settle(&mut stack, 0);
    assert_eq!(c.recv(), Some((lo(7001), b"answer".to_vec())));
    assert_eq!(c.recv(), None);
    assert_eq!(stack.stats().unsolicited, 2);
    // A bound socket hears from anyone (the server got the client's datagram unasked).
}

#[test]
fn test_reject_everything_while_policyd_is_unreachable() {
    let mut stack = stack();
    let alice = open(&mut stack, A, 1, 100);
    stack.sys_mut().policyd_down = true;
    assert_eq!(
        alice.call(&mut stack, 0, wire::OP_TCP_CONNECT, &connect(lo(80))).status,
        status::DENY
    );
    assert_eq!(alice.bind(&mut stack, lo(5000)).status, status::DENY);
    assert_eq!(call(&mut stack, 0, A, 1, wire::OP_IF_INFO, &[]).status, status::OK, "no policy op");
    // It comes back: nothing of the outage was remembered.
    stack.sys_mut().policyd_down = false;
    assert_eq!(alice.bind(&mut stack, lo(5000)).status, status::OK);
}
