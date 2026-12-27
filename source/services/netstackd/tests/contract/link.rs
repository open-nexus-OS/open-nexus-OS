// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the interface's configuration role (RFC-0105 §2 "the interface and its
//! configuration", "Timers"; `src/os/address.rs`) against a wire the test owns: the driver's
//! link word, a scripted DHCP server that can move to another network, refuse or fall silent,
//! and a TCP peer (a second engine) behind the same cable. Proves: a flap on the same network
//! keeps the address and a running stream; another network changes the address and resets the
//! streams of the old one; a flap between two turns is still acted on; no cable = no deadline;
//! a held lease runs out while the link is down by ONE wake at its expiry; an unanswered
//! renewal and a NAK end the address once; a driver's restart keeps sockets and lease.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: 8 tests, 1 of them a reject; `link/admin.rs`: the interface's switch

use std::rc::Rc;

use netstackd::{IfaceState, Moved, Stack, CABLE};
use nexus_abi::shared_mem::SharedMem;
use nexus_driverkit::netring::{object_bytes, DriverSide, NetGeometry, LINK_UP};
use nexus_net::layout::{addr_cause, event, Event};
use nexus_net::window::ClientWindow;
use nexus_net::wire::{self, status, ConnectBody, WireAddr};
use nexus_net_os::dhcp::{lease, AddrProfile};
use nexus_net_os::engine::{Engine, TcpRef, Which};
use nexus_net_os::scripted::{
    arp_reply_as, DhcpMode, DhcpScript, LEASED, OTHER_LEASED, OTHER_SERVER, SERVER,
};
use nexus_net_os::store::{DeviceObject, ObjectMem, SharedObject, TcpObject};
use nexus_net_os::tcp::TcpOptions;

use crate::common::{attach, open, settle, stack, Client, FakeSys, Wire, OTHER_MAC};

const SEC: u64 = 1_000_000_000;
const DISCOVER: u8 = 1;
const REQUEST: u8 = 3;
/// The capability base of the first attach (its doorbell is `BASE + 2`).
const BASE: u32 = 100;

fn byte(i: u64) -> u8 {
    (i % 251) as u8
}

/// The link word: bit0 up, bits 1..=7 the generation, bits 8.. the speed.
fn link(up: bool, generation: u32) -> u32 {
    (u32::from(up) * LINK_UP) | ((generation & 0x7F) << 1) | (1000 << 8)
}

/// The message type of a DHCP frame to a server (`None` = not one).
fn dhcp_type(frame: &[u8]) -> Option<u8> {
    let to_server = frame.get(12..14)? == [8, 0]
        && *frame.get(23)? == 17
        && frame.get(36..38)? == 67u16.to_be_bytes();
    to_server.then(|| lease::parse(frame.get(42..)?).ok()).flatten().map(|a| a.message_type)
}

/// A TCP peer behind the cable: an engine with a declared address that listens on port 7 and
/// checks the stream it reads.
struct Peer {
    engine: Engine,
    side: DriverSide<Rc<ObjectMem>>,
    mem: Rc<ObjectMem>,
    view: ObjectMem,
    win: ClientWindow,
    got: u64,
}

impl Peer {
    fn new(ip: [u8; 4]) -> Self {
        let mut engine = Engine::new(u64::from(ip[2]) + 40, &[CABLE]);
        let mac = [2, 0, 0, 0, ip[2], ip[3]];
        let geo = NetGeometry { buf_count: 64, head_room: 12, tail_room: 0, mtu: 1500, mac };
        let object = SharedObject::new(object_bytes(64).expect("layout")).expect("object");
        let mem = Rc::new(object.peer_view());
        let side = DriverSide::create(mem.clone(), geo).expect("create");
        side.set_link(LINK_UP);
        let profile = AddrProfile::Static { addr: ip, prefix: 24, gateway: None };
        engine.attach(CABLE, DeviceObject::new(object), profile, 0).expect("attach");
        let at = WireAddr { ip: [0; 4], port: 7 };
        let object = TcpObject::new(16, 16).expect("object");
        let sock: TcpRef = engine
            .tcp_listen(object, at, Which::Nic(CABLE), TcpOptions::default())
            .expect("listen");
        let object = engine.tcp_object(sock).expect("object");
        let win = ClientWindow::new(object.rx_log2(), object.tx_log2()).expect("sizes");
        Self { view: object.client_view(), engine, side, mem, win, got: 0 }
    }

    fn turn(&mut self, now: u64) -> bool {
        self.engine.turn(now, &mut |_, _| true, &mut |_| {}).any()
    }

    fn sent(&mut self) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        while let Ok(Some(d)) = self.side.tx_take() {
            let at = self.side.buffer_at(d.buffer).expect("buffer") + usize::from(d.offset);
            let mut frame = vec![0u8; usize::from(d.len)];
            self.mem.read(at, &mut frame);
            out.push(frame);
            self.side.tx_complete(d.buffer, true).expect("complete");
        }
        out
    }

    fn deliver(&mut self, frame: &[u8]) {
        let Ok(Some(buffer)) = self.side.rx_take() else { return };
        self.mem.write(self.side.buffer_at(buffer).expect("buffer") + 2, frame);
        let len = u16::try_from(frame.len()).expect("frame");
        self.side.rx_complete(buffer, Some((2, len))).expect("rx complete");
    }

    /// Reads what arrived and checks it is the stream, in order.
    fn read(&mut self) {
        let n = self.win.readable(&self.view);
        let mut buf = vec![0u8; n];
        assert_eq!(self.win.read(&self.view, &mut buf), n);
        for (k, b) in buf.iter().enumerate() {
            assert_eq!(*b, byte(self.got + k as u64), "byte {} of the stream", self.got);
        }
        self.got += n as u64;
        let _ = self.win.consume(&self.view, n);
    }
}

/// A client's connected socket: its window and what it wrote of the stream.
struct Stream {
    sock: u32,
    view: ObjectMem,
    win: ClientWindow,
    sent: u64,
}

impl Stream {
    /// Writes the next `n` bytes of the stream if the lease takes them.
    fn write(&mut self, n: u64) {
        let Some(room) = self.win.lease(&self.view) else { return };
        let n = n.min(room as u64);
        if n == 0 {
            return;
        }
        let chunk: Vec<u8> = (0..n).map(|k| byte(self.sent + k)).collect();
        assert_eq!(self.win.write(&self.view, &chunk), chunk.len());
        self.sent += n;
        let _ = self.win.commit(&self.view);
    }
}

/// The stack, its driver's wire, the cable, the DHCP server and the peer behind it.
struct Lan {
    stack: Stack<FakeSys>,
    client: Client,
    wire: Wire,
    now: u64,
    /// `false`: nothing crosses (the driver's link word is set by the test separately).
    cable: bool,
    script: DhcpScript,
    peer: Option<Peer>,
    /// The DHCP message types the stack sent, in order.
    asked: Vec<u8>,
    /// Every `ADDR` event the client heard, in order.
    addrs: Vec<Event>,
    /// Every other event.
    others: Vec<Event>,
}

impl Lan {
    /// A stack attached to a DHCP-profile device (link up, generation 0), not yet turned.
    fn new(script: DhcpScript) -> Self {
        let mut stack = stack();
        let client = open(&mut stack, 0xC11E, 1, 50);
        let wire = attach(&mut stack, BASE, OTHER_MAC);
        Self {
            stack,
            client,
            wire,
            now: 0,
            cable: true,
            script,
            peer: None,
            asked: Vec::new(),
            addrs: Vec::new(),
            others: Vec::new(),
        }
    }

    /// Leased by the script's server.
    fn leased(script: DhcpScript) -> Self {
        let mut lan = Self::new(script);
        lan.run(|l| l.stack.iface_state(CABLE) == IfaceState::Bound);
        assert_eq!(lan.causes(), [addr_cause::BOUND]);
        lan
    }

    fn causes(&mut self) -> Vec<u8> {
        self.drain();
        self.addrs.drain(..).map(|e| e.flags).collect()
    }

    fn drain(&mut self) {
        for e in self.client.events() {
            if e.kind == event::ADDR {
                self.addrs.push(e);
            } else {
                self.others.push(e);
            }
        }
    }

    fn set_link(&mut self, up: bool, generation: u32) {
        self.wire.side.set_link(link(up, generation));
        self.cable = up;
    }

    /// The stack parks, the wire carries what was sent. `true` = something moved.
    fn step(&mut self) -> bool {
        settle(&mut self.stack, self.now);
        self.drain();
        let mut moved = false;
        for frame in self.wire.sent() {
            moved = true;
            if !self.cable {
                continue;
            }
            self.asked.extend(dhcp_type(&frame));
            let served = self.script.mode != DhcpMode::Silent;
            let reply = self
                .script
                .reply(&frame)
                .or_else(|| served.then(|| arp_reply_as(&frame, self.script.server)).flatten());
            match (reply, &mut self.peer) {
                (Some(reply), _) if reply.is_empty() => {}
                (Some(reply), _) => assert!(self.wire.deliver(&reply), "no receive buffer"),
                (None, Some(peer)) => peer.deliver(&frame),
                (None, None) => {}
            }
        }
        if let Some(peer) = &mut self.peer {
            moved |= peer.turn(self.now);
            for frame in peer.sent() {
                moved = true;
                if self.cable {
                    let _ = self.wire.deliver(&frame);
                }
            }
            peer.read();
        }
        moved
    }

    /// Steps until `done`; an idle step jumps the clock to the earliest deadline (the
    /// stack's ONE, the peer's). Idle with no deadline and not done = a stuck stack.
    fn run(&mut self, mut done: impl FnMut(&mut Self) -> bool) {
        for _ in 0..20_000 {
            if done(self) {
                return;
            }
            if self.step() {
                self.now += 10_000;
                continue;
            }
            // What that step applied may be the goal: the clock jumps only for a wait.
            if done(self) {
                return;
            }
            let peer = self.peer.as_ref().and_then(|p| p.engine.next_deadline_ns());
            let next = [self.stack.next_deadline(), peer].into_iter().flatten().min();
            let next = next.expect("idle with no deadline: it would park forever");
            self.stack.deadline_taken();
            self.now = self.now.max(next);
        }
        panic!("the stack did not get there");
    }

    fn connect(&mut self, to: [u8; 4]) -> Stream {
        let addr = WireAddr { ip: to, port: 7 };
        let body =
            ConnectBody { addr, flags: 0, rx_log2: 14, tx_log2: 14, give_up_ms: 5_000 }.encode();
        let dialed = self.client.call(&mut self.stack, self.now, wire::OP_TCP_CONNECT, &body);
        assert_eq!(dialed.status, status::OK);
        let Moved::Tcp(r) = dialed.moved else { panic!("a TCP socket moves its object") };
        let object = self.stack.engine().tcp_object(r).expect("the object");
        let win = ClientWindow::new(object.rx_log2(), object.tx_log2()).expect("sizes");
        let stream = Stream { sock: dialed.sock(), view: object.client_view(), win, sent: 0 };
        self.run(|l| l.others.iter().any(|e| (e.kind, e.sock) == (event::CONNECTED, stream.sock)));
        stream
    }

    /// Writes `n` more bytes of the stream and runs until the peer has read all of it.
    fn carry(&mut self, stream: &mut Stream, n: u64) {
        let goal = stream.sent + n;
        self.run(|l| {
            stream.write(goal - stream.sent);
            l.peer.as_ref().is_some_and(|p| p.got == goal)
        });
    }

    /// Lets the wire fall quiet (the peer's delayed acknowledgements are exchanged).
    fn quiesce(&mut self) {
        for _ in 0..6 {
            self.step();
            self.now += 20_000_000;
        }
    }

    /// Writes `n` more bytes of the stream whatever the cable does (bounded steps).
    fn push(&mut self, stream: &mut Stream, n: u64) {
        let goal = stream.sent + n;
        for _ in 0..50 {
            stream.write(goal - stream.sent);
            self.step();
            if stream.sent == goal {
                return;
            }
        }
        panic!("the stream took no bytes");
    }

    fn lines(&self, text: &str) -> usize {
        self.stack.sys().lines_starting(text)
    }

    fn ended(&self, stream: &Stream) -> bool {
        self.others
            .iter()
            .any(|e| e.sock == stream.sock && matches!(e.kind, event::ERROR | event::CLOSED))
    }
}

#[test]
fn link_flap_same_network_keeps_address_and_stream() {
    let mut lan = Lan::leased(DhcpScript::home(false));
    lan.peer = Some(Peer::new([10, 0, 0, 2]));
    let mut stream = lan.connect([10, 0, 0, 2]);
    lan.carry(&mut stream, 3_000);
    let runs = lan.stack.engine().dhcp_runs(CABLE);
    assert_eq!((runs.resumes, runs.parks), (1, 0), "the boot's one up");

    // The cable is pulled: the unit is parked once, the address stays, nobody loses it.
    lan.set_link(false, 0);
    lan.push(&mut stream, 2_000);
    assert_eq!(lan.lines("net: link down"), 1);
    assert_eq!(lan.stack.iface_state(CABLE), IfaceState::Down);
    assert_eq!(lan.causes(), [addr_cause::UNVERIFIED], "held, not lost: `up` stays 1");
    assert_eq!(lan.stack.engine().addr(CABLE).map(|s| s.addr), Some(LEASED), "still applied");
    assert_eq!(lan.stack.engine().dhcp_runs(CABLE).parks, 1);
    assert!(!lan.stack.engine().dhcp_running(CABLE));
    assert_eq!(lan.lines("net: address lost"), 0);

    // Plugged in again, the driver counts a new generation: ONE resume, the DISCOVER leaves
    // with that very turn.
    lan.asked.clear();
    lan.set_link(true, 1);
    lan.step();
    assert_eq!(lan.asked, [DISCOVER], "asked in the turn that saw the link");
    assert_eq!(lan.stack.iface_state(CABLE), IfaceState::Unverified);
    lan.run(|l| l.stack.iface_state(CABLE) == IfaceState::Bound);
    assert_eq!(lan.stack.engine().dhcp_runs(CABLE).resumes, 2);
    assert_eq!(lan.lines("net: link up"), 1);
    assert_eq!(lan.lines("net: lease revalidated 10.0.0.9/24"), 1);
    assert_eq!(lan.lines("net: dhcp bound"), 1, "the first-lease line is said once");
    assert_eq!(lan.causes(), [addr_cause::REFRESHED], "exactly one ADDR for the revalidation");

    // The stream never noticed: what was written during the outage and after arrives in order.
    lan.carry(&mut stream, 3_000);
    assert_eq!(lan.peer.as_ref().map(|p| p.got), Some(8_000));
    assert!(!lan.ended(&stream), "no ERROR, no CLOSED: {:?}", lan.others);
}

#[test]
fn link_flap_other_network_changes_address_and_resets_streams() {
    let mut lan = Lan::leased(DhcpScript::home(false));
    lan.peer = Some(Peer::new([10, 0, 0, 2]));
    let mut stream = lan.connect([10, 0, 0, 2]);
    lan.carry(&mut stream, 1_000);
    lan.set_link(false, 0);
    lan.step();
    assert_eq!(lan.causes(), [addr_cause::UNVERIFIED]);

    // The cable goes into another network: its server leases another address.
    lan.script = DhcpScript::other();
    lan.peer = Some(Peer::new([10, 0, 1, 2]));
    lan.set_link(true, 1);
    lan.run(|l| l.stack.iface_state(CABLE) == IfaceState::Bound);
    assert_eq!(lan.stack.engine().addr(CABLE).map(|s| s.addr), Some(OTHER_LEASED));
    assert_eq!(lan.lines("net: lease ended (changed)"), 1);
    assert_eq!(lan.lines("net: dhcp bound 10.0.1.9/24 gw=10.0.1.254"), 1);
    assert_eq!(lan.lines("net: address lost"), 0, "replaced, never without an address");
    lan.drain();
    let changed: Vec<_> = lan.addrs.drain(..).map(|e| (e.flags, e.a, e.b)).collect();
    let new = u32::from_le_bytes(OTHER_LEASED);
    assert_eq!(changed, [(addr_cause::CHANGED, new, 24 | 1 << 8)]);
    let error = (event::ERROR, stream.sock, u32::from(status::IO));
    assert!(lan.others.iter().any(|e| (e.kind, e.sock, e.a) == error), "{:?}", lan.others);
    assert_eq!(OTHER_SERVER[2], 1);

    // The new address carries a new connection.
    let mut fresh = lan.connect([10, 0, 1, 2]);
    lan.carry(&mut fresh, 1_000);
    assert!(!lan.ended(&fresh));
}

#[test]
fn test_reject_missed_flap() {
    let mut lan = Lan::leased(DhcpScript::home(false));
    // Down and up again before the stack's next turn: it never sees bit0 = 0, only another
    // generation — and still asks the network.
    lan.wire.side.set_link(link(false, 0));
    lan.wire.side.set_link(link(true, 1));
    lan.asked.clear();
    lan.step();
    assert_eq!(lan.asked, [DISCOVER]);
    assert_eq!(lan.stack.iface_state(CABLE), IfaceState::Unverified);
    lan.run(|l| l.stack.iface_state(CABLE) == IfaceState::Bound);
    let runs = lan.stack.engine().dhcp_runs(CABLE);
    assert_eq!((runs.resumes, runs.parks), (2, 0), "one resume for the generation, no park");
    assert_eq!(lan.lines("net: link down"), 0, "no down was seen");
    assert_eq!(lan.lines("net: lease revalidated 10.0.0.9/24"), 1);
    assert_eq!(lan.causes(), [addr_cause::UNVERIFIED, addr_cause::REFRESHED]);
    // The same word again is no edge.
    lan.step();
    assert_eq!(lan.stack.engine().dhcp_runs(CABLE).resumes, 2);
}

#[test]
fn no_cable_no_wakes() {
    let mut lan = Lan::new(DhcpScript::home(false));
    lan.set_link(false, 0);
    for _ in 0..3 {
        lan.step();
    }
    assert_eq!(lan.stack.iface_state(CABLE), IfaceState::Down);
    assert_eq!(lan.stack.next_deadline(), None, "nothing to wait for without a cable");
    assert!(lan.asked.is_empty() && !lan.stack.engine().dhcp_running(CABLE));
    assert_eq!(lan.stack.engine().dhcp_runs(CABLE).resumes, 0);
    // One line, the level's: down, no address.
    assert_eq!(lan.lines("net: "), 1);
    assert_eq!(lan.lines("net: state if=0 medium=eth admin=on link=down"), 1);
}

#[test]
fn the_leases_time_server_reaches_if_info() {
    // RFC-0131: the client asks for option 42, the lease's server names itself, the stack
    // holds it with the address; a lease without it names none.
    let lan = Lan::leased(DhcpScript { time_server: true, ..DhcpScript::home(false) });
    let state = lan.stack.engine().addr(CABLE).expect("leased");
    assert_eq!(state.ntp, [SERVER, [0; 4]]);
    let lan = Lan::leased(DhcpScript::home(false));
    assert_eq!(lan.stack.engine().addr(CABLE).map(|s| s.ntp), Some([[0; 4]; 2]));
}

#[test]
fn lease_expires_while_link_down() {
    let script = DhcpScript { lease_s: Some(600), ..DhcpScript::home(false) };
    let mut lan = Lan::leased(script);
    let lease = lan.stack.engine().lease(CABLE).expect("the unit possesses its lease");
    assert_eq!((lease.lease_s, lease.server), (Some(600), SERVER));
    let expiry = lease.expires_ns;
    assert!(expiry >= 600 * SEC && expiry <= lan.now + 600 * SEC);

    lan.set_link(false, 0);
    lan.step();
    assert_eq!(lan.causes(), [addr_cause::UNVERIFIED]);
    assert_eq!(lan.stack.engine().lease(CABLE), None, "parked: the expiry is the role's now");
    assert_eq!(lan.stack.next_deadline(), Some(expiry), "exactly the expiry, nothing else");

    // A turn just before it changes nothing; the ONE wake at it removes the address.
    lan.stack.deadline_taken();
    lan.now = expiry - 1;
    lan.step();
    assert_eq!(lan.stack.engine().addr(CABLE).map(|s| s.addr), Some(LEASED));
    assert_eq!(lan.stack.next_deadline(), Some(expiry));
    lan.stack.deadline_taken();
    lan.now = expiry;
    lan.step();
    assert_eq!(lan.stack.engine().addr(CABLE), None);
    assert_eq!(lan.causes(), [addr_cause::LOST]);
    assert_eq!((lan.lines("net: address lost"), lan.lines("net: lease ended (expired)")), (1, 1));
    assert_eq!(lan.stack.iface_state(CABLE), IfaceState::Down);
    assert_eq!(lan.stack.next_deadline(), None, "no second wake for the one expiry");

    // A later up acquires afresh.
    lan.set_link(true, 1);
    lan.run(|l| l.stack.iface_state(CABLE) == IfaceState::Bound);
    assert_eq!(lan.causes(), [addr_cause::BOUND]);
    assert_eq!(lan.lines("net: dhcp bound 10.0.0.9/24"), 2);
    assert_eq!(lan.lines("net: lease revalidated"), 0);
}

#[test]
fn renewal_unanswered_until_expiry() {
    let script = DhcpScript { lease_s: Some(240), ..DhcpScript::home(false) };
    let mut lan = Lan::leased(script);
    let expiry = lan.stack.engine().lease(CABLE).expect("lease").expires_ns;
    // The server is gone (it answers neither DHCP nor ARP); the link stays up.
    lan.script.mode = DhcpMode::Silent;
    lan.asked.clear();
    let mut steps = 0u32;
    lan.run(|l| {
        steps += 1;
        l.stack.engine().addr(CABLE).is_none()
    });
    assert!(lan.now >= expiry && lan.now < expiry + SEC, "removed at the expiry: {}", lan.now);
    let renewals = lan.asked.iter().filter(|t| **t == REQUEST).count();
    assert!((1..=8).contains(&renewals), "bounded attempts: {:?}", lan.asked);
    assert!(steps < 600, "the wait is deadlines, not a spin: {steps} steps");
    assert_eq!(lan.causes(), [addr_cause::LOST], "one ADDR, at the expiry");
    assert_eq!((lan.lines("net: address lost"), lan.lines("net: lease ended (expired)")), (1, 1));
    assert_eq!(lan.stack.iface_state(CABLE), IfaceState::Acquiring);
}

#[test]
fn nak_on_renew_returns_to_discover() {
    let script = DhcpScript { lease_s: Some(240), ..DhcpScript::home(false) };
    let mut lan = Lan::leased(script);
    let expiry = lan.stack.engine().lease(CABLE).expect("lease").expires_ns;
    lan.script.mode = DhcpMode::Nak;
    lan.asked.clear();
    lan.run(|l| l.stack.engine().addr(CABLE).is_none());
    assert!(lan.now < expiry, "the NAK ended it, not the clock");
    assert_eq!(lan.asked.first(), Some(&REQUEST));
    assert_eq!(lan.asked.iter().filter(|t| **t == REQUEST).count(), 1, "one renewal, one NAK");
    assert_eq!(lan.causes(), [addr_cause::LOST]);
    assert_eq!((lan.lines("net: address lost"), lan.lines("net: lease ended (nak)")), (1, 1));
    assert_eq!(lan.stack.iface_state(CABLE), IfaceState::Acquiring);
    // Back at DISCOVER: a server that serves again leases afresh.
    lan.run(|l| l.asked.contains(&DISCOVER));
    lan.script.mode = DhcpMode::Serve;
    lan.run(|l| l.stack.iface_state(CABLE) == IfaceState::Bound);
    assert_eq!(lan.causes(), [addr_cause::BOUND]);
}

#[test]
fn driver_restart_keeps_sockets_and_lease() {
    let mut lan = Lan::leased(DhcpScript::home(false));
    lan.peer = Some(Peer::new([10, 0, 0, 2]));
    let mut stream = lan.connect([10, 0, 0, 2]);
    lan.carry(&mut stream, 2_000);

    // The driver dies parked (its rings armed, as a driver sleeps): the stack learns it where
    // it touches the driver, at the doorbell.
    lan.quiesce();
    assert_eq!(lan.wire.side.sleep_arm_for(false), Ok(true), "the driver parked, TX armed");
    lan.stack.sys_mut().dead.push(BASE + 2);
    lan.cable = false;
    stream.write(1_000);
    assert_eq!(stream.sent, 3_000, "the stream took the bytes");
    settle(&mut lan.stack, lan.now);
    lan.drain();
    assert_eq!(lan.lines("net: link down (driver gone)"), 1);
    assert_eq!(lan.stack.iface_state(CABLE), IfaceState::Absent);
    assert!(lan.stack.engine().device(CABLE).is_none());
    assert!(lan.stack.sys().closed.contains(&(BASE + 2)), "the dead doorbell is closed");
    assert_eq!(lan.stack.engine().addr(CABLE).map(|s| s.addr), Some(LEASED), "the lease is kept");
    assert_eq!(lan.causes(), [addr_cause::UNVERIFIED]);
    assert_eq!(lan.stack.engine().dhcp_runs(CABLE).parks, 1);

    // The old object is never touched again: no frame queued, no buffer lent, whatever the
    // stack does from here (the stream retransmits by its own timers).
    let _ = lan.wire.sent();
    let lent_before = std::iter::from_fn(|| lan.wire.side.rx_take().ok().flatten()).count();
    lan.push(&mut stream, 1_000);
    for _ in 0..8 {
        settle(&mut lan.stack, lan.now);
        lan.now += SEC;
    }
    let old = &mut lan.wire;
    assert!(old.sent().is_empty(), "no frame into the dead driver's ring");
    assert!(old.side.rx_take().ok().flatten().is_none(), "no buffer lent to it");
    assert!(lent_before > 0);

    // The driver's restart: a new object, a new doorbell, the link up (generation 0 again).
    let old = std::mem::replace(&mut lan.wire, attach(&mut lan.stack, 600, OTHER_MAC));
    lan.cable = true;
    lan.asked.clear();
    lan.run(|l| l.stack.iface_state(CABLE) == IfaceState::Bound);
    assert_eq!(lan.asked.first(), Some(&DISCOVER));
    assert_eq!(lan.lines("net: link down (driver gone)"), 1, "said once");
    assert_eq!(lan.lines("net: lease revalidated 10.0.0.9/24"), 1);
    assert_eq!(lan.causes(), [addr_cause::REFRESHED]);
    let runs = lan.stack.engine().dhcp_runs(CABLE);
    assert_eq!((runs.resumes, runs.parks), (2, 1), "one park for the death, one resume after");

    // The same stream continues on the new object.
    lan.carry(&mut stream, 1_000);
    assert_eq!(lan.peer.as_ref().map(|p| p.got), Some(5_000));
    assert!(!lan.ended(&stream), "{:?}", lan.others);
    let mut old = old;
    assert!(old.sent().is_empty() && old.side.rx_take().ok().flatten().is_none());
}

/// The interface's switch (the settings key `net.ethernet`) on this wire.
#[path = "link/admin.rs"]
mod admin;
