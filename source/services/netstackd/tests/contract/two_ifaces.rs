// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the cable and the radio in one stack (RFC-0137; `src/os/ifaces.rs`): two drivers,
//! each with its own wire and its own DHCP server. Proves: each interface has its own address,
//! level and switch; the cable leads; pulled, new flows take the radio in the same turn and the
//! cable's end with `ERROR`; back, it leads again and the radio's flows live on; without another
//! way nothing ends; nobody connects in over the radio; a third driver gets no interface.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: 8 tests, 2 of them rejects

use netstackd::{IfaceState, Moved, Stack, CABLE, RADIO};
use nexus_driverkit::netring::control::{OP_ATTACH, OP_NOTIFY, OP_RING};
use nexus_driverkit::netring::{STATE_ATTACHED, STATE_DOWN};
use nexus_net::layout::{addr_cause, event, Event};
use nexus_net::wire::{
    self, if_state, medium, status, ConnectBody, IfInfo, ListenBody, ResolveBody, WireAddr,
};
use nexus_net_os::engine::{NicId, Which};
use nexus_net_os::scripted::{arp_reply_as, DhcpScript, LEASED, OTHER_LEASED, OTHER_SERVER};

use crate::common::{
    attach, attach_as, device, device_frame, open, settle, stack, Client, FakeSys, Wire, NODE_A,
    OTHER_MAC,
};

const RADIO_MAC: [u8; 6] = [2, 0, 0, 0, 0, 9];
/// An address of neither network.
const FAR: [u8; 4] = [192, 0, 2, 1];
const UP: u32 = 1;

fn radio_driver() -> u64 {
    nexus_abi::service_id_from_name(b"wifid")
}

/// A stack with both devices, their servers, and a client that hears everything.
struct Two {
    stack: Stack<FakeSys>,
    client: Client,
    /// Cable and radio, each with the server behind it.
    wires: [(Wire, DhcpScript); 2],
    now: u64,
    heard: Vec<Event>,
}

impl Two {
    fn new() -> Self {
        let mut stack = stack();
        let client = open(&mut stack, 0xC11E, 1, 50);
        let cable = attach(&mut stack, 100, OTHER_MAC);
        let radio = attach_as(&mut stack, radio_driver(), 200, RADIO_MAC);
        let wires = [(cable, DhcpScript::home(true)), (radio, DhcpScript::other())];
        Self { stack, client, wires, now: 0, heard: Vec::new() }
    }

    /// Both interfaces leased.
    fn leased() -> Self {
        let mut two = Self::new();
        two.run(|t| [CABLE, RADIO].iter().all(|n| t.state(*n) == IfaceState::Bound));
        two.heard.clear();
        two
    }

    fn state(&self, nic: NicId) -> IfaceState {
        self.stack.iface_state(nic)
    }

    fn step(&mut self) -> bool {
        settle(&mut self.stack, self.now);
        self.heard.extend(self.client.events());
        let mut moved = false;
        for (wire, script) in &mut self.wires {
            for frame in wire.sent() {
                moved = true;
                let reply = script.reply(&frame).or_else(|| arp_reply_as(&frame, script.server));
                if let Some(reply) = reply.filter(|r| !r.is_empty()) {
                    assert!(wire.deliver(&reply), "the stack lent no receive buffer");
                }
            }
        }
        moved
    }

    fn run(&mut self, mut done: impl FnMut(&mut Self) -> bool) {
        for _ in 0..2_000 {
            let moved = self.step();
            if done(self) {
                return;
            }
            self.now += 10_000;
            if !moved {
                let next = self.stack.next_deadline().expect("idle with no deadline");
                self.stack.deadline_taken();
                self.now = self.now.max(next);
            }
        }
        panic!("the stack did not get there");
    }

    /// The link word of `nic`'s driver.
    fn link(&mut self, nic: NicId, up: bool, generation: u32) {
        self.wires[nic.idx()].0.side.set_link((u32::from(up) * UP) | (generation << 1));
        self.step();
    }

    /// `TCP_CONNECT` to `ip`: the handle and the interface it lives on.
    fn connect(&mut self, ip: [u8; 4]) -> (u32, Which) {
        let addr = WireAddr { ip, port: 443 };
        let body =
            ConnectBody { addr, flags: 0, rx_log2: 12, tx_log2: 12, give_up_ms: 60_000 }.encode();
        let answer = self.client.call(&mut self.stack, self.now, wire::OP_TCP_CONNECT, &body);
        assert_eq!(answer.status, status::OK);
        let Moved::Tcp(r) = answer.moved else { panic!("a TCP socket moves its object") };
        (answer.sock(), r.which)
    }

    fn level(&mut self, body: &[u8]) -> IfInfo {
        let answer = self.client.call(&mut self.stack, self.now, wire::OP_IF_INFO, body);
        assert_eq!(answer.status, status::OK);
        IfInfo::decode(&answer.body).expect("the level")
    }

    /// The `ERROR` codes `sock` heard.
    fn errors(&self, sock: u32) -> Vec<u32> {
        let mine = self.heard.iter().filter(|e| e.kind == event::ERROR && e.sock == sock);
        mine.map(|e| e.a).collect()
    }
}

#[test]
fn each_interface_has_its_own_address_level_and_lines() {
    let mut two = Two::new();
    two.run(|t| [CABLE, RADIO].iter().all(|n| t.state(*n) == IfaceState::Bound));
    let addr = |n| two.stack.engine().addr(n).map(|a| a.addr);
    assert_eq!((addr(CABLE), addr(RADIO)), (Some(LEASED), Some(OTHER_LEASED)));
    // The edges name their interface.
    let of = |kind| two.heard.iter().filter(move |e| e.kind == kind);
    let addrs: Vec<_> = of(event::ADDR).map(|e| (e.flags, e.a, e.b >> 16)).collect();
    let words = |ip| u32::from_le_bytes(ip);
    assert!(addrs.contains(&(addr_cause::BOUND, words(LEASED), 0)));
    assert!(addrs.contains(&(addr_cause::BOUND, words(OTHER_LEASED), 1)));
    assert!(of(event::LINK).any(|e| e.b == 0) && of(event::LINK).any(|e| e.b == 1));
    // The cable's lines are the contracts they were; the radio's name it.
    let sys = two.stack.sys();
    assert!(sys.has_line("SELFTEST: net iface ok") && sys.has_line("net: iface ok if=1"));
    assert!(sys.has_line("net: dhcp bound 10.0.0.9/24 gw=10.0.0.254"));
    assert!(sys.has_line("net: dhcp bound 10.0.1.9/24 gw=10.0.1.254 if=1"));
    assert_eq!(sys.settled, 1);
    let (cable, radio) = (two.level(&[0]), two.level(&[1]));
    assert_eq!((cable.ifindex, cable.medium, cable.ifaces), (0, medium::ETHERNET, 2));
    assert_eq!((radio.ifindex, radio.medium, radio.state), (1, medium::WLAN, if_state::BOUND));
    assert_eq!((radio.addr, radio.lease_server), (OTHER_LEASED, OTHER_SERVER));
    assert_eq!(two.level(&[]), cable, "without an index: the one that leads");
    // A session opened now hears both levels at once.
    let mut late = open(&mut two.stack, 0xC11E, 2, 51);
    let first: Vec<_> = late.events().iter().map(|e| (e.kind, e.b >> 16)).collect();
    assert_eq!(first, [(event::ADDR, 0), (event::ADDR, 1)]);
}

#[test]
fn sockets_on_a_lost_default_get_error() {
    let mut two = Two::leased();
    let (far, on) = two.connect(FAR);
    let (near, near_on) = two.connect([10, 0, 1, 77]);
    assert_eq!((on, near_on), (Which::Nic(CABLE), Which::Nic(RADIO)));
    // The cable is pulled: the radio leads in that very turn.
    two.link(CABLE, false, 0);
    assert_eq!(two.stack.default_iface(), RADIO);
    assert_eq!(two.errors(far), [u32::from(status::IO)]);
    assert_eq!(two.errors(near), [0u32; 0], "the radio's flows never notice");
    assert_eq!(two.level(&[]).ifindex, 1);
    assert_eq!(two.connect(FAR).1, Which::Nic(RADIO), "new flows take it at once");
    assert!(two.stack.sys().has_line("net: default route if=1 medium=wlan"));
    // Said once, ended once.
    two.step();
    assert_eq!(two.errors(far).len(), 1);
    assert_eq!(two.stack.sys().lines_starting("net: default route if=1"), 1);
}

#[test]
fn a_cable_that_comes_back_leads_again_and_the_radio_s_flows_live_on() {
    let mut two = Two::leased();
    two.link(CABLE, false, 0);
    let (over_radio, on) = two.connect(FAR);
    assert_eq!(on, Which::Nic(RADIO));
    two.link(CABLE, true, 1);
    assert_eq!(two.state(CABLE), IfaceState::Unverified);
    assert_eq!(two.stack.default_iface(), RADIO, "not before its address is confirmed");
    two.run(|t| t.state(CABLE) == IfaceState::Bound);
    assert_eq!(two.stack.default_iface(), CABLE);
    assert_eq!(two.connect(FAR).1, Which::Nic(CABLE));
    assert_eq!(two.errors(over_radio), [0u32; 0]);
}

#[test]
fn without_another_way_nothing_ends_until_there_is_one() {
    let mut two = Two::leased();
    two.link(RADIO, false, 0);
    let (sock, _) = two.connect(FAR);
    two.link(CABLE, false, 0);
    for _ in 0..3 {
        two.step();
    }
    assert_eq!(two.errors(sock), [0u32; 0], "a flap ends no flow when nobody else leads");
    assert_eq!(two.stack.default_iface(), CABLE, "what waits, waits for the cable");
    two.link(RADIO, true, 1);
    two.run(|t| t.state(RADIO) == IfaceState::Bound);
    assert_eq!(two.errors(sock), [u32::from(status::IO)], "now there is a better way");
}

#[test]
fn a_name_asked_over_a_lost_cable_is_answered_not_found() {
    let mut two = Two::leased();
    let mut body = [0u8; 300];
    let n = ResolveBody { tag: 5, name: b"example.test" }.encode(&mut body).expect("fits");
    let asked = two.client.call(&mut two.stack, two.now, wire::OP_RESOLVE, &body[..n]);
    assert_eq!(asked.status, status::OK);
    two.link(CABLE, false, 0);
    two.step();
    let answers: Vec<_> = two.heard.iter().filter(|e| e.kind == event::RESOLVED).collect();
    assert_eq!(answers.len(), 1);
    assert_eq!((answers[0].a, answers[0].flags), (5, status::NOT_FOUND));
}

#[test]
fn each_switch_moves_its_own_interface() {
    let mut two = Two::leased();
    two.stack.on_setting("net.wlan", "off");
    two.step();
    assert_eq!((two.state(CABLE), two.state(RADIO)), (IfaceState::Bound, IfaceState::Down));
    assert!(two.stack.sys().has_line("net: admin down if=1"));
    // Its driver reads it, and only its driver: a radio is silent when it is off.
    let states = |two: &Two| [CABLE, RADIO].map(|nic| two.wires[nic.idx()].0.side.stack_state());
    assert_eq!(states(&two), [STATE_ATTACHED, STATE_ATTACHED | STATE_DOWN]);
    assert!(!two.stack.sys().has_line("net: admin down"));
    // A key of the driver's below it is nobody's switch here.
    two.stack.on_setting("net.wlan.join", "off");
    two.stack.on_setting("net.ethernet", "off");
    two.step();
    assert_eq!(two.state(CABLE), IfaceState::Down);
    two.stack.on_setting("net.wlan", "on");
    two.run(|t| t.state(RADIO) == IfaceState::Bound);
    assert_eq!(two.stack.default_iface(), RADIO);
    assert_eq!(two.stack.admin_refused(RADIO), 0);
    assert_eq!(states(&two), [STATE_ATTACHED | STATE_DOWN, STATE_ATTACHED]);
}

#[test]
fn test_reject_inbound_on_a_medium_without_ingress_policy() {
    let mut two = Two::leased();
    let addr = WireAddr { ip: [0; 4], port: 80 };
    let body = ListenBody { addr, flags: 0, rx_log2: 12, tx_log2: 12, backlog: 2 }.encode();
    let answer = two.client.call(&mut two.stack, two.now, wire::OP_TCP_LISTEN, &body);
    assert_eq!(answer.status, status::OK);
    let places = two.stack.engine().listen_ifaces([0; 4]);
    assert_eq!(places, [Which::Nic(CABLE), Which::Lo], "no place on the radio");
}

#[test]
fn test_reject_attach_of_a_third_device() {
    let mut two = Two::leased();
    let third = nexus_abi::service_id_from_name(b"emacd");
    let wire = device(&mut two.stack, 700, NODE_A);
    for (op, cap) in [(OP_ATTACH, 700), (OP_NOTIFY, 701), (OP_RING, 702)] {
        let outcome = device_frame(&mut two.stack, third, op, Some(cap));
        assert!(outcome.reply.is_none() && outcome.cap_taken, "refused, its capability closed");
    }
    assert!(!two.stack.sys().mapped.contains(&700), "closed UNMAPPED");
    assert_eq!(
        two.stack
            .sys()
            .lines_starting("netstackd: attach refused (another driver holds the interface)"),
        3
    );
    assert_ne!(wire.side.stack_state(), nexus_driverkit::netring::STATE_ATTACHED);
    // The machine runs on.
    assert_eq!((two.state(CABLE), two.state(RADIO)), (IfaceState::Bound, IfaceState::Bound));
    // The radio's driver dies parked: the stack learns it at its doorbell, and its interface
    // alone is absent.
    assert_eq!(two.wires[1].0.side.sleep_arm_for(false), Ok(true), "the driver parked");
    two.stack.sys_mut().dead.push(202);
    let _ = two.connect([10, 0, 1, 77]);
    two.step();
    assert_eq!(two.state(RADIO), IfaceState::Absent);
    assert_eq!(two.state(CABLE), IfaceState::Bound);
    assert!(two.stack.sys().has_line("net: link down (driver gone) if=1"));
}
