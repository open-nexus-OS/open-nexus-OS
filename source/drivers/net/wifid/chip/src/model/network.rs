// SPDX-License-Identifier: BSD-3-Clause
// Copyright 2026 Open Nexus OS Contributors

//! The model chip in a network: the frames it was given to send, its row in the table of addresses,
//! its keys, and what it lets through to the host. It has no cipher: who tests with it brings one
//! and takes the key from [`Chip::key_for`] or [`Chip::key_in`], where the real chip finds it.

use alloc::vec::Vec;

use super::{Chip, HALT_DMA};
use crate::transmit::HEAD;
use crate::wire;

/// Pages of 64 bytes for frames once the firmware runs, as measured.
const PAGES: u32 = 0x688;

/// A frame the host gave the chip.
#[derive(Clone, Debug)]
pub struct Aired {
    /// The words before it.
    pub head: [u32; HEAD / 4],
    pub frame: Vec<u8>,
    /// The key it is to be enciphered with, as its row held it when the frame left.
    pub key: Option<[u8; 16]>,
}

impl Aired {
    /// The key's row it is to be enciphered with.
    pub fn sealed(&self) -> Option<u8> {
        (self.head[8] >> 8 & 1 != 0).then_some(self.head[8] as u8)
    }
}

/// See the module.
#[derive(Debug, Default)]
pub(super) struct Network {
    /// The station's row of the table of addresses, as the last command wrote it.
    row: [u32; 15],
    keys: [Option<[u8; 16]>; 8],
    /// Whether the firmware counts the station in, by the last command about it.
    joined: bool,
    /// Rows for gathered frames: the priority of each.
    gathers: [Option<u8>; 4],
    used: u32,
    odd: Option<bool>,
}

fn words<const N: usize>(bytes: &[u8]) -> [u32; N] {
    let word = |i: usize| bytes[4 * i..].first_chunk().map_or(0, |raw| u32::from_le_bytes(*raw));
    core::array::from_fn(word)
}

impl Chip {
    /// The address of a write as the interface reads it once it was told to look at what is filled
    /// up. `false` = the chip takes the write for longer than it is, and stops.
    pub(super) fn fills(&mut self, low: u32, len: usize, on_bus: usize) -> bool {
        if on_bus <= wire::BLOCK {
            assert_eq!(low, len.div_ceil(8) as u32, "a short write carries its length");
            return true;
        }
        let filled = (on_bus - len.next_multiple_of(8)) as u32 / 2;
        if low & !1 != filled {
            self.halted = Some(HALT_DMA);
            return false;
        }
        let odd = low & 1 != 0;
        assert_ne!(self.network.odd.replace(odd), Some(odd), "two long writes with the same bit");
        true
    }

    /// A frame to send.
    pub(super) fn frame(&mut self, bytes: &[u8], len: usize) {
        let head: [u32; HEAD / 4] = words(bytes);
        let frame = bytes[HEAD..len].to_vec();
        let first = u32::from(frame[0]) >> 2 & 3;
        assert_eq!(head[0] >> 16 & 0xF == 8, first == 0, "management has a channel of its own");
        self.network.used += 2 * (len as u32).div_ceil(128) + 2;
        assert!(self.network.used <= PAGES, "the chip's pages overran");
        if self.frames_leave {
            self.network.used = 0;
        }
        let mut aired = Aired { head, frame, key: None };
        aired.key = aired.sealed().and_then(|row| self.key_in(row));
        self.aired.push(aired);
    }

    pub(super) fn holds_a_key(&self) -> bool {
        self.network.keys.iter().any(Option::is_some)
    }

    /// Pages that are free for frames.
    pub(super) fn frame_pages(&self) -> u32 {
        PAGES - self.network.used
    }

    /// The air took what was waiting.
    pub fn frames_left(&mut self) {
        self.network.used = 0;
    }

    /// The commands about the station and its network.
    pub(super) fn network_command(&mut self, packet: &[u8]) {
        let body = &packet[8..];
        match (packet[0], packet[1]) {
            // Category 1, classes 6, 8, 10 and 12.
            (0x19, 0) => self.network.row = words(body),
            (0x21, 0) => self.network.joined = body[1] & 1 == 0,
            (0x29, 1) => {
                let key = body[8..].first_chunk::<16>().copied();
                let holds = body[4..8] != [0; 4];
                self.network.keys[usize::from(body[0])] = key.filter(|_| holds);
            }
            (0x31, 0) => {
                let [word] = words(body);
                let row = &mut self.network.gathers[(word >> 2 & 3) as usize];
                *row = (word & 1 != 0).then_some((word >> 4 & 0xF) as u8);
            }
            _ => {}
        }
    }

    /// The station's own address and its network's, as the table has them.
    pub fn addresses(&self) -> ([u8; 6], [u8; 6]) {
        let row = &self.network.row;
        let bytes: [[u8; 4]; 3] = [row[4], row[5], row[6]].map(u32::to_le_bytes);
        let bytes = bytes.as_flattened();
        let pick = |from: usize| core::array::from_fn(|i| bytes[from + i]);
        (pick(0), pick(6))
    }

    /// The firmware counts the station in, and its number there.
    pub fn member(&self) -> Option<u16> {
        self.network.joined.then_some((self.network.row[9] & 0xFFF) as u16)
    }

    /// Priorities whose frames may come gathered.
    pub fn gathers(&self) -> Vec<u8> {
        self.network.gathers.iter().flatten().copied().collect()
    }

    /// The key for a frame that comes in: by its index, for one station or for all.
    pub fn key_for(&self, all: bool, index: u8) -> Option<[u8; 16]> {
        let row = &self.network.row;
        let rows = [row[10].to_le_bytes(), row[11].to_le_bytes()];
        let rows = rows.as_flattened();
        let mut places = if all { 2..5 } else { 0..2 };
        let holds = |place: &usize| {
            rows[0] >> place & 1 != 0 && row[9] >> (18 + 2 * place) & 3 == u32::from(index)
        };
        self.key_in(rows[1 + places.find(holds)?])
    }

    /// The key in a row of the table.
    pub fn key_in(&self, row: u8) -> Option<[u8; 16]> {
        self.network.keys.get(usize::from(row)).copied().flatten()
    }

    /// Puts a frame of the station's own channel into the queue, with the report about it. `opened`:
    /// the chip deciphered it; the cipher's header and 8 bytes of its check are still there.
    pub fn arrives(&mut self, frame: &[u8], signal: i8, opened: bool) {
        const LEFT_AS_IT_WAS: u32 = 1 << 1;
        const DECIPHERED: u32 = 1 << 2;
        const TO_THIS_STATION: u32 = 1;
        let state = match (opened, frame[1] & 0x40 != 0) {
            (true, _) => DECIPHERED,
            (false, true) => LEFT_AS_IT_WAS,
            (false, false) => 0,
        };
        let kind = u32::from(frame[0]) >> 2 & 3;
        self.hear_as(frame, signal, state | TO_THIS_STATION, kind);
    }
}
