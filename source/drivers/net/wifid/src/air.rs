// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The radio and the station on it (ADR-0115): what comes from the air goes to the station, what
//! the station wants is carried out on the chip. When to scan is the control's word (RFC-0136):
//! while no network is joined by itself, each time after a longer gap.
//!
//! INVARIANTS:
//! - The rules' last check is here, behind the station's own: no channel outside them reaches the
//!   chip, and no stop of a scan sends.
//! - No line names a network, an address or a byte of a frame: classes and counts.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use nexus_wlan::control::{Command, Control, Want};
use nexus_wlan::regulatory::{Band, Channel, Country, Gate, Span};
use nexus_wlan::station::{self, Action, Event, Outcome, Station};
use wlan_chip::bus::{Bus, Io};
use wlan_chip::channel::Commands;
use wlan_chip::radio::{Allowance, Failed, Radio, Tuned, Unit, Width};
use wlan_chip::reception::{Frame, Report, Waiting};
use wlan_chip::scan::{self, Step};
use wlan_chip::station::Sent;
use wlan_chip::wire::Rx;
use wlan_chip::Error;

const MILLISECOND: u64 = 1_000_000;
/// Beside its stay a stop costs the change of the channel; the firmware has this much, and a while
/// in all, before a scan counts as lost. Measured on the stock system: 7 ms a stop.
const CHANGE: u64 = 40 * MILLISECOND;
const PATIENCE: u64 = 2_000 * MILLISECOND;

/// Where the radio is calibrated at its start: every country has this channel.
const FIRST: Tuned = match Tuned::new(1, 1, Width::Mhz20) {
    Some(tuned) => tuned,
    None => panic!("the radio has channel 1"),
};
/// The station's address until it joins a network: made up, never sent, answered to by nobody.
const NOBODY: [u8; 6] = [0x02, 0, 0, 0, 0, 0];
/// The checksum behind every frame.
const CHECKSUM: usize = 4;

/// A scan that runs.
struct Scan {
    began_ns: u64,
    until_ns: u64,
    channel: Option<u8>,
    entered: u32,
}

/// See the module.
pub struct Air {
    radio: Radio,
    station: Station,
    control: Control,
    /// The rules in force.
    gate: Gate,
    waiting: Waiting,
    scan: Option<Scan>,
    /// How the scan ended, until the chip is told what comes in again.
    over: Option<bool>,
    actions: Vec<Action>,
    heard: u64,
}

impl Air {
    /// Starts the radio of a chip whose firmware runs and makes it a station; the firmware's answer
    /// to the last command is the sign that it is one. It sends nothing, not even to measure.
    pub fn start<B: Bus>(
        io: &mut Io<B>,
        commands: &mut Commands,
        cut: u8,
    ) -> Result<(Self, Failed, Sent), Error> {
        let mut radio = Radio::start(io, commands, cut)?;
        let country = Some(radio.country())
            .filter(|letters| letters.iter().all(u8::is_ascii_uppercase))
            .map(Country);
        let gate = Gate::new(country);
        if !radio.tune(io, FIRST, allowance(&gate, FIRST))? {
            return Err(Error::Radio(Unit::Synthesizer));
        }
        let failed = radio.calibrate(io, commands, false)?;
        let asked = wlan_chip::station::begin(io, commands, NOBODY)?;
        let station = Station::new(station::Radio { country, ..station::Radio::default() });
        let air = Self {
            radio,
            station,
            control: Control::new(),
            gate,
            waiting: Waiting::default(),
            scan: None,
            over: None,
            actions: Vec::new(),
            heard: 0,
        };
        Ok((air, failed, asked))
    }

    /// The chip answers: from here on the radio is on. It knows no network yet (TASK-0249 P3), so
    /// it looks what is in reach.
    pub fn open(&mut self, now: u64) {
        let mut wants = Vec::new();
        self.control.wish(true, &[], Want::Auto, now, &mut wants);
        self.want(&wants, now);
    }

    /// The control's commands go to the station.
    fn want(&mut self, wants: &[Command], now: u64) {
        for want in wants {
            match want {
                Command::Scan => self.station.handle(Event::Scan, now, &mut self.actions),
                // The radio was started with the chip.
                Command::RadioOn => {}
                // They need a network the user saved: TASK-0249 P3.
                Command::RadioOff | Command::AskSecret(_) | Command::Join(_) | Command::Leave => {}
            }
        }
    }

    /// Management frames that went to the station, and those without a report.
    pub fn counts(&self) -> (u64, u64) {
        (self.heard, self.waiting.unreported)
    }

    /// A frame came in; `false` = nobody takes it.
    pub fn frame(&mut self, rx: &Rx<'_>) -> bool {
        let frame = Frame::of(rx).filter(|frame| frame.management && !frame.damaged);
        let bytes = rx.packet.len().checked_sub(CHECKSUM).and_then(|len| rx.packet.get(..len));
        match (frame, bytes) {
            (Some(frame), Some(bytes)) => {
                self.waiting.push(frame.group, bytes);
                true
            }
            _ => false,
        }
    }

    /// A report came in: the frames it is about go to the station.
    pub fn report(&mut self, rx: &Rx<'_>, now: u64) {
        let Some(report) = Report::of(rx) else { return };
        // The oldest rates' reports name no channel: the scan does.
        let number = report.channel.or(self.scan.as_ref().and_then(|scan| scan.channel));
        let Some(channel) = number.and_then(Channel::from_number) else { return };
        for frame in self.waiting.take(&report) {
            self.heard += 1;
            let signal = report.signal;
            let event = Event::Management { frame: &frame, channel, signal, packet: None };
            self.station.handle(event, now, &mut self.actions);
        }
    }

    /// The firmware says where its scan is.
    pub fn step(&mut self, step: Step) {
        let Some(scan) = &mut self.scan else { return };
        match step {
            Step::Entered(channel) => {
                scan.channel = Some(channel);
                scan.entered += 1;
            }
            Step::Over(well) => self.over = Some(well),
        }
    }

    /// When something is due by the clock.
    pub fn next_deadline(&self) -> Option<u64> {
        let scan = self.scan.as_ref().map(|scan| scan.until_ns);
        let others = [self.control.next_deadline(), self.station.next_deadline()];
        others.into_iter().flatten().chain(scan).min()
    }

    /// Does what is due at `now`; `Err` = a scan that never ended.
    pub fn tick(&mut self, now: u64) -> Result<(), Lost> {
        if self.scan.as_ref().is_some_and(|scan| scan.until_ns <= now) {
            return Err(Lost);
        }
        let mut wants = Vec::new();
        self.control.tick(now, &mut wants);
        self.want(&wants, now);
        if self.station.next_deadline().is_some_and(|due| due <= now) {
            self.station.handle(Event::Deadline, now, &mut self.actions);
        }
        Ok(())
    }

    /// Carries out on the chip what the last events came to. A command whose answer matters comes
    /// back, and the lines go to `say`.
    pub fn carry_out<B: Bus>(
        &mut self,
        io: &mut Io<B>,
        commands: &mut Commands,
        now: u64,
        say: &mut Vec<String>,
    ) -> Result<Option<Sent>, Error> {
        if let Some(well) = self.over.take() {
            scan::end(io)?;
            self.radio.moved();
            let scan = self.scan.take();
            self.station.handle(Event::ScanDone, now, &mut self.actions);
            if let Some(scan) = scan {
                self.say_scan(&scan, well, now, say);
            }
            let mut wants = Vec::new();
            self.control.scanned(self.station.table().networks(), now, &mut wants);
            self.want(&wants, now);
        }
        let mut asked = None;
        for action in core::mem::take(&mut self.actions) {
            match action {
                Action::Rules(gate) => self.gate = gate,
                Action::Scan(plan) => {
                    let stops = stops(&self.gate, &plan);
                    let stay = |stop: &scan::Stop| u64::from(stop.stay_ms) * MILLISECOND + CHANGE;
                    let until_ns = now + stops.iter().map(stay).sum::<u64>() + PATIENCE;
                    asked = Some(scan::begin(io, commands, &stops)?);
                    self.scan = Some(Scan { began_ns: now, until_ns, channel: None, entered: 0 });
                }
                Action::Outcome(Outcome::Scanned) => {}
                // Only a network that is joined, or is to be, brings the others: TASK-0249 P3.
                _ => {}
            }
        }
        Ok(asked)
    }

    fn say_scan(&self, scan: &Scan, well: bool, now: u64, say: &mut Vec<String>) {
        let ms = now.saturating_sub(scan.began_ns) / MILLISECOND;
        let stops = scan.entered;
        if !well {
            say.push(format!("wifid: scan failed (stops={stops} ms={ms})"));
            return;
        }
        let table = self.station.table();
        let rows = || table.rows().iter().filter(|row| row.heard >= scan.began_ns);
        let mut bands = 0;
        let mut strongest = Vec::new();
        for (band, name) in [(Band::Two, 2), (Band::Five, 5)] {
            let of_band = rows().filter(|row| row.channel.band() == band);
            if let Some(best) = of_band.max_by_key(|row| row.signal) {
                bands += 1;
                let (channel, signal) = (best.channel.number(), best.signal);
                strongest
                    .push(format!("wifid: scan heard (band={name} ch={channel} dbm={signal})"));
            }
        }
        let radar = rows().filter(|row| self.gate.is_radar(row.channel)).count();
        let (networks, points) = (table.networks().len(), rows().count());
        say.push(format!(
            "wifid: scan done (n={networks} bands={bands} ms={ms} points={points} radar={radar} stops={stops})"
        ));
        say.append(&mut strongest);
    }
}

/// A scan the firmware began and never ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lost;

/// The stops the chip gets: those the rules in force let it listen on.
fn stops(gate: &Gate, plan: &[nexus_wlan::scan::Stop]) -> Vec<scan::Stop> {
    let allowed = plan.iter().filter(|stop| gate.listen(Span::narrow(stop.channel)));
    allowed
        .map(|stop| scan::Stop {
            channel: stop.channel.number(),
            stay_ms: u8::try_from(stop.stay).unwrap_or(u8::MAX),
        })
        .collect()
}

/// How strong the radio may send on `tuned`: what the rules say, nothing where they say no.
fn allowance(gate: &Gate, tuned: Tuned) -> Allowance {
    let permit = Channel::from_number(tuned.primary())
        .and_then(|channel| gate.transmit(Span::narrow(channel)).ok());
    Allowance {
        country: gate.country().map_or(*b"00", |country| country.0),
        // The rules count quarters of a decibel, the chip halves.
        highest: permit.map_or(0, |permit| (permit.limit / 2) as i8),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexus_wlan::scan::Stop;

    /// A plan that asks for too much, by a fault of the library or of who feeds it.
    #[test]
    fn test_reject_radio_outside_the_rules() {
        let stop = |number| Stop {
            channel: Channel::from_number(number).unwrap(),
            stay: 1_000,
            ask: true,
        };
        let plan = [stop(6), stop(14), stop(100)];
        let mut gate = Gate::new(None);
        gate.set_country(Some(Country(*b"US")));
        let got = stops(&gate, &plan);
        assert!(got.iter().all(|stop| stop.channel != 14 && stop.stay_ms == 255), "{got:?}");
        assert_eq!(got.len(), 2);

        // Before a country is known a radar channel is no place to send from.
        let radar = Tuned::new(100, 100, Width::Mhz20).unwrap();
        let world = Gate::new(None);
        assert_eq!(allowance(&world, radar), Allowance { country: *b"00", highest: 0 });
        assert!(allowance(&world, FIRST).highest > 0);
    }
}
