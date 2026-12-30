// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the network behind the model access point, as a guest behind the air and the ciphers
//! meets it: an address, the router's own, an echo.

mod common;

use common::{config, joined, protected, STATION};
use nexus_wlan_model::air::World;
use nexus_wlan_model::net::{Net, ARP, GUEST, IPV4, LOOK, LOOK_NUMBER, ROUTER, ROUTER_MAC};

/// What the network answers to `payload` of `kind`.
fn ask(world: &mut World, kind: u16, payload: &[u8]) -> Vec<(u16, Vec<u8>)> {
    world.radio.delivered.clear();
    world.radio.send(kind, payload);
    world.run(20);
    core::mem::take(&mut world.radio.delivered)
}

fn with_net(point: nexus_wlan_model::access_point::Config) -> World {
    let mut world = joined(point);
    world.points[0].behind = Some(Net::default());
    world
}

/// An IPv4 packet of the guest, its checksums left out: the network does not read them.
fn packet(protocol: u8, from: [u8; 4], to: [u8; 4], body: &[u8]) -> Vec<u8> {
    let len = (20 + body.len()) as u8;
    let head = [0x45, 0, 0, len, 0, 0, 0, 0, 64, protocol, 0, 0];
    [&head[..], &from, &to, body].concat()
}

/// A question to the server that gives addresses: its kind, and the options behind it.
fn question(kind: u8, options: &[u8]) -> Vec<u8> {
    let mut asked = vec![0u8; 236];
    asked[..3].copy_from_slice(&[1, 1, 6]);
    asked[4..8].copy_from_slice(&[9, 8, 7, 6]);
    asked[28..34].copy_from_slice(&STATION.0);
    asked.extend_from_slice(&[0x63, 0x82, 0x53, 0x63, 53, 1, kind]);
    asked.extend_from_slice(options);
    asked.push(255);
    let len = (8 + asked.len()) as u16;
    let head = [0, 68, 0, 67, (len >> 8) as u8, len as u8, 0, 0];
    let mut whole = packet(17, [0; 4], [255; 4], &[&head[..], &asked].concat());
    let total = (whole.len() as u16).to_be_bytes();
    whole[2..4].copy_from_slice(&total);
    whole
}

/// One's complement over the whole: 0xffff when the checksum in it holds.
fn sum(bytes: &[u8]) -> u16 {
    let word = |pair: &[u8]| u32::from(pair[0]) << 8 | u32::from(*pair.get(1).unwrap_or(&0));
    let sum: u32 = bytes.chunks(2).map(word).sum();
    ((sum & 0xffff) + (sum >> 16)) as u16
}

fn kind_of(answer: &[u8]) -> u8 {
    answer[28 + 240 + 2]
}

#[test]
fn a_guest_gets_an_address_and_reaches_the_router() {
    for point in [config(1, 6), protected(1, 36)] {
        let mut world = with_net(point);

        let offer = ask(&mut world, IPV4, &question(1, &[]));
        let [(IPV4, offer)] = &offer[..] else { panic!("one offer: {offer:?}") };
        assert_eq!((kind_of(offer), &offer[28 + 16..28 + 20]), (2, &GUEST[..]));
        assert_eq!(offer[28 + 4..28 + 8], [9, 8, 7, 6], "the asker's number");
        assert_eq!(sum(&offer[..20]), 0xffff, "the packet's checksum");
        let udp = &offer[20..];
        let whole = [&ROUTER[..], &[255; 4], &[0, 17], &udp[4..6], udp].concat();
        assert_eq!(sum(&whole), 0xffff, "the datagram's checksum");
        assert_eq!(world.points[0].behind.as_ref().unwrap().leases, 0, "offered, not taken");

        let wanted = [&[50, 4][..], &GUEST, &[54, 4], &ROUTER].concat();
        let taken = ask(&mut world, IPV4, &question(3, &wanted));
        assert_eq!(kind_of(&taken[0].1), 5);
        assert_eq!(world.points[0].behind.as_ref().unwrap().leases, 1);

        let mut who = vec![0, 1, 8, 0, 6, 4, 0, 1];
        who.extend_from_slice(&[&STATION.0[..], &GUEST, &[0; 6], &ROUTER].concat());
        let here = ask(&mut world, ARP, &who);
        assert_eq!(here[0].1[8..18], [&ROUTER_MAC[..], &ROUTER].concat());

        let echo = [8, 0, 0, 0, 1, 2, 0, 1, b'a', b'b', b'c'];
        let back = ask(&mut world, IPV4, &packet(1, GUEST, ROUTER, &echo));
        let (kind, back) = &back[0];
        assert_eq!((*kind, back[20], &back[24..]), (IPV4, 0, &echo[4..]));
        assert_eq!(sum(&back[20..]), 0xffff);
        assert_eq!(world.points[0].behind.as_ref().unwrap().echoes, 1);
    }
}

/// The word for a look around has its answer when whoever plays the air says that it was done.
#[test]
fn a_look_around_is_answered_when_it_is_over() {
    let mut world = with_net(config(1, 6));
    let echo = |number: u16| {
        let [high, low] = number.to_be_bytes();
        packet(1, GUEST, LOOK, &[8, 0, 0, 0, 1, 2, high, low])
    };
    assert_eq!(ask(&mut world, IPV4, &echo(LOOK_NUMBER - 1)).len(), 1, "a host as any other");
    assert!(!world.points[0].behind.as_ref().unwrap().looks());
    assert_eq!(ask(&mut world, IPV4, &echo(LOOK_NUMBER)), []);
    let net = world.points[0].behind.as_mut().unwrap();
    assert!(net.looks());
    let answer = net.looked().unwrap();
    assert_eq!((&answer.payload[12..16], answer.payload[20]), (&LOOK[..], 0));
    assert!(!net.looks() && net.looked().is_none(), "answered once");
}

#[test]
fn test_reject_an_address_of_another_network() {
    let mut world = with_net(config(1, 6));
    let refused = ask(&mut world, IPV4, &question(3, &[50, 4, 192, 0, 2, 7]));
    assert_eq!(kind_of(&refused[0].1), 6);
    assert_eq!(world.points[0].behind.as_ref().unwrap().leases, 0);
}

/// What the network does not answer is what the tests of the link count.
#[test]
fn a_payload_that_is_nobodys_stays_with_the_access_point() {
    let mut world = with_net(config(1, 6));
    for (kind, payload) in [(0x86dd, &b"six"[..]), (IPV4, b"short"), (ARP, b"who")] {
        assert_eq!(ask(&mut world, kind, payload), []);
        assert_eq!(world.points[0].delivered.pop().unwrap(), payload);
    }
}
