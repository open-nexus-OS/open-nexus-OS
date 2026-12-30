// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2020  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust; a scan that only listens)
//
// Derived from drivers/net/wireless/realtek/rtw89/{fw.c,fw.h,mac.c} at commit
// ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! A scan the firmware runs by itself: it is given the stops, says when it is on each of them and
//! when it is through. The host's part in between is to take the beacons. A station in a network
//! goes back to its channel between two others: such a stop is the network's own channel, and the
//! firmware tells the access point that the station is away and that it is back.
//!
//! INVARIANT: nothing is sent on a channel that is not the network's. No stop names a packet; each
//! one away from home is marked as one where a station may only listen, and holds what still waits
//! in the chip. A stop at home needs a network: without one it is refused.

use alloc::vec::Vec;

use crate::bus::{Bus, Io};
use crate::channel::Commands;
use crate::radio::{Tuned, Width};
use crate::regs::{PORT_CFG_P0, RX_FILTER, RX_FILTER_OWN, RX_FLTR_OPT, TSF_UDT_EN};
use crate::station::Sent;
use crate::wire::{Command, Event, EventKind};
use crate::Error;

/// The command that gives the stops, and the one that starts the scan or ends it.
const STOPS: Command = Command { category: 1, class: 9, function: 0x16 };
const SCAN: Command = Command { category: 1, class: 9, function: 0x17 };

/// The most stops of one scan: what one command holds, less a few.
pub const STOPS_MAX: usize = 2048 / STOP_BYTES - 4;
const STOP_BYTES: usize = 28;

/// The least the firmware listens before it would send.
const LISTENS_FIRST_MS: u32 = 20;
/// It says when it is on a channel, and when it goes from it.
const SAYS_ENTERED: u32 = 1 << 3;
const SAYS_LEFT: u32 = 1 << 4;
/// What is the station's own may leave here.
const SENDS: u32 = 1 << 12;
/// What still waits in the chip is held until the radio is back.
const HOLDS_DATA: u32 = 1 << 13;
/// No packet to send.
const NO_PACKET: u32 = 0xFF;
/// A radar channel's rule: listen.
const ONLY_LISTENS: u32 = 1 << 24;
/// The access point is told that the station is away, and that it is back.
const TELLS_THE_NETWORK: u32 = 1 << 25;

/// One stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stop {
    pub channel: u8,
    pub stay_ms: u8,
    /// Back on the channel of the station's network, as wide as the network is: its frames go and
    /// come there. Otherwise 20 MHz around a channel that is not its own, where it only listens.
    pub home: bool,
}

impl Stop {
    /// `None` = a stop at home without a network, or on another channel than the network's.
    fn bytes(self, network: Option<Tuned>) -> Option<[u8; STOP_BYTES]> {
        let mut words = [0; STOP_BYTES / 4];
        // Without a network nobody is to hear of a leaving: the bytes of a scan before any join.
        let says = SAYS_ENTERED | if network.is_some() { SAYS_LEFT } else { 0 };
        if self.home {
            let network = network.filter(|network| network.primary() == self.channel)?;
            let (center, primary) = (u32::from(network.center()), u32::from(network.primary()));
            words[0] = u32::from(self.stay_ms) | center << 16 | primary << 24;
            let five = u32::from(!network.is_two_four());
            words[1] = width(network) | says << 3 | SENDS | five << 14 | NO_PACKET << 16;
            words[1] |= TELLS_THE_NETWORK;
        } else {
            let channel = u32::from(self.channel);
            words[0] =
                u32::from(self.stay_ms) | LISTENS_FIRST_MS << 8 | channel << 16 | channel << 24;
            let five = u32::from(self.channel > 14);
            words[1] = says << 3 | HOLDS_DATA | five << 14 | NO_PACKET << 16 | ONLY_LISTENS;
        }
        let mut bytes = [0; STOP_BYTES];
        for (to, word) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(words) {
            *to = word.to_le_bytes();
        }
        Some(bytes)
    }
}

/// A width as the firmware counts it.
const fn width(network: Tuned) -> u32 {
    match network.width() {
        Width::Mhz20 => 0,
        Width::Mhz40 => 1,
        Width::Mhz80 => 2,
    }
}

/// Starts a scan over `stops`, or over as many of them as one command holds: the others come back,
/// for the next scan once this one is through. The answer to the last command says that it runs.
/// `network` = the channel of the network the station is in: the stops at home are there, and the
/// scan ends there. Without one the channel that was set is lost: whoever sends or listens for one
/// network sets it again.
pub fn begin<'a, B: Bus>(
    io: &mut Io<B>,
    commands: &mut Commands,
    stops: &'a [Stop],
    network: Option<Tuned>,
) -> Result<(Sent, &'a [Stop]), Error> {
    // Refused before a byte is on the bus: no stop, or a stop at home that has no home.
    let entries: Option<Vec<_>> = stops.iter().map(|stop| stop.bytes(network)).collect();
    let entries = entries.filter(|entries| !entries.is_empty()).ok_or(Error::NoRoom)?;
    let now = stops.len().min(STOPS_MAX);
    let mut list = Vec::with_capacity(4 + now * STOP_BYTES);
    list.extend_from_slice(&[now as u8, (STOP_BYTES / 4) as u8, 0, 0]);
    entries[..now].iter().for_each(|entry| list.extend_from_slice(entry));
    commands.ask(io, STOPS, &list)?;
    if network.is_some() {
        // With every network's beacons let in, each of them would set the station's clock.
        io.clr32(PORT_CFG_P0, TSF_UDT_EN)?;
    }
    // Every network's beacons, not only those of a network of its own.
    io.wr32(RX_FLTR_OPT, RX_FILTER & !RX_FILTER_OWN)?;
    Ok((commands.ask(io, SCAN, &order(true, network))?, &stops[now..]))
}

/// Ends a scan before it is through; the firmware says that it is over, as at its own end.
pub fn stop<B: Bus>(
    io: &mut Io<B>,
    commands: &mut Commands,
    network: Option<Tuned>,
) -> Result<Sent, Error> {
    commands.ask(io, SCAN, &order(false, network))
}

/// Behind every scan: only what is meant for this station comes in again, and in a network the
/// station's clock follows its beacons again.
pub fn end<B: Bus>(io: &mut Io<B>, network: Option<Tuned>) -> Result<(), Error> {
    io.wr32(RX_FLTR_OPT, RX_FILTER)?;
    if network.is_some() {
        io.set32(PORT_CFG_P0, TSF_UDT_EN)?;
    }
    Ok(())
}

/// At once, once over the stops, and it says when it is through. With a network: the channel to be
/// on when it is.
fn order(on: bool, network: Option<Tuned>) -> [u8; 28] {
    let mut order = [0; 28];
    order[2] = u8::from(on) << 4;
    order[4] = 1;
    if let Some(network) = network {
        order[2] |= u8::from(!network.is_two_four()) << 6;
        order[4] |= 1 << 1 | (width(network) as u8) << 5;
        order[5] = network.primary();
        order[6] = network.center();
    }
    order
}

/// Where the firmware's scan is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// On this channel. `home` = the firmware says that it is the network's own; one that says so
    /// of no stop names the network's channel like any other.
    Entered { channel: u8, home: bool },
    /// It goes from this channel.
    Left { channel: u8, home: bool },
    /// Through, or ended; `false` = it failed.
    Over(bool),
}

impl Step {
    /// Reads one from an event; `None` = it is another event, or says nothing we ask for.
    pub fn of(event: &Event<'_>) -> Option<Self> {
        const FAILED: u8 = 2;
        let [channel, _, how, _] = *event.body.first_chunk::<4>()?;
        match (event.kind, how & 0xF) {
            (EventKind::Scan, 3) => Some(Self::Entered { channel, home: false }),
            (EventKind::Scan, 4) => Some(Self::Left { channel, home: false }),
            (EventKind::Scan, 8) => Some(Self::Entered { channel, home: true }),
            (EventKind::Scan, 9) => Some(Self::Left { channel, home: true }),
            (EventKind::Scan, 5) => Some(Self::Over(how >> 4 != FAILED)),
            _ => None,
        }
    }
}
