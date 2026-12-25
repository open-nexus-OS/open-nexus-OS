// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: no frame leaves outside the rules in force (RFC-0136, "Rules of the radio"). The
//! expected channels and limits are read from the public database's text by hand.

use nexus_wlan::regulatory::{
    announced_limit, Band, Channel, Channels, Country, Gate, Refused, Span, Width,
};

fn channel(number: u8) -> Channel {
    Channel::from_number(number).unwrap()
}

fn narrow(number: u8) -> Span {
    Span::narrow(channel(number))
}

fn gate(country: &[u8; 2]) -> Gate {
    let mut gate = Gate::new(None);
    gate.set_country(Some(Country(*country)));
    gate
}

#[test]
fn the_channels_are_the_standards() {
    let all: Vec<_> = Channel::all().map(Channel::number).collect();
    assert_eq!(all.len(), 14 + 8 + 12 + 8);
    assert_eq!(all[..3], [1, 2, 3]);
    assert_eq!(all[14..18], [36, 40, 44, 48]);
    assert_eq!(
        (channel(1).center(), channel(13).center(), channel(14).center()),
        (2412, 2472, 2484)
    );
    assert_eq!((channel(36).center(), channel(165).center()), (5180, 5825));
    for number in [0, 15, 35, 37, 66, 98, 146, 148, 178] {
        assert!(Channel::from_number(number).is_none(), "{number}");
    }
    assert!(Channel::new(Band::Five, 6).is_none());
    let mut set = Channels::default();
    for channel in Channel::all() {
        assert!(!set.contains(channel));
        set.insert(channel);
        assert!(set.contains(channel));
    }
}

#[test]
fn a_wide_span_names_the_channels_it_covers() {
    let wide = Span::new(channel(44), Width::W80, 5210).unwrap();
    let covered: Vec<_> =
        Channel::all().filter(|c| wide.channels().contains(*c)).map(Channel::number).collect();
    assert_eq!(covered, [36, 40, 44, 48]);
    assert!(Span::new(channel(52), Width::W80, 5210).is_none(), "the primary lies outside");
    assert!(Span::new(channel(36), Width::W40, 5180).is_none(), "the primary lies across the edge");
    assert!(Span::new(channel(6), Width::W40, 2447).is_some(), "primary below, 40 MHz up");
    assert!(Span::new(channel(6), Width::W40, 2427).is_some(), "primary above, 40 MHz down");
}

#[test]
fn test_reject_transmit_without_a_country() {
    let gate = Gate::new(None);
    for channel in Channel::all() {
        let free = channel.number() <= 11;
        let sent = gate.transmit(Span::narrow(channel));
        assert_eq!(sent.is_ok(), free, "channel {}", channel.number());
        assert_eq!(gate.listen(Span::narrow(channel)), channel.number() <= 165, "it may listen");
        if !free {
            assert_eq!(sent, Err(Refused::NoCountry));
        }
    }
    // Hearing a beacon does not replace the country.
    let mut gate = gate;
    gate.heard(narrow(36));
    assert_eq!(gate.transmit(narrow(36)), Err(Refused::NoCountry));
    // A code nobody has leaves the world's rules in force.
    gate.set_country(Some(Country(*b"XX")));
    assert_eq!(gate.country(), None);
    assert_eq!(gate.transmit(narrow(36)), Err(Refused::NoCountry));
}

#[test]
fn the_world_transmits_at_the_lowest_limit_of_all_countries() {
    assert_eq!(Gate::new(None).transmit(narrow(6)).unwrap().limit, 20 * 4);
}

#[test]
fn test_reject_channel_outside_the_country() {
    // The one country allows channels 1 to 11, the other 1 to 13.
    assert_eq!(gate(b"US").transmit(narrow(13)), Err(Refused::Outside));
    assert_eq!(gate(b"DE").transmit(narrow(13)).unwrap().limit, 20 * 4);
    assert_eq!(gate(b"DE").transmit(narrow(14)), Err(Refused::Outside));
    let fourteen = gate(b"JP").transmit(narrow(14)).unwrap();
    assert!(fourteen.no_ofdm);
    assert_eq!(gate(b"JP").transmit(narrow(149)), Err(Refused::Outside));
    // 200 mW are 23.01 dBm: rounded down to a quarter.
    assert_eq!(gate(b"DE").transmit(narrow(36)).unwrap().limit, 23 * 4);
}

#[test]
fn test_reject_probe_on_a_radar_channel_before_a_beacon() {
    let mut gate = gate(b"DE");
    assert!(gate.may_ask(channel(36)));
    for number in [52, 64, 100, 140] {
        assert_eq!(gate.transmit(narrow(number)), Err(Refused::Radar), "{number}");
        assert!(!gate.may_ask(channel(number)));
        assert!(gate.listen(narrow(number)));
    }
    gate.heard(narrow(100));
    assert!(gate.may_ask(channel(100)));
    assert_eq!(gate.transmit(narrow(104)), Err(Refused::Radar), "only where it was heard");

    // The next scan starts from nothing, but on the channel the station is joined on.
    gate.heard(narrow(52));
    gate.begin_scan(Some(narrow(52)));
    assert!(gate.may_ask(channel(52)));
    assert!(!gate.may_ask(channel(100)));
    gate.begin_scan(None);
    assert!(!gate.may_ask(channel(52)));
}

#[test]
fn a_wide_channel_needs_every_part_of_it() {
    let mut gate = gate(b"DE");
    // 80 MHz at 5210 is one rule; 80 MHz at 5290 is radar in all its parts.
    let low = Span::new(channel(36), Width::W80, 5210).unwrap();
    assert_eq!(gate.transmit(low).unwrap().limit, 23 * 4);
    let radar = Span::new(channel(52), Width::W80, 5290).unwrap();
    gate.heard(narrow(52));
    assert_eq!(gate.transmit(radar), Err(Refused::Radar), "one part heard is not all of it");
    gate.heard(radar);
    assert_eq!(gate.transmit(radar).unwrap().limit, 20 * 4);
    // The world's rows allow no more than 20 MHz on channels 12 and 13.
    let upper = Span::new(channel(13), Width::W40, 2462).unwrap();
    assert_eq!(Gate::new(None).transmit(upper), Err(Refused::NoCountry));
}

#[test]
fn nothing_widens_beyond_the_chips_own_country() {
    let mut gate = Gate::new(Some(Country(*b"US")));
    gate.set_country(Some(Country(*b"DE")));
    assert_eq!(gate.transmit(narrow(13)), Err(Refused::Outside));
    assert!(!gate.listen(narrow(13)));
    assert_eq!(gate.transmit(narrow(6)).unwrap().limit, 20 * 4, "the lower of 20 and 30 dBm");
    assert_eq!(gate.transmit(narrow(149)).unwrap().limit, 13 * 4 + 3, "25 mW, not 30 dBm");
}

#[test]
fn a_channel_switch_stops_transmission() {
    let mut gate = gate(b"DE");
    let old = Span::new(channel(100), Width::W80, 5530).unwrap();
    gate.heard(old);
    assert!(gate.transmit(old).is_ok());
    gate.close(old);
    assert_eq!(gate.transmit(old), Err(Refused::Switching));
    assert_eq!(gate.transmit(narrow(112)), Err(Refused::Switching), "every part of it");
    assert!(gate.transmit(narrow(36)).is_ok(), "the new channel is free");
    gate.reopen();
    assert_eq!(gate.transmit(old), Err(Refused::Radar), "and must be heard again");
}

#[test]
fn an_access_point_names_its_country_and_its_limit() {
    let elements =
        [7, 12, b'D', b'E', b' ', 36, 4, 23, 52, 4, 20, 100, 11, 26, 32, 1, 3, 0, 1, b'n'];
    assert_eq!(Country::announced(&elements), Some(Country(*b"DE")));
    assert_eq!(announced_limit(&elements, channel(40)), Some(20 * 4));
    assert_eq!(announced_limit(&elements, channel(140)), Some(23 * 4));
    assert_eq!(announced_limit(&elements, channel(149)), None);
    assert_eq!(announced_limit(&elements[14..], channel(36)), None);
    assert_eq!(Country::announced(&[7, 3, b'D', b'E', b' ']), None, "shorter than one entry");
}

#[test]
fn every_country_allows_the_worlds_channels_and_every_limit_is_sane() {
    let (mut countries, mut after_a_beacon) = (0, Vec::new());
    for first in b'A'..=b'Z' {
        for second in b'A'..=b'Z' {
            let mut gate = Gate::new(None);
            gate.set_country(Some(Country([first, second])));
            if gate.country().is_none() {
                continue;
            }
            countries += 1;
            if gate.transmit(narrow(1)) == Err(Refused::Radar) {
                after_a_beacon.push([first, second]);
                (1..=11).for_each(|number| gate.heard(narrow(number)));
            }
            for number in 1..=11 {
                assert!(gate.transmit(narrow(number)).unwrap().limit >= 20 * 4);
            }
            for channel in Channel::all() {
                if let Ok(permit) = gate.transmit(Span::narrow(channel)) {
                    assert!((8 * 4..=36 * 4).contains(&permit.limit), "{first}{second}");
                }
            }
        }
    }
    assert_eq!(countries, 181);
    // One row marks the 2.4 GHz band as a radar band. It is kept as the database has it.
    assert_eq!(after_a_beacon, [*b"TG"]);
}
