// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The radio under the desk every WiFi driver has (`wlan_driver::desk`): what comes from the air
//! goes to the desk, what the desk decided is carried out on the chip, in its order. The packets
//! of the joined network are the path's (`crate::path`).
//!
//! INVARIANTS:
//! - The rules' last check is here, behind the station's own: no channel outside them reaches the
//!   chip, no stop of a scan sends, and no frame leaves but on a channel they let this station
//!   begin on, at most as strong as they say.
//! - While a scan moves the radio, nothing is sent.
//! - No line names a network, an address or a byte of a frame.

use alloc::vec::Vec;

use nexus_wlan::addr::Addr;
use nexus_wlan::cipher::{read_ccmp_header, CCMP_HEADER};
use nexus_wlan::frame::Header;
use nexus_wlan::rates::Generation;
use nexus_wlan::regulatory::{Band, Channel, Country, Gate, Span, Width as Wide};
use nexus_wlan::station::{Action, Direction, Event, Mind, Partner, Slot, Station};
use wlan_chip::association::{self, BeaconsLost, Form, Member, Network, Rates};
use wlan_chip::bus::{Bus, Io};
use wlan_chip::channel::Commands;
use wlan_chip::radio::{Allowance, Failed, Radio, Tuned, Unit, Width};
use wlan_chip::reception::{Frame, Report, Waiting};
use wlan_chip::scan::{self, Step};
use wlan_chip::station::Sent;
use wlan_chip::transmit::Outgoing;
use wlan_chip::wire::{self, Rx};
use wlan_chip::Error;
use wlan_driver::desk::Desk;

use crate::can;
use crate::path::Path;

const MILLISECOND: u64 = 1_000_000;
/// Beside its stay a stop costs the change of the channel; the firmware has this much, and a while
/// in all, before a scan counts as lost. Measured on the stock system: 7 ms a stop.
const CHANGE: u64 = 40 * MILLISECOND;
const PATIENCE: u64 = 2_000 * MILLISECOND;
/// How long the chip may take to send what it was given, before its channel, its network or its key
/// changes. What is late is lost.
const LEAVES_US: u32 = 20_000;

/// Where the radio is calibrated at its start: every country has this channel.
const FIRST: u8 = 1;
/// The station's address until it joins a network: made up, never sent, answered to by nobody.
const NOBODY: Addr = Addr([0x02, 0, 0, 0, 0, 0]);

/// A scan that runs.
struct Scan {
    until_ns: u64,
    channel: Option<u8>,
    entered: usize,
}

/// See the module.
pub struct Air {
    radio: Radio,
    member: Member,
    desk: Desk,
    path: Path,
    /// The rules in force.
    gate: Gate,
    /// The channel to be on while no scan runs, and the most the desk wants to send with there, in
    /// quarters of a decibel over a milliwatt.
    span: Option<(Span, u8)>,
    address: Addr,
    port: bool,
    waiting: Waiting,
    scan: Option<Scan>,
    /// How the scan ended, until the chip is told what comes in again.
    over: Option<bool>,
    actions: Vec<Action>,
    /// The last command whose answer matters.
    asked: Option<Sent>,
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
        let (tuned, allowed) = Channel::from_number(FIRST)
            .and_then(|first| setting(&gate, Span::narrow(first), u8::MAX))
            .ok_or(Error::Radio(Unit::Synthesizer))?;
        if !radio.tune(io, tuned, allowed)? {
            return Err(Error::Radio(Unit::Synthesizer));
        }
        let failed = radio.calibrate(io, commands, false)?;
        let (member, asked) = wlan_chip::station::begin(io, commands, NOBODY.0)?;
        let air = Self {
            radio,
            member,
            desk: Desk::new("wifid", Station::new(can::radio(country))),
            path: Path::new(Outgoing::new(io)?),
            gate,
            span: None,
            address: NOBODY,
            port: false,
            waiting: Waiting::default(),
            scan: None,
            over: None,
            actions: Vec::new(),
            asked: None,
            heard: 0,
        };
        Ok((air, failed, asked))
    }

    pub fn desk(&mut self) -> &mut Desk {
        &mut self.desk
    }

    pub fn path(&mut self) -> &mut Path {
        &mut self.path
    }

    /// Frames of the network that went no further.
    pub fn lost(&self) -> crate::path::Lost {
        self.path.lost()
    }

    /// The station let the stack in; the chip may still have to say that the keys are in place.
    pub fn port(&self) -> bool {
        self.port
    }

    /// The station's address: the one of the network it joined last.
    pub fn address(&self) -> Addr {
        self.address
    }

    /// Management frames that went to the desk, and those without a report.
    pub fn counts(&self) -> (u64, u64) {
        (self.heard, self.waiting.unreported)
    }

    /// The last check before a frame: the radio is on a channel, no scan moves it, and the rules
    /// in force let this station begin there.
    pub fn may_send(&self) -> bool {
        self.scan.is_none() && self.span.is_some_and(|(span, _)| self.gate.transmit(span).is_ok())
    }

    // ---- from the chip ------------------------------------------------------------------------

    /// A frame came in; `false` = nobody takes it.
    pub fn frame(&mut self, rx: &Rx<'_>, now: u64) -> bool {
        let Some(about) = Frame::of(rx).filter(|about| !about.damaged) else { return false };
        if let Some(frame) = self.path.frame(about, rx.packet, now) {
            self.waiting.push(about.group, &frame);
        }
        for (frame, protected) in self.path.take_keys() {
            self.tell(Event::Key { frame: &frame, protected }, now);
        }
        true
    }

    /// A report came in: the frames it is about go to the desk.
    pub fn report(&mut self, rx: &Rx<'_>, now: u64) {
        let Some(report) = Report::of(rx) else { return };
        // The oldest rates' reports name no channel: the scan does, or the one it is tuned to.
        let tuned = self.span.map(|(span, _)| span.primary().number());
        let own = self.scan.as_ref().map_or(tuned, |scan| scan.channel);
        let Some(channel) = report.channel.or(own).and_then(Channel::from_number) else { return };
        let frames: Vec<_> = self.waiting.take(&report).collect();
        for mut frame in frames {
            self.heard += 1;
            let Some(header) = Header::parse(&frame) else { continue };
            let mut packet = None;
            if header.protected {
                let Some((number, _)) = frame.get(header.len..).and_then(read_ccmp_header) else {
                    continue;
                };
                frame.drain(header.len..header.len + CCMP_HEADER);
                packet = Some(number);
            }
            let signal = report.signal;
            self.tell(Event::Management { frame: &frame, channel, signal, packet }, now);
        }
    }

    /// The firmware says something about a scan or the network's beacons.
    pub fn event(&mut self, event: &wire::Event<'_>, now: u64) {
        if let (Some(step), Some(scan)) = (Step::of(event), &mut self.scan) {
            match step {
                Step::Entered(channel) => {
                    scan.channel = Some(channel);
                    scan.entered += 1;
                }
                Step::Over(well) => self.over = Some(well),
            }
        }
        // Away for a scan it hears none of them.
        if BeaconsLost::of(event).is_some() && self.port && self.scan.is_none() {
            self.tell(Event::BeaconsLost, now);
        }
    }

    fn tell(&mut self, event: Event<'_>, now: u64) {
        self.desk.handle(event, now, &mut self.actions);
    }

    // ---- the clock ----------------------------------------------------------------------------

    /// When something is due by the clock.
    pub fn next_deadline(&self) -> Option<u64> {
        let scan = self.scan.as_ref().map(|scan| scan.until_ns);
        let others = [self.desk.next_deadline(), self.path.next_deadline()];
        others.into_iter().flatten().chain(scan).min()
    }

    /// Does what is due at `now`; `Err` = a scan that never ended.
    pub fn tick(&mut self, now: u64) -> Result<(), ScanLost> {
        if self.scan.as_ref().is_some_and(|scan| scan.until_ns <= now) {
            return Err(ScanLost);
        }
        self.path.tick(now);
        if self.desk.next_deadline().is_some_and(|due| due <= now) {
            self.tell(Event::Deadline, now);
        }
        Ok(())
    }

    // ---- to the chip --------------------------------------------------------------------------

    /// Takes what the desk decided, for [`Self::carry_out`].
    pub fn keep(&mut self) {
        self.actions.append(&mut self.desk.take_actions());
    }

    /// Carries out on the chip what was decided since the last time. A command whose answer matters
    /// comes back.
    pub fn carry_out<B: Bus>(
        &mut self,
        io: &mut Io<B>,
        commands: &mut Commands,
        now: u64,
    ) -> Result<Option<Sent>, Error> {
        loop {
            if let Some(well) = self.over.take() {
                self.back(io, commands, well, now)?;
            }
            self.keep();
            if self.actions.is_empty() {
                return Ok(self.asked.take());
            }
            for action in core::mem::take(&mut self.actions) {
                self.act(io, commands, action, now)?;
            }
        }
    }

    /// A scan is over: the radio goes back to the network's channel, if there is one.
    fn back<B: Bus>(
        &mut self,
        io: &mut Io<B>,
        commands: &mut Commands,
        well: bool,
        now: u64,
    ) -> Result<(), Error> {
        let stops = self.scan.take().map_or(0, |scan| scan.entered);
        scan::end(io)?;
        self.radio.moved();
        self.tune(io, commands)?;
        self.desk.scan_over(stops, well, now);
        Ok(())
    }

    /// Everything given to the chip leaves before what it leaves by changes.
    fn leaves<B: Bus>(&mut self, io: &mut Io<B>) -> Result<(), Error> {
        self.path.out().sent(io, LEAVES_US).map(|_| ())
    }

    fn act<B: Bus>(
        &mut self,
        io: &mut Io<B>,
        commands: &mut Commands,
        action: Action,
        now: u64,
    ) -> Result<(), Error> {
        match action {
            Action::Rules(gate) => self.gate = gate,
            Action::Scan(plan) => self.begin_scan(io, commands, &plan, now)?,
            Action::StopScan => {
                if let Some(scan) = &mut self.scan {
                    scan.until_ns = now + PATIENCE;
                    self.asked = Some(scan::stop(io, commands)?);
                }
            }
            Action::Tune { span, limit } => {
                self.leaves(io)?;
                self.span = Some((span, limit));
                self.tune(io, commands)?;
            }
            Action::Address(address) => {
                if core::mem::replace(&mut self.address, address) != address {
                    self.asked = Some(self.member.set_address(io, commands, address.0)?);
                }
            }
            Action::Partner(partner) => self.partner(io, commands, partner)?,
            Action::Send { frame, protected } if self.may_send() => {
                self.path.send_management(io, frame, protected)?;
            }
            Action::SendKey { frame, protected } if self.may_send() => {
                self.path.send_key(io, &frame, protected)?;
            }
            Action::Send { .. } | Action::SendKey { .. } => self.path.unsent(),
            Action::Install { slot, key, packet } => {
                if slot == Slot::Pair && self.path.has_pair_key() {
                    self.leaves(io)?;
                }
                let own = match slot {
                    Slot::Pair => Some(association::Slot::Pair),
                    Slot::Group(index) => Some(association::Slot::Group(index)),
                    // The station checks those frames by itself.
                    Slot::Management(_) => None,
                };
                if let Some(own) = own {
                    self.asked = Some(self.member.install(io, commands, own, key.expose())?);
                }
                self.path.installed(slot, key, packet);
            }
            Action::RemoveKeys => {
                self.leaves(io)?;
                self.path.removed();
                self.member.remove_keys(io, commands)?;
            }
            Action::Aggregate { direction: Direction::Send, flow, size, .. } => {
                self.path.gather(flow, Some(size));
            }
            Action::StopAggregate { direction: Direction::Send, flow } => {
                self.path.gather(flow, None);
            }
            Action::Aggregate { flow, start, size, .. } => {
                self.path.gathered(flow, Some((start, size)));
                self.member.gather(io, commands, flow, Some((start, size)))?;
            }
            Action::StopAggregate { flow, .. } => {
                self.path.gathered(flow, None);
                self.member.gather(io, commands, flow, None)?;
            }
            Action::Port(open) => {
                if open {
                    // The handshake's last message goes before the first packet does.
                    self.leaves(io)?;
                }
                self.port = open;
            }
            // The desk keeps them to itself.
            Action::Outcome(_) => {}
        }
        Ok(())
    }

    fn begin_scan<B: Bus>(
        &mut self,
        io: &mut Io<B>,
        commands: &mut Commands,
        plan: &[nexus_wlan::scan::Stop],
        now: u64,
    ) -> Result<(), Error> {
        let stops = stops(&self.gate, plan);
        let stay = |stop: &scan::Stop| u64::from(stop.stay_ms) * MILLISECOND + CHANGE;
        let until_ns = now + stops.iter().map(stay).sum::<u64>() + PATIENCE;
        if stops.is_empty() {
            self.over = Some(false);
        } else {
            self.leaves(io)?;
            self.asked = Some(scan::begin(io, commands, &stops)?);
        }
        self.scan = Some(Scan { until_ns, channel: None, entered: 0 });
        Ok(())
    }

    /// Sets the channel to be on, with what the rules in force allow there, and calibrates.
    fn tune<B: Bus>(&mut self, io: &mut Io<B>, commands: &mut Commands) -> Result<(), Error> {
        let Some((span, limit)) = self.span else { return Ok(()) };
        let Some((tuned, allowed)) = setting(&self.gate, span, limit) else {
            // A channel the radio must not even listen on: it stays where it is and is silent.
            self.span = None;
            return Ok(());
        };
        if !self.radio.tune(io, tuned, allowed)? {
            return Err(Error::Radio(Unit::Synthesizer));
        }
        self.radio.calibrate(io, commands, self.may_send())?;
        Ok(())
    }

    fn partner<B: Bus>(
        &mut self,
        io: &mut Io<B>,
        commands: &mut Commands,
        partner: Option<Partner>,
    ) -> Result<(), Error> {
        let on_five = |(span, _): (Span, u8)| span.primary().band() == Band::Five;
        let five = self.span.is_some_and(on_five);
        let asked = match &partner {
            Some(to) => {
                let width = self.span.map_or(Wide::W20, |(span, _)| span.width());
                let network = network(to, width);
                Some(if to.number == 0 {
                    self.member.meet(io, commands, network, five)?
                } else {
                    self.member.join(io, commands, network, five)?
                })
            }
            None => {
                self.leaves(io)?;
                self.span = None;
                self.member.leave(io, commands)?
            }
        };
        self.asked = asked.or(self.asked.take());
        self.path.partner(self.address, partner.as_ref(), five);
        Ok(())
    }
}

/// A scan the firmware began and never ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanLost;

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

const fn width(width: Wide) -> Width {
    match width {
        Wide::W20 => Width::Mhz20,
        Wide::W40 => Width::Mhz40,
        Wide::W80 => Width::Mhz80,
    }
}

/// `span` as the chip counts, and how strong it may send there: `limit` and what the rules say,
/// whichever is less, nothing where they say no. `None` = it is no place to be at all.
fn setting(gate: &Gate, span: Span, limit: u8) -> Option<(Tuned, Allowance)> {
    if !gate.listen(span) {
        return None;
    }
    let base = if span.primary().band() == Band::Two { 2_407 } else { 5_000 };
    let center = u8::try_from(span.center().checked_sub(base)? / 5).ok()?;
    let tuned = Tuned::new(center, span.primary().number(), width(span.width()))?;
    let allowed = Allowance {
        country: gate.country().map_or(*b"00", |country| country.0),
        // The rules count quarters of a decibel, the chip halves.
        highest: gate.transmit(span).map_or(0, |permit| (permit.limit.min(limit) / 2) as i8),
    };
    Some((tuned, allowed))
}

/// The access point as the chip is told of it.
fn network(partner: &Partner, wide: Wide) -> Network {
    let common = &partner.common;
    let (form, highest) = match common.generation() {
        Generation::Legacy => (Form::Oldest, [None; 2]),
        Generation::Ht => (Form::Ht, common.ht),
        Generation::Vht => (Form::Vht, common.vht),
        Generation::He => (Form::He, common.he),
    };
    let guard = match wide {
        Wide::W20 => 0,
        Wide::W40 => 1,
        Wide::W80 => 2,
    };
    Network {
        address: partner.addr.0,
        number: partner.number,
        interval: partner.interval,
        rates: Rates {
            oldest: common.legacy,
            form,
            highest,
            width: width(wide),
            short_guard: common.short_guard[guard],
            ldpc: common.ldpc,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexus_wlan::scan::Stop;

    fn channel(number: u8) -> Channel {
        Channel::from_number(number).unwrap()
    }

    /// A plan that asks for too much, by a fault of the library or of who feeds it.
    #[test]
    fn test_reject_radio_outside_the_rules() {
        let stop = |number| Stop { channel: channel(number), stay: 1_000, ask: true };
        let plan = [stop(6), stop(14), stop(100)];
        let mut gate = Gate::new(None);
        gate.set_country(Some(Country(*b"US")));
        let got = stops(&gate, &plan);
        assert!(got.iter().all(|stop| stop.channel != 14 && stop.stay_ms == 255), "{got:?}");
        assert_eq!(got.len(), 2);

        // Before a country is known a radar channel is no place to send from.
        let world = Gate::new(None);
        let (_, silent) = setting(&world, Span::narrow(channel(100)), u8::MAX).unwrap();
        assert_eq!(silent, Allowance { country: *b"00", highest: 0 });
        let (_, first) = setting(&world, Span::narrow(channel(FIRST)), u8::MAX).unwrap();
        assert!(first.highest > 0);
        // The desk may ask for less than the rules allow, never for more.
        let (_, less) = setting(&world, Span::narrow(channel(FIRST)), 8).unwrap();
        assert_eq!(less.highest, 4);
    }

    #[test]
    fn a_span_is_told_in_the_chips_numbers() {
        let gate = Gate::new(Some(Country(*b"DE")));
        let wide = Span::new(channel(36), Wide::W80, 5_210).unwrap();
        let (tuned, _) = setting(&gate, wide, u8::MAX).unwrap();
        assert_eq!(tuned, Tuned::new(42, 36, Width::Mhz80).unwrap());
        let forty = Span::new(channel(6), Wide::W40, 2_447).unwrap();
        let (tuned, _) = setting(&gate, forty, u8::MAX).unwrap();
        assert_eq!(tuned, Tuned::new(8, 6, Width::Mhz40).unwrap());
    }
}
