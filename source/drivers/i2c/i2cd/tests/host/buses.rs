// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Several buses on ONE notify endpoint (TASK-0299 P2): an interrupt frame advances the bus
//! whose line it names and no other, the one deadline is the earliest of all engines, a bus
//! that never came up leaves only its devices not found, and a frame that is not a line of
//! ours advances nothing.

use i2cd::buses::{irq_line, Bus, Buses, Refusal, BUS_MAX, OP_IRQ_FIRED};
use i2cd::controller::*;
use i2cd::engine::{Done, Engine, Job};
use nexus_hal::Bus as Mmio;
use nexus_wire::i2c::{STATUS_NOT_FOUND, STATUS_OK};

use crate::model::Model;

const EEPROM: u8 = 0x50;
/// The board's two controllers (synthetic lines).
const BUS_A: (u64, u32) = (0xd401_2000, 38);
const BUS_B: (u64, u32) = (0xd401_d800, 19);

/// (token, status, bytes) per answer.
type Answers = Vec<(u32, u8, Vec<u8>)>;

/// A bus's registers: the model, borrowed, so the test keeps reading it.
struct Regs<'m>(&'m Model);

impl Mmio for Regs<'_> {
    fn read(&self, addr: usize) -> u32 {
        self.0.read(addr)
    }

    fn write(&self, addr: usize, value: u32) {
        self.0.write(addr, value)
    }
}

type Set<'m> = Buses<Regs<'m>, u32>;

fn record(out: &mut Answers) -> impl FnMut(Done<'_, u32>) + '_ {
    |d| out.push((d.reply, d.status, d.bytes.to_vec()))
}

fn frame(line: u32) -> [u8; 4] {
    line.to_le_bytes()
}

fn read(offset: u8, count: u16) -> Job<u32> {
    let transfer = Transfer { addr: EEPROM, offset: [offset, 0], offset_len: 1, read: true, count };
    Job::new(transfer, &[], 7, u32::from(offset))
}

/// A bus whose unit reset began at `now`.
fn bus<'m>(model: &'m Model, (controller, line): (u64, u32), now: u64) -> Box<Bus<Regs<'m>, u32>> {
    let regs = Regs(model);
    let mut engine = Engine::new(Speed::Fast);
    engine.begin(&regs, now, &mut |_: Done<'_, u32>| panic!("nothing is queued"));
    Box::new(Bus { controller, line, regs, engine })
}

/// Lets every hold run out (the unit resets): afterwards no engine waits.
fn settle(set: &mut Set<'_>, now: &mut u64, out: &mut Answers) {
    for _ in 0..1_000 {
        match set.next_deadline() {
            Some(at) => {
                *now = at;
                set.on_deadline(*now, &mut record(out));
            }
            None => return,
        }
    }
    panic!("the holds never ended");
}

/// Queues `job` on the bus `key` names; the queue has room.
fn queue(set: &mut Set<'_>, key: (u64, u32), now: u64, job: Job<u32>, out: &mut Answers) {
    assert!(set.submit(key.0, now, job, &mut record(out)).is_ok(), "bus {:#x} refused", key.0);
}

fn pending(model: &Model) -> bool {
    model.read(SR) & SR_W1C != 0
}

/// The model of bus B holds other bytes than A's, so an answer shows which bus it came from.
fn other_bytes(model: &Model) {
    for (i, b) in model.eeprom.borrow_mut().iter_mut().enumerate() {
        *b = (i as u8) ^ 0xc3;
    }
}

#[test]
fn two_buses_interleaved_complete_on_their_own_lines() {
    let (a, b) = (Model::new(EEPROM), Model::new(EEPROM));
    other_bytes(&b);
    let mut set = Set::default();
    set.insert(bus(&a, BUS_A, 0)).unwrap();
    set.insert(bus(&b, BUS_B, 0)).unwrap();
    let (mut now, mut out) = (0u64, Answers::new());
    settle(&mut set, &mut now, &mut out);
    queue(&mut set, BUS_A, now, read(0x10, 4), &mut out);
    queue(&mut set, BUS_B, now, read(0x20, 4), &mut out);
    assert!(pending(&a) && pending(&b), "both transfers started: both lines are raised");

    // The lines fire in turn. Each frame advances its own bus — the other model sees no
    // register access at all, its raised status stays for its own frame — and the line handed
    // back for completion is the frame's.
    let mut completed: Vec<u32> = Vec::new();
    for turn in 0..10_000 {
        if !pending(&a) && !pending(&b) {
            break;
        }
        let ((model, key), (other, _)) =
            if turn % 2 == 0 { ((&a, BUS_A), (&b, BUS_B)) } else { ((&b, BUS_B), (&a, BUS_A)) };
        if !pending(model) {
            continue;
        }
        let (other_writes, other_status) = (other.writes.borrow().len(), other.word(SR));
        let line = set.on_irq(OP_IRQ_FIRED, &frame(key.1), now, &mut record(&mut out));
        assert_eq!(line, Some(key.1), "exactly the frame's line is completed");
        assert_eq!(other.writes.borrow().len(), other_writes, "the other bus was written");
        assert_eq!(other.word(SR), other_status, "the other bus's status was acknowledged");
        completed.extend(line);
    }
    assert!(completed.contains(&BUS_A.1) && completed.contains(&BUS_B.1));
    out.sort();
    let bytes = |x: u8| (0x00..4u8).map(|i| x ^ i).collect::<Vec<u8>>();
    assert_eq!(
        out,
        vec![(0x10, STATUS_OK, bytes(0x10 ^ 0x5a)), (0x20, STATUS_OK, bytes(0x20 ^ 0xc3))],
        "each answer carries its own bus's bytes"
    );
    assert_eq!(set.next_deadline(), None, "both transfers ended: no limit is left armed");
}

/// A frame for bus A while only bus B's unit has raised its status changes nothing on B.
#[test]
fn an_interrupt_of_one_bus_never_advances_the_other() {
    let (a, b) = (Model::new(EEPROM), Model::new(EEPROM));
    let mut set = Set::default();
    set.insert(bus(&a, BUS_A, 0)).unwrap();
    set.insert(bus(&b, BUS_B, 0)).unwrap();
    let (mut now, mut out) = (0u64, Answers::new());
    settle(&mut set, &mut now, &mut out);
    queue(&mut set, BUS_B, now, read(0, 1), &mut out);
    let (writes, status) = (b.writes.borrow().len(), b.word(SR));
    assert!(pending(&b));
    // A's line fires spuriously: A reads its own (empty) status; B is not touched.
    assert_eq!(set.on_irq(OP_IRQ_FIRED, &frame(BUS_A.1), now, &mut record(&mut out)), Some(38));
    assert_eq!((b.writes.borrow().len(), b.word(SR)), (writes, status));
    assert!(out.is_empty());
}

#[test]
fn test_reject_i2c_irq_frame_unknown_line() {
    let a = Model::new(EEPROM);
    let mut set = Set::default();
    set.insert(bus(&a, BUS_A, 0)).unwrap();
    let (mut now, mut out) = (0u64, Answers::new());
    settle(&mut set, &mut now, &mut out);
    queue(&mut set, BUS_A, now, read(0, 1), &mut out);
    let (writes, status, deadline) = (a.writes.borrow().len(), a.word(SR), set.next_deadline());
    // A line no bus has (bus B never came up), and line 0.
    for line in [BUS_B.1, 0, u32::MAX] {
        let done = set.on_irq(OP_IRQ_FIRED, &frame(line), now, &mut record(&mut out));
        assert_eq!(done, None, "line {line}: nothing to complete");
    }
    assert_eq!((a.writes.borrow().len(), a.word(SR)), (writes, status), "bus A advanced");
    assert_eq!(set.next_deadline(), deadline);
    assert!(out.is_empty());
}

#[test]
fn test_reject_i2c_irq_frame_malformed() {
    let line = frame(BUS_A.1);
    assert_eq!(irq_line(OP_IRQ_FIRED, &line), Some(BUS_A.1));
    // Another message type, a short payload, a long one, none.
    assert_eq!(irq_line(0, &line), None);
    assert_eq!(irq_line(OP_IRQ_FIRED + 1, &line), None);
    assert_eq!(irq_line(OP_IRQ_FIRED, &line[..3]), None);
    assert_eq!(irq_line(OP_IRQ_FIRED, &[line[0], line[1], line[2], line[3], 0]), None);
    assert_eq!(irq_line(OP_IRQ_FIRED, &[]), None);

    let a = Model::new(EEPROM);
    let mut set = Set::default();
    set.insert(bus(&a, BUS_A, 0)).unwrap();
    let (mut now, mut out) = (0u64, Answers::new());
    settle(&mut set, &mut now, &mut out);
    queue(&mut set, BUS_A, now, read(0, 1), &mut out);
    let (writes, status) = (a.writes.borrow().len(), a.word(SR));
    // Bus A's own line in a frame that is not the kernel's: nothing advances, nothing completes.
    let mut long = [0u8; 5];
    long[..4].copy_from_slice(&line);
    for (op, payload) in [(0u16, &line[..]), (OP_IRQ_FIRED, &line[..2]), (OP_IRQ_FIRED, &long[..])]
    {
        assert_eq!(set.on_irq(op, payload, now, &mut record(&mut out)), None);
    }
    assert_eq!((a.writes.borrow().len(), a.word(SR)), (writes, status));
    assert!(out.is_empty());
}

#[test]
fn the_deadline_is_the_earliest_of_all_buses() {
    let (a, b) = (Model::new(EEPROM), Model::new(EEPROM));
    let mut set = Set::default();
    assert_eq!(set.next_deadline(), None, "no bus, no deadline");
    // A's unit reset began at 0, B's 1000 ns later: both hold, A's hold ends first.
    let (first, second) = (bus(&a, BUS_A, 0), bus(&b, BUS_B, 1_000));
    let (at_a, at_b) = (first.engine.next_deadline().unwrap(), second.engine.next_deadline());
    let at_b = at_b.unwrap();
    assert_eq!(at_b, at_a + 1_000);
    // Inserted later-first: the answer is the minimum, not the first slot's.
    set.insert(second).unwrap();
    set.insert(first).unwrap();
    assert_eq!(set.next_deadline(), Some(at_a));

    // Before anything is due nothing runs.
    let (writes_a, writes_b) = (a.writes.borrow().len(), b.writes.borrow().len());
    let mut out = Answers::new();
    set.on_deadline(at_a - 1, &mut record(&mut out));
    assert_eq!((a.writes.borrow().len(), b.writes.borrow().len()), (writes_a, writes_b));
    assert_eq!(set.next_deadline(), Some(at_a));

    // At A's deadline only A runs: B's unit is not touched and B's deadline still stands.
    set.on_deadline(at_a, &mut record(&mut out));
    assert!(a.writes.borrow().len() > writes_a, "bus A's hold continued");
    assert_eq!(b.writes.borrow().len(), writes_b, "bus B ran before its deadline");
    let next = set.next_deadline().unwrap();
    assert!(next > at_a && next <= at_b, "the earliest is now A's next hold or B's ({next})");

    // Both due at once: one call runs both.
    let writes_b = b.writes.borrow().len();
    set.on_deadline(at_b, &mut record(&mut out));
    assert!(b.writes.borrow().len() > writes_b, "bus B's hold continued");
    let mut now = at_b;
    settle(&mut set, &mut now, &mut out);
    assert!(out.is_empty());
}

#[test]
fn a_failed_bus_leaves_only_its_devices_not_found() {
    // Bus B's bring-up failed: it was never inserted.
    let (a, b) = (Model::new(EEPROM), Model::new(EEPROM));
    let mut set = Set::default();
    set.insert(bus(&a, BUS_A, 0)).unwrap();
    assert_eq!(set.count(), 1);
    assert!(set.drives(BUS_A.0) && !set.drives(BUS_B.0));
    let (mut now, mut out) = (0u64, Answers::new());
    settle(&mut set, &mut now, &mut out);

    // A request for a device on B comes back with its reply token and NOT_FOUND; A's unit saw
    // nothing of it.
    let writes = a.writes.borrow().len();
    let refused = set.submit(BUS_B.0, now, read(0x30, 2), &mut record(&mut out)).err().unwrap();
    assert_eq!(
        (refused.0, refused.1.reply, refused.1.nonce, refused.1.read),
        (STATUS_NOT_FOUND, 0x30, 7, true)
    );
    assert_eq!(a.writes.borrow().len(), writes, "a request for bus B reached bus A");
    assert!(b.writes.borrow().is_empty(), "the failed bus was driven");

    // The EEPROM on A reads as with one bus.
    queue(&mut set, BUS_A, now, read(0x10, 4), &mut out);
    for _ in 0..1_000 {
        if !pending(&a) {
            break;
        }
        assert_eq!(set.on_irq(OP_IRQ_FIRED, &frame(BUS_A.1), now, &mut record(&mut out)), Some(38));
    }
    let expected: Vec<u8> = (0..4u8).map(|i| (0x10 + i) ^ 0x5a).collect();
    assert_eq!(out, vec![(0x10, STATUS_OK, expected)]);
}

#[test]
fn test_reject_i2c_bus_twice_or_beyond_the_bound() {
    let models: Vec<Model> = (0..=BUS_MAX).map(|_| Model::new(EEPROM)).collect();
    let mut set = Set::default();
    set.insert(bus(&models[0], BUS_A, 0)).unwrap();
    // The same controller again, another controller on the same line, a bus without a line.
    assert_eq!(set.insert(bus(&models[1], (BUS_A.0, 40), 0)).err(), Some(Refusal::Controller));
    assert_eq!(set.insert(bus(&models[1], (BUS_B.0, BUS_A.1), 0)).err(), Some(Refusal::Line));
    assert_eq!(set.insert(bus(&models[1], (BUS_B.0, 0), 0)).err(), Some(Refusal::NoLine));
    assert_eq!(set.count(), 1);
    for (i, model) in models.iter().enumerate().skip(1).take(BUS_MAX - 1) {
        set.insert(bus(model, (0x1000 * i as u64, 100 + i as u32), 0)).unwrap();
    }
    assert_eq!(set.count(), BUS_MAX);
    assert_eq!(set.admits(0x9000, 200), Err(Refusal::Full));
    assert_eq!(set.insert(bus(&models[BUS_MAX], (0x9000, 200), 0)).err(), Some(Refusal::Full));
    assert!(!set.drives(0x9000) && !set.has_line(200));
}
