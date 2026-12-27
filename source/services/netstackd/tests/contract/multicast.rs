// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `UDP_JOIN` (RFC-0105 §2 "Multicast membership", amendment 2026-12-10). A membership
//! exists only for a fixed-port UDP socket of the asking session whose kernel-attributed subject
//! `net.connect` admits to (group, that port). It never exists for a client socket or a group
//! outside 224/4. It is refcounted per group and left with the last member socket or session, and
//! there are ≤ 4 groups per stack (above that, `NO_BUFS`, counted). The group's datagrams reach a
//! bound socket over the NIC only while the stack is a member: frames from a mock driver, the
//! real engine.
//! OWNERS: @runtime @security
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: 7 tests, 5 of them rejects

use std::net::Ipv4Addr;
use std::rc::Rc;

use netstackd::{Stack, CABLE};
use nexus_abi::policyd::ABI_CLASS_NET_CONNECT;
use nexus_abi::shared_mem::SharedMem;
use nexus_driverkit::netring::control::{OP_ATTACH, OP_NOTIFY, OP_RING};
use nexus_driverkit::netring::{object_bytes, DriverSide, NetGeometry, LINK_UP};
use nexus_net::wire::{self, status, JoinBody, ListenBody, WireAddr};
use nexus_net_os::engine::Which;
use nexus_net_os::store::{ObjectMem, SharedObject};

use crate::common::{device_frame, driver_id, open, settle, stack, Asked, Client, FakeSys};
use crate::common::{UdpClient, NODE_A};

const A: u64 = 0xA11CE;
const B: u64 = 0xB0B;
/// The discovery group and port (RFC-0128; dsoftbusd's profile in `policies/base.toml`).
const GROUP: [u8; 4] = [239, 42, 0, 1];
const PORT: u16 = 37020;
/// Node B of the 2-VM harness: the sender of the group's datagrams.
const PEER: [u8; 4] = [10, 42, 0, 11];

fn any(port: u16) -> WireAddr {
    WireAddr { ip: [0; 4], port }
}

fn join(stack: &mut Stack<FakeSys>, client: &Client, sock: u32, group: [u8; 4]) -> u8 {
    let body = JoinBody { sock, group }.encode();
    client.call(stack, 0, wire::OP_UDP_JOIN, &body).status
}

fn groups(stack: &Stack<FakeSys>) -> Vec<([u8; 4], u16)> {
    stack.engine().udp_groups().collect()
}

fn connect_to(subject: u64, ip: [u8; 4], port: u16) -> Asked {
    Asked { subject, class: ABI_CLASS_NET_CONNECT, addr_class: 0, port, addr: ip }
}

fn nic_member(stack: &Stack<FakeSys>, group: [u8; 4]) -> bool {
    let nic = stack.engine().interface(Which::Nic(CABLE)).expect("the NIC interface");
    nic.has_multicast_group(Ipv4Addr::from(group))
}

/// The mock driver's side of the device ring and the object's memory it writes frames into.
struct Dev {
    side: DriverSide<Rc<ObjectMem>>,
    mem: Rc<ObjectMem>,
}

impl Dev {
    /// One received frame, as the device would write it into a buffer the stack lent.
    fn receive(&mut self, frame: &[u8]) {
        let buffer = self.side.rx_take().expect("the ring").expect("a lent buffer");
        self.mem.write(self.side.buffer_at(buffer).expect("buffer") + 2, frame);
        let len = u16::try_from(frame.len()).expect("a frame");
        let _ = self.side.rx_complete(buffer, Some((2, len))).expect("complete");
    }
}

/// `ATTACH` (the three frames) of node A's device, keeping the driver's view of the object.
fn attach_node_a(stack: &mut Stack<FakeSys>) -> Dev {
    let geo = NetGeometry { buf_count: 64, head_room: 16, tail_room: 0, mtu: 1500, mac: NODE_A };
    let len = object_bytes(64).expect("layout");
    let object = SharedObject::new(len).expect("object");
    let mem = Rc::new(object.peer_view());
    let side = DriverSide::create(mem.clone(), geo).expect("create");
    side.set_link(LINK_UP);
    stack.sys_mut().objects.insert(500, object);
    stack.sys_mut().lens.insert(500, len);
    let driver = driver_id();
    assert!(device_frame(stack, driver, OP_ATTACH, Some(500)).cap_taken);
    assert!(device_frame(stack, driver, OP_NOTIFY, Some(501)).reply.is_some());
    assert!(device_frame(stack, driver, OP_RING, Some(502)).cap_taken);
    Dev { side, mem }
}

fn sum16(bytes: &[u8], mut acc: u32) -> u32 {
    for pair in bytes.chunks(2) {
        acc += u32::from(u16::from_be_bytes([pair[0], *pair.get(1).unwrap_or(&0)]));
    }
    acc
}

fn fold(mut acc: u32) -> u16 {
    while acc > 0xFFFF {
        acc = (acc & 0xFFFF) + (acc >> 16);
    }
    !(acc as u16)
}

/// An Ethernet/IPv4/UDP frame from `PEER:PORT` to `group:PORT`.
fn group_datagram(group: [u8; 4], payload: &[u8]) -> Vec<u8> {
    let udp_len = 8 + payload.len();
    let mut udp = Vec::with_capacity(udp_len);
    udp.extend_from_slice(&PORT.to_be_bytes());
    udp.extend_from_slice(&PORT.to_be_bytes());
    udp.extend_from_slice(&(udp_len as u16).to_be_bytes());
    udp.extend_from_slice(&[0, 0]);
    udp.extend_from_slice(payload);
    let mut pseudo = Vec::new();
    pseudo.extend_from_slice(&PEER);
    pseudo.extend_from_slice(&group);
    pseudo.extend_from_slice(&[0, 17]);
    pseudo.extend_from_slice(&(udp_len as u16).to_be_bytes());
    let check = fold(sum16(&udp, sum16(&pseudo, 0)));
    udp[6..8].copy_from_slice(&check.to_be_bytes());
    let mut ip = vec![0x45, 0, 0, 0, 0, 0, 0, 0, 1, 17, 0, 0];
    ip[2..4].copy_from_slice(&((20 + udp_len) as u16).to_be_bytes());
    ip.extend_from_slice(&PEER);
    ip.extend_from_slice(&group);
    let check = fold(sum16(&ip, 0));
    ip[10..12].copy_from_slice(&check.to_be_bytes());
    let mut frame = vec![0x01, 0x00, 0x5e, group[1] & 0x7F, group[2], group[3]];
    frame.extend_from_slice(&[0x52, 0x54, 0x00, 0x12, 0x34, 0x0b, 0x08, 0x00]);
    frame.extend_from_slice(&ip);
    frame.extend_from_slice(&udp);
    frame
}

#[test]
fn test_reject_join_without_profile_grant() {
    let mut stack = stack();
    let alice = open(&mut stack, A, 1, 100);
    let bob = open(&mut stack, B, 1, 200);
    let sock = alice.bind(&mut stack, any(PORT)).sock();
    let bobs = bob.bind(&mut stack, any(PORT + 1)).sock();
    // The profile does not admit (group, the socket's port): refused, and asked again next time.
    stack.sys_mut().deny.push(connect_to(A, GROUP, PORT));
    assert_eq!(join(&mut stack, &alice, sock, GROUP), status::DENY);
    assert_eq!(join(&mut stack, &alice, sock, GROUP), status::DENY);
    let asked = stack.sys().asked.iter().filter(|q| **q == connect_to(A, GROUP, PORT)).count();
    assert_eq!(asked, 2, "a refusal is never remembered");
    // An un-profiled subject is refused like a deny; so is everyone while policyd is down.
    stack.sys_mut().ungoverned.push(B);
    assert_eq!(join(&mut stack, &bob, bobs, GROUP), status::DENY);
    stack.sys_mut().ungoverned.clear();
    stack.sys_mut().policyd_down = true;
    assert_eq!(join(&mut stack, &bob, bobs, GROUP), status::DENY);
    assert_eq!(stack.counters().denied, 4);
    assert!(groups(&stack).is_empty(), "no membership without an admission");
    stack.sys_mut().policyd_down = false;
    assert_eq!(join(&mut stack, &bob, bobs, GROUP), status::OK);
    assert_eq!(stack.sys().asked.last(), Some(&connect_to(B, GROUP, PORT + 1)));
    assert_eq!(groups(&stack), vec![(GROUP, 1)]);
}

#[test]
fn test_reject_join_on_client_socket() {
    let mut stack = stack();
    let alice = open(&mut stack, A, 1, 100);
    let client = alice.bind(&mut stack, any(0));
    assert_eq!(client.status, status::OK);
    // A port-0 client socket never joins — whatever policy would say, it is not asked.
    assert_eq!(join(&mut stack, &alice, client.sock(), GROUP), status::DENY);
    assert!(stack.sys().asked.is_empty(), "no policy question for a client socket");
    assert_eq!(stack.counters().join_refused, 1);
    // Nor does a TCP listener (not a UDP socket at all).
    let body = ListenBody {
        addr: WireAddr { ip: [127, 0, 0, 1], port: 5000 },
        backlog: 1,
        rx_log2: 12,
        tx_log2: 12,
        flags: 0,
    };
    let listener = alice.call(&mut stack, 0, wire::OP_TCP_LISTEN, &body.encode()).sock();
    assert_eq!(join(&mut stack, &alice, listener, GROUP), status::UNSUPPORTED);
    assert!(groups(&stack).is_empty());
}

#[test]
fn test_reject_join_non_multicast_address() {
    let mut stack = stack();
    let alice = open(&mut stack, A, 1, 100);
    let sock = alice.bind(&mut stack, any(PORT)).sock();
    let asked = stack.sys().asked.len();
    for group in [PEER, [255; 4], [0; 4], [240, 0, 0, 1], [223, 255, 255, 255]] {
        assert_eq!(join(&mut stack, &alice, sock, group), status::MALFORMED);
    }
    let short = &JoinBody { sock, group: GROUP }.encode()[..7];
    assert_eq!(alice.call(&mut stack, 0, wire::OP_UDP_JOIN, short).status, status::MALFORMED);
    assert_eq!(stack.counters().malformed, 6);
    assert_eq!(stack.sys().asked.len(), asked, "a malformed join never reaches policy");
    assert!(groups(&stack).is_empty());
}

#[test]
fn test_reject_join_socket_of_another_session() {
    let mut stack = stack();
    let alice = open(&mut stack, A, 1, 100);
    let alice_two = open(&mut stack, A, 2, 101);
    let bob = open(&mut stack, B, 1, 200);
    let sock = alice.bind(&mut stack, any(PORT)).sock();
    let asked = stack.sys().asked.len();
    // Another identity, and the same identity's other session, name nothing with that handle.
    assert_eq!(join(&mut stack, &bob, sock, GROUP), status::NOT_FOUND);
    assert_eq!(join(&mut stack, &alice_two, sock, GROUP), status::NOT_FOUND);
    assert_eq!(stack.counters().foreign_socket, 2);
    assert_eq!(stack.sys().asked.len(), asked, "a foreign handle never reaches policy");
    assert!(groups(&stack).is_empty());
    assert_eq!(join(&mut stack, &alice, sock, GROUP), status::OK, "the owner's session joins");
    assert_eq!(groups(&stack), vec![(GROUP, 1)]);
}

#[test]
fn test_group_left_when_last_member_closes() {
    let mut stack = stack();
    let mut dev = attach_node_a(&mut stack);
    settle(&mut stack, 0);
    let alice = open(&mut stack, A, 1, 100);
    let bob = open(&mut stack, B, 1, 200);
    let made = alice.bind(&mut stack, any(PORT));
    let mut rx = UdpClient::of(&stack, made.moved);
    let bobs = bob.bind(&mut stack, any(PORT + 1)).sock();
    // Not a member: the library drops the group's datagram.
    dev.receive(&group_datagram(GROUP, b"before"));
    settle(&mut stack, 0);
    assert_eq!(rx.recv(), None);
    // A member: the datagram reaches the bound socket.
    assert_eq!(join(&mut stack, &alice, made.sock(), GROUP), status::OK);
    assert!(nic_member(&stack, GROUP));
    dev.receive(&group_datagram(GROUP, b"hello"));
    settle(&mut stack, 0);
    assert_eq!(rx.recv(), Some((WireAddr { ip: PEER, port: PORT }, b"hello".to_vec())));
    // A second join of the same socket counts once; another socket's join counts.
    assert_eq!(join(&mut stack, &alice, made.sock(), GROUP), status::OK);
    assert_eq!(groups(&stack), vec![(GROUP, 1)]);
    assert_eq!(join(&mut stack, &bob, bobs, GROUP), status::OK);
    assert_eq!(groups(&stack), vec![(GROUP, 2)]);
    // The first member's socket closes: the group stays for the other.
    let close = made.sock().to_le_bytes();
    assert_eq!(alice.call(&mut stack, 0, wire::OP_CLOSE, &close).status, status::OK);
    assert_eq!(groups(&stack), vec![(GROUP, 1)]);
    assert!(nic_member(&stack, GROUP));
    // The last member's session closes: the group is left on the interface.
    assert_eq!(bob.call(&mut stack, 0, wire::OP_CLOSE_SESSION, &[]).status, status::OK);
    assert!(groups(&stack).is_empty());
    assert!(!nic_member(&stack, GROUP));
    settle(&mut stack, 0);
    let again = alice.bind(&mut stack, any(PORT));
    let mut rx = UdpClient::of(&stack, again.moved);
    dev.receive(&group_datagram(GROUP, b"after"));
    settle(&mut stack, 0);
    assert_eq!(rx.recv(), None, "no membership outlives its last member");
}

#[test]
fn test_reject_join_above_the_group_table() {
    let mut stack = stack();
    let alice = open(&mut stack, A, 1, 100);
    let sock = alice.bind(&mut stack, any(PORT)).sock();
    for last in 1..=4 {
        assert_eq!(join(&mut stack, &alice, sock, [239, 42, 0, last]), status::OK);
    }
    // The table is configuration, not load: a fifth group is refused, counted.
    assert_eq!(join(&mut stack, &alice, sock, [239, 42, 0, 5]), status::NO_BUFS);
    assert_eq!(stack.counters().groups_full, 1);
    assert_eq!(groups(&stack).len(), 4);
    // A held group still joins (one member more), and closing frees every slot.
    let other = alice.bind(&mut stack, any(PORT + 1)).sock();
    assert_eq!(join(&mut stack, &alice, other, [239, 42, 0, 1]), status::OK);
    assert_eq!(alice.call(&mut stack, 0, wire::OP_CLOSE, &sock.to_le_bytes()).status, status::OK);
    assert_eq!(groups(&stack), vec![([239, 42, 0, 1], 1)]);
    assert_eq!(join(&mut stack, &alice, other, [239, 42, 0, 5]), status::OK);
}

#[test]
fn a_join_before_the_device_is_applied_at_attach() {
    let mut stack = stack();
    let alice = open(&mut stack, A, 1, 100);
    let made = alice.bind(&mut stack, any(PORT));
    assert_eq!(join(&mut stack, &alice, made.sock(), GROUP), status::OK);
    let mut dev = attach_node_a(&mut stack);
    assert!(nic_member(&stack, GROUP), "the first interface joins every held group");
    settle(&mut stack, 0);
    let mut rx = UdpClient::of(&stack, made.moved);
    dev.receive(&group_datagram(GROUP, b"early"));
    settle(&mut stack, 0);
    assert_eq!(rx.recv(), Some((WireAddr { ip: PEER, port: PORT }, b"early".to_vec())));
}
