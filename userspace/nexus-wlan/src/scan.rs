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
use crate::ie::{extension, find, id, names_old_security, offers_hash_to_element, Cipher, Rsn};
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
    /// WPA3 alone, offered the way this station joins it ([`Row::sae`]).
    Sae,
    /// Encrypted in a way this station does not join: TKIP, WEP, enterprise, WPA3 without
    /// hash-to-element.
    Unsupported,
}

impl Security {
    /// Whether a network saved as `self` is the network heard as `heard`, which offers WPA3 the
    /// way this station joins it or not (`sae`). A relation, not equality: a network saved with
    /// WPA2 stays the same network when its access point turns to WPA3 alone, and one saved as
    /// WPA3 is also the network that still offers WPA2 beside it.
    #[must_use]
    pub fn fits(self, heard: Security, sae: bool) -> bool {
        match self {
            Security::Open => heard == Security::Open,
            Security::Passphrase => matches!(heard, Security::Passphrase | Security::Sae),
            Security::Sae => heard == Security::Sae || (heard == Security::Passphrase && sae),
            Security::Unsupported => false,
        }
    }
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
    /// The security extension element as it was sent, whole; empty when it sent none.
    pub extension: Vec<u8>,
    /// WPA3 is offered the way this station joins it: with hash-to-element and protected
    /// management frames, over the cipher it uses.
    pub sae: bool,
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
        let more = extension(elements);
        let ours = |rsn: &Rsn| rsn.ccmp && rsn.group == Cipher::Ccmp;
        let sae = rsn.is_some_and(|rsn| {
            let hashes = more.as_ref().is_some_and(offers_hash_to_element);
            ours(&rsn) && rsn.sae && rsn.protection_capable && hashes
        });
        let security = match rsn {
            Some(rsn) if !ours(&rsn) => Security::Unsupported,
            Some(rsn) if rsn.passphrase || rsn.passphrase_sha256 => Security::Passphrase,
            Some(_) if sae => Security::Sae,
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
            extension: more.map_or(Vec::new(), |element| element.whole.to_vec()),
            sae,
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
    /// One of its access points offers WPA3 the way this station joins it.
    pub sae: bool,
    /// Its strongest access point's.
    pub signal: i8,
    pub channel: Channel,
    pub addr: Addr,
    /// When one of its access points was last heard, in nanoseconds.
    pub heard: u64,
}

impl Network {
    /// Whether a network saved with the kind `saved` is this one ([`Security::fits`]).
    #[must_use]
    pub fn fits(&self, saved: Security) -> bool {
        saved.fits(self.security, self.sae)
    }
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

    /// The access points of the network saved as `name` with the kind `security`
    /// ([`Security::fits`]), the best first.
    #[must_use]
    pub fn candidates(&self, name: &Name, security: Security) -> Vec<&Row> {
        let fits = |row: &&Row| row.name == *name && security.fits(row.security, row.sae);
        let mut found: Vec<&Row> = self.rows.iter().filter(fits).collect();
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
                sae: row.sae,
                signal: row.signal,
                channel: row.channel,
                addr: row.addr,
                heard: row.heard,
            };
            let same = networks
                .iter_mut()
                .find(|other| other.name == row.name && other.security == row.security);
            match same {
                Some(other) if other.signal >= row.signal => {
                    other.sae |= row.sae;
                    other.heard = other.heard.max(row.heard);
                }
                Some(other) => {
                    let (sae, heard) = (other.sae | row.sae, other.heard.max(row.heard));
                    *other = Network { sae, heard, ..network };
                }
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
    /// Back on the channel of the network this station is in: its frames go and come there.
    pub home: bool,
}

/// Milliseconds on a channel where the station asks: answers come within a few.
const STAY_ASKING: u16 = 40;
/// Milliseconds where it only listens: a little more than the usual beacon interval of 102.4.
const STAY_LISTENING: u16 = 120;
/// Milliseconds at home between two other channels: what waited on both sides crosses.
const STAY_HOME: u16 = 45;
/// Milliseconds a radio takes to change its channel, at most.
const CHANGE: u16 = 30;
/// Milliseconds a joined station is away at once, at most: a call or a stream does not break.
pub const AWAY_MAX: u16 = 150;
const _: () = assert!(STAY_ASKING <= STAY_LISTENING && STAY_LISTENING + CHANGE <= AWAY_MAX);

/// The stops of a scan over every channel the radio may tune to. Where the rules forbid asking it
/// only listens (RFC-0136, "Rules of the radio"), and everywhere if the radio does not ask (`asks`).
/// `home` = the channel of the network this station is in: it goes back there behind every other
/// stop, so its connection rests for [`AWAY_MAX`] and not for the whole scan.
#[must_use]
pub fn plan(gate: &Gate, asks: bool, home: Option<Channel>) -> Vec<Stop> {
    let back = home.map(|channel| Stop { channel, stay: STAY_HOME, ask: false, home: true });
    Channel::all()
        .filter(|channel| channel.number() != 14 && gate.listen(Span::narrow(*channel)))
        .flat_map(|channel| {
            let ask = asks && gate.may_ask(channel);
            let stay = if ask { STAY_ASKING } else { STAY_LISTENING };
            [Some(Stop { channel, stay, ask, home: false }), back]
        })
        .flatten()
        .collect()
}
