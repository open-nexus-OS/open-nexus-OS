// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a radio and its driver: carries out the station's actions, ciphers as a chip would,
//! and writes down every rule the station breaks: a frame outside the rules in force, a key
//! installed twice, a frame on another channel than the one it is tuned to.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0249 P1)

use nexus_wlan::addr::Addr;
use nexus_wlan::cipher::{ccmp_header, ccmp_open, ccmp_seal, read_ccmp_header};
use nexus_wlan::crypto::Secret;
use nexus_wlan::data::{Link, Reassembly, Refusal, KEY_FRAME};
use nexus_wlan::frame::{gave_up, Header, Kind, Subtype};
use nexus_wlan::receive::{Arrival, Drop, Fate, Receive};
use nexus_wlan::regulatory::{Channel, Gate, Span};
use nexus_wlan::scan::Stop;
use nexus_wlan::station::{Action, Direction, Event, Outcome, Partner, Slot, Station};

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

struct Waiting {
    frame: Vec<u8>,
    header: Header,
    packet: Option<(u64, u8)>,
}

type Out<'a> = &'a mut dyn FnMut(Waiting, Fate);

pub struct Radio {
    pub station: Station,
    gate: Gate,
    span: Option<Span>,
    address: Addr,
    partner: Option<Partner>,
    scan: Option<Scan>,
    pair: Option<(Secret<16>, u64)>,
    group: [Option<Secret<16>>; 4],
    receive: Receive<Waiting>,
    parts: Reassembly,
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
    pub out: Vec<Sent>,
}

/// The chip says so when it has not heard the access point for this long.
const BEACON_LIMIT: u64 = 1_000 * MILLISECOND;

impl Radio {
    #[must_use]
    pub fn new(station: Station) -> Radio {
        Radio {
            station,
            gate: Gate::new(None),
            span: None,
            address: Addr([2, 0, 0, 0, 0, 0x50]),
            partner: None,
            scan: None,
            pair: None,
            group: [None, None, None, None],
            receive: Receive::new(),
            parts: Reassembly::default(),
            heard: 0,
            port: false,
            sends_aggregates: false,
            outcomes: Vec::new(),
            delivered: Vec::new(),
            dropped: Vec::new(),
            refused: Vec::new(),
            installed: Vec::new(),
            broken: Vec::new(),
            out: Vec::new(),
        }
    }

    /// The channel it listens on.
    #[must_use]
    pub fn channel(&self) -> Option<Channel> {
        match &self.scan {
            Some(scan) => scan.stops.get(scan.at).map(|stop| stop.channel),
            None => self.span.map(Span::primary),
        }
    }

    pub fn handle(&mut self, event: Event<'_>, now: u64) {
        let mut actions = Vec::new();
        self.station.handle(event, now, &mut actions);
        for action in actions {
            self.act(action, now);
        }
    }

    fn act(&mut self, action: Action, now: u64) {
        match action {
            Action::Rules(gate) => self.gate = gate,
            Action::Scan(stops) => {
                self.scan = Some(Scan { stops, at: 0, until: now });
                self.stop(now);
            }
            Action::Tune { span, limit } => {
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
                if partner.is_none() {
                    self.sends_aggregates = false;
                    let dropped = &mut self.dropped;
                    self.receive.reset(&mut |_, fate| {
                        if let Fate::Drop(drop) = fate {
                            dropped.push(drop);
                        }
                    });
                }
                self.heard = now;
                self.partner = partner;
            }
            Action::Send { frame, protected } => self.send_management(frame, protected),
            Action::SendKey { frame, protected } => {
                let Some(to) = self.partner.as_ref().map(|partner| partner.addr) else {
                    return self.broken.push("a key frame for nobody".into());
                };
                let ethernet =
                    [&to.0[..], &self.address.0, &KEY_FRAME.to_be_bytes(), &frame].concat();
                self.send_frame(&ethernet, protected);
            }
            Action::Install { slot, key, packet } => self.install(slot, key, packet, now),
            Action::RemoveKeys => {
                self.pair = None;
                // A group's key may come again with the next association, and brings its packet
                // number along. A pair key never may.
                self.installed.retain(|(slot, _)| *slot == Slot::Pair);
                self.group = [None, None, None, None];
                self.parts.reset();
            }
            Action::Aggregate { direction: Direction::Send, .. } => self.sends_aggregates = true,
            Action::Aggregate { flow, start, size, .. } => {
                self.receiving(now, |receive, out| receive.open(flow, start, size, out));
            }
            Action::StopAggregate { direction: Direction::Send, .. } => {
                self.sends_aggregates = false;
            }
            Action::StopAggregate { flow, .. } => {
                self.receiving(now, |receive, out| receive.close(flow, out));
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
            Slot::Pair => {
                self.receiving(now, |receive, out| receive.installed(0, packet, out));
                self.pair = Some((key, packet));
                self.parts.reset();
            }
            Slot::Group(index) => {
                self.receiving(now, |receive, out| receive.installed(index, packet, out));
                self.group[usize::from(index)] = Some(key);
            }
            // The station checks these frames itself.
            Slot::Management(_) => {}
        }
    }

    // ---- to the air ---------------------------------------------------------------------------

    fn send_management(&mut self, mut frame: Vec<u8>, protected: bool) {
        if protected {
            let Some((key, sent)) = &mut self.pair else {
                return self.broken.push("a protected frame without a key".into());
            };
            *sent += 1;
            frame[1] |= 0x40;
            let mut body = frame.split_off(24);
            let check = ccmp_seal(key, &frame, *sent, &mut body).unwrap();
            frame.extend_from_slice(&ccmp_header(*sent, 0));
            frame.extend_from_slice(&body);
            frame.extend_from_slice(&check);
        }
        self.transmit(frame);
    }

    /// Sends a packet of the stack.
    pub fn send(&mut self, kind: u16, payload: &[u8]) {
        if !self.port {
            return;
        }
        let head = [&[2, 0, 0, 0, 9, 9], &self.address.0[..], &kind.to_be_bytes()].concat();
        let encrypted = self.partner.as_ref().is_some_and(|partner| partner.encrypted);
        self.send_frame(&[&head, payload].concat(), encrypted);
    }

    fn send_frame(&mut self, ethernet: &[u8], protected: bool) {
        let Some(partner) = &self.partner else { return };
        let link = Link { station: self.address, access_point: partner.addr, protected };
        let head = link.wrap(ethernet, false).unwrap();
        let mut frame = head.as_bytes()[..26].to_vec();
        let mut body = [&head.as_bytes()[26..], &ethernet[12..]].concat();
        if protected {
            frame[1] |= 0x40;
            let Some((key, sent)) = &mut self.pair else {
                return self.broken.push("a protected frame without a key".into());
            };
            *sent += 1;
            let check = ccmp_seal(key, &frame, *sent, &mut body).unwrap();
            frame.extend_from_slice(&ccmp_header(*sent, 0));
            frame.extend_from_slice(&body);
            frame.extend_from_slice(&check);
        } else {
            frame.extend_from_slice(&body);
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
            return self.receiving(now, |receive, out| receive.advance(flow, start, now, out));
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
                    whole.truncate(header.len + 8);
                    whole.extend_from_slice(&text);
                }
                let Some(arrival) = Arrival::read(&header, &frame[header.len..]) else { return };
                let item = Waiting { frame: whole, header, packet: arrival.packet };
                self.receiving(now, |receive, out| receive.accept(arrival, item, now, out));
            }
            _ => {}
        }
    }

    /// Deciphers a frame's body. `None`: no such key, or the check does not hold.
    fn open(&self, frame: &[u8], header: &Header) -> Option<((u64, u8), Vec<u8>)> {
        let (head, body) = frame.split_at(header.len);
        let sealed = read_ccmp_header(body)?;
        let key = match sealed.1 {
            0 => &self.pair.as_ref()?.0,
            index => self.group.get(usize::from(index))?.as_ref()?,
        };
        let (text, check) = body.get(8..)?.split_last_chunk::<8>()?;
        let mut text = text.to_vec();
        ccmp_open(key, head, sealed.0, &mut text, check).then_some((sealed, text))
    }

    /// Does something with the receiving order, then takes what came out of it.
    fn receiving(&mut self, now: u64, work: impl FnOnce(&mut Receive<Waiting>, &mut Out<'_>)) {
        let mut done = Vec::new();
        let mut take = |item, fate| done.push((item, fate));
        work(&mut self.receive, &mut (&mut take as Out<'_>));
        for (item, fate) in done {
            match fate {
                Fate::Deliver => self.deliver(item, now),
                Fate::Drop(drop) => self.dropped.push(drop),
            }
        }
    }

    fn deliver(&mut self, item: Waiting, now: u64) {
        let Waiting { mut frame, mut header, packet } = item;
        let Some(partner) = &self.partner else { return };
        let protected = self.pair.is_some();
        let link = Link { station: self.address, access_point: partner.addr, protected };
        if header.fragment != 0 || header.more_fragments {
            let end = frame.len();
            match self.parts.add(&frame, &header, end, packet) {
                Some(whole) => frame = whole,
                None => return,
            }
            header.fragment = 0;
        }
        let mut got = Vec::new();
        let end = frame.len();
        let result = link.unwrap(&mut frame, &header, end, |frame, packet| {
            got.push((packet.kind, frame[packet.range.start + 14..packet.range.end].to_vec()));
        });
        if let Err(refusal) = result {
            self.refused.push(refusal);
        }
        for (kind, payload) in got {
            if kind == KEY_FRAME {
                let event = Event::Key { frame: &payload, protected: header.protected };
                self.handle(event, now);
            } else if self.port {
                self.delivered.push((kind, payload));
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
        let own = [self.station.next_deadline(), self.receive.next_deadline(), scan, limit];
        own.into_iter().flatten().min().unwrap_or(u64::MAX)
    }

    pub fn tick(&mut self, now: u64) {
        if self.scan.as_ref().is_some_and(|scan| scan.until <= now) {
            if let Some(scan) = &mut self.scan {
                scan.at += 1;
            }
            self.stop(now);
        }
        if self.receive.next_deadline().is_some_and(|deadline| deadline <= now) {
            self.receiving(now, |receive, out| receive.tick(now, out));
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
