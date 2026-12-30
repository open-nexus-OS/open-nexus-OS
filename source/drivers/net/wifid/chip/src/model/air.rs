// SPDX-License-Identifier: BSD-3-Clause
// Copyright 2026 Open Nexus OS Contributors

//! What the model chip hears: access points that sit on a channel, and a scan over them the way the
//! firmware tells it. The radio stays on a stop until whoever tests says that its time is over
//! ([`Chip::scan_goes_on`]): what the host does meanwhile, it does there, and a frame it hands over
//! is recorded with the place ([`super::Aired::away`]).

use alloc::vec::Vec;

use super::Chip;
use crate::regs::MGNT_FLTR;

/// An access point as the antennas hear it.
#[derive(Clone, Debug)]
pub struct Heard {
    pub channel: u8,
    /// Decibels over a milliwatt.
    pub signal: i8,
    /// A beacon, without its checksum.
    pub frame: Vec<u8>,
}

/// One stop of the scan the firmware was asked for.
#[derive(Clone, Copy, Debug)]
struct Stop {
    channel: u8,
    /// The network's own channel: the station's frames go and come.
    home: bool,
    /// What the host wants to hear of it: a bit for each reason.
    says: u8,
}

/// The scan the firmware was asked for.
#[derive(Debug, Default)]
pub(super) struct Playing {
    /// The stops to come, the last one first.
    stops: Vec<Stop>,
    on: bool,
    /// The stop the radio is on.
    at: Option<Stop>,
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
/// What is added to a reason when the stop is the network's own channel.
const AT_HOME: u8 = 5;

impl Chip {
    /// The commands around a scan: the stops, and its start or end.
    pub(super) fn scan_command(&mut self, packet: &[u8]) {
        let body = &packet[8..];
        match (packet[0], packet[1]) {
            (0x25, 0x16) => {
                assert_eq!(body.len(), 4 + 28 * usize::from(body[0]), "as many stops as it says");
                self.stops.clear();
                let mut stops = Vec::new();
                for stop in body[4..].chunks(28) {
                    let word = stop[4..].first_chunk().map_or(0, |raw| u32::from_le_bytes(*raw));
                    let packets = (word >> 8 & 0xF, stop[6], &stop[8..16]);
                    assert_eq!(packets, (0, 0xFF, &[0; 8][..]), "a stop that names a packet");
                    let home = word >> 25 & 1 != 0;
                    if home {
                        assert_eq!(word >> 13 & 1, 0, "a stop at home that holds what is to go");
                    } else {
                        let listens = (word >> 12 & 0b11, word >> 24 & 1);
                        assert_eq!(listens, (0b10, 1), "a stop away from home that may send");
                        assert_eq!(stop[2], stop[3], "away from home it is 20 MHz wide");
                    }
                    self.stops.push((stop[3], stop[0]));
                    stops.push(Stop { channel: stop[3], home, says: (word >> 3 & 0x1F) as u8 });
                }
                stops.reverse();
                self.playing.stops = stops;
            }
            (0x25, 0x17) if body[2] >> 4 & 1 != 0 => self.playing.on = true,
            // Told to end, it says that it is over as at its own end.
            (0x25, 0x17) if self.playing.on => self.scan_over(),
            _ => {}
        }
    }

    /// A scan has the radio.
    pub fn scans(&self) -> bool {
        self.playing.on
    }

    /// A scan has the radio, and it is not on a stop at home: nothing of the network is heard.
    pub fn away(&self) -> bool {
        self.playing.on && !self.playing.at.is_some_and(|stop| stop.home)
    }

    /// The channel of the stop away from home a scan has the radio on.
    pub(super) fn foreign(&self) -> Option<u8> {
        self.playing.at.filter(|stop| !stop.home).map(|stop| stop.channel)
    }

    /// The time on a stop is over: the radio goes from it to the next one and hears what is there,
    /// or the scan is through. `false` = no scan runs, or the host did not take yet what it said.
    pub fn scan_goes_on(&mut self) -> bool {
        if !self.playing.on || !self.waiting.is_empty() {
            return false;
        }
        self.leaves_the_stop();
        let Some(stop) = self.playing.stops.pop() else {
            self.scan_over();
            return true;
        };
        self.playing.at = Some(stop);
        self.says(stop, ENTERED);
        if !stop.home {
            for heard in self.air.clone().iter().filter(|heard| heard.channel == stop.channel) {
                self.hear(heard);
            }
        }
        true
    }

    fn leaves_the_stop(&mut self) {
        if let Some(stop) = self.playing.at.take() {
            self.says(stop, LEFT);
        }
    }

    fn scan_over(&mut self) {
        self.leaves_the_stop();
        self.playing.on = false;
        self.playing.stops.clear();
        match self.scan_ends {
            ScanEnds::Well => self.scan_event(0, OVER, 1),
            ScanEnds::Badly => self.scan_event(0, OVER, 2),
            ScanEnds::Never => {}
        }
    }

    /// Says `reason` of a stop if the host asked to hear it.
    fn says(&mut self, stop: Stop, reason: u8) {
        if stop.says >> reason & 1 != 0 {
            let at_home = if stop.home && self.names_home { AT_HOME } else { 0 };
            self.scan_event(stop.channel, reason + at_home, 1);
        }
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
    /// A management frame the filter drops stays outside.
    pub(super) fn hear_as(&mut self, frame: &[u8], signal: i8, state: u32, kind: u32) {
        if kind == 0 && self.get(MGNT_FLTR) >> (2 * (frame[0] >> 4)) & 0b11 != 1 {
            return;
        }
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
