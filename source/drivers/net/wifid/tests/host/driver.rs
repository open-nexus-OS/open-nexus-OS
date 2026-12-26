// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The driver over the real rings: the host service's side runs in place whenever it sleeps.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use nexus_driverkit::sdio::client::{BusError, Host};
use nexus_driverkit::sdio::model::{self, Model};
use nexus_driverkit::sdio::Facts;
use nexus_driverkit::shared_ring::HostMem;
use wifid::driver::{Driver, Process, Stop};
use wifid::firmware;
use wlan_chip::channel::{DATA_BYTES, RX_BYTES};
use wlan_chip::image::{self, KIND_NORMAL};
use wlan_chip::model::{Chip, Heard, ScanEnds, HALT_DMA};
use wlan_chip::radio::Unit;
use wlan_chip::wire::Command;
use wlan_chip::{Error, DEVICE, VENDOR};

type Bus = Rc<RefCell<Model<Chip>>>;

/// The process around the driver: the host's side, a clock, the lines.
struct Around {
    bus: Bus,
    now: Rc<Cell<u64>>,
    lines: Rc<RefCell<Vec<String>>>,
}

impl Host for Around {
    fn notify(&mut self) {
        self.bus.borrow_mut().notify();
    }
    fn sleep(&mut self) -> Result<(), BusError> {
        self.now.set(self.now.get() + 1_000);
        self.bus.borrow_mut().sleep()
    }
}

impl Process for Around {
    fn now_ns(&self) -> u64 {
        self.now.get()
    }
    fn line(&mut self, line: &str) {
        self.lines.borrow_mut().push(line.into());
    }
    fn ready(&mut self, line: &str) {
        self.line(line);
    }
}

struct Bench {
    bus: Bus,
    now: Rc<Cell<u64>>,
    lines: Rc<RefCell<Vec<String>>>,
    driver: Driver<Arc<HostMem>, Around>,
}

fn facts() -> Facts {
    Facts {
        func: 1,
        block_bytes: 512,
        max_xfer: 511 * 512,
        vendor: VENDOR,
        device: DEVICE,
        epoch: 7,
    }
}

fn begin(chip: Chip, facts: Facts) -> Result<Bench, Stop> {
    let (client, host) = model::open(chip, facts, DATA_BYTES).unwrap();
    let bus = Rc::new(RefCell::new(host));
    let (now, lines) = (Rc::new(Cell::new(5_000_000)), Rc::default());
    let around = Around { bus: bus.clone(), now: now.clone(), lines: Rc::clone(&lines) };
    let driver = Driver::start(client, around, 0)?;
    Ok(Bench { bus, now, lines, driver })
}

fn started(change: impl FnOnce(&mut Chip)) -> Bench {
    let mut chip = Chip::default();
    change(&mut chip);
    begin(chip, facts()).unwrap()
}

impl Bench {
    /// The process's loop until both sides have nothing to do.
    fn settle(&mut self) -> Result<(), Stop> {
        loop {
            if self.driver.pass()? && !self.bus.borrow_mut().turn().unwrap() {
                return Ok(());
            }
        }
    }

    fn receive(&self, kind: u32, packet: &[u8]) {
        self.bus.borrow_mut().card.receive(kind, packet);
    }
}

#[test]
fn from_an_opened_function_to_the_first_answer() {
    let mut bench = started(|_| {});
    assert!(!bench.driver.is_ready());
    assert!(bench.driver.next_deadline().is_some());
    bench.settle().unwrap();
    assert!(bench.driver.is_ready());
    let lines = bench.lines.borrow();
    assert_eq!(lines.len(), 4, "{lines:?}");
    assert!(lines[0].starts_with("wifid: firmware up (version=0.29.29."), "{}", lines[0]);
    assert!(lines[1].starts_with("wifid: radio up (paths=2 no-"), "{}", lines[1]);
    assert!(lines[2].starts_with("wifid: ready (first event ms="), "{}", lines[2]);
    assert!(lines[3].starts_with("wifid: scan done (n=0 bands=0 ms="), "{}", lines[3]);
}

/// Many packets in one read, reads one after the other, kinds nobody takes yet.
#[test]
fn what_the_queue_brings_is_taken_and_the_interrupt_armed_again() {
    let mut bench = started(|_| {});
    bench.settle().unwrap();
    let before = bench.driver.stats();
    for round in 0..40 {
        bench.receive(0, &[0xAA; 1500]);
        bench.receive(1, &[1; 40]);
        bench.receive(10, &[0x02, 0xEE, 0, 0, 8, 0, 0, 0]);
        // The firmware's log: known, and nobody's answer.
        bench.receive(10, &[0x01, 0x02, 0, 0, 12, 0, 0, 0, 1, 2, 3, 4]);
        bench.settle().unwrap();
        let got = bench.driver.stats();
        assert_eq!(got.reads, before.reads + round + 1);
        assert_eq!(got.others, round + 1);
        assert_eq!(got.unknown, round + 1);
        assert_eq!(got.events, before.events + round + 1);
        assert_eq!(got.bad, 0);
    }
}

/// A wake costs the bus one notify each way at most.
#[test]
fn a_read_costs_at_most_two_notifies() {
    let mut bench = started(|_| {});
    bench.settle().unwrap();
    let notifies = |bench: &Bench| {
        let bus = bench.bus.borrow();
        bus.notify_in + bus.stats().notify_out
    };
    let before = notifies(&bench);
    for _ in 0..10 {
        bench.receive(0, &[0; 800]);
        bench.settle().unwrap();
    }
    // The interrupt's reads, the read of the queue: a sequence each.
    assert!(notifies(&bench) - before <= 10 * 3, "{}", notifies(&bench) - before);
}

#[test]
fn a_command_the_firmware_refuses_ends_the_driver() {
    let mut bench = started(|chip| chip.result = Some(3));
    // The first of those that make it a station.
    let got = bench.settle();
    assert!(matches!(got, Err(Stop::Refused { result: 3, .. })), "{got:?}");
    assert!(!bench.driver.is_ready());
}

#[test]
fn a_firmware_that_says_nothing_is_given_its_time_and_no_more() {
    let mut bench = started(|chip| chip.result = None);
    bench.settle().unwrap();
    let due = bench.driver.next_deadline().unwrap();
    bench.now.set(due - 1);
    bench.settle().unwrap();
    bench.now.set(due);
    // The last of those that make it a station.
    let last = Command { category: 1, class: 5, function: 2 };
    assert_eq!(bench.settle(), Err(Stop::NoAnswer(last)));
}

/// The answer lies in the queue when the time is over, or is being read: it counts.
#[test]
fn an_answer_that_waits_when_the_time_is_over_counts() {
    let mut bench = started(|_| {});
    bench.bus.borrow_mut().turn().unwrap();
    bench.now.set(bench.driver.next_deadline().unwrap());
    assert_eq!(bench.driver.pass(), Ok(true));
    // The read is out: no timer runs against it.
    assert_eq!(bench.driver.next_deadline(), None);
    bench.settle().unwrap();
    assert!(bench.driver.is_ready());
}

#[test]
fn a_firmware_that_stops_ends_the_driver() {
    let mut bench = started(|_| {});
    bench.settle().unwrap();
    bench.bus.borrow_mut().card.halted = Some(HALT_DMA);
    assert_eq!(bench.settle(), Err(Stop::Chip(Error::Halted(HALT_DMA))));
}

#[test]
fn test_reject_a_length_beyond_the_place_for_it() {
    let mut bench = started(|_| {});
    bench.settle().unwrap();
    bench.bus.borrow_mut().card.claims = Some(RX_BYTES + 1);
    assert_eq!(bench.settle(), Err(Stop::Chip(Error::Length(RX_BYTES + 1))));
}

/// Packets that lie about their length cost their read, never the driver.
#[test]
fn test_reject_a_packet_longer_than_its_read() {
    let mut bench = started(|_| {});
    bench.settle().unwrap();
    // Its descriptor says 64 bytes; the packet it lies in has 16.
    let mut inner = [0u8; 16];
    inner[..4].copy_from_slice(&(64u32 | 10 << 24).to_le_bytes());
    bench.receive(10, &[]);
    bench.receive(10, &inner);
    bench.settle().unwrap();
    bench.receive(10, &[0x01, 0x02, 0, 0, 0xFF, 0x3F, 0, 0]);
    bench.settle().unwrap();
    assert!(bench.driver.stats().unknown >= 1);
    assert!(bench.driver.is_ready());
}

#[test]
fn a_card_that_goes_ends_the_driver_without_blame() {
    let mut bench = started(|_| {});
    bench.settle().unwrap();
    bench.bus.borrow_mut().pull().unwrap();
    assert_eq!(bench.settle(), Err(Stop::BusGone));
}

#[test]
fn a_host_that_dies_during_the_start_ends_it() {
    let mut chip = Chip::default();
    chip.dies_after = Some(400);
    assert!(matches!(begin(chip, facts()).err(), Some(Stop::Chip(Error::Bus(_)))));
}

#[test]
fn test_reject_another_function() {
    let other = Facts { device: 0x1234, ..facts() };
    let why = begin(Chip::default(), other).err();
    assert_eq!(why, Some(Stop::Function { vendor: VENDOR, device: 0x1234 }));
}

/// The image this process carries is the container's row for the chip's cut.
#[test]
fn the_image_is_the_published_one() {
    let container = include_bytes!("../../../../../../resources/firmware/wlan/rtw8852b_fw-2.bin");
    assert_eq!(image::find(container, 1, KIND_NORMAL).unwrap(), &firmware::IMAGE[..]);
}

const NAME: &[u8] = b"desk network";

/// A beacon of a made-up access point with the last byte `last` of its address.
fn beacon(last: u8, name: &[u8], channel: u8) -> Vec<u8> {
    let mut frame = vec![0x80, 0, 0, 0];
    frame.extend_from_slice(&[0xFF; 6]);
    for _ in 0..2 {
        frame.extend_from_slice(&[0x02, 0, 0, 0, 0, last]);
    }
    frame.extend_from_slice(&[0; 2 + 8]);
    // Every 100 units, a network with an access point.
    frame.extend_from_slice(&[100, 0, 0x01, 0]);
    frame.extend_from_slice(&[0, name.len() as u8]);
    frame.extend_from_slice(name);
    frame.extend_from_slice(&[1, 4, 0x8C, 0x98, 0xB0, 0x60, 3, 1, channel]);
    frame
}

fn heard(last: u8, name: &[u8], channel: u8, signal: i8) -> Heard {
    Heard { channel, signal, frame: beacon(last, name, channel) }
}

/// Access points of both bands, one of them on a radar channel and in the same network as another.
#[test]
fn a_scan_lists_the_networks_in_reach_and_sends_nothing() {
    let mut bench = started(|chip| {
        chip.air =
            vec![heard(1, NAME, 6, -60), heard(2, NAME, 100, -47), heard(3, b"next door", 1, -80)];
    });
    bench.settle().unwrap();
    let lines = bench.lines.borrow();
    let from = lines.iter().position(|line| line.starts_with("wifid: scan done (")).unwrap();
    assert!(lines[from].starts_with("wifid: scan done (n=2 bands=2 ms="), "{}", lines[from]);
    assert!(lines[from].ends_with(" points=3 radar=1 stops=38)"), "{}", lines[from]);
    assert_eq!(lines[from + 1], "wifid: scan heard (band=2 ch=6 dbm=-60)");
    assert_eq!(lines[from + 2], "wifid: scan heard (band=5 ch=100 dbm=-47)");
    assert!(lines.iter().all(|line| !line.contains("desk") && !line.contains("door")));
    assert_eq!((bench.driver.stats().frames, bench.driver.stats().unreported), (3, 0));

    // Long enough on each channel for a beacon to come by; only commands left the host.
    let card = &bench.bus.borrow().card;
    assert!(card.stops.iter().all(|(_, stay)| *stay == 120), "{:?}", card.stops);
    assert!(card.sent.iter().all(|sent| sent.addr >> 12 & 0xF == 12), "only commands");
}

#[test]
fn a_scan_comes_again_after_a_longer_gap_each_time() {
    let mut bench = started(|chip| chip.air = vec![heard(1, NAME, 6, -60)]);
    let scans = |bench: &Bench| {
        bench.lines.borrow().iter().filter(|line| line.starts_with("wifid: scan done (n=1")).count()
    };
    let mut gaps = Vec::new();
    for round in 1..=8 {
        bench.settle().unwrap();
        assert_eq!(scans(&bench), round);
        let due = bench.driver.next_deadline().unwrap();
        gaps.push((due - bench.now.get()).div_ceil(1_000_000_000));
        bench.now.set(due - 1);
        bench.settle().unwrap();
        assert_eq!(scans(&bench), round, "not before its time");
        bench.now.set(due);
    }
    assert_eq!(gaps, [5, 10, 20, 40, 80, 80, 80, 80]);
}

#[test]
fn a_scan_that_fails_is_said_and_one_that_never_ends_ends_the_driver() {
    let mut bench = started(|chip| chip.scan_ends = ScanEnds::Badly);
    bench.settle().unwrap();
    let last = bench.lines.borrow().last().unwrap().clone();
    assert!(last.starts_with("wifid: scan failed (stops=38 ms="), "{last}");

    let mut bench = started(|chip| chip.scan_ends = ScanEnds::Never);
    bench.settle().unwrap();
    let due = bench.driver.next_deadline().unwrap();
    bench.now.set(due - 1);
    bench.settle().unwrap();
    bench.now.set(due);
    assert_eq!(bench.settle(), Err(Stop::ScanLost));
}

/// Frames of a scan with a length or a report that lies: none of them is in the list.
#[test]
fn test_reject_what_no_access_point_sends() {
    let mut bench = started(|chip| {
        let mut cut = heard(1, NAME, 6, -60);
        cut.frame.truncate(30);
        let mut lies = heard(2, NAME, 6, -60);
        lies.frame[37] = 200;
        chip.air = vec![cut, lies, Heard { channel: 6, signal: -60, frame: vec![0x80] }];
    });
    bench.settle().unwrap();
    let last = bench.lines.borrow().last().unwrap().clone();
    assert!(last.starts_with("wifid: scan done (n=0 bands=0 "), "{last}");
}

#[test]
fn a_radio_that_holds_no_frequency_ends_the_driver() {
    let mut chip = Chip::default();
    chip.radio.holds(false);
    let why = begin(chip, facts()).err();
    assert_eq!(why, Some(Stop::Chip(Error::Radio(Unit::Synthesizer))));
}

/// The board's red run of 2026-12-26: the firmware stopped at the radio's first command, and the
/// line named a part of the radio.
#[test]
fn a_firmware_that_stops_during_the_start_is_what_the_driver_names() {
    let mut chip = Chip::default();
    chip.halts_after = Some(0);
    let why = begin(chip, facts()).err();
    assert_eq!(why, Some(Stop::Chip(Error::Halted(HALT_DMA))));
}

/// Thousands of register accesses in a few hundred sequences: a wake each way for each of them.
#[test]
fn the_start_costs_a_wake_in_fourteen_operations_at_most() {
    let bench = started(|_| {});
    let bus = bench.bus.borrow();
    let stats = bus.stats();
    assert!(14 * (bus.notify_in + stats.notify_out) <= stats.ops, "{} {stats:?}", bus.notify_in);
}
