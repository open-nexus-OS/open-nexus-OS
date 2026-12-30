// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2020  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust; one station on the first port, the
// order as recorded on the board, no answers for beamforming)
//
// Derived from drivers/net/wireless/realtek/rtw89/{mac80211.c,core.c,mac.c,fw.c,fw.h,cam.c,cam.h,
// phy.c} at commit ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option
// (ADR-0116).

//! The station as a member of a network: whose frames it takes and confirms, the clock it shares,
//! the rates the firmware may choose from, the keys, and the way back out of all of it.
//!
//! INVARIANTS:
//! - The chip's tables follow the driver's: every change of the address, the network or a key
//!   writes the whole row again.
//! - A key is in the chip only while the row of its network names it. The driver keeps none.

use crate::bus::{Bus, Io};
use crate::channel::Commands;
use crate::radio::Width;

use crate::station::{self, bytes, Sent, JOIN, SENDING};
use crate::wire::{Acks, Command, Event, EventKind};
use crate::Error;

const ADDRESSES: Command = Command { category: 1, class: 6, function: 0 };
const RATES: Command = Command { category: 2, class: 1, function: 0 };
/// Not the `1.9.1B` recorded beside it at a join: that one drops waiting frames.
const BEACONS: Command = Command { category: 1, class: 9, function: 0x1E };
/// A packet the firmware keeps, and which of them it takes when it speaks for the station itself.
const PACKET: Command = Command { category: 1, class: 9, function: 1 };
const OWN_PACKETS: Command = Command { category: 1, class: 0, function: 1 };
const KEY: Command = Command { category: 1, class: 0xA, function: 1 };
const AGGREGATES: Command = Command { category: 1, class: 0xC, function: 0 };

/// Beacons in a row that may be missed before the firmware says so.
const BEACONS_MISSED: u32 = 10;

/// The access point, once it is known who it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Network {
    pub address: [u8; 6],
    /// This station's number there; 0 before it has one.
    pub number: u16,
    /// Between two beacons, in units of 1,024 us.
    pub interval: u16,
    pub rates: Rates,
}

/// What both sides can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rates {
    /// A bit for each of the oldest rates: 1, 2, 5.5, 11, then 6 to 54 Mbit/s.
    pub oldest: u16,
    /// The highest index for one stream and for two, in the newest form both know.
    pub form: Form,
    pub highest: [Option<u8>; 2],
    pub width: Width,
    pub short_guard: bool,
    pub ldpc: bool,
}

/// Which generation's rates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    Oldest,
    Ht,
    Vht,
    He,
}

/// Which key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    /// For this station alone.
    Pair,
    /// For everybody in the network, by its index, 0..=3.
    Group(u8),
}

impl Slot {
    /// The key's row in the chip's table, which a frame on its way out names.
    pub const fn row(self) -> u8 {
        match self {
            Self::Pair => 0,
            Self::Group(index) => 1 + (index & 3),
        }
    }
}

/// See the module.
#[derive(Clone, Debug)]
pub struct Member {
    address: [u8; 6],
    network: Option<Network>,
    /// The index of the pair key, and of the group's two keys: the old one stays while the new one
    /// comes into use.
    pair: bool,
    group: [Option<u8>; 2],
    /// The priority each of the chip's two rows for gathered frames is given to.
    gathers: [Option<u8>; 2],
}

impl Member {
    /// The station [`station::begin`] made: it belongs to nobody.
    pub fn new(address: [u8; 6]) -> Self {
        Self { address, network: None, pair: false, group: [None; 2], gathers: [None; 2] }
    }

    /// Another address, before a network is joined.
    pub fn set_address<B: Bus>(
        &mut self,
        io: &mut Io<B>,
        commands: &mut Commands,
        address: [u8; 6],
    ) -> Result<Sent, Error> {
        self.address = address;
        self.row(io, commands)
    }

    /// Talks to an access point: its answers are for this station from here on. `five`: in the
    /// 5 GHz band.
    pub fn meet<B: Bus>(
        &mut self,
        io: &mut Io<B>,
        commands: &mut Commands,
        network: Network,
        five: bool,
    ) -> Result<Sent, Error> {
        access(io, five)?;
        self.network = Some(Network { number: 0, ..network });
        self.row(io, commands)
    }

    /// The access point took this station: a member, with a number.
    pub fn join<B: Bus>(
        &mut self,
        io: &mut Io<B>,
        commands: &mut Commands,
        network: Network,
        five: bool,
    ) -> Result<Sent, Error> {
        self.network = Some(network);
        let newest = network.rates.form == Form::He;
        commands.ask(io, SENDING, bytes(sending(newest, five)).as_flattened())?;
        const INFRASTRUCTURE: u32 = 2 << 24;
        const STATION: u32 = 1 << 26;
        let mut joined = INFRASTRUCTURE | STATION;
        if newest {
            joined |= 1 << 12 | 1 << 13 | width(network.rates.width) << 14;
        }
        commands.ask(io, JOIN, bytes([joined]).as_flattened())?;
        self.row(io, commands)?;
        station::port(io, Some(network.interval))?;
        commands.send(io, RATES, Acks::NONE, bytes(network.rates.words()).as_flattened())?;
        self.words(io, commands, &network)?;
        const MISSED_ONLY: u32 = 1 << 1 | 1 << 2;
        commands.ask(io, BEACONS, bytes([MISSED_ONLY | BEACONS_MISSED << 8]).as_flattened())
    }

    /// The frame that says "awake, and here" to the access point: with it, what waits there for
    /// this station comes. `None` = the station is no member.
    pub fn here(&self) -> Option<alloc::vec::Vec<u8>> {
        let network = self.network.as_ref().filter(|network| network.number != 0)?;
        let [_, here, _] = own_packets(self.address, network);
        Some(here)
    }

    /// Gives the firmware what it says to the access point in this station's name around a scan's
    /// stops: "away" and "back". Without them it reports each stop at home with its failure 3, with
    /// them with 1 (measured 2026-12-29): one of the two still does not go, so whoever ends a scan
    /// says [`Self::here`].
    fn words<B: Bus>(
        &self,
        io: &mut Io<B>,
        commands: &mut Commands,
        network: &Network,
    ) -> Result<(), Error> {
        for (id, word) in own_packets(self.address, network).iter().enumerate() {
            let mut body = [0; 4 + 26];
            body[0] = id as u8;
            body[2] = word.len() as u8;
            body[4..][..word.len()].copy_from_slice(word);
            commands.send(io, PACKET, Acks::RECEIVED, &body[..4 + word.len()])?;
        }
        commands.send(io, OWN_PACKETS, Acks::DONE, &[0, NONE, 0, 1, 2, NONE])?;
        Ok(())
    }

    /// The firmware forgets them.
    fn no_words<B: Bus>(&self, io: &mut Io<B>, commands: &mut Commands) -> Result<(), Error> {
        commands.send(io, OWN_PACKETS, Acks::DONE, &[0, NONE, NONE, NONE, NONE, NONE])?;
        for id in 0..3 {
            commands.send(io, PACKET, Acks::RECEIVED, &[id, 1, 0, 0])?;
        }
        Ok(())
    }

    /// Back to a station that belongs to nobody. `None` = it was one.
    pub fn leave<B: Bus>(
        &mut self,
        io: &mut Io<B>,
        commands: &mut Commands,
    ) -> Result<Option<Sent>, Error> {
        let Some(network) = self.network.take() else { return Ok(None) };
        self.remove_keys(io, commands)?;
        if network.number != 0 {
            for at in 0..self.gathers.len() {
                if let Some(tid) = self.gathers[at] {
                    self.gather(io, commands, tid, None)?;
                }
            }
            commands.send(io, BEACONS, Acks::NONE, &[0; 4])?;
            self.no_words(io, commands)?;
            commands.ask(io, SENDING, bytes(station::sending()).as_flattened())?;
            commands.ask(io, JOIN, bytes([station::NOBODY]).as_flattened())?;
            station::port(io, None)?;
        }
        self.row(io, commands).map(Some)
    }

    /// The chip has a key from here on.
    pub fn install<B: Bus>(
        &mut self,
        io: &mut Io<B>,
        commands: &mut Commands,
        slot: Slot,
        key: &[u8; 16],
    ) -> Result<Sent, Error> {
        match slot {
            Slot::Pair => self.pair = true,
            Slot::Group(index) => {
                let index = index & 3;
                let at = usize::from(!(self.group[0].is_none_or(|own| own == index)));
                if self.group[at].is_some_and(|own| own != index) {
                    // Two are held: the older one goes.
                    self.group[0] = self.group[1];
                }
                self.group[at] = Some(index);
            }
        }
        let mut body = [0; 24];
        body[..8].copy_from_slice(bytes([u32::from(slot.row()) | 0x20 << 16, 6]).as_flattened());
        body[8..].copy_from_slice(key);
        let sent = commands.send(io, KEY, Acks::RECEIVED, &body);
        body.fill(0);
        sent?;
        self.row(io, commands)
    }

    /// No key any more.
    pub fn remove_keys<B: Bus>(
        &mut self,
        io: &mut Io<B>,
        commands: &mut Commands,
    ) -> Result<(), Error> {
        let pair = core::mem::take(&mut self.pair).then_some(Slot::Pair);
        let group = core::mem::take(&mut self.group);
        let had = pair.into_iter().chain(group.into_iter().flatten().map(Slot::Group));
        let mut any = false;
        for slot in had {
            if !core::mem::replace(&mut any, true) {
                self.row(io, commands)?;
            }
            let mut body = [0; 24];
            body[0] = slot.row();
            commands.send(io, KEY, Acks::RECEIVED, &body)?;
        }
        Ok(())
    }

    /// Frames of a priority come gathered, from `start` on, at most `size` ahead; `None` = no more.
    /// The chip has two rows for it and finds its way without one too.
    pub fn gather<B: Bus>(
        &mut self,
        io: &mut Io<B>,
        commands: &mut Commands,
        tid: u8,
        from: Option<(u16, u16)>,
    ) -> Result<(), Error> {
        let own = |row: &Option<u8>| *row == Some(tid);
        let at = self.gathers.iter().position(own);
        let free = || self.gathers.iter().position(Option::is_none);
        let row = if from.is_some() { at.or_else(free) } else { at };
        let Some(row) = row else { return Ok(()) };
        self.gathers[row] = from.map(|_| tid);
        let mut word = (row as u32) << 2 | u32::from(tid & 0xF) << 4;
        if let Some((start, size)) = from {
            let long = if size > 64 { 4 } else { 0 };
            word |= 0b11 | long << 16 | u32::from(start & 0xFFF) << 20;
        }
        commands.send(io, AGGREGATES, Acks::NONE, bytes([word, 0]).as_flattened()).map(|_| ())
    }

    /// The station's row in the table of addresses: itself, its network, its keys.
    fn row<B: Bus>(&self, io: &mut Io<B>, commands: &mut Commands) -> Result<Sent, Error> {
        commands.ask(io, ADDRESSES, bytes(self.row_words()).as_flattened())
    }

    fn row_words(&self) -> [u32; 15] {
        let hash = |address: &[u8; 6]| address.iter().fold(0, |hash, byte| hash ^ byte);
        let [a, b, c, d, e, f] = self.address;
        let nobody = Network { address: [0; 6], number: 0, interval: 0, rates: Rates::NONE };
        let network = self.network.unwrap_or(nobody);
        let [g, h, i, j, k, l] = network.address;
        let joined = network.number != 0;
        let mut words = [0; 15];
        // The entry's length, that it holds, a short form of both addresses, both addresses.
        words[1] = 0x40 << 16;
        let kind = if joined { 2 << 1 } else { 0 };
        words[2] = 1
            | kind
            | u32::from(hash(&self.address)) << 16
            | u32::from(hash(&network.address)) << 24;
        words[4] = u32::from_le_bytes([a, b, c, d]);
        words[5] = u32::from_le_bytes([e, f, g, h]);
        words[6] = u32::from_le_bytes([i, j, k, l]);
        words[8] = u32::from(joined && network.rates.form == Form::He) << 14;
        // Keys by the usual rule: the first two places for this station, the next three for all.
        words[9] = u32::from(network.number & 0xFFF) | 2 << 16;
        let mut keys = [None; 7];
        keys[0] = self.pair.then_some(Slot::Pair);
        for (place, index) in keys[2..].iter_mut().zip(self.group) {
            *place = index.map(Slot::Group);
        }
        let mut rows = [0; 8];
        for (place, slot) in keys.iter().enumerate() {
            let Some(slot) = slot else { continue };
            let index = if let Slot::Group(index) = slot { u32::from(*index) } else { 0 };
            words[9] |= index << (18 + 2 * place);
            rows[0] |= 1 << place;
            rows[1 + place] = slot.row();
        }
        words[10] = u32::from_le_bytes([rows[0], rows[1], rows[2], rows[3]]);
        words[11] = u32::from_le_bytes([rows[4], rows[5], rows[6], rows[7]]);
        // The network's entry: its length, that it holds, all six bytes compared.
        words[12] = 8 << 16;
        words[13] = 1 | 0x3F << 2 | u32::from(g) << 16 | u32::from(h) << 24;
        words[14] = u32::from_le_bytes([i, j, k, l]);
        words
    }
}

impl Rates {
    const NONE: Self = Self {
        oldest: 0,
        form: Form::Oldest,
        highest: [None; 2],
        width: Width::Mhz20,
        short_guard: false,
        ldpc: false,
    };

    /// The firmware's words: the forms, the width, a bit for each rate it may try.
    fn words(&self) -> [u32; 6] {
        const NEW: u32 = 1 << 20;
        const MODERATE: u32 = 2 << 18;
        const OLDEST_FIVE: u64 = 0xFF0;
        const LOW_FIVE: u64 = 0x10;
        const LOW_TWO: u64 = 0x5;
        let mut forms =
            u32::from(self.oldest & 0xF != 0) | u32::from(self.oldest & 0xFF0 != 0) << 1;
        let mut mask = u64::from(self.oldest);
        let streams = self.highest.iter().flatten().count().max(1) as u32;
        if self.form != Form::Oldest {
            // Of the oldest, only what is left when nothing else arrives.
            let low = mask & (LOW_FIVE | LOW_TWO);
            mask = if low != 0 { low } else { mask & OLDEST_FIVE };
            for (stream, highest) in self.highest.iter().enumerate() {
                let Some(highest) = highest else { continue };
                mask |= ((2_u64 << (*highest).min(11)) - 1) << (12 * (stream + 1));
            }
        }
        let mut third = 0;
        forms |= match self.form {
            Form::Oldest => 0,
            Form::Ht => 4,
            Form::Vht => 8,
            Form::He => {
                // The guard interval of 0.8 us with the middle one of the training fields.
                third = 1 << 11 | 3 << 12;
                16
            }
        };
        let first = forms << 1
            | width(self.width) << 6
            | MODERATE
            | NEW
            | u32::from(self.short_guard) << 21
            | u32::from(self.ldpc) << 22
            | (streams - 1) << 24;
        [first, mask as u32, (mask >> 32) as u32, third, 0, 0]
    }
}

/// What the firmware noticed about the network's beacons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BeaconsLost;

impl BeaconsLost {
    /// Reads it from an event; `None` = it is another one, about the signal, or about a station
    /// this driver did not name (its own is 0).
    pub fn of(event: &Event<'_>) -> Option<Self> {
        let [station, kind, _, _] = *event.body.first_chunk::<4>()?;
        let lost = station == 0 && kind & 0b11 == 0;
        (event.kind == EventKind::BeaconFilter && lost).then_some(Self)
    }
}

const fn width(width: Width) -> u32 {
    match width {
        Width::Mhz20 => 0,
        Width::Mhz40 => 1,
        Width::Mhz80 => 2,
    }
}

/// How a member sends; the words from the ninth on say which bits are meant.
fn sending(newest: bool, five: bool) -> [u32; 17] {
    const NOT_MADE_SLOWER: u32 = 0b11 << 25;
    const REPORTS_IN_THE_NEW_FORM: u32 = 1 << 13;
    // What a station sends goes up; the other side gets 16 us to think about it at every width.
    const UP: u32 = 1 << 17;
    const PADDING: u32 = 2 << 20 | 2 << 22 | 2 << 30;
    let lowest = if five { 4 } else { 0 };
    let mut words = [0; 17];
    words[0] = 1 << 7;
    words[1] = NOT_MADE_SLOWER;
    words[2] = lowest << 28;
    words[7] = UP;
    if newest {
        words[6] = REPORTS_IN_THE_NEW_FORM;
        words[7] |= PADDING;
    }
    words[9] = NOT_MADE_SLOWER;
    words[10] = 0xF << 28;
    words[14] = REPORTS_IN_THE_NEW_FORM;
    words[15] = UP | 0xF << 20 | 0b11 << 30;
    words
}

/// No packet, in [`OWN_PACKETS`].
const NONE: u8 = 0xFF;

/// The three short frames a station tells its access point with whether it is there: the question
/// for what waits, a frame without data, and the same with a priority. By their places in the
/// firmware's memory.
fn own_packets(own: [u8; 6], network: &Network) -> [alloc::vec::Vec<u8>; 3] {
    const ASKS_FOR_WAITING: u8 = 0xA4;
    const NO_DATA: u8 = 0x48;
    const NO_DATA_WITH_PRIORITY: u8 = 0xC8;
    const TO_THE_NETWORK: u8 = 1;
    let number = (network.number | 0xC000).to_le_bytes();
    let ask = [&[ASKS_FOR_WAITING, 0], &number[..], &network.address, &own].concat();
    let empty = |kind| {
        let head = [kind, TO_THE_NETWORK, 0, 0];
        [&head[..], &network.address, &own, &network.address, &[0; 2]].concat()
    };
    let with_priority = [&empty(NO_DATA_WITH_PRIORITY)[..], &[0; 2]].concat();
    [ask, empty(NO_DATA), with_priority]
}

/// The four classes of traffic wait as the standard says: how long after the last frame, from which
/// range the random part is, how long one may go on.
fn access<B: Bus>(io: &mut Io<B>, five: bool) -> Result<(), Error> {
    const CLASSES: [(u32, u32, u32, u32, u32); 4] = [
        // Register, slots after the gap, range as powers of two, units of 32 us.
        (0xC300, 3, 4, 10, 0),
        (0xC304, 7, 4, 10, 0),
        (0xC308, 2, 3, 4, 94),
        (0xC30C, 2, 2, 3, 47),
    ];
    let gap = if five { 16 } else { 10 };
    for (reg, slots, least, most, going_on) in CLASSES {
        io.wr32(reg, going_on << 16 | most << 12 | least << 8 | (gap + 9 * slots))?;
    }
    Ok(())
}
