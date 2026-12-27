// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! One stack behind two network devices (RFC-0137): a cable, open for inbound, and a radio,
//! closed for it, each with a peer of its own on its own wire.

use std::collections::VecDeque;

use nexus_abi::shared_mem::SharedMem;
use nexus_net::layout::udp as udp_word;
use nexus_net::records;
use nexus_net::wire::WireAddr;
use nexus_net_os::dhcp::AddrProfile;
use nexus_net_os::dns::ResolveError;
use nexus_net_os::engine::{Engine, EngineError, EngineEvent, NicId, Routes, TcpRef, Which};
use nexus_net_os::tcp::TcpOptions;
use nexus_net_os::udp::UdpKind::Bound;
use smoltcp::socket::tcp::State;

use super::net::*;
use super::stack::{tcp_object, UdpClient};

const CABLE: NicId = NicId::ALL[0];
const RADIO: NicId = NicId::ALL[1];
/// The peers: `b` at the cable's wire, `c` at the radio's.
const C_IP: [u8; 4] = [10, 9, 0, 2];
const RADIO_IP: [u8; 4] = [10, 9, 0, 1];

fn plain(ip: [u8; 4]) -> AddrProfile {
    AddrProfile::Static { addr: ip, prefix: 24, gateway: None }
}

struct Two {
    a: Engine,
    peers: [Engine; 2],
    /// `a`'s driver and the peer's, per wire.
    wires: [(Driver, Driver); 2],
    now: u64,
    events: Vec<EngineEvent>,
    /// Frames that left `a` by each wire.
    left: [Vec<Vec<u8>>; 2],
}

impl Two {
    fn new(cable: [u8; 4], radio: [u8; 4], b: [u8; 4], c: [u8; 4]) -> Self {
        let mut a = Engine::new(1, &[CABLE]);
        let mut peers = [Engine::new(2, &[CABLE]), Engine::new(3, &[CABLE])];
        let wires = [
            (
                Driver::attach_nic(&mut a, CABLE, 1, stat(cable)),
                Driver::attach(&mut peers[0], 2, stat(b)),
            ),
            (
                Driver::attach_nic(&mut a, RADIO, 3, stat(radio)),
                Driver::attach(&mut peers[1], 4, stat(c)),
            ),
        ];
        a.set_routes(Routes { up: [true, true], default: Some(CABLE) });
        Self { a, peers, wires, now: 0, events: Vec::new(), left: [Vec::new(), Vec::new()] }
    }

    fn step(&mut self) -> bool {
        let Self { a, peers, wires, now, events, left } = self;
        let mut admit = |_, _| true;
        let mut moved = a.turn(*now, &mut admit, &mut |e| events.push(e)).any();
        for ((peer, (mine, theirs)), left) in peers.iter_mut().zip(wires).zip(left) {
            moved |= peer.turn(*now, &mut admit, &mut |_| {}).any();
            for (from, to) in [(true, false), (false, true)] {
                let frames = if from { mine.sent() } else { theirs.sent() };
                moved |= !frames.is_empty();
                if from {
                    left.extend(frames.iter().cloned());
                }
                let inbox: &mut VecDeque<_> = if to { &mut mine.inbox } else { &mut theirs.inbox };
                inbox.extend(frames);
            }
            mine.deliver();
            theirs.deliver();
        }
        moved
    }

    fn run(&mut self, max: usize, mut done: impl FnMut(&mut Self) -> bool) {
        for _ in 0..max {
            if done(self) {
                return;
            }
            if self.step() {
                self.now += 10_000;
                continue;
            }
            let all = [&self.a, &self.peers[0], &self.peers[1]];
            let next = all.into_iter().filter_map(Engine::next_deadline_ns).min();
            self.now = self.now.max(next.expect("idle with no deadline")) + 1;
        }
        assert!(done(self), "not done after {max} rounds");
    }

    fn state(&self, sock: TcpRef) -> Option<State> {
        self.a.tcp_state(sock)
    }
}

fn listener(peer: &mut Engine, port: u16) -> TcpRef {
    let at = WireAddr { ip: [0; 4], port };
    let place = Which::Nic(NicId::FIRST);
    peer.tcp_listen(tcp_object(), at, place, TcpOptions::default()).expect("listen")
}

/// The source address of every IPv4 frame in `frames`.
fn sources(frames: &[Vec<u8>]) -> Vec<[u8; 4]> {
    let v4 = frames.iter().filter(|f| f.len() >= 34 && f[12..14] == [8, 0]);
    v4.map(|f| [f[26], f[27], f[28], f[29]]).collect()
}

#[test]
fn a_connection_lives_on_the_interface_of_its_target() {
    let mut two = Two::new(A_IP, RADIO_IP, B_IP, C_IP);
    listener(&mut two.peers[0], 80);
    listener(&mut two.peers[1], 80);
    let opts = TcpOptions::default();
    let over = |two: &mut Two, ip| {
        two.a.tcp_connect(tcp_object(), WireAddr { ip, port: 80 }, opts).expect("connect")
    };
    let (b, c) = (over(&mut two, B_IP), over(&mut two, C_IP));
    assert_eq!((b.which, c.which), (Which::Nic(CABLE), Which::Nic(RADIO)));
    two.run(5_000, |t| [b, c].iter().all(|s| t.state(*s) == Some(State::Established)));
    assert_eq!(two.a.tcp_endpoints(b).map(|(local, _)| local.ip), Some(A_IP));
    assert_eq!(two.a.tcp_endpoints(c).map(|(local, _)| local.ip), Some(RADIO_IP));
    // The default moves: neither connection does.
    two.a.set_routes(Routes { up: [true, true], default: Some(RADIO) });
    assert_eq!((two.state(b), two.state(c)), (Some(State::Established), Some(State::Established)));
    let far = over(&mut two, [192, 0, 2, 1]);
    assert_eq!(far.which, Which::Nic(RADIO), "a new flow takes the new default");
    for _ in 0..4 {
        two.step();
    }
    assert!(sources(&two.left[0]).iter().all(|s| *s == A_IP));
    assert!(sources(&two.left[1]).iter().all(|s| *s == RADIO_IP));
}

#[test]
fn two_interfaces_on_one_subnet_answer_for_their_own_address() {
    // The desk: the cable and the radio end in the same network.
    let same = [10, 0, 0, 3];
    let mut two = Two::new(A_IP, same, B_IP, [10, 0, 0, 4]);
    let pings = [(0, A_IP), (0, same), (1, same), (1, A_IP)];
    for (tag, (peer, to)) in pings.into_iter().enumerate() {
        two.peers[peer].ping(to, tag as u16, 200, tag as u32, 0).expect("ping");
    }
    let mut heard = [None; 4];
    for _ in 0..200 {
        let Two { a, peers, wires, now, .. } = &mut two;
        let mut admit = |_, _| true;
        let mut moved = a.turn(*now, &mut admit, &mut |_| {}).any();
        for (peer, (mine, theirs)) in peers.iter_mut().zip(wires) {
            let mut note = |e: EngineEvent| {
                if let EngineEvent::Ping(done) = e {
                    heard[done.tag as usize] = Some(done.rtt_us != u32::MAX);
                }
            };
            moved |= peer.turn(*now, &mut admit, &mut note).any();
            let (out, back) = (mine.sent(), theirs.sent());
            moved |= !(out.is_empty() && back.is_empty());
            theirs.inbox.extend(out);
            mine.inbox.extend(back);
            mine.deliver();
            theirs.deliver();
        }
        *now += if moved { 10_000 } else { 50_000_000 };
    }
    assert_eq!(heard, [Some(true), Some(false), Some(true), Some(false)]);
}

#[test]
fn test_reject_frame_with_the_other_interface_source() {
    let mut two = Two::new(A_IP, RADIO_IP, B_IP, C_IP);
    // Bound to the cable's address: a record for the radio's network has no way out.
    let at = WireAddr { ip: A_IP, port: 5000 };
    let sock = two.a.udp_bind(at, 12, 12, Bound).expect("bind");
    let mut client = UdpClient::of(&two.a, sock);
    let _ = records::push(&mut client.tx, WireAddr { ip: C_IP, port: 9 }, b"no").expect("push");
    let _ = records::push(&mut client.tx, WireAddr { ip: B_IP, port: 9 }, b"yes").expect("push");
    for _ in 0..8 {
        two.step();
        two.now += 10_000;
    }
    assert_eq!(client.view.load32(udp_word::DROPPED), 1);
    assert_eq!(sources(&two.left[0]), [A_IP]);
    assert_eq!(sources(&two.left[1]), [[0u8; 4]; 0]);
}

#[test]
fn test_reject_inbound_on_a_medium_without_ingress_policy() {
    let mut two = Two::new(A_IP, RADIO_IP, B_IP, C_IP);
    assert_eq!(two.a.listen_ifaces([0; 4]), [Which::Nic(CABLE), Which::Lo]);
    assert_eq!(two.a.listen_ifaces(RADIO_IP), [Which::Lo], "its own address: this machine only");
    // A datagram nobody asked for: heard over the cable, dropped over the radio.
    let sock = two.a.udp_bind(WireAddr { ip: [0; 4], port: 7 }, 12, 12, Bound).expect("bind");
    let mut client = UdpClient::of(&two.a, sock);
    let mut theirs = Vec::new();
    for (peer, to) in [(0, A_IP), (1, RADIO_IP)] {
        let from = WireAddr { ip: [0; 4], port: 9 };
        let s = two.peers[peer].udp_bind(from, 12, 12, Bound).expect("bind");
        let mut c = UdpClient::of(&two.peers[peer], s);
        let _ = records::push(&mut c.tx, WireAddr { ip: to, port: 7 }, b"hello").expect("push");
        theirs.push(c);
    }
    let mut heard = Vec::new();
    two.run(5_000, |t| {
        heard.extend(client.recv().map(|(from, _)| from.ip));
        !heard.is_empty() && t.a.udp_unsolicited() == 1
    });
    assert_eq!(heard, [B_IP]);
    // Once this socket spoke to the radio's peer, the answer comes in.
    let _ = records::push(&mut client.tx, WireAddr { ip: C_IP, port: 9 }, b"ask").expect("push");
    two.run(5_000, |_| {
        if let Some((from, _)) = theirs[1].recv() {
            let _ = records::push(&mut theirs[1].tx, from, b"answer").expect("push");
        }
        heard.extend(client.recv().map(|(from, _)| from.ip));
        heard.len() == 2
    });
    assert_eq!(heard, [B_IP, C_IP]);
    // Groups: only the interface that takes inbound traffic is a member.
    two.a.udp_join(sock, [239, 1, 2, 3], two.now).expect("join");
    let member = |n| {
        two.a
            .interface(Which::Nic(n))
            .expect("nic")
            .has_multicast_group(std::net::Ipv4Addr::new(239, 1, 2, 3))
    };
    assert_eq!((member(CABLE), member(RADIO)), (true, false));
}

#[test]
fn a_record_waits_only_for_its_own_interface() {
    let mut two = Two::new(A_IP, RADIO_IP, B_IP, C_IP);
    let sock = two.a.udp_bind(WireAddr { ip: [0; 4], port: 5000 }, 14, 14, Bound).expect("bind");
    let mut client = UdpClient::with_rings(&two.a, sock, 14);
    let at = WireAddr { ip: [0; 4], port: 9 };
    let theirs = two.peers[1].udp_bind(at, 12, 12, Bound).expect("bind");
    let mut theirs = UdpClient::of(&two.peers[1], theirs);
    // The cable's neighbour never answers: its library queue fills and stays full.
    let gone = WireAddr { ip: [10, 0, 0, 77], port: 9 };
    for _ in 0..3 {
        let _ = records::push(&mut client.tx, gone, &[0; 1400]).expect("push");
    }
    let _ =
        records::push(&mut client.tx, WireAddr { ip: C_IP, port: 9 }, b"through").expect("push");
    let mut got = None;
    two.run(5_000, |_| {
        got = got.take().or_else(|| theirs.recv());
        got.is_some()
    });
    assert_eq!(got.map(|(_, p)| p), Some(b"through".to_vec()));
}

#[test]
fn names_are_asked_over_the_default_and_end_when_its_link_is_gone() {
    let mut two = Two::new(A_IP, RADIO_IP, B_IP, C_IP);
    assert_eq!(two.a.default_nic(), CABLE);
    // A declared profile names no server.
    assert_eq!(two.a.resolve("example.test", 1, 0), Err(ResolveError::NoServer));
    assert!(!two.a.resolve_abandon(CABLE), "nothing was outstanding");
    two.a.drop_device(CABLE);
    two.a.set_routes(Routes { up: [false, true], default: Some(RADIO) });
    assert_eq!(two.a.default_nic(), RADIO);
    let to = WireAddr { ip: B_IP, port: 80 };
    let sock = two.a.tcp_connect(tcp_object(), to, TcpOptions::default()).expect("connect");
    assert_eq!(sock.which, Which::Nic(RADIO), "the cable's network is reached over the default");
}

#[test]
fn a_station_takes_the_address_of_its_next_network() {
    let mut two = Two::new(A_IP, RADIO_IP, B_IP, C_IP);
    assert!(!two.a.follow_mac(RADIO), "the declared one");
    let next = [2, 7, 7, 7, 7, 7];
    two.wires[1].0.side.set_mac(next);
    assert!(two.a.follow_mac(RADIO));
    assert_eq!(two.a.device(RADIO).map(|d| d.mac()), Some(next));
    two.wires[1].0.side.set_mac([0xFF; 6]);
    assert!(!two.a.follow_mac(RADIO), "a group address is not taken");
    two.left[1].clear();
    let _ = two.a.ping(C_IP, 1, 100, 1, two.now);
    two.step();
    let first = two.left[1].first().expect("the question for the neighbour");
    assert_eq!(first[6..12], next, "frames carry it");
}

#[test]
fn an_engine_without_a_radio_has_no_way_over_it() {
    let mut a = Engine::new(1, &[CABLE]);
    let _wire = Driver::attach_nic(&mut a, CABLE, 1, plain(A_IP));
    a.set_routes(Routes { up: [true, false], default: Some(RADIO) });
    let to = WireAddr { ip: [192, 0, 2, 1], port: 80 };
    let refused = a.tcp_connect(tcp_object(), to, TcpOptions::default());
    assert_eq!(refused.err(), Some(EngineError::NoDevice));
}
