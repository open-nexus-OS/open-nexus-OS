// SPDX-License-Identifier: BSD-3-Clause
// Copyright 2026 Open Nexus OS Contributors

//! What the model chip hears: access points that sit on a channel, and a scan over them the way the
//! firmware tells it. A stop is played when the host took everything before it.

use alloc::vec::Vec;

use super::Chip;

/// An access point as the antennas hear it.
#[derive(Clone, Debug)]
pub struct Heard {
    pub channel: u8,
    /// Decibels over a milliwatt.
    pub signal: i8,
    /// A beacon, without its checksum.
    pub frame: Vec<u8>,
}

/// The scan the firmware was asked for.
#[derive(Debug, Default)]
pub(super) struct Playing {
    /// Channel and stay of each stop, the last one first.
    stops: Vec<(u8, u8)>,
    on: bool,
    group: u8,
}

/// How a scan goes on this chip.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScanEnds {
    #[default]
    Well,
    /// The firmware gives it up at its end.
    Badly,
    /// It says nothing after the last stop.
    Never,
}

const ENTERED: u8 = 3;
const LEFT: u8 = 4;
const OVER: u8 = 5;

impl Chip {
    /// The commands around a scan: the stops, and its start or end.
    pub(super) fn scan_command(&mut self, packet: &[u8]) {
        let body = &packet[8..];
        match (packet[0], packet[1]) {
            (0x25, 0x16) => {
                assert_eq!(body.len(), 4 + 28 * usize::from(body[0]), "as many stops as it says");
                self.stops.clear();
                for stop in body[4..].chunks(28) {
                    assert_eq!((stop[4] >> 7, stop[6]), (0, 0xFF), "a stop that sends");
                    self.stops.push((stop[2], stop[0]));
                }
                self.playing.stops = self.stops.iter().rev().copied().collect();
            }
            (0x25, 0x17) => self.playing.on = body[2] >> 4 & 1 != 0,
            _ => {}
        }
    }

    /// A scan has the radio.
    pub fn scans(&self) -> bool {
        self.playing.on
    }

    /// The next stop of a scan, once the queue is empty.
    pub(super) fn play(&mut self) {
        if !self.playing.on || !self.waiting.is_empty() {
            return;
        }
        let Some((channel, _)) = self.playing.stops.pop() else {
            self.playing.on = false;
            return match self.scan_ends {
                ScanEnds::Well => self.scan_event(0, OVER, 1),
                ScanEnds::Badly => self.scan_event(0, OVER, 2),
                ScanEnds::Never => {}
            };
        };
        self.scan_event(channel, ENTERED, 1);
        for heard in self.air.clone().iter().filter(|heard| heard.channel == channel) {
            self.hear(heard);
        }
        self.scan_event(channel, LEFT, 1);
    }

    fn scan_event(&mut self, channel: u8, reason: u8, status: u8) {
        self.receive(10, &[0x05, 0x09, 0, 0, 12, 0, 0, 0, channel, 0, reason | status << 4, 0]);
    }

    /// Puts a beacon and the report about it into the queue.
    pub fn hear(&mut self, heard: &Heard) {
        self.hear_as(&heard.frame, heard.signal, 0, 0);
    }

    /// Puts a frame and the report about it into the queue. `state` = what the chip did with it,
    /// `kind` = 0 management, 1 control, 2 data.
    pub(super) fn hear_as(&mut self, frame: &[u8], signal: i8, state: u32, kind: u32) {
        self.playing.group = (self.playing.group + 1) & 7;
        let second = u32::from(self.playing.group) << 4;
        let mut frame = frame.to_vec();
        frame.extend_from_slice(&[0; 4]);
        self.receive_long(0, [second, state, kind], &frame);
        // The oldest rates' report: both antennas, and in its one part the power that arrived.
        let raw = ((i16::from(signal) + 110) * 2) as u8;
        let mut report = [0; 24];
        report[..8].copy_from_slice(&[11 | 1 << 7, 3, 0, raw, raw, raw - 6, 0, 0]);
        report[9] = raw;
        self.receive_long(1, [second, 0, 0], &report);
    }

    /// A packet with the long form of its head.
    fn receive_long(&mut self, kind: u32, [second, state, of]: [u32; 3], packet: &[u8]) {
        self.waiting.resize(self.waiting.len().next_multiple_of(8), 0);
        let first = packet.len() as u32 | kind << 24 | 1 << 31;
        for word in [first, second, 0, state, of, 0, 0, 0] {
            self.waiting.extend_from_slice(&word.to_le_bytes());
        }
        self.waiting.extend_from_slice(packet);
    }
}
