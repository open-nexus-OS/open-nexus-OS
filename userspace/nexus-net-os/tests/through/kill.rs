// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! A network driver killed under traffic (RFC-0105 §1 "driver gone and restart"): two devices,
//! a stream in flight on each, and the radio's driver gone with a frame in its hands. The test
//! plays netstackd's role as it stands there (`driver_gone`, `settle_routes`): the device is
//! dropped, the address unit parked, the interface's flows reset because another one leads.
//! Proves: the stream ends within one turn, the other interface's stream runs on, the stack
//! never touches the ring again, and a new driver's attach brings the lease back.

use std::rc::Rc;

use nexus_abi::shared_mem::SharedMem;
use nexus_driverkit::netring::object_bytes;
use nexus_net::wire::WireAddr;
use nexus_net_os::dhcp::{AddrChange, AddrProfile};
use nexus_net_os::engine::{Engine, EngineEvent, NicId, Routes, TcpRef, Which};
use nexus_net_os::scripted::{DhcpScript, OTHER_LEASED};
use nexus_net_os::store::ObjectMem;
use nexus_net_os::tcp::TcpOptions;
use smoltcp::socket::tcp::State;

use super::net::*;
use super::stack::{tcp_object, Client};

const CABLE: NicId = NicId::ALL[0];
const RADIO: NicId = NicId::ALL[1];
/// The radio's peer, in the network the scripted server leases from.
const C_IP: [u8; 4] = [10, 0, 1, 2];
const TOTAL: u64 = 4 * MIB;

/// One machine behind a cable and a radio, a peer on each wire, a DHCP server on the radio's.
struct Machine {
    a: Engine,
    peers: [Engine; 2],
    cable: (Driver, Driver),
    /// `None` while the radio has no driver.
    radio: Option<Driver>,
    far: Driver,
    now: u64,
    events: Vec<EngineEvent>,
}

impl Machine {
    fn new() -> Self {
        let plain = |addr| AddrProfile::Static { addr, prefix: 24, gateway: None };
        let mut a = Engine::new(1, &[CABLE]);
        let mut peers = [Engine::new(2, &[CABLE]), Engine::new(3, &[CABLE])];
        let cable = (
            Driver::attach_nic(&mut a, CABLE, 1, stat(A_IP)),
            Driver::attach(&mut peers[0], 2, plain(B_IP)),
        );
        let radio = Some(Driver::attach_nic(&mut a, RADIO, 3, AddrProfile::Dhcp));
        let far = Driver::attach(&mut peers[1], 4, plain(C_IP));
        a.set_routes(Routes { up: [true, true], default: Some(CABLE) });
        Self { a, peers, cable, radio, far, now: 0, events: Vec::new() }
    }

    /// The machine's own turn alone.
    fn turn(&mut self) -> bool {
        let Self { a, events, now, .. } = self;
        a.turn(*now, &mut |_, _| true, &mut |e| events.push(e)).any()
    }

    /// One round: every turn, both wires. `true` = something moved.
    fn step(&mut self) -> bool {
        let mut moved = self.turn();
        for peer in &mut self.peers {
            moved |= peer.turn(self.now, &mut |_, _| true, &mut |_| {}).any();
        }
        let (mine, theirs) = &mut self.cable;
        let (out, back) = (mine.sent(), theirs.sent());
        moved |= !(out.is_empty() && back.is_empty());
        theirs.inbox.extend(out);
        mine.inbox.extend(back);
        mine.deliver();
        theirs.deliver();
        // What the far peer says to a radio without a driver is lost on the air.
        let back = self.far.sent();
        moved |= !back.is_empty();
        if let Some(radio) = &mut self.radio {
            for frame in radio.sent() {
                moved = true;
                match DhcpScript::other().reply(&frame) {
                    Some(reply) => radio.inbox.push_back(reply),
                    None => self.far.inbox.push_back(frame),
                }
            }
            radio.inbox.extend(back);
            radio.deliver();
        }
        self.far.deliver();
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

    fn leased(&self) -> bool {
        self.a.addr(RADIO).is_some_and(|state| state.addr == OTHER_LEASED)
    }

    /// A connection to the peer at `to` and the peer's end of it, both established.
    fn stream(&mut self, peer: usize, to: [u8; 4]) -> (TcpRef, TcpRef) {
        let opts = TcpOptions::default();
        let at = WireAddr { ip: [0; 4], port: 80 };
        let theirs = self.peers[peer].tcp_listen(tcp_object(), at, Which::Nic(NicId::FIRST), opts);
        let theirs = theirs.expect("listen");
        let to = WireAddr { ip: to, port: 80 };
        let ours = self.a.tcp_connect(tcp_object(), to, opts).expect("connect");
        self.run(5_000, |m| {
            m.a.tcp_state(ours) == Some(State::Established)
                && m.peers[peer].tcp_state(theirs) == Some(State::Established)
        });
        (ours, theirs)
    }
}

/// Every byte of a device object, as its driver's side sees it.
fn snapshot(mem: &Rc<ObjectMem>) -> Vec<u8> {
    let mut bytes = vec![0u8; object_bytes(64).expect("layout")];
    mem.read(0, &mut bytes);
    bytes
}

#[test]
fn a_driver_killed_mid_frame_ends_its_stream_and_nothing_else() {
    let mut m = Machine::new();
    m.run(5_000, |m| m.leased());
    let (cable, cable_far) = m.stream(0, B_IP);
    let (radio, radio_far) = m.stream(1, C_IP);
    assert_eq!((cable.which, radio.which), (Which::Nic(CABLE), Which::Nic(RADIO)));
    let mut ours = [Client::of(&m.a, cable), Client::of(&m.a, radio)];
    let mut far = [Client::of(&m.peers[0], cable_far), Client::of(&m.peers[1], radio_far)];
    let mut pump = |ours: &mut [Client; 2]| {
        for (near, far) in ours.iter_mut().zip(&mut far) {
            near.write_stream(TOTAL);
            near.read_stream();
            far.echo();
        }
    };
    // Both streams are in flight.
    m.run(400_000, |_| {
        pump(&mut ours);
        ours.iter().all(|client| client.got >= MIB / 4)
    });

    // The radio's driver dies with a frame of the stream in its hands: taken, never completed.
    let mut held = None;
    for _ in 0..1_000 {
        ours[1].write_stream(TOTAL);
        m.turn();
        held = m.radio.as_mut().and_then(|driver| driver.side.tx_take().ok().flatten());
        if held.is_some() {
            break;
        }
        m.step();
        m.now += 10_000;
    }
    assert!(held.is_some(), "a frame of the stream was on its way");
    let ring = m.radio.take().map(|driver| driver.mem).expect("the driver");
    // What netstackd does when the doorbell's peer is gone, in its order.
    m.a.drop_device(RADIO);
    assert!(m.a.dhcp_park(RADIO));
    m.a.set_routes(Routes { up: [true, false], default: Some(CABLE) });
    assert!(m.a.tcp_abort(radio));
    let left = snapshot(&ring);
    m.events.clear();
    m.now += 10_000;
    m.turn();

    // Within that one turn the stream is over, and its owner is told.
    assert_eq!(m.a.tcp_state(radio), Some(State::Closed));
    let closed = EngineEvent::TcpState { sock: radio, state: State::Closed };
    assert!(m.events.contains(&closed), "{:?}", m.events);
    assert!(m.a.device(RADIO).is_none());
    assert_eq!(m.a.addr(RADIO).map(|state| state.addr), Some(OTHER_LEASED), "the address stays");

    // The cable's stream runs on to its end, through every deadline of the dead interface.
    let before = ours[0].got;
    m.run(2_000_000, |_| {
        pump(&mut ours);
        ours[0].got == TOTAL
    });
    assert!(ours[0].got > before && ours[1].got < TOTAL);
    assert_eq!(m.a.tcp_state(cable), Some(State::Established));
    // Not a byte of the ring nobody holds was written: no frame, no index, no lent buffer.
    assert!(snapshot(&ring) == left, "the stack wrote into the dead driver's ring");
    assert!(!m.a.dhcp_running(RADIO));

    // The driver's restart: a new object, the unit resumed, the lease back, a stream again.
    m.events.clear();
    m.radio = Some(Driver::attach_nic(&mut m.a, RADIO, 3, AddrProfile::Dhcp));
    let lease = |e: &EngineEvent| matches!(e, EngineEvent::Addr { nic, change: AddrChange::Lease(_) } if *nic == RADIO);
    m.run(5_000, |m| m.events.iter().any(lease));
    assert!(m.leased());
    m.a.set_routes(Routes { up: [true, true], default: Some(CABLE) });
    assert!(m.a.tcp_close(radio));
    assert!(m.peers[1].tcp_close(radio_far));
    let (again, _) = m.stream(1, C_IP);
    assert_eq!(again.which, Which::Nic(RADIO));
    assert!(snapshot(&ring) == left, "the old ring stays untouched after the restart");
}
