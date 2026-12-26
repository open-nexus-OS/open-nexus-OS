// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: what a scan keeps of what it hears: bounded, the strongest, one line per network, and
//! nothing that looks better protected or more open than it is.

use nexus_wlan::addr::{Addr, Name};
use nexus_wlan::regulatory::{Channel, Country, Gate};
use nexus_wlan::scan::{plan, Row, Security, Table, ROWS};

const RSN_PASSPHRASE: &[u8] =
    &[48, 20, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 2, 0, 0];
const PRIVATE: u16 = 0x11;
const OPEN: u16 = 0x01;

fn channel(number: u8) -> Channel {
    Channel::from_number(number).unwrap()
}

fn addr(last: u16) -> Addr {
    let [high, low] = last.to_be_bytes();
    Addr([2, 0, 0, 0, high, low])
}

fn beacon(capability: u16, name: &[u8], elements: &[&[u8]]) -> Vec<u8> {
    let mut body = vec![0u8; 8];
    body.extend_from_slice(&100u16.to_le_bytes());
    body.extend_from_slice(&capability.to_le_bytes());
    body.extend_from_slice(&[0, name.len() as u8]);
    body.extend_from_slice(name);
    elements.iter().for_each(|element| body.extend_from_slice(element));
    body
}

fn row(last: u16, name: &[u8], number: u8, signal: i8) -> Row {
    let body = beacon(PRIVATE, name, &[RSN_PASSPHRASE]);
    Row::read(addr(last), &body, channel(number), signal, 0).unwrap()
}

#[test]
fn a_beacon_becomes_a_row() {
    let country = [7, 6, b'D', b'E', b' ', 1, 13, 20];
    let body = beacon(PRIVATE, b"test-net", &[&[3, 1, 6], &country, RSN_PASSPHRASE]);
    let row = Row::read(addr(1), &body, channel(6), -50, 7).unwrap();
    assert_eq!(row.name.as_bytes(), b"test-net");
    assert_eq!((row.security, row.signal, row.interval), (Security::Passphrase, -50, 100));
    assert_eq!(row.country, Some(Country(*b"DE")));
    assert_eq!(row.rsn_element, RSN_PASSPHRASE);
}

#[test]
fn test_reject_beacon_of_a_neighbouring_channel_or_a_group_address() {
    let body = beacon(PRIVATE, b"n", &[&[3, 1, 7], RSN_PASSPHRASE]);
    assert!(Row::read(addr(1), &body, channel(6), -50, 0).is_none());
    assert!(Row::read(addr(1), &body, channel(7), -50, 0).is_some());
    assert!(Row::read(Addr::BROADCAST, &body, channel(7), -50, 0).is_none());
    assert!(Row::read(addr(1), &body[..11], channel(7), -50, 0).is_none());
}

#[test]
fn a_network_is_never_shown_as_more_open_than_it_is() {
    let security = |capability, elements: &[&[u8]]| {
        let body = beacon(capability, b"n", elements);
        Row::read(addr(1), &body, channel(6), -50, 0).unwrap().security
    };
    let with = |suite: usize, kind: u8| {
        let mut element = RSN_PASSPHRASE.to_vec();
        element[suite] = kind;
        element
    };
    assert_eq!(security(OPEN, &[]), Security::Open);
    assert_eq!(security(PRIVATE, &[]), Security::Unsupported, "WEP: private without an element");
    let old = [221, 6, 0, 0x50, 0xf2, 1, 1, 0];
    assert_eq!(security(OPEN, &[&old]), Security::Unsupported);
    assert_eq!(security(OPEN, &[&[48, 3, 1, 0, 9]]), Security::Unsupported, "unreadable");
    assert_eq!(security(PRIVATE, &[&with(19, 8)]), Security::Sae);
    assert_eq!(security(PRIVATE, &[&with(19, 1)]), Security::Unsupported, "enterprise");
    // TKIP, for the group or for one station.
    assert_eq!(security(PRIVATE, &[&with(7, 2)]), Security::Unsupported);
    assert_eq!(security(PRIVATE, &[&with(13, 2)]), Security::Unsupported);
}

#[test]
fn a_full_table_keeps_the_strongest_and_the_network_in_use() {
    let mut table = Table::new();
    let ours = addr(0);
    table.insert(row(0, b"ours", 6, -90), Some(ours));
    for last in 1..500 {
        table.insert(row(last, b"made-up", 6, -80 + (last % 40) as i8), Some(ours));
    }
    assert_eq!(table.rows().len(), ROWS);
    assert!(table.row(ours).is_some());
    let weakest = table.rows().iter().filter(|row| row.addr != ours).map(|row| row.signal).min();
    assert!(weakest.unwrap() >= -46, "the weaker ones went: {weakest:?}");
}

#[test]
fn a_network_is_listed_once_with_its_strongest_access_point() {
    let mut table = Table::new();
    table.insert(row(1, b"home", 1, -70), None);
    table.insert(row(2, b"home", 36, -60), None);
    table.insert(row(3, b"other", 6, -65), None);
    table.insert(row(4, b"", 6, -30), None);
    table.insert(row(5, &[0; 6], 6, -30), None);
    let open = beacon(OPEN, b"home", &[]);
    table.insert(Row::read(addr(6), &open, channel(6), -40, 0).unwrap(), None);
    let networks = table.networks();
    let shown: Vec<_> =
        networks.iter().map(|n| (n.name.as_bytes().to_vec(), n.security, n.signal)).collect();
    assert_eq!(
        shown,
        [
            (b"home".to_vec(), Security::Open, -40),
            (b"home".to_vec(), Security::Passphrase, -60),
            (b"other".to_vec(), Security::Passphrase, -65),
        ]
    );
}

#[test]
fn a_join_prefers_five_gigahertz_while_it_is_strong() {
    let mut table = Table::new();
    table.insert(row(1, b"home", 6, -50), None);
    table.insert(row(2, b"home", 36, -58), None);
    table.insert(row(3, b"home", 100, -80), None);
    let name = Name::new(b"home").unwrap();
    let order: Vec<_> = table
        .candidates(&name, Security::Passphrase)
        .iter()
        .map(|row| row.channel.number())
        .collect();
    assert_eq!(order, [36, 6, 100]);
    assert!(table.candidates(&name, Security::Open).is_empty());
}

#[test]
fn a_known_row_keeps_its_name_and_moves_its_signal_by_half() {
    let mut table = Table::new();
    table.insert(row(1, b"home", 6, -50), None);
    table.insert(row(1, b"", 6, -70), None);
    let row = table.row(addr(1)).unwrap();
    assert_eq!((row.name.as_bytes(), row.signal), (&b"home"[..], -60));
    table.expire(1, None);
    assert!(table.rows().is_empty());
}

#[test]
fn a_scan_asks_only_where_the_rules_allow_it() {
    let world = plan(&Gate::new(None), true);
    assert!(world.iter().all(|stop| stop.ask == (stop.channel.number() <= 11)));
    assert_eq!(world.len(), 13 + 8 + 12 + 5, "no channel 14, none above 165");
    let mut gate = Gate::new(None);
    gate.set_country(Some(Country(*b"DE")));
    let asked: Vec<_> = plan(&gate, true)
        .iter()
        .filter(|stop| stop.ask)
        .map(|stop| stop.channel.number())
        .collect();
    assert_eq!(asked[13..17], [36, 40, 44, 48]);
    assert!(!asked.contains(&52) && !asked.contains(&100), "radar channels are listened to");
    assert!(plan(&gate, true).iter().filter(|stop| !stop.ask).all(|stop| stop.stay > 102));
}
