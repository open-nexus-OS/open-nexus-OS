// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The SDIO transport's proof on the host (RFC-0135): both sides over real rings against a
//! made-up card. What a hostile client may write into the ring goes through [`Raw`], past the
//! builder.
//! TEST_SCENARIOS: every operation; one outcome per sequence; the notify counts; the interrupt with
//!   its reads; waits that do not hold the loop; the card gone; every reject of the RFC by name

use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use super::client::{BusError, ClientSide, Event};
use super::host::{HostSide, Next, PASS_OPS};
use super::ops::{self, Done, Kind, Op, Status, DONE_BYTES, OP_BYTES};
use super::seq::{Seq, MAX_OPS};
use super::*;
use crate::shared_ring::{Consumer, HostMem, Producer, Ring};

mod card;
mod control;
mod hostile;

use card::{Did, TestCard};

const FACTS: Facts = Facts {
    func: 1,
    block_bytes: 512,
    max_xfer: 511 * 512,
    vendor: 0x1234,
    device: 0x5678,
    epoch: 7,
};
const DATA: usize = 512 * 1024;

type Bus = (ClientSide<Arc<HostMem>>, model::Model<TestCard>);

fn bus() -> Bus {
    model::open(TestCard::default(), FACTS, DATA).unwrap()
}

fn seq(fill: impl FnOnce(&mut Seq)) -> Seq {
    let mut seq = Seq::new();
    fill(&mut seq);
    seq
}

/// A client that writes whatever it likes.
struct Raw {
    mem: Arc<HostMem>,
    host: HostSide<Arc<HostMem>>,
    req: Producer<Arc<HostMem>>,
    done: Consumer<Arc<HostMem>>,
    card: TestCard,
}

impl Raw {
    fn new() -> Self {
        let mem = Arc::new(HostMem::new(object_bytes(DATA).unwrap()));
        let host = HostSide::create(mem.clone(), FACTS, DATA).unwrap();
        let [req, done, ..] = layout(DATA).unwrap();
        let req = Ring::attach(mem.clone(), req, OP_BYTES, SLOTS).unwrap().into_producer();
        let done = Ring::attach(mem.clone(), done, DONE_BYTES, SLOTS).unwrap().into_consumer();
        let mut card = TestCard::default();
        model::ModelCard::attach(&mut card, mem.clone());
        Self { mem, host, req, done, card }
    }

    fn put(&mut self, slots: &[[u8; OP_BYTES]]) {
        assert!(self.req.free().unwrap() as usize >= slots.len());
        for (i, slot) in slots.iter().enumerate() {
            self.req.slot_write(i as u32, slot).unwrap();
        }
        self.req.publish(slots.len() as u32).unwrap();
    }

    fn take(&mut self) -> Vec<Done> {
        let n = self.done.available().unwrap();
        let mut out = Vec::new();
        for i in 0..n {
            let mut raw = [0u8; DONE_BYTES];
            self.done.slot_read(i, &mut raw).unwrap();
            out.push(Done::decode(&raw).unwrap());
        }
        self.done.consume(n).unwrap();
        out
    }

    /// Runs one operation alone; it must be refused and the card not touched.
    fn refused(&mut self, op: Op) {
        self.put(&[Op { flags: op.flags | ops::END, tag: 77, ..op }.encode()]);
        let _ = self.host.pass(&mut self.card).unwrap();
        let done = self.take();
        let want = Done { tag: 77, status: Status::Refused, flags: ops::END, value: 0, aux: 0 };
        assert_eq!(done, [want], "{op:?}");
        assert_eq!(self.card.did, [], "{op:?} reached the card");
    }
}

fn rd32() -> Op {
    Op { func: 1, addr: 0x100, len: 4, ..Op::new(Kind::Rd) }
}

fn data() -> Op {
    Op { func: 1, addr: 0x100, len: 512, ..Op::new(Kind::RdData) }
}

#[test]
fn the_client_reads_what_the_host_wrote() {
    let (client, _) = bus();
    assert_eq!(client.facts(), FACTS);
    assert_eq!(client.data_bytes(), DATA);
    assert_eq!(client.bus(), BUS_UP);
}

#[test]
fn every_operation_does_what_it_says() {
    let (mut client, mut host) = bus();
    host.card.set32(0x200, 0xAABB_CCDD);
    let mut s = Seq::new();
    s.put8(0x10, 0x5A);
    let byte = s.get8(0x10);
    s.wr32(0x20, 0x1122_3344);
    let half = s.rd16(0x22);
    let masked = s.masked32(0x200, 0xFF, 0x01);
    s.wr8(0x30, 7);
    s.wr16(0x32, 0x0908);
    let whole = s.rd32(0x30);
    s.delay_us(5);
    let s = client.run(s, &mut host).unwrap();
    assert_eq!(s.value(byte), 0x5A);
    assert_eq!(s.value(half), 0x1122);
    assert_eq!(s.value(masked), 0xAABB_CC01);
    assert_eq!(host.card.get32(0x200), 0xAABB_CC01);
    assert_eq!(s.value(whole), 0x0908_0007);
}

#[test]
fn bulk_data_goes_straight_through_the_data_area() {
    let (mut client, mut host) = bus();
    let frame: Vec<u8> = (0..1024u32).map(|i| (i % 251) as u8).collect();
    assert!(client.data_write(4096, &frame));
    let sent = seq(|s| {
        s.wr_data(0x1_0000, true, 4096, 1024);
        s.rd_data(0x1_0000, true, 8192, 1024);
    });
    client.run(sent, &mut host).unwrap();
    let mut back = vec![0u8; 1024];
    assert!(client.data_read(8192, &mut back));
    assert_eq!(back, frame);
    // One CMD53 each, not one a block.
    assert_eq!(host.card.did.len(), 2);
}

#[test]
fn a_sequence_costs_at_most_two_notifies() {
    let (mut client, mut host) = bus();
    // Both sides asleep before each of them: the most expensive case.
    assert!(!host.turn().unwrap());
    for _ in 0..10 {
        let s = seq(|s| (0..100).for_each(|i| s.wr32(4 * i, i)));
        client.run(s, &mut host).unwrap();
        assert!(!host.turn().unwrap());
    }
    let stats = host.stats();
    assert_eq!((stats.ops, stats.seqs), (1000, 10));
    assert_eq!((host.notify_in, stats.notify_out), (10, 10));
}

#[test]
fn two_sequences_under_way_wake_the_host_once() {
    let (mut client, mut host) = bus();
    assert!(!host.turn().unwrap());
    let a = client.submit(seq(|s| s.wr32(0, 1)), &mut host).unwrap();
    let b = client.submit(seq(|s| s.wr32(4, 2)), &mut host).unwrap();
    assert_eq!(host.notify_in, 1);
    host.turn().unwrap();
    let Some(Event::Ran(first, _)) = client.next_event().unwrap() else { panic!() };
    let Some(Event::Ran(second, _)) = client.next_event().unwrap() else { panic!() };
    assert_eq!((first, second), (a, b));
}

#[test]
fn ops_after_a_failed_op_are_skipped() {
    let (mut client, mut host) = bus();
    host.card.fail_at = Some((0x44, Status::Crc));
    let s = seq(|s| {
        s.wr32(0x40, 1);
        s.wr32(0x44, 2);
        s.wr32(0x48, 3);
        s.wr32(0x4C, 4);
    });
    let Err(BusError::Failed { op, done }) = client.run(s, &mut host) else { panic!() };
    assert_eq!((op.addr, done.status), (0x44, Status::Crc));
    assert_eq!(host.card.get32(0x48), 0);
    // The next sequence runs again.
    client.run(seq(|s| s.wr32(0x48, 9)), &mut host).unwrap();
    assert_eq!(host.card.get32(0x48), 9);
}

#[test]
fn a_wait_is_met_and_says_how_often_it_looked() {
    let (mut client, mut host) = bus();
    host.card.ready_after(0x80, 5);
    let mut s = Seq::new();
    let up = s.until(0x80, 4, 1, 1, 100, 200);
    let s = client.run(s, &mut host).unwrap();
    assert_eq!(s.done(up).unwrap().aux, 6);
}

/// A function whose power is off answers CMD52 and nothing else.
#[test]
fn a_wait_for_one_byte_goes_by_cmd52() {
    let (mut client, mut host) = bus();
    host.card.set32(0x80, 0x80);
    host.card.did.clear();
    client.run(seq(|s| _ = s.until(0x80, 1, 0x80, 0x80, 4, 50)), &mut host).unwrap();
    assert_eq!(host.card.did, [Did::Byte(0x80)]);
}

#[test]
fn a_wait_not_met_ends_the_sequence() {
    let (mut client, mut host) = bus();
    let s = seq(|s| {
        s.until(0x80, 4, 1, 1, 20, 50);
        s.wr32(0x84, 1);
    });
    let Err(BusError::Failed { done, .. }) = client.run(s, &mut host) else { panic!() };
    assert_eq!((done.status, done.aux), (Status::NotMet, 20));
    assert_eq!(host.card.get32(0x84), 0);
}

/// The host serves another card slot from the same loop: no wait may hold it.
#[test]
fn a_long_wait_gives_the_loop_back() {
    let mut raw = Raw::new();
    let c = ops::MAX_TRIES | 1000 << 16;
    let wait = Op { func: 1, addr: 0x80, len: 4, a: 1, b: 1, c, ..Op::new(Kind::Until) };
    raw.put(&[Op { flags: ops::END, ..wait }.encode()]);
    let pass = raw.host.pass(&mut raw.card).unwrap();
    assert_eq!((pass.next, pass.notify), (Next::At(raw.card.ns + 1_000_000), false));
    assert_eq!(raw.card.did.len(), 1);
    // A notify in between does not hurry it.
    assert!(matches!(raw.host.pass(&mut raw.card).unwrap().next, Next::At(_)));
    assert_eq!(raw.card.did.len(), 1);

    // Without a gap it is the pass's bound that ends it.
    let mut raw = Raw::new();
    raw.put(&[Op { flags: ops::END, c: ops::MAX_TRIES, ..wait }.encode()]);
    let pass = raw.host.pass(&mut raw.card).unwrap();
    assert!(raw.card.did.len() as u32 <= PASS_OPS);
    assert_ne!(pass.next, Next::Sleep);
}

#[test]
fn a_sequence_longer_than_a_pass_wakes_the_client_once() {
    let mut raw = Raw::new();
    assert!(raw.done.sleep_arm().unwrap());
    let ops: Vec<_> = (0..200u32)
        .map(|i| Op { tag: i, flags: if i == 199 { ops::END } else { 0 }, ..rd32() }.encode())
        .collect();
    raw.put(&ops);
    let mut notifies = 0;
    loop {
        let pass = raw.host.pass(&mut raw.card).unwrap();
        notifies += u32::from(pass.notify);
        if pass.next == Next::Sleep {
            break;
        }
    }
    assert_eq!((notifies, raw.take().len()), (1, 200));
}

#[test]
fn the_interrupt_comes_with_its_reads() {
    let (mut client, mut host) = bus();
    host.card.set32(0x300, 0xF00D);
    let mut held = None;
    let armed = seq(|s| {
        s.on_irq(|h| {
            held = Some(h.rd32(0x300));
            h.wr32(0x304, 0xACED);
        });
        s.wr32(0x308, 1);
    });
    client.run(armed, &mut host).unwrap();
    // Nothing runs before the line is up.
    assert_eq!(host.card.get32(0x304), 0);
    assert!(client.next_event().unwrap().is_none() && client.sleep_arm().unwrap());
    host.card.line = true;
    assert!(host.turn().unwrap());
    client.sleep_disarm();
    let Some(Event::Irq(got)) = client.next_event().unwrap() else { panic!() };
    assert_eq!((got.value(held.unwrap()), got.ok()), (Some(0xF00D), true));
    assert_eq!(host.card.get32(0x304), 0xACED);
    // One shot: the line is masked until it is asked for again.
    assert!(!host.card.irq_on);
    assert!(!host.turn().unwrap());
    assert_eq!(host.stats().card_irq, 1);
}

#[test]
fn an_interrupt_never_cuts_a_sequence() {
    let mut raw = Raw::new();
    let on = Op { a: 1, ..Op::new(Kind::OnIrq) };
    raw.put(&[on.encode(), Op { tag: 1, flags: ops::END, ..rd32() }.encode()]);
    let _ = raw.host.pass(&mut raw.card).unwrap();
    assert_eq!(raw.take().len(), 1);
    // Half a sequence, then the interrupt.
    raw.put(&[Op { tag: 2, ..rd32() }.encode()]);
    let _ = raw.host.pass(&mut raw.card).unwrap();
    raw.host.on_card_irq();
    let _ = raw.host.pass(&mut raw.card).unwrap();
    assert!(raw.take().iter().all(|d| !d.from_irq()));
    raw.put(&[Op { tag: 3, flags: ops::END, ..rd32() }.encode()]);
    let _ = raw.host.pass(&mut raw.card).unwrap();
    let tags: Vec<_> = raw.take().iter().map(|d| (d.tag, d.from_irq())).collect();
    assert_eq!(tags, [(3, false), (1, true)]);
}

#[test]
fn the_interrupt_taken_back_brings_no_event() {
    let (mut client, mut host) = bus();
    let armed = seq(|s| {
        s.on_irq(|h| {
            h.rd32(0x300);
        })
    });
    client.run(armed, &mut host).unwrap();
    client.run(seq(Seq::irq_off), &mut host).unwrap();
    assert!(client.next_event().unwrap().is_none());
    assert!(!host.card.irq_on);
    // And it can be asked for again.
    let armed = seq(|s| {
        s.on_irq(|h| {
            h.rd16(0x300);
        })
    });
    client.run(armed, &mut host).unwrap();
    assert!(host.card.irq_on);
}

#[test]
fn what_waits_is_answered_when_the_card_is_gone() {
    let (mut client, mut host) = bus();
    let armed = seq(|s| {
        s.on_irq(|h| {
            h.rd32(0x300);
        })
    });
    client.run(armed, &mut host).unwrap();
    client.sleep_arm().unwrap();
    assert!(host.pull().unwrap());
    let Some(Event::Irq(got)) = client.next_event().unwrap() else { panic!() };
    assert!(!got.ok());
    assert_eq!(client.bus() & BUS_UP, 0);
    let gone = client.run(seq(|s| s.wr32(0, 1)), &mut host).unwrap_err();
    assert_eq!(gone, BusError::Gone);
}

#[test]
fn a_full_client_takes_events_first() {
    let (mut client, mut host) = bus();
    let hundred = || seq(|s| (0..100).for_each(|i| s.wr32(4 * i, i)));
    client.submit(hundred(), &mut host).unwrap();
    client.submit(hundred(), &mut host).unwrap();
    let (back, why) = client.submit(hundred(), &mut host).unwrap_err();
    assert_eq!((back.len(), why), (100, BusError::Full));
    host.turn().unwrap();
    assert!(client.next_event().unwrap().is_some());
    client.submit(back, &mut host).unwrap();
}

#[test]
fn test_reject_a_sequence_beyond_its_bound() {
    let (mut client, mut host) = bus();
    let s = seq(|s| (0..=MAX_OPS as u32).for_each(|i| s.wr32(4 * i, i)));
    // It is not cut short in silence.
    assert_eq!(client.run(s, &mut host).unwrap_err(), BusError::TooLong);
    assert_eq!(client.run(Seq::new(), &mut host).unwrap_err(), BusError::TooLong);
    assert_eq!(host.card.did, []);
}

#[test]
fn test_reject_op_on_function_zero() {
    let mut raw = Raw::new();
    raw.refused(Op { func: 0, ..rd32() });
    raw.refused(Op { func: 0, addr: 0x04, a: 0xFF, flags: ops::WRITE, ..Op::new(Kind::Rw8) });
}

#[test]
fn test_reject_op_on_a_function_not_opened() {
    let mut raw = Raw::new();
    for func in [2, 7, 8, 0x81, 0xFF] {
        raw.refused(Op { func, ..rd32() });
        raw.refused(Op { func, ..data() });
    }
}

#[test]
fn test_reject_address_beyond_17_bits() {
    let mut raw = Raw::new();
    raw.refused(Op { addr: 0x2_0000, ..rd32() });
    raw.refused(Op { addr: 0x1_FFFD, ..rd32() });
    raw.refused(Op { addr: u32::MAX, ..rd32() });
    raw.refused(Op { addr: 0x1_FE01, ..data() });
    raw.refused(Op { addr: 0x2_0000, flags: ops::FIXED, ..data() });
    // A queue at the last address is inside: its address does not move.
    let last = Op { addr: MAX_ADDR, flags: ops::FIXED | ops::END, ..data() };
    raw.put(&[last.encode()]);
    let _ = raw.host.pass(&mut raw.card).unwrap();
    assert_eq!(raw.take()[0].status, Status::Ok);
}

#[test]
fn test_reject_data_range_beyond_the_area() {
    let mut raw = Raw::new();
    let area = DATA as u32;
    raw.refused(Op { a: area, ..data() });
    raw.refused(Op { a: area - 448, ..data() });
    raw.refused(Op { a: u32::MAX - 63, ..data() });
    raw.refused(Op { a: 4, ..data() });
    raw.refused(Op { a: area - 512, len: 1024, kind: Kind::WrData, ..data() });
    let last = Op { a: area - 512, flags: ops::END, ..data() };
    raw.put(&[last.encode()]);
    let _ = raw.host.pass(&mut raw.card).unwrap();
    assert_eq!(raw.take()[0].status, Status::Ok);
}

#[test]
fn test_reject_cmd53_beyond_the_function_block_window() {
    let mut raw = Raw::new();
    let queue = Op { flags: ops::FIXED, ..data() };
    raw.refused(Op { len: 0, ..queue });
    raw.refused(Op { len: 512 * 512, ..queue });
    raw.refused(Op { len: 513, ..queue });
    raw.refused(Op { len: 516, ..queue });
    raw.refused(Op { len: 30, ..queue });
    raw.refused(Op { len: u32::MAX, ..queue });
    for len in [0, 3, 5, 8, u32::MAX] {
        raw.refused(Op { len, ..rd32() });
    }
}

#[test]
fn test_reject_until_beyond_its_bounds() {
    let mut raw = Raw::new();
    let wait = Op { func: 1, addr: 0x80, len: 4, a: 1, b: 1, ..Op::new(Kind::Until) };
    raw.refused(Op { c: 0, ..wait });
    raw.refused(Op { c: ops::MAX_TRIES + 1, ..wait });
    raw.refused(Op { c: 1 | (ops::MAX_GAP_US + 1) << 16, ..wait });
    raw.refused(Op { a: ops::MAX_DELAY_US + 1, ..Op::new(Kind::Delay) });
}

#[test]
fn test_reject_held_ops_beyond_eight() {
    let mut raw = Raw::new();
    for a in [0, ops::MAX_HELD + 1, u32::MAX] {
        raw.refused(Op { a, ..Op::new(Kind::OnIrq) });
    }
    // Announced, and the sequence ends first; and an operation that cannot wait.
    let on = Op { a: 2, tag: 1, ..Op::new(Kind::OnIrq) };
    let short = Op { tag: 2, flags: ops::END, ..rd32() };
    let write = Op { tag: 2, flags: ops::END, kind: Kind::WrData, ..data() };
    for last in [short, write] {
        raw.put(&[on.encode(), last.encode()]);
        let _ = raw.host.pass(&mut raw.card).unwrap();
        let got: Vec<_> = raw.take().iter().map(|d| (d.tag, d.status)).collect();
        assert_eq!(got, [(1, Status::Skipped), (2, Status::Refused)]);
        assert!(!raw.card.irq_on && raw.card.did.is_empty());
    }
}

#[test]
fn test_reject_unknown_operations_and_reserved_bits() {
    let mut raw = Raw::new();
    raw.refused(Op { flags: 1 << 4, ..rd32() });
    raw.refused(Op { flags: ops::WRITE, ..rd32() });
    raw.refused(Op { b: 1, ..rd32() });
    raw.refused(Op { func: 1, addr: 0x10, a: 0x100, ..Op::new(Kind::Rw8) });
    for kind in [0, 11, 0xFF] {
        let mut slot = Op { flags: ops::END, tag: 5, ..rd32() }.encode();
        slot[0] = kind;
        raw.put(&[slot]);
        let _ = raw.host.pass(&mut raw.card).unwrap();
        assert_eq!(raw.take()[0].status, Status::Refused);
    }
    let mut slot = Op { flags: ops::END, ..rd32() }.encode();
    slot[31] = 1;
    raw.put(&[slot]);
    let _ = raw.host.pass(&mut raw.card).unwrap();
    assert_eq!((raw.take()[0].status, raw.card.did.len()), (Status::Refused, 0));
}

#[test]
fn test_reject_a_header_that_is_not_the_contracts() {
    let make = || {
        let mem = Arc::new(HostMem::new(object_bytes(DATA).unwrap()));
        HostSide::create(mem.clone(), FACTS, DATA).unwrap();
        mem
    };
    assert!(ClientSide::attach(make()).is_ok());
    // word, value: magic, version, function, block size, transfer, both rings, the data, its size.
    for (word, value) in [
        (0, 0),
        (1, 2),
        (2, 0),
        (2, 8),
        (2, 0x101),
        (3, 0),
        (3, 500),
        (3, 4096),
        (4, 0),
        (4, 512 * 512),
        (5, 0),
        (6, 4096),
        (7, 0),
        (8, 4096),
        (8, u32::MAX),
        (8, (MAX_DATA + 4096) as u32),
    ] {
        let mem = make();
        mem.store32(4 * word, value);
        assert!(ClientSide::attach(mem).is_err(), "word {word} = {value:#x}");
    }
    assert!(ClientSide::attach(Arc::new(HostMem::new(64))).is_err());
}

#[test]
fn test_reject_a_completion_that_belongs_to_nothing() {
    let [_, done, ..] = layout(DATA).unwrap();
    let answer = |d: Done| {
        let mem = Arc::new(HostMem::new(object_bytes(DATA).unwrap()));
        HostSide::create(mem.clone(), FACTS, DATA).unwrap();
        let mut client = ClientSide::attach(mem.clone()).unwrap();
        let (_, mut host) = bus();
        client.submit(seq(|s| s.wr32(0, 1)), &mut host).unwrap();
        let mut ring = Ring::attach(mem, done, DONE_BYTES, SLOTS).unwrap().into_producer();
        ring.slot_write(0, &d.encode()).unwrap();
        ring.publish(1).unwrap();
        client.next_event().map(|e| e.is_some())
    };
    let fine = Done { tag: 0, status: Status::Ok, flags: ops::END, value: 0, aux: 0 };
    assert_eq!(answer(fine), Ok(true));
    assert_eq!(answer(Done { tag: 1, ..fine }), Err(BusError::Broken));
    assert_eq!(answer(Done { tag: u32::MAX, ..fine }), Err(BusError::Broken));
    assert_eq!(answer(Done { flags: ops::FROM_IRQ, ..fine }), Err(BusError::Broken));
}
