// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the joined half of the station. Anybody can send a frame that says "you are thrown
//! out"; on a network with protected management frames only one that proves itself counts, and
//! one that does not makes the station ask whether its keys are still good. A channel switch is
//! obeyed, and nothing is sent on the old channel after it.
//! OWNERS: @runtime @security
//! STATUS: Experimental (TASK-0249 P1)
//! TEST_COVERAGE: model/tests/link.rs

use alloc::vec::Vec;

use super::{Action, Direction, Loss, Phase, Station, MILLISECOND};
use crate::addr::Addr;
use crate::cipher::{bip_open, read_bip};
use crate::crypto::Secret;
use crate::frame::{self, Action as Asked, Header, Subtype};
use crate::ie::{channel_switch, ChannelSwitch};
use crate::rates::Generation;
use crate::record::Failure;
use crate::regulatory::{Channel, Span};

/// The question about the keys: how often and how far apart (the standard's 201 units).
const QUERY_WAIT: u64 = 206 * MILLISECOND;
const QUERY_TRIES: u8 = 5;
/// Asking an access point that has gone quiet.
const SILENCE_WAIT: u64 = 100 * MILLISECOND;
const SILENCE_TRIES: u8 = 4;
/// How long the access point may take to appear on its new channel.
const ARRIVAL_WAIT: u64 = 1_500 * MILLISECOND;
/// Reasons by which an access point says "I do not know you".
const REASONS_UNKNOWN: [u16; 2] = [6, 7];
/// The flow of ordinary traffic: the only one the station itself offers to send in aggregates.
const ORDINARY: u8 = 0;
const STATUS_DECLINED: u16 = 37;

struct Repeat {
    left: u8,
    until: u64,
}

struct Switch {
    to: Channel,
    /// Before it: when to change. After it: when to give up.
    until: u64,
    changed: bool,
}

#[derive(Default)]
pub(super) struct Link {
    /// The last packet number of a protected management frame sent to this station alone.
    alone: u64,
    /// The keys that check frames sent to all, at index 4 and 5, with the last packet number.
    group: [Option<(Secret<16>, u64)>; 2],
    /// The first number of the question that is open: an answer to any of its repeats counts.
    query: Option<(u16, Repeat)>,
    queries: u16,
    silence: Option<Repeat>,
    switch: Option<Switch>,
    /// The number of the last offer of aggregates, until it is answered.
    offer: Option<u8>,
    offers: u8,
}

impl Link {
    pub(super) fn next_deadline(&self) -> Option<u64> {
        let query = self.query.as_ref().map(|(_, repeat)| repeat.until);
        let silence = self.silence.as_ref().map(|repeat| repeat.until);
        let switch = self.switch.as_ref().map(|switch| switch.until);
        [query, silence, switch].into_iter().flatten().min()
    }

    pub(super) fn new_pair_key(&mut self) {
        self.alone = 0;
    }

    pub(super) fn management_key(&mut self, index: u8, key: Secret<16>, packet: u64) {
        let slot = usize::from(index).checked_sub(4).and_then(|at| self.group.get_mut(at));
        if let Some(slot) = slot {
            *slot = Some((key, packet));
        }
    }

    /// Whether a frame to all carries a valid check with a number not seen before.
    fn proves_itself(&mut self, frame: &[u8]) -> bool {
        let Some((index, packet, _)) = read_bip(frame) else { return false };
        let slot = usize::from(index).checked_sub(4).and_then(|at| self.group.get_mut(at));
        let Some(Some((key, last))) = slot else { return false };
        if packet <= *last || !bip_open(key, frame) {
            return false;
        }
        *last = packet;
        true
    }
}

impl Station {
    /// A deauthentication, disassociation or action frame from our access point.
    pub(super) fn robust(
        &mut self,
        kind: Subtype,
        header: &Header,
        frame: &[u8],
        packet: Option<u64>,
        now: u64,
        out: &mut Vec<Action>,
    ) {
        let Some(attempt) = &mut self.attempt else { return };
        let protected = attempt.protects_management();
        let proven = if !protected {
            true
        } else if header.receiver.is_group() {
            attempt.link.proves_itself(frame)
        } else {
            let link = &mut attempt.link;
            let newer = packet.filter(|packet| *packet > link.alone);
            newer.inspect(|packet| link.alone = *packet).is_some()
        };
        let body = frame.get(header.len..).unwrap_or(&[]);
        if kind == Subtype::Action {
            if proven && attempt.phase == Phase::Joined {
                self.asked(body, protected, now, out);
            }
            return;
        }
        let Some(reason) = frame::reason(body) else { return };
        if !proven {
            // Forged, or from an access point that restarted and lost our keys: ask.
            if REASONS_UNKNOWN.contains(&reason) && attempt.link.query.is_none() {
                self.query(None, QUERY_TRIES, now, out);
            }
            return;
        }
        match attempt.phase {
            Phase::Joined => self.lost(Loss::Told(reason), now, out),
            Phase::Keys { .. } => {
                let failure = match self.keys_failure() {
                    Failure::WrongKey => Failure::WrongKey,
                    _ => Failure::Refused,
                };
                self.failed(failure, now, out);
            }
            // It ends what stood before: an access point that still counted this station in says so
            // to its new request, and then answers that. A refusal has a status of its own.
            Phase::Authenticating { .. } => {}
            Phase::Associating { .. } if kind == Subtype::Disassociation => {}
            Phase::Associating { .. } => self.failed(Failure::Refused, now, out),
        }
    }

    fn asked(&mut self, body: &[u8], protected: bool, now: u64, out: &mut Vec<Action>) {
        let window = self.radio.window;
        let Some(attempt) = &mut self.attempt else { return };
        let (own, partner) = (attempt.join.address, attempt.row.addr);
        let Some(action) = Asked::parse(body) else { return };
        match action {
            Asked::QueryRequest(number) => {
                self.send(frame::query(own, partner, true, number), protected, out);
            }
            Asked::QueryResponse(number) => {
                let link = &mut attempt.link;
                let last = link.queries;
                link.query
                    .take_if(|(first, _)| number.wrapping_sub(*first) <= last.wrapping_sub(*first));
            }
            Asked::ChannelSwitch(elements) => {
                if let Some(switch) = channel_switch(elements) {
                    self.switch_announced(switch, now, out);
                }
            }
            Asked::AddAggregate { token, flow, size, start } => {
                let size = if size == 0 { window } else { size.min(window) };
                let status = if window == 0 { STATUS_DECLINED } else { 0 };
                if status == 0 {
                    let direction = Direction::Receive;
                    out.push(Action::Aggregate { direction, flow, start, size });
                }
                let answer = frame::aggregate_answer(own, partner, token, status, flow, size);
                self.send(answer, protected, out);
            }
            Asked::AggregateAnswer { token, status, flow, size } => {
                if attempt.link.offer != Some(token) || flow != ORDINARY {
                    return;
                }
                attempt.link.offer = None;
                if status == 0 {
                    let size = if size == 0 { window } else { size.min(window) };
                    let direction = Direction::Send;
                    out.push(Action::Aggregate { direction, flow, start: 0, size });
                }
            }
            Asked::EndAggregate { flow, by_sender } => {
                let direction = if by_sender { Direction::Receive } else { Direction::Send };
                out.push(Action::StopAggregate { direction, flow });
            }
            Asked::Other => {}
        }
    }

    /// Offers to send the ordinary flow in aggregates, once per connection.
    pub(super) fn offer_aggregates(&mut self, out: &mut Vec<Action>) {
        let window = self.radio.window;
        let Some(attempt) = &mut self.attempt else { return };
        if window == 0 || attempt.common.generation() == Generation::Legacy {
            return;
        }
        attempt.link.offers = attempt.link.offers.wrapping_add(1);
        let token = attempt.link.offers;
        attempt.link.offer = Some(token);
        let (own, partner) = (attempt.join.address, attempt.row.addr);
        let protected = attempt.protects_management();
        let offer = frame::aggregate_offer(own, partner, token, ORDINARY, window);
        self.send(offer, protected, out);
    }

    fn query(&mut self, first: Option<u16>, left: u8, now: u64, out: &mut Vec<Action>) {
        let Some(attempt) = &mut self.attempt else { return };
        attempt.link.queries = attempt.link.queries.wrapping_add(1);
        let number = attempt.link.queries;
        let repeat = Repeat { left, until: now + QUERY_WAIT };
        attempt.link.query = Some((first.unwrap_or(number), repeat));
        let request = frame::query(attempt.join.address, attempt.row.addr, false, number);
        self.send(request, true, out);
    }

    /// The chip has not heard the access point for a while: ask it directly.
    pub(super) fn beacons_lost(&mut self, now: u64, out: &mut Vec<Action>) {
        let Some(attempt) = &self.attempt else { return };
        let idle = attempt.link.silence.is_none() && attempt.link.switch.is_none();
        if attempt.phase == Phase::Joined && idle {
            self.call(SILENCE_TRIES, now, out);
        }
    }

    fn call(&mut self, left: u8, now: u64, out: &mut Vec<Action>) {
        let rates = self.radio.capabilities;
        let Some(attempt) = &mut self.attempt else { return };
        attempt.link.silence = Some(Repeat { left, until: now + SILENCE_WAIT });
        let rates = rates.legacy_rates(attempt.span.primary().band());
        let (own, partner): (Addr, Addr) = (attempt.join.address, attempt.row.addr);
        let name = attempt.join.name;
        self.send(frame::probe_request(partner, own, name.as_bytes(), &rates), false, out);
    }

    /// A beacon or a probe response of our access point.
    pub(super) fn partner_heard(
        &mut self,
        elements: &[u8],
        channel: Channel,
        now: u64,
        out: &mut Vec<Action>,
    ) {
        let Some(attempt) = &mut self.attempt else { return };
        if attempt.phase != Phase::Joined {
            return;
        }
        attempt.link.silence = None;
        let arrived = attempt
            .link
            .switch
            .as_ref()
            .is_some_and(|switch| switch.changed && switch.to == channel);
        if arrived {
            attempt.link.switch = None;
            self.arrived(now, out);
        } else if let Some(switch) = channel_switch(elements) {
            self.switch_announced(switch, now, out);
        }
    }

    fn switch_announced(&mut self, switch: ChannelSwitch, now: u64, out: &mut Vec<Action>) {
        let Some(attempt) = &mut self.attempt else { return };
        if attempt.link.switch.is_some() {
            return;
        }
        let known = Channel::from_number(switch.channel);
        let Some(to) = known.filter(|to| self.gate.listen(Span::narrow(*to))) else {
            return self.lost(Loss::Moved, now, out);
        };
        if to == attempt.span.primary() {
            return;
        }
        let interval = u64::from(attempt.row.interval) * 1_024_000;
        let until = now + u64::from(switch.beacons) * interval;
        attempt.link.switch = Some(Switch { to, until, changed: false });
        if switch.quiet {
            self.gate.close(attempt.span);
            out.push(Action::Rules(self.gate));
            out.push(Action::Port(false));
        }
    }

    /// The moment of the switch: off the old channel, listening on the new one.
    fn change(&mut self, to: Channel, now: u64, out: &mut Vec<Action>) {
        let Some(attempt) = &mut self.attempt else { return };
        self.gate.close(attempt.span);
        attempt.span = Span::narrow(to);
        attempt.link.switch = Some(Switch { to, until: now + ARRIVAL_WAIT, changed: true });
        out.push(Action::Port(false));
        out.push(Action::Rules(self.gate));
        let limit = self.gate.transmit(attempt.span).map_or(0, |permit| permit.limit);
        out.push(Action::Tune { span: attempt.span, limit });
    }

    /// The access point is heard on its new channel, so it checked it: go on as wide as before.
    fn arrived(&mut self, now: u64, out: &mut Vec<Action>) {
        let Some(attempt) = &mut self.attempt else { return };
        self.gate.reopen();
        let row = self.table.row(attempt.row.addr);
        let span = row.map_or(attempt.span, |row| row.operation.span(&attempt.common, &self.gate));
        let Ok(permit) = self.gate.transmit(span) else { return self.lost(Loss::Moved, now, out) };
        attempt.span = span;
        let limit = row.and_then(|row| row.limit).map_or(permit.limit, |l| l.min(permit.limit));
        out.push(Action::Rules(self.gate));
        out.push(Action::Tune { span, limit });
        out.push(Action::Port(true));
    }

    pub(super) fn link_deadline(&mut self, now: u64, out: &mut Vec<Action>) {
        let Some(attempt) = &mut self.attempt else { return };
        let link = &mut attempt.link;
        if let Some(switch) = link.switch.take_if(|switch| switch.until <= now) {
            if switch.changed {
                return self.lost(Loss::Moved, now, out);
            }
            return self.change(switch.to, now, out);
        }
        let over = |repeat: &Repeat| repeat.until <= now;
        if let Some((first, repeat)) = link.query.take_if(|(_, repeat)| over(repeat)) {
            if repeat.left <= 1 {
                return self.lost(Loss::Silent, now, out);
            }
            return self.query(Some(first), repeat.left - 1, now, out);
        }
        if let Some(repeat) = link.silence.take_if(|repeat| over(repeat)) {
            if repeat.left <= 1 {
                return self.lost(Loss::Silent, now, out);
            }
            self.call(repeat.left - 1, now, out);
        }
    }
}
