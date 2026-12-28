// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! TCP, UDP, ping and DHCP through two engines (the tests of `through.rs` before the split).

use std::rc::Rc;

use nexus_abi::shared_mem::SharedMem;
use nexus_driverkit::shared_ring::{Consumer, Producer, Ring, HEADER_BYTES};
use nexus_net::layout::{
    udp as udp_word, udp_object, udp_ring_slots, PING_LOST, UDP_PAYLOAD_MAX, UDP_SLOT_BYTES,
};
use nexus_net::records::{self, Popped};
use nexus_net::window::ClientWindow;
use nexus_net::wire::WireAddr;
use nexus_net_os::copies::Copies;
use nexus_net_os::dhcp::{AddrChange, AddrProfile};
use nexus_net_os::engine::{Engine, EngineEvent, NicId, TcpRef, Which};
use nexus_net_os::store::{ObjectMem, TcpObject};
use nexus_net_os::tcp::TcpOptions;
use nexus_net_os::udp::UdpId;
use nexus_net_os::udp::UdpKind::{Bound, Client as Picked};
use smoltcp::socket::tcp::State;

use super::net::*;

fn byte(i: u64) -> u8 {
    (i.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56) as u8 ^ i as u8
}

/// A TCP client over its object's client view.
pub(super) struct Client {
    view: ObjectMem,
    win: ClientWindow,
    pub(super) sent: u64,
    pub(super) got: u64,
}

impl Client {
    pub(super) fn of(engine: &Engine, sock: TcpRef) -> Self {
        let obj = engine.tcp_object(sock).expect("object");
        let win = ClientWindow::new(obj.rx_log2(), obj.tx_log2()).expect("sizes");
        Self { view: obj.client_view(), win, sent: 0, got: 0 }
    }

    /// Writes the next stream bytes up to `total` and commits.
    pub(super) fn write_stream(&mut self, total: u64) {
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
    pub(super) fn read_stream(&mut self) {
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
    pub(super) fn echo(&mut self) {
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

pub(super) fn tcp_object() -> TcpObject {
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
        .tcp_listen(tcp_object(), WireAddr { ip: [0; 4], port: 7 }, Which::Nic(NicId::FIRST), opts)
        .expect("listen");
    let c = net.a.tcp_connect(tcp_object(), WireAddr { ip: B_IP, port: 7 }, opts).expect("connect");
    assert_eq!(c.which, Which::Nic(NicId::FIRST));
    echo_mib(&mut net, (true, c), (false, s));
    let (ta, tb) = (net.a.tcp_counters(), net.b.tcp_counters());
    assert_eq!((ta.tx_bytes, ta.rx_bytes, tb.tx_bytes, tb.rx_bytes), (MIB, MIB, MIB, MIB));
    assert_eq!(
        (net.a.copies(), net.b.copies()),
        (Copies::default(), Copies::default()),
        "TCP ours 0/0"
    );
    let phy = net.a.device(NicId::FIRST).expect("device").counters();
    assert!(phy.rx_frames > 700 && phy.tx_frames > 700, "{phy:?}");
    assert_eq!(net.a.device(NicId::FIRST).expect("device").faults(), (0, 0, 0, 0));
    assert_eq!(net.b.device(NicId::FIRST).expect("device").faults(), (0, 0, 0, 0));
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
    assert_eq!(net.a.listen_ifaces(at.ip), [Which::Lo]);
    let s = net.a.tcp_listen(tcp_object(), at, Which::Lo, opts).expect("listen");
    let c = net.a.tcp_connect(tcp_object(), at, opts).expect("connect");
    assert_eq!(c.which, Which::Lo);
    echo_mib(&mut net, (true, c), (true, s));
    assert_eq!(net.a.copies(), Copies::default(), "TCP ours 0/0 over lo");
    assert_eq!(
        net.a.device(NicId::FIRST).expect("device").counters().tx_frames,
        0,
        "lo never touches the NIC"
    );
    let (frames, dropped) = net.a.loop_counters();
    println!(
        "through lo: tx_moved={} lo frames={frames} dropped={dropped}",
        net.a.tcp_counters().tx_moved
    );
    assert_eq!(net.a.target(A_IP), Which::Lo, "the own address is the hairpin");
}

/// A client's two record rings over a UDP object's client view.
pub(super) struct UdpClient {
    pub(super) rx: Consumer<Rc<ObjectMem>>,
    pub(super) tx: Producer<Rc<ObjectMem>>,
    pub(super) view: Rc<ObjectMem>,
}

impl UdpClient {
    pub(super) fn of(engine: &Engine, sock: UdpId) -> Self {
        Self::with_rings(engine, sock, 12)
    }

    /// Over rings of `2^log2` bytes each.
    pub(super) fn with_rings(engine: &Engine, sock: UdpId, log2: u8) -> Self {
        let view = Rc::new(engine.udp_object(sock).expect("object").peer_view());
        let (rx_at, tx_at, _) = udp_object(log2, log2, HEADER_BYTES).expect("layout");
        let slots = udp_ring_slots(log2);
        let ring = |at| Ring::attach(view.clone(), at, UDP_SLOT_BYTES, slots).expect("ring");
        Self { rx: ring(rx_at).into_consumer(), tx: ring(tx_at).into_producer(), view }
    }

    pub(super) fn recv(&mut self) -> Option<(WireAddr, Vec<u8>)> {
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

/// The group filter of a link whose driver hands the stack every group frame (RFC-0105 §1:
/// virtio-net, and the board's MAC with its hash words all ones): a bound socket that joined
/// one group gets nothing of a datagram to another group on the same port.
#[test]
fn test_reject_datagram_to_a_group_not_joined() {
    const PORT: u16 = 37_020;
    let (joined, other) = ([239, 42, 0, 1], [239, 42, 0, 2]);
    let mut net = Net::new(stat(A_IP), stat(B_IP));
    let ua = net.a.udp_bind(WireAddr { ip: [0; 4], port: 5001 }, 12, 12, Bound).expect("bind a");
    let ub = net.b.udp_bind(WireAddr { ip: [0; 4], port: PORT }, 12, 12, Bound).expect("bind b");
    net.b.udp_join(ub, joined, net.now).expect("join");
    assert_eq!(net.b.udp_groups().collect::<Vec<_>>(), [(joined, 1)]);
    let (mut ca, mut cb) = (UdpClient::of(&net.a, ua), UdpClient::of(&net.b, ub));
    // The mock wire carries every frame, as the drivers do: the refusal below is the stack's.
    records::push(&mut ca.tx, WireAddr { ip: other, port: PORT }, b"not ours").expect("push");
    records::push(&mut ca.tx, WireAddr { ip: joined, port: PORT }, b"ours").expect("push");
    let mut got = Vec::new();
    net.run(5_000, |_| {
        while let Some((_, payload)) = cb.recv() {
            got.push(payload);
        }
        !got.is_empty()
    });
    // Sent first, never delivered: only the joined group's datagram arrived, and nothing after.
    net.run(200, |n| !n.step());
    while let Some((_, payload)) = cb.recv() {
        got.push(payload);
    }
    assert_eq!(got, [b"ours".to_vec()]);
    // Both datagrams left A toward their group (the admit hook saw both destinations).
    for group in [other, joined] {
        assert!(net.asked.contains(&WireAddr { ip: group, port: PORT }), "{group:?} never sent");
    }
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
    net.run(5_000, |n| n.a.addr(NicId::FIRST).is_some());
    let state = net.a.addr(NicId::FIRST).expect("leased");
    assert_eq!(
        (state.addr, state.prefix, state.gateway, state.leased),
        (LEASED, 24, Some(SERVER), true)
    );
    let addr = net.events[0].iter().find_map(|e| match e {
        EngineEvent::Addr { change: AddrChange::Lease(lease), .. } => Some(lease.state),
        _ => None,
    });
    assert_eq!(addr.map(|s| s.addr), Some(LEASED));
    let lo = net.a.interface(Which::Lo).expect("lo");
    assert_eq!(lo.ip_addrs().len(), 2, "lo carries the leased address for the hairpin");
    assert_eq!(net.a.target(LEASED), Which::Lo);
    // The static side raised its ADDR at its first turn.
    let b_addr = net.events[1]
        .iter()
        .any(|e| matches!(e, EngineEvent::Addr { change: AddrChange::Static(_), .. }));
    assert!(b_addr && net.b.addr(NicId::FIRST).is_some_and(|s| !s.leased));
}
