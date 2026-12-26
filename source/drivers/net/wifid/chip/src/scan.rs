// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2019-2020  Realtek Corporation
// Copyright 2026 Open Nexus OS Contributors (changes: Rust; a scan that only listens)
//
// Derived from drivers/net/wireless/realtek/rtw89/{fw.c,fw.h,mac.c} at commit
// ec8fa15f156edcd80643ae3ea2b1ffac847b71ec, taken under its BSD-3-Clause option (ADR-0116).

//! A scan the firmware runs by itself: it is given the stops, says when it is on each of them and
//! when it is through. The host's part in between is to take the beacons.
//!
//! INVARIANT: nothing is sent. No stop names a packet, and each is marked as one where a station
//! may only listen.

use alloc::vec::Vec;

use crate::bus::{Bus, Io};
use crate::channel::Commands;
use crate::regs::{RX_FILTER, RX_FILTER_OWN, RX_FLTR_OPT};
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
/// It says when it is on a channel.
const SAYS_ENTERED: u32 = 1 << 3;
/// No packet to send.
const NO_PACKET: u32 = 0xFF;

/// One stop: 20 MHz around a channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stop {
    pub channel: u8,
    pub stay_ms: u8,
}

impl Stop {
    fn bytes(self) -> [u8; STOP_BYTES] {
        let channel = u32::from(self.channel);
        let mut words = [0; STOP_BYTES / 4];
        words[0] = u32::from(self.stay_ms) | LISTENS_FIRST_MS << 8 | channel << 16 | channel << 24;
        let five = u32::from(self.channel > 14);
        // Nothing waits to be sent meanwhile; a radar channel's rule: listen.
        words[1] = SAYS_ENTERED << 3 | 1 << 13 | five << 14 | NO_PACKET << 16 | 1 << 24;
        let mut bytes = [0; STOP_BYTES];
        for (to, word) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(words) {
            *to = word.to_le_bytes();
        }
        bytes
    }
}

/// Starts a scan over `stops`; the answer to the last command says that it runs. The channel that
/// was set is lost: whoever sends or listens for one network sets it again.
pub fn begin<B: Bus>(
    io: &mut Io<B>,
    commands: &mut Commands,
    stops: &[Stop],
) -> Result<Sent, Error> {
    if stops.is_empty() || stops.len() > STOPS_MAX {
        return Err(Error::NoRoom);
    }
    let mut list = Vec::with_capacity(4 + stops.len() * STOP_BYTES);
    list.extend_from_slice(&[stops.len() as u8, (STOP_BYTES / 4) as u8, 0, 0]);
    stops.iter().for_each(|stop| list.extend_from_slice(&stop.bytes()));
    commands.ask(io, STOPS, &list)?;
    // Every network's beacons, not only those of a network of its own.
    io.wr32(RX_FLTR_OPT, RX_FILTER & !RX_FILTER_OWN)?;
    commands.ask(io, SCAN, &order(true))
}

/// Ends a scan before it is through.
pub fn stop<B: Bus>(io: &mut Io<B>, commands: &mut Commands) -> Result<Sent, Error> {
    commands.ask(io, SCAN, &order(false))
}

/// Behind every scan: only what is meant for this station comes in again.
pub fn end<B: Bus>(io: &mut Io<B>) -> Result<(), Error> {
    io.wr32(RX_FLTR_OPT, RX_FILTER)
}

/// At once, once over the stops, and it says when it is through.
fn order(on: bool) -> [u8; 28] {
    let mut order = [0; 28];
    order[2] = u8::from(on) << 4;
    order[4] = 1;
    order
}

/// Where the firmware's scan is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// On this channel.
    Entered(u8),
    /// Through, or ended; `false` = it failed.
    Over(bool),
}

impl Step {
    /// Reads one from an event; `None` = it is another event, or says nothing we ask for.
    pub fn of(event: &Event<'_>) -> Option<Self> {
        const FAILED: u8 = 2;
        let [channel, _, how, _] = *event.body.first_chunk::<4>()?;
        match (event.kind, how & 0xF) {
            (EventKind::Scan, 3) => Some(Self::Entered(channel)),
            (EventKind::Scan, 5) => Some(Self::Over(how >> 4 != FAILED)),
            _ => None,
        }
    }
}
