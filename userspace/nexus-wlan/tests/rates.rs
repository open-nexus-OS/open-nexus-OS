// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: capability elements become a rate mask and a width, and the width stays inside the
//! rules.

use nexus_wlan::rates::{Capabilities, Generation, Operation, LEGACY};
use nexus_wlan::regulatory::{Band, Channel, Country, Gate, Span, Width};

fn channel(number: u8) -> Channel {
    Channel::from_number(number).unwrap()
}

fn element(id: u8, data: &[u8]) -> Vec<u8> {
    [&[id, data.len() as u8], data].concat()
}

/// Two streams: 802.11n with 40 MHz, 802.11ac to rate 9, 802.11ax to rate 11.
fn modern() -> Vec<u8> {
    let mut ht = [0u8; 26];
    ht[0] = 0b0110_0010;
    ht[3] = 0xff;
    ht[4] = 0xff;
    let mut vht = [0u8; 12];
    vht[0] = 1 << 5;
    vht[4..6].copy_from_slice(&0xfffa_u16.to_le_bytes());
    let mut he = [0u8; 22];
    he[0] = 35;
    he[18..20].copy_from_slice(&0xfffa_u16.to_le_bytes());
    [
        element(1, &[0x8c, 18, 0x98, 36, 0xb0, 72, 96, 108]),
        element(45, &ht),
        element(191, &vht),
        element(255, &he),
    ]
    .concat()
}

#[test]
fn the_capability_elements_are_read() {
    let own = Capabilities::read(&modern());
    assert_eq!(own.legacy_rates(Band::Five), LEGACY[4..]);
    assert_eq!((own.ht, own.vht, own.he), ([Some(7); 2], [Some(9); 2], [Some(11); 2]));
    assert!(own.forty && own.eighty);
    assert_eq!(own.short_guard, [true; 3]);
    assert_eq!(own.generation(), Generation::He);
    assert_eq!(Capabilities::read(&[1, 1, 0x82]).generation(), Generation::Legacy);
}

#[test]
fn both_sides_together_can_do_what_each_can() {
    let modern = Capabilities::read(&modern());
    let mut one = modern;
    one.vht[1] = None;
    one.he = [Some(7), None];
    one.short_guard[1] = false;
    one.eighty = false;
    let both = modern.common(&one);
    assert_eq!((both.vht, both.he), ([Some(9), None], [Some(7), None]));
    assert_eq!(both.short_guard, [true, false, true]);
    assert!(both.forty && !both.eighty);
    assert_eq!(both, one.common(&modern));
}

#[test]
fn test_reject_capability_element_of_a_wrong_size() {
    let mut short = element(45, &[0xff; 25]);
    short.extend(element(191, &[0xff; 11]));
    short.extend(element(255, &[35; 20]));
    let own = Capabilities::read(&short);
    assert_eq!(own, Capabilities::default());
}

#[test]
fn the_width_is_the_widest_the_rules_and_both_sides_allow() {
    let mut operation = [0u8; 22];
    operation[0] = 60;
    operation[1] = 3;
    let elements = [element(61, &operation), element(192, &[1, 58, 0, 0, 0])].concat();
    let read = Operation::read(&elements, channel(60)).unwrap();
    assert_eq!((read.forty, read.eighty), (Some(5290), Some(5290)));
    let both = Capabilities::read(&modern());

    let mut gate = Gate::new(None);
    gate.set_country(Some(Country(*b"DE")));
    assert_eq!(read.span(&both, &gate).width(), Width::W20, "nothing heard: nothing wide");
    gate.heard(read.whole());
    assert_eq!(read.span(&both, &gate), Span::new(channel(60), Width::W80, 5290).unwrap());
    let mut narrow = both;
    narrow.eighty = false;
    assert_eq!(read.span(&narrow, &gate).width(), Width::W40);

    // The other primary channel of the same frame: it leaked from there.
    assert!(Operation::read(&elements, channel(56)).is_none());
    assert_eq!(Operation::read(&[], channel(6)).unwrap().whole(), Span::narrow(channel(6)));
}

#[test]
fn the_eighty_megahertz_channels_are_the_standards() {
    for (number, middle) in
        [(36, 5210), (48, 5210), (52, 5290), (100, 5530), (128, 5610), (144, 5690), (149, 5775)]
    {
        assert_eq!(channel(number).eighty(), Some(middle), "{number}");
    }
    assert_eq!(channel(6).eighty(), None);
}
