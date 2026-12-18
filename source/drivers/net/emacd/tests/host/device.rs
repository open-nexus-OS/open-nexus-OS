// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The device against the model MAC: the reset-first start on a device a previous owner left
//! running, the pass rule on a level and an edge line, a status bit that never clears, the link
//! edges and their generation, and the idle gate (RFC-0105 §1). [`World`] is the service loop:
//! it delivers the line, the stack's doorbell and the `Device` deadline exactly as the handlers
//! would record them, runs passes until the device parks, and lets the engine and the stack run
//! between passes.

use std::rc::Rc;

use emacd::device::{
    link_word, Device, Fault, Pass, Stats, Wake, MAX_ROUNDS, RESET_CHECKS, RESET_HOLD_NS,
    STUCK_PASSES,
};
use emacd::phy::SILENCE_NS;
use emacd::regs::{
    address_words, Speed, DMA_CONFIG, DMA_CONFIG_SOFT_RESET, DMA_CONTROL, DMA_CONTROL_TX_RUN,
    DMA_IRQ_ENABLE, DMA_STATUS, IRQ_ENABLED, IRQ_RX_DONE, IRQ_RX_STOPPED, IRQ_RX_UNAVAILABLE,
    MAC_ADDRESS_CONTROL, MAC_ADDRESS_FILTER1, MAC_TX_CONTROL, MAC_TX_ENABLE, MDIO_CONTROL,
    MULTICAST_HASH, RX_POLL_DEMAND, RX_RING_BASE, TX_POLL_DEMAND, TX_RING_BASE,
};
use nexus_driverkit::netring::{StackSide, BUF_BYTES};

use super::model::cache::{BufCache, BufMem, RingCache, RingMem};
use super::model::mac::{Access, Line, Mac, MacBus};
use super::model::{Chaos, Layout, Model, ModelPhy, Rig};

/// The group filter's tests over the same [`World`].
#[path = "filter.rs"]
mod filter;

type Dev = Device<MacBus, RingMem, RingCache, BufMem, BufCache>;

/// A locally administered address of the tests.
const MAC: [u8; 6] = [0x02, 0x4e, 0x58, 0x00, 0x00, 0x01];
/// Buffers the stack keeps lent for receive.
const RX_LENT: u32 = 1024;
const MS: u64 = 1_000_000;
const SEC: u64 = 1_000_000_000;

fn frame(seq: u32) -> Vec<u8> {
    let mut f = vec![seq as u8; 100];
    f[..4].copy_from_slice(&seq.to_le_bytes());
    f
}

/// A write the device acts on: a ring base, a poll demand, a run bit, the DMA configuration.
fn dma_visible(access: &Access) -> bool {
    match *access {
        Access::Write(TX_RING_BASE | RX_RING_BASE | TX_POLL_DEMAND | RX_POLL_DEMAND, _) => true,
        Access::Write(DMA_CONTROL, value) => value != 0,
        Access::Write(DMA_CONFIG, value) => value & !DMA_CONFIG_SOFT_RESET != 0,
        _ => false,
    }
}

/// The service loop, the engine and the stack around one device.
struct World {
    mac: Rc<Mac>,
    dev: Dev,
    stack: StackSide<BufMem>,
    now: u64,
    doorbell: bool,
    got: Vec<Vec<u8>>,
    passes: Vec<Pass>,
    /// The engine does not run between passes.
    paused: bool,
}

impl World {
    fn new(line: Line, reset_reads: Option<u32>) -> Self {
        let rig = Rig::new(Layout::new(7, Chaos::default())).expect("the rig");
        let Rig { m, rings, mut stack, .. } = rig;
        let mut phy = ModelPhy::board(1);
        phy.negotiate_reads = 0;
        let mac = Rc::new(Mac::new(Model::new(phy), m, line, reset_reads));
        let dev = Device::new(MacBus(mac.clone()), rings, MAC, 1);
        let doorbell = stack.rx_fill(RX_LENT).expect("the stack lends");
        World {
            mac,
            dev,
            stack,
            now: 0,
            doorbell,
            got: Vec::new(),
            passes: Vec::new(),
            paused: false,
        }
    }

    /// A world whose link came up (1000 full), begun at 0.
    fn up(line: Line) -> Self {
        let mut w = World::new(line, Some(0));
        w.dev.begin(0);
        w.run_while(|w| !w.dev.link_up(), 10 * SEC);
        assert_eq!(w.stack.link(), link_word(1, Speed::Mbit1000));
        w
    }

    fn stats(&self) -> Stats {
        self.dev.stats()
    }

    fn wire(&self) -> usize {
        self.mac.m.borrow().dma.as_ref().map_or(0, |dma| dma.wire.len())
    }

    fn wake(&mut self) -> bool {
        self.wake_with(&mut |_| {})
    }

    /// One wake if anything is pending now; passes until the device parks. `hook` runs inside
    /// the completion, before the line is unmasked.
    fn wake_with(&mut self, hook: &mut dyn FnMut(&Mac)) -> bool {
        let irq = self.mac.deliver();
        let ring = std::mem::take(&mut self.doorbell);
        let deadline = self.dev.next_deadline().is_some_and(|at| at <= self.now);
        if !(irq || ring || deadline) {
            return false;
        }
        let mut wake = Wake { irq, ring, deadline };
        for _ in 0..64 {
            let mac = self.mac.clone();
            let pass = self
                .dev
                .pass(self.now, wake, |proof| {
                    let _proof = proof;
                    hook(&mac);
                    mac.complete();
                })
                .expect("no fault");
            self.passes.push(pass);
            if !self.paused {
                self.mac.settle();
            }
            wake = Wake::default();
            if !pass.again && self.dev.sleep_arm().expect("the rings arm") {
                // The stack wakes on another hart after the driver parked (the order that
                // costs the driver a wake when it asked for one).
                self.stack_turn();
                return true;
            }
        }
        panic!("the driver never parked");
    }

    /// The stack takes what came in and what went out, and lends again.
    fn stack_turn(&mut self) {
        let mut buf = [0u8; BUF_BYTES];
        while let Some(len) = self.stack.rx_pop(&mut buf).expect("rx_pop") {
            self.got.push(buf[..len].to_vec());
        }
        self.stack.tx_reap().expect("tx_reap");
        self.doorbell |= self.stack.rx_fill(RX_LENT).expect("rx_fill");
    }

    fn send(&mut self, f: &[u8]) {
        self.doorbell |= self.stack.tx_send(f).expect("tx_send").expect("a free buffer");
    }

    fn settle(&mut self) {
        let mut turns = 0;
        while self.wake() {
            turns += 1;
            assert!(turns < 10_000, "the loop never came to rest");
        }
    }

    /// Runs the loop to `end`, from deadline to deadline.
    fn run_until(&mut self, end: u64) {
        for _ in 0..1_000_000 {
            self.settle();
            match self.dev.next_deadline().filter(|&at| at <= end) {
                Some(at) => self.now = self.now.max(at),
                None => {
                    self.now = self.now.max(end);
                    self.settle();
                    return;
                }
            }
        }
        panic!("a deadline that never moves");
    }

    /// Runs the loop from deadline to deadline while `cond` holds, at most `limit` ns on.
    fn run_while(&mut self, cond: impl Fn(&World) -> bool, limit: u64) {
        let end = self.now + limit;
        while cond(self) {
            self.settle();
            let at = self.dev.next_deadline().expect("a deadline");
            assert!(at <= end, "still waiting at the limit");
            self.now = self.now.max(at);
            self.settle();
        }
    }

    fn arrive(&mut self, seq: u32) {
        self.mac.arrive(frame(seq));
        self.settle();
    }

    fn mdio_commands(&self) -> usize {
        let log = self.mac.log();
        log.iter().filter(|a| matches!(a, Access::Write(MDIO_CONTROL, _))).count()
    }

    fn cable(&self, plugged: bool) {
        self.mac.file.phy.borrow_mut().cable = plugged;
    }
}

#[test]
fn test_start_names_nothing_before_the_reset_completed() {
    // The reset bit reads set twice more after the holds; the stack lends and queues frames
    // before and during the reset; a previous owner's engine runs on the same ring bases.
    let mut w = World::new(Line::Level, Some(2));
    assert!(w.mac.dma_running(), "the previous owner's engine runs");
    w.send(&frame(1));
    w.dev.begin(0);
    w.send(&frame(2));
    while !w.dev.running() {
        assert_eq!(w.dev.rings().rx_armed(), 0, "a receive descriptor armed during the reset");
        assert_eq!(w.dev.rings().tx_in_flight(), 0, "a frame handed over during the reset");
        assert!(!w.mac.dma_running(), "the engine runs during the reset");
        assert!(w.dev.sleep_arm().expect("arm"), "the reset parks on its deadline");
        w.now = w.dev.next_deadline().expect("a hold");
        assert!(w.wake());
    }
    assert_eq!(w.now, (2 + 2) * RESET_HOLD_NS, "two holds, then three reads one hold apart");
    let done = w.mac.reset_done().expect("the reset was observed complete");
    let log = w.mac.log();
    assert!(!log[..done].iter().any(dma_visible), "a DMA-visible write before the reset");
    assert!(log[done..].iter().any(|a| matches!(a, Access::Write(TX_RING_BASE, _))));
    assert!(w.dev.rings().rx_armed() >= 1020 && w.mac.dma_running());
    // Both frames went back unsent (the link is down), none reached the wire.
    w.settle();
    assert_eq!(w.stats().drops.tx_unsent, 2);
    assert_eq!(w.wire(), 0);
    assert!(w.passes.iter().filter(|p| p.started).count() == 1);
}

#[test]
fn test_reject_reset_that_never_completes() {
    let mut w = World::new(Line::Level, None);
    w.dev.begin(0);
    let mut fault = None;
    for _ in 0..=RESET_CHECKS {
        w.now = w.dev.next_deadline().expect("a hold");
        assert!(!w.dev.running(), "a reset bit that reads set was taken as complete");
        let wake = Wake { deadline: true, ..Wake::default() };
        if let Err(f) = w.dev.pass(w.now, wake, |_| panic!("no line to complete")) {
            fault = Some(f);
            break;
        }
    }
    assert_eq!(fault, Some(Fault::Reset));
    assert!(w.dev.closed() && w.dev.next_deadline().is_none());
    assert_eq!(w.now, (1 + RESET_CHECKS as u64) * RESET_HOLD_NS);
    let log = w.mac.log();
    assert!(!log.iter().any(dma_visible), "a DMA-visible write without a completed reset");
    let reads = log.iter().filter(|a| matches!(a, Access::Read(DMA_CONFIG, _))).count();
    assert_eq!(reads, RESET_CHECKS as usize);
    assert!(!w.mac.dma_running());
}

#[test]
fn start_reproduces_the_measured_idle_words() {
    let w = World::up(Line::Level);
    // emac0-regs-idle-a.txt (the ring bases are the model's, at the stock addresses).
    let stock = [
        (0x000, 0x0006_0020),
        (0x004, 0x0000_0003),
        (0x01c, 0x5811_0000),
        (0x020, 0x5811_4000),
        (0x100, 0x0000_0006),
        (0x104, 0x0000_0009),
        (0x108, 0x0000_0009),
        (0x10c, 0x0000_05ee),
        (0x110, 0x0000_0600),
        (0x114, 0x0000_0600),
        (0x118, 0x0000_0001),
        (0x1c0, 0x0000_01f8),
        (0x1c4, 0x0000_05ee),
        (0x1c8, 0x0000_000c),
        (0x1e4, 0x0000_0000),
    ];
    for (addr, word) in stock {
        assert_eq!(w.mac.word(addr), word, "register {addr:#x}");
    }
    // The listed difference: RX unavailable is enabled too (the poll demand follows it). The
    // receive mitigation is the stock word (`regs::RX_MITIGATION_STOCK`).
    assert_eq!(w.mac.word(DMA_IRQ_ENABLE), IRQ_ENABLED);
    assert_eq!(w.mac.word(0x02c), 0x8092_4040);
    assert_eq!(IRQ_ENABLED ^ 0xd5, IRQ_RX_UNAVAILABLE);
    let words = address_words(MAC);
    assert_eq!([w.mac.word(0x120), w.mac.word(0x124), w.mac.word(0x128)], words);
    // The second listed difference: the group filter is all ones (the stock system programs the
    // hash of its own group list there); the address control above stays filter 1 only.
    for addr in MULTICAST_HASH {
        assert_eq!(w.mac.word(addr), 0xffff, "hash word {addr:#x}");
    }
    assert_eq!(w.mac.word(MAC_ADDRESS_CONTROL), MAC_ADDRESS_FILTER1, "never promiscuous");
}

#[test]
fn test_reject_irq_status_bit_that_never_clears() {
    let mut w = World::up(Line::Level);
    let before = w.mac.log_len();
    let passes = w.passes.len();
    w.mac.stick(IRQ_RX_STOPPED);
    assert!(w.mac.line_pending());
    assert!(w.wake());
    let stuck: Vec<u32> = w.passes[passes..].iter().map(|p| p.stuck).collect();
    assert_eq!(stuck, [IRQ_RX_STOPPED], "masked in one pass, named once");
    assert_eq!(w.stats().stuck, 1);
    assert_eq!(w.mac.word(DMA_IRQ_ENABLE), IRQ_ENABLED & !IRQ_RX_STOPPED);
    let log = w.mac.log();
    let reads = log[before..].iter().filter(|a| matches!(a, Access::Read(DMA_STATUS, _))).count();
    assert!(reads <= MAX_ROUNDS as usize + 1, "{reads} status reads: spun on the bit");
    assert!(!w.mac.line_pending(), "the masked bit still asserts the line");
    // The driver goes on: a frame still comes in, the bit is not named again.
    let passes = w.passes.len();
    w.arrive(1);
    assert_eq!(w.got.len(), 1);
    assert!(w.passes[passes..].iter().all(|p| p.stuck == 0));
    assert_eq!(w.stats().stuck, 1);
}

/// A data bit is not judged by two rounds — its descriptor can trail it — but a receive-done
/// bit that never clears is still masked: after `STUCK_PASSES` passes in a row with no
/// descriptor moved, named once, never spun on beyond those passes.
#[test]
fn test_reject_receive_done_that_never_clears_after_the_passes() {
    let mut w = World::up(Line::Level);
    let passes = w.passes.len();
    w.mac.stick(IRQ_RX_DONE);
    assert!(w.wake());
    let stuck: Vec<u32> = w.passes[passes..].iter().map(|p| p.stuck).collect();
    assert_eq!(stuck.len(), STUCK_PASSES as usize, "one pass per suspect pass, then parked");
    assert_eq!(stuck.iter().filter(|s| **s != 0).count(), 1, "named once");
    assert_eq!(stuck.last(), Some(&IRQ_RX_DONE), "masked in the last pass only");
    assert_eq!(w.stats().stuck, 1);
    assert_eq!(w.mac.word(DMA_IRQ_ENABLE), IRQ_ENABLED & !IRQ_RX_DONE);
    // The line the bit raised while still enabled is delivered once more: one pass completes
    // it, and the masked bit raises it no more.
    assert!(w.wake());
    assert!(!w.mac.line_pending());
    assert_eq!(w.stats().stuck, 1);
}

/// The driver writes back only status bits it read set — at the start, in the pass and at a
/// link up — as the stock driver does (board 2026-12-16, read-only samples of the stock
/// system's status under traffic); frames keep waking it through their interrupt across a
/// cable flap.
#[test]
fn test_reject_acknowledge_of_a_bit_that_did_not_read_set() {
    let mut w = World::up(Line::Level);
    assert_eq!(w.mac.blind_writes(), 0, "the start wrote a status bit that read clear");
    w.arrive(1);
    w.cable(false);
    w.run_while(|w| w.dev.link_up(), SILENCE_NS + SEC);
    w.cable(true);
    w.run_while(|w| !w.dev.link_up(), 5 * SEC);
    let irqs = w.stats().irq;
    w.arrive(2);
    assert_eq!(w.got.len(), 2);
    assert!(w.stats().irq > irqs, "the frame came through its interrupt");
    assert_eq!(w.mac.blind_writes(), 0, "a status bit written while it read clear");
    assert_eq!(w.stats().stuck, 0, "a bit masked");
    assert_eq!(w.mac.word(DMA_IRQ_ENABLE), IRQ_ENABLED);
}

/// A mitigation word with a frame count of 0 holds receive done set (board 2026-12-16, the status
/// read after each start step), so the interrupt that wakes the driver for a frame says nothing
/// and gets masked: the driver writes the stock word, and a frame wakes it through its
/// interrupt, no bit masked.
#[test]
fn test_reject_a_mitigation_word_that_holds_receive_done() {
    let mut w = World::up(Line::Level);
    assert_eq!(w.stats().stuck, 0, "receive done held and masked");
    assert_eq!(w.mac.word(DMA_IRQ_ENABLE), IRQ_ENABLED);
    let irqs = w.stats().irq;
    w.arrive(3);
    assert_eq!(w.got.len(), 1);
    assert!(w.stats().irq > irqs, "the frame came through its interrupt");
}

/// A receive-done bit masked while it said nothing (board 2026-12-15: raised before the first
/// link up with no frame) is enabled again at the next link up, and frames wake the driver
/// through their interrupt again.
#[test]
fn a_masked_data_bit_is_enabled_again_at_the_next_link_up() {
    let mut w = World::up(Line::Level);
    w.mac.stick(IRQ_RX_DONE);
    assert!(w.wake());
    w.wake();
    assert_eq!(w.mac.word(DMA_IRQ_ENABLE), IRQ_ENABLED & !IRQ_RX_DONE);
    w.mac.unstick(IRQ_RX_DONE);
    w.cable(false);
    w.run_while(|w| w.dev.link_up(), SILENCE_NS + SEC);
    assert_eq!(w.mac.word(DMA_IRQ_ENABLE), IRQ_ENABLED & !IRQ_RX_DONE, "still masked while down");
    w.cable(true);
    w.run_while(|w| !w.dev.link_up(), 5 * SEC);
    assert_eq!(w.mac.word(DMA_IRQ_ENABLE), IRQ_ENABLED, "enabled again at the up edge");
    let irqs = w.stats().irq;
    w.arrive(7);
    assert_eq!(w.got.len(), 1);
    assert!(w.stats().irq > irqs, "the frame came through its interrupt");
    assert_eq!(w.stats().stuck, 1);
}

#[test]
fn an_event_between_the_last_read_and_the_completion_is_not_lost() {
    let mut w = World::up(Line::Edge);
    w.mac.arrive(frame(1));
    let mut once = true;
    assert!(w.wake_with(&mut |mac: &Mac| {
        if std::mem::take(&mut once) {
            // The line is still claimed: this frame's edge is lost.
            mac.arrive(frame(2));
        }
    }));
    w.settle();
    assert_eq!(w.got.len(), 2, "the frame behind the completion stayed in the ring");
    assert_eq!(&w.got[1][..4], &2u32.to_le_bytes());
    assert_eq!(w.mac.word(DMA_STATUS), 0);
    assert!(!w.mac.line_pending());
}

#[test]
fn link_down_returns_frames_unsent() {
    let mut w = World::up(Line::Level);
    // Two frames at the device when the cable goes (the engine held), then the link reads down.
    w.paused = true;
    w.send(&frame(1));
    w.send(&frame(2));
    w.settle();
    assert_eq!(w.dev.rings().tx_in_flight(), 2);
    w.cable(false);
    w.run_while(|w| w.dev.link_up(), SILENCE_NS + SEC);
    assert_eq!(w.stack.link(), 0);
    // F8: the transmitter still runs; what was at the device comes back through ownership.
    assert_eq!(w.mac.word(DMA_CONTROL) & DMA_CONTROL_TX_RUN, DMA_CONTROL_TX_RUN);
    assert_eq!(w.mac.word(MAC_TX_CONTROL) & MAC_TX_ENABLE, MAC_TX_ENABLE);
    w.paused = false;
    w.mac.settle();
    w.settle();
    assert_eq!((w.wire(), w.stats().tx), (2, 2));
    // The stack's frames on a down link go back at once, unsent; none reaches the wire.
    let errors = w.stack.errors();
    for seq in 3..6 {
        w.send(&frame(seq));
    }
    w.settle();
    assert_eq!(w.stats().drops.tx_unsent, 3);
    assert_eq!(w.stack.errors() - errors, 3);
    assert_eq!(w.wire(), 2);
    assert_eq!(w.dev.rings().tx_waiting() + w.dev.rings().tx_in_flight(), 0);
}

/// The measurement line's positions: the driver's heads are bus addresses inside its rings,
/// one descriptor further per frame reaped; the device's registers are read, never used.
#[test]
fn positions_name_the_heads_as_bus_addresses() {
    let mut w = World::up(Line::Level);
    let (tx_base, rx_base) = (w.dev.rings().tx_base(), w.dev.rings().rx_base());
    let p = w.dev.positions();
    assert_eq!((p.tx_head, p.rx_head, p.tx_flight), (tx_base, rx_base, 0));
    w.arrive(1);
    w.arrive(2);
    assert_eq!(w.got.len(), 2);
    assert_eq!(w.dev.positions().rx_head, rx_base + 2 * 16, "two frames reaped");
}

#[test]
fn the_generation_counts_every_link_up() {
    let mut w = World::up(Line::Level);
    let mut generation = 1u8;
    for _ in 0..130 {
        w.cable(false);
        w.run_while(|w| w.dev.link_up(), SILENCE_NS + SEC);
        assert_eq!(w.stack.link(), 0, "down is the word 0");
        w.cable(true);
        w.run_while(|w| !w.dev.link_up(), 5 * SEC);
        generation = (generation + 1) % 128;
        assert_eq!(w.stack.link(), link_word(generation, Speed::Mbit1000));
    }
    assert_eq!(generation, 3, "wrapped through 127 -> 0");
    // A silence read of an up link changes nothing.
    w.run_until(w.now + SILENCE_NS + MS);
    assert_eq!(w.stack.link(), link_word(3, Speed::Mbit1000));
}

#[test]
fn an_up_link_with_traffic_arms_no_deadline() {
    let mut w = World::up(Line::Level);
    let (start, deadlines, mdio) = (w.now, w.stats().deadline, w.mdio_commands());
    for k in 1..=10 {
        w.run_until(start + k * SEC);
        w.arrive(k as u32);
        assert_eq!(w.dev.next_deadline(), Some(w.now + SILENCE_NS), "the silence slides");
    }
    assert_eq!(w.got.len(), 10);
    assert_eq!(w.stats().deadline, deadlines, "a deadline ran on an up link with traffic");
    assert_eq!(w.mdio_commands(), mdio, "the PHY was read on an up link with traffic");
    // Silence: ONE status read after 3 s, the link stays up, the next read 3 s later.
    w.run_until(w.now + SILENCE_NS + MS);
    assert_eq!(w.mdio_commands(), mdio + 1);
    assert!(w.dev.link_up());
    assert!(w.dev.next_deadline().is_some_and(|at| at > w.now + SILENCE_NS - SEC));
}

fn idle_gate(line: Line) {
    let mut w = World::up(line);
    let (start, s0) = (w.now, w.stats());
    let mut seq = 0;
    for k in 1..=10 {
        w.run_until(start + k * SEC);
        seq += 1;
        w.arrive(seq);
        if k % 3 == 0 {
            w.run_until(start + k * SEC + SEC / 2);
            seq += 1;
            w.send(&frame(seq));
        }
        if k == 5 {
            for _ in 0..3 {
                seq += 1;
                w.send(&frame(seq));
            }
        }
        w.settle();
    }
    let s = w.stats();
    let d = |f: fn(&Stats) -> u64| f(&s) - f(&s0);
    assert_eq!(d(|s| s.empty), 0, "an empty wake: {s:?}");
    assert_eq!((d(|s| s.rx), d(|s| s.tx)), (10, 6));
    let (wakes, rx, batches, deadline) =
        (d(|s| s.wakes), d(|s| s.rx), d(|s| s.tx_batches), d(|s| s.deadline));
    assert!(wakes <= rx + 2 * batches + deadline, "{wakes} wakes for {rx} rx, {batches} batches");
    assert_eq!(w.wire(), 6);
}

#[test]
fn the_idle_gate_holds_on_a_level_line() {
    idle_gate(Line::Level);
}

#[test]
fn the_idle_gate_holds_on_an_edge_line() {
    idle_gate(Line::Edge);
}
