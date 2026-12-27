// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the data path of socket contract v2 (RFC-0105 §2 "Sockets", "Events", "Timers"):
//! TCP connect/listen/accept and a byte stream over `lo` through the socket objects' windows,
//! the FIN as `CLOSED`, a port held by one listener, a handshake ended by its give-up through
//! the stack's one deadline alone, UDP records and a ping over `lo`, and the park rule (every
//! session's kick word armed first; a wake goes only to the client its event is for).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: 8 tests, 1 of them a reject

use nexus_abi::shared_mem::SharedMem;
use nexus_net::layout::{event, tcp as word, Event, SESSION_NEED_KICK, SESSION_SOCK};
use nexus_net::window::ClientWindow;
use nexus_net::wire::{self, status, ConnectBody, ListenBody, PingBody, WireAddr};
use nexus_net_os::store::ObjectMem;
use nexus_net_os::TcpState;

use crate::common::{attach, settle, stack, Answer, Client, FakeSys, UdpClient, NODE_A};
use netstackd::{Moved, Stack, CABLE};

const A: u64 = 0xA11CE;
const B: u64 = 0xB0B;

fn lo(port: u16) -> WireAddr {
    WireAddr { ip: [127, 0, 0, 1], port }
}

fn connect(stack: &mut Stack<FakeSys>, client: &Client, to: WireAddr, give_up_ms: u32) -> Answer {
    let body = ConnectBody { addr: to, flags: 0, rx_log2: 12, tx_log2: 12, give_up_ms }.encode();
    client.call(stack, 0, wire::OP_TCP_CONNECT, &body)
}

fn listen(stack: &mut Stack<FakeSys>, client: &Client, at: WireAddr) -> Answer {
    let body = ListenBody { addr: at, backlog: 2, rx_log2: 12, tx_log2: 12, flags: 0 }.encode();
    client.call(stack, 0, wire::OP_TCP_LISTEN, &body)
}

fn has(events: &[Event], kind: u8, sock: u32) -> bool {
    events.iter().any(|e| e.kind == kind && e.sock == sock)
}

/// A client's TCP object: its view and its window.
struct Stream {
    view: ObjectMem,
    win: ClientWindow,
}

impl Stream {
    fn of(stack: &Stack<FakeSys>, moved: Moved) -> Self {
        let Moved::Tcp(r) = moved else { panic!("a TCP socket moves its object") };
        let object = stack.engine().tcp_object(r).expect("the object");
        let win = ClientWindow::new(object.rx_log2(), object.tx_log2()).expect("sizes");
        Self { view: object.client_view(), win }
    }

    fn send(&mut self, bytes: &[u8]) {
        let room = self.win.lease(&self.view).expect("a lease once connected");
        assert!(room >= bytes.len());
        assert_eq!(self.win.write(&self.view, bytes), bytes.len());
        assert!(self.win.commit(&self.view));
    }

    fn recv(&mut self) -> Vec<u8> {
        let mut out = vec![0u8; self.win.readable(&self.view)];
        let n = self.win.read(&self.view, &mut out);
        // `true` would ask for a KICK; the host test's turn reads the words anyway.
        let _kick = self.win.consume(&self.view, n);
        out.truncate(n);
        out
    }

    fn state(&self) -> u32 {
        self.view.load32(word::STATE)
    }
}

#[test]
fn tcp_over_lo_connects_accepts_carries_bytes_and_ends_with_fin() {
    let mut stack = stack();
    let mut alice = open_pair(&mut stack, A);
    let mut bob = open_pair(&mut stack, B);
    let listener = listen(&mut stack, &bob, lo(8080));
    assert_eq!((listener.status, listener.moved), (status::OK, Moved::None));
    let dialed = connect(&mut stack, &alice, lo(8080), 1_000);
    assert_eq!(dialed.status, status::OK);
    let mut out = Stream::of(&stack, dialed.moved);
    let mut peer = [0u8; wire::ADDR_LEN];
    out.view.read(word::PEER, &mut peer);
    assert_eq!(peer, lo(8080).encode(), "the peer the client asked for");
    settle(&mut stack, 1);
    assert!(has(&alice.events(), event::CONNECTED, dialed.sock()));
    assert!(has(&bob.events(), event::ACCEPTED, listener.sock()), "on the listener");
    assert_ne!(out.state() & word::ESTABLISHED, 0);
    // The connection moves out of the backlog with its object.
    let accepted = bob.call(&mut stack, 2, wire::OP_TCP_ACCEPT, &listener.sock().to_le_bytes());
    assert_eq!(accepted.status, status::OK);
    assert_eq!(accepted.body.len(), 4 + wire::ADDR_LEN);
    // The accepted peer is the dialer's own local address, as the library holds it.
    let mut dialer_local = [0u8; wire::ADDR_LEN];
    out.view.read(word::LOCAL, &mut dialer_local);
    assert_eq!(&accepted.body[4..], &dialer_local[..], "TCP_ACCEPT names the dialer");
    assert!(wire::WireAddr::decode(&accepted.body[4..]).is_ok(), "a real address");
    let mut inn = Stream::of(&stack, accepted.moved);
    assert_eq!(
        bob.call(&mut stack, 2, wire::OP_TCP_ACCEPT, &listener.sock().to_le_bytes()).status,
        status::EMPTY,
        "one connection, one accept"
    );
    out.send(b"hello, contract v2");
    settle(&mut stack, 3);
    assert!(has(&bob.events(), event::READABLE, accepted.sock()));
    assert_eq!(inn.recv(), b"hello, contract v2");
    // FIN after what was committed: the peer reads it as `CLOSED` (a = 0) and a level.
    assert_eq!(
        alice.call(&mut stack, 4, wire::OP_SHUTDOWN, &dialed.sock().to_le_bytes()).status,
        status::OK
    );
    assert_ne!(out.state() & word::TX_SHUT, 0);
    settle(&mut stack, 5);
    let ended = bob.events();
    assert!(ended.iter().any(|e| (e.kind, e.sock, e.a) == (event::CLOSED, accepted.sock(), 0)));
    assert_ne!(inn.state() & word::RX_EOF, 0);
    assert_eq!(inn.state() & word::RESET, 0, "a FIN, not a reset");
}

#[test]
fn test_reject_a_second_listener_on_a_held_port() {
    let mut stack = stack();
    let alice = open_pair(&mut stack, A);
    let bob = open_pair(&mut stack, B);
    assert_eq!(listen(&mut stack, &alice, lo(9000)).status, status::OK);
    // The library would let both listen; the contract gives a port to one listener.
    assert_eq!(listen(&mut stack, &bob, lo(9000)).status, status::ADDR_IN_USE);
    assert_eq!(
        listen(&mut stack, &bob, WireAddr { ip: [0; 4], port: 9000 }).status,
        status::ADDR_IN_USE,
        "the wildcard overlaps"
    );
    assert_eq!(listen(&mut stack, &bob, lo(9001)).status, status::OK);
    // Port 0 is no listening address.
    assert_eq!(listen(&mut stack, &bob, lo(0)).status, status::MALFORMED);
}

#[test]
fn a_closed_listener_on_lo_refuses_and_the_dialer_hears_error() {
    let mut stack = stack();
    let mut alice = open_pair(&mut stack, A);
    let dialed = connect(&mut stack, &alice, lo(9100), 1_000);
    assert_eq!(dialed.status, status::OK);
    settle(&mut stack, 1);
    let seen = alice.events();
    assert!(seen
        .iter()
        .any(|e| (e.kind, e.sock, e.a) == (event::ERROR, dialed.sock(), u32::from(status::IO))));
    assert!(!has(&seen, event::CONNECTED, dialed.sock()));
}

#[test]
fn a_handshake_nobody_answers_ends_at_its_give_up_by_the_deadline_alone() {
    let mut stack = stack();
    let mut alice = open_pair(&mut stack, A);
    let _wire = attach(&mut stack, 500, NODE_A);
    settle(&mut stack, 0);
    assert!(stack.engine().addr(CABLE).is_some(), "node A's declared address");
    // A host on the wire that never answers (nothing drains the device ring).
    let dialed = connect(&mut stack, &alice, WireAddr { ip: [10, 42, 0, 99], port: 80 }, 250);
    assert_eq!(dialed.status, status::OK);
    settle(&mut stack, 0);
    let give_up = 250_000_000;
    let mut now = 0u64;
    // The clock moves only to the stack's own deadline, never by a period of ours.
    for _ in 0..64 {
        let Some(at) = stack.next_deadline() else { break };
        assert!(at <= give_up, "the give-up bounds the deadline ({at})");
        now = at.max(now + 1);
        stack.deadline_taken();
        settle(&mut stack, now);
        if now >= give_up {
            break;
        }
    }
    let seen = alice.events();
    let timed_out = u32::from(status::TIMED_OUT);
    assert!(seen.iter().any(|e| (e.kind, e.sock, e.a) == (event::ERROR, dialed.sock(), timed_out)));
    let Moved::Tcp(r) = dialed.moved else { panic!("an object") };
    let object = stack.engine().tcp_object(r).expect("the object stays until CLOSE");
    assert_eq!(object.client_view().load32(word::ERROR), timed_out);
    assert!(matches!(stack.engine().tcp_state(r), None | Some(TcpState::Closed)));
    assert_eq!(
        alice.call(&mut stack, now, wire::OP_CLOSE, &dialed.sock().to_le_bytes()).status,
        status::OK
    );
}

#[test]
fn the_stack_parks_only_after_arming_every_session() {
    let mut stack = stack();
    let alice = open_pair(&mut stack, A);
    let bob = open_pair(&mut stack, B);
    for client in [&alice, &bob] {
        client.mem.store32(SESSION_NEED_KICK, 0);
    }
    settle(&mut stack, 0);
    for client in [&alice, &bob] {
        let armed = client.mem.load32(SESSION_NEED_KICK);
        assert_eq!(armed, 1, "a word changed now finds the kick armed");
    }
    // Nothing to do: the next wake parks again at once.
    assert_eq!(settle(&mut stack, 0), 1);
    assert!(stack.sys().notified.is_empty(), "no event, no wake");
}

#[test]
fn an_event_wakes_only_its_own_sleeping_client() {
    let mut stack = stack();
    let mut alice = open_pair(&mut stack, A);
    let mut bob = open_pair(&mut stack, B);
    assert!(alice.sleep() && bob.sleep(), "both clients sleep on their rings");
    let dialed = connect(&mut stack, &alice, lo(9200), 1_000);
    assert_eq!(dialed.status, status::OK);
    settle(&mut stack, 1);
    // Alice's ERROR (nobody listens) wakes Alice's endpoint once, and nobody else's.
    assert_eq!(stack.sys().notified, vec![alice.endpoint]);
    assert!(has(&alice.events(), event::ERROR, dialed.sock()));
    assert!(bob.events().is_empty());
}

#[test]
fn udp_records_cross_lo_between_two_sessions() {
    let mut stack = stack();
    let alice = open_pair(&mut stack, A);
    let mut bob = open_pair(&mut stack, B);
    let a = alice.bind(&mut stack, lo(5300));
    let b = bob.bind(&mut stack, lo(5301));
    assert_eq!((a.status, b.status), (status::OK, status::OK));
    let (mut a_rings, mut b_rings) =
        (UdpClient::of(&stack, a.moved), UdpClient::of(&stack, b.moved));
    // READABLE is the RX ring's empty → non-empty edge (RFC-0105 §2) — a client waits on the
    // session's events and arms nothing on the ring itself.
    a_rings.send(lo(5301), b"datagram");
    settle(&mut stack, 1);
    assert!(has(&bob.events(), event::READABLE, b.sock()), "the edge without a ring arm");
    // A second datagram while the first is unread: no new edge (the level is already up).
    a_rings.send(lo(5301), b"second");
    settle(&mut stack, 1);
    assert!(!has(&bob.events(), event::READABLE, b.sock()), "no edge while not empty");
    assert_eq!(b_rings.recv(), Some((lo(5300), b"datagram".to_vec())), "the sender's address");
    assert_eq!(b_rings.recv(), Some((lo(5300), b"second".to_vec())));
    assert_eq!(b_rings.recv(), None);
}

#[test]
fn a_ping_over_lo_is_a_session_event_with_its_sequence() {
    let mut stack = stack();
    let mut alice = open_pair(&mut stack, A);
    let ping = PingBody { ip: [127, 0, 0, 1], seq: 7, give_up_ms: 100 }.encode();
    assert_eq!(alice.call(&mut stack, 0, wire::OP_PING, &ping).status, status::OK);
    settle(&mut stack, 1);
    let seen = alice.events();
    assert!(seen.iter().any(|e| (e.kind, e.sock, e.a) == (event::PING, SESSION_SOCK, 7)));
}

/// One session of `sender` (number 1, event endpoint `100 + sender % 100`).
fn open_pair(stack: &mut Stack<FakeSys>, sender: u64) -> Client {
    crate::common::open(stack, sender, 1, 100 + (sender % 100) as u32)
}
