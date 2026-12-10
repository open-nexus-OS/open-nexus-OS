// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: host through-test of the network stack engine (RFC-0105 §1/§2, TASK-0375 P2/P3):
//! a mock driver (`DriverSide` over the device object's peer view, a FIFO wire per direction)
//! ↔ two engines ↔ the clients' windows over the objects' client views. Proves: 1 MiB TCP echo
//! over the NIC and over `lo`, UDP echo, ping (answered and lost), DHCP against a scripted
//! server and the static profile, the copy counters (TCP ours 0/0, `tx_moved` reported, UDP
//! counted), and that a malformed or unadmitted UDP record damages only its socket. Time is
//! simulated; when nothing moves the clock jumps to the engines' ONE deadline — a stuck stack
//! with no deadline fails the test.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: the tests below

use std::collections::VecDeque;
use std::rc::Rc;

use nexus_abi::shared_mem::SharedMem;
use nexus_driverkit::netring::{object_bytes, DriverSide, NetGeometry, LINK_UP, STATE_ATTACHED};
use nexus_driverkit::shared_ring::{Consumer, Producer, Ring, HEADER_BYTES};
use nexus_net::layout::{
    udp as udp_word, udp_object, udp_ring_slots, PING_LOST, UDP_PAYLOAD_MAX, UDP_SLOT_BYTES,
};
use nexus_net::records::{self, Popped};
use nexus_net::window::ClientWindow;
use nexus_net::wire::WireAddr;
use nexus_net_os::copies::Copies;
use nexus_net_os::dhcp::AddrProfile;
use nexus_net_os::engine::{Engine, EngineEvent, TcpRef, Which};
use nexus_net_os::store::{DeviceObject, ObjectMem, SharedObject, TcpObject};
use nexus_net_os::tcp::TcpOptions;
use nexus_net_os::udp::UdpId;
use nexus_net_os::udp::UdpKind::{Bound, Client as Picked};
use smoltcp::phy::ChecksumCapabilities;
use smoltcp::socket::tcp::State;
use smoltcp::wire::{
    DhcpMessageType, DhcpPacket, DhcpRepr, EthernetAddress, EthernetFrame, EthernetProtocol,
    EthernetRepr, IpAddress, IpProtocol, Ipv4Address, Ipv4Packet, Ipv4Repr, UdpPacket, UdpRepr,
};

const MIB: u64 = 1 << 20;
const A_IP: [u8; 4] = [10, 0, 0, 1];
const B_IP: [u8; 4] = [10, 0, 0, 2];
const SERVER: [u8; 4] = [10, 0, 0, 254];
const LEASED: [u8; 4] = [10, 0, 0, 9];

fn stat(ip: [u8; 4]) -> AddrProfile {
    AddrProfile::Static { addr: ip, prefix: 24, gateway: Some(SERVER) }
}

/// The mock driver of one engine: its side of the device ring over the object's peer view.
struct Driver {
    side: DriverSide<Rc<ObjectMem>>,
    mem: Rc<ObjectMem>,
    inbox: VecDeque<Vec<u8>>,
}

impl Driver {
    fn attach(engine: &mut Engine, mac: u8, profile: AddrProfile) -> Self {
        let geo = NetGeometry {
            buf_count: 64,
            head_room: 12,
            tail_room: 0,
            mtu: 1500,
            mac: [2, 0, 0, 0, 0, mac],
        };
        let obj = SharedObject::new(object_bytes(64).expect("layout")).expect("object");
        let mem = Rc::new(obj.peer_view());
        let side = DriverSide::create(mem.clone(), geo).expect("create");
        side.set_link(LINK_UP | 1000 << 8);
        engine.attach(DeviceObject::new(obj), profile, 0).expect("attach");
        assert_eq!(side.stack_state(), STATE_ATTACHED);
        Self { side, mem, inbox: VecDeque::new() }
    }

    /// Frames the stack queued, read out of their buffers (the device's DMA, not a stack copy).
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

    /// Delivers queued frames into receive buffers while the stack lent any.
    fn deliver(&mut self) {
        while let Some(frame) = self.inbox.front() {
            let Ok(Some(buffer)) = self.side.rx_take() else { return };
            self.mem.write(self.side.buffer_at(buffer).expect("buffer") + 2, frame);
            let len = u16::try_from(frame.len()).expect("frame");
            self.side.rx_complete(buffer, Some((2, len))).expect("rx complete");
            self.inbox.pop_front();
        }
    }
}

/// Two engines on one wire, a simulated clock, an optional DHCP server on the wire.
struct Net {
    a: Engine,
    b: Engine,
    da: Driver,
    db: Driver,
    now: u64,
    events: [Vec<EngineEvent>; 2],
    dhcp: bool,
    deny: Option<WireAddr>,
    /// Every destination the engines' admit hook was asked about, in order.
    asked: Vec<WireAddr>,
}

impl Net {
    fn new(pa: AddrProfile, pb: AddrProfile) -> Self {
        let (mut a, mut b) = (Engine::new(1), Engine::new(2));
        let da = Driver::attach(&mut a, 1, pa);
        let db = Driver::attach(&mut b, 2, pb);
        let events = [Vec::new(), Vec::new()];
        Self { a, b, da, db, now: 0, events, dhcp: false, deny: None, asked: Vec::new() }
    }

    /// One round: both turns, the wire. `true` = something moved.
    fn step(&mut self) -> bool {
        let (deny, asked) = (self.deny, &mut self.asked);
        let mut admit = |_: UdpId, to: WireAddr| {
            asked.push(to);
            Some(to) != deny
        };
        let [ea, eb] = &mut self.events;
        let pa = self.a.turn(self.now, &mut admit, &mut |e| ea.push(e));
        let pb = self.b.turn(self.now, &mut admit, &mut |e| eb.push(e));
        let mut moved = pa.any() || pb.any();
        for frame in self.da.sent() {
            moved = true;
            match self.dhcp.then(|| dhcp_reply(&frame)).flatten() {
                Some(reply) => self.da.inbox.push_back(reply),
                None => self.db.inbox.push_back(frame),
            }
        }
        for frame in self.db.sent() {
            moved = true;
            self.da.inbox.push_back(frame);
        }
        self.da.deliver();
        self.db.deliver();
        moved
    }

    /// Steps until `done`; idle rounds jump the clock to the earliest deadline.
    fn run(&mut self, max: usize, mut done: impl FnMut(&mut Self) -> bool) {
        for _ in 0..max {
            if done(self) {
                return;
            }
            if self.step() {
                self.now += 10_000;
                continue;
            }
            let next =
                [self.a.next_deadline_ns(), self.b.next_deadline_ns()].into_iter().flatten().min();
            let next = next.expect("idle with no deadline: the stack would park forever");
            self.now = self.now.max(next) + 1;
        }
        assert!(done(self), "not done after {max} rounds");
    }
}

/// The scripted DHCP server: a DISCOVER gets an OFFER, a REQUEST an ACK, both broadcast.
fn dhcp_reply(frame: &[u8]) -> Option<Vec<u8>> {
    let eth = EthernetFrame::new_checked(frame).ok()?;
    let ip = Ipv4Packet::new_checked(eth.payload()).ok()?;
    let udp = UdpPacket::new_checked(ip.payload()).ok()?;
    if eth.ethertype() != EthernetProtocol::Ipv4 || udp.dst_port() != 67 {
        return None;
    }
    let packet = DhcpPacket::new_checked(udp.payload()).ok()?;
    let req = DhcpRepr::parse(&packet).ok()?;
    let message_type = match req.message_type {
        DhcpMessageType::Discover => DhcpMessageType::Offer,
        DhcpMessageType::Request => DhcpMessageType::Ack,
        _ => return None,
    };
    let server = Ipv4Address::from(SERVER);
    let repr = DhcpRepr {
        message_type,
        transaction_id: req.transaction_id,
        secs: 0,
        client_hardware_address: req.client_hardware_address,
        client_ip: Ipv4Address::UNSPECIFIED,
        your_ip: Ipv4Address::from(LEASED),
        server_ip: server,
        router: Some(server),
        subnet_mask: Some(Ipv4Address::new(255, 255, 255, 0)),
        relay_agent_ip: Ipv4Address::UNSPECIFIED,
        broadcast: false,
        requested_ip: None,
        client_identifier: None,
        server_identifier: Some(server),
        parameter_request_list: None,
        dns_servers: None,
        max_size: None,
        lease_duration: Some(3600),
        renew_duration: None,
        rebind_duration: None,
        additional_options: &[],
    };
    let dhcp_len = repr.buffer_len();
    let udp_repr = UdpRepr { src_port: 67, dst_port: 68 };
    let bcast = Ipv4Address::BROADCAST;
    let ip_repr = Ipv4Repr {
        src_addr: server,
        dst_addr: bcast,
        next_header: IpProtocol::Udp,
        payload_len: 8 + dhcp_len,
        hop_limit: 64,
    };
    let eth_repr = EthernetRepr {
        src_addr: EthernetAddress([2, 0, 0, 0, 0, 0xFE]),
        dst_addr: EthernetAddress::BROADCAST,
        ethertype: EthernetProtocol::Ipv4,
    };
    let mut out = vec![0u8; 14 + 20 + 8 + dhcp_len];
    let caps = ChecksumCapabilities::default();
    let mut eth_out = EthernetFrame::new_unchecked(&mut out[..]);
    eth_repr.emit(&mut eth_out);
    let mut ip_out = Ipv4Packet::new_unchecked(eth_out.payload_mut());
    ip_repr.emit(&mut ip_out, &caps);
    let (src, dst) = (IpAddress::Ipv4(server), IpAddress::Ipv4(bcast));
    let mut udp_out = UdpPacket::new_unchecked(ip_out.payload_mut());
    udp_repr.emit(
        &mut udp_out,
        &src,
        &dst,
        dhcp_len,
        |p| {
            let _ = repr.emit(&mut DhcpPacket::new_unchecked(p));
        },
        &caps,
    );
    Some(out)
}

fn byte(i: u64) -> u8 {
    (i.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56) as u8 ^ i as u8
}

/// A TCP client over its object's client view.
struct Client {
    view: ObjectMem,
    win: ClientWindow,
    sent: u64,
    got: u64,
}

impl Client {
    fn of(engine: &Engine, sock: TcpRef) -> Self {
        let obj = engine.tcp_object(sock).expect("object");
        let win = ClientWindow::new(obj.rx_log2(), obj.tx_log2()).expect("sizes");
        Self { view: obj.client_view(), win, sent: 0, got: 0 }
    }

    /// Writes the next stream bytes up to `total` and commits.
    fn write_stream(&mut self, total: u64) {
        let Some(room) = self.win.lease(&self.view) else { return };
        let n = room.min((total - self.sent) as usize).min(16 * 1024);
        if n == 0 {
            return;
        }
        let chunk: Vec<u8> = (0..n as u64).map(|k| byte(self.sent + k)).collect();
        assert_eq!(self.win.write(&self.view, &chunk), n);
        self.sent += n as u64;
        self.win.commit(&self.view);
    }

    /// Reads and checks the stream.
    fn read_stream(&mut self) {
        let n = self.win.readable(&self.view);
        if n == 0 {
            return;
        }
        let mut buf = vec![0u8; n];
        assert_eq!(self.win.read(&self.view, &mut buf), n);
        for (k, b) in buf.iter().enumerate() {
            assert_eq!(*b, byte(self.got + k as u64), "byte {} wrong", self.got + k as u64);
        }
        self.got += n as u64;
        self.win.consume(&self.view, n);
    }

    /// Echo: what was read is written back (only as much as the lease takes).
    fn echo(&mut self) {
        let Some(room) = self.win.lease(&self.view) else { return };
        let n = self.win.readable(&self.view).min(room);
        if n == 0 {
            return;
        }
        let mut buf = vec![0u8; n];
        self.win.read(&self.view, &mut buf);
        assert_eq!(self.win.write(&self.view, &buf), n);
        self.win.commit(&self.view);
        self.win.consume(&self.view, n);
        self.got += n as u64;
    }
}

fn tcp_object() -> TcpObject {
    TcpObject::new(16, 16).expect("object")
}

fn engine(net: &Net, on_a: bool) -> &Engine {
    if on_a {
        &net.a
    } else {
        &net.b
    }
}

/// 1 MiB from `c` echoed by `s` and checked (`true` = the socket is on engine A).
fn echo_mib(net: &mut Net, c: (bool, TcpRef), s: (bool, TcpRef)) {
    let up = |n: &Net, (on_a, sock): (bool, TcpRef)| {
        engine(n, on_a).tcp_state(sock) == Some(State::Established)
    };
    net.run(2_000, |n| up(n, c) && up(n, s));
    let mut client = Client::of(engine(net, c.0), c.1);
    let mut server = Client::of(engine(net, s.0), s.1);
    net.run(400_000, |_| {
        client.write_stream(MIB);
        server.echo();
        client.read_stream();
        client.got == MIB
    });
    assert_eq!((client.sent, server.got), (MIB, MIB));
    // The last tails are applied by the next turns.
    for _ in 0..3 {
        net.step();
    }
}

#[test]
fn tcp_mib_echo_over_the_nic_copies_nothing_of_ours() {
    let mut net = Net::new(stat(A_IP), stat(B_IP));
    let opts = TcpOptions { nodelay: true, ..TcpOptions::default() };
    let s = net
        .b
        .tcp_listen(tcp_object(), WireAddr { ip: [0; 4], port: 7 }, Which::Nic, opts)
        .expect("listen");
    let c = net.a.tcp_connect(tcp_object(), WireAddr { ip: B_IP, port: 7 }, opts).expect("connect");
    assert_eq!(c.which, Which::Nic);
    echo_mib(&mut net, (true, c), (false, s));
    let (ta, tb) = (net.a.tcp_counters(), net.b.tcp_counters());
    assert_eq!((ta.tx_bytes, ta.rx_bytes, tb.tx_bytes, tb.rx_bytes), (MIB, MIB, MIB, MIB));
    assert_eq!(
        (net.a.copies(), net.b.copies()),
        (Copies::default(), Copies::default()),
        "TCP ours 0/0"
    );
    let phy = net.a.device().expect("device").counters();
    assert!(phy.rx_frames > 700 && phy.tx_frames > 700, "{phy:?}");
    assert_eq!(net.a.device().expect("device").faults(), (0, 0, 0, 0));
    assert_eq!(net.b.device().expect("device").faults(), (0, 0, 0, 0));
    println!(
        "through nic: tx_moved a={} b={} frames a rx={} tx={} dropped rx={} tx={} conflicts={}",
        ta.tx_moved,
        tb.tx_moved,
        phy.rx_frames,
        phy.tx_frames,
        phy.rx_dropped,
        phy.tx_dropped,
        phy.conflicts
    );
}

#[test]
fn tcp_mib_echo_over_lo_copies_nothing_of_ours() {
    let mut net = Net::new(stat(A_IP), stat(B_IP));
    let opts = TcpOptions { nodelay: true, ..TcpOptions::default() };
    let at = WireAddr { ip: [127, 0, 0, 1], port: 8 };
    assert_eq!(net.a.listen_ifaces(at.ip), &[Which::Lo]);
    let s = net.a.tcp_listen(tcp_object(), at, Which::Lo, opts).expect("listen");
    let c = net.a.tcp_connect(tcp_object(), at, opts).expect("connect");
    assert_eq!(c.which, Which::Lo);
    echo_mib(&mut net, (true, c), (true, s));
    assert_eq!(net.a.copies(), Copies::default(), "TCP ours 0/0 over lo");
    assert_eq!(net.a.device().expect("device").counters().tx_frames, 0, "lo never touches the NIC");
    let (frames, dropped) = net.a.loop_counters();
    println!(
        "through lo: tx_moved={} lo frames={frames} dropped={dropped}",
        net.a.tcp_counters().tx_moved
    );
    assert_eq!(net.a.target(A_IP), Which::Lo, "the own address is the hairpin");
}

/// A client's two record rings over a UDP object's client view.
struct UdpClient {
    rx: Consumer<Rc<ObjectMem>>,
    tx: Producer<Rc<ObjectMem>>,
    view: Rc<ObjectMem>,
}

impl UdpClient {
    fn of(engine: &Engine, sock: UdpId) -> Self {
        let view = Rc::new(engine.udp_object(sock).expect("object").peer_view());
        let (rx_at, tx_at, _) = udp_object(12, 12, HEADER_BYTES).expect("layout");
        let ring =
            |at| Ring::attach(view.clone(), at, UDP_SLOT_BYTES, udp_ring_slots(12)).expect("ring");
        Self { rx: ring(rx_at).into_consumer(), tx: ring(tx_at).into_producer(), view }
    }

    fn recv(&mut self) -> Option<(WireAddr, Vec<u8>)> {
        let mut out = vec![0u8; UDP_PAYLOAD_MAX];
        match records::pop(&mut self.rx, &mut out).expect("ring") {
            Popped::Record { addr, len, .. } => Some((addr, out[..len].to_vec())),
            _ => None,
        }
    }
}

#[test]
fn udp_echo_counts_our_copies_and_test_reject_bad_records_damage_only_their_socket() {
    let mut net = Net::new(stat(A_IP), stat(B_IP));
    let ua = net.a.udp_bind(WireAddr { ip: [0; 4], port: 5000 }, 12, 12, Bound).expect("bind a");
    let ub = net.b.udp_bind(WireAddr { ip: [0; 4], port: 9 }, 12, 12, Bound).expect("bind b");
    let (mut ca, mut cb) = (UdpClient::of(&net.a, ua), UdpClient::of(&net.b, ub));
    let to_b = WireAddr { ip: B_IP, port: 9 };
    for i in 0..10u8 {
        records::push(&mut ca.tx, to_b, &vec![i; 100 + usize::from(i)]).expect("push");
    }
    let mut echoed = Vec::new();
    net.run(5_000, |_| {
        while let Some((from, payload)) = cb.recv() {
            records::push(&mut cb.tx, from, &payload).expect("echo");
        }
        while let Some((from, payload)) = ca.recv() {
            echoed.push((from, payload));
        }
        echoed.len() == 10
    });
    for (i, (from, payload)) in echoed.iter().enumerate() {
        assert_eq!((*from, payload.len()), (to_b, 100 + i));
    }
    let copies = net.a.copies();
    println!("through udp: copies of ours a={copies:?} b={:?}", net.b.copies());
    // Ours per record: RX ring push 1; TX one pop straight into the library's slot (`peek`
    // names the destination first) — UDP 1/1 of ours, 2/2 with the library's (RFC-0105 §2).
    assert_eq!((copies.rx, copies.tx), (10, 10));

    // A malformed record (reserved kind 9) and one to a refused destination: dropped, counted
    // in that socket's DROPPED word, the next good record still goes through.
    ca.tx.slot_write(0, &[8, 0, 9, 0, 0, 0, 0, 0]).expect("slot");
    for i in 1..3 {
        ca.tx.slot_write(i, &[0; 8]).expect("slot");
    }
    ca.tx.publish(3).expect("publish");
    // A reader drops everything available with a bad record: let the stack see it alone.
    net.step();
    net.deny = Some(WireAddr { ip: B_IP, port: 99 });
    records::push(&mut ca.tx, WireAddr { ip: B_IP, port: 99 }, b"no").expect("push");
    records::push(&mut ca.tx, to_b, b"still").expect("push");
    let mut last = None;
    net.run(5_000, |_| {
        while let Some(rec) = cb.recv() {
            last = Some(rec);
        }
        last.is_some()
    });
    assert_eq!(last.map(|(_, p)| p), Some(b"still".to_vec()));
    assert_eq!(ca.view.load32(udp_word::DROPPED), 2);
}

#[test]
fn test_reject_unsolicited_datagram_on_a_client_socket() {
    let mut net = Net::new(stat(A_IP), stat(B_IP));
    let ua = net.a.udp_bind(WireAddr { ip: [0; 4], port: 50_000 }, 12, 12, Picked).expect("a");
    let ue = net.b.udp_bind(WireAddr { ip: [0; 4], port: 9 }, 12, 12, Bound).expect("echo");
    let us = net.b.udp_bind(WireAddr { ip: [0; 4], port: 10 }, 12, 12, Bound).expect("other");
    let (mut ca, mut ce) = (UdpClient::of(&net.a, ua), UdpClient::of(&net.b, ue));
    let mut cs = UdpClient::of(&net.b, us);
    let (to_a, to_echo) = (WireAddr { ip: A_IP, port: 50_000 }, WireAddr { ip: B_IP, port: 9 });
    // Before the client sent anything nobody reaches it: dropped and counted, never pushed.
    records::push(&mut cs.tx, to_a, b"knock").expect("push");
    net.run(1_000, |n| n.a.udp_unsolicited() == 1);
    assert_eq!(ca.recv(), None);
    // The remote it was admitted to reach answers it…
    records::push(&mut ca.tx, to_echo, b"ask").expect("push");
    let mut got = None;
    net.run(1_000, |_| {
        while let Some((from, payload)) = ce.recv() {
            records::push(&mut ce.tx, from, &payload).expect("echo");
        }
        got = got.take().or_else(|| ca.recv());
        got.is_some()
    });
    assert_eq!(got, Some((to_echo, b"ask".to_vec())));
    // …another port of the same host does not.
    records::push(&mut cs.tx, to_a, b"other").expect("push");
    net.run(1_000, |n| n.a.udp_unsolicited() == 2);
    assert_eq!(ca.recv(), None);
    assert_eq!(net.a.udp_unsolicited(), 2);
    assert_eq!(net.b.udp_unsolicited(), 0, "bound sockets hear from anyone");
}

#[test]
fn a_ninth_remote_replaces_the_oldest() {
    let mut net = Net::new(stat(A_IP), stat(B_IP));
    let ua = net.a.udp_bind(WireAddr { ip: [0; 4], port: 50_001 }, 12, 12, Picked).expect("a");
    let mut ca = UdpClient::of(&net.a, ua);
    let to = |port| WireAddr { ip: B_IP, port };
    let mut send = |net: &mut Net, ports: &[u16]| {
        for &p in ports {
            records::push(&mut ca.tx, to(p), b"x").expect("push");
        }
        // Until nothing moves: every record has met admission (a hit or a question).
        for _ in 0..1_000 {
            net.now += 10_000;
            if !net.step() {
                return;
            }
        }
        panic!("the engines never settled");
    };
    // Nine remotes: each a question once; the ninth replaced the first.
    send(&mut net, &[1, 2, 3, 4, 5, 6, 7, 8, 9]);
    send(&mut net, &[9, 8]);
    assert_eq!(net.asked, (1..=9).map(to).collect::<Vec<_>>(), "hits ask nothing");
    // The first is asked again (and replaces the second); the ninth is still remembered.
    send(&mut net, &[1, 9, 2]);
    assert_eq!(net.asked[9..], [to(1), to(2)]);
    // A refusal is never remembered: asked at every use.
    net.deny = Some(to(77));
    send(&mut net, &[77, 77]);
    assert_eq!(net.asked[11..], [to(77), to(77)]);
}

#[test]
fn ping_is_answered_and_a_silent_host_is_lost_at_its_give_up() {
    let mut net = Net::new(stat(A_IP), stat(B_IP));
    net.a.ping(B_IP, 1, 1_000, 77, net.now).expect("ping");
    net.a.ping([10, 0, 0, 77], 2, 300, 78, net.now).expect("ping");
    net.a.ping([127, 0, 0, 1], 3, 300, 79, net.now).expect("ping");
    net.run(5_000, |n| {
        n.events[0].iter().filter(|e| matches!(e, EngineEvent::Ping(_))).count() == 3
    });
    let pings: Vec<_> = net.events[0]
        .iter()
        .filter_map(|e| if let EngineEvent::Ping(p) = e { Some(*p) } else { None })
        .collect();
    let rtt = |tag| pings.iter().find(|p| p.tag == tag).map(|p| p.rtt_us);
    assert!(rtt(77).is_some_and(|r| r != PING_LOST), "{pings:?}");
    assert_eq!(rtt(78), Some(PING_LOST));
    assert!(rtt(79).is_some_and(|r| r != PING_LOST), "lo answers: {pings:?}");
    assert!(net.now >= 300_000_000, "lost only at its give-up");
}

#[test]
fn dhcp_lease_from_a_scripted_server_sets_both_interfaces() {
    let mut net = Net::new(AddrProfile::Dhcp, stat(B_IP));
    net.dhcp = true;
    net.run(5_000, |n| n.a.addr().is_some());
    let state = net.a.addr().expect("leased");
    assert_eq!(
        (state.addr, state.prefix, state.gateway, state.leased),
        (LEASED, 24, Some(SERVER), true)
    );
    let addr = net.events[0].iter().find_map(|e| match e {
        EngineEvent::Addr { state, up } => Some((*state, *up)),
        _ => None,
    });
    assert_eq!(addr.map(|(s, up)| (s.addr, up)), Some((LEASED, true)));
    let lo = net.a.interface(Which::Lo).expect("lo");
    assert_eq!(lo.ip_addrs().len(), 2, "lo carries the leased address for the hairpin");
    assert_eq!(net.a.target(LEASED), Which::Lo);
    // The static side raised its ADDR at its first turn.
    let b_addr = net.events[1].iter().any(|e| matches!(e, EngineEvent::Addr { up: true, .. }));
    assert!(b_addr && net.b.addr().is_some_and(|s| !s.leased));
}
