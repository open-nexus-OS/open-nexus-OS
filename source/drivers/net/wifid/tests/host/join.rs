// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! A network joined with the real driver: the chip has the keys and the addresses the modelled
//! access point expects, the stack's frames cross both ways, and all of it is taken back.

use nexus_driverkit::netring::LINK_UP;
use nexus_wlan::cipher::CCMP_HEADER;
use nexus_wlan::frame::{Header, Kind, Subtype};
use nexus_wlan::record::{Failure, State};
use nexus_wlan_model::access_point::{AccessPoint, Config, Protection};
use nexus_wlan_model::net::{Net, ARP, ROUTER, ROUTER_MAC};
use wifid::driver::Stop;
use wlan_chip::model::Heard;

use crate::bench::{started, Bench, Known, ADDRESS};

const HOME: Known = Known { name: "Harbour", passphrase: "seven tall ships" };
const CHANNEL: u8 = 36;
const NEW_ETHERNET: u16 = 0x88B5;

fn home(protection: Protection) -> AccessPoint {
    let mut config = Config::new(1, HOME.name, Some(HOME.passphrase), CHANNEL);
    config.protection = protection;
    // Everything the chip can do, on 80 MHz.
    let mut extra = wifid::can::radio(None).five;
    extra.extend_from_slice(&[61, 22, CHANNEL, 5]);
    extra.extend_from_slice(&[0; 20]);
    extra.extend_from_slice(&[192, 5, 1, 42, 0, 0, 0]);
    config.extra = extra;
    let mut point = AccessPoint::new(config);
    point.behind = Some(Net::default());
    point
}

/// A driver whose radio is on, near one network it knows.
fn near(mut point: AccessPoint) -> Bench {
    point.tick(0);
    let frame = point.out.pop().expect("a beacon");
    let mut bench = started(|chip| {
        chip.air = vec![Heard { channel: point.config.channel, signal: -50, frame }];
    });
    bench.point = Some(point);
    bench.known = Some(HOME);
    bench.turn_on();
    bench
}

fn joined(protection: Protection) -> Bench {
    let mut bench = near(home(protection));
    bench.reaches(State::Joined);
    bench.run(100).unwrap();
    bench
}

/// Who has the router's address?
fn question() -> Vec<u8> {
    let head = [0, 1, 8, 0, 6, 4, 0, 1];
    let mut asked = [&[0xFF; 6][..], &ADDRESS, &ARP.to_be_bytes(), &head].concat();
    asked.extend_from_slice(&ADDRESS);
    asked.extend_from_slice(&[10, 77, 0, 20, 0, 0, 0, 0, 0, 0]);
    asked.extend_from_slice(&ROUTER);
    asked
}

fn packet(number: u16, len: usize) -> Vec<u8> {
    let mut frame = [&ROUTER_MAC[..], &ADDRESS, &NEW_ETHERNET.to_be_bytes()].concat();
    frame.extend_from_slice(&number.to_be_bytes());
    frame.resize(len, 0x55);
    frame
}

impl Bench {
    fn point(&mut self) -> &mut AccessPoint {
        self.point.as_mut().unwrap()
    }

    /// The stack asks for its router and gets its answer.
    fn crosses(&mut self) {
        let errors = self.stack.errors();
        assert_eq!(self.stack.tx_send(&question()).unwrap(), Some(true));
        self.run(10).unwrap();
        let answer = self.frame().expect("the router answers");
        assert_eq!((&answer[..6], &answer[12..14]), (&ADDRESS[..], &ARP.to_be_bytes()[..]));
        assert_eq!(answer[28..32], ROUTER);
        self.stack.tx_reap().unwrap();
        self.stack.rx_fill(32).unwrap();
        assert_eq!(self.stack.errors(), errors);
    }

    fn holds_the_keys(&mut self) {
        let theirs = self.point().traffic_key().unwrap();
        let bus = self.bus.borrow();
        assert_eq!(bus.card.key_in(0).as_ref(), Some(theirs.expose()));
    }
}

#[test]
fn a_network_is_joined_and_carries_the_stacks_frames() {
    for protection in [Protection::Off, Protection::Required] {
        let mut bench = joined(protection);
        assert!(bench.point().in_use());
        assert_eq!(bench.point().counts.associations, 1);
        bench.holds_the_keys();
        let link = bench.stack.link();
        assert_eq!(link & LINK_UP, LINK_UP);
        assert_eq!(bench.stack.mac_now().unwrap(), ADDRESS);
        assert_eq!(bench.bus.borrow().card.member(), Some(1));
        for _ in 0..3 {
            bench.crosses();
        }
        let stats = bench.driver.stats();
        assert_eq!((stats.port.tx, stats.port.rx), (3, 3));
        assert_eq!(stats.lost, Default::default(), "{protection:?}");
        assert_eq!(bench.point().counts.wrong_checks, 0);

        // The key frames of the handshake went out in the clear, every packet enciphered.
        let data: Vec<_> = bench.sent.iter().filter_map(|frame| Header::parse(frame)).collect();
        let data = data.iter().filter(|header| header.kind == Kind::Data);
        let open: Vec<bool> = data.map(|header| header.protected).collect();
        assert_eq!(open, [false, false, true, true, true]);
        // No line names what was joined.
        let lines = bench.lines.borrow();
        assert!(lines.iter().any(|line| line.starts_with("wifid: joined (ms=")), "{lines:?}");
        assert!(lines.iter().all(|line| !line.contains(HOME.name)));
    }
}

/// The access point lets the station in with the handshake's last message, before the chip has the
/// keys in place: a frame the stack sends in between would be lost without a word.
#[test]
fn the_stack_is_let_in_when_the_chip_says_that_the_keys_are_in_place() {
    let mut bench = near(home(Protection::Required));
    bench.bus.borrow_mut().card.keys_take_long = true;
    bench.reaches(State::Joined);
    assert!(bench.point().in_use());
    assert_eq!(bench.stack.link(), 0);
    let packets = |bench: &Bench| {
        let heads = bench.sent.iter().filter_map(|frame| Header::parse(frame));
        heads.filter(|header| header.kind == Kind::Data && header.protected).count()
    };
    assert_eq!(packets(&bench), 0);

    bench.bus.borrow_mut().card.keys_done();
    bench.run(1).unwrap();
    assert_eq!(bench.stack.link() & LINK_UP, LINK_UP);
    bench.crosses();
    assert_eq!(packets(&bench), 1);
    // New keys later close nothing: the old ones are there until the chip has them.
    bench.bus.borrow_mut().card.keys_take_long = true;
    let now = bench.now.get();
    bench.point().rekey_group(now);
    bench.settle().unwrap();
    assert_eq!(bench.stack.link() & LINK_UP, LINK_UP);
}

/// A chip that never says it has no network either.
#[test]
fn test_reject_a_network_whose_keys_the_chip_never_confirms() {
    let mut bench = near(home(Protection::Off));
    bench.bus.borrow_mut().card.keys_take_long = true;
    let why = bench.run(5_000).unwrap_err();
    assert!(matches!(why, Stop::NoAnswer(_)), "{why:?}");
    assert_eq!(bench.stack.link(), 0);
}

/// Offers in both directions: the chip gets the row for what comes in, and is told how much of the
/// ordinary traffic goes out in one piece.
#[test]
fn gathered_frames_go_both_ways() {
    let mut bench = joined(Protection::Required);
    bench.point().offer_aggregates(64);
    bench.run(10).unwrap();
    assert!(bench.point().aggregates_granted);
    assert_eq!(bench.bus.borrow().card.gathers().len(), 1);
    // One is lost and never comes: what is behind it waits for a while, then goes to the stack.
    for (number, lost) in [(1, false), (2, true), (3, false), (4, false)] {
        bench.point().send_in_flow(&[number; 60], lost);
    }
    bench.run(300).unwrap();
    let got: Vec<u8> = std::iter::from_fn(|| bench.frame()).map(|frame| frame[14]).collect();
    assert_eq!(got, [1, 3, 4]);

    bench.crosses();
    let head = &bench.heads.last().unwrap().head;
    assert_eq!((head[3] >> 12 & 3, head[7] & 0xFF), (1, 63), "gathered, 64 at most");
}

#[test]
fn new_keys_of_the_network_come_into_use() {
    let mut bench = joined(Protection::Required);
    let first = bench.bus.borrow().card.key_in(0);
    for round in 0..3 {
        let now = bench.now.get();
        bench.point().rekey_pair(now);
        bench.run(50).unwrap();
        bench.holds_the_keys();
        assert_ne!(bench.bus.borrow().card.key_in(0), first, "round {round}");
        bench.crosses();
        let now = bench.now.get();
        bench.point().rekey_group(now);
        bench.run(50).unwrap();
        // To everybody, under the group's new key.
        bench.point().send_data(NEW_ETHERNET, &[round; 50], true);
        bench.run(5).unwrap();
        let frame = bench.frame().expect("a frame to all");
        assert_eq!((&frame[..6], frame[14]), (&[0xFF; 6][..], round));
        bench.crosses();
    }
    assert_eq!(bench.point().counts.wrong_checks, 0);
    assert_eq!(bench.driver.stats().lost, Default::default());
}

#[test]
fn off_says_goodbye_and_takes_all_of_it_back() {
    for protection in [Protection::Off, Protection::Required] {
        let mut bench = joined(protection);
        bench.sent.clear();
        bench.switch(false);
        bench.run(1_000).unwrap();
        // With protection the goodbye proves that it is ours: enciphered by the driver itself.
        assert_eq!(bench.point().counts.goodbyes, 1);
        assert_eq!(bench.stack.link(), 0);
        {
            let bus = bench.bus.borrow();
            assert!((0..8).all(|row| bus.card.key_in(row).is_none()), "a key stayed behind");
            assert_eq!((bus.card.addresses().1, bus.card.member()), ([0; 6], None));
        }
        // The stack's frames go back to it, and none of them on the air.
        bench.stack.tx_send(&question()).unwrap();
        bench.run(1_000).unwrap();
        bench.stack.tx_reap().unwrap();
        assert_eq!((bench.sent.len(), bench.driver.stats().port.unsent), (1, 1));

        bench.switch(true);
        bench.reaches(State::Joined);
        bench.crosses();
    }
}

#[test]
fn a_wrong_key_is_said_and_nothing_of_it_stays() {
    let mut bench = near(home(Protection::Off));
    bench.known = Some(Known { passphrase: "seven small ships", ..HOME });
    bench.run(20_000).unwrap();
    let record = bench.driver.desk().record();
    assert_eq!(record.error, Failure::WrongKey);
    assert_eq!(bench.stack.link(), 0);
    let bus = bench.bus.borrow();
    assert!((0..8).all(|row| bus.card.key_in(row).is_none()));
    assert_eq!(bus.card.addresses().1, [0; 6]);
}

/// The rules' last check: with a scan the radio is somewhere else, and what is sent then leaves on
/// a channel nobody looked at.
#[test]
fn test_reject_a_frame_while_the_radio_is_moved() {
    let mut bench = joined(Protection::Off);
    let now = bench.now.get();
    assert!(bench.driver.desk().user_scan(now));
    // The scan runs from the pass that carries it out.
    bench.driver.pass().unwrap();
    assert!(bench.bus.borrow_mut().card.scans() || bench.bus.borrow_mut().turn().unwrap());
    bench.sent.clear();
    bench.stack.tx_send(&question()).unwrap();
    while {
        bench.bus.borrow_mut().turn().unwrap();
        bench.bus.borrow().card.scans()
    } {
        bench.driver.pass().unwrap();
        assert!(bench.bus.borrow().card.aired.is_empty(), "a frame left during the scan");
    }
    // Back on its channel it goes, and nobody asked for it again.
    bench.run(100).unwrap();
    let frame = bench.frame().expect("the router's answer");
    assert_eq!(frame[12..14], ARP.to_be_bytes());
    assert_eq!(bench.driver.stats().lost.unsent, 0);
}

#[test]
fn an_access_point_that_vanishes_is_asked_and_then_left() {
    let mut bench = joined(Protection::Required);
    bench.point().off = true;
    // The firmware missed its beacons and says so: about member 1, kind 0.
    let event = [0x05, 0x0D, 0, 0, 12, 0, 0, 0, 1, 0, 0, 0];
    bench.bus.borrow_mut().card.receive(10, &event);
    bench.run(2_000).unwrap();
    let probes = bench.sent.iter().filter_map(|frame| Header::parse(frame));
    let probes = probes.filter(|header| {
        header.kind == Kind::Management && header.management() == Subtype::ProbeRequest
    });
    assert!(probes.count() >= 4, "it is asked first");
    assert_eq!(bench.stack.link(), 0);
    assert_ne!(bench.driver.desk().record().state, State::Joined);
}

impl Bench {
    /// Hands the stack's side as many frames of `len` bytes as it takes, and gives the chip time.
    fn floods(&mut self, frames: u16, len: usize) {
        let mut next = 0;
        while next < frames {
            while next < frames && self.stack.tx_send(&packet(next, len)).unwrap().is_some() {
                next += 1;
            }
            self.settle().unwrap();
            self.stack.tx_reap().unwrap();
        }
        self.run(5).unwrap();
    }

    fn numbers(&mut self) -> Vec<u16> {
        let got = std::mem::take(&mut self.point().delivered);
        got.iter().map(|payload| u16::from_be_bytes([payload[0], payload[1]])).collect()
    }
}

#[test]
fn many_frames_go_in_their_order_and_wake_nobody_for_each() {
    let mut bench = joined(Protection::Off);
    bench.point().delivered.clear();
    let notifies = |bench: &Bench| {
        let bus = bench.bus.borrow();
        bus.notify_in + bus.stats().notify_out
    };
    let before = (notifies(&bench), bench.driver.stats());
    bench.floods(600, 1_514);
    assert_eq!(bench.numbers(), (0..600).collect::<Vec<_>>());
    let stats = bench.driver.stats();
    let batches = stats.batches - before.1.batches;
    assert!(batches <= 600 / 16, "{batches} sequences for 600 frames");
    let wakes = notifies(&bench) - before.0;
    assert!(wakes <= 2 * batches + 20, "{wakes} notifies for {batches} sequences");
    assert_eq!((stats.looks, stats.lost.unsent), (0, 0));
}

/// A chip that sends slower than the stack gives: nothing is lost, the stack keeps what has no
/// room, and the driver looks once a millisecond until there is some.
#[test]
fn a_full_chip_holds_the_stack_back_and_loses_nothing() {
    let mut bench = joined(Protection::Off);
    bench.point().delivered.clear();
    bench.bus.borrow_mut().card.frames_leave = false;
    bench.bus.borrow_mut().card.frames_left();
    let mut next = 0;
    let mut got = Vec::new();
    for _ in 0..12 {
        // As much as goes in: more than the chip has room for.
        for _ in 0..8 {
            while bench.stack.tx_send(&packet(next, 1_514)).unwrap().is_some() {
                next += 1;
            }
            bench.settle().unwrap();
            bench.stack.tx_reap().unwrap();
        }
        // Two milliseconds later the air took what the chip had.
        bench.run(2).unwrap();
        bench.bus.borrow_mut().card.frames_left();
        bench.run(1).unwrap();
        got.append(&mut bench.numbers());
    }
    bench.bus.borrow_mut().card.frames_leave = true;
    bench.bus.borrow_mut().card.frames_left();
    bench.run(5).unwrap();
    got.append(&mut bench.numbers());
    assert_eq!(got, (0..next).collect::<Vec<_>>());
    let looks = bench.driver.stats().looks;
    assert!((1..=40).contains(&looks), "{looks} looks in 36 ms");
    // With room again nothing looks any more.
    bench.run(100).unwrap();
    assert_eq!(bench.driver.stats().looks, looks);
}

/// What a sealed frame holds beside its own bytes.
#[test]
fn the_ciphers_room_is_made() {
    let mut bench = joined(Protection::Off);
    bench.sent.clear();
    bench.stack.tx_send(&packet(1, 1_514)).unwrap();
    bench.run(2).unwrap();
    let frame = bench.sent.last().unwrap();
    // 26 bytes of header, the cipher's, the packet's kind in 8 for 14, the check.
    assert_eq!(frame.len(), 26 + CCMP_HEADER + 8 + 1_500 + 8);
}

/// Packets of other people's networks reach a radio that is in none; they are no loss of its own.
#[test]
fn without_a_network_other_peoples_packets_count_nowhere() {
    let mut bench = near(home(Protection::Off));
    bench.known = None;
    bench.run(100).unwrap();
    let mut frame = vec![0x08, 0x42, 0, 0];
    frame.extend_from_slice(&[0xFF; 6]);
    frame.extend_from_slice(&[2, 0, 0, 0, 7, 7, 2, 0, 0, 0, 7, 8, 0, 0]);
    frame.extend_from_slice(&[0x55; 60]);
    bench.bus.borrow_mut().card.arrives(&frame, -70, false);
    bench.run(100).unwrap();
    assert_eq!(bench.driver.stats().lost, Default::default());
    assert_eq!(bench.stack.link(), 0);
}
