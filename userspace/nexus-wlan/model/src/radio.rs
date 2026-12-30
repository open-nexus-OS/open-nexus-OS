// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a radio and its driver: carries out the station's actions, ciphers as a chip would,
//! and writes down every rule the station breaks: a frame outside the rules in force, a key
//! installed twice, a frame on another channel than the one it is tuned to.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0249 P1)

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use nexus_wlan::addr::Addr;
use nexus_wlan::cipher::{ccmp_open, ccmp_seal, read_ccmp_header, CCMP_HEADER};
use nexus_wlan::crypto::Secret;
use nexus_wlan::data::{Refusal, ETHERNET, KEY_FRAME};
use nexus_wlan::frame::{gave_up, Header, Kind, Subtype};
use nexus_wlan::receive::Drop;
use nexus_wlan::regulatory::{Channel, Gate, Span};
use nexus_wlan::scan::Stop;
use nexus_wlan::station::{Action, Direction, Event, Mind, Outcome, Partner, Slot, Station};
use nexus_wlan::traffic::{Got, Head, Out, Traffic, HEADER};

use crate::air::MILLISECOND;

/// A frame on its way to the air, and the channel it leaves on.
pub struct Sent {
    pub channel: u8,
    pub frame: Vec<u8>,
}

struct Scan {
    stops: Vec<Stop>,
    at: usize,
    until: u64,
}

/// What came out of the data path, kept until it can be looked at.
enum Came {
    Packet(Vec<u8>),
    Key(Vec<u8>, bool),
    Dropped(Drop),
    Refused(Refusal),
}

/// `S` runs it: the station alone, or the desk of a driver around one.
pub struct Radio<S = Station> {
    pub station: S,
    gate: Gate,
    span: Option<Span>,
    address: Addr,
    partner: Option<Partner>,
    scan: Option<Scan>,
    pair: Option<Secret<16>>,
    group: [Option<Secret<16>>; 4],
    traffic: Traffic,
    /// When the access point was last heard.
    heard: u64,
    pub port: bool,
    pub sends_aggregates: bool,
    pub outcomes: Vec<Outcome>,
    /// Ethernet type and payload of what reached the stack.
    pub delivered: Vec<(u16, Vec<u8>)>,
    pub dropped: Vec<Drop>,
    pub refused: Vec<Refusal>,
    pub installed: Vec<(Slot, Secret<16>)>,
    /// What the station did that it must not do.
    pub broken: Vec<String>,
    /// The stops of the scan begun last.
    pub stops: Vec<Stop>,
    pub out: Vec<Sent>,
}

/// The chip says so when it has not heard the access point for this long.
const BEACON_LIMIT: u64 = 1_000 * MILLISECOND;

impl<S: Mind> Radio<S> {
    #[must_use]
    pub fn new(station: S) -> Radio<S> {
        Radio {
            station,
            gate: Gate::new(None),
            span: None,
            address: Addr([2, 0, 0, 0, 0, 0x50]),
            partner: None,
            scan: None,
            pair: None,
            group: [None, None, None, None],
            traffic: Traffic::default(),
            heard: 0,
            port: false,
            sends_aggregates: false,
            outcomes: Vec::new(),
            delivered: Vec::new(),
            dropped: Vec::new(),
            refused: Vec::new(),
            installed: Vec::new(),
            broken: Vec::new(),
            stops: Vec::new(),
            out: Vec::new(),
        }
    }

    /// The station's address.
    #[must_use]
    pub fn address(&self) -> Addr {
        self.address
    }

    /// Drops what is kept for a test to look at, but what the station did wrong.
    pub fn forget(&mut self) {
        self.outcomes.clear();
        self.dropped.clear();
        self.refused.clear();
        self.installed.clear();
    }

    /// Without power: it listens to no channel until it is tuned again.
    pub fn rest(&mut self) {
        self.span = None;
    }

    /// The channel it listens on.
    #[must_use]
    pub fn channel(&self) -> Option<Channel> {
        match &self.scan {
            Some(scan) => scan.stops.get(scan.at).map(|stop| stop.channel),
            None => self.span.map(Span::primary),
        }
    }

    /// A scan runs.
    #[must_use]
    pub fn scans(&self) -> bool {
        self.scan.is_some()
    }

    /// A scan has it on the channel of others: nothing of this station's may go now.
    #[must_use]
    pub fn away(&self) -> bool {
        let stop = self.scan.as_ref().and_then(|scan| scan.stops.get(scan.at));
        stop.is_some_and(|stop| !stop.home)
    }

    pub fn handle(&mut self, event: Event<'_>, now: u64) {
        let mut actions = Vec::new();
        self.station.handle(event, now, &mut actions);
        self.carry_out(actions, now);
    }

    /// Does what the station, or who runs it, wants done.
    pub fn carry_out(&mut self, actions: Vec<Action>, now: u64) {
        for action in actions {
            self.act(action, now);
        }
    }

    fn act(&mut self, action: Action, now: u64) {
        match action {
            Action::Rules(gate) => self.gate = gate,
            Action::Scan(stops) => {
                if self.scan.is_some() {
                    self.broken.push("a scan while one runs".into());
                }
                self.stops.clone_from(&stops);
                self.scan = Some(Scan { stops, at: 0, until: now });
                self.stop(now);
            }
            Action::StopScan => {
                // Its end is said by the clock, as the end of any other.
                if let Some(scan) = &mut self.scan {
                    scan.stops.truncate(scan.at + 1);
                    scan.until = now;
                }
            }
            Action::Tune { span, limit } => {
                if self.scan.is_some() {
                    self.broken.push("tuned while a scan runs".into());
                }
                if !self.gate.listen(span) {
                    self.broken.push("tuned to a channel outside the rules".into());
                }
                if self.gate.transmit(span).is_ok_and(|permit| limit > permit.limit) {
                    self.broken.push("a limit above the country's".into());
                }
                self.span = Some(span);
            }
            Action::Address(address) => self.address = address,
            Action::Partner(partner) => {
                self.sends_aggregates &= partner.is_some();
                let (station, network) = (self.address, partner.as_ref().map(|to| to.addr));
                self.heard = now;
                self.partner = partner;
                self.data(now, |traffic, out| traffic.partner(station, network, out));
            }
            Action::Send { frame, protected } => self.send_management(frame, protected),
            Action::SendKey { frame, protected } => {
                let Some(head) = self.traffic.send_key(protected) else {
                    return self.broken.push("a key frame for nobody".into());
                };
                self.send_data(&head, &[&KEY_FRAME.to_be_bytes()[..], &frame].concat());
            }
            Action::Install { slot, key, packet } => self.install(slot, key, packet, now),
            Action::RemoveKeys => {
                self.pair = None;
                // A group's key may come again with the next association, and brings its packet
                // number along. A pair key never may.
                self.installed.retain(|(slot, _)| *slot == Slot::Pair);
                self.group = [None, None, None, None];
                self.traffic.removed();
            }
            Action::Aggregate { direction: Direction::Send, .. } => self.sends_aggregates = true,
            Action::Aggregate { flow, start, size, .. } => {
                self.data(now, |traffic, out| traffic.aggregate(flow, start, size, out));
            }
            Action::StopAggregate { direction: Direction::Send, .. } => {
                self.sends_aggregates = false;
            }
            Action::StopAggregate { flow, .. } => {
                self.data(now, |traffic, out| traffic.stop_aggregate(flow, out));
            }
            Action::Port(open) => self.port = open,
            Action::Outcome(outcome) => self.outcomes.push(outcome),
        }
    }

    fn install(&mut self, slot: Slot, key: Secret<16>, packet: u64, now: u64) {
        if self.installed.contains(&(slot, key.clone())) {
            self.broken.push(format!("a key installed twice: {slot:?}"));
        }
        self.installed.push((slot, key.clone()));
        match slot {
            Slot::Pair => self.pair = Some(key),
            Slot::Group(index) => self.group[usize::from(index)] = Some(key),
            // The station checks these frames itself.
            Slot::Management(_) => {}
        }
        self.data(now, |traffic, out| traffic.installed(slot, packet, out));
    }

    // ---- to the air ---------------------------------------------------------------------------

    fn send_management(&mut self, mut frame: Vec<u8>, protected: bool) {
        let packet = self.traffic.send_management(&mut frame, protected).unwrap().packet;
        self.seal(frame, 24, packet);
    }

    /// Sends a packet of the stack.
    pub fn send(&mut self, kind: u16, payload: &[u8]) {
        if !self.port {
            return;
        }
        let packet =
            [&[2, 0, 0, 0, 9, 9], &self.address.0[..], &kind.to_be_bytes(), payload].concat();
        let Some(head) = self.traffic.send(&packet) else { return };
        if self.partner.as_ref().is_some_and(|to| to.encrypted) != head.packet.is_some() {
            self.broken.push("a packet in the clear, or enciphered on an open network".into());
        }
        self.send_data(&head, &packet[12..]);
    }

    fn send_data(&mut self, head: &Head, behind: &[u8]) {
        self.seal([head.as_bytes(), behind].concat(), HEADER, head.packet);
    }

    /// Enciphers what stands behind the 802.11 header and the cipher's own, as the chip does.
    fn seal(&mut self, mut frame: Vec<u8>, header: usize, packet: Option<u64>) {
        if let Some(packet) = packet {
            let Some(key) = &self.pair else {
                return self.broken.push("a protected frame without a key".into());
            };
            let mut body = frame.split_off(header + CCMP_HEADER);
            let check = ccmp_seal(key, &frame[..header], packet, &mut body).unwrap();
            frame.extend_from_slice(&body);
            frame.extend_from_slice(&check);
        }
        self.transmit(frame);
    }

    fn transmit(&mut self, frame: Vec<u8>) {
        let Some(span) = self.span else {
            return self.broken.push("a frame before any channel".into());
        };
        if let Err(why) = self.gate.transmit(span) {
            return self.broken.push(format!("a frame outside the rules: {why:?}"));
        }
        self.out.push(Sent { channel: span.primary().number(), frame });
    }

    // ---- from the air -------------------------------------------------------------------------

    /// A frame on the channel it listens on.
    pub fn hear(&mut self, frame: &[u8], signal: i8, now: u64) {
        let Some(channel) = self.channel() else { return };
        let partner = self.partner.as_ref().map(|partner| partner.addr);
        if let Some((flow, start)) = partner.and_then(|partner| gave_up(frame, partner)) {
            return self.data(now, |traffic, out| traffic.gave_up(flow, start, now, out));
        }
        let Some(header) = Header::parse(frame) else { return };
        if Some(header.transmitter) == partner && header.management() == Subtype::Beacon {
            self.heard = now;
        }
        match header.kind {
            Kind::Management => {
                let mut whole = frame.to_vec();
                let mut packet = None;
                if header.protected {
                    let Some((sealed, text)) = self.open(frame, &header) else { return };
                    whole.truncate(header.len);
                    whole.extend_from_slice(&text);
                    packet = Some(sealed.0);
                }
                let event = Event::Management { frame: &whole, channel, signal, packet };
                self.handle(event, now);
            }
            Kind::Data if Some(header.transmitter) == partner => {
                let mut whole = frame.to_vec();
                if header.protected {
                    let Some((_, text)) = self.open(frame, &header) else { return };
                    whole.truncate(header.len + CCMP_HEADER);
                    whole.extend_from_slice(&text);
                }
                self.data(now, |traffic, out| traffic.accept(whole, header, now, out));
            }
            _ => {}
        }
    }

    /// Deciphers a frame's body. `None`: no such key, or the check does not hold.
    fn open(&self, frame: &[u8], header: &Header) -> Option<((u64, u8), Vec<u8>)> {
        let (head, body) = frame.split_at(header.len);
        let sealed = read_ccmp_header(body)?;
        let key = match sealed.1 {
            0 => self.pair.as_ref()?,
            index => self.group.get(usize::from(index))?.as_ref()?,
        };
        let (text, check) = body.get(8..)?.split_last_chunk::<8>()?;
        let mut text = text.to_vec();
        ccmp_open(key, head, sealed.0, &mut text, check).then_some((sealed, text))
    }

    /// Does something with the data path, then takes what came out of it.
    fn data(&mut self, now: u64, work: impl FnOnce(&mut Traffic, Out<'_>)) {
        let mut came = Vec::new();
        let mut take = |got: Got<'_>| {
            came.push(match got {
                Got::Packet(ethernet) => Came::Packet(ethernet.to_vec()),
                Got::Key { frame, protected } => Came::Key(frame.to_vec(), protected),
                Got::Dropped(why) => Came::Dropped(why),
                Got::Refused(why) => Came::Refused(why),
            });
        };
        work(&mut self.traffic, &mut take);
        for one in came {
            match one {
                Came::Packet(packet) if self.port => {
                    let kind = u16::from_be_bytes([packet[12], packet[13]]);
                    self.delivered.push((kind, packet[ETHERNET..].to_vec()));
                }
                Came::Packet(_) => {}
                Came::Key(frame, protected) => {
                    self.handle(Event::Key { frame: &frame, protected }, now);
                }
                Came::Dropped(why) => self.dropped.push(why),
                Came::Refused(why) => self.refused.push(why),
            }
        }
    }

    // ---- time ---------------------------------------------------------------------------------

    fn watches(&self) -> bool {
        self.port && self.scan.is_none()
    }

    #[must_use]
    pub fn next(&self) -> u64 {
        let scan = self.scan.as_ref().map(|scan| scan.until);
        let limit = self.watches().then_some(self.heard + BEACON_LIMIT);
        let own = [self.station.next_deadline(), self.traffic.next_deadline(), scan, limit];
        own.into_iter().flatten().min().unwrap_or(u64::MAX)
    }

    pub fn tick(&mut self, now: u64) {
        if self.scan.as_ref().is_some_and(|scan| scan.until <= now) {
            if let Some(scan) = &mut self.scan {
                scan.at += 1;
            }
            self.stop(now);
        }
        if self.traffic.next_deadline().is_some_and(|deadline| deadline <= now) {
            self.data(now, |traffic, out| traffic.tick(now, out));
        }
        if self.watches() && self.heard + BEACON_LIMIT <= now {
            self.heard = now;
            self.handle(Event::BeaconsLost, now);
        }
        if self.station.next_deadline().is_some_and(|deadline| deadline <= now) {
            self.handle(Event::Deadline, now);
        }
    }

    /// Begins the stop the scan is at, or ends the scan.
    fn stop(&mut self, now: u64) {
        let Some(scan) = &mut self.scan else { return };
        let Some(stop) = scan.stops.get(scan.at).copied() else {
            self.scan = None;
            self.heard = now;
            return self.handle(Event::ScanDone, now);
        };
        scan.until = now + u64::from(stop.stay) * MILLISECOND;
        if stop.ask {
            if !self.gate.may_ask(stop.channel) {
                self.broken.push("asked where only listening is allowed".into());
            }
            let frame = self.station.probe(self.address, stop.channel.band());
            self.out.push(Sent { channel: stop.channel.number(), frame });
        }
    }
}
