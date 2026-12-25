// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: An SDIO card on the SDHCI core (TASK-0248 P1), against the controller model with a
//! made-up function on it. The start is compared with the stock system's recorded one
//! (`docs/board/measurements/2026-12-22-wifi-sdio/bringup-commands.txt`) command for command, from
//! CMD0 to the last access before function 1; where this driver differs, the difference is named
//! with its reason. The transport over it is `sdio_port.rs`'s.
//! OWNERS: @drivers
//! TEST_SCENARIOS: the recorded start; a card already at 1.8 V; every mode and width; PIO, ADMA,
//!   queues; the interrupt beside a transfer; errors, a card that is gone; the rejects

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod sdio_board;

use sdio_board::{board, on, up};
use storage_sdhci::k1::{FORCE_CLK_ON, OP_EXT, OVERRIDE_CLK_OEN};
use storage_sdhci::sdio::{Reg, Sdio, Speed};
use storage_sdhci::{Error, Layer, Stage};
use storage_sdhci_model::io::IoCard;
use storage_sdhci_model::{machine, qemu, Event as Did, Shared};

fn failed(card: IoCard) -> Error {
    let (_, host) = board(card);
    Sdio::init(host, Speed::High).err().unwrap().error
}

/// The recording from CMD0 to the first access of function 1: the bus commands with their
/// arguments, then the function-0 accesses as the file writes them.
fn recorded() -> (Vec<(u8, u32)>, Vec<String>) {
    let text = include_str!(
        "../../../../../docs/board/measurements/2026-12-22-wifi-sdio/bringup-commands.txt"
    );
    let (mut bus, mut common) = (Vec::new(), Vec::new());
    for line in text.lines().filter(|l| !l.starts_with('@')) {
        if line.contains(" f1 ") {
            break;
        }
        if let Some(access) = line.strip_prefix("52 ") {
            common.push(access.trim().to_owned());
            continue;
        }
        let mut words = line.split_whitespace();
        let index = words.next().unwrap().parse().unwrap();
        let arg = words.next().unwrap().strip_prefix("arg=").unwrap();
        bus.push((index, u32::from_str_radix(arg, 16).unwrap()));
    }
    (bus, common)
}

/// The card the recording was made with, as far as function 0 tells.
fn stock_card() -> IoCard {
    IoCard::new(0x024C, 0xB852)
}

#[test]
fn the_start_is_the_recorded_one_command_for_command() {
    let (bus, common) = recorded();
    let (m, host) = board(stock_card());
    let mut card = Sdio::init(host, Speed::High).map_err(|f| f.error).unwrap();
    card.open(1, 512).unwrap();
    assert_eq!((card.facts().vendor, card.facts().device), (0x024C, 0xB852));
    assert_eq!(card.speed(), Speed::High);

    let mut ours: Vec<(u8, u32)> = storage_sdhci_model::commands(&m);
    // The reset of a card that another system left running: before CMD0, so before the recording.
    assert_eq!(ours.remove(0), (52, 1 << 31 | 0x06 << 9 | 0x08));
    // CMD5 is repeated until the card is ready; the recording's was ready at once.
    ours.dedup();
    ours.retain(|(index, _)| *index != 52);
    let mut want = bus;
    // CMD8 asks for a memory card. The tree says this slot holds none.
    want.retain(|(index, _)| *index != 8);
    assert_eq!(ours, want);

    let mut want = common;
    let mut without = |line: &str, times: usize| {
        for _ in 0..times {
            let at = want.iter().position(|l| l == line).expect(line);
            want.remove(at);
        }
    };
    // Read and never used: the power control, the speed before it is needed, the drive strength.
    without("R f0 00012 01", 1);
    without("R f0 00013 01", 1);
    without("R f0 00015 07", 1);
    // The block size set twice.
    without("W f0 00110 00", 1);
    without("W f0 00111 02", 1);
    // SDR104 needs the tuning procedure; SDR25 is the fastest mode asked for here.
    let speed = want.iter().position(|l| l == "W f0 00013 07").unwrap();
    want[speed] = "W f0 00013 03".into();
    // The recording enables the interrupt later, with these two lines (its line 9285).
    want.extend(["R f0 00004 00".into(), "W f0 00004 03".into()]);
    // The block size the stock driver sets again is the one that stands last there.
    let got = m.borrow().io.as_ref().unwrap().log.clone();
    let sorted = |mut lines: Vec<String>| {
        lines.sort();
        lines
    };
    assert_eq!(sorted(got.clone()), sorted(want.clone()));
    // And the order, but for the place of that block size.
    let order = |lines: &[String]| -> Vec<String> {
        lines.iter().filter(|l| !l.contains(" 0011")).cloned().collect()
    };
    assert_eq!(order(&got), order(&want));
}

#[test]
fn a_card_left_running_at_1v8_starts_again() {
    let mut card = IoCard::default();
    card.left_running();
    let (m, host) = board(card);
    let mut card = Sdio::init(host, Speed::Sdr50).map_err(|f| f.error).unwrap();
    card.open(1, 512).unwrap();
    assert!(card.facts().low_voltage);
    assert_eq!(card.speed(), Speed::Sdr50);
    // No second switch: the card is there already.
    assert!(!storage_sdhci_model::commands(&m).iter().any(|(index, _)| *index == 11));
    card.write(Reg::new(1, 0x40), 4, 7).unwrap();
    assert_eq!(card.read(Reg::new(1, 0x40), 4), Ok(7));
}

#[test]
fn it_starts_again_from_its_own_state() {
    let (m, card) = up(Speed::Sdr50);
    let resets = m.borrow().io.as_ref().unwrap().resets;
    let mut card = Sdio::init(card.into_host(), Speed::Sdr50).map_err(|f| f.error).unwrap();
    card.open(1, 256).unwrap();
    assert_eq!(m.borrow().io.as_ref().unwrap().resets, resets + 1);
    assert_eq!(card.max_transfer(), 511 * 256);
}

#[test]
fn every_mode_without_tuning_runs() {
    for (ceiling, hz) in
        [(Speed::Default, 25_000_000), (Speed::High, 50_000_000), (Speed::Sdr50, 100_000_000)]
    {
        let (_, mut card) = up(ceiling);
        assert_eq!(card.speed(), ceiling);
        assert!(card.host().clock_hz() <= hz && card.host().clock_hz() > hz / 2);
        card.write(Reg::new(1, 0x100), 4, 0xDEAD_BEEF).unwrap();
        assert_eq!(card.read(Reg::new(1, 0x100), 4), Ok(0xDEAD_BEEF));
    }
}

#[test]
fn a_standard_controller_with_one_data_line_works_too() {
    let m = machine(qemu());
    let mut card = IoCard::default();
    // An older card: no 1.8 V modes, no asynchronous interrupt.
    card.common.insert(0x00, 0x32);
    m.borrow_mut().io = Some(card);
    let host = on(&m, Layer::Standard, 1);
    let started = Sdio::init(host, Speed::Sdr50);
    // The model's card offers 1.8 V whatever its revision says; it is taken.
    let mut card = started.map_err(|f| f.error).unwrap();
    card.open(1, 512).unwrap();
    assert_eq!((card.host().width(), card.speed()), (1, Speed::High));
    card.write(Reg::new(1, 0x10), 2, 0x1234).unwrap();
    assert_eq!(card.read(Reg::new(1, 0x10), 2), Ok(0x1234));
}

#[test]
fn registers_of_every_width_and_one_byte_commands() {
    let (_, mut card) = up(Speed::High);
    card.write(Reg::new(1, 0x200), 4, 0x4433_2211).unwrap();
    assert_eq!(card.read(Reg::new(1, 0x201), 1), Ok(0x22));
    assert_eq!(card.read(Reg::new(1, 0x202), 2), Ok(0x4433));
    card.write(Reg::new(1, 0x201), 1, 0xFFFF_FF99).unwrap();
    assert_eq!(card.read(Reg::new(1, 0x200), 4), Ok(0x4433_9911));
    assert_eq!(card.byte(Reg::new(1, 0x203), None, false), Ok(0x44));
    assert_eq!(card.byte(Reg::new(1, 0x203), Some(0x55), true), Ok(0x55));
}

/// A register access is over before the engine would sleep: the line is never used for it.
#[test]
fn a_register_access_raises_no_interrupt() {
    let (m, mut card) = up(Speed::High);
    for i in 0..100 {
        card.write(Reg::new(1, 4 * i), 4, i).unwrap();
        assert_eq!(m.borrow().ctrl.signalled(), 0);
    }
}

#[test]
fn errors_are_named_and_the_next_access_is_clean() {
    let (m, mut card) = up(Speed::High);
    let at = Reg::new(1, 0x40);
    m.borrow_mut().io.as_mut().unwrap().flags = 0x0100;
    assert_eq!(card.read(at, 4), Err(Error::Controller { cmd: 53, status: 1 << 20 }));
    m.borrow_mut().io.as_mut().unwrap().flags = 0x0800;
    assert_eq!(card.byte(at, None, false), Err(Error::Io { cmd: 52, flags: 0x18 }));
    m.borrow_mut().faults.data_timeout = true;
    assert_eq!(card.read(at, 4), Err(Error::Controller { cmd: 53, status: 1 << 20 }));
    // The function's transfer was aborted each time.
    let abort = (52, 1 << 31 | 0x06 << 9 | 1);
    let seen = storage_sdhci_model::commands(&m).iter().filter(|c| **c == abort).count();
    assert_eq!(seen, 3);
    card.write(at, 4, 5).unwrap();
    assert_eq!(card.read(at, 4), Ok(5));
}

#[test]
fn a_function_that_is_slow_to_come_up_is_waited_for() {
    let slow = |ready_after| {
        let mut card = IoCard::default();
        card.ready_after = ready_after;
        card
    };
    let (_, host) = board(slow(20));
    let mut card = Sdio::init(host, Speed::High).map_err(|f| f.error).unwrap();
    card.open(1, 512).unwrap();

    let (_, host) = board(slow(u32::MAX));
    let mut card = Sdio::init(host, Speed::High).map_err(|f| f.error).unwrap();
    assert_eq!(card.open(1, 512), Err(Error::Timeout(Stage::FunctionReady)));
}

#[test]
fn test_reject_a_slot_without_an_sdio_card() {
    let (m, host) = board(IoCard::default());
    m.borrow_mut().faults.silent = Some(5);
    assert_eq!(Sdio::init(host, Speed::High).err().unwrap().error, Error::NoFunction);
}

#[test]
fn test_reject_a_card_that_does_not_switch_its_voltage() {
    let mut card = IoCard::default();
    card.never_switches = true;
    assert_eq!(failed(card), Error::Timeout(Stage::SwitchEnd));
}

/// What the board showed on 2026-12-25: a card that took CMD11 and never saw its clock stop holds
/// the bus, whatever the host resets. Only its supply frees it.
#[test]
fn a_card_stuck_in_the_switch_starts_again_after_its_supply_was_off() {
    let mut card = IoCard::default();
    card.never_switches = true;
    let (m, host) = board(card);
    let failed = Sdio::init(host, Speed::High).err().unwrap();
    assert_eq!(failed.error, Error::Timeout(Stage::SwitchEnd));

    m.borrow_mut().io.as_mut().unwrap().never_switches = false;
    let failed = Sdio::init(failed.host, Speed::High).err().unwrap();
    assert!(matches!(failed.error, Error::Controller { cmd: 0 | 5, .. }), "{:?}", failed.error);

    m.borrow_mut().io.as_mut().unwrap().power_cycle();
    let mut card = Sdio::init(failed.host, Speed::High).map_err(|f| f.error).unwrap();
    card.open(1, 512).unwrap();
    assert!(card.facts().low_voltage);
}

/// What the board showed on 2026-12-25 at 2 starts of 21, with and without the wait after the
/// switch: the address came with "the command before had a CRC error and was illegal", and there
/// was none but a disturbance of the lines.
#[test]
fn a_card_that_heard_a_disturbance_before_its_address_starts() {
    let (_, card) = up(Speed::High);
    assert!(!card.facts().missed, "the clock ran long enough after the switch");

    let (m, host) = board(IoCard::default());
    m.borrow_mut().faults.status_bits = Some((3, 0xC000));
    let mut card = Sdio::init(host, Speed::High).map_err(|f| f.error).unwrap();
    card.open(1, 512).unwrap();
    assert!(card.facts().missed);
    // The same two flags on an access: it was done.
    m.borrow_mut().io.as_mut().unwrap().flags = 0xC000;
    card.write(Reg::new(1, 0x40), 4, 7).unwrap();
    assert_eq!(card.read(Reg::new(1, 0x40), 4), Ok(7));
}

#[test]
fn test_reject_an_address_given_with_an_error() {
    let (m, host) = board(IoCard::default());
    m.borrow_mut().faults.status_bits = Some((3, 0x2000));
    let error = Sdio::init(host, Speed::High).err().unwrap().error;
    assert_eq!(error, Error::CardStatus { cmd: 3, status: 0x0001_2000 });
}

/// The K1 stops the clock by itself. It is forced on for the card's power-up and the end of the
/// voltage switch, and not once the card asks without a clock; a card that cannot keeps it.
#[test]
fn the_clock_runs_between_commands_only_while_the_card_needs_it() {
    let forced = |m: &Shared| {
        let m = m.borrow();
        let words = m.log.iter().filter_map(|e| match *e {
            Did::Vendor(OP_EXT, value) => Some(value & (OVERRIDE_CLK_OEN | FORCE_CLK_ON) != 0),
            _ => None,
        });
        words.collect::<Vec<_>>()
    };
    let (m, _) = up(Speed::High);
    assert_eq!(forced(&m), [true, false, true, false]);

    let mut card = IoCard::default();
    card.common.insert(0x16, 0);
    let (m, host) = board(card);
    let mut card = Sdio::init(host, Speed::High).map_err(|f| f.error).unwrap();
    card.open(1, 512).unwrap();
    assert_eq!(forced(&m).last(), Some(&true));
    card.card_irq(true);
    m.borrow_mut().io.as_mut().unwrap().irq = true;
    assert!(card.take_card_irq());
}

#[test]
fn test_reject_a_chain_of_tuples_that_leads_nowhere() {
    let endless = vec![0u8; 2000];
    let no_name = [0x21, 2, 0x0C, 0, 0xFF];
    let short_name = [0x20, 2, 0x34, 0x12, 0xFF];
    for chain in [&endless[..], &no_name, &short_name] {
        let mut card = IoCard::default();
        card.set_chain(chain);
        assert_eq!(failed(card), Error::Cis);
    }
}

#[test]
fn test_reject_functions_blocks_and_addresses_outside_the_card() {
    let (_, mut card) = up(Speed::High);
    for func in [0, 2, 7, 8, 255] {
        assert_eq!(card.open(func, 512), Err(Error::NoFunction));
    }
    for block in [0, 2, 500, 4096] {
        assert_eq!(card.open(1, block), Err(Error::Range));
    }
    assert_eq!(card.read(Reg::new(1, 0x2_0000), 4), Err(Error::Range));
    assert_eq!(card.read(Reg::new(1, 0), 3), Err(Error::Range));
    assert_eq!(card.adma(Reg::new(1, 0), false, 512 * 512, 0), Err(Error::Range));
    assert_eq!(card.adma(Reg::new(1, 0), false, 700, 0), Err(Error::Range));
}
