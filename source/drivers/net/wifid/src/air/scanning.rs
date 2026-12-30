// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The scan as the radio's owner sees it: the stops the firmware was given, where it says it is,
//! and whether the station's frames may go. In a network the firmware comes back to the network's
//! channel between two others; the host hands it frames only while it knows the radio is there.
//!
//! INVARIANTS:
//! - Known to be at home = the firmware said that it entered a stop this driver gave as one at
//!   home, it did not say since that it left, and the stay is not nearly over. Everything else is
//!   away: a stop nobody gave, the time between two commands, a scan told to end.
//! - A plan longer than one command is given piece by piece, in its order; the radio is not tuned
//!   in between, the firmware waits on the network's channel.
//! - The link comes first: what changes the channel, the partner or the keys ends the scan, and
//!   waits in its order until the firmware said that it is over.
//! - A scan that never ends has a deadline over all of its commands.

use alloc::vec::Vec;

use nexus_wlan::regulatory::{Gate, Span};
use nexus_wlan::station::{Action, Slot};
use wlan_chip::bus::{Bus, Io};
use wlan_chip::channel::Commands;
use wlan_chip::radio::Tuned;
use wlan_chip::scan::{self, Step, Stop, STOPS_MAX};
use wlan_chip::Error;

use super::{setting, Air, MILLISECOND};

/// Beside its stay a stop costs the change of the channel; the firmware has this much, and a while
/// in all, before a scan counts as lost. Measured on the stock system: 7 ms a stop.
const CHANGE: u64 = 40 * MILLISECOND;
const PATIENCE: u64 = 2_000 * MILLISECOND;
/// Nothing is handed over this long before a stay at home ends: what the bus still carries then
/// reaches the chip while the radio is there.
const BEFORE_IT_LEAVES: u64 = 10 * MILLISECOND;

/// A scan that runs.
pub(super) struct Scan {
    pub(super) until_ns: u64,
    /// The channel of the stop it said last that it entered.
    pub(super) channel: Option<u8>,
    /// Stops away from home it entered.
    entered: usize,
    /// Every stop of the plan, in its order.
    stops: Vec<Stop>,
    /// The first stop the firmware did not speak of yet, and the first it was not given yet.
    next: usize,
    given: usize,
    /// The network's channel, as the firmware was told it.
    network: Option<Tuned>,
    /// The radio is at home, and until when frames may be handed over.
    home_until: Option<u64>,
    /// The firmware has a word of its own for a stop at home: its word for every stop then means
    /// one away from it.
    names_home: bool,
    /// It was told to end.
    stopping: bool,
    /// Stops at home it entered, since when it is away from there, and the longest it was.
    stays: usize,
    away_since: Option<u64>,
    away_ns: u64,
}

impl Scan {
    /// The radio is known to be on the network's channel, and stays for a while.
    pub(super) fn at_home(&self, now: u64) -> bool {
        self.home_until.is_some_and(|until| now < until)
    }

    fn step(&mut self, step: Step, now: u64) {
        self.home_until = None;
        let since = *self.away_since.get_or_insert(now);
        let Step::Entered { channel, home } = step else { return };
        self.channel = Some(channel);
        self.names_home |= home;
        // The stop it speaks of: the next one on this channel it was given. Its other word for a
        // stop at home names no other, and its word for every stop names one at home only as long
        // as it has not shown that it has another.
        let (from, names_home) = (self.next.min(self.given), self.names_home);
        let fits = |stop: &Stop| {
            stop.channel == channel && if home { stop.home } else { !(stop.home && names_home) }
        };
        let Some(at) = self.stops[from..self.given].iter().position(fits) else { return };
        let stop = self.stops[from + at];
        self.next = from + at + 1;
        if stop.home {
            let stay = u64::from(stop.stay_ms) * MILLISECOND;
            self.home_until = Some(now + stay.saturating_sub(BEFORE_IT_LEAVES));
            self.away_since = None;
            self.away_ns = self.away_ns.max(now.saturating_sub(since));
            self.stays += 1;
        } else {
            self.entered += 1;
        }
    }
}

/// What does not wait for a scan: the scan is ended for it.
pub(super) fn comes_first(action: &Action) -> bool {
    let pair = matches!(action, Action::Install { slot: Slot::Pair, .. });
    let link = matches!(action, Action::Tune { .. } | Action::Partner(_) | Action::RemoveKeys);
    // A goodbye: an access point that never heard it keeps the station, and asks it at its return.
    let leaves = matches!(action, Action::Send { frame, .. } if says_goodbye(frame));
    // A key frame is answered within the access point's patience, and from its channel.
    pair || link || leaves || matches!(action, Action::SendKey { .. })
}

/// A management frame that ends an association or an authentication.
fn says_goodbye(frame: &[u8]) -> bool {
    const DISASSOCIATION: u8 = 10 << 4;
    const DEAUTHENTICATION: u8 = 12 << 4;
    matches!(frame.first(), Some(&(DISASSOCIATION | DEAUTHENTICATION)))
}

impl Air {
    /// The firmware says where its scan is.
    pub(super) fn step(&mut self, step: Step, now: u64) {
        let Some(scan) = &mut self.scan else { return };
        scan.step(step, now);
        if let Step::Over(well) = step {
            self.over = Some(well);
        }
    }

    /// The network's channel as the chip counts, if the plan comes back to it.
    fn home(&self, plan: &[nexus_wlan::scan::Stop]) -> Option<Tuned> {
        let (span, limit) = self.span?;
        let (tuned, _) = setting(&self.gate, span, limit)?;
        let there =
            |stop: &nexus_wlan::scan::Stop| stop.home && stop.channel.number() == tuned.primary();
        plan.iter().any(there).then_some(tuned)
    }

    pub(super) fn begin_scan<B: Bus>(
        &mut self,
        io: &mut Io<B>,
        commands: &mut Commands,
        plan: &[nexus_wlan::scan::Stop],
        now: u64,
    ) -> Result<(), Error> {
        let network = self.home(plan);
        let stops = stops(&self.gate, plan, network);
        let stay = |stop: &Stop| u64::from(stop.stay_ms) * MILLISECOND + CHANGE;
        let pieces = stops.len().div_ceil(STOPS_MAX).max(1) as u64;
        let until_ns = now + stops.iter().map(stay).sum::<u64>() + pieces * PATIENCE;
        let none = stops.is_empty();
        self.scan = Some(Scan {
            until_ns,
            channel: None,
            entered: 0,
            stops,
            next: 0,
            given: 0,
            network,
            home_until: None,
            names_home: false,
            stopping: false,
            stays: 0,
            away_since: Some(now),
            away_ns: 0,
        });
        if none {
            self.over = Some(false);
            return Ok(());
        }
        self.leaves(io)?;
        if network.is_some() {
            // The firmware's change of the channel ends the control of the power.
            self.radio.hold_power(io)?;
        }
        self.give(io, commands)
    }

    /// The firmware gets the next stops of the plan, as many as one command holds.
    fn give<B: Bus>(&mut self, io: &mut Io<B>, commands: &mut Commands) -> Result<(), Error> {
        let Some(scan) = &mut self.scan else { return Ok(()) };
        let (sent, later) = scan::begin(io, commands, &scan.stops[scan.given..], scan.network)?;
        let later = later.len();
        scan.next = scan.given;
        scan.given = scan.stops.len() - later;
        scan.home_until = None;
        self.asked = Some(sent);
        Ok(())
    }

    /// The firmware said that its scan is over: the plan goes on if it has more stops, and if not,
    /// the radio is the network's again.
    pub(super) fn scan_over<B: Bus>(
        &mut self,
        io: &mut Io<B>,
        commands: &mut Commands,
        well: bool,
        now: u64,
    ) -> Result<(), Error> {
        let more = |scan: &Scan| well && !scan.stopping && scan.given < scan.stops.len();
        // With something waiting that comes first, the plan's other stops are not begun.
        let link_waits = self.actions.iter().any(comes_first);
        if !link_waits && self.scan.as_ref().is_some_and(more) {
            return self.give(io, commands);
        }
        let scan = self.scan.take();
        scan::end(io, scan.as_ref().and_then(|scan| scan.network))?;
        self.radio.moved();
        self.tune(io, commands)?;
        if let Some(scan) = scan.as_ref().filter(|scan| scan.network.is_some()) {
            // What the connection had of the scan: without a stay no frame went while it ran.
            let planned = scan.stops.iter().filter(|stop| stop.home).count();
            let (stays, named) = (scan.stays, u8::from(scan.names_home));
            let away_ms = scan.away_ns / MILLISECOND;
            self.desk.say(format_args!(
                "scan home (stays={stays} of={planned} named={named} away_ms={away_ms})"
            ));
            // The access point may still think that the station sleeps: it hears that it is here.
            // A goodbye or a key that waits says so by itself.
            if let Some(here) = self.member.here().filter(|_| !link_waits && self.may_send(now)) {
                self.path.send_management(io, here, false)?;
            }
        }
        self.desk.scan_over(scan.map_or(0, |scan| scan.entered), well, now);
        Ok(())
    }

    /// Tells the firmware to end its scan, once; it says when it is over.
    pub(super) fn stop_scan<B: Bus>(
        &mut self,
        io: &mut Io<B>,
        commands: &mut Commands,
        now: u64,
    ) -> Result<(), Error> {
        if self.over.is_some() {
            return Ok(());
        }
        let Some(scan) = self.scan.as_mut().filter(|scan| !scan.stopping) else { return Ok(()) };
        scan.stopping = true;
        scan.home_until = None;
        scan.until_ns = now + PATIENCE;
        self.asked = Some(scan::stop(io, commands, scan.network)?);
        Ok(())
    }
}

/// The stops the chip gets: those the rules in force let it listen on, and of those at home the
/// ones on the channel the network is on.
pub(super) fn stops(
    gate: &Gate,
    plan: &[nexus_wlan::scan::Stop],
    network: Option<Tuned>,
) -> Vec<Stop> {
    let home = network.map(Tuned::primary);
    let allowed = plan.iter().filter(|stop| {
        gate.listen(Span::narrow(stop.channel))
            && (!stop.home || home == Some(stop.channel.number()))
    });
    allowed
        .map(|stop| Stop {
            channel: stop.channel.number(),
            stay_ms: u8::try_from(stop.stay).unwrap_or(u8::MAX),
            home: stop.home,
        })
        .collect()
}
