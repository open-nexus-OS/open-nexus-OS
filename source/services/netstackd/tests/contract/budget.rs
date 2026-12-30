// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what a session's sockets may hold together (RFC-0105 §2, amendment 2026-12-29):
//! the grant as a pure function over a grid of wishes and holdings, and one session driven
//! against its budget through the control plane — 64 sockets that each ask for the widest
//! object, carrying bytes both ways over `lo`; half of them closed and reopened while the
//! closed ones linger; a listener with a full backlog beside them; the session closed with
//! lingering sockets and opened again. At every step the session's objects stay inside the
//! budget, no socket is refused, and the header's `SIZES` word says what was granted.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: 5 tests, 1 of them a reject

use nexus_abi::shared_mem::SharedMem;
use nexus_net::layout::{page_rounded, tcp as word, tcp_sizes, udp as udp_word, udp_sizes};
use nexus_net::window::ClientWindow;
use nexus_net::wire::{
    self, status, BindBody, ConnectBody, ListenBody, WireAddr, BACKLOG_MAX, LOG2_MAX, LOG2_MIN,
    TCP_LOG2_DEFAULT,
};
use nexus_net_os::store::ObjectMem;

use crate::common::{settle, stack, Answer, Client, FakeSys};
use netstackd::os::budget::{above, floor, grant, object_bytes, Object, BUDGET, REST, SHARE};
use netstackd::{Moved, Stack};

const A: u64 = 0xA11CE;
const B: u64 = 0xB0B;
const WIDE: (u8, u8) = (LOG2_MAX, LOG2_MAX);
const PORTS: [u16; 2] = [8080, 8081];

fn lo(port: u16) -> WireAddr {
    WireAddr { ip: [127, 0, 0, 1], port }
}

fn connect(stack: &mut Stack<FakeSys>, client: &Client, to: WireAddr, wish: (u8, u8)) -> Answer {
    let body =
        ConnectBody { addr: to, flags: 0, rx_log2: wish.0, tx_log2: wish.1, give_up_ms: 1_000 };
    client.call(stack, 0, wire::OP_TCP_CONNECT, &body.encode())
}

fn listen(stack: &mut Stack<FakeSys>, client: &Client, at: WireAddr, wish: (u8, u8)) -> Answer {
    let body =
        ListenBody { addr: at, backlog: BACKLOG_MAX, rx_log2: wish.0, tx_log2: wish.1, flags: 0 };
    client.call(stack, 0, wire::OP_TCP_LISTEN, &body.encode())
}

/// A client's TCP socket: its handle, its view of the object and the window it builds from
/// what the header says was granted — as the client library does.
struct Stream {
    sock: u32,
    view: ObjectMem,
    win: ClientWindow,
    sizes: (u8, u8),
}

impl Stream {
    fn of(stack: &Stack<FakeSys>, answer: &Answer) -> Self {
        let Moved::Tcp(r) = answer.moved else { panic!("a TCP socket moves its object") };
        let object = stack.engine().tcp_object(r).expect("the object");
        let view = object.client_view();
        let sizes = tcp_sizes(view.load32(word::SIZES), view.len()).expect("the granted sizes");
        assert_eq!(sizes, (object.rx_log2(), object.tx_log2()), "the header says what was made");
        let win = ClientWindow::new(sizes.0, sizes.1).expect("sizes");
        Self { sock: answer.sock(), view, win, sizes }
    }

    fn bytes(&self) -> usize {
        page_rounded(self.view.len())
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
        let _kick = self.win.consume(&self.view, n);
        out.truncate(n);
        out
    }
}

/// The sessions under test stay inside the budget (asserted after every step).
fn inside(stack: &Stack<FakeSys>, sessions: &[&Client]) {
    for client in sessions {
        let held = stack.session_object_bytes(client.sender, client.number).expect("a session");
        assert!(held <= BUDGET, "session {:#x}/{} holds {held}", client.sender, client.number);
    }
}

/// The servers: two sessions of `B`, each with one listener that asks for the widest places.
struct Servers {
    sessions: [Client; 2],
    listeners: [u32; 2],
    accepted: Vec<Stream>,
}

impl Servers {
    fn new(stack: &mut Stack<FakeSys>) -> Self {
        let sessions =
            [crate::common::open(stack, B, 1, 201), crate::common::open(stack, B, 2, 202)];
        let listeners = [0, 1].map(|i| {
            let made = listen(stack, &sessions[i], lo(PORTS[i]), WIDE);
            assert_eq!(made.status, status::OK);
            made.sock()
        });
        Self { sessions, listeners, accepted: Vec::new() }
    }

    /// Takes every established connection out of both backlogs.
    fn accept_all(&mut self, stack: &mut Stack<FakeSys>, others: &[&Client]) {
        for i in 0..2 {
            loop {
                let body = self.listeners[i].to_le_bytes();
                let got = self.sessions[i].call(stack, 0, wire::OP_TCP_ACCEPT, &body);
                if got.status == status::EMPTY {
                    break;
                }
                assert_eq!(got.status, status::OK, "an accept is never refused for the budget");
                self.accepted.push(Stream::of(stack, &got));
                inside(stack, &[&self.sessions[0], &self.sessions[1]]);
                inside(stack, others);
            }
            let _ = self.sessions[i].events();
        }
    }

    /// Answers every stream that holds bytes with the same bytes.
    fn echo(&mut self) {
        for stream in &mut self.accepted {
            let got = stream.recv();
            if !got.is_empty() {
                stream.send(&got);
            }
        }
    }
}

/// `count` sockets of `alice`, each asking for `WIDE`, connected and accepted in batches no
/// backlog is too short for; the budget is checked after every op.
fn dial(
    stack: &mut Stack<FakeSys>,
    alice: &mut Client,
    servers: &mut Servers,
    count: usize,
    now: &mut u64,
) -> Vec<Stream> {
    let mut out: Vec<Stream> = Vec::new();
    for n in 0..count {
        let made = connect(stack, alice, lo(PORTS[n % 2]), WIDE);
        assert_eq!(made.status, status::OK, "socket {n} is granted, never refused");
        out.push(Stream::of(stack, &made));
        inside(stack, &[alice]);
        if n % 8 == 7 || n + 1 == count {
            *now += 1;
            settle(stack, *now);
            servers.accept_all(stack, &[alice]);
            let _ = alice.events();
        }
    }
    out
}

/// Every stream of `streams` sends its own bytes, the servers echo, every stream reads them back.
fn both_ways(
    stack: &mut Stack<FakeSys>,
    streams: &mut [Stream],
    servers: &mut Servers,
    now: &mut u64,
) {
    let message = |n: usize| vec![n as u8 ^ 0x5A; 64 + n];
    for (n, stream) in streams.iter_mut().enumerate() {
        assert_ne!(stream.view.load32(word::STATE) & word::ESTABLISHED, 0, "socket {n}");
        stream.send(&message(n));
    }
    *now += 1;
    settle(stack, *now);
    servers.echo();
    *now += 1;
    settle(stack, *now);
    for (n, stream) in streams.iter_mut().enumerate() {
        assert_eq!(stream.recv(), message(n), "socket {n} ({:?}) carries both ways", stream.sizes);
    }
}

fn close(stack: &mut Stack<FakeSys>, client: &Client, sock: u32) {
    assert_eq!(client.call(stack, 0, wire::OP_CLOSE, &sock.to_le_bytes()).status, status::OK);
}

#[test]
fn test_reject_session_over_its_socket_budget() {
    let mut stack = stack();
    let mut now = 0u64;
    let mut alice = crate::common::open(&mut stack, A, 1, 101);
    let mut servers = Servers::new(&mut stack);

    // 64 sockets that each ask for 2^20 both ways: 134 MiB if every wish were granted.
    let mut streams = dial(&mut stack, &mut alice, &mut servers, 64, &mut now);
    assert_eq!(streams[0].sizes, WIDE, "the first get what they asked for");
    let last = streams[63].sizes;
    assert!(last != WIDE && last.0 >= LOG2_MIN && last.1 >= LOG2_MIN, "the last get less");
    assert!(streams[63].bytes() >= 20 << 10, "and still tens of KiB");
    assert!(streams.windows(2).all(|w| w[0].bytes() >= w[1].bytes()), "later is never more");
    let sum: usize = streams.iter().map(Stream::bytes).sum();
    assert_eq!(stack.session_object_bytes(A, 1), Some(sum), "what is held is what was handed out");
    assert!(sum <= BUDGET && 64 * object_bytes(Object::Tcp, WIDE) > 2 * BUDGET);
    assert!(stack.counters().smaller >= 40, "the smaller ones are counted");
    both_ways(&mut stack, &mut streams, &mut servers, &mut now);

    // Half of them closed: their objects linger and still count. Reopened at once, the first
    // ones get what is free beside the lingering ones — less than they ask for, never nothing.
    let reopened_from = streams.len() / 2;
    for stream in streams.drain(..reopened_from) {
        close(&mut stack, &alice, stream.sock);
        inside(&stack, &[&alice]);
    }
    let kept: usize = streams.iter().map(Stream::bytes).sum();
    let lingering = stack.session_object_bytes(A, 1).expect("the session") - kept;
    assert!(lingering > 16 << 20, "the closed sockets' objects are still held ({lingering})");
    let mut again = dial(&mut stack, &mut alice, &mut servers, reopened_from, &mut now);
    assert_ne!(again[0].sizes, WIDE, "beside the lingering ones there is no room for the widest");
    assert!(again.iter().any(|s| s.bytes() > again[0].bytes()), "room returns when they are gone");
    both_ways(&mut stack, &mut again, &mut servers, &mut now);
    both_ways(&mut stack, &mut streams, &mut servers, &mut now);
    streams.append(&mut again);
    let sum: usize = streams.iter().map(Stream::bytes).sum();
    assert_eq!(stack.session_object_bytes(A, 1), Some(sum), "nothing lingers after the turn");

    // A listener with a full backlog in every interface beside 63 sockets.
    let gone = streams.pop().expect("64 sockets");
    close(&mut stack, &alice, gone.sock);
    now += 1;
    settle(&mut stack, now);
    let before = stack.session_object_bytes(A, 1).expect("the session");
    let listener = listen(&mut stack, &alice, WireAddr { ip: [0; 4], port: 9090 }, WIDE);
    assert_eq!(listener.status, status::OK, "a listener is granted, never refused");
    let after = stack.session_object_bytes(A, 1).expect("the session");
    assert!(after - before >= usize::from(BACKLOG_MAX) * floor(Object::Tcp));
    inside(&stack, &[&alice]);

    // The session closed with 63 standing connections: they linger, and the same identity's
    // new session starts with their bytes held.
    assert_eq!(alice.call(&mut stack, now, wire::OP_CLOSE_SESSION, &[]).status, status::OK);
    let mut alice = crate::common::open(&mut stack, A, 1, 102);
    let lingering = stack.session_object_bytes(A, 1).expect("the new session");
    assert!(lingering > 0 && lingering <= BUDGET, "closing a session frees nothing early");
    let made = connect(&mut stack, &alice, lo(PORTS[0]), WIDE);
    assert_eq!(made.status, status::OK);
    let first = Stream::of(&stack, &made);
    assert!(
        first.sizes == (LOG2_MIN, LOG2_MIN)
            || above(Object::Tcp, first.sizes) <= (REST - lingering) / SHARE,
        "{:?} beside {lingering} lingering bytes",
        first.sizes
    );
    inside(&stack, &[&alice]);
    now += 1;
    settle(&mut stack, now);
    servers.accept_all(&mut stack, &[&alice]);
    assert_eq!(
        stack.session_object_bytes(A, 1),
        Some(first.bytes()),
        "the lingering ones are gone"
    );
    let made = connect(&mut stack, &alice, lo(PORTS[1]), WIDE);
    assert_eq!(Stream::of(&stack, &made).sizes, WIDE, "and the session has its room again");
    inside(&stack, &[&alice, &servers.sessions[0], &servers.sessions[1]]);
    let _ = alice.events();
}

#[test]
fn sixty_four_default_sockets_get_the_default() {
    let mut stack = stack();
    let alice = crate::common::open(&mut stack, A, 1, 101);
    let default = (TCP_LOG2_DEFAULT, TCP_LOG2_DEFAULT);
    for n in 0..64 {
        // Nobody listens: the object is made at the op, the refusal comes later as an event.
        let made = connect(&mut stack, &alice, lo(7000), default);
        assert_eq!(made.status, status::OK);
        assert_eq!(Stream::of(&stack, &made).sizes, default, "socket {n}");
    }
    assert_eq!(stack.counters().smaller, 0);
    let held = stack.session_object_bytes(A, 1).expect("the session");
    assert_eq!(held, 64 * object_bytes(Object::Tcp, default));
    assert!(held <= BUDGET);
    // The 65th is refused for the place, as before — not for the budget.
    assert_eq!(connect(&mut stack, &alice, lo(7000), default).status, status::NO_BUFS);
}

#[test]
fn a_udp_socket_is_granted_and_says_so_in_its_header() {
    let mut stack = stack();
    let alice = crate::common::open(&mut stack, A, 1, 101);
    let mut sizes = Vec::new();
    for n in 0..64u16 {
        let body = BindBody { addr: lo(6000 + n), rx_log2: LOG2_MAX, tx_log2: LOG2_MAX }.encode();
        let made = alice.call(&mut stack, 0, wire::OP_UDP_BIND, &body);
        assert_eq!(made.status, status::OK, "socket {n} is granted, never refused");
        let Moved::Udp(id) = made.moved else { panic!("UDP_BIND moves the socket object") };
        let view = stack.engine().udp_object(id).expect("object").peer_view();
        let header = nexus_driverkit::shared_ring::HEADER_BYTES;
        let got = udp_sizes(view.load32(udp_word::SIZES), view.len(), header).expect("granted");
        assert_eq!(view.len(), object_bytes(Object::Udp, got), "the object is that long");
        sizes.push(got);
        inside(&stack, &[&alice]);
    }
    assert_eq!(sizes[0], WIDE);
    assert!(sizes[63] != WIDE && sizes[63].0 >= LOG2_MIN && sizes[63].1 >= LOG2_MIN);
    assert!(stack.counters().smaller > 0);
}

/// The contract's rule, written out: halve the larger side, at equal sizes the send side.
fn by_the_rule(held: usize, wish: (u8, u8), kind: Object) -> (u8, u8) {
    let most = REST.saturating_sub(held) / SHARE;
    let (mut rx, mut tx) = wish;
    while above(kind, (rx, tx)) > most {
        if rx > tx {
            rx -= 1;
        } else {
            tx -= 1;
        }
    }
    (rx, tx)
}

#[test]
fn the_grant_over_every_wish_and_holding_on_a_grid() {
    let holdings = (0..=64).map(|n| REST / 64 * n).chain([REST - 1, REST, REST + 1, usize::MAX]);
    for held in holdings {
        for kind in [Object::Tcp, Object::Udp] {
            for rx in LOG2_MIN..=LOG2_MAX {
                for tx in LOG2_MIN..=LOG2_MAX {
                    let got = grant(held, (rx, tx), kind);
                    let at = format!("held {held} wish {rx}/{tx} {kind:?}");
                    assert!(got.0 <= rx && got.1 <= tx, "never more than asked: {at}");
                    assert!(got.0 >= LOG2_MIN && got.1 >= LOG2_MIN, "never refused: {at}");
                    let free = REST.saturating_sub(held);
                    assert!(above(kind, got) <= free / SHARE, "a share of what is free: {at}");
                    assert_eq!(got, by_the_rule(held, (rx, tx), kind), "{at}");
                    if above(kind, (rx, tx)) <= free / SHARE {
                        assert_eq!(got, (rx, tx), "a wish that fits is granted: {at}");
                    }
                }
            }
        }
    }
    // A wish outside the contract's range (the wire refuses it before) counts as the nearest.
    assert_eq!(grant(0, (0, 255), Object::Tcp), (LOG2_MIN, LOG2_MAX));
    assert_eq!(floor(Object::Tcp), 12 << 10);
    assert_eq!((BUDGET - REST) >> 20, 18, "RFC-0105 §2: 18 MiB set aside, 46 MiB the rest");
}

#[test]
fn any_run_of_grants_stays_inside_the_rest() {
    // Whatever is asked in whatever order, with sockets closed in between: what is held above
    // the floors never passes the rest, and one wide socket alone gets its wish.
    assert_eq!(grant(0, WIDE, Object::Tcp), WIDE);
    let mut held: Vec<usize> = Vec::new();
    let mut seed = 0x9E37_79B9u32;
    let mut next = |below: u32| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) % below
    };
    for step in 0..20_000 {
        if !held.is_empty() && next(3) == 0 {
            let at = next(held.len() as u32) as usize;
            held.swap_remove(at);
        }
        let kind = if next(4) == 0 { Object::Udp } else { Object::Tcp };
        let wish = (LOG2_MIN + next(9) as u8, LOG2_MIN + next(9) as u8);
        let sum: usize = held.iter().sum();
        held.push(above(kind, grant(sum, wish, kind)));
        assert!(held.iter().sum::<usize>() <= REST, "step {step}");
    }
}
