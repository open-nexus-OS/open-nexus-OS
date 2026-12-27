// SPDX-License-Identifier: BSD-3-Clause
// Copyright 2026 Open Nexus OS Contributors

//! The chip crate over the real transport against the model chip: the recorded bring-up register
//! for register, the published image as the bus carried it, what a bad image or a dying bus does.

use sha2::{Digest, Sha256};
use wlan_chip::bus::{Io, Sdio};
use wlan_chip::channel::{self, Commands, Receive, Waiting, RX_NEVER};
use wlan_chip::download::{self, State};
use wlan_chip::image::{self, Image, Refused, KIND_NORMAL};
use wlan_chip::model::{Chip, Sent, Write, HALT_DMA};
use wlan_chip::wire::{self, Acks, Answer, Command};
use wlan_chip::{power, start, Error, DEVICE, VENDOR};

use nexus_driverkit::sdio::client::{BusError, Event};
use nexus_driverkit::sdio::seq::Seq;
use nexus_driverkit::sdio::{model, Facts};
use nexus_driverkit::shared_ring::HostMem;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

const CONTAINER: &[u8] =
    include_bytes!("../../../../../../resources/firmware/wlan/rtw8852b_fw-2.bin");
const RECORDED: &str = include_str!(
    "../../../../../../docs/board/measurements/2026-12-22-wifi-sdio/bringup-registers.txt"
);

const SETUP: &str = include_str!(
    "../../../../../../docs/board/measurements/2026-12-22-wifi-sdio/setup-registers.txt"
);

type Bench = Io<Sdio<Arc<HostMem>, model::Model<Chip>>>;

fn bench(chip: Chip) -> Bench {
    let facts = Facts {
        func: 1,
        block_bytes: 512,
        max_xfer: 511 * 512,
        vendor: VENDOR,
        device: DEVICE,
        epoch: 1,
    };
    let (client, host) = model::open(chip, facts, channel::DATA_BYTES).unwrap();
    Io::new(Sdio { client, host })
}

/// A chip that behaves otherwise.
fn chip(change: impl FnOnce(&mut Chip)) -> Chip {
    let mut chip = Chip::default();
    change(&mut chip);
    chip
}

fn published() -> &'static [u8] {
    image::find(CONTAINER, 1, KIND_NORMAL).unwrap()
}

/// The recording: what each register held when it was first read, and every write to the chip
/// (the bus interface's own registers aside), up to the first firmware header.
fn recorded() -> (Vec<(u32, u32)>, Vec<Write>) {
    let (mut first, mut writes) = (Vec::<(u32, u32)>::new(), Vec::new());
    for line in RECORDED.lines().filter(|line| !line.starts_with('#')) {
        let mut words = line.split(' ');
        let (what, reg) = (words.next().unwrap(), words.next().unwrap());
        let reg = u32::from_str_radix(reg, 16).unwrap();
        let value = u32::from_str_radix(words.next().unwrap(), 16).ok();
        match (what, value) {
            _ if (0x1000..0x2000).contains(&reg) => {}
            ("r", Some(value)) if reg % 4 == 0 && first.iter().all(|(r, _)| *r != reg) => {
                first.push((reg, value));
            }
            ("w8" | "w16" | "w32", _) => {
                writes.push((what[1..].parse().unwrap(), reg, value.unwrap_or(0)));
            }
            _ => {}
        }
    }
    (first, writes)
}

/// What the stock driver writes and this one does not, each with its reason.
fn left_out(writes: Vec<Write>) -> Vec<Write> {
    let mut out = Vec::new();
    let mut store = false;
    for (i, &(bits, reg, value)) in writes.iter().enumerate() {
        // It reads the identity store in between, each time while bit 16 of 0x68 is clear.
        if reg == 0x0068 {
            store = value >> 16 & 1 == 0;
        }
        let same_as_before = i > 0 && writes[i - 1] == (bits, reg, value);
        let skipped = store
            || reg == 0x0068
            // Reads the version of the radio die.
            || (reg, value) == (0x0270, 0x8100_0041)
            // Clears what is clear already, once each.
            || reg == 0x0024
            || (reg == 0x0004 && value == 0x0006_8882 && same_as_before)
            // Looks at the payload buffer's own state.
            || reg == 0x9110;
        if !skipped {
            out.push((bits, reg, value));
        }
    }
    out
}

/// The gate of TASK-0248 P1: up to the first firmware header this crate writes what the stock
/// driver wrote, in its order.
#[test]
fn the_recorded_bring_up_register_for_register() {
    let (first, writes) = recorded();
    let mut chip = Chip::default();
    for (reg, value) in first {
        // The chip's own answer to the download comes from the model.
        if reg != 0x01E0 {
            chip.set(reg, value);
        }
    }
    chip.set(0x01E0, 0xE2);
    // First read as one byte; the whole register is read later.
    chip.set(0x0088, 0x046C);
    let mut io = bench(chip);
    assert_eq!(power::identify(&mut io).unwrap().cut, 1);
    power::on(&mut io).unwrap();
    download::prepare(&mut io).unwrap();
    let bus = io.into_bus().unwrap();
    let (ours, theirs) = (&bus.host.card.writes, left_out(writes));
    for (i, (our, their)) in ours.iter().zip(&theirs).enumerate() {
        assert_eq!(our, their, "write {i}: {our:x?} instead of {their:x?}");
    }
    assert_eq!(ours.len(), theirs.len());
}

/// What the MAC's setup writes in another way than the stock driver, by register: the receive
/// filter goes in once instead of three times, one error mask once instead of twice. Only the
/// value at the end is compared.
const ONCE: [u32; 6] = [0xCCFC, 0xCE04, 0xCE20, 0xCE24, 0xCE28, 0xCE2C];

/// The gate for the MAC's setup: the recorded writes, each register's in its order and with the
/// values the board's chip took, and the same state at the end.
#[test]
fn the_recorded_setup_register_for_register() {
    let part = SETUP.split("\n# the receive side\n").next().unwrap();
    let (mut before, mut written) = (BTreeMap::<u32, u8>::new(), BTreeSet::new());
    let mut theirs = Vec::new();
    for line in part.lines().filter(|line| !line.starts_with('#')) {
        let words: Vec<_> = line.split(' ').collect();
        let number = |i: usize| u32::from_str_radix(words[i], 16).unwrap();
        let (reg, value) = (number(1), number(2));
        let bits: u32 = words[0][1..].parse().unwrap_or(32);
        let bytes = (reg..).zip(value.to_le_bytes()).take(bits as usize / 8);
        if words[0] == "r" {
            for (at, byte) in bytes.filter(|(at, _)| !written.contains(at)) {
                before.entry(at).or_insert(byte);
            }
        } else {
            written.extend(bytes.map(|(at, _)| at));
            theirs.push((bits, reg, value));
        }
    }
    let mut chip = Chip::default();
    for (at, byte) in &before {
        let shift = 8 * (at & 3);
        // The download's own registers are this crate's by now, and the window is the bus's.
        if !(0x8380..0x9200).contains(at) && !(0x0100..0x0280).contains(at) {
            chip.set(*at, chip.get(*at) & !(0xFF << shift) | u32::from(*byte) << shift);
        }
    }
    chip.set(0x0200, 0xB66F_F8D9);
    let mut io = bench(chip);
    start(&mut io, published()).unwrap();
    let chip = &io.bus().host.card;
    let begin = chip.writes.iter().rposition(|w| *w == (8, 0x0002, 3)).unwrap();
    let ours = &chip.writes[begin..];

    let of = |writes: &[Write], reg: u32| -> Vec<(u32, u32)> {
        let mut last = None;
        let same = |w: &&Write| w.1 & !3 == reg;
        let values = writes.iter().filter(same).map(|w| (w.1, w.2));
        // A value written twice in a row is one.
        values.filter(|w| last.replace(*w) != Some(*w)).collect()
    };
    let registers: BTreeSet<u32> = ours.iter().chain(&theirs).map(|w| w.1 & !3).collect();
    for reg in registers {
        let (our, their) = (of(ours, reg), of(&theirs, reg));
        if ONCE.contains(&reg) {
            assert_eq!(our.last(), their.last(), "{reg:#06x}: {our:x?}, recorded {their:x?}");
        } else {
            assert_eq!(our, their, "{reg:#06x}: {our:x?}, recorded {their:x?}");
        }
    }
}

/// The published image as the bus carried it on the board: one header of 112 bytes, 164 packets,
/// 161 of them full, the last of each section shorter.
#[test]
fn the_published_image_goes_in_as_recorded() {
    let mut io = bench(Chip::default());
    assert_eq!(start(&mut io, published()).unwrap().cut, 1);
    let bus = io.into_bus().unwrap();
    let chip = &bus.host.card;
    let header = Sent { addr: 0x1C00E, on_bus: 112, word0: 0x000C_0000, word2: 88 };
    assert_eq!(chip.sent[0], header);
    let full = Sent { addr: 0x1C100, on_bus: 2048, word0: 0x001C_0000, word2: 2020 };
    let packets = &chip.sent[1..];
    assert_eq!(packets.len(), 164);
    assert_eq!(packets.iter().filter(|sent| **sent == full).count(), 161);
    let short: Vec<_> = packets.iter().filter(|sent| **sent != full).map(|s| s.word2).collect();
    assert_eq!(short, [311_464 % 2020, 13_424 % 2020, 28]);
    assert_eq!(chip.taken.unwrap()[..], Sha256::digest(&published()[144..])[..]);
}

/// RFC-0135's measure: at least 8 operations for a pair of notifies, over the whole start.
#[test]
fn eight_operations_for_a_pair_of_notifies() {
    let mut io = bench(Chip::default());
    start(&mut io, published()).unwrap();
    let bus = io.into_bus().unwrap();
    let ops = bus.host.stats().ops;
    let pairs = bus.host.notify_in;
    assert!(ops >= 8 * pairs, "{ops} operations, {pairs} pairs");
}

#[test]
fn a_slow_chip_is_waited_for() {
    let mut io = bench(chip(|c| c.drains = 40));
    start(&mut io, published()).unwrap();
    assert!(io.into_bus().unwrap().host.card.taken.is_some());
}

#[test]
fn a_chip_that_takes_no_more_is_named() {
    let mut io = bench(chip(|c| c.drains = 0));
    assert!(matches!(
        start(&mut io, published()),
        Err(Error::NotReached { reg: 0x1110, value }) if value & 0xFFFF < 512
    ));
}

#[test]
fn what_the_chip_says_about_an_image_is_named() {
    let verdicts =
        [State::ChecksumFail, State::SecurityFail, State::AnotherCut, State::Taken, State::Ongoing];
    for verdict in verdicts {
        let mut io = bench(chip(|c| c.verdict = verdict));
        assert_eq!(start(&mut io, published()), Err(Error::Firmware(verdict)));
    }
}

#[test]
fn test_reject_a_chip_that_was_not_reset() {
    let mut io = bench(chip(|c| c.set(0x03F0, 1 << 8)));
    assert_eq!(start(&mut io, published()), Err(Error::StillOn));
    assert!(io.into_bus().unwrap().host.card.writes.is_empty());
}

#[test]
fn test_reject_firmware_digest_not_listed() {
    let mut patched = published().to_vec();
    patched[4096] ^= 1;
    let mut io = bench(Chip::default());
    assert_eq!(start(&mut io, &patched), Err(Error::Image(Refused::NotListed)));
    // Nothing was switched on for it.
    assert!(io.into_bus().unwrap().host.card.writes.is_empty());
    // Another image out of the same container, whole and genuine: not on the list either.
    let other = image::find(CONTAINER, 1, 3).unwrap();
    assert_eq!(Image::admit(other, 1).err(), Some(Refused::NotListed));
}

#[test]
fn test_reject_firmware_for_another_chip() {
    assert_eq!(Image::admit(published(), 2).err(), Some(Refused::AnotherChip { cut: 1 }));
    let mut io = bench(chip(|c| c.set(0x00F0, 0x2000)));
    let refused = Error::Image(Refused::AnotherChip { cut: 1 });
    assert_eq!(start(&mut io, published()), Err(refused));
}

#[test]
fn the_image_says_its_version() {
    assert_eq!(Image::admit(published(), 1).unwrap().version(), [0, 29, 29, 19]);
}

/// The other half of the setup file: the opening of the receive side, access for access.
#[test]
fn the_recorded_opening_of_the_receive_side() {
    let recorded: Vec<Write> = SETUP
        .split_once("\n# the receive side\n")
        .unwrap()
        .1
        .lines()
        .filter_map(|line| line.strip_prefix("w32 "))
        .map(|line| line.split_once(' ').unwrap())
        .map(|(reg, value)| (reg, u32::from_str_radix(value, 16).unwrap()))
        .map(|(reg, value)| (32, u32::from_str_radix(reg, 16).unwrap(), value))
        // The interface's own registers are not among the chip's.
        .filter(|(_, reg, _)| !(0x1000..0x2000).contains(reg))
        .collect();
    let mut io = bench(Chip::default());
    start(&mut io, published()).unwrap();
    let before = io.bus().host.card.writes.len();
    channel::open(&mut io).unwrap();
    io.flush().unwrap();
    // It unmasks the chip's own interrupts once; the stock driver does it again at the end.
    let ours = &io.bus().host.card.writes[before..];
    assert_eq!(ours, &recorded[..recorded.len() - 1]);
    assert_eq!(recorded.last(), recorded.first());
}

/// An interrupt, its reads, the read of the queue, the events out of it.
fn events(io: &mut Bench, receive: Receive) -> Result<Vec<Vec<u8>>, Error> {
    let bus = io.bus_mut()?;
    let delivery = loop {
        match bus.client.next_event().unwrap() {
            Some(Event::Irq(delivery)) => break delivery,
            Some(other) => panic!("{other:?}"),
            None => {
                if bus.client.sleep_arm().unwrap() {
                    assert!(bus.host.turn().unwrap(), "nothing would ever wake the driver");
                }
                bus.client.sleep_disarm();
            }
        }
    };
    let bytes = match receive.waiting(&delivery)? {
        Waiting::Nothing => return Ok(Vec::new()),
        Waiting::Stopped => {
            return Err(channel::halt(io)?.map_or(Error::Interrupt, Error::Halted));
        }
        Waiting::Bytes(bytes) => bytes,
    };
    let mut seq = Seq::new();
    Receive::read(&mut seq, bytes);
    bus.client.run(seq, &mut bus.host).unwrap();
    let mut read = Vec::new();
    assert_eq!(Receive::take(io, bytes, &mut read), Some(bytes));
    Ok(wire::received(&read).map(|rx| rx.unwrap().packet.to_vec()).collect())
}

/// A running chip whose interrupt is armed.
fn running(chip: Chip) -> (Bench, Receive) {
    let mut io = bench(chip);
    start(&mut io, published()).unwrap();
    channel::open(&mut io).unwrap();
    let mut seq = Seq::new();
    let receive = Receive::arm(&mut seq);
    let bus = io.bus_mut().unwrap();
    bus.client.run(seq, &mut bus.host).unwrap();
    (io, receive)
}

#[test]
fn the_firmware_answers_the_command_it_was_asked_about() {
    let (mut io, receive) = running(Chip::default());
    let mut commands = Commands::default();
    let body = [0, 0x20, 0, 0];
    commands.send(&mut io, Command::ROLE, Acks::NONE, &body).unwrap();
    let asked = commands.send(&mut io, Command::ROLE, Acks::DONE, &body).unwrap();
    let got = events(&mut io, receive).unwrap();
    assert_eq!(got.len(), 1);
    let answer = Answer::of(&wire::Event::parse(&got[0]).unwrap()).unwrap();
    assert_eq!(answer, Answer { command: Command::ROLE, sequence: asked, result: Some(0) });
    // As recorded: the head's two words, 12 bytes with the body.
    let sent = &io.bus().host.card.commands[1];
    assert_eq!(sent[..], [0x21, 0x04, 0, 1, 0x0C, 0x80, 0, 0, 0, 0x20, 0, 0]);
}

/// More commands than places: a place is used again only after what lay there went.
#[test]
fn commands_keep_their_order_and_their_bytes_over_all_places() {
    let (mut io, _receive) = running(Chip::default());
    let mut commands = Commands::default();
    for i in 0..300u32 {
        let sequence = commands.send(&mut io, Command::ROLE, Acks::NONE, &i.to_le_bytes()).unwrap();
        assert_eq!(sequence, i as u8);
    }
    io.flush().unwrap();
    let got = &io.bus().host.card.commands;
    assert_eq!(got.len(), 300);
    for (i, command) in (0u32..).zip(got) {
        assert_eq!((command[3], &command[8..]), (i as u8, &i.to_le_bytes()[..]));
    }
}

#[test]
fn test_reject_a_length_no_read_may_have() {
    for claims in [RX_NEVER, u32::MAX] {
        let (mut io, receive) = running(chip(|c| c.claims = Some(claims)));
        assert_eq!(events(&mut io, receive), Err(Error::Length(claims)));
    }
}

#[test]
fn a_firmware_that_stops_is_named() {
    let (mut io, receive) = running(Chip::default());
    assert_eq!(channel::halt(&mut io), Ok(None));
    io.bus_mut().unwrap().host.card.halted = Some(HALT_DMA);
    assert_eq!(events(&mut io, receive), Err(Error::Halted(HALT_DMA)));
}

/// Measured on the chip 2026-12-26: with one bit of the interface's control set, as the stock driver
/// sets it, the address of a write above one block says what was filled up, not the length; the
/// firmware stops at a length. The driver sets the bit once the firmware runs.
#[test]
fn a_long_command_says_what_was_filled_up() {
    const CONTROL: u32 = 0x1000;
    const SAYS_WHAT_IS_FILLED: u32 = 0x2000;
    let long = [0x5A; 1176];
    let (mut io, _receive) = running(Chip::default());
    assert_ne!(io.rd32(CONTROL).unwrap() & SAYS_WHAT_IS_FILLED, 0);
    let mut commands = Commands::default();
    let from = io.bus().host.card.sent.len();
    for body in [&long[..], &long[..64], &long[..480], &long[..481], &long[..]] {
        commands.send(&mut io, Command::ROLE, Acks::NONE, body).unwrap();
        assert_eq!(channel::halt(&mut io), Ok(None), "{} bytes", body.len());
        assert_eq!(io.bus().host.card.commands.last().unwrap()[8..], *body);
    }
    // 32 bytes stand before a body: the third one fills a block, the fourth one is 7 bytes short of
    // the next 8 and lies in two of them.
    let low: Vec<u32> =
        io.bus().host.card.sent[from..].iter().map(|sent| sent.addr & 0xFFF).collect();
    let filled = |len: usize| (len.next_multiple_of(512) - len.next_multiple_of(8)) as u32 / 2;
    let long = filled(1208);
    assert_eq!(low, [long | 1, 96 / 8, 512 / 8, filled(513), long | 1]);
}

#[test]
fn an_interrupt_without_bytes_is_nothing() {
    let (mut io, receive) = running(chip(|c| c.claims = Some(0)));
    assert_eq!(events(&mut io, receive), Ok(Vec::new()));
}

/// Wherever the function stops to answer, the start ends with the bus's word for it.
#[test]
fn a_bus_that_dies_ends_the_start() {
    let mut io = bench(Chip::default());
    start(&mut io, published()).unwrap();
    let all = io.into_bus().unwrap().host.card.accesses;
    for after in (0..all).step_by(37).chain([all - 1]) {
        let mut io = bench(chip(|c| c.dies_after = Some(after)));
        let end = start(&mut io, published());
        assert!(
            matches!(end, Err(Error::Bus(BusError::Failed { .. }))),
            "after {after} accesses: {end:?}"
        );
    }
}
