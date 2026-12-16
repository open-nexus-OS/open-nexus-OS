// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The transfer machine against the model: an EEPROM read with its pointer write and repeated
//! start, a write, a NAK, arbitration loss, a stuck bus recovered and one that stays stuck.

use i2cd::controller::*;

use super::model::Model;

const EEPROM: u8 = 0x50;

fn read_at(offset: u8, count: u16) -> Transfer {
    Transfer { addr: EEPROM, offset: [offset, 0], offset_len: 1, read: true, count }
}

/// Drive one transfer to its end: every `AwaitIrq` answered by the model's status.
fn run(c: &mut Controller, m: &Model, t: Transfer, data: &[u8], buf: &mut [u8]) -> Step {
    let mut step = c.start(m, t, data);
    for _ in 0..1024 {
        match step {
            Step::AwaitIrq => {
                let status = m.take_status();
                assert_ne!(
                    status & SR_W1C,
                    0,
                    "the machine waits on an interrupt that never comes"
                );
                step = c.on_irq(m, status, data, buf);
            }
            Step::Hold { .. } => step = c.on_deadline(m),
            done => return done,
        }
    }
    panic!("the transfer never ended");
}

fn ready(m: &Model, speed: Speed) -> Controller {
    let mut c = Controller::new(speed);
    assert_eq!(c.reset(m), Step::Hold { ns: UNIT_RESET_HOLD_NS });
    assert_eq!(c.on_deadline(m), Step::Recovered(true));
    assert!(c.idle());
    c
}

/// The reset writes the stock timing words and leaves the unit enabled with the transfer's
/// interrupts; fast mode only for a fast bus.
#[test]
fn the_unit_reset_writes_the_stock_words() {
    let m = Model::new(EEPROM);
    let c = ready(&m, Speed::Fast);
    assert_eq!((m.word(LCR), m.word(WCR), m.word(RST_CYC)), (LCR_STOCK, WCR_STOCK, RST_CYC_STOCK));
    assert_eq!(m.word(CR), c.base_cr());
    assert_ne!(c.base_cr() & CR_MODE_FAST, 0);
    assert_eq!(Controller::new(Speed::Standard).base_cr() & CR_MODE_FAST, 0);
    assert_eq!(Speed::from_hz(400_000), Some(Speed::Fast));
    assert_eq!(Speed::from_hz(100_000), Some(Speed::Standard));
    assert_eq!(Speed::from_hz(1_000_000), None, "high-speed mode is refused");
}

/// An EEPROM read: pointer written, repeated start, 32 bytes, the last NAK'd with a STOP.
#[test]
fn an_eeprom_read_writes_the_pointer_then_reads_with_a_repeated_start() {
    let m = Model::new(EEPROM);
    let mut c = ready(&m, Speed::Fast);
    let mut buf = [0u8; 32];
    assert_eq!(run(&mut c, &m, read_at(0x10, 32), &[], &mut buf), Step::Ended(Outcome::Done));
    let want: Vec<u8> = (0x10..0x30u8).map(|i| i ^ 0x5a).collect();
    assert_eq!(&buf[..], &want[..]);
    assert!(c.idle());
    // The last control word of the read carried STOP and NAK; a whole device read works too.
    let mut all = [0u8; 256];
    assert_eq!(run(&mut c, &m, read_at(0, 256), &[], &mut all), Step::Ended(Outcome::Done));
    assert_eq!(all[255], 0xff ^ 0x5a);
}

#[test]
fn a_write_sends_the_pointer_then_the_bytes_and_stops_after_the_last() {
    let m = Model::new(EEPROM);
    let mut c = ready(&m, Speed::Standard);
    let t = Transfer { addr: EEPROM, offset: [0x40, 0], offset_len: 1, read: false, count: 3 };
    assert_eq!(run(&mut c, &m, t, &[1, 2, 3], &mut []), Step::Ended(Outcome::Done));
    assert_eq!(&m.eeprom.borrow()[0x40..0x43], &[1, 2, 3]);
}

/// Nobody at the address: NAK, the transfer ends with a STOP, nothing is read.
#[test]
fn a_device_that_does_not_acknowledge_ends_as_nak() {
    let m = Model::new(0x51);
    let mut c = ready(&m, Speed::Fast);
    let mut buf = [0xeeu8; 4];
    assert_eq!(run(&mut c, &m, read_at(0, 4), &[], &mut buf), Step::Ended(Outcome::Nak));
    assert_eq!(buf, [0xee; 4]);
    assert!(c.idle());
}

#[test]
fn arbitration_loss_ends_as_io() {
    let m = Model::new(EEPROM);
    let mut c = ready(&m, Speed::Fast);
    m.lose_on.set(Some(1));
    let mut buf = [0u8; 4];
    assert_eq!(run(&mut c, &m, read_at(0, 4), &[], &mut buf), Step::Ended(Outcome::Io));
}

/// SDA held low at the start: unit reset, recovery pulses until it is released, then the
/// caller starts the transfer again and it completes.
#[test]
fn a_bus_held_low_is_recovered_before_the_transfer() {
    let m = Model::new(EEPROM);
    let mut c = ready(&m, Speed::Fast);
    m.sda_low_for.set(3);
    let mut buf = [0u8; 2];
    assert_eq!(run(&mut c, &m, read_at(0, 2), &[], &mut buf), Step::Recovered(true));
    let pulses = m.writes.borrow().iter().filter(|(a, v)| *a == CR && *v == CR_RSTREQ).count();
    assert_eq!(pulses, 3);
    assert_eq!(run(&mut c, &m, read_at(0, 2), &[], &mut buf), Step::Ended(Outcome::Done));
}

/// SDA never released: nine requests, then `Recovered(false)` — the caller answers IO.
#[test]
fn test_reject_i2c_bus_stuck_answers_io() {
    let m = Model::new(EEPROM);
    let mut c = ready(&m, Speed::Fast);
    m.sda_low_for.set(u32::MAX);
    let mut buf = [0u8; 2];
    assert_eq!(run(&mut c, &m, read_at(0, 2), &[], &mut buf), Step::Recovered(false));
    let pulses = m.writes.borrow().iter().filter(|(a, v)| *a == CR && *v == CR_RSTREQ).count();
    assert_eq!(pulses as u32, RECOVERY_TRIES);
    assert!(c.idle());
}

/// The deadline covers the bit times of every byte plus the margin.
#[test]
fn the_deadline_grows_with_the_bytes() {
    let c = Controller::new(Speed::Standard);
    let short = c.deadline_ns(&read_at(0, 1));
    let long = c.deadline_ns(&read_at(0, 256));
    assert!(short > TRANSFER_MARGIN_NS && long > short);
    assert_eq!(long - short, 255 * 9 * 10_000);
}
