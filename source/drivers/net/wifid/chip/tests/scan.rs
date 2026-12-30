// SPDX-License-Identifier: BSD-3-Clause
// Copyright 2026 Open Nexus OS Contributors

//! CONTEXT: The scan's commands, on the host: the stops of a station without a network as they
//! always were, a stop on the network's own channel byte for byte, a plan longer than one command,
//! and a stop at home that has no home.
//! OWNERS: @drivers
//! TEST_SCENARIOS: see the tests' names

#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use nexus_driverkit::sdio::model::{self, Model};
use nexus_driverkit::sdio::Facts;
use nexus_driverkit::shared_ring::HostMem;
use wlan_chip::bus::{Io, Sdio};
use wlan_chip::channel::{self, Commands};
use wlan_chip::image::{self, KIND_NORMAL};
use wlan_chip::model::Chip;
use wlan_chip::radio::{Tuned, Width};
use wlan_chip::scan::{self, Stop, STOPS_MAX};
use wlan_chip::{Error, DEVICE, VENDOR};

type Bench = Io<Sdio<Arc<HostMem>, Model<Chip>>>;

const STOPS: [u8; 3] = [1, 9, 0x16];
const SCAN: [u8; 3] = [1, 9, 0x17];

fn bench() -> Bench {
    let facts = Facts {
        func: 1,
        block_bytes: 512,
        max_xfer: 511 * 512,
        vendor: VENDOR,
        device: DEVICE,
        epoch: 1,
    };
    let (client, host) = model::open(Chip::default(), facts, channel::DATA_BYTES).unwrap();
    let mut io = Io::new(Sdio { client, host });
    let container = include_bytes!("../../../../../../resources/firmware/wlan/rtw8852b_fw-2.bin");
    let image = image::find(container, 1, KIND_NORMAL).unwrap();
    wlan_chip::start(&mut io, image).unwrap();
    channel::open(&mut io).unwrap();
    io
}

/// Category, class and function of the commands since the last call, and their bodies.
fn commands(io: &mut Bench) -> Vec<([u8; 3], Vec<u8>)> {
    let card = &mut io.bus_mut().unwrap().host.card;
    let got = card.commands.drain(..);
    got.map(|raw| ([raw[0] & 3, raw[0] >> 2, raw[1]], raw[8..].to_vec())).collect()
}

fn away(channel: u8, stay_ms: u8) -> Stop {
    Stop { channel, stay_ms, home: false }
}

fn home(channel: u8) -> Stop {
    Stop { channel, stay_ms: 45, home: true }
}

/// One entry: its first eight bytes, and nothing behind them.
fn entry(first: [u8; 8]) -> Vec<u8> {
    let mut entry = first.to_vec();
    entry.resize(28, 0);
    entry
}

/// The scan's own command: what differs from nothing.
fn order(first: [u8; 8]) -> Vec<u8> {
    entry(first)
}

/// The bytes a scan had before a station could be in a network while it runs.
#[test]
fn a_scan_without_a_network_is_told_as_before() {
    let mut io = bench();
    let mut c = Commands::default();
    commands(&mut io);
    let stops = [away(1, 120), away(36, 110), away(149, 255)];
    let (_, later) = scan::begin(&mut io, &mut c, &stops, None).unwrap();
    assert!(later.is_empty());
    scan::stop(&mut io, &mut c, None).unwrap();
    let got = commands(&mut io);
    let list = [
        vec![3, 7, 0, 0],
        // Says when it entered, holds what waits, names no packet, only listens.
        entry([120, 20, 1, 1, 0x40, 0x20, 0xFF, 0x01]),
        entry([110, 20, 36, 36, 0x40, 0x60, 0xFF, 0x01]),
        entry([255, 20, 149, 149, 0x40, 0x60, 0xFF, 0x01]),
    ]
    .concat();
    let want = [
        (STOPS, list),
        (SCAN, order([0, 0, 0x10, 0, 1, 0, 0, 0])),
        (SCAN, order([0, 0, 0, 0, 1, 0, 0, 0])),
    ];
    assert_eq!(got, want);
}

/// 80 MHz around channel 42, the beacons on 36.
#[test]
fn a_home_stop_is_the_networks_own_channel() {
    let mut io = bench();
    let mut c = Commands::default();
    commands(&mut io);
    let network = Tuned::new(42, 36, Width::Mhz80);
    let stops = [away(1, 120), home(36), away(36, 120)];
    scan::begin(&mut io, &mut c, &stops, network).unwrap();
    // Every network's beacons come in, and none of them sets the station's clock.
    const FOLLOWS: u32 = 1 << 3;
    let clock = |io: &mut Bench| {
        io.flush().unwrap();
        io.bus_mut().unwrap().host.card.get(0xC400) & FOLLOWS
    };
    assert_eq!(clock(&mut io), 0);
    scan::stop(&mut io, &mut c, network).unwrap();
    scan::end(&mut io, network).unwrap();
    assert_eq!(clock(&mut io), FOLLOWS);
    let got = commands(&mut io);
    let list = [
        vec![3, 7, 0, 0],
        // Away: as without a network, and it says when it left too.
        entry([120, 20, 1, 1, 0xC0, 0x20, 0xFF, 0x01]),
        // At home: centre and primary, 80 MHz, 5 GHz; what is the station's goes, nothing is
        // held, no packet, the access point is told.
        entry([45, 0, 42, 36, 0xC2, 0x50, 0xFF, 0x02]),
        // The network's channel as one of those to listen on is a stop like every other.
        entry([120, 20, 36, 36, 0xC0, 0x60, 0xFF, 0x01]),
    ]
    .concat();
    // The channel to end on: its band, that there is one, its width, primary and centre.
    let want = [
        (STOPS, list),
        (SCAN, order([0, 0, 0x50, 0, 0x43, 36, 42, 0])),
        (SCAN, order([0, 0, 0x40, 0, 0x43, 36, 42, 0])),
    ];
    assert_eq!(got, want);

    // 40 MHz in the 2.4 GHz band.
    let network = Tuned::new(8, 6, Width::Mhz40);
    scan::begin(&mut io, &mut c, &[home(6)], network).unwrap();
    let got = commands(&mut io);
    assert_eq!(got[0].1[4..], entry([45, 0, 8, 6, 0xC1, 0x10, 0xFF, 0x02]));
    assert_eq!(got[1].1, order([0, 0, 0x10, 0, 0x23, 6, 8, 0]));
}

#[test]
fn test_reject_home_stop_without_a_network() {
    let mut io = bench();
    let mut c = Commands::default();
    commands(&mut io);
    let stops = [away(1, 120), home(36)];
    assert_eq!(scan::begin(&mut io, &mut c, &stops, None).err(), Some(Error::NoRoom));
    // A home that is not the network's is none.
    let other = Tuned::new(40, 40, Width::Mhz20);
    assert_eq!(scan::begin(&mut io, &mut c, &stops, other).err(), Some(Error::NoRoom));
    // It may be the last of a plan longer than one command: refused with the first.
    let mut long = vec![away(1, 120); STOPS_MAX + 3];
    long.push(home(36));
    assert_eq!(scan::begin(&mut io, &mut c, &long, None).err(), Some(Error::NoRoom));
    assert_eq!(scan::begin(&mut io, &mut c, &[], other).err(), Some(Error::NoRoom));
    assert!(commands(&mut io).is_empty(), "nothing of a refused scan is on the bus");
}

/// A scan over every channel while in a network: 38 stops away, home behind each.
#[test]
fn a_long_plan_becomes_two_scans() {
    let mut io = bench();
    let mut c = Commands::default();
    commands(&mut io);
    let network = Tuned::new(36, 36, Width::Mhz20);
    let plan: Vec<Stop> = (0..38).flat_map(|i| [away(1 + i, 120), home(36)]).collect();
    assert_eq!((plan.len(), STOPS_MAX), (76, 69));

    let (_, later) = scan::begin(&mut io, &mut c, &plan, network).unwrap();
    assert_eq!(later, &plan[69..]);
    let got = commands(&mut io);
    assert_eq!((got.len(), got[0].0, got[1].0), (2, STOPS, SCAN));
    assert_eq!((got[0].1[0], got[0].1.len()), (69, 4 + 69 * 28));

    let (_, last) = scan::begin(&mut io, &mut c, later, network).unwrap();
    assert!(last.is_empty());
    let got = commands(&mut io);
    assert_eq!((got[0].1[0], got[0].1.len()), (7, 4 + 7 * 28));
    // The second begins where the first ended: at home.
    assert_eq!(got[0].1[4..12], [45, 0, 36, 36, 0xC0, 0x50, 0xFF, 0x02]);
    assert_eq!(got[1].1, order([0, 0, 0x50, 0, 0x03, 36, 36, 0]));
    let card = &io.bus_mut().unwrap().host.card;
    assert_eq!(card.stops.len(), 7);
}
