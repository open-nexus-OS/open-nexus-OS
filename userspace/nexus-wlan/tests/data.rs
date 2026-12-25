// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: data frames to and from the stack: what goes out comes back whole, and what somebody
//! else could slip in does not reach the stack.

use nexus_wlan::addr::Addr;
use nexus_wlan::data::{Link, Reassembly, Refusal, HEAD_ROOM, KEY_FRAME};
use nexus_wlan::frame::Header;
use proptest::prelude::*;

const STATION: Addr = Addr([2, 0, 0, 0, 0, 0x51]);
const NETWORK: Addr = Addr([2, 0, 0, 0, 0, 0xa1]);
const FAR: Addr = Addr([2, 0, 0, 0, 0, 0x77]);
const SNAP: [u8; 6] = [0xaa, 0xaa, 3, 0, 0, 0];
const LINK: Link = Link { station: STATION, access_point: NETWORK, protected: true };

/// A frame from the access point; `control` is the second byte's bits beside "from the network".
fn from_network(to: Addr, control: u8, quality: Option<[u8; 2]>, body: &[u8]) -> Vec<u8> {
    let mut frame = vec![if quality.is_some() { 0x88 } else { 0x08 }, 0x02 | control, 0, 0];
    frame.extend_from_slice(&to.0);
    frame.extend_from_slice(&NETWORK.0);
    frame.extend_from_slice(&FAR.0);
    frame.extend_from_slice(&[0, 0]);
    frame.extend_from_slice(quality.as_ref().map_or(&[][..], |two| two));
    if control & 0x40 != 0 {
        frame.extend_from_slice(&[1, 0, 0, 0x20, 0, 0, 0, 0]);
    }
    frame.extend_from_slice(body);
    frame
}

fn packet(kind: u16, payload: &[u8]) -> Vec<u8> {
    [&SNAP[..], &kind.to_be_bytes(), payload].concat()
}

fn part(to: Addr, from: Addr, kind: u16, payload: &[u8]) -> Vec<u8> {
    let body = packet(kind, payload);
    let mut part = [&to.0[..], &from.0, &(body.len() as u16).to_be_bytes(), &body].concat();
    part.resize(part.len().next_multiple_of(4), 0);
    part
}

fn unwrap(link: &Link, mut frame: Vec<u8>) -> Result<Vec<(u16, Vec<u8>)>, Refusal> {
    let header = Header::parse(&frame).unwrap();
    let end = frame.len();
    let mut got = Vec::new();
    link.unwrap(&mut frame, &header, end, |frame, packet| {
        got.push((packet.kind, frame[packet.range].to_vec()));
    })?;
    Ok(got)
}

fn ethernet(to: Addr, from: Addr, kind: u16, payload: &[u8]) -> Vec<u8> {
    [&to.0[..], &from.0, &kind.to_be_bytes(), payload].concat()
}

#[test]
fn a_frame_becomes_an_ethernet_frame_in_place() {
    for quality in [None, Some([0, 0])] {
        let frame = from_network(STATION, 0x40, quality, &packet(0x0800, b"hello"));
        let want = (0x0800, ethernet(STATION, FAR, 0x0800, b"hello"));
        assert_eq!(unwrap(&LINK, frame), Ok(vec![want]));
    }
    let frame = from_network(Addr::BROADCAST, 0x40, None, &packet(0x0806, b"who"));
    assert_eq!(unwrap(&LINK, frame).unwrap()[0].1[..6], Addr::BROADCAST.0);
}

#[test]
fn an_aggregate_becomes_its_packets() {
    let body = [
        part(STATION, FAR, 0x0800, b"one"),
        part(STATION, FAR, 0x86dd, b"twotwo"),
        part(FAR, NETWORK, 0x0800, b"not ours"),
        part(Addr::BROADCAST, FAR, 0x0806, b"three"),
    ]
    .concat();
    let got = unwrap(&LINK, from_network(STATION, 0x40, Some([0x80, 0]), &body)).unwrap();
    let want = [
        (0x0800, ethernet(STATION, FAR, 0x0800, b"one")),
        (0x86dd, ethernet(STATION, FAR, 0x86dd, b"twotwo")),
        (0x0806, ethernet(Addr::BROADCAST, FAR, 0x0806, b"three")),
    ];
    assert_eq!(got, want);
}

#[test]
fn test_reject_aggregate_that_begins_with_a_frame_header() {
    // A plain packet whose "several packets" bit somebody set on the air: its first bytes are the
    // packet's own header, and an address in it would be read as the next part's.
    let mut body = packet(0x0800, &[0; 40]);
    body[12..14].copy_from_slice(&[0, 20]);
    let frame = from_network(STATION, 0x40, Some([0x80, 0]), &body);
    assert_eq!(unwrap(&LINK, frame), Err(Refusal::Smuggled));
    // The same of a part that carries a key frame.
    let body = [part(STATION, FAR, 0x0800, b"x"), part(STATION, FAR, KEY_FRAME, b"key")].concat();
    let frame = from_network(STATION, 0x40, Some([0x80, 0]), &body);
    assert_eq!(unwrap(&LINK, frame), Err(Refusal::Smuggled));
}

#[test]
fn test_reject_aggregate_part_beyond_its_frame() {
    let mut body =
        [part(STATION, FAR, 0x0800, b"one"), part(STATION, FAR, 0x0800, b"two")].concat();
    let second = body.len() / 2;
    body[second + 13] += 9;
    let frame = from_network(STATION, 0x40, Some([0x80, 0]), &body);
    assert_eq!(unwrap(&LINK, frame), Err(Refusal::Malformed));
}

#[test]
fn test_reject_frame_in_the_clear_on_an_encrypted_network() {
    let clear = |kind| from_network(STATION, 0, None, &packet(kind, b"x"));
    assert_eq!(unwrap(&LINK, clear(0x0800)), Err(Refusal::Unprotected));
    assert_eq!(unwrap(&LINK, clear(KEY_FRAME)).unwrap()[0].0, KEY_FRAME);
    let body = part(STATION, FAR, 0x0800, b"x");
    let aggregate = from_network(STATION, 0, Some([0x80, 0]), &body);
    assert_eq!(unwrap(&LINK, aggregate), Err(Refusal::Unprotected));
    let open = Link { protected: false, ..LINK };
    assert_eq!(unwrap(&open, clear(0x0800)).unwrap().len(), 1);
}

#[test]
fn test_reject_frame_of_another_or_our_own_echo() {
    let good = from_network(STATION, 0x40, None, &packet(0x0800, b"x"));
    let mut other = good.clone();
    other[4..10].copy_from_slice(&FAR.0);
    assert_eq!(unwrap(&LINK, other), Err(Refusal::NotOurs));
    let mut other = good.clone();
    other[10..16].copy_from_slice(&FAR.0);
    assert_eq!(unwrap(&LINK, other), Err(Refusal::NotOurs));
    let mut echo = from_network(Addr::BROADCAST, 0x40, None, &packet(0x0800, b"x"));
    echo[16..22].copy_from_slice(&STATION.0);
    assert_eq!(unwrap(&LINK, echo), Err(Refusal::NotOurs));
    let mut to_network = good.clone();
    to_network[1] = 0x41;
    assert_eq!(unwrap(&LINK, to_network), Err(Refusal::NotOurs));
    let mut empty = good;
    empty[0] = 0x48;
    assert_eq!(unwrap(&LINK, empty), Err(Refusal::Empty));
}

#[test]
fn a_packet_gets_its_head() {
    let mut voice = vec![0x45, 46 << 2];
    voice.resize(20, 0);
    let packet = ethernet(FAR, STATION, 0x0800, &voice);
    let head = LINK.wrap(&packet, true).unwrap();
    assert!(head.as_bytes().len() <= HEAD_ROOM + 12);
    let frame = [head.as_bytes(), &packet[12..]].concat();
    let header = Header::parse(&frame).unwrap();
    assert_eq!((header.receiver, header.transmitter, header.third), (NETWORK, STATION, FAR));
    assert_eq!((header.tid, head.tid, header.protected), (Some(6), 6, true));
    assert!(header.to_ds && !header.from_ds);
    assert_eq!(frame[header.len..header.len + 8], [0; 8]);
    assert_eq!(frame[header.len + 8..header.len + 16], [0xaa, 0xaa, 3, 0, 0, 0, 8, 0]);
    // Without room, on an open network, and a key frame before there is a key.
    assert_eq!(LINK.wrap(&packet, false).unwrap().as_bytes().len(), 26 + 6);
    let open = Link { protected: false, ..LINK };
    let head = open.wrap(&ethernet(NETWORK, STATION, KEY_FRAME, b"key"), true).unwrap();
    assert_eq!((head.as_bytes().len(), head.as_bytes()[1], head.tid), (26 + 6, 0x01, 7));
    // An old length field instead of a type is no packet of ours.
    assert!(LINK.wrap(&ethernet(FAR, STATION, 100, b"x"), true).is_none());
    assert!(LINK.wrap(&packet[..13], true).is_none());
}

/// Parts of `body`, each with its packet number.
fn parts(body: &[u8], cut: usize, first: u64) -> Vec<(Vec<u8>, u64)> {
    let pieces: Vec<&[u8]> = body.chunks(cut).collect();
    let mut parts = Vec::new();
    for (number, piece) in pieces.iter().enumerate() {
        let more = if number + 1 < pieces.len() { 0x04 } else { 0 };
        let mut frame = from_network(STATION, 0x40 | more, None, piece);
        frame[22] = 0x50 | number as u8;
        parts.push((frame, first + number as u64));
    }
    parts
}

fn assemble(parts: &[(Vec<u8>, u64)]) -> Option<Vec<u8>> {
    let mut reassembly = Reassembly::default();
    let mut whole = None;
    for (frame, packet) in parts {
        let header = Header::parse(frame).unwrap();
        whole = reassembly.add(frame, &header, frame.len(), Some((*packet, 0)));
    }
    whole
}

#[test]
fn parts_become_the_packet_again() {
    let body = packet(0x0800, &[7; 100]);
    let whole = assemble(&parts(&body, 40, 9)).unwrap();
    assert_eq!(unwrap(&LINK, whole).unwrap()[0].1, ethernet(STATION, FAR, 0x0800, &[7; 100]));
}

#[test]
fn test_reject_fragment_of_another_packet() {
    let body = packet(0x0800, &[7; 100]);
    let good = parts(&body, 40, 9);
    // A gap in the packet numbers, a part missing, a part twice, and one from before a new key.
    let mut gap = good.clone();
    gap[2].1 += 1;
    assert_eq!(assemble(&gap), None);
    assert_eq!(assemble(&[good[0].clone(), good[2].clone()]), None);
    assert_eq!(
        assemble(&[good[0].clone(), good[1].clone(), good[1].clone(), good[2].clone()]),
        None
    );
    let mut reassembly = Reassembly::default();
    let mut add = |at: usize, reset: bool| {
        if reset {
            reassembly.reset();
        }
        let (frame, packet) = &good[at];
        let header = Header::parse(frame).unwrap();
        reassembly.add(frame, &header, frame.len(), Some((*packet, 0)))
    };
    assert_eq!((add(0, false), add(1, true), add(2, false)), (None, None, None));
    // Longer than a frame may be.
    let long = packet(0x0800, &[7; 2400]);
    assert_eq!(assemble(&parts(&long, 800, 1)), None);
}

proptest! {
    #[test]
    fn what_goes_out_reads_back(payload in prop::collection::vec(any::<u8>(), 0..200), kind in 0x600u16.., room: bool) {
        let packet = ethernet(FAR, STATION, kind, &payload);
        let head = LINK.wrap(&packet, room).unwrap();
        let frame = [head.as_bytes(), &packet[12..]].concat();
        let header = Header::parse(&frame).unwrap();
        let start = header.len + if room && header.protected { 8 } else { 0 };
        prop_assert_eq!(&frame[start + 6..], &packet[12..]);
    }

    #[test]
    fn any_bytes_are_survived(bytes in prop::collection::vec(any::<u8>(), 24..300), cut in 0usize..320, sealed: bool) {
        let mut frame = bytes;
        frame[0] = 0x08 | frame[0] & 0x80;
        frame[1] = 0x02 | frame[1] & 0x7c;
        frame[4..10].copy_from_slice(&STATION.0);
        frame[10..16].copy_from_slice(&NETWORK.0);
        let Some(header) = Header::parse(&frame) else { return Ok(()) };
        let link = Link { protected: sealed, ..LINK };
        let len = frame.len();
        let _ = link.unwrap(&mut frame, &header, cut, |_, packet| {
            assert!(packet.range.start <= packet.range.end && packet.range.end <= len);
        });
        let _ = Reassembly::default().add(&frame, &header, cut, None);
    }
}
