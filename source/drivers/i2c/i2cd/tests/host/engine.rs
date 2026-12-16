// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! One bus's queue against the model: the reset before the first transfer, arrival order, a
//! NAK answered before the next runs, a full queue, a transfer that never ends, a stuck bus.

use std::cell::Cell;

use i2cd::controller::*;
use i2cd::engine::{Done, Engine, Job, QUEUE};
use nexus_hal::Bus;
use nexus_wire::i2c::{STATUS_IO, STATUS_NAK, STATUS_OK};

use crate::model::Model;

const EEPROM: u8 = 0x50;

/// (token, status, bytes) per answer.
type Answers = Vec<(u32, u8, Vec<u8>)>;

fn read(addr: u8, offset: u8, count: u16) -> Transfer {
    Transfer { addr, offset: [offset, 0], offset_len: 1, read: true, count }
}

fn record(out: &mut Answers) -> impl FnMut(Done<'_, u32>) + '_ {
    |d| out.push((d.reply, d.status, d.bytes.to_vec()))
}

/// Runs the bus until nothing is left: a raised status goes to `on_irq`, otherwise time jumps
/// to the engine's deadline.
fn drive<B: Bus>(e: &mut Engine<u32>, bus: &B, now: &mut u64, out: &mut Answers) {
    for _ in 0..10_000 {
        if bus.read(SR) & SR_W1C != 0 {
            e.on_irq(bus, *now, &mut record(out));
            continue;
        }
        match e.next_deadline() {
            Some(at) => {
                *now = at;
                e.on_deadline(bus, *now, &mut record(out));
            }
            None => return,
        }
    }
    panic!("the bus never settled");
}

fn expected(offset: u8, count: u16) -> Vec<u8> {
    (0..count).map(|i| offset.wrapping_add(i as u8) ^ 0x5a).collect()
}

/// A bus whose controller goes deaf while `deaf` is set: its status never shows.
struct Deaf<'m> {
    model: &'m Model,
    deaf: Cell<bool>,
}

impl Bus for Deaf<'_> {
    fn read(&self, addr: usize) -> u32 {
        if addr == SR && self.deaf.get() {
            return 0;
        }
        self.model.read(addr)
    }
    fn write(&self, addr: usize, value: u32) {
        self.model.write(addr, value);
    }
}

#[test]
fn a_request_submitted_during_the_reset_runs_after_it() {
    let m = Model::new(EEPROM);
    let mut e = Engine::new(Speed::Fast);
    let (mut now, mut out) = (0, Answers::new());
    e.begin(&m, now, &mut record(&mut out));
    assert_eq!(e.next_deadline(), Some(UNIT_RESET_HOLD_NS));
    assert!(e
        .submit(&m, now, Job::new(read(EEPROM, 0x20, 16), &[], 7, 1), &mut record(&mut out))
        .is_ok());
    assert!(
        m.writes.borrow().iter().all(|&(a, v)| a != CR || v & CR_TB == 0),
        "no cycle before the hold"
    );
    drive(&mut e, &m, &mut now, &mut out);
    assert_eq!(out, vec![(1, STATUS_OK, expected(0x20, 16))]);
    assert_eq!((e.stats().done, e.queued(), e.next_deadline()), (1, 0, None));
}

#[test]
fn requests_are_answered_in_arrival_order() {
    let m = Model::new(EEPROM);
    let mut e = Engine::new(Speed::Standard);
    let (mut now, mut out) = (0, Answers::new());
    e.begin(&m, now, &mut record(&mut out));
    drive(&mut e, &m, &mut now, &mut out);
    for (token, offset) in [(1, 0x00), (2, 0x80), (3, 0xf0)] {
        let job = Job::new(read(EEPROM, offset, 8), &[], token, token);
        assert!(e.submit(&m, now, job, &mut record(&mut out)).is_ok());
    }
    drive(&mut e, &m, &mut now, &mut out);
    let tokens: Vec<u32> = out.iter().map(|a| a.0).collect();
    assert_eq!(tokens, [1, 2, 3]);
    assert_eq!(out[1].2, expected(0x80, 8));
    assert_eq!(out[2].2, expected(0xf0, 8));
}

#[test]
fn a_nak_is_answered_and_the_next_request_runs_on_a_reset_unit() {
    let m = Model::new(EEPROM);
    let mut e = Engine::new(Speed::Fast);
    let (mut now, mut out) = (0, Answers::new());
    e.begin(&m, now, &mut record(&mut out));
    drive(&mut e, &m, &mut now, &mut out);
    let absent = Job::new(read(0x51, 0, 4), &[], 1, 1);
    let present = Job::new(read(EEPROM, 4, 4), &[], 2, 2);
    assert!(e.submit(&m, now, absent, &mut record(&mut out)).is_ok());
    assert!(e.submit(&m, now, present, &mut record(&mut out)).is_ok());
    drive(&mut e, &m, &mut now, &mut out);
    assert_eq!(out, vec![(1, STATUS_NAK, vec![]), (2, STATUS_OK, expected(4, 4))]);
    let resets = m.writes.borrow().iter().filter(|&&(a, v)| a == CR && v == CR_UR).count();
    assert_eq!(resets, 2, "the start's reset and the one after the NAK");
}

#[test]
fn test_reject_i2c_queue_full() {
    let m = Model::new(EEPROM);
    let mut e = Engine::new(Speed::Fast);
    let (mut now, mut out) = (0, Answers::new());
    e.begin(&m, now, &mut record(&mut out));
    for token in 0..QUEUE as u32 {
        let job = Job::new(read(EEPROM, 0, 1), &[], token, token);
        assert!(e.submit(&m, now, job, &mut record(&mut out)).is_ok());
    }
    let refused =
        e.submit(&m, now, Job::new(read(EEPROM, 0, 1), &[], 99, 99), &mut record(&mut out));
    assert_eq!(refused.err().map(|r| r.reply), Some(99), "given back, never parked");
    assert_eq!(e.stats().refused, 1);
    drive(&mut e, &m, &mut now, &mut out);
    assert_eq!(out.len(), QUEUE);
    assert!(out.iter().all(|a| a.1 == STATUS_OK));
}

#[test]
fn test_reject_i2c_bus_deadline() {
    let m = Model::new(EEPROM);
    let bus = Deaf { model: &m, deaf: Cell::new(false) };
    let mut e = Engine::new(Speed::Fast);
    let (mut now, mut out) = (0, Answers::new());
    e.begin(&bus, now, &mut record(&mut out));
    drive(&mut e, &bus, &mut now, &mut out);
    bus.deaf.set(true);
    let started = now;
    assert!(e
        .submit(&bus, now, Job::new(read(EEPROM, 0, 16), &[], 1, 1), &mut record(&mut out))
        .is_ok());
    let limit = Controller::new(Speed::Fast).deadline_ns(&read(EEPROM, 0, 16));
    assert_eq!(e.next_deadline(), Some(started + limit));
    // The limit expires: answered IO, the unit reset; the controller hears again for the next.
    now = started + limit;
    e.on_deadline(&bus, now, &mut record(&mut out));
    assert_eq!(out, vec![(1, STATUS_IO, vec![])]);
    assert_eq!(e.stats().timeout, 1);
    assert_eq!(e.next_deadline(), Some(now + UNIT_RESET_HOLD_NS), "the reset's hold");
    bus.deaf.set(false);
    m.take_status();
    assert!(e
        .submit(&bus, now, Job::new(read(EEPROM, 8, 2), &[], 2, 2), &mut record(&mut out))
        .is_ok());
    drive(&mut e, &bus, &mut now, &mut out);
    assert_eq!(out[1], (2, STATUS_OK, expected(8, 2)));
}

#[test]
fn a_deadline_before_its_time_changes_nothing() {
    let m = Model::new(EEPROM);
    let mut e = Engine::new(Speed::Fast);
    let mut out = Answers::new();
    e.begin(&m, 0, &mut record(&mut out));
    e.on_deadline(&m, UNIT_RESET_HOLD_NS - 1, &mut record(&mut out));
    assert_eq!(e.next_deadline(), Some(UNIT_RESET_HOLD_NS));
}

#[test]
fn a_stuck_bus_fails_the_waiting_request_not_the_service() {
    let m = Model::new(EEPROM);
    let mut e = Engine::new(Speed::Fast);
    let (mut now, mut out) = (0, Answers::new());
    e.begin(&m, now, &mut record(&mut out));
    drive(&mut e, &m, &mut now, &mut out);
    m.sda_low_for.set(RECOVERY_TRIES + 5);
    assert!(e
        .submit(&m, now, Job::new(read(EEPROM, 0, 4), &[], 1, 1), &mut record(&mut out))
        .is_ok());
    drive(&mut e, &m, &mut now, &mut out);
    assert_eq!(out, vec![(1, STATUS_IO, vec![])]);
    assert_eq!(e.stats().stuck, 1);
    m.sda_low_for.set(0);
    assert!(e
        .submit(&m, now, Job::new(read(EEPROM, 0, 4), &[], 2, 2), &mut record(&mut out))
        .is_ok());
    drive(&mut e, &m, &mut now, &mut out);
    assert_eq!(out[1], (2, STATUS_OK, expected(0, 4)));
}

#[test]
fn a_write_sends_its_bytes() {
    let m = Model::new(EEPROM);
    let mut e = Engine::new(Speed::Fast);
    let (mut now, mut out) = (0, Answers::new());
    e.begin(&m, now, &mut record(&mut out));
    drive(&mut e, &m, &mut now, &mut out);
    let write = Transfer { addr: EEPROM, offset: [0x10, 0], offset_len: 1, read: false, count: 3 };
    assert!(e.submit(&m, now, Job::new(write, &[1, 2, 3], 1, 1), &mut record(&mut out)).is_ok());
    drive(&mut e, &m, &mut now, &mut out);
    assert_eq!(out, vec![(1, STATUS_OK, vec![])]);
    assert_eq!(&m.eeprom.borrow()[0x10..0x13], &[1, 2, 3]);
}
