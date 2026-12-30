// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the air between the model radio and the model access points, and the clock of both.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0249 P1)

use alloc::vec::Vec;

use nexus_wlan::station::{Action, Event, Mind, Outcome, Station};

use crate::access_point::AccessPoint;
use crate::radio::Radio;

pub const MILLISECOND: u64 = 1_000_000;
/// The way of a frame: its own length on the air and the answer's gap.
const WAY: u64 = 200_000;

/// What the air does to frames, in thousandths.
#[derive(Clone, Copy, Debug, Default)]
pub struct Weather {
    pub lost: u16,
    pub twice: u16,
    /// Held up by up to [`Weather::delay`].
    pub late: u16,
    /// Milliseconds.
    pub delay: u16,
}

struct Flight {
    at: u64,
    channel: u8,
    signal: i8,
    to_station: bool,
    frame: Vec<u8>,
}

pub struct World<S = Station> {
    pub now: u64,
    pub radio: Radio<S>,
    pub points: Vec<AccessPoint>,
    pub weather: Weather,
    flights: Vec<Flight>,
    /// Data for the station while a scan has its radio elsewhere: the access point was told of the
    /// absence and sends it once the radio is back.
    held: Vec<Flight>,
    chance: u64,
    /// Every frame the station sent, with its instant and channel.
    pub sent: Vec<(u64, u8, Vec<u8>)>,
}

impl<S: Mind> World<S> {
    #[must_use]
    pub fn new(station: S, points: Vec<AccessPoint>, seed: u64) -> World<S> {
        World {
            now: 1_000 * MILLISECOND,
            radio: Radio::new(station),
            points,
            weather: Weather::default(),
            flights: Vec::new(),
            held: Vec::new(),
            chance: seed | 1,
            sent: Vec::new(),
        }
    }

    /// Another chance from here on.
    pub fn set_chance(&mut self, seed: u64) {
        self.chance = seed | 1;
    }

    fn thousandth(&mut self) -> u16 {
        // xorshift: enough for weather.
        self.chance ^= self.chance << 13;
        self.chance ^= self.chance >> 7;
        self.chance ^= self.chance << 17;
        (self.chance % 1000) as u16
    }

    /// Says something to the station.
    pub fn say(&mut self, event: Event<'_>) {
        self.radio.handle(event, self.now);
        self.collect();
    }

    /// Carries out what the station's driver decided outside of an event.
    pub fn carry_out(&mut self, actions: Vec<Action>) {
        self.radio.carry_out(actions, self.now);
        self.collect();
    }

    /// Hands the radio a packet of the stack.
    pub fn send(&mut self, kind: u16, payload: &[u8]) {
        self.radio.send(kind, payload);
        self.collect();
    }

    /// Nobody hears what the access points say: the radio listens to no channel, nothing is on its
    /// way.
    fn quiet(&self) -> bool {
        self.radio.channel().is_none() && self.flights.is_empty()
    }

    /// What a clock that is not the model's own waits for, before it calls
    /// [`World::catch_up`]: the next thing that happens and is heard.
    #[must_use]
    pub fn due(&self) -> u64 {
        if self.quiet() {
            self.radio.next()
        } else {
            self.next()
        }
    }

    /// When the next thing happens.
    #[must_use]
    pub fn next(&self) -> u64 {
        let flights = self.flights.iter().map(|flight| flight.at);
        let points = self.points.iter().map(AccessPoint::next);
        flights.chain(points).min().unwrap_or(u64::MAX).min(self.radio.next())
    }

    /// Lets everything happen that is due by `now`. What nobody would have heard is passed over.
    pub fn catch_up(&mut self, now: u64) {
        if self.quiet() {
            let due = self.radio.next();
            self.now = self.now.max(now.min(due));
            if due > now {
                return;
            }
        }
        self.run_to(now, |_| false);
    }

    /// Drops what is kept for a test to look at. A model that runs for a day keeps nothing.
    pub fn forget(&mut self) {
        self.sent.clear();
        self.radio.forget();
        for point in &mut self.points {
            point.recorded.clear();
            point.delivered.clear();
        }
    }

    /// Puts a frame on the air that nobody in the model sent.
    pub fn inject(&mut self, channel: u8, frame: Vec<u8>) {
        let at = self.now + WAY;
        self.flights.push(Flight { at, channel, signal: -40, to_station: true, frame });
    }

    fn fly(&mut self, channel: u8, signal: i8, to_station: bool, frame: Vec<u8>) {
        if self.thousandth() < self.weather.lost {
            return;
        }
        let mut at = self.now + WAY;
        if self.thousandth() < self.weather.late {
            at += u64::from(self.thousandth()) * u64::from(self.weather.delay) * 1_000;
        }
        if self.thousandth() < self.weather.twice {
            // A sender that missed the acknowledgement sends the frame again and says so.
            let mut again = frame.clone();
            again[1] |= 8;
            self.flights.push(Flight { at: at + WAY, channel, signal, to_station, frame: again });
        }
        self.flights.push(Flight { at, channel, signal, to_station, frame });
    }

    /// Takes what the radio and the access points want to send.
    fn collect(&mut self) {
        for sent in core::mem::take(&mut self.radio.out) {
            self.sent.push((self.now, sent.channel, sent.frame.clone()));
            self.fly(sent.channel, 0, false, sent.frame);
        }
        for at in 0..self.points.len() {
            let point = &mut self.points[at];
            let (channel, signal) = (point.config.channel, point.config.signal);
            for frame in core::mem::take(&mut point.out) {
                self.fly(channel, signal, true, frame);
            }
        }
    }

    /// Runs until `done` says so, at most `limit` milliseconds. Returns whether it did.
    pub fn run_until(&mut self, limit: u64, done: impl FnMut(&World<S>) -> bool) -> bool {
        self.run_to(self.now + limit * MILLISECOND, done)
    }

    fn run_to(&mut self, end: u64, mut done: impl FnMut(&World<S>) -> bool) -> bool {
        self.collect();
        let mut still = 0;
        while !done(self) {
            let next = self.next();
            if next > end {
                self.now = self.now.max(end);
                return false;
            }
            // Somebody whose deadline is past and who does nothing about it: a hang on a device.
            still = if next > self.now { 0 } else { still + 1 };
            assert!(still < 1_000, "the clock stands still at {}", self.now);
            self.now = self.now.max(next);
            self.step();
        }
        true
    }

    pub fn run(&mut self, milliseconds: u64) {
        self.run_until(milliseconds, |_| false);
    }

    fn step(&mut self) {
        let now = self.now;
        let (mut due, wait): (Vec<_>, Vec<_>) =
            core::mem::take(&mut self.flights).into_iter().partition(|flight| flight.at <= now);
        self.flights = wait;
        due.sort_by_key(|flight| flight.at);
        for flight in due {
            if flight.to_station {
                if self.radio.channel().is_some_and(|own| own.number() == flight.channel) {
                    self.radio.hear(&flight.frame, flight.signal, now);
                } else if self.radio.away() && self.is_data_for_the_station(&flight.frame) {
                    self.held.push(flight);
                }
            } else {
                for point in &mut self.points {
                    if point.config.channel == flight.channel {
                        point.receive(&flight.frame, now);
                    }
                }
            }
        }
        self.radio.tick(now);
        if !self.radio.away() {
            let back = self.held.drain(..).map(|flight| Flight { at: now + WAY, ..flight });
            self.flights.extend(back);
        }
        for point in &mut self.points {
            point.tick(now);
        }
        self.collect();
    }

    fn is_data_for_the_station(&self, frame: &[u8]) -> bool {
        const DATA: u8 = 0b10;
        frame.first().is_some_and(|control| control >> 2 & 0b11 == DATA)
            && frame.get(4..10) == Some(&self.radio.address().0[..])
    }

    /// Runs until the station says how something ended, and takes that.
    pub fn outcome(&mut self, limit: u64) -> Option<Outcome> {
        self.run_until(limit, |world| !world.radio.outcomes.is_empty());
        (!self.radio.outcomes.is_empty()).then(|| self.radio.outcomes.remove(0))
    }
}
