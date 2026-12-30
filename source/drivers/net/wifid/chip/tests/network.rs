// SPDX-License-Identifier: BSD-3-Clause
// Copyright 2026 Open Nexus OS Contributors

//! CONTEXT: The chip in a network, on the host: the commands of a join and of the way back in the
//! recorded order (docs/board/measurements/2026-12-26-wifi-join-on-the-bus), its row in the table
//! of addresses, the keys it finds there, and the room for frames.
//! OWNERS: @drivers
//! TEST_SCENARIOS: see the tests' names

#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use nexus_driverkit::sdio::model::{self, Model};
use nexus_driverkit::sdio::Facts;
use nexus_driverkit::shared_ring::HostMem;
use wlan_chip::association::{BeaconsLost, Form, Member, Network, Rates, Slot};
use wlan_chip::bus::{Io, Sdio};
use wlan_chip::channel::{self, Commands};
use wlan_chip::image::{self, KIND_NORMAL};
use wlan_chip::model::Chip;
use wlan_chip::radio::Width;
use wlan_chip::transmit::{About, Class, Outgoing, PLACES};
use wlan_chip::wire::Event;
use wlan_chip::{station, Error, DEVICE, VENDOR};

type Bench = Io<Sdio<Arc<HostMem>, Model<Chip>>>;

const STATION: [u8; 6] = [2, 1, 1, 1, 1, 1];
const ACCESS_POINT: [u8; 6] = [2, 9, 8, 7, 6, 5];
const PAIR: [u8; 16] = [0x11; 16];
const GROUP: [u8; 16] = [0x22; 16];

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

fn network(number: u16) -> Network {
    Network {
        address: ACCESS_POINT,
        number,
        interval: 100,
        rates: Rates {
            oldest: 0xFF0,
            form: Form::He,
            highest: [Some(11); 2],
            width: Width::Mhz80,
            short_guard: false,
            ldpc: true,
        },
    }
}

/// Category, class and function of the commands since the last call, and their bodies.
fn commands(io: &mut Bench) -> Vec<([u8; 3], Vec<u8>)> {
    let card = &mut io.bus_mut().unwrap().host.card;
    let got = card.commands.drain(..);
    got.map(|raw| ([raw[0] & 3, raw[0] >> 2, raw[1]], raw[8..].to_vec())).collect()
}

fn word(body: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(body[4 * at..4 * at + 4].try_into().unwrap())
}

fn joined() -> (Bench, Commands, Member) {
    let mut io = bench();
    let mut c = Commands::default();
    let (mut member, _) = station::begin(&mut io, &mut c, STATION).unwrap();
    member.meet(&mut io, &mut c, network(0), true).unwrap();
    assert_eq!(io.bus_mut().unwrap().host.card.addresses(), (STATION, ACCESS_POINT));
    commands(&mut io);
    member.join(&mut io, &mut c, network(5), true).unwrap();
    (io, c, member)
}

/// How it sends, that it joined, its row, the rates, the beacons: in the order recorded. The
/// beacons' command is the public driver's, and so are the frames the firmware is given for a scan:
/// the recorded system scans by itself.
#[test]
fn a_join_is_told_as_recorded() {
    let (mut io, _, _) = joined();
    let got = commands(&mut io);
    let order: Vec<[u8; 3]> = got.iter().map(|(command, _)| *command).collect();
    let (packet, own) = ([1, 9, 1], [1, 0, 1]);
    let ours = [packet, packet, packet, own, [1, 9, 0x1E]];
    assert_eq!(order, [&[[1, 5, 2], [1, 8, 0], [1, 6, 0], [2, 1, 0]][..], &ours].concat());

    // Every bit named here was recorded with this value; ours leaves alone what it does not name.
    let recorded: [u32; 17] = [
        0x80,
        0x0600_0000,
        0x4000_0000,
        0x80,
        0x3E,
        0x4000,
        0x0043_2000,
        0x80A2_0000,
        0x2000_0000,
        0xF600_0000,
        0xF000_0800,
        0x1FC0,
        0x3FF,
        0x4E07,
        0xFFFF_2000,
        0xCFFE_0000,
        0x3000_0000,
    ];
    let sending = &got[0].1;
    for at in 1..=8 {
        let mask = word(sending, 8 + at);
        assert_eq!(word(sending, at) & mask, recorded[at] & mask, "word {at}");
        assert_eq!(mask & !recorded[8 + at], 0, "word {at} names a bit the stock driver does not");
    }
    assert_eq!(word(&got[1].1, 0), 0x0600_B000);

    // Without two forms for a weak signal, which this driver does not offer.
    let rates: Vec<u32> = (0..4).map(|at| word(&got[3].1, at)).collect();
    assert_eq!(rates, [0x095B_00A4 & !0x0803_0000, 0xFFFF_F010, 0xF, 0x3900 & !0x100]);

    let card = &io.bus_mut().unwrap().host.card;
    assert_eq!(card.member(), Some(5));
    // The port runs, as a member of a network whose clock it takes.
    assert_eq!(card.get(0xC400) & 0x1C1C, 0x081C, "{:#x}", card.get(0xC400));
    assert_eq!(card.get(0xC414) & 0xFFFF, 100);
}

#[test]
fn the_rates_of_each_generation() {
    let (mut io, mut c, mut member) = joined();
    let mut mask = |form, highest, oldest| {
        let rates = Rates { oldest, form, highest, width: Width::Mhz20, ..network(5).rates };
        commands(&mut io);
        member.join(&mut io, &mut c, Network { rates, ..network(5) }, false).unwrap();
        let body = commands(&mut io)[3].1.clone();
        (word(&body, 0) >> 1 & 0x1F, u64::from(word(&body, 2)) << 32 | u64::from(word(&body, 1)))
    };
    // A bit for each form that is used: 1, 2, 4, 8, 16.
    assert_eq!(mask(Form::Oldest, [None; 2], 0xFFF), (3, 0xFFF));
    assert_eq!(mask(Form::Ht, [Some(7), None], 0xFFF), (7, 0xFF_015));
    assert_eq!(mask(Form::Vht, [Some(8), Some(9)], 0xFF0), (10, 0x3_FF1F_F010));
    assert_eq!(mask(Form::He, [Some(11); 2], 0xFF0), (18, 0xF_FFFF_F010));
}

#[test]
fn a_key_is_found_where_a_frame_looks_for_it() {
    let (mut io, mut c, mut member) = joined();
    member.install(&mut io, &mut c, Slot::Pair, &PAIR).unwrap();
    member.install(&mut io, &mut c, Slot::Group(1), &GROUP).unwrap();
    let card = &io.bus_mut().unwrap().host.card;
    assert_eq!(card.key_for(false, 0), Some(PAIR));
    assert_eq!(card.key_for(true, 1), Some(GROUP));
    assert_eq!(card.key_for(true, 2), None);
    assert_eq!(card.key_in(Slot::Pair.row()), Some(PAIR));

    // The group's next key: both hold while the network changes over; the third takes the place of
    // the first, and one that comes again keeps its own.
    member.install(&mut io, &mut c, Slot::Group(2), &PAIR).unwrap();
    let card = &io.bus_mut().unwrap().host.card;
    assert_eq!((card.key_for(true, 1), card.key_for(true, 2)), (Some(GROUP), Some(PAIR)));
    member.install(&mut io, &mut c, Slot::Group(2), &GROUP).unwrap();
    member.install(&mut io, &mut c, Slot::Group(3), &PAIR).unwrap();
    let card = &io.bus_mut().unwrap().host.card;
    assert_eq!(card.key_for(true, 1), None);
    assert_eq!((card.key_for(true, 2), card.key_for(true, 3)), (Some(GROUP), Some(PAIR)));
}

#[test]
fn leaving_takes_back_all_of_it() {
    let (mut io, mut c, mut member) = joined();
    member.install(&mut io, &mut c, Slot::Pair, &PAIR).unwrap();
    member.install(&mut io, &mut c, Slot::Group(1), &GROUP).unwrap();
    member.gather(&mut io, &mut c, 0, Some((0, 64))).unwrap();
    member.gather(&mut io, &mut c, 6, Some((9, 32))).unwrap();
    // A third one has no row; its frames are sorted by the host all the same.
    member.gather(&mut io, &mut c, 5, Some((0, 64))).unwrap();
    assert_eq!(io.bus_mut().unwrap().host.card.gathers(), [0, 6]);

    assert!(member.leave(&mut io, &mut c).unwrap().is_some());
    let card = &io.bus_mut().unwrap().host.card;
    assert_eq!(card.addresses(), (STATION, [0; 6]));
    assert_eq!((card.member(), card.gathers()), (None, vec![]));
    assert!((0..8).all(|row| card.key_in(row).is_none()), "a key stayed behind");
    assert_eq!(card.get(0xC400) & 0x0C18, 0);
    assert!(member.leave(&mut io, &mut c).unwrap().is_none(), "it had left");
}

/// The firmware says "away" and "back" in the station's name around a scan's stops, with frames it
/// was given at the join; it forgets them when the station leaves.
#[test]
fn the_firmware_has_the_stations_own_frames_while_it_is_a_member() {
    let (mut io, mut c, mut member) = joined();
    let got = commands(&mut io);
    let own: Vec<_> = got.iter().filter(|(command, _)| *command == [1, 9, 1]).collect();
    let [ask, no_data, with_priority] = own[..] else { panic!("{} frames", own.len()) };
    // Its number with the two bits the standard asks for, and whom it is about.
    let number = [&[0, 0, 16, 0, 0xA4, 0, 5, 0xC0][..], &ACCESS_POINT, &STATION].concat();
    assert_eq!(ask.1, number);
    let here = member.here().unwrap();
    let parts = [&[0x48, 1, 0, 0][..], &ACCESS_POINT, &STATION, &ACCESS_POINT, &[0, 0]];
    assert_eq!(here, parts.concat());
    assert_eq!(no_data.1, [&[1, 0, 24, 0][..], &here].concat());
    assert_eq!((with_priority.1.len(), with_priority.1[4]), (4 + 26, 0xC8));
    let places = got.iter().find(|(command, _)| *command == [1, 0, 1]).unwrap();
    assert_eq!(places.1, [0, 0xFF, 0, 1, 2, 0xFF]);

    member.leave(&mut io, &mut c).unwrap();
    assert_eq!(member.here(), None);
    let got = commands(&mut io);
    let places = got.iter().position(|(command, _)| *command == [1, 0, 1]).unwrap();
    assert_eq!(got[places].1, [0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
    let gone: Vec<_> =
        got[places + 1..].iter().take(3).map(|(_, body)| body[..2].to_vec()).collect();
    assert_eq!(gone, [[0, 1], [1, 1], [2, 1]], "taken back once nothing names them");
}

/// The firmware speaks of missed beacons only to a member that asked for it.
#[test]
fn a_silent_access_point_is_noticed_by_a_member() {
    let mut io = bench();
    let mut c = Commands::default();
    let (mut member, _) = station::begin(&mut io, &mut c, STATION).unwrap();
    member.meet(&mut io, &mut c, network(0), true).unwrap();
    assert!(!io.bus_mut().unwrap().host.card.beacons_stop(), "nobody asked yet");
    member.join(&mut io, &mut c, network(5), true).unwrap();
    assert!(io.bus_mut().unwrap().host.card.beacons_stop());
    assert!(member.leave(&mut io, &mut c).unwrap().is_some());
    assert!(!io.bus_mut().unwrap().host.card.beacons_stop(), "it left");
}

#[test]
fn test_reject_a_beacon_report_about_the_signal_or_another_station() {
    let read = |station: u8, kind: u8| {
        let packet = [0x05, 0x0D, 0, 0, 12, 0, 0, 0, station, kind, 0, 0];
        BeaconsLost::of(&Event::parse(&packet).unwrap())
    };
    assert_eq!(read(0, 0), Some(BeaconsLost));
    assert_eq!(read(0, 1), None);
    assert_eq!(read(0, 2), None);
    assert_eq!(read(1, 0), None);
}

/// What is said to an access point never comes up; what a station reads does.
#[test]
fn the_filter_leaves_a_station_its_frames() {
    let (mut io, _, _) = joined();
    let card = &mut io.bus_mut().unwrap().host.card;
    let comes_up: Vec<u8> = (0..16u8)
        .filter(|kind| {
            let before = card.waits();
            card.arrives(&[kind << 4, 0, 0, 0], -50, false);
            card.waits() > before
        })
        .collect();
    assert_eq!(comes_up, [1, 3, 5, 6, 7, 8, 10, 11, 12, 13, 14, 15]);
}

const ABOUT: About = About {
    class: Class::Data { gathered: None },
    five: true,
    tid: 0,
    sequence: 0,
    header: 26,
    sealed: None,
    ldpc: false,
};

/// A batch as the driver sends it: nobody waits for it in between.
fn run(io: &mut Bench, out: &mut Outgoing) {
    let (seq, batch) = out.close(io).unwrap();
    let bus = io.bus_mut().unwrap();
    let ran = bus.client.run(seq, &mut bus.host).unwrap();
    out.ran(&batch, &ran);
}

#[test]
fn frames_of_every_length_arrive_whole() {
    let mut io = bench();
    let mut out = Outgoing::new(&mut io).unwrap();
    for len in [26, 40, 463, 464, 465, 470, 976, 977, 1500, 1534] {
        let frame: Vec<u8> = (0..len).map(|i| if i == 0 { 0x88 } else { i as u8 }).collect();
        let (head, body) = frame.split_at(26);
        out.put(&mut io, &ABOUT, &[head, body]).unwrap();
        run(&mut io, &mut out);
        let aired = io.bus_mut().unwrap().host.card.aired.pop().unwrap();
        assert_eq!(aired.frame, frame);
        assert_eq!(aired.head[2] & 0x3FFF, len as u32);
    }
}

/// The chip says no when it is full: the host counts, and a look finds what became free.
#[test]
fn no_frame_goes_down_without_room() {
    let mut io = bench();
    io.bus_mut().unwrap().host.card.frames_leave = false;
    let mut out = Outgoing::new(&mut io).unwrap();
    let frame = [&[0x88][..], &[0; 1499]].concat();
    let mut sent = 0;
    while out.room() {
        while out.room() {
            out.put(&mut io, &ABOUT, &[&frame]).unwrap();
            sent += 1;
        }
        run(&mut io, &mut out);
    }
    assert!((55..=70).contains(&sent), "{sent} frames of 1,500 bytes in 1,672 pages");
    assert_eq!(out.put(&mut io, &ABOUT, &[&frame]), Err(Error::NoRoom));
    assert_eq!(out.sent(&mut io, 200), Ok(false), "nothing left the chip");

    io.bus_mut().unwrap().host.card.frames_left();
    let (seq, batch) = out.look(&mut io).unwrap();
    let bus = io.bus_mut().unwrap();
    let ran = bus.client.run(seq, &mut bus.host).unwrap();
    out.ran(&batch, &ran);
    assert!(out.room());
    assert_eq!(out.sent(&mut io, 200), Ok(true));
}

#[test]
fn a_batch_holds_as_many_frames_as_there_are_places() {
    let mut io = bench();
    let mut out = Outgoing::new(&mut io).unwrap();
    let mut put = 0;
    while out.room() {
        out.put(&mut io, &ABOUT, &[&[0x88; 60]]).unwrap();
        put += 1;
    }
    assert_eq!(put, PLACES);
    run(&mut io, &mut out);
    assert_eq!(io.bus_mut().unwrap().host.card.aired.len(), PLACES as usize);
    assert!(out.room());
}

/// What stopped the firmware on the board (2026-12-29): short frames that hardly leave. The host
/// is to know how many still wait in the chip, whatever left in between and from which queue.
#[test]
fn never_more_frames_wait_in_the_chip_than_it_has_descriptors_for() {
    const ORDINARY: u8 = 0;
    const VOICE: u8 = 3;
    // An answer to an echo, sealed: 134 bytes take 4 pages, not 6.
    let short = [&[0x88][..], &[0; 133]].concat();
    let long = [&[0x88][..], &[0; 1499]].concat();
    let sealed = About { sealed: Some(0), ..ABOUT };
    let voice = About { tid: 6, ..sealed };
    for with_voice in [false, true] {
        let mut io = bench();
        io.bus_mut().unwrap().host.card.frames_leave = false;
        let mut out = Outgoing::new(&mut io).unwrap();
        let mut most = 0;
        for round in 0..600 {
            if with_voice && round % 2 == 0 && out.room() {
                out.put(&mut io, &voice, &[&long]).unwrap();
            }
            if out.room() {
                out.put(&mut io, &sealed, &[&short]).unwrap();
            }
            let (seq, batch) = out.look(&mut io).unwrap();
            let bus = io.bus_mut().unwrap();
            let ran = bus.client.run(seq, &mut bus.host).unwrap();
            out.ran(&batch, &ran);
            let card = &mut bus.host.card;
            most = most.max(card.frames_wait());
            // Voice goes first; of the others one in six does.
            while card.a_frame_left(VOICE) {}
            if round % 6 == 0 {
                card.a_frame_left(ORDINARY);
            }
        }
        assert!((90..=100).contains(&most), "{most} frames waited (voice: {with_voice})");
    }
}
