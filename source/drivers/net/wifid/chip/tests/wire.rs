// SPDX-License-Identifier: BSD-3-Clause
// Copyright 2026 Open Nexus OS Contributors

//! The codec against the recorded channel, and what a lying chip gets for its trouble.

use wlan_chip::wire::*;

const CHANNEL: &str =
    include_str!("../../../../../../docs/board/measurements/2026-12-22-wifi-sdio/channel.txt");

/// Direction, the three numbers, the bytes with the head.
fn recorded() -> Vec<(&'static str, [u8; 3], usize)> {
    let number = |word: &str| word.split('=').nth(1).unwrap().parse().unwrap();
    let lines = CHANNEL.lines().filter(|line| line.contains("cat="));
    lines
        .map(|line| {
            let words: Vec<_> = line.split(' ').collect();
            let id = [number(words[2]), number(words[3]), number(words[4])];
            (words[1], id, words[5].parse().unwrap())
        })
        .collect()
}

fn event(id: [u8; 3], len: usize) -> Vec<u8> {
    let [category, class, function] = id;
    let mut bytes =
        Command { category, class, function }.head(0, len - CHANNEL_HEAD, Acks::NONE).to_vec();
    bytes.resize(len, 0xA5);
    bytes
}

/// A packet as the chip puts it into a read.
fn packet(kind: u32, long: bool, info: usize, bytes: &[u8]) -> Vec<u8> {
    let first = bytes.len() as u32 | (info as u32 / 8) << 28 | kind << 24 | u32::from(long) << 31;
    let mut out = first.to_le_bytes().to_vec();
    out.resize(if long { 32 } else { 16 } + info, 0);
    out.extend_from_slice(bytes);
    out
}

#[test]
fn every_recorded_command_has_its_head() {
    let mut commands = 0;
    for (_, id, len) in recorded().into_iter().filter(|(way, ..)| *way == "H2C") {
        let [category, class, function] = id;
        let head = Command { category, class, function }.head(7, len - CHANNEL_HEAD, Acks::NONE);
        assert_eq!((head[0] & 3, head[0] >> 2, head[1], head[3]), (category, class, function, 7));
        assert_eq!(usize::from(u16::from_le_bytes([head[4], head[5]]) & 0x3FFF), len);
        commands += 1;
    }
    assert!(commands > 100, "{commands} commands");
}

/// One line of the recording has no numbers of its own (4,408 bytes, all zero): not an event.
#[test]
fn every_recorded_event_is_known() {
    let mut unknown = Vec::new();
    for (_, id, len) in recorded().into_iter().filter(|(way, ..)| *way == "C2H") {
        let bytes = event(id, len);
        match Event::parse(&bytes) {
            Ok(event) => assert_eq!(event.body.len(), len - CHANNEL_HEAD),
            Err(why) => unknown.push((why, len)),
        }
    }
    assert_eq!(unknown, [(Bad::Unknown { category: 0, class: 0, function: 0 }, 4408)]);
}

/// The descriptors the bus carried on the board.
#[test]
fn lengths_and_addresses_as_recorded() {
    let sent = |len| (tx_addr(CHANNEL_COMMAND, TX_HEAD + len), bus_len(TX_HEAD + len));
    assert_eq!(sent(88), (0x1C00E, 112));
    assert_eq!(sent(2020), (0x1C100, 2048));
    assert_eq!(sent(1184), (0x1C097, 1536));
    assert_eq!(sent(0x23), (0x1C008, 64));
    assert_eq!(sent(0x0F), (0x1C005, 40));
}

/// A read of the recording's shape: a frame, its report, two events, zeros up to the block.
#[test]
fn a_read_comes_apart_into_its_packets() {
    let mut read = packet(0, true, 0, &[1; 462]);
    read.resize(496, 0);
    read.extend(packet(1, false, 0, &[2; 96]));
    read.extend(packet(10, false, 0, &event([1, 0, 1], 12)));
    read.resize(read.len().next_multiple_of(8), 0);
    read.extend(packet(9, false, 24, &[3; 5]));
    read.resize(1024, 0);
    let packets: Vec<_> = received(&read).map(Result::unwrap).collect();
    let shape: Vec<_> =
        packets.iter().map(|p| (p.kind, p.head.len(), p.info.len(), p.packet.len())).collect();
    assert_eq!(
        shape,
        [
            (RxKind::Frame, 32, 0, 462),
            (RxKind::Reception, 16, 0, 96),
            (RxKind::Event, 16, 0, 12),
            (RxKind::Other(9), 16, 24, 5),
        ]
    );
    let done = Event::parse(packets[2].packet).unwrap();
    assert_eq!((done.kind, done.body.len()), (EventKind::Done, 4));
}

/// Two of the recording's answers and the head of the command the first one names.
#[test]
fn an_answer_names_its_command() {
    let head = Command::ROLE.head(0x16, 4, Acks::DONE);
    assert_eq!(head, [0x21, 0x04, 0x00, 0x16, 0x0C, 0x80, 0x00, 0x00]);
    let answer = |kind, body: &[u8]| Answer::of(&Event { kind, body });
    let done = Answer { command: Command::ROLE, sequence: 0x16, result: Some(0) };
    assert_eq!(answer(EventKind::Done, &[0x21, 0x04, 0x00, 0x16]), Some(done));
    let arrived = Answer { result: None, ..done };
    assert_eq!(answer(EventKind::Received, &[0x21, 0x04, 0x16, 0x00]), Some(arrived));
    assert_eq!(answer(EventKind::Log, &[0x21, 0x04, 0x16, 0x00]), None);
}

#[test]
fn test_reject_truncated_answer() {
    for len in 0..4 {
        let event = Event { kind: EventKind::Done, body: &[0x21, 0x04, 0x00][..len.min(3)] };
        assert_eq!(Answer::of(&event), None);
    }
}

/// The recording's reads: as long as what waits up to a block, whole blocks above it.
#[test]
fn a_read_is_as_long_as_recorded() {
    assert_eq!([28, 60, 88, 336, 512].map(read_len), [28, 60, 88, 336, 512]);
    assert_eq!([513, 640, 1024].map(read_len), [1024, 1024, 1024]);
}

#[test]
fn test_reject_truncated_or_oversized_event() {
    let whole = event([1, 0, 1], 12);
    for len in 0..12 {
        assert!(Event::parse(&whole[..len]).is_err(), "{len} bytes");
    }
    for says in [0u16, 7, 13, 0x3FFF] {
        let mut bytes = whole.clone();
        bytes[4..6].copy_from_slice(&says.to_le_bytes());
        assert_eq!(Event::parse(&bytes), Err(Bad::Length), "says {says}");
    }
}

#[test]
fn test_reject_unknown_event_id() {
    for id in [[3, 0, 0], [1, 0x3F, 1], [1, 0, 0xFF], [0, 0, 1]] {
        let [category, class, function] = id;
        let refused = Err(Bad::Unknown { category, class, function });
        assert_eq!(Event::parse(&event(id, 12)), refused);
    }
}

/// A packet that says more than the read holds ends the read: nothing behind it is believed.
#[test]
fn test_reject_a_packet_beyond_its_read() {
    let good = packet(10, false, 0, &event([1, 0, 1], 16));
    let mut read = good.clone();
    read.extend(packet(0, true, 56, &[0; 100]));
    for cut in good.len() + 1..read.len() {
        let packets: Vec<_> = received(&read[..cut]).collect();
        assert_eq!(packets.len(), 2, "{cut} bytes");
        assert!(packets[0].is_ok() && packets[1].is_err(), "{cut} bytes");
    }
    assert_eq!(received(&read).filter(Result::is_ok).count(), 2);
}

/// Any bytes at all: every slice handed out lies inside the read, and it ends.
#[test]
fn no_read_makes_it_fall() {
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    for round in 0..20_000usize {
        let read: Vec<u8> = (0..round % 97)
            .map(|_| {
                state = state.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(1);
                (state >> 56) as u8
            })
            .collect();
        for packet in received(&read).flatten() {
            assert!(packet.head.len() + packet.info.len() + packet.packet.len() <= read.len());
            let _ = Event::parse(packet.packet);
        }
    }
}
