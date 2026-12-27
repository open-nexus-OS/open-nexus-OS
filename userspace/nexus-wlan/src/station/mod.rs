// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the station: one attempt to join one network, and the connection that comes of it. It
//! takes events and pushes actions; the driver carries them out in their order. It keeps what the
//! radio heard, asks the rules before every frame, and holds one network's key while it needs it.
//! `station/event.rs` is what goes in and comes out; `station/link.rs` is the joined half: what the
//! access point says once the keys are in place.
//! OWNERS: @runtime @security
//! STATUS: Experimental (TASK-0249 P1)
//! TEST_COVERAGE: model/tests/*.rs (against the model access point)

mod event;
mod link;

use alloc::vec::Vec;

use crate::addr::Addr;
use crate::crypto::kdf_sha256;
use crate::frame::{self, AssociationResponse, Authentication, Beacon, Header, Kind, Subtype};
use crate::ie::{find, Choice, KeyManagement};
use crate::rates::Capabilities;
use crate::record::Failure;
use crate::regulatory::{Band, Channel, Country, Gate, Span};
use crate::rsn::{Handshake, Setup};
use crate::scan::{plan, Row, Security, Table};

pub use event::{Action, Direction, Event, Join, Loss, Mind, Outcome, Partner, Radio, Slot};
use link::Link;

const MILLISECOND: u64 = 1_000_000;
/// An access point answers an authentication or association frame within a few milliseconds.
const ANSWER_WAIT: u64 = 200 * MILLISECOND;
const TRIES: u8 = 3;
/// The whole key handshake: an access point repeats its message once a second, four times.
const KEYS_WAIT: u64 = 5_000 * MILLISECOND;
/// The longest an access point may ask to come back later.
const COME_BACK_MAX: u64 = 2_000 * MILLISECOND;
/// Status "refused for now, come back".
const STATUS_COME_BACK: u16 = 30;
const TIMEOUT_ELEMENT: u8 = 56;
/// Reason "the station leaves".
pub(crate) const REASON_LEAVING: u16 = 3;

/// Where the attempt stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Authenticating { tries: u8, until: u64 },
    Associating { tries: u8, until: u64 },
    Keys { until: u64 },
    Joined,
}

/// One network being joined or in use.
struct Attempt {
    join: Join,
    row: Row,
    /// Access points of the same network not tried yet, the best last.
    others: Vec<Addr>,
    choice: Option<Choice>,
    /// Our security element, as sent.
    element: Vec<u8>,
    handshake: Option<Handshake>,
    common: Capabilities,
    span: Span,
    phase: Phase,
    link: Link,
}

/// The scan of the chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scanning {
    No,
    Runs,
    /// It was told to end.
    Stopping {
        /// Another one is wanted behind it.
        again: bool,
    },
}

pub struct Station {
    radio: Radio,
    gate: Gate,
    region: Option<Country>,
    table: Table,
    scan: Scanning,
    /// The network to join once the scan that was stopped for it is over: a chip is on one
    /// channel at a time.
    held: Option<Join>,
    attempt: Option<Attempt>,
    /// Nonces made from the join's seed.
    nonces: u64,
}

impl Station {
    #[must_use]
    pub fn new(radio: Radio) -> Station {
        let gate = Gate::new(radio.country);
        Station {
            radio,
            gate,
            region: None,
            table: Table::new(),
            scan: Scanning::No,
            held: None,
            attempt: None,
            nonces: 0,
        }
    }

    /// What was heard, for the choice of a network.
    #[must_use]
    pub fn table(&self) -> &Table {
        &self.table
    }

    #[must_use]
    pub fn next_deadline(&self) -> Option<u64> {
        let attempt = self.attempt.as_ref()?;
        let phase = match attempt.phase {
            Phase::Authenticating { until, .. }
            | Phase::Associating { until, .. }
            | Phase::Keys { until } => Some(until),
            Phase::Joined => None,
        };
        [phase, attempt.link.next_deadline()].into_iter().flatten().min()
    }

    pub fn handle(&mut self, event: Event<'_>, now: u64, out: &mut Vec<Action>) {
        match event {
            Event::Management { frame, channel, signal, packet } => {
                self.management(frame, channel, signal, packet, now, out);
            }
            Event::Key { frame, protected } => self.key(frame, protected, now, out),
            Event::Scan => self.scan(now, out),
            Event::ScanDone => self.scanned(now, out),
            Event::BeaconsLost => self.beacons_lost(now, out),
            Event::Join(join) => self.join(join, now, out),
            Event::Leave => {
                self.held = None;
                self.leave(out);
                self.stop_scan(out);
            }
            Event::Region(region) => {
                self.region = region;
                if self.attempt.is_none() {
                    self.gate.set_country(region);
                    out.push(Action::Rules(self.gate));
                }
            }
            Event::Deadline => self.deadline(now, out),
        }
    }

    fn scan(&mut self, now: u64, out: &mut Vec<Action>) {
        match self.scan {
            Scanning::No => {}
            // The one that runs is the answer.
            Scanning::Runs => return,
            Scanning::Stopping { .. } => {
                self.scan = Scanning::Stopping { again: true };
                return;
            }
        }
        let joined = self.attempt.as_ref();
        self.gate.begin_scan(joined.map(|attempt| attempt.span));
        let keep = joined.map(|attempt| attempt.row.addr);
        // What the last two scans did not hear is gone.
        self.table.expire(now.saturating_sub(SCAN_MEMORY), keep);
        self.scan = Scanning::Runs;
        out.push(Action::Rules(self.gate));
        out.push(Action::Scan(plan(&self.gate, self.radio.asks)));
    }

    fn stop_scan(&mut self, out: &mut Vec<Action>) {
        if self.scan != Scanning::No {
            if self.scan == Scanning::Runs {
                out.push(Action::StopScan);
            }
            self.scan = Scanning::Stopping { again: false };
        }
    }

    fn scanned(&mut self, now: u64, out: &mut Vec<Action>) {
        let was = core::mem::replace(&mut self.scan, Scanning::No);
        match was {
            Scanning::No => {}
            Scanning::Stopping { again: true } => self.scan(now, out),
            _ => out.push(Action::Outcome(Outcome::Scanned)),
        }
        if let Some(join) = self.held.take() {
            self.begin(join, now, out);
        }
    }

    /// The signal of the access point in use, as its beacons bring it.
    #[must_use]
    pub fn signal(&self) -> Option<i8> {
        let attempt = self.attempt.as_ref().filter(|attempt| attempt.phase == Phase::Joined)?;
        self.table.row(attempt.row.addr).map(|row| row.signal)
    }

    /// The probe request of a scan's stop on `band`, asking for every network. The driver sends it
    /// where the plan says so.
    #[must_use]
    pub fn probe(&self, address: Addr, band: Band) -> Vec<u8> {
        let rates = self.radio.capabilities.legacy_rates(band);
        frame::probe_request(Addr::BROADCAST, address, b"", &rates)
    }

    fn join(&mut self, join: Join, now: u64, out: &mut Vec<Action>) {
        self.leave(out);
        self.stop_scan(out);
        match self.scan {
            Scanning::No => self.begin(join, now, out),
            _ => self.held = Some(join),
        }
    }

    fn begin(&mut self, join: Join, now: u64, out: &mut Vec<Action>) {
        let keyed = join.security == Security::Passphrase && join.key.is_some();
        if !keyed && join.security != Security::Open {
            out.push(Action::Outcome(Outcome::Failed(Failure::Unsupported)));
            return;
        }
        let mut others: Vec<Addr> =
            self.table.candidates(&join.name, join.security).iter().map(|row| row.addr).collect();
        others.reverse();
        self.next_candidate(join, others, Failure::NotInReach, now, out);
    }

    /// Begins with the next access point of the network; `failure` is said when none is left.
    fn next_candidate(
        &mut self,
        join: Join,
        mut others: Vec<Addr>,
        mut failure: Failure,
        now: u64,
        out: &mut Vec<Action>,
    ) {
        while let Some(addr) = others.pop() {
            let Some(row) = self.table.row(addr).cloned() else { continue };
            let choice = match row.rsn {
                Some(rsn) if join.security == Security::Passphrase => Some(Choice {
                    // The older hash only where the network offers nothing newer.
                    management: if rsn.passphrase_sha256 {
                        KeyManagement::PassphraseSha256
                    } else {
                        KeyManagement::Passphrase
                    },
                    protection: rsn.protection_capable,
                }),
                _ => None,
            };
            self.gate.set_country(row.country.or(self.region));
            let common = self.radio.capabilities.common(&row.capabilities);
            let span = row.operation.span(&common, &self.gate);
            let Ok(permit) = self.gate.transmit(span) else {
                failure = Failure::Rules;
                continue;
            };
            let limit = row.limit.map_or(permit.limit, |limit| limit.min(permit.limit));
            let element = match (choice, row.rsn) {
                (Some(choice), Some(rsn)) => choice.element(&rsn),
                _ => Vec::new(),
            };
            out.push(Action::Rules(self.gate));
            out.push(Action::Address(join.address));
            out.push(Action::Tune { span, limit });
            out.push(Action::Partner(Some(Partner {
                addr,
                number: 0,
                interval: row.interval,
                common,
                encrypted: choice.is_some(),
            })));
            let until = now + ANSWER_WAIT;
            let attempt = Attempt {
                join,
                row,
                others,
                choice,
                element,
                handshake: None,
                common,
                span,
                phase: Phase::Authenticating { tries: TRIES, until },
                link: Link::default(),
            };
            let request = frame::authentication_request(attempt.join.address, addr);
            self.attempt = Some(attempt);
            self.send(request, false, out);
            return;
        }
        self.gate.set_country(self.region);
        out.push(Action::Rules(self.gate));
        out.push(Action::Outcome(Outcome::Failed(failure)));
    }

    /// Sends a management frame if the rules allow it on the channel in use.
    fn send(&self, frame: Vec<u8>, protected: bool, out: &mut Vec<Action>) {
        let Some(attempt) = &self.attempt else { return };
        if self.gate.transmit(attempt.span).is_ok() {
            out.push(Action::Send { frame, protected });
        }
    }

    fn management(
        &mut self,
        frame: &[u8],
        channel: Channel,
        signal: i8,
        packet: Option<u64>,
        now: u64,
        out: &mut Vec<Action>,
    ) {
        let Some(header) = Header::parse(frame).filter(|header| header.kind == Kind::Management)
        else {
            return;
        };
        let body = frame.get(header.len..).unwrap_or(&[]);
        let kind = header.management();
        if matches!(kind, Subtype::Beacon | Subtype::ProbeResponse) {
            let keep = self.attempt.as_ref().map(|attempt| attempt.row.addr);
            if let Some(row) = Row::read(header.third, body, channel, signal, now) {
                self.gate.heard(row.operation.whole());
                self.table.insert(row, keep);
            }
            if keep == Some(header.third) {
                if let Some(beacon) = Beacon::parse(body) {
                    self.partner_heard(beacon.elements, channel, now, out);
                }
            }
            return;
        }
        let Some(attempt) = &self.attempt else { return };
        let ours = header.receiver == attempt.join.address || header.receiver.is_group();
        let theirs = header.transmitter == attempt.row.addr && header.third == attempt.row.addr;
        if !ours || !theirs {
            return;
        }
        match kind {
            Subtype::Authentication if !header.receiver.is_group() => {
                self.authenticated(body, now, out);
            }
            Subtype::AssociationResponse if !header.receiver.is_group() => {
                self.associated(body, now, out);
            }
            Subtype::Deauthentication | Subtype::Disassociation | Subtype::Action => {
                self.robust(kind, &header, frame, packet, now, out);
            }
            _ => {}
        }
    }

    fn authenticated(&mut self, body: &[u8], now: u64, out: &mut Vec<Action>) {
        let Some(attempt) = &mut self.attempt else { return };
        let Phase::Authenticating { .. } = attempt.phase else { return };
        let Some(answer) = Authentication::parse(body) else { return };
        if (answer.algorithm, answer.step) != (0, 2) {
            return;
        }
        if answer.status != 0 {
            return self.failed(Failure::Refused, now, out);
        }
        attempt.phase = Phase::Associating { tries: TRIES, until: now + ANSWER_WAIT };
        self.ask_association(out);
    }

    fn ask_association(&self, out: &mut Vec<Action>) {
        let Some(attempt) = &self.attempt else { return };
        let band = attempt.span.primary().band();
        let mut extra = attempt.element.clone();
        extra.extend_from_slice(match band {
            Band::Two => &self.radio.two,
            Band::Five => &self.radio.five,
        });
        // "Infrastructure", short slots, and "encrypts" when the network does.
        let mut capability = 0x0001 | attempt.row.capability & 0x0420;
        if attempt.choice.is_some() {
            capability |= Beacon::PRIVACY;
        }
        let request = frame::association_request(
            attempt.join.address,
            attempt.row.addr,
            capability,
            &attempt.join.name,
            &self.radio.capabilities.legacy_rates(band),
            &extra,
        );
        self.send(request, false, out);
    }

    fn associated(&mut self, body: &[u8], now: u64, out: &mut Vec<Action>) {
        let radio = self.radio.capabilities;
        let Some(attempt) = &mut self.attempt else { return };
        let Phase::Associating { tries, .. } = attempt.phase else { return };
        let Some(answer) = AssociationResponse::parse(body) else { return };
        if answer.status == STATUS_COME_BACK && tries > 1 {
            // It still holds our keys from before and is asking whether they are in use.
            let wait = find(answer.elements, TIMEOUT_ELEMENT, 5..=5)
                .filter(|element| element.data[0] == 3)
                .and_then(|element| element.data[1..].first_chunk().copied())
                .map_or(ANSWER_WAIT, |units| {
                    u64::from(u32::from_le_bytes(units)).saturating_mul(1_024_000)
                });
            let until = now + wait.min(COME_BACK_MAX);
            attempt.phase = Phase::Associating { tries: tries - 1, until };
            return;
        }
        if answer.status != 0 || answer.number == 0 {
            return self.failed(Failure::Refused, now, out);
        }
        let told = Capabilities::read(answer.elements);
        if told != Capabilities::default() {
            attempt.common = radio.common(&told);
        }
        out.push(Action::Partner(Some(Partner {
            addr: attempt.row.addr,
            number: answer.number,
            interval: attempt.row.interval,
            common: attempt.common,
            encrypted: attempt.choice.is_some(),
        })));
        let (Some(choice), Some(key)) = (attempt.choice, attempt.join.key.clone()) else {
            return self.joined(out);
        };
        attempt.handshake = Handshake::new(Setup {
            key,
            management: choice.management,
            protection: choice.protection,
            access_point: attempt.row.addr,
            station: attempt.join.address,
            our_element: &attempt.element,
            their_element: &attempt.row.rsn_element,
        });
        attempt.phase = Phase::Keys { until: now + KEYS_WAIT };
        if attempt.handshake.is_none() {
            self.failed(Failure::Unsupported, now, out);
        }
    }

    fn key(&mut self, frame: &[u8], protected: bool, now: u64, out: &mut Vec<Action>) {
        let count = self.nonces;
        self.nonces += 1;
        let Some(attempt) = &mut self.attempt else { return };
        let Some(handshake) = &mut attempt.handshake else { return };
        let mut fresh = [0u8; 32];
        kdf_sha256(attempt.join.seed.expose(), b"nonce", &count.to_le_bytes(), &mut fresh);
        let step = match handshake.receive(frame, protected, &fresh) {
            Ok(step) => step,
            Err(rejected) if rejected.is_fatal() => {
                return self.failed(Failure::Refused, now, out);
            }
            Err(_) => return,
        };
        out.push(Action::SendKey {
            frame: step.answer.as_bytes().to_vec(),
            protected: step.answer.protected,
        });
        if let Some(key) = step.pair {
            attempt.link.new_pair_key();
            out.push(Action::Install { slot: Slot::Pair, key, packet: 0 });
        }
        if let Some(group) = step.group {
            let slot = Slot::Group(group.index);
            out.push(Action::Install { slot, key: group.key, packet: group.packet_number });
        }
        if let Some(group) = step.management {
            attempt.link.management_key(group.index, group.key.clone(), group.packet_number);
            let slot = Slot::Management(group.index);
            out.push(Action::Install { slot, key: group.key, packet: group.packet_number });
        }
        let complete = handshake.is_complete();
        if complete && matches!(attempt.phase, Phase::Keys { .. }) {
            self.joined(out);
        }
    }

    fn joined(&mut self, out: &mut Vec<Action>) {
        let Some(attempt) = &mut self.attempt else { return };
        attempt.phase = Phase::Joined;
        attempt.others.clear();
        let signal = self.table.row(attempt.row.addr).map_or(attempt.row.signal, |row| row.signal);
        let band = attempt.span.primary().band();
        out.push(Action::Port(true));
        out.push(Action::Outcome(Outcome::Joined { band, signal }));
        self.offer_aggregates(out);
    }

    fn deadline(&mut self, now: u64, out: &mut Vec<Action>) {
        let Some(attempt) = &mut self.attempt else { return };
        match attempt.phase {
            Phase::Authenticating { tries, until } if until <= now => {
                if tries <= 1 {
                    return self.failed(Failure::Timeout, now, out);
                }
                let until = now + ANSWER_WAIT;
                attempt.phase = Phase::Authenticating { tries: tries - 1, until };
                let request = frame::authentication_request(attempt.join.address, attempt.row.addr);
                self.send(request, false, out);
            }
            Phase::Associating { tries, until } if until <= now => {
                if tries <= 1 {
                    return self.failed(Failure::Timeout, now, out);
                }
                let until = now + ANSWER_WAIT;
                attempt.phase = Phase::Associating { tries: tries - 1, until };
                self.ask_association(out);
            }
            Phase::Keys { until } if until <= now => {
                let failure = self.keys_failure();
                self.failed(failure, now, out);
            }
            _ => self.link_deadline(now, out),
        }
    }

    /// What a key handshake that ends now says: our proof went out and nothing valid came back,
    /// so the two sides hold different keys; or the access point never began.
    fn keys_failure(&self) -> Failure {
        let handshake = self.attempt.as_ref().and_then(|attempt| attempt.handshake.as_ref());
        match handshake {
            Some(handshake) if handshake.waits_for_proof() => Failure::WrongKey,
            _ => Failure::Timeout,
        }
    }

    /// The attempt failed: the network's next access point, unless the key is what failed.
    fn failed(&mut self, failure: Failure, now: u64, out: &mut Vec<Action>) {
        let Some(attempt) = self.attempt.take() else { return };
        let associated = matches!(attempt.phase, Phase::Keys { .. });
        self.drop_partner(&attempt, associated, out);
        let others = if failure == Failure::WrongKey { Vec::new() } else { attempt.others };
        self.next_candidate(attempt.join, others, failure, now, out);
    }

    /// The connection ended without our doing.
    fn lost(&mut self, loss: Loss, out: &mut Vec<Action>) {
        let Some(attempt) = self.attempt.take() else { return };
        self.drop_partner(&attempt, false, out);
        self.idle(out);
        out.push(Action::Outcome(Outcome::Lost(loss)));
    }

    fn leave(&mut self, out: &mut Vec<Action>) {
        let Some(attempt) = self.attempt.take() else { return };
        self.drop_partner(&attempt, true, out);
        self.idle(out);
    }

    /// Without a network the region's rules hold again.
    fn idle(&mut self, out: &mut Vec<Action>) {
        self.gate.reopen();
        self.gate.set_country(self.region);
        out.push(Action::Rules(self.gate));
    }

    /// Says goodbye if the access point still counts us in, and takes back what the chip was given.
    fn drop_partner(&self, attempt: &Attempt, goodbye: bool, out: &mut Vec<Action>) {
        if attempt.phase == Phase::Joined {
            out.push(Action::Port(false));
        }
        if goodbye && self.gate.transmit(attempt.span).is_ok() {
            let frame =
                frame::deauthentication(attempt.join.address, attempt.row.addr, REASON_LEAVING);
            out.push(Action::Send { frame, protected: attempt.protects_management() });
        }
        out.push(Action::RemoveKeys);
        out.push(Action::Partner(None));
    }
}

impl Mind for Station {
    fn handle(&mut self, event: Event<'_>, now: u64, out: &mut Vec<Action>) {
        Station::handle(self, event, now, out);
    }

    fn next_deadline(&self) -> Option<u64> {
        Station::next_deadline(self)
    }

    fn probe(&self, address: Addr, band: Band) -> Vec<u8> {
        Station::probe(self, address, band)
    }
}

/// Rows older than this are dropped at the next scan.
const SCAN_MEMORY: u64 = 30_000 * MILLISECOND;

impl Attempt {
    /// Management frames of this connection are protected from here on.
    fn protects_management(&self) -> bool {
        self.choice.is_some_and(|choice| choice.protection)
            && self.handshake.as_ref().is_some_and(Handshake::is_complete)
    }
}
