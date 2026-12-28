// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what the station is told and what it asks for: the whole interface between it and a
//! chip's driver. No type here names a chip or a bus.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0249 P1)
//! TEST_COVERAGE: model/src/radio.rs is a driver of it, model/tests/*.rs drive that

use alloc::vec::Vec;

use crate::addr::{Addr, Name};
use crate::crypto::Secret;
use crate::rates::Capabilities;
use crate::record::Failure;
use crate::regulatory::{Band, Channel, Country, Gate, Span};
use crate::scan::{Security, Stop};
use crate::secret::{NetworkKey, Point};

/// What the radio can do, from the chip's driver.
#[derive(Clone, Debug, Default)]
pub struct Radio {
    pub capabilities: Capabilities,
    /// The capability elements of an association request, ready, for each band.
    pub two: Vec<u8>,
    pub five: Vec<u8>,
    /// Frames an aggregate may be ahead of a missing one; 0 = the chip takes no aggregates.
    pub window: u16,
    /// The driver sends the probe requests of a scan ([`Station::probe`]); if not, a scan only
    /// listens.
    ///
    /// [`Station::probe`]: super::Station::probe
    pub asks: bool,
    /// The country the chip was programmed for.
    pub country: Option<Country>,
}

/// The network to join.
#[derive(Clone, Debug)]
pub struct Join {
    pub name: Name,
    pub security: Security,
    /// What WPA2 proves; `None` for an open network and for one saved as WPA3.
    pub key: Option<NetworkKey>,
    /// What WPA3 proves the password with; `None` when the network's secret holds none.
    pub point: Option<Point>,
    /// The station's address in this network.
    pub address: Addr,
    /// Fresh entropy: the handshake's nonces and the scalars of WPA3's exchange are derived
    /// from it. Never the same for two joins.
    pub seed: Secret<32>,
}

/// Who runs a radio: the station alone, or a driver's desk around it. What the air brought goes
/// in, what the chip is to do comes out.
pub trait Mind {
    fn handle(&mut self, event: Event<'_>, now: u64, out: &mut Vec<Action>);
    /// When [`Event::Deadline`] is due.
    fn next_deadline(&self) -> Option<u64>;
    /// The probe request of a scan's stop on `band`, sent where the plan says so.
    fn probe(&self, address: Addr, band: Band) -> Vec<u8>;
}

/// What happened.
#[derive(Debug)]
pub enum Event<'a> {
    /// A management frame. `packet`: the chip deciphered it under the pair key, with this packet
    /// number; the frame is then without the cipher's header and check.
    Management {
        frame: &'a [u8],
        channel: Channel,
        signal: i8,
        packet: Option<u64>,
    },
    /// A key frame (EAPOL). `protected`: it came encrypted.
    Key {
        frame: &'a [u8],
        protected: bool,
    },
    ScanDone,
    /// The chip has not heard the access point for its beacon limit.
    BeaconsLost,
    /// Join this network; what was heard in the scan or look that last ended is what there is to
    /// choose from.
    Join(Join),
    Leave,
    Scan,
    /// Listen once more where the network that was lost stood; [`Outcome::Scanned`] ends it too.
    Look,
    /// The device's region setting: the country when an access point names none.
    Region(Option<Country>),
    /// The instant of [`Station::next_deadline`] has come.
    Deadline,
}

/// Which key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Pair,
    Group(u8),
    /// Checks management frames sent to all.
    Management(u8),
}

/// The access point as the chip must know it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Partner {
    pub addr: Addr,
    /// The station's number there; 0 before it has one.
    pub number: u16,
    pub interval: u16,
    /// What both sides can do.
    pub common: Capabilities,
    pub encrypted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Receive,
    Send,
}

/// What the driver is to do, in this order.
#[derive(Debug)]
pub enum Action {
    /// The rules in force: the driver's own last check before the chip uses them (RFC-0136).
    Rules(Gate),
    Scan(Vec<Stop>),
    /// End the scan that runs as soon as the chip can; [`Event::ScanDone`] follows as always.
    StopScan,
    /// Work on this span, no stronger than `limit` (quarter decibels over a milliwatt).
    Tune {
        span: Span,
        limit: u8,
    },
    Address(Addr),
    Partner(Option<Partner>),
    /// A management frame, encrypted under the pair key if `protected`.
    Send {
        frame: Vec<u8>,
        protected: bool,
    },
    /// A key frame for the access point, as an EAPOL body.
    SendKey {
        frame: Vec<u8>,
        protected: bool,
    },
    Install {
        slot: Slot,
        key: Secret<16>,
        packet: u64,
    },
    RemoveKeys,
    /// Frames of `flow` come or go in aggregates, from `start`, at most `size` ahead.
    Aggregate {
        direction: Direction,
        flow: u8,
        start: u16,
        size: u16,
    },
    StopAggregate {
        direction: Direction,
        flow: u8,
    },
    /// The stack may send and receive, or not.
    Port(bool),
    Outcome(Outcome),
}

/// Why a connection ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Loss {
    /// The access point said so, with this reason.
    Told(u16),
    /// Nothing is heard of it any more.
    Silent,
    /// It changed to a channel where the rules or the air do not let us follow.
    Moved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Scanned,
    Joined { band: Band, signal: i8 },
    Failed(Failure),
    Lost(Loss),
}
