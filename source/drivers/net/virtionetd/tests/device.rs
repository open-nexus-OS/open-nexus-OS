// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The started card between a mock virtio-net device and the real stack side of the
//! device ring (`netring::StackSide`). The test plays the device: it reads what the driver
//! made available and writes used elements; a spy on the queue memory records every load of a
//! used index, so the order "acknowledge, drain to empty, then complete" is observed, not
//! assumed.
//! OWNERS: @runtime @drivers
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_SCOPE: `virtionetd::device::Net`
//! TEST_SCENARIOS: a frame each way, in place, the header in the head room; the interrupt's
//!   completion only after both used rings were seen empty (with a completion arriving during
//!   the drain); the backlog behind full queues and the park decision; the link state the stack
//!   reads; rejects: a received length the device could not have written, a frame spread over
//!   buffers, a used index beyond what the device holds (the device is closed), a start before
//!   the device's reset completed, an address
//!   across runs, a device that is no network card / has no MAC / too small a queue, a shared
//!   object too small

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use nexus_abi::{DmaRun, SharedMem};
use nexus_driverkit::netring::{object_bytes, StackSide, BUF_BYTES, LINK_UP, STATE_ATTACHED};
use nexus_driverkit::shared_ring::{HostMem, RingError};
use nexus_hal::Bus;
use nexus_virtio::VirtioError;
use virtionetd::device::{Fault, Net, Quiet, StartError, BUFFERS, HEAD_ROOM, QUEUES_BYTES};
use virtionetd::queue::{AVAIL_AT, QUEUE_BYTES, USED_AT};

/// The device's address of the shared object and of the queue memory.
const OBJECT_BUS: u64 = 0x8000_0000;
const QUEUES_BUS: u64 = 0x4000_0000;
const HDR: usize = 12;
const RX: usize = 0;
const TX: usize = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Event {
    /// A write of `InterruptACK`.
    Ack(u32),
    /// The driver loaded the used index of `queue` and saw `idx`.
    UsedIdx { queue: usize, idx: u16 },
    /// A write of `QueueNotify`.
    Kick(u32),
    /// Status 0.
    Reset,
}

type Log = Rc<RefCell<Vec<Event>>>;

/// The register file of a modern virtio-mmio device.
struct Regs {
    words: RefCell<[u32; 0x200 / 4]>,
    log: Log,
    /// The device does not finish a reset: its status keeps the bits it had.
    stuck: Cell<bool>,
}

struct Dev(Rc<Regs>);

impl Bus for Dev {
    fn read(&self, addr: usize) -> u32 {
        self.0.words.borrow()[addr / 4]
    }

    fn write(&self, addr: usize, value: u32) {
        match (addr, value) {
            (0x064, v) => self.0.log.borrow_mut().push(Event::Ack(v)),
            (0x050, v) => self.0.log.borrow_mut().push(Event::Kick(v)),
            (0x070, 0) => self.0.log.borrow_mut().push(Event::Reset),
            _ => {}
        }
        if (addr, value) == (0x070, 0) && self.0.stuck.get() {
            return;
        }
        self.0.words.borrow_mut()[addr / 4] = value;
    }
}

type Late = Box<dyn FnOnce()>;

/// Host memory that records the driver's loads of the used indices (the queue memory only)
/// and can let the device complete something at the n-th load of the receive queue's.
struct Spy {
    mem: HostMem,
    log: Option<Log>,
    rx_loads: Cell<u32>,
    late: RefCell<Option<(u32, Late)>>,
}

impl Spy {
    fn new(len: usize, log: Option<Log>) -> Rc<Self> {
        Rc::new(Self {
            mem: HostMem::new(len),
            log,
            rx_loads: Cell::new(0),
            late: RefCell::new(None),
        })
    }
}

impl SharedMem for Spy {
    fn len(&self) -> usize {
        self.mem.len()
    }
    fn load32(&self, at: usize) -> u32 {
        let Some(log) = self.log.as_ref() else { return self.mem.load32(at) };
        let queue = match at {
            a if a == USED_AT => RX,
            a if a == QUEUE_BYTES + USED_AT => TX,
            _ => return self.mem.load32(at),
        };
        if queue == RX {
            self.rx_loads.set(self.rx_loads.get() + 1);
            let due = self.late.borrow().as_ref().is_some_and(|(n, _)| *n == self.rx_loads.get());
            if due {
                if let Some((_, complete)) = self.late.borrow_mut().take() {
                    complete();
                }
            }
        }
        let word = self.mem.load32(at);
        log.borrow_mut().push(Event::UsedIdx { queue, idx: (word >> 16) as u16 });
        word
    }
    fn store32(&self, at: usize, v: u32) {
        self.mem.store32(at, v)
    }
    fn swap32(&self, at: usize, v: u32) -> u32 {
        self.mem.swap32(at, v)
    }
    fn load64(&self, at: usize) -> u64 {
        self.mem.load64(at)
    }
    fn store64(&self, at: usize, v: u64) {
        self.mem.store64(at, v)
    }
    fn read(&self, at: usize, out: &mut [u8]) {
        self.mem.read(at, out)
    }
    fn write(&self, at: usize, src: &[u8]) {
        self.mem.write(at, src)
    }
}

/// What the device side of the test touches: the raw memories, never through the spy's log.
#[derive(Clone)]
struct Wires {
    queues: Rc<Spy>,
    shared: Rc<Spy>,
}

impl Wires {
    /// The descriptor the driver made available as the `n`-th of `queue`: (id, addr, len, flags).
    fn avail(&self, queue: usize, n: usize) -> (u32, u64, u32, u16) {
        let base = queue * QUEUE_BYTES;
        let mut id = [0u8; 2];
        self.queues.mem.read(base + AVAIL_AT + 4 + 2 * (n % 64), &mut id);
        let id = u16::from_le_bytes(id);
        let mut desc = [0u8; 16];
        self.queues.mem.read(base + 16 * usize::from(id), &mut desc);
        (
            id.into(),
            u64::from_le_bytes(desc[0..8].try_into().unwrap()),
            u32::from_le_bytes(desc[8..12].try_into().unwrap()),
            u16::from_le_bytes(desc[12..14].try_into().unwrap()),
        )
    }

    fn avail_idx(&self, queue: usize) -> u16 {
        (self.queues.mem.load32(queue * QUEUE_BYTES + AVAIL_AT) >> 16) as u16
    }

    /// Writes one used element of `queue` and moves its used index to `count`.
    fn returns(&self, queue: usize, count: u16, id: u32, len: u32) {
        let at = queue * QUEUE_BYTES + USED_AT + 4 + 8 * (usize::from(count.wrapping_sub(1)) % 64);
        self.queues.mem.store32(at, id);
        self.queues.mem.store32(at + 4, len);
        self.queues.mem.store32(queue * QUEUE_BYTES + USED_AT, u32::from(count) << 16);
    }

    /// The device receives `frame` into the `n`-th available receive buffer and returns it as
    /// its `count`-th used element.
    fn receives(&self, n: usize, count: u16, frame: &[u8], num_buffers: u16) {
        let (id, addr, len, flags) = self.avail(RX, n);
        assert_eq!(flags, 2, "a receive buffer is writable for the device");
        assert!(HDR + frame.len() <= len as usize);
        let at = (addr - OBJECT_BUS) as usize;
        let mut hdr = [0u8; HDR];
        hdr[10..12].copy_from_slice(&num_buffers.to_le_bytes());
        self.shared.mem.write(at, &hdr);
        self.shared.mem.write(at + HDR, frame);
        self.returns(RX, count, id, (HDR + frame.len()) as u32);
    }
}

struct Rig {
    regs: Rc<Regs>,
    log: Log,
    wires: Wires,
    net: Net<Dev, Rc<Spy>>,
    stack: StackSide<Rc<Spy>>,
}

impl Rig {
    fn interrupt(&self) {
        self.regs.words.borrow_mut()[0x060 / 4] = 1;
    }

    fn events(&self) -> Vec<Event> {
        self.log.borrow().clone()
    }
}

const MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];

fn regs(log: Log) -> Rc<Regs> {
    let mut words = [0u32; 0x200 / 4];
    // Magic (word 0) and version (word 1).
    words[0] = 0x7472_6976;
    words[1] = 2;
    words[0x008 / 4] = 1;
    // One word answers both feature selectors: low = MAC | MRG_RXBUF, high bit0 = VERSION_1.
    words[0x010 / 4] = (1 << 5) | (1 << 15) | 1;
    words[0x034 / 4] = 256;
    words[0x100 / 4] = u32::from_le_bytes([MAC[0], MAC[1], MAC[2], MAC[3]]);
    words[0x104 / 4] = u32::from_le_bytes([MAC[4], MAC[5], 0, 0]);
    Rc::new(Regs { words: RefCell::new(words), log, stuck: Cell::new(false) })
}

fn object_runs() -> [DmaRun; 1] {
    [DmaRun { bus: OBJECT_BUS, len: object_bytes(BUFFERS).unwrap() as u64 }]
}

fn rig() -> Rig {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let regs = regs(log.clone());
    let queues = Spy::new(QUEUES_BYTES, Some(log.clone()));
    let shared = Spy::new(object_bytes(BUFFERS).unwrap(), None);
    let (quiet, _) = Quiet::reset(Dev(regs.clone())).unwrap();
    let net = quiet.start(queues.clone(), QUEUES_BUS, shared.clone(), &object_runs()).unwrap();
    let stack = StackSide::attach(shared.clone()).unwrap();
    Rig { regs, log, wires: Wires { queues, shared }, net, stack }
}

fn frame(seed: u8, len: usize) -> Vec<u8> {
    (0..len).map(|i| seed.wrapping_add(i as u8)).collect()
}

#[test]
fn the_device_starts_with_two_queues_and_a_ring_the_stack_accepts() {
    let r = rig();
    let words = r.regs.words.borrow();
    // ACKNOWLEDGE | DRIVER | FEATURES_OK | DRIVER_OK; the transmit queue was programmed last.
    assert_eq!(words[0x070 / 4], 1 | 2 | 8 | 4);
    assert_eq!(words[0x038 / 4], 64);
    assert_eq!(words[0x080 / 4], (QUEUES_BUS + QUEUE_BYTES as u64) as u32);
    assert_eq!(words[0x090 / 4], (QUEUES_BUS + (QUEUE_BYTES + AVAIL_AT) as u64) as u32);
    assert_eq!(words[0x0a0 / 4], (QUEUES_BUS + (QUEUE_BYTES + USED_AT) as u64) as u32);
    assert_eq!(r.net.mac(), MAC);
    let geo = r.stack.geometry();
    assert_eq!(
        (geo.buf_count, geo.head_room, geo.tail_room, geo.mtu),
        (BUFFERS, HEAD_ROOM, 0, 1500)
    );
    assert_eq!(geo.mac, MAC);
    assert_eq!(r.stack.link(), LINK_UP);
    assert_eq!(r.net.stack_state(), 0);
    r.stack.set_state(STATE_ATTACHED);
    assert_eq!(r.net.stack_state(), STATE_ATTACHED);
}

/// What the driver looks at before it ends on the harness's request: the device runs on, and no
/// register was written. (After the exit there is no driver to write one.)
#[test]
fn the_crash_request_writes_no_register() {
    let r = rig();
    let (before, words) = (r.events(), *r.regs.words.borrow());
    assert!(r.net.running());
    assert_eq!((r.events(), *r.regs.words.borrow()), (before, words));
    let mut stopped = rig();
    stopped.net.close();
    assert!(!stopped.net.running());
}

#[test]
fn a_frame_each_way_stays_in_its_buffer() {
    let mut r = rig();
    r.stack.rx_fill(8).unwrap();
    let pass = r.net.pass(false).unwrap();
    assert!(pass.irq.is_none() && !pass.notify);
    assert_eq!(r.wires.avail_idx(RX), 8);
    assert_eq!(r.events().iter().filter(|e| **e == Event::Kick(0)).count(), 1);
    // The device gets the buffer from where the header ends at the head room, to its end.
    let (_, addr, len, flags) = r.wires.avail(RX, 0);
    let buffers_at = object_bytes(BUFFERS).unwrap() - usize::from(BUFFERS) * BUF_BYTES;
    let in_buffer = (addr - OBJECT_BUS) as usize - buffers_at;
    assert_eq!(in_buffer % BUF_BYTES, usize::from(HEAD_ROOM) - HDR);
    assert_eq!((len as usize, flags), (BUF_BYTES - (usize::from(HEAD_ROOM) - HDR), 2));

    let a = frame(0x10, 60);
    r.wires.receives(0, 1, &a, 1);
    r.interrupt();
    assert!(r.stack.sleep_arm().unwrap());
    let pass = r.net.pass(true).unwrap();
    assert!(pass.notify && pass.irq.is_some());
    r.stack.sleep_disarm();
    let mut out = [0u8; BUF_BYTES];
    assert_eq!(r.stack.rx_pop(&mut out).unwrap(), Some(60));
    assert_eq!(&out[..60], &a[..]);
    assert_eq!(r.stack.rx_pop(&mut out).unwrap(), None);
    assert_eq!(r.net.stats().rx, 1);

    // Send: the frame the stack wrote at the head room, the header zeroed in front of it —
    // also in a buffer whose head room still holds a received header.
    let b = frame(0x80, 1514);
    assert!(r.stack.tx_send(&b).unwrap().is_some());
    let pass = r.net.pass(false).unwrap();
    assert!(pass.irq.is_none());
    assert_eq!(r.wires.avail_idx(TX), 1);
    assert_eq!(r.events().iter().filter(|e| **e == Event::Kick(1)).count(), 1);
    let (id, addr, len, flags) = r.wires.avail(TX, 0);
    assert_eq!((len as usize, flags), (HDR + 1514, 0));
    let mut sent = vec![0xEEu8; HDR + 1514];
    r.wires.shared.mem.read((addr - OBJECT_BUS) as usize, &mut sent);
    assert_eq!(&sent[..HDR], &[0u8; HDR]);
    assert_eq!(&sent[HDR..], &b[..]);
    assert_eq!(r.stack.tx_reap().unwrap(), 0);
    r.wires.returns(TX, 1, id, 0);
    r.interrupt();
    let pass = r.net.pass(true).unwrap();
    assert!(pass.irq.is_some());
    assert_eq!(r.stack.tx_reap().unwrap(), 1);
    let stats = r.net.stats();
    assert_eq!((stats.rx, stats.tx, stats.bad), (1, 1, 0));
    assert_eq!((r.stack.bad(), r.stack.errors()), (0, 0));
    assert_eq!((r.wires.queues.mem.refused(), r.wires.shared.mem.refused()), (0, 0));
}

#[test]
fn the_interrupt_is_completed_only_after_the_used_rings_are_drained() {
    let mut r = rig();
    r.stack.rx_fill(8).unwrap();
    let _ = r.net.pass(false).unwrap();
    r.log.borrow_mut().clear();
    r.wires.queues.rx_loads.set(0);

    // One frame is there when the line fires; a second completes while the driver drains
    // (at its second load of the receive queue's used index).
    let (a, b) = (frame(1, 64), frame(2, 128));
    r.wires.receives(0, 1, &a, 1);
    let (wires, late) = (r.wires.clone(), b.clone());
    *r.wires.queues.late.borrow_mut() = Some((2, Box::new(move || wires.receives(1, 2, &late, 1))));
    r.interrupt();
    let pass = r.net.pass(true).unwrap();

    let events = r.events();
    // The device is acknowledged before the first look at a used ring ...
    assert_eq!(events.first(), Some(&Event::Ack(1)));
    assert_eq!(events.iter().filter(|e| matches!(e, Event::Ack(_))).count(), 1);
    // ... the receive ring is read until a load finds nothing new (1 new, 1 new, none) ...
    let loads = |queue: usize| -> Vec<u16> {
        events
            .iter()
            .filter_map(|e| match e {
                Event::UsedIdx { queue: q, idx } if *q == queue => Some(*idx),
                _ => None,
            })
            .collect()
    };
    assert_eq!(loads(RX), vec![1, 2, 2]);
    // ... and the transmit ring too: the last load of each saw exactly what was consumed.
    assert_eq!(loads(TX), vec![0]);
    // Only now does the pass hand out the line's completion — and both frames are with the
    // stack, the late one included.
    assert!(pass.irq.is_some());
    let mut out = [0u8; BUF_BYTES];
    assert_eq!(r.stack.rx_pop(&mut out).unwrap(), Some(64));
    assert_eq!(&out[..64], &a[..]);
    assert_eq!(r.stack.rx_pop(&mut out).unwrap(), Some(128));
    assert_eq!(&out[..128], &b[..]);

    // A pass that is not the line's (the ring's doorbell) drains too, but carries no
    // completion and acknowledges nothing.
    r.log.borrow_mut().clear();
    r.wires.receives(2, 3, &a, 1);
    let pass = r.net.pass(false).unwrap();
    assert!(pass.irq.is_none());
    assert!(!r.events().iter().any(|e| matches!(e, Event::Ack(_))));
    assert_eq!(r.stack.rx_pop(&mut out).unwrap(), Some(64));
}

#[test]
fn the_backlog_holds_what_the_queues_cannot_and_the_driver_parks_on_empty_rings() {
    let mut r = rig();
    r.stack.rx_fill(100).unwrap();
    let _ = r.net.pass(false).unwrap();
    // 64 at the device, 36 wait; the ring is drained, so the driver may park.
    assert_eq!(r.wires.avail_idx(RX), 64);
    assert_eq!(r.net.sleep_arm(), Ok(true));
    // Armed: the stack's next publish asks for a notify, and the driver does not park on it.
    assert!(r.stack.tx_send(&frame(3, 60)).unwrap().unwrap());
    let _ = r.net.pass(false).unwrap();
    assert_eq!(r.net.sleep_arm(), Ok(true));
    // A returned descriptor is refilled from the backlog in the same pass.
    r.wires.receives(0, 1, &frame(4, 60), 1);
    r.interrupt();
    let _ = r.net.pass(true).unwrap();
    assert_eq!(r.wires.avail_idx(RX), 65);
    assert_eq!(r.net.stats().drop_nobuf, 0);
}

#[test]
fn a_receive_that_leaves_the_device_without_a_buffer_is_counted() {
    let mut r = rig();
    r.stack.rx_fill(1).unwrap();
    let _ = r.net.pass(false).unwrap();
    r.wires.receives(0, 1, &frame(5, 60), 1);
    r.interrupt();
    let _ = r.net.pass(true).unwrap();
    assert_eq!(r.net.stats().drop_nobuf, 1);
}

#[test]
fn test_reject_a_received_length_the_device_could_not_have_written() {
    let mut r = rig();
    r.stack.rx_fill(8).unwrap();
    let _ = r.net.pass(false).unwrap();
    let lent = r.wires.avail(RX, 0).2;
    // More than the buffer; less than a header; a header and less than an Ethernet header.
    for (n, len) in [(0usize, lent + 1), (1, 5), (2, (HDR + 13) as u32)] {
        let id = r.wires.avail(RX, n).0;
        r.wires.returns(RX, n as u16 + 1, id, len);
    }
    // A frame the device spread over two buffers.
    r.wires.receives(3, 4, &frame(6, 60), 2);
    r.interrupt();
    let pass = r.net.pass(true).unwrap();
    assert!(pass.irq.is_some());
    // No frame reaches the stack; every buffer comes back flagged, none is lost.
    let mut out = [0u8; BUF_BYTES];
    assert_eq!(r.stack.rx_pop(&mut out).unwrap(), None);
    assert_eq!((r.stack.errors(), r.stack.bad()), (4, 0));
    assert_eq!(r.stack.free_buffers(), usize::from(BUFFERS) - 4);
    let stats = r.net.stats();
    assert_eq!((stats.rx, stats.bad), (0, 4));
    // The largest length the device may report is a frame.
    r.wires.returns(RX, 5, r.wires.avail(RX, 4).0, lent);
    let (_, addr, _, _) = r.wires.avail(RX, 4);
    r.wires.shared.mem.write((addr - OBJECT_BUS) as usize + 10, &1u16.to_le_bytes());
    let _ = r.net.pass(false).unwrap();
    assert_eq!(r.stack.rx_pop(&mut out).unwrap(), Some(lent as usize - HDR));
}

#[test]
fn test_reject_a_used_index_beyond_what_the_device_holds_closes_the_device() {
    let mut r = rig();
    r.stack.rx_fill(2).unwrap();
    let _ = r.net.pass(false).unwrap();
    r.wires.returns(RX, 3, 0, 100);
    r.interrupt();
    r.log.borrow_mut().clear();
    assert_eq!(r.net.pass(true).err(), Some(Fault::UsedIndex));
    assert!(r.net.closed());
    // Reset, the link down for the stack, and the line is never completed again.
    assert!(r.events().contains(&Event::Reset));
    assert_eq!(r.regs.words.borrow()[0x070 / 4], 0);
    assert_eq!(r.stack.link(), 0);
    let pass = r.net.pass(true).unwrap();
    assert!(pass.irq.is_none() && !pass.notify);
    assert_eq!(r.net.sleep_arm(), Ok(true));
    let mut out = [0u8; BUF_BYTES];
    assert_eq!(r.stack.rx_pop(&mut out).unwrap(), None);
}

fn start_with(patch: impl FnOnce(&mut [u32; 0x200 / 4]), object: usize) -> Option<StartError> {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let regs = regs(log);
    patch(&mut regs.words.borrow_mut());
    let queues = Spy::new(QUEUES_BYTES, None);
    let shared = Spy::new(object, None);
    let quiet = match Quiet::reset(Dev(regs)) {
        Ok((quiet, _)) => quiet,
        Err(refused) => return Some(refused),
    };
    quiet.start(queues, QUEUES_BUS, shared, &object_runs()).err()
}

/// RFC-0134: a driver before this one left the card running on its memory. The card is told no
/// new address while its reset is not complete, nor by the reset itself: the claim stands
/// between the two steps.
#[test]
fn test_start_names_nothing_before_the_reset_completed() {
    const LEFT: u32 = 0x1234_5000;
    // Every register that takes an address, or makes the device look at one.
    const ADDRESSES: [usize; 7] = [0x040, 0x080, 0x084, 0x090, 0x094, 0x0a0, 0x0a4];
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let regs = regs(log.clone());
    regs.words.borrow_mut()[0x070 / 4] = 1 | 2 | 8 | 4;
    for at in ADDRESSES {
        regs.words.borrow_mut()[at / 4] = LEFT;
    }
    let untold = |regs: &Regs| ADDRESSES.iter().all(|at| regs.words.borrow()[at / 4] == LEFT);

    regs.stuck.set(true);
    let refused = Quiet::reset(Dev(regs.clone())).err();
    assert_eq!(refused, Some(StartError::Virtio(VirtioError::ResetIncomplete)));
    assert!(untold(&regs));

    regs.stuck.set(false);
    let (quiet, zero) = Quiet::reset(Dev(regs.clone())).unwrap();
    assert_eq!(zero.found(), 1 | 2 | 8 | 4, "the card was running when this driver came");
    assert!(untold(&regs));
    assert_eq!(*log.borrow(), [Event::Reset, Event::Reset], "no kick, no acknowledge");

    let queues = Spy::new(QUEUES_BYTES, None);
    let shared = Spy::new(object_bytes(BUFFERS).unwrap(), None);
    quiet.start(queues, QUEUES_BUS, shared, &object_runs()).unwrap();
    assert_eq!(regs.words.borrow()[0x080 / 4], (QUEUES_BUS + QUEUE_BYTES as u64) as u32);
}

#[test]
fn test_reject_a_device_that_cannot_be_this_drivers() {
    let object = object_bytes(BUFFERS).unwrap();
    assert_eq!(start_with(|_| {}, object), None);
    assert_eq!(
        start_with(|w| w[0x008 / 4] = 2, object),
        Some(StartError::Virtio(VirtioError::WrongDeviceId))
    );
    assert_eq!(start_with(|w| w[0] = 0, object), Some(StartError::Virtio(VirtioError::BadMagic)));
    // No MAC feature: the driver invents no address.
    assert_eq!(start_with(|w| w[0x010 / 4] = (1 << 15) | 1, object), Some(StartError::NoMac));
    // A queue smaller than the driver's 64.
    assert_eq!(
        start_with(|w| w[0x034 / 4] = 32, object),
        Some(StartError::Virtio(VirtioError::Unsupported))
    );
    // A shared object one page short of the device ring.
    assert_eq!(start_with(|_| {}, object - 4096), Some(StartError::Ring(RingError::Range)));
}
