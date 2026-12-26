// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the rules of the radio (RFC-0136): where a station may transmit, how strong, and
//! where it may only listen. [`Gate`] is the rules in force. The station asks it before it emits
//! a frame or a channel; the driver holds a copy and asks it again as the last step before the
//! chip, so a fault in the one is caught by the other.
//! OWNERS: @runtime @security
//! STATUS: Experimental (TASK-0249 P1)
//! TEST_COVERAGE: tests/regulatory.rs (`test_reject_transmit_without_a_country`,
//!   `test_reject_probe_on_a_radar_channel_before_a_beacon`,
//!   `test_reject_channel_outside_the_country`, `a_channel_switch_stops_transmission`)

mod table;

use crate::ie::{find, id};

/// A part of the spectrum with one set of terms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rule {
    /// Edges in MHz.
    start: u16,
    end: u16,
    /// The widest channel in MHz.
    width: u8,
    /// Quarter decibels over a milliwatt.
    limit: u8,
    flags: u8,
}

const RADAR: u8 = 1;
const LISTEN: u8 = 2;
const NO_OFDM: u8 = 4;
const JOIN: u8 = 8;

impl Rule {
    const fn new(start: u16, end: u16, width: u8, limit: u8, flags: u8) -> Rule {
        Rule { start, end, width, limit, flags }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Band {
    /// 2.4 GHz.
    Two,
    /// 5 GHz.
    Five,
}

/// A 20 MHz channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Channel {
    band: Band,
    number: u8,
}

/// The 5 GHz channels: first, last, and the place of the first in a [`Channels`] set.
const FIVE: [(u8, u8, u8); 3] = [(36, 64, 14), (100, 144, 22), (149, 177, 34)];

impl Channel {
    /// `None` when the band has no channel of that number.
    #[must_use]
    pub fn new(band: Band, number: u8) -> Option<Channel> {
        let channel = Channel { band, number };
        channel.place().map(|_| channel)
    }

    /// The channel of a number alone: the two bands share none.
    #[must_use]
    pub fn from_number(number: u8) -> Option<Channel> {
        Channel::new(if number <= 14 { Band::Two } else { Band::Five }, number)
    }

    #[must_use]
    pub fn band(self) -> Band {
        self.band
    }

    #[must_use]
    pub fn number(self) -> u8 {
        self.number
    }

    /// Its middle in MHz.
    #[must_use]
    pub fn center(self) -> u16 {
        match (self.band, self.number) {
            (Band::Two, 14) => 2484,
            (Band::Two, number) => 2407 + 5 * u16::from(number),
            (Band::Five, number) => 5000 + 5 * u16::from(number),
        }
    }

    /// The middle in MHz of the 80 MHz channel this one is part of. The standard fixes them, so an
    /// access point's own number is not needed. `None` in the 2.4 GHz band.
    #[must_use]
    pub fn eighty(self) -> Option<u16> {
        let (first, ..) =
            FIVE.iter().rfind(|row| self.band == Band::Five && row.0 <= self.number)?;
        let lowest = first + (self.number - first) / 16 * 16;
        Some(5000 + 5 * u16::from(lowest + 6))
    }

    fn place(self) -> Option<u8> {
        match self.band {
            Band::Two => (1..=14).contains(&self.number).then(|| self.number - 1),
            Band::Five => FIVE.iter().find_map(|&(first, last, place)| {
                let inside = (first..=last).contains(&self.number);
                (inside && (self.number - first).is_multiple_of(4))
                    .then(|| place + (self.number - first) / 4)
            }),
        }
    }

    /// Every channel of both bands, in order.
    pub fn all() -> impl Iterator<Item = Channel> {
        let two = (1..=14).filter_map(|number| Channel::new(Band::Two, number));
        two.chain((36..=177).filter_map(|number| Channel::new(Band::Five, number)))
    }
}

/// A set of channels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Channels(u64);

impl Channels {
    pub fn insert(&mut self, channel: Channel) {
        if let Some(place) = channel.place() {
            self.0 |= 1 << place;
        }
    }

    #[must_use]
    pub fn contains(self, channel: Channel) -> bool {
        channel.place().is_some_and(|place| self.0 >> place & 1 != 0)
    }

    /// Whether both sets share a channel.
    #[must_use]
    pub fn meets(self, other: Channels) -> bool {
        self.0 & other.0 != 0
    }

    #[must_use]
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// How wide a transmission is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Width {
    W20,
    W40,
    W80,
}

impl Width {
    #[must_use]
    pub fn megahertz(self) -> u16 {
        match self {
            Width::W20 => 20,
            Width::W40 => 40,
            Width::W80 => 80,
        }
    }
}

/// What a transmission covers: its 20 MHz primary channel, its width and its middle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    primary: Channel,
    width: Width,
    center: u16,
}

impl Span {
    /// The primary channel alone.
    #[must_use]
    pub fn narrow(primary: Channel) -> Span {
        Span { primary, width: Width::W20, center: primary.center() }
    }

    /// `None` when the primary channel is not one of the channels `width` around `center` holds.
    #[must_use]
    pub fn new(primary: Channel, width: Width, center: u16) -> Option<Span> {
        let edge = center.checked_sub(width.megahertz() / 2)?;
        let offset = primary.center().checked_sub(edge + 10)?;
        let step = if primary.band == Band::Two { 5 } else { 20 };
        (offset + 20 <= width.megahertz() && offset.is_multiple_of(step)).then_some(Span {
            primary,
            width,
            center,
        })
    }

    #[must_use]
    pub fn primary(self) -> Channel {
        self.primary
    }

    #[must_use]
    pub fn width(self) -> Width {
        self.width
    }

    /// Its middle in MHz.
    #[must_use]
    pub fn center(self) -> u16 {
        self.center
    }

    /// Every channel it covers.
    #[must_use]
    pub fn channels(self) -> Channels {
        let half = self.width.megahertz() / 2;
        let mut set = Channels::default();
        for channel in Channel::all().filter(|channel| channel.band == self.primary.band) {
            let middle = channel.center();
            if middle >= self.center - half + 10 && middle + 10 <= self.center + half {
                set.insert(channel);
            }
        }
        set
    }
}

/// The two letters of a country.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Country(pub [u8; 2]);

impl Country {
    /// The country an access point names in its country element. The third character (indoor,
    /// outdoor) changes nothing for a station.
    #[must_use]
    pub fn announced(elements: &[u8]) -> Option<Country> {
        let [first, second, ..] = *find(elements, id::COUNTRY, 6..=255)?.data else { return None };
        Some(Country([first, second]))
    }

    fn rules(self) -> Option<&'static [Rule]> {
        let at = table::COUNTRIES.binary_search_by_key(&self.0, |row| row.0).ok()?;
        table::SETS.get(usize::from(table::COUNTRIES.get(at)?.1)).copied()
    }
}

/// The power an access point allows on `channel`, in quarter decibels: its country element's
/// limit less its power constraint. `None` when it says nothing about the channel.
#[must_use]
pub fn announced_limit(elements: &[u8], channel: Channel) -> Option<u8> {
    let data = find(elements, id::COUNTRY, 6..=255)?.data;
    let step = if channel.band == Band::Two { 1 } else { 4 };
    let limit = data.get(3..)?.as_chunks::<3>().0.iter().find_map(|&[first, count, power]| {
        // A first number above 200 starts an entry of another form.
        let last = u16::from(first) + u16::from(count.checked_sub(1)?) * step;
        (first <= 200 && (u16::from(first)..=last).contains(&u16::from(channel.number)))
            .then_some(power)
    })?;
    let less = find(elements, POWER_CONSTRAINT, 1..=1).map_or(0, |element| element.data[0]);
    Some(limit.saturating_sub(less).min(63) * 4)
}

const POWER_CONSTRAINT: u8 = 32;

/// Why the radio must stay quiet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// No country is known and the world rules allow only listening here.
    NoCountry,
    /// The country does not allow this channel or this width.
    Outside,
    /// A radar channel on which no beacon was heard in this scan.
    Radar,
    /// The access point is leaving this channel.
    Switching,
}

/// What a transmission inside the rules may do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Permit {
    /// Quarter decibels over a milliwatt.
    pub limit: u8,
    /// Only the oldest rates (channel 14).
    pub no_ofdm: bool,
}

/// The rules in force. The default is the world's: transmit on channels 1 to 11 at the lowest
/// limit of all countries, listen everywhere else.
#[derive(Clone, Copy, Debug)]
pub struct Gate {
    country: Option<Country>,
    /// The country the chip was programmed for. Nothing widens beyond it.
    chip: Option<Country>,
    heard: Channels,
    closed: Channels,
}

impl Gate {
    /// The world's rules, for a chip programmed for `chip` (`None`: it names no country).
    #[must_use]
    pub fn new(chip: Option<Country>) -> Gate {
        Gate { country: None, chip, heard: Channels::default(), closed: Channels::default() }
    }

    /// Sets the country. A code the table does not know leaves the world's rules in force.
    pub fn set_country(&mut self, country: Option<Country>) {
        self.country = country.filter(|country| country.rules().is_some());
    }

    /// The country whose rules hold; `None` = the world's.
    #[must_use]
    pub fn country(&self) -> Option<Country> {
        self.country
    }

    /// A scan begins: what was heard before counts no more, but on the channels of `keep`, where
    /// the station is joined.
    pub fn begin_scan(&mut self, keep: Option<Span>) {
        let kept = keep.map_or(Channels::default(), Span::channels);
        self.heard = Channels(self.heard.0 & kept.0);
    }

    /// A beacon was heard: an access point has checked the channels of `span` for radar.
    pub fn heard(&mut self, span: Span) {
        self.heard.0 |= span.channels().0;
    }

    /// The access point leaves `span`: nothing more is sent there.
    pub fn close(&mut self, span: Span) {
        self.closed.0 |= span.channels().0;
        self.heard.0 &= !span.channels().0;
    }

    /// The switch is over or the network is left: the closed channels are ordinary ones again.
    pub fn reopen(&mut self) {
        self.closed = Channels::default();
    }

    /// Whether a frame may be sent over `span`, and how strong.
    pub fn transmit(&self, span: Span) -> Result<Permit, Refused> {
        let channels = span.channels();
        if self.closed.meets(channels) {
            return Err(Refused::Switching);
        }
        let none = if self.country.is_some() { Refused::Outside } else { Refused::NoCountry };
        let mut term = covered(self.in_force(), span).ok_or(none)?;
        if let Some(chip) = self.chip.and_then(Country::rules) {
            let own = covered(chip, span).ok_or(Refused::Outside)?;
            term.limit = term.limit.min(own.limit);
            term.flags |= own.flags & !JOIN;
        }
        if term.flags & LISTEN != 0 {
            return Err(none);
        }
        if term.flags & RADAR != 0 && channels.0 & !self.heard.0 != 0 {
            return Err(Refused::Radar);
        }
        Ok(Permit { limit: term.limit, no_ofdm: term.flags & NO_OFDM != 0 })
    }

    /// Whether the radio tunes to `span` to listen: where the rules in force, and the chip's own
    /// country, have a row at all. No access point is to be found elsewhere.
    #[must_use]
    pub fn listen(&self, span: Span) -> bool {
        let known = |rules| covered(rules, span).is_some();
        known(self.in_force()) && self.chip.and_then(Country::rules).is_none_or(known)
    }

    /// Whether an access point on `channel` has to look for radar, under the rules in force.
    #[must_use]
    pub fn is_radar(&self, channel: Channel) -> bool {
        covered(self.in_force(), Span::narrow(channel)).is_some_and(|rule| rule.flags & RADAR != 0)
    }

    fn in_force(&self) -> &'static [Rule] {
        let world = table::SETS.get(table::WORLD).copied().unwrap_or(&[]);
        self.country.and_then(Country::rules).unwrap_or(world)
    }

    /// Whether a scan asks on `channel` or only listens there.
    #[must_use]
    pub fn may_ask(&self, channel: Channel) -> bool {
        self.transmit(Span::narrow(channel)).is_ok()
    }
}

/// The terms over the whole of `span`: from one rule, or from neighbours that may be joined. The
/// strictest of each holds.
fn covered(rules: &[Rule], span: Span) -> Option<Rule> {
    let half = span.width.megahertz() / 2;
    let (start, end) = (span.center - half, span.center + half);
    let wide = |rule: &&Rule| u16::from(rule.width) >= span.width.megahertz();
    let whole = rules
        .iter()
        .filter(|rule| rule.start <= start && end <= rule.end)
        .filter(wide)
        // The world's rows overlap (channels 9 to 11): the one that allows more is meant.
        .min_by_key(|rule| (rule.flags & !JOIN).count_ones());
    if let Some(rule) = whole {
        return Some(*rule);
    }
    let mut at = start;
    let mut terms = Rule::new(start, end, 0, u8::MAX, 0);
    while at < end {
        let next = rules
            .iter()
            .filter(|rule| rule.start <= at && at < rule.end && rule.flags & JOIN != 0)
            .max_by_key(|rule| rule.end)?;
        terms.limit = terms.limit.min(next.limit);
        terms.flags |= next.flags & !JOIN;
        at = next.end;
    }
    Some(terms)
}
