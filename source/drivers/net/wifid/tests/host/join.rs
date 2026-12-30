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

use crate::bench::{started, Bench, Known, ADDRESS, MS};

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

impl Bench {
    /// The user asks what is in reach: the firmware has the scan, the radio is on no stop yet.
    fn scans(&mut self) {
        let now = self.now.get();
        assert!(self.driver.desk().user_scan(now));
        self.rest().unwrap();
        let mut bus = self.bus.borrow_mut();
        assert!(bus.card.scans() && bus.card.away());
        bus.card.aired.clear();
    }

    /// The scan's time on its stop is over, and the driver heard where the radio is now.
    fn next_stop(&mut self) {
        self.rest().unwrap();
        assert!(self.bus.borrow_mut().card.scan_goes_on());
        self.rest().unwrap();
    }

    /// Frames the chip was handed and nobody took off the air yet.
    fn handed(&self) -> usize {
        self.bus.borrow().card.aired.len()
    }

    /// Where the bus carried the command that ends a scan, and the first one named `id` behind
    /// `from`.
    fn ended_before(&self, from: usize, id: [u8; 2]) -> (Option<usize>, Option<usize>) {
        let bus = self.bus.borrow();
        let commands = &bus.card.commands[from..];
        let ends = |raw: &Vec<u8>| raw[..2] == [0x25, 0x17] && raw[8 + 2] >> 4 & 1 == 0;
        (commands.iter().position(ends), commands.iter().position(|raw| raw[..2] == id))
    }
}

/// The rules' last check: with a scan the radio is somewhere else, and what is sent then leaves on
/// a channel nobody looked at. The driver knows the radio at home from the firmware's word that it
/// came there until shortly before the stay ends; everything else is away.
#[test]
fn test_reject_send_while_away() {
    let mut bench = joined(Protection::Off);
    bench.scans();
    bench.stack.tx_send(&packet(0, 300)).unwrap();
    bench.rest().unwrap();
    assert_eq!(bench.handed(), 0, "the scan began: nobody said that the radio is at home");
    bench.next_stop();
    assert!(bench.bus.borrow().card.away());
    assert_eq!(bench.handed(), 0, "a stop away from home");

    // At home what waited goes; near the end of the stay nothing more is handed over.
    bench.next_stop();
    assert!(!bench.bus.borrow().card.away());
    assert_eq!(bench.handed(), 1);
    bench.now.set(bench.now.get() + 34 * MS);
    bench.stack.tx_send(&packet(1, 300)).unwrap();
    bench.rest().unwrap();
    assert_eq!(bench.handed(), 2);
    bench.now.set(bench.now.get() + MS);
    bench.stack.tx_send(&packet(2, 300)).unwrap();
    bench.rest().unwrap();
    assert_eq!(bench.handed(), 2, "the radio may be gone before the bus has carried it");

    // Nor a frame of the station's own, here its answer to an offer: it is counted, not sent.
    let unsent = bench.driver.stats().lost.unsent;
    bench.point().offer_aggregates(64);
    assert!(bench.talk());
    bench.rest().unwrap();
    assert_eq!(bench.driver.stats().lost.unsent, unsent + 1);
    assert_eq!(bench.handed(), 0);
}

/// The user leaves while the radio is on another channel. The access point is to hear it, or it
/// keeps the station: the scan is ended, the goodbye goes, and then the keys are taken back.
#[test]
fn a_scan_gives_way_to_a_goodbye() {
    let mut bench = joined(Protection::Off);
    bench.scans();
    bench.next_stop();
    assert!(bench.bus.borrow().card.away());
    let from = bench.bus.borrow().card.commands.len();
    bench.switch(false);
    bench.rest().unwrap();
    let (ended, left) = bench.ended_before(from, [0x29, 1]);
    assert!(ended.is_some() && ended < left, "the scan ends first: {ended:?} {left:?}");
    {
        let bus = bench.bus.borrow();
        let goodbye = bus.card.aired.iter().find(|aired| aired.frame[0] == 12 << 4);
        assert!(goodbye.is_some_and(|aired| aired.away.is_none()), "{:?}", bus.card.aired);
    }
    bench.run(100).unwrap();
    assert!(!bench.point().in_use(), "it lets the station go");
    assert!(bench.bus.borrow().card.member().is_none());
    assert_eq!(bench.driver.stats().lost.unsent, 0);
    let bus = bench.bus.borrow();
    assert!(!bus.card.scans() && bus.card.member().is_none());
    assert!(bench.heads.iter().all(|aired| aired.away.is_none()), "sent on a foreign channel");
}

/// The access point changes the keys while a scan runs: the scan is ended, the answer goes from the
/// network's channel, and the new key is in place.
#[test]
fn a_scan_gives_way_to_a_key_frame() {
    let mut bench = joined(Protection::Required);
    let first = bench.bus.borrow().card.key_in(0);
    bench.scans();
    bench.next_stop();
    bench.next_stop();
    assert!(!bench.bus.borrow().card.away(), "at home the access point is heard");
    let from = bench.bus.borrow().card.commands.len();
    let now = bench.now.get();
    bench.point().rekey_pair(now);
    bench.run(50).unwrap();

    bench.holds_the_keys();
    assert_ne!(bench.bus.borrow().card.key_in(0), first);
    let (ended, key) = bench.ended_before(from, [0x29, 1]);
    assert!(ended.is_some() && ended < key, "the scan ends first: {ended:?} {key:?}");
    assert!(!bench.bus.borrow().card.scans());
    {
        let lines = bench.lines.borrow();
        let done = lines.iter().rev().find(|line| line.starts_with("wifid: scan done ("));
        assert!(done.is_some_and(|line| line.ends_with(" stops=1)")), "{lines:#?}");
    }
    assert_eq!(bench.point().counts.wrong_checks, 0);
    assert_eq!(bench.driver.stats().lost, Default::default());
    assert!(bench.heads.iter().all(|aired| aired.away.is_none()), "sent on a foreign channel");
    bench.crosses();
}

/// A scan over every channel while the stack sends without a pause: a frame on every stop, at home
/// or away. None leaves on a channel that is not the network's, none is lost, and they arrive in
/// their order. The firmware may name a stop at home with a word of its own, or not.
#[test]
fn frames_wait_for_the_way_home() {
    for names_home in [true, false] {
        let mut bench = joined(Protection::Off);
        bench.point().delivered.clear();
        bench.heads.clear();
        bench.sent.clear();
        {
            let mut other = AccessPoint::new(Config::new(2, "Next door", None, 6));
            other.tick(0);
            let frame = other.out.pop().expect("a beacon");
            let mut bus = bench.bus.borrow_mut();
            bus.card.air.push(Heard { channel: 6, signal: -70, frame });
            bus.card.names_home = names_home;
        }
        let from = bench.bus.borrow().card.commands.len();
        bench.scans();
        let (mut next, mut at_home) = (0, 0);
        while bench.bus.borrow().card.scans() {
            assert!(bench.stack.tx_send(&packet(next, 300)).unwrap().is_some());
            next += 1;
            bench.rest().unwrap();
            let away = bench.bus.borrow().card.away();
            assert!(!away || bench.handed() == 0, "handed over away from home (frame {next})");
            at_home += usize::from(!away);
            // The access point takes what is on the air, and the stop's time is over.
            bench.talk();
            bench.next_stop();
            bench.stack.tx_reap().unwrap();
        }
        bench.run(50).unwrap();

        // The scan is over: the access point hears that the station is here, and awake.
        let said = bench.sent.iter().filter(|frame| frame[..2] == [0x48, 1]).count();
        assert_eq!(said, 1);

        // The plan: every channel the rules of the network's country let it listen on, home
        // behind each; more than one command holds. A frame before the first stop, on each stop,
        // and between the two commands.
        let away = at_home;
        assert!(away >= 38 && usize::from(next) == 2 * away + 2, "{next} frames, {away} stops");
        assert_eq!(bench.numbers(), (0..next).collect::<Vec<_>>());
        assert!(bench.heads.iter().all(|aired| aired.away.is_none()), "sent on a foreign channel");
        let stats = bench.driver.stats();
        assert_eq!((stats.lost.unsent, stats.port.unsent), (0, 0));
        let bus = bench.bus.borrow();
        let lists = bus.card.commands[from..].iter().filter(|raw| raw[..2] == [0x25, 0x16]);
        let lists: Vec<usize> = lists.map(|raw| usize::from(raw[8])).collect();
        assert_eq!(lists, [69, 2 * away - 69]);
        let lines = bench.lines.borrow();
        let done = lines.iter().rev().find(|line| line.starts_with("wifid: scan done ("));
        let done = done.expect("the scan's line");
        // Both networks are in the list, and the line counts the stops away from home alone.
        assert!(done.starts_with("wifid: scan done (n=2 "), "{done}");
        assert!(done.ends_with(&format!(" stops={away})")), "{done}");
        // As many stays at home, and by which word the firmware named them.
        let named = u8::from(names_home);
        let home = format!("wifid: scan home (stays={away} of={away} named={named} away_ms=");
        assert!(lines.iter().any(|line| line.starts_with(&home)), "{home} {lines:#?}");
    }
}

#[test]
fn an_access_point_that_vanishes_is_asked_and_then_left() {
    let mut bench = joined(Protection::Required);
    bench.point().off = true;
    assert!(bench.bus.borrow_mut().card.beacons_stop(), "the firmware was not told to watch");
    bench.run(2_000).unwrap();
    let probes = bench.sent.iter().filter_map(|frame| Header::parse(frame));
    let probes = probes.filter(|header| {
        header.kind == Kind::Management && header.management() == Subtype::ProbeRequest
    });
    assert!(probes.count() >= 4, "it is asked first");
    assert_eq!(bench.stack.link(), 0);
    assert_ne!(bench.driver.desk().record().state, State::Joined);
}

/// Beacons alone: every one of them comes up, nothing meant for an access point does, and the
/// process wakes for nothing else. A transfer in the window, and it says nothing.
#[test]
fn a_quiet_network_says_what_it_costs() {
    let mut bench = joined(Protection::Required);
    bench.bus.borrow_mut().card.arrives(&[4 << 4, 0, 0, 0, 0xFF, 0, 0, 0, 0, 0], -60, false);
    bench.run(25_000).unwrap();
    let said = |bench: &Bench| -> Vec<String> {
        bench.lines.borrow().iter().filter(|line| line.contains("wifid: idle (")).cloned().collect()
    };
    let lines = said(&bench);
    assert_eq!(lines.len(), 2, "{lines:?}");
    for line in &lines {
        assert!(line.contains(" beacons=9") || line.contains(" beacons=10"), "{line}");
        // `empty` says nothing here: this bench runs a pass without a wake, twice a beacon.
        assert!(line.contains(" foreign=0 "), "{line}");
        assert!(line.contains(" own=0 sent=0 "), "{line}");
    }
    bench.run(300_000).unwrap();
    assert_eq!(said(&bench).len(), 6, "a night adds nothing");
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
