// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: which network the radio is on (RFC-0136): what the user wants and the networks in
//! reach become commands to the radio, and what became of them becomes the state record the
//! surfaces read. Every WiFi driver links this part, one whose chip joins by itself links only
//! this. No secret passes through here: the driver hands a network's key straight to the join.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0249 P1)
//! TEST_COVERAGE: tests/control.rs

use alloc::vec::Vec;

use crate::addr::{Addr, Name};
use crate::record::{Failure, Radio, Record, Seen, State, SEEN_MAX};
use crate::regulatory::Band;
use crate::scan::{Network, Security};

/// Networks the user may have saved.
pub const KNOWN_MAX: usize = 32;

const SECOND: u64 = 1_000_000_000;
/// The gap between two scans of its own while nothing is joined: doubled up to the longest.
const GAP_FIRST: u64 = 5 * SECOND;
const GAP_LONGEST: u64 = 80 * SECOND;
/// The least time between two scans the user asks for.
const USER_GAP: u64 = 5 * SECOND;
/// How long the vault may take to hand out a key.
const SECRET_WAIT: u64 = 3 * SECOND;
/// Decibels the signal moves before the record says so.
const SIGNAL_STEP: u8 = 4;

/// A network the user saved, without its secret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile {
    pub id: u8,
    pub name: Name,
    pub security: Security,
    /// Join it unasked when it is in reach.
    pub auto: bool,
    /// The station's address in this network.
    pub address: Addr,
    /// Where its key is: the vault's item (RFC-0138), 0 = it has none. Another item is another key,
    /// so a network whose key was wrong is tried again once this changes.
    pub item: u32,
}

/// Which network the user wants.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Want {
    #[default]
    Auto,
    /// This one when it is in reach, else as `Auto`.
    Network(u8),
}

/// What the driver is to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    RadioOn,
    /// Leave, wipe every key, stop the radio.
    RadioOff,
    Scan,
    /// Ask the vault for this network's key, then say [`Control::secret`].
    AskSecret(u8),
    /// Join it, with the key just received.
    Join(Profile),
    Leave,
}

/// How an attempt or a connection ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Joined {
        band: Band,
        signal: i8,
    },
    Failed(Failure),
    /// It was joined and is no more.
    Lost,
}

/// A scan was refused: one runs, or the last one was a moment ago.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Busy;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Off,
    Idle { scan_at: u64 },
    Scanning,
    Secret { id: u8, until: u64 },
    Joining { id: u8 },
    Joined { id: u8, band: Band, scanning: bool },
}

/// The one mind about the radio.
#[derive(Debug)]
pub struct Control {
    phase: Phase,
    profiles: Vec<Profile>,
    want: Want,
    networks: Vec<Network>,
    /// Networks whose key was wrong: not tried again until the user changes something.
    refused: Vec<u8>,
    /// Networks that failed since the last scan.
    failed: Vec<u8>,
    failure: Failure,
    signal: i8,
    gap: u64,
    user_scan: Option<u64>,
    shown: Record,
}

impl Default for Control {
    fn default() -> Self {
        Control::new()
    }
}

impl Control {
    #[must_use]
    pub fn new() -> Control {
        Control {
            phase: Phase::Off,
            profiles: Vec::new(),
            want: Want::Auto,
            networks: Vec::new(),
            refused: Vec::new(),
            failed: Vec::new(),
            failure: Failure::None,
            signal: 0,
            gap: GAP_FIRST,
            user_scan: None,
            shown: Record::default(),
        }
    }

    /// The user's settings, whole, at the start and after every change of them.
    pub fn wish(
        &mut self,
        radio: bool,
        profiles: &[Profile],
        want: Want,
        now: u64,
        out: &mut Vec<Command>,
    ) {
        let profiles = profiles.get(..profiles.len().min(KNOWN_MAX)).unwrap_or(&[]);
        // A changed or new record, or another wish, is the user's word that it is worth a try.
        let old = core::mem::replace(&mut self.profiles, profiles.to_vec());
        self.refused.retain(|id| {
            let find = |list: &[Profile]| list.iter().find(|profile| profile.id == *id).copied();
            want == self.want && find(&old) == find(&self.profiles)
        });
        let wished = want != self.want;
        self.want = want;
        match (radio, self.phase) {
            (false, Phase::Off) => {}
            (false, _) => {
                self.phase = Phase::Off;
                self.networks.clear();
                self.failed.clear();
                self.failure = Failure::None;
                out.push(Command::RadioOff);
            }
            (true, Phase::Off) => {
                out.push(Command::RadioOn);
                self.gap = GAP_FIRST;
                self.scan(out);
            }
            (true, phase) => {
                if let Some(id) = self.current() {
                    let same = |list: &[Profile]| list.iter().find(|p| p.id == id).copied();
                    let moved = same(&old) != same(&self.profiles);
                    let other = matches!(want, Want::Network(wish) if wish != id);
                    if moved || (wished && other) {
                        out.push(Command::Leave);
                        self.look_again(now, out);
                    }
                } else if matches!(phase, Phase::Idle { .. }) {
                    self.look_again(now, out);
                }
            }
        }
    }

    /// The user asks for the same once more: a network that was refused is worth another try, and one
    /// that stands in for the wished one gives way to it.
    pub fn again(&mut self, now: u64, out: &mut Vec<Command>) {
        self.refused.clear();
        self.failed.clear();
        match (self.current(), self.want) {
            (Some(id), Want::Network(wish)) if wish != id => {
                out.push(Command::Leave);
                self.look_again(now, out);
            }
            (None, _) if matches!(self.phase, Phase::Idle { .. }) => self.look_again(now, out),
            _ => {}
        }
    }

    /// The user asks what is in reach.
    pub fn user_scan(&mut self, now: u64, out: &mut Vec<Command>) -> Result<(), Busy> {
        if self.user_scan.is_some_and(|last| now < last.saturating_add(USER_GAP)) {
            return Err(Busy);
        }
        match &mut self.phase {
            Phase::Idle { .. } => self.scan(out),
            Phase::Joined { scanning, .. } if !*scanning => {
                *scanning = true;
                out.push(Command::Scan);
            }
            _ => return Err(Busy),
        }
        self.user_scan = Some(now);
        self.refused.clear();
        Ok(())
    }

    /// A scan is over.
    pub fn scanned(&mut self, networks: Vec<Network>, now: u64, out: &mut Vec<Command>) {
        if self.phase == Phase::Off {
            // The end of a scan that was stopped with the radio.
            return;
        }
        self.networks = networks;
        match &mut self.phase {
            Phase::Joined { scanning, .. } => *scanning = false,
            Phase::Scanning => {
                self.failed.clear();
                // A wrong key stays wrong; every other failure is judged anew from this scan.
                if self.failure != Failure::WrongKey || self.refused.is_empty() {
                    self.failure = Failure::None;
                }
                self.choose(now, out);
            }
            _ => {}
        }
    }

    /// The vault answered for network `id`: the driver holds its key, or there is none.
    pub fn secret(&mut self, id: u8, given: bool, now: u64, out: &mut Vec<Command>) {
        let Phase::Secret { id: asked, .. } = self.phase else { return };
        if asked != id {
            return;
        }
        match self.profile(id).filter(|_| given) {
            Some(profile) => {
                self.phase = Phase::Joining { id };
                out.push(Command::Join(profile));
            }
            None => self.give_up(id, Failure::Refused, now, out),
        }
    }

    /// What became of the join, or of the connection.
    pub fn outcome(&mut self, outcome: Outcome, now: u64, out: &mut Vec<Command>) {
        let Some(id) = self.current() else { return };
        match outcome {
            Outcome::Joined { band, signal } => {
                self.phase = Phase::Joined { id, band, scanning: false };
                self.signal = signal;
                // Back on another network the failure of the one the user asked for stays said.
                if self.want == Want::Auto || self.want == Want::Network(id) {
                    self.failure = Failure::None;
                }
                self.gap = GAP_FIRST;
            }
            Outcome::Failed(failure) => self.give_up(id, failure, now, out),
            Outcome::Lost => {
                self.gap = GAP_FIRST;
                self.scan(out);
            }
        }
    }

    /// The signal of the network in use; `true` = it moved by enough to say so.
    pub fn signal(&mut self, signal: i8) -> bool {
        let moved = self.signal.abs_diff(signal) >= SIGNAL_STEP;
        if moved {
            self.signal = signal;
        }
        moved
    }

    /// The network whose key is awaited; for any other a driver keeps none.
    #[must_use]
    pub fn awaits(&self) -> Option<u8> {
        match self.phase {
            Phase::Secret { id, .. } => Some(id),
            _ => None,
        }
    }

    /// The networks the user saved, as last told.
    #[must_use]
    pub fn profiles(&self) -> &[Profile] {
        &self.profiles
    }

    #[must_use]
    pub fn next_deadline(&self) -> Option<u64> {
        match self.phase {
            Phase::Idle { scan_at } => Some(scan_at),
            Phase::Secret { until, .. } => Some(until),
            _ => None,
        }
    }

    pub fn tick(&mut self, now: u64, out: &mut Vec<Command>) {
        match self.phase {
            Phase::Idle { scan_at } if scan_at <= now => self.scan(out),
            Phase::Secret { id, until } if until <= now => {
                self.give_up(id, Failure::Timeout, now, out);
            }
            _ => {}
        }
    }

    /// The state record; its generation is one higher when anything in it changed.
    pub fn record(&mut self) -> &Record {
        let joined = match self.phase {
            Phase::Joined { id, .. } => self.profile(id),
            _ => None,
        };
        let mut record = Record {
            radio: if self.phase == Phase::Off { Radio::Off } else { Radio::On },
            state: match self.phase {
                Phase::Off => State::Idle,
                Phase::Idle { .. } if self.failure != Failure::None => State::Failed,
                Phase::Idle { .. } => State::Idle,
                Phase::Scanning => State::Scanning,
                Phase::Secret { .. } | Phase::Joining { .. } => State::Joining,
                Phase::Joined { .. } => State::Joined,
            },
            error: self.failure,
            band: match self.phase {
                Phase::Joined { band, .. } => Some(band),
                _ => None,
            },
            signal: if joined.is_some() { self.signal } else { 0 },
            joined: None,
            generation: self.shown.generation,
            networks: Vec::new(),
        };
        for network in self.networks.iter().take(SEEN_MAX) {
            let known = self.profiles.iter().find(|p| same_network(p, network));
            let here = joined.is_some_and(|profile| same_network(&profile, network));
            if here {
                record.joined = Some(record.networks.len() as u8);
            }
            record.networks.push(Seen {
                name: network.name,
                signal: if here { self.signal } else { network.signal },
                security: network.security,
                known: known.is_some(),
                joined: here,
                auto: known.is_some_and(|profile| profile.auto),
                five: network.channel.band() == Band::Five,
            });
        }
        if record != self.shown {
            record.generation = record.generation.wrapping_add(1);
            self.shown = record;
        }
        &self.shown
    }

    /// The network an attempt or a connection is about.
    fn current(&self) -> Option<u8> {
        match self.phase {
            Phase::Secret { id, .. } | Phase::Joining { id } | Phase::Joined { id, .. } => Some(id),
            _ => None,
        }
    }

    fn profile(&self, id: u8) -> Option<Profile> {
        self.profiles.iter().find(|profile| profile.id == id).copied()
    }

    fn scan(&mut self, out: &mut Vec<Command>) {
        self.phase = Phase::Scanning;
        out.push(Command::Scan);
    }

    /// The wish changed: what the last scan heard is tried first, then a new scan.
    fn look_again(&mut self, now: u64, out: &mut Vec<Command>) {
        self.gap = GAP_FIRST;
        self.failed.clear();
        self.failure = Failure::None;
        self.choose(now, out);
        if let Phase::Idle { .. } = self.phase {
            self.scan(out);
        }
    }

    fn give_up(&mut self, id: u8, failure: Failure, now: u64, out: &mut Vec<Command>) {
        self.failure = failure;
        self.failed.push(id);
        if failure == Failure::WrongKey {
            self.refused.push(id);
        }
        self.choose(now, out);
    }

    /// The next network to try, or none: then the next scan is set.
    fn choose(&mut self, now: u64, out: &mut Vec<Command>) {
        let open = |profile: &&Profile| {
            !self.refused.contains(&profile.id) && !self.failed.contains(&profile.id)
        };
        let signal = |profile: &Profile| {
            let heard = self.networks.iter().find(|network| same_network(profile, network));
            heard.map(|network| network.signal)
        };
        let wished = match self.want {
            Want::Network(id) => self.profile(id).filter(|p| open(&p) && signal(p).is_some()),
            Want::Auto => None,
        };
        let strongest = || {
            self.profiles
                .iter()
                .filter(open)
                // An open network is joined only when the user names it.
                .filter(|profile| profile.auto && profile.security != Security::Open)
                .filter_map(|profile| signal(profile).map(|signal| (signal, *profile)))
                .max_by_key(|(signal, _)| *signal)
                .map(|(_, profile)| profile)
        };
        match wished.or_else(strongest) {
            Some(profile) if profile.security == Security::Open => {
                self.phase = Phase::Joining { id: profile.id };
                out.push(Command::Join(profile));
            }
            Some(profile) => {
                self.phase =
                    Phase::Secret { id: profile.id, until: now.saturating_add(SECRET_WAIT) };
                out.push(Command::AskSecret(profile.id));
            }
            None => {
                let missing = |id| self.profile(id).is_some_and(|p| signal(&p).is_none());
                if self.failure == Failure::None
                    && matches!(self.want, Want::Network(id) if missing(id))
                {
                    self.failure = Failure::NotInReach;
                }
                self.phase = Phase::Idle { scan_at: now.saturating_add(self.gap) };
                self.gap = (self.gap * 2).min(GAP_LONGEST);
            }
        }
    }
}

fn same_network(profile: &Profile, network: &Network) -> bool {
    profile.name == network.name && profile.security == network.security
}
