// SPDX-License-Identifier: BSD-3-Clause
// Copyright 2026 Open Nexus OS Contributors

//! Frames and the reports about them, and what a report that lies gets.

use wlan_chip::reception::{Frame, Report, Waiting};
use wlan_chip::scan::{Step, Stop, STOPS_MAX};
use wlan_chip::wire::{received, Acks, Command, Event, RxKind, CHANNEL_HEAD};

/// A packet as the chip puts it into a read; `second` and `fourth` are words of its head.
fn packet(kind: u32, second: u32, fourth: u32, mac_part: bool, bytes: &[u8]) -> Vec<u8> {
    let first = bytes.len() as u32 | u32::from(mac_part) << 23 | kind << 24 | 1 << 31;
    let mut out = Vec::new();
    for word in [first, second, 0, fourth, 0, 0, 0, 0] {
        out.extend_from_slice(&word.to_le_bytes());
    }
    out.extend_from_slice(bytes);
    out
}

/// A report: the strengths of both antennas in halves of a decibel over -110, and its parts.
fn report(group: u32, rate: u32, strengths: [u8; 2], parts: &[u8]) -> Vec<u8> {
    const WHOLE: u32 = 11;
    let average = u32::from(strengths[0]);
    let units = (8 + parts.len() as u32) / 8;
    let mut bytes = Vec::new();
    // The MAC's part: one user, its word and one of nothing.
    bytes.extend_from_slice(&[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    bytes.extend_from_slice(&(WHOLE | 1 << 7 | units << 8 | average << 24).to_le_bytes());
    bytes.extend_from_slice(&[strengths[0], strengths[1], 0, 0]);
    bytes.extend_from_slice(parts);
    packet(1, group << 4 | rate << 16, 0, true, &bytes)
}

/// The part that names the channel.
fn on_channel(index: u8) -> [u8; 32] {
    let mut part = [0; 32];
    part[..4].copy_from_slice(&[1, 0xEE, index, 0]);
    part
}

fn read(bytes: &[u8]) -> Option<Report> {
    Report::of(&received(bytes).next().unwrap().unwrap())
}

#[test]
fn a_report_says_how_strong_and_on_which_channel() {
    // Channel 100 is the first of its group of numbers.
    let got = read(&report(5, 4, [80, 100], &on_channel(0x30)));
    assert_eq!(got, Some(Report { group: 5, signal: -60, channel: Some(100) }));
    // The oldest rates: no channel, and the power that arrived in the report's first part.
    let mut part = [0; 16];
    part[1] = 90;
    let got = read(&report(2, 0, [80, 100], &part));
    assert_eq!(got, Some(Report { group: 2, signal: -55, channel: None }));
}

#[test]
fn test_reject_a_report_whose_lengths_do_not_hold() {
    let good = report(1, 4, [80, 80], &on_channel(6));
    assert_eq!(read(&good).unwrap().channel, Some(6));
    let changed = |at: usize, value: u8| {
        let mut bytes = good.clone();
        bytes[32 + at] = value;
        read(&bytes)
    };
    // Its own length, more users than there are, a header beyond the end, not valid.
    assert_eq!(changed(17, 9), None);
    assert_eq!(changed(0, 5), None);
    assert_eq!(changed(6, 200), None);
    assert_eq!(changed(16, 11), None);
    // A part of unknown length 0 ends the reading; what was read before it stays.
    assert_eq!(changed(24, 8), Some(Report { group: 1, signal: -70, channel: None }));
    // Cut anywhere: no panic, and no channel out of nothing.
    for len in 0..good.len() - 32 {
        let mut cut = good[..32 + len].to_vec();
        cut[..2].copy_from_slice(&(len as u16).to_le_bytes());
        if len > 0 {
            assert_eq!(read(&cut), None, "{len} bytes");
        }
    }
}

#[test]
fn a_frame_waits_for_its_report() {
    let damaged = packet(0, 3 << 4, 1 << 9, false, &[0; 24]);
    let rx = received(&damaged).next().unwrap().unwrap();
    assert_eq!(rx.kind, RxKind::Frame);
    let frame = Frame::of(&rx).unwrap();
    assert_eq!(frame, Frame { group: 3, management: true, damaged: true, opened: false });

    let mut waiting = Waiting::default();
    let about = |group| Report { group, signal: -50, channel: None };
    waiting.push(3, b"a");
    waiting.push(3, b"b");
    assert_eq!(waiting.take(&about(4)).count(), 0);
    assert_eq!(waiting.take(&about(3)).collect::<Vec<_>>(), [b"a", b"b"]);
    // The next number came without a report of the last one.
    waiting.push(4, b"c");
    waiting.push(5, b"d");
    assert_eq!((waiting.unreported, waiting.take(&about(5)).count()), (1, 1));
    for _ in 0..20 {
        waiting.push(6, b"e");
    }
    assert_eq!((waiting.unreported, waiting.take(&about(6)).count()), (13, 8));
}

#[test]
fn the_firmware_says_where_the_scan_is() {
    let step = |body: &[u8]| {
        let command = Command { category: 1, class: 1, function: 9 };
        let mut bytes = command.head(0, body.len(), Acks::NONE).to_vec();
        bytes.extend_from_slice(body);
        assert_eq!(bytes.len(), CHANNEL_HEAD + body.len());
        Step::of(&Event::parse(&bytes).unwrap())
    };
    assert_eq!(step(&[100, 0, 0x03, 0]), Some(Step::Entered { channel: 100, home: false }));
    assert_eq!(step(&[100, 0, 0x14, 0]), Some(Step::Left { channel: 100, home: false }));
    // The network's own channel has reasons of its own.
    assert_eq!(step(&[36, 0, 0x18, 0]), Some(Step::Entered { channel: 36, home: true }));
    assert_eq!(step(&[36, 0, 0x19, 0]), Some(Step::Left { channel: 36, home: true }));
    assert_eq!(step(&[0, 0, 0x15, 0]), Some(Step::Over(true)));
    assert_eq!(step(&[0, 0, 0x25, 0]), Some(Step::Over(false)));
    // What it says while it stays, and of a packet it sent: nobody asked.
    assert!([0x00, 0x01, 0x02, 0x06, 0x07].iter().all(|how| step(&[0, 0, *how, 0]).is_none()));
    assert_eq!(step(&[0, 0]), None);
    // Every channel of both bands fits one scan.
    const { assert!(STOPS_MAX >= 42) };
    let stop = Stop { channel: 1, stay_ms: 120, home: false };
    assert_ne!(stop, Stop { stay_ms: 40, ..stop });
    assert_ne!(stop, Stop { home: true, ..stop });
}
