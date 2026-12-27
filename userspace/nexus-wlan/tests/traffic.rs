// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the data path of one association: the head of what goes out with the numbers counted
//! for it, and what of the frames that come in reaches the stack and the station.

use nexus_wlan::addr::Addr;
use nexus_wlan::cipher::{ccmp_header, read_ccmp_header};
use nexus_wlan::data::{Refusal, KEY_FRAME};
use nexus_wlan::frame::Header;
use nexus_wlan::receive::Drop;
use nexus_wlan::station::Slot;
use nexus_wlan::traffic::{Got, Out, Traffic, HEADER, HEAD_ROOM};
use proptest::prelude::*;

const STATION: Addr = Addr([2, 0, 0, 0, 0, 0x51]);
const NETWORK: Addr = Addr([2, 0, 0, 0, 0, 0xa1]);
const FAR: Addr = Addr([2, 0, 0, 0, 0, 0x77]);
const SNAP: [u8; 6] = [0xaa, 0xaa, 3, 0, 0, 0];

#[derive(Debug, PartialEq, Eq)]
enum Came {
    Packet(Vec<u8>),
    Key(Vec<u8>, bool),
    Dropped(Drop),
    Refused(Refusal),
}

struct Path {
    traffic: Traffic,
    came: Vec<Came>,
}

impl Path {
    /// Joined, with a pair key or on an open network.
    fn joined(protected: bool) -> Path {
        let mut path = Path { traffic: Traffic::default(), came: Vec::new() };
        path.run(|traffic, out| traffic.partner(STATION, Some(NETWORK), out));
        if protected {
            path.run(|traffic, out| traffic.installed(Slot::Pair, 0, out));
        }
        path
    }

    fn run(&mut self, work: impl FnOnce(&mut Traffic, Out<'_>)) {
        let came = &mut self.came;
        work(&mut self.traffic, &mut |got| {
            came.push(match got {
                Got::Packet(ethernet) => Came::Packet(ethernet.to_vec()),
                Got::Key { frame, protected } => Came::Key(frame.to_vec(), protected),
                Got::Dropped(why) => Came::Dropped(why),
                Got::Refused(why) => Came::Refused(why),
            });
        });
    }

    fn hears(&mut self, frame: Vec<u8>) -> Vec<Came> {
        let header = Header::parse(&frame).unwrap();
        self.run(|traffic, out| traffic.accept(frame, header, 0, out));
        std::mem::take(&mut self.came)
    }
}

/// A frame from `from`, deciphered: `packet` = its number under the pair key.
fn from(from: Addr, sequence: u16, packet: Option<u64>, kind: u16, payload: &[u8]) -> Vec<u8> {
    let mut frame = vec![0x88, if packet.is_some() { 0x42 } else { 0x02 }, 0, 0];
    for addr in [STATION, from, FAR] {
        frame.extend_from_slice(&addr.0);
    }
    frame.extend_from_slice(&(sequence << 4).to_le_bytes());
    frame.extend_from_slice(&[0, 0]);
    if let Some(packet) = packet {
        frame.extend_from_slice(&ccmp_header(packet, 0));
    }
    frame.extend_from_slice(&SNAP);
    frame.extend_from_slice(&kind.to_be_bytes());
    frame.extend_from_slice(payload);
    frame
}

fn ethernet(to: Addr, from: Addr, kind: u16, payload: &[u8]) -> Vec<u8> {
    [&to.0[..], &from.0, &kind.to_be_bytes(), payload].concat()
}

#[test]
fn a_packet_gets_its_head() {
    let mut voice = vec![0x45, 46 << 2];
    voice.resize(20, 0);
    let packet = ethernet(FAR, STATION, 0x0800, &voice);
    let mut path = Path::joined(true);
    let head = path.traffic.send(&packet).unwrap();
    assert!(head.as_bytes().len() <= HEAD_ROOM + 12);
    let frame = [head.as_bytes(), &packet[12..]].concat();
    let header = Header::parse(&frame).unwrap();
    assert_eq!((header.receiver, header.transmitter, header.third), (NETWORK, STATION, FAR));
    assert_eq!((header.tid, head.tid, header.protected), (Some(6), 6, true));
    assert!(header.to_ds && !header.from_ds);
    assert_eq!(header.len, HEADER);
    assert_eq!((head.packet, read_ccmp_header(&frame[HEADER..])), (Some(1), Some((1, 0))));
    assert_eq!(frame[HEADER + 8..HEADER + 16], [0xaa, 0xaa, 3, 0, 0, 0, 8, 0]);
    // On an open network nothing stands between the header and the packet's kind.
    let open = Path::joined(false).traffic.send(&packet).unwrap();
    assert_eq!((open.as_bytes().len(), open.packet), (HEADER + 6, None));
    // An old length field instead of a type is no packet of ours.
    assert!(path.traffic.send(&ethernet(FAR, STATION, 100, b"x")).is_none());
    assert!(path.traffic.send(&packet[..13]).is_none());
}

#[test]
fn a_key_frame_goes_before_there_is_a_key() {
    let mut path = Path::joined(false);
    let head = path.traffic.send_key(false).unwrap();
    assert_eq!((head.as_bytes().len(), head.as_bytes()[1], head.tid), (HEADER + 6, 0x01, 7));
    assert_eq!(head.as_bytes()[16..22], NETWORK.0);
    // The answer to a new group key, under the pair key.
    path.run(|traffic, out| traffic.installed(Slot::Pair, 0, out));
    assert_eq!(path.traffic.send_key(true).unwrap().packet, Some(1));
}

#[test]
fn every_priority_counts_its_frames_and_the_key_counts_all() {
    let mut path = Path::joined(true);
    let ordinary = ethernet(FAR, STATION, 0x0806, b"who");
    let voice = ethernet(FAR, STATION, 0x0800, &[0x45, 46 << 2]);
    let mut numbers = Vec::new();
    for packet in [&ordinary, &voice, &ordinary] {
        let head = path.traffic.send(packet).unwrap();
        numbers.push((head.tid, head.sequence, head.packet));
    }
    assert_eq!(numbers, [(0, 0, Some(1)), (6, 0, Some(2)), (0, 1, Some(3))]);
    let mut goodbye = [&[0xc0, 0][..], &[0; 22], &[3, 0]].concat();
    let sent = path.traffic.send_management(&mut goodbye, true).unwrap();
    assert_eq!((sent.sequence, sent.packet), (0, Some(4)));
    assert_eq!((goodbye[1], goodbye.len()), (0x40, 24 + 8 + 2));
    assert_eq!(read_ccmp_header(&goodbye[24..]), Some((4, 0)));
    // A new pair key: its numbers begin at 1. A new group key changes nothing.
    path.run(|traffic, out| traffic.installed(Slot::Group(1), 9, out));
    assert_eq!(path.traffic.send(&ordinary).unwrap().packet, Some(5));
    path.run(|traffic, out| traffic.installed(Slot::Pair, 0, out));
    assert_eq!(path.traffic.send(&ordinary).unwrap().packet, Some(1));
}

#[test]
fn test_reject_management_frame_without_a_header() {
    let mut path = Path::joined(true);
    assert_eq!(path.traffic.send_management(&mut vec![0xc0; 23], true), None);
}

#[test]
fn the_partner_said_twice_keeps_what_was_counted() {
    // Once to authenticate, once with the number the access point gave.
    let mut path = Path::joined(true);
    let packet = ethernet(FAR, STATION, 0x0806, b"who");
    path.traffic.send(&packet).unwrap();
    path.run(|traffic, out| traffic.partner(STATION, Some(NETWORK), out));
    assert_eq!(path.traffic.send(&packet).unwrap().packet, Some(2));
}

#[test]
fn without_a_network_nothing_goes_either_way() {
    let mut path = Path::joined(true);
    path.run(|traffic, out| {
        traffic.removed();
        traffic.partner(STATION, None, out);
    });
    assert!(path.traffic.send(&ethernet(FAR, STATION, 0x0806, b"who")).is_none());
    assert!(path.traffic.send_key(false).is_none());
    let got = path.hears(from(NETWORK, 1, None, 0x0800, b"x"));
    assert_eq!(got, [Came::Refused(Refusal::NotOurs)]);
}

#[test]
fn packets_go_to_the_stack_and_key_frames_to_the_station() {
    let mut path = Path::joined(true);
    let got = path.hears(from(NETWORK, 1, Some(1), 0x0800, b"hello"));
    assert_eq!(got, [Came::Packet(ethernet(STATION, FAR, 0x0800, b"hello"))]);
    let got = path.hears(from(NETWORK, 2, Some(2), KEY_FRAME, b"key"));
    assert_eq!(got, [Came::Key(b"key".to_vec(), true)]);
}

#[test]
fn test_reject_packet_of_another_or_seen_before() {
    let mut path = Path::joined(true);
    let got = path.hears(from(FAR, 1, Some(1), 0x0800, b"x"));
    assert_eq!(got, [Came::Refused(Refusal::NotOurs)]);
    path.hears(from(NETWORK, 1, Some(5), 0x0800, b"x"));
    let got = path.hears(from(NETWORK, 2, Some(5), 0x0800, b"x"));
    assert_eq!(got, [Came::Dropped(Drop::Replayed)]);
    let got = path.hears(from(NETWORK, 3, None, 0x0800, b"x"));
    assert_eq!(got, [Came::Refused(Refusal::Unprotected)]);
}

proptest! {
    #[test]
    fn what_goes_out_reads_back(payload in prop::collection::vec(any::<u8>(), 0..200), kind in 0x600u16.., protected: bool) {
        let packet = ethernet(FAR, STATION, kind, &payload);
        let head = Path::joined(protected).traffic.send(&packet).unwrap();
        let frame = [head.as_bytes(), &packet[12..]].concat();
        let header = Header::parse(&frame).unwrap();
        prop_assert_eq!(header.protected, protected);
        let start = header.len + if protected { 8 } else { 0 };
        prop_assert_eq!(&frame[start + 6..], &packet[12..]);
    }
}
