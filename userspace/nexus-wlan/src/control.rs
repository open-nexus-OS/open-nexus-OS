// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: which network the radio is on (RFC-0136): what the user wants and the networks in
//! reach become commands to the radio, and what became of them becomes the state record the
//! surfaces read. Every WiFi driver links this part, one whose chip joins by itself links only
//! this. No secret passes through here: the driver hands a network's key straight to the join.
//! After a loss it looks for the network where it stood, every few seconds for a bounded time,
//! beside the scan of everything at its growing gap ("The look"). Only a network heard in the scan
//! or look that just ended is chosen. One the user names and nobody heard is looked for first: the
//! connection there is stays until it was found ("The named network").
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0249 P1, P4)
//! TEST_COVERAGE: tests/control/

use alloc::vec::Vec;

use crate::addr::{Addr, Name};
use crate::record::{Failure, Record};
use crate::regulatory::Band;
use crate::scan::{Network, Security};

/// The record the surfaces read.
mod shown;

/// Networks the user may have saved.
pub const KNOWN_MAX: usize = 32;

const SECOND: u64 = 1_000_000_000;
/// The gap between two scans of its own while nothing is joined: doubled up to the longest.
const GAP_FIRST: u64 = 5 * SECOND;
const GAP_LONGEST: u64 = 80 * SECOND;
/// After a loss: the gap between two looks, and how long they go on.
const LOOK_GAP: u64 = 3 * SECOND;
const LOOK_FOR: u64 = 600 * SECOND;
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
    /// Listen where the network that was lost stood; its end is said as a scan's.
    Look,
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
    /// It was joined and is no more. `look`: the radio knows a channel it stood on.
    Lost {
        look: bool,
    },
}

/// A scan was refused: one runs, or the last one was a moment ago.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Busy;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Off,
    Idle {
        scan_at: u64,
    },
    /// A look runs. `scan_at`: when the scan of everything is due, which a look does not move;
    /// `None` = the first look of a loss, the scan follows it at once.
    Looking {
        scan_at: Option<u64>,
    },
    Scanning,
    Secret {
        id: u8,
        until: u64,
    },
    Joining {
        id: u8,
    },
    Joined {
        id: u8,
        band: Band,
        scanning: bool,
    },
}

/// The looks for a network that was lost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Looks {
    id: u8,
    /// No look begins after this.
    until: u64,
    next: u64,
}

/// The one mind about the radio.
#[derive(Debug)]
pub struct Control {
    phase: Phase,
    profiles: Vec<Profile>,
    want: Want,
    networks: Vec<Network>,
    /// When the scan or look that last ended began, or the connection was lost: what was last
    /// heard before is in the list and is not chosen.
    since: u64,
    looks: Option<Looks>,
    /// The user named a network that was not heard: the scan that runs says whether it is in reach.
    seeks: bool,
    /// The looks ran out of time and nobody was told yet.
    over: bool,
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
            since: 0,
            looks: None,
            seeks: false,
            over: false,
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
        self.seeks &= radio && !wished;
        // Another wish, or the lost network changed or forgotten: nothing is looked for any more.
        let find = |list: &[Profile], id| list.iter().find(|profile| profile.id == id).copied();
        let kept = |looks: &Looks| find(&old, looks.id) == find(&self.profiles, looks.id);
        self.looks = self.looks.filter(|looks| radio && !wished && kept(looks));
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
                self.scan(now, out);
            }
            (true, phase) => {
                if let Some(id) = self.current() {
                    let same = |list: &[Profile]| list.iter().find(|p| p.id == id).copied();
                    let moved = same(&old) != same(&self.profiles);
                    let other = matches!(want, Want::Network(wish) if wish != id);
                    if moved {
                        out.push(Command::Leave);
                        self.look_again(now, out);
                    } else if wished && other {
                        self.go_to_the_named(now, out);
                    }
                } else if matches!(phase, Phase::Idle { .. } | Phase::Looking { .. }) {
                    self.look_again(now, out);
                }
            }
        }
    }

    /// The user asks for the same once more: a network that was refused is worth another try, and one
    /// that stands in for the wished one gives way to it once that is heard.
    pub fn again(&mut self, now: u64, out: &mut Vec<Command>) {
        self.refused.clear();
        self.failed.clear();
        match (self.current(), self.want) {
            (Some(id), Want::Network(wish)) if wish != id => self.go_to_the_named(now, out),
            (None, _) if matches!(self.phase, Phase::Idle { .. } | Phase::Looking { .. }) => {
                self.look_again(now, out);
            }
            _ => {}
        }
    }

    /// The user asks what is in reach.
    pub fn user_scan(&mut self, now: u64, out: &mut Vec<Command>) -> Result<(), Busy> {
        if self.user_scan.is_some_and(|last| now < last.saturating_add(USER_GAP)) {
            return Err(Busy);
        }
        match &mut self.phase {
            // A look gives way to the scan of everything.
            Phase::Idle { .. } | Phase::Looking { .. } => self.scan(now, out),
            Phase::Joined { scanning, .. } if !*scanning => {
                *scanning = true;
                self.since = now;
                out.push(Command::Scan);
            }
            _ => return Err(Busy),
        }
        self.user_scan = Some(now);
        self.refused.clear();
        Ok(())
    }

    /// A scan or a look is over. `networks`: everything the radio still has in its table.
    pub fn scanned(&mut self, networks: Vec<Network>, now: u64, out: &mut Vec<Command>) {
        if self.phase == Phase::Off {
            // The end of a scan that was stopped with the radio.
            return;
        }
        self.networks = networks;
        match self.phase {
            Phase::Joined { id, band, .. } => {
                self.phase = Phase::Joined { id, band, scanning: false };
                if core::mem::take(&mut self.seeks) {
                    match self.wished() {
                        Some(profile) => {
                            out.push(Command::Leave);
                            self.failed.clear();
                            self.begin(profile, now, out);
                        }
                        None => self.said_not_in_reach(),
                    }
                }
            }
            // Nothing is judged anew: a network that failed since the last scan stays passed over.
            Phase::Looking { scan_at } => match (self.pick(), scan_at) {
                (Some(profile), _) => self.begin(profile, now, out),
                (None, None) => self.scan(now, out),
                (None, Some(scan_at)) => self.idle(scan_at, now),
            },
            Phase::Scanning => {
                self.failed.clear();
                // A wrong key stays wrong; every other failure is judged anew from this scan.
                if self.failure != Failure::WrongKey || self.refused.is_empty() {
                    self.failure = Failure::None;
                }
                if core::mem::take(&mut self.seeks) {
                    self.said_not_in_reach();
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
                self.looks = None;
                // Back on another network the failure of the one the user asked for stays said.
                if self.want == Want::Auto || self.want == Want::Network(id) {
                    self.failure = Failure::None;
                }
                self.gap = GAP_FIRST;
            }
            Outcome::Failed(failure) => self.give_up(id, failure, now, out),
            Outcome::Lost { look } => {
                self.gap = GAP_FIRST;
                self.since = now;
                if !look {
                    return self.scan(now, out);
                }
                let until = now.saturating_add(LOOK_FOR);
                self.looks = Some(Looks { id, until, next: now });
                self.look(None, now, out);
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

    /// Once after the looks for a lost network ran out of time.
    pub fn looks_over(&mut self) -> bool {
        core::mem::take(&mut self.over)
    }

    #[must_use]
    pub fn next_deadline(&self) -> Option<u64> {
        match self.phase {
            Phase::Idle { scan_at } => {
                Some(self.looks.map_or(scan_at, |looks| scan_at.min(looks.next)))
            }
            Phase::Secret { until, .. } => Some(until),
            _ => None,
        }
    }

    pub fn tick(&mut self, now: u64, out: &mut Vec<Command>) {
        match self.phase {
            Phase::Idle { scan_at } if scan_at <= now => self.scan(now, out),
            Phase::Idle { scan_at } if self.looks.is_some_and(|looks| looks.next <= now) => {
                self.look(Some(scan_at), now, out);
            }
            Phase::Secret { id, until } if until <= now => {
                self.give_up(id, Failure::Timeout, now, out);
            }
            _ => {}
        }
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

    fn scan(&mut self, now: u64, out: &mut Vec<Command>) {
        self.phase = Phase::Scanning;
        self.since = now;
        out.push(Command::Scan);
    }

    fn look(&mut self, scan_at: Option<u64>, now: u64, out: &mut Vec<Command>) {
        self.phase = Phase::Looking { scan_at };
        self.since = now;
        out.push(Command::Look);
    }

    /// Nothing to join: the scan of everything at `scan_at`, and the next look if there are any.
    fn idle(&mut self, scan_at: u64, now: u64) {
        self.phase = Phase::Idle { scan_at };
        let Some(looks) = &mut self.looks else { return };
        looks.next = now.saturating_add(LOOK_GAP);
        if looks.next > looks.until {
            self.looks = None;
            self.over = true;
        }
    }

    /// Nothing is joined and the wish changed: what the last scan heard is tried first, then a new
    /// scan. A named network that was not heard is not passed over for one that was: the scan first.
    fn look_again(&mut self, now: u64, out: &mut Vec<Command>) {
        self.gap = GAP_FIRST;
        self.failed.clear();
        self.failure = Failure::None;
        self.seeks = self.unheard();
        if !self.seeks {
            self.choose(now, out);
        }
        if self.seeks || matches!(self.phase, Phase::Idle { .. }) {
            self.scan(now, out);
        }
    }

    /// The user named another network than the one in use. One that was heard is gone to at once.
    /// For any other the connection stays, and a scan says whether it is in reach; an attempt that
    /// is under way is not worth keeping.
    fn go_to_the_named(&mut self, now: u64, out: &mut Vec<Command>) {
        self.failed.clear();
        let (heard, unheard) = (self.wished().is_some(), self.unheard());
        match &mut self.phase {
            // It is no network of the user's: there is nothing to look for.
            Phase::Joined { .. } if !heard && !unheard => {}
            Phase::Joined { scanning, .. } if unheard => {
                self.failure = Failure::None;
                self.seeks = true;
                if !core::mem::replace(scanning, true) {
                    self.since = now;
                    out.push(Command::Scan);
                }
            }
            _ => {
                out.push(Command::Leave);
                self.look_again(now, out);
            }
        }
    }

    /// The scan for a named network is over.
    fn said_not_in_reach(&mut self) {
        if self.unheard() {
            self.failure = Failure::NotInReach;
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

    /// What was heard of a saved network in the scan or look that just ended.
    fn heard(&self, profile: &Profile) -> Option<i8> {
        let fresh = |network: &&Network| network.heard >= self.since;
        let mut heard = self.networks.iter().filter(fresh);
        heard.find(|network| same_network(profile, network)).map(|network| network.signal)
    }

    /// Nothing speaks against another try.
    fn open(&self, profile: &Profile) -> bool {
        !self.refused.contains(&profile.id) && !self.failed.contains(&profile.id)
    }

    /// The network the user named, if it was heard and is worth a try.
    fn wished(&self) -> Option<Profile> {
        let Want::Network(id) = self.want else { return None };
        self.profile(id).filter(|profile| self.open(profile) && self.heard(profile).is_some())
    }

    /// The user named a network of theirs, and it was not heard.
    fn unheard(&self) -> bool {
        let Want::Network(id) = self.want else { return false };
        self.profile(id).is_some_and(|profile| self.heard(&profile).is_none())
    }

    /// The network to try next: the wished one, else the strongest that joins by itself.
    fn pick(&self) -> Option<Profile> {
        let strongest = || {
            self.profiles
                .iter()
                .filter(|profile| self.open(profile))
                // An open network is joined only when the user names it.
                .filter(|profile| profile.auto && profile.security != Security::Open)
                .filter_map(|profile| self.heard(profile).map(|signal| (signal, *profile)))
                .max_by_key(|(signal, _)| *signal)
                .map(|(_, profile)| profile)
        };
        self.wished().or_else(strongest)
    }

    fn begin(&mut self, profile: Profile, now: u64, out: &mut Vec<Command>) {
        if profile.security == Security::Open {
            self.phase = Phase::Joining { id: profile.id };
            out.push(Command::Join(profile));
        } else {
            self.phase = Phase::Secret { id: profile.id, until: now.saturating_add(SECRET_WAIT) };
            out.push(Command::AskSecret(profile.id));
        }
    }

    /// The next network to try, or none: then the next scan is set.
    fn choose(&mut self, now: u64, out: &mut Vec<Command>) {
        if let Some(profile) = self.pick() {
            return self.begin(profile, now, out);
        }
        if self.failure == Failure::None {
            self.said_not_in_reach();
        }
        self.idle(now.saturating_add(self.gap), now);
        self.gap = (self.gap * 2).min(GAP_LONGEST);
    }
}

fn same_network(profile: &Profile, network: &Network) -> bool {
    profile.name == network.name && network.fits(profile.security)
}
