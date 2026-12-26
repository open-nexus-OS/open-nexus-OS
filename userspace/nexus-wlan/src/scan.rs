// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what a scan heard: one row per access point, at most [`ROWS`], the strongest kept, so
//! a room full of made-up beacons costs a fixed amount of memory and cannot push out the network
//! in use. Where to listen and where to ask is planned here too, from the rules in force.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0249 P1)
//! TEST_COVERAGE: tests/scan.rs

use alloc::vec::Vec;

use crate::addr::{Addr, Name};
use crate::frame::Beacon;
use crate::ie::{find, id, names_old_security, Cipher, Rsn};
use crate::rates::{Capabilities, Operation};
use crate::regulatory::{announced_limit, Channel, Country, Gate, Span};

/// Access points kept.
pub const ROWS: usize = 64;

/// The bytes of a beacon's elements kept for the association and the key handshake: the network's
/// own security element, whole.
const SECURITY_ELEMENT_MAX: usize = 2 + 255;

/// How a network is protected, as the user sees it and as a profile names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Security {
    Open,
    /// WPA2 with a passphrase (also when WPA3 is offered beside it).
    Passphrase,
    /// WPA3 alone.
    Sae,
    /// Encrypted in a way this station does not join: TKIP, WEP, enterprise.
    Unsupported,
}

/// One access point.
#[derive(Clone, Debug)]
pub struct Row {
    pub addr: Addr,
    pub name: Name,
    pub channel: Channel,
    /// Decibels over a milliwatt.
    pub signal: i8,
    pub security: Security,
    pub rsn: Option<Rsn>,
    /// The security element as it was sent, number and length included.
    pub rsn_element: Vec<u8>,
    pub country: Option<Country>,
    /// The strongest this access point lets a station send, in quarter decibels over a milliwatt.
    pub limit: Option<u8>,
    pub capability: u16,
    pub interval: u16,
    pub capabilities: Capabilities,
    pub operation: Operation,
    /// When it was last heard, in nanoseconds.
    pub heard: u64,
}

impl Row {
    /// Reads a beacon or a probe response heard on `tuned`. `None` when it names another channel:
    /// a neighbouring channel leaks, and its access point is heard better there.
    #[must_use]
    pub fn read(addr: Addr, body: &[u8], tuned: Channel, signal: i8, now: u64) -> Option<Row> {
        if addr.is_group() {
            return None;
        }
        let beacon = Beacon::parse(body)?;
        let elements = beacon.elements;
        let operation = Operation::read(elements, tuned)?;
        let name = find(elements, id::NAME, 0..=crate::addr::NAME_MAX)
            .and_then(|element| Name::new(element.data))?;
        let element = find(elements, id::RSN, 2..=255);
        let rsn = element.and_then(|element| Rsn::parse(element.data));
        let private = beacon.capability & Beacon::PRIVACY != 0;
        let security = match rsn {
            Some(rsn) if !rsn.ccmp || rsn.group != Cipher::Ccmp => Security::Unsupported,
            Some(rsn) if rsn.passphrase || rsn.passphrase_sha256 => Security::Passphrase,
            Some(rsn) if rsn.sae => Security::Sae,
            Some(_) => Security::Unsupported,
            // A security element that cannot be read is no reason to call the network open.
            None if element.is_some() || private || names_old_security(elements) => {
                Security::Unsupported
            }
            None => Security::Open,
        };
        let mut rsn_element = Vec::new();
        if let Some(element) = element {
            debug_assert!(element.whole.len() <= SECURITY_ELEMENT_MAX);
            rsn_element.extend_from_slice(element.whole);
        }
        Some(Row {
            addr,
            name,
            channel: tuned,
            signal,
            security,
            rsn,
            rsn_element,
            country: Country::announced(elements),
            limit: announced_limit(elements, operation.primary),
            capability: beacon.capability,
            interval: beacon.interval,
            capabilities: Capabilities::read(elements),
            operation,
            heard: now,
        })
    }
}

/// A network as the user sees it: a name and a kind of security, however many access points carry
/// it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Network {
    pub name: Name,
    pub security: Security,
    /// Its strongest access point's.
    pub signal: i8,
    pub channel: Channel,
    pub addr: Addr,
}

/// The access points heard, in no order.
#[derive(Clone, Debug, Default)]
pub struct Table {
    rows: Vec<Row>,
}

impl Table {
    #[must_use]
    pub fn new() -> Table {
        Table::default()
    }

    /// Takes a row. A known access point is replaced; its name stays when the new frame hides it.
    /// In a full table the weakest row goes, or the new one when it is the weakest; `keep` stays.
    pub fn insert(&mut self, mut row: Row, keep: Option<Addr>) {
        let known = self.rows.iter_mut().find(|old| old.addr == row.addr);
        if let Some(old) = known {
            if row.name.is_hidden() && !old.name.is_hidden() {
                row.name = old.name;
            }
            // One weak echo does not move the bar: the two are averaged.
            row.signal = ((i16::from(old.signal) + i16::from(row.signal)) / 2) as i8;
            *old = row;
            return;
        }
        if self.rows.len() < ROWS {
            self.rows.push(row);
            return;
        }
        let weakest =
            self.rows.iter_mut().filter(|old| Some(old.addr) != keep).min_by_key(|old| old.signal);
        if let Some(weakest) = weakest.filter(|weakest| weakest.signal < row.signal) {
            *weakest = row;
        }
    }

    /// Drops what was not heard since `since`, but not `keep`.
    pub fn expire(&mut self, since: u64, keep: Option<Addr>) {
        self.rows.retain(|row| row.heard >= since || Some(row.addr) == keep);
    }

    #[must_use]
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    #[must_use]
    pub fn row(&self, addr: Addr) -> Option<&Row> {
        self.rows.iter().find(|row| row.addr == addr)
    }

    /// The access points of one network, the best first.
    #[must_use]
    pub fn candidates(&self, name: &Name, security: Security) -> Vec<&Row> {
        let mut found: Vec<&Row> =
            self.rows.iter().filter(|row| row.name == *name && row.security == security).collect();
        found.sort_by_key(|row| core::cmp::Reverse(row.preference()));
        found
    }

    /// The networks, the strongest first; those that hide their name are left out.
    #[must_use]
    pub fn networks(&self) -> Vec<Network> {
        let mut networks: Vec<Network> = Vec::new();
        for row in self.rows.iter().filter(|row| !row.name.is_hidden()) {
            let network = Network {
                name: row.name,
                security: row.security,
                signal: row.signal,
                channel: row.channel,
                addr: row.addr,
            };
            let same = networks
                .iter_mut()
                .find(|other| other.name == row.name && other.security == row.security);
            match same {
                Some(other) if other.signal >= row.signal => {}
                Some(other) => *other = network,
                None => networks.push(network),
            }
        }
        networks.sort_by(|a, b| b.signal.cmp(&a.signal).then_with(|| a.name.cmp(&b.name)));
        networks
    }
}

impl Row {
    /// What a join prefers: 5 GHz counts as 12 decibels, because its channels are wider and
    /// emptier; below -72 dBm that is no longer true.
    #[must_use]
    pub fn preference(&self) -> i16 {
        let bonus = match self.channel.band() {
            crate::regulatory::Band::Five if self.signal >= -72 => 12,
            _ => 0,
        };
        i16::from(self.signal) + bonus
    }
}

/// One stop of a scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stop {
    pub channel: Channel,
    /// Milliseconds on it.
    pub stay: u16,
    /// Ask with a probe request, or only listen.
    pub ask: bool,
}

/// Milliseconds on a channel where the station asks: answers come within a few.
const STAY_ASKING: u16 = 40;
/// Milliseconds where it only listens: a little more than the usual beacon interval of 102.4.
const STAY_LISTENING: u16 = 120;

/// The stops of a scan over every channel the radio may tune to. Where the rules forbid asking it
/// only listens (RFC-0136, "Rules of the radio"), and everywhere if the radio does not ask (`asks`).
#[must_use]
pub fn plan(gate: &Gate, asks: bool) -> Vec<Stop> {
    Channel::all()
        .filter(|channel| channel.number() != 14 && gate.listen(Span::narrow(*channel)))
        .map(|channel| {
            let ask = asks && gate.may_ask(channel);
            Stop { channel, stay: if ask { STAY_ASKING } else { STAY_LISTENING }, ask }
        })
        .collect()
}
