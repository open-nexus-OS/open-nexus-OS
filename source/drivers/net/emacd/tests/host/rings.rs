// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The descriptor rings against the model: `netring::StackSide` on one end, the DMA engine on
//! the other, a non-coherent cache between the driver and memory. [`Traffic`] keeps the books
//! every suite closes on: each frame the stack queued is on the wire once and in order, each
//! frame from the wire reaches the stack once and in order or is counted (lost by the device
//! for want of a descriptor, dropped by the driver for its error), each buffer comes back
//! once, and the device is never left parked at a descriptor it owns.

use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};

use emacd::desc::{self, MIN_WIRE_FRAME};
use emacd::rings::{DescRing, Drops, RingsError, RING_BYTES, RING_DESCS};
use nexus_abi::SharedMem;
use nexus_driverkit::netring::hops::{FrameSum, Hop, Hops, HOP_WINDOW};
use nexus_driverkit::netring::BUF_BYTES;

use super::model::cache::{ring_memory, Cache};
use super::model::dma::{Arrival, Dma};
use super::model::{Chaos, Layout, Machine, Rig, Rng, BUFFERS};

/// Buffers the stack keeps lent for receive: the receive ring.
const RX_TARGET: u32 = 1024;
const QUIET: Chaos = Chaos { evict: 0, device: 0, preempt: 0 };
/// Evictions on 3 % of the accesses, the device running on at 5 %, a preemption before 18 %
/// of the cleans.
const ROUGH: Chaos = Chaos { evict: 2000, device: 3000, preempt: 12000 };
const SEEDS: [u64; 8] = [1, 2, 3, 5, 8, 13, 21, 34];

/// Frame `seq` of `len` bytes: its number, then bytes that differ per frame and per cache line.
fn frame(seq: u32, len: usize) -> Vec<u8> {
    let mut f = vec![0u8; len];
    for (line, chunk) in f.chunks_mut(64).enumerate() {
        chunk.fill((seq as u8).wrapping_mul(31).wrapping_add(line as u8));
    }
    f[..4].copy_from_slice(&seq.to_le_bytes());
    f
}

struct Traffic {
    rig: Rig,
    rng: Rng,
    /// Frames the stack queued that the wire has not shown yet, as they must appear there.
    queued: VecDeque<Vec<u8>>,
    /// Frames from the wire not accounted for yet (`true`: the MAC sees an error on it).
    arrived: VecDeque<(Vec<u8>, bool)>,
    tx_seq: u32,
    rx_seq: u32,
    tx_sent: u64,
    tx_back: u64,
    tx_batches: u64,
    rx_got: u64,
    rx_lost: u64,
    rx_bad: u64,
}

impl Traffic {
    fn new(seed: u64, chaos: Chaos) -> Self {
        Traffic {
            rig: Rig::new(Layout::new(seed, chaos)).expect("the rig"),
            rng: Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1),
            queued: VecDeque::new(),
            arrived: VecDeque::new(),
            tx_seq: 0,
            rx_seq: 0,
            tx_sent: 0,
            tx_back: 0,
            tx_batches: 0,
            rx_got: 0,
            rx_lost: 0,
            rx_bad: 0,
        }
    }

    fn dma<R>(&self, f: impl FnOnce(&mut Dma, &mut Cache) -> R) -> R {
        let mut m = self.rig.m.borrow_mut();
        let Machine { dma, cache, .. } = &mut *m;
        f(dma.as_mut().expect("a started device"), cache)
    }

    /// Short frames (padded on the wire) as often as the whole range.
    fn size(&mut self) -> usize {
        let span = if self.rng.below(2) == 0 { 67 } else { 1501 };
        14 + self.rng.below(span) as usize
    }

    /// The stack queues up to `n` frames (fewer when it has no buffer left).
    fn send(&mut self, n: u64) {
        for _ in 0..n {
            let mut f = frame(self.tx_seq, self.size());
            if self.rig.stack.tx_send(&f).expect("a frame the ring takes").is_none() {
                break;
            }
            self.tx_seq += 1;
            f.resize(f.len().max(MIN_WIRE_FRAME), 0);
            self.queued.push_back(f);
        }
    }

    /// `n` frames arrive on the wire, about one in 64 with a CRC error when `errors`.
    fn arrive(&mut self, n: u64, errors: bool) {
        for _ in 0..n {
            let f = frame(self.rx_seq, self.size());
            let error = errors && self.rng.below(64) == 0;
            self.rx_seq += 1;
            self.arrived.push_back((f.clone(), error));
            self.dma(|d, _| d.incoming.push_back(Arrival { frame: f, error }));
        }
    }

    /// One pass of the driver as the service loop runs it, and the stack's turn behind it.
    fn pass(&mut self) {
        let _ = self.rig.rings.reap_tx().expect("reap_tx");
        if self.rig.rings.reap_rx().expect("reap_rx").poll_demand {
            self.dma(|d, _| d.poll_rx());
        }
        let tx = self.rig.rings.submit_tx(true).expect("submit_tx");
        if tx.poll_demand {
            self.dma(|d, _| d.poll_tx());
        }
        self.tx_batches += u64::from(tx.batches);
        assert_eq!(tx.unsent, 0);
        // Frames wait only behind frames in flight: their completion interrupt is the wake.
        assert!(self.rig.rings.tx_waiting() == 0 || self.rig.rings.tx_in_flight() > 0);
        self.stack();
        if self.rig.rings.arm_rx().expect("arm_rx") {
            self.dma(|d, _| d.poll_rx());
        }
        // Parked at a descriptor of its own, the device was never told: a lost poll demand.
        assert!(!self.dma(|d, c| d.tx_stalled(c)), "transmit stalled");
        assert!(!self.dma(|d, c| d.rx_stalled(c)), "receive stalled");
    }

    /// The stack takes its buffers and frames back and lends for receive again.
    fn stack(&mut self) {
        self.tx_back += u64::from(self.rig.stack.tx_reap().expect("tx_reap"));
        let mut buf = [0u8; BUF_BYTES];
        while let Some(len) = self.rig.stack.rx_pop(&mut buf).expect("rx_pop") {
            self.account(Some(&buf[..len]));
            self.rx_got += 1;
        }
        let _ = self.rig.stack.rx_fill(RX_TARGET).expect("rx_fill");
    }

    /// Closes the books on the arrived frames up to `got` (`None`: all of them): a frame the
    /// stack was not handed was lost by the device, in its order, or carried an error.
    fn account(&mut self, got: Option<&[u8]>) {
        loop {
            let Some((want, error)) = self.arrived.pop_front() else {
                assert!(got.is_none(), "the stack was handed a frame nobody sent, or one twice");
                return;
            };
            if got == Some(&want[..]) && !error {
                return;
            }
            let lost =
                self.dma(|d, _| d.missed.front() == Some(&want) && d.missed.pop_front().is_some());
            assert!(lost || error, "a frame vanished or came out of order");
            *(if lost { &mut self.rx_lost } else { &mut self.rx_bad }) += 1;
        }
    }

    /// The wire shows the stack's frames once each, in order, padded.
    fn wire(&mut self) {
        while let Some(f) = self.dma(|d, _| d.wire.pop_front()) {
            let want = self.queued.pop_front();
            assert!(want.as_ref() == Some(&f), "a frame went out twice, out of order or changed");
            self.tx_sent += 1;
        }
    }

    fn round(&mut self, tx: u64, rx: u64, device: u64, drive: bool, errors: bool) {
        self.send(tx);
        self.arrive(rx, errors);
        self.rig.m.borrow_mut().device(device);
        if drive {
            self.pass();
        }
        self.wire();
    }

    /// Runs the machine dry (bounded), closes the books, and proves it still moves.
    fn settle(&mut self) {
        let mut quiet = 0;
        for _ in 0..256 {
            self.round(0, 0, 4096, true, false);
            let busy = self.dma(|d, _| !d.incoming.is_empty()) || !self.queued.is_empty();
            quiet = if busy || self.tx_back != u64::from(self.tx_seq) { 0 } else { quiet + 1 };
            if quiet == 3 {
                break;
            }
        }
        assert_eq!(quiet, 3, "the machine did not come to rest");
        self.account(None);
        let (tx, rx) = (u64::from(self.tx_seq), u64::from(self.rx_seq));
        assert_eq!((self.tx_sent, self.tx_back), (tx, tx), "every frame out, every buffer back");
        assert_eq!(self.rx_got + self.rx_lost + self.rx_bad, rx, "every arrival accounted for");
        let (missed, written, irqs) = self.dma(|d, _| (d.missed.len(), d.rx_frames, d.tx_irqs));
        assert_eq!((missed, written), (0, self.rx_got + self.rx_bad));
        assert_eq!(irqs, self.tx_batches, "one completion interrupt per batch");
        let rings = &self.rig.rings;
        assert_eq!(rings.drops(), Drops { rx_error: self.rx_bad, ..Drops::default() });
        assert_eq!((rings.tx_in_flight(), rings.tx_waiting(), rings.ring().bad()), (0, 0, 0));
        assert!(rings.rx_armed() + 3 >= RING_DESCS, "a receive buffer went missing");
        let stack = &self.rig.stack;
        assert_eq!((stack.bad(), stack.errors()), (0, 0), "a buffer came back twice or unsent");
        assert_eq!(stack.free_buffers(), usize::from(BUFFERS) - RX_TARGET as usize);
        let before = (self.tx_sent, self.rx_got);
        self.round(1, 1, 0, true, false);
        self.round(0, 0, 8, true, false);
        assert_eq!((self.tx_sent, self.rx_got), (before.0 + 1, before.1 + 1), "it still moves");
    }

    fn evictions(&self) -> u64 {
        self.rig.m.borrow().cache.evictions
    }
}

#[test]
fn frames_go_out_once_and_in_order_under_a_non_coherent_cache() {
    let mut t = Traffic::new(41, ROUGH);
    while t.tx_seq < 6000 {
        let (burst, device) = (t.rng.below(40), t.rng.below(40));
        t.round(burst, 0, device, true, false);
    }
    t.settle();
    assert!(t.evictions() > 0 && t.tx_batches < 6000, "evictions happened, frames were batched");
}

#[test]
fn frames_come_in_once_and_in_order_under_a_non_coherent_cache() {
    let mut t = Traffic::new(42, ROUGH);
    t.pass();
    while t.rx_seq < 6000 {
        let (burst, device) = (t.rng.below(40), t.rng.below(60));
        t.round(0, burst, device, true, true);
    }
    t.settle();
    assert_eq!((t.evictions() > 0, t.rx_bad > 0, t.rx_lost), (true, true, 0));
    // A frame too long for one buffer spans two descriptors: dropped whole, counted per
    // descriptor, and both buffers are armed again (the books of the next frames close).
    t.dma(|d, _| d.incoming.push_back(Arrival { frame: frame(7, 1600), error: false }));
    t.rig.m.borrow_mut().device(1);
    let reap = t.rig.rings.reap_rx().expect("reap_rx");
    assert_eq!((reap.frames, reap.dropped), (0, 2));
    assert_eq!(t.rig.rings.drops().rx_spanning, 2);
    for _ in 0..8 {
        t.round(0, 1, 4, true, false);
    }
    t.round(0, 0, 4, true, false);
    assert_eq!(t.rx_got + t.rx_bad, u64::from(t.rx_seq));
}

/// The chain's frame sums (the board's question 2026-12-15: do both sides of the ring see the
/// same bytes?): under a non-coherent cache with evictions, the driver's sum of every frame in
/// the window is the sum of the bytes the stack wrote (transmit) and of the bytes the device
/// wrote (receive, read after the flush) — and nothing past the window is read for a sum.
#[test]
fn the_driver_sums_the_bytes_the_stack_wrote_and_the_device_wrote() {
    let mut t = Traffic::new(43, ROUGH);
    let mut hops = Hops::default();
    hops.open();
    t.rig.rings.open_sums(&hops);
    t.pass();
    let (mut sent, mut got) = (Vec::new(), Vec::new());
    for seq in 0..HOP_WINDOW as u32 + 4 {
        let f = frame(1000 + seq, 60 + (seq as usize * 37) % 1400);
        assert!(t.rig.stack.tx_send(&f).expect("tx_send").is_some());
        sent.push(FrameSum::of(&f));
        let r = frame(2000 + seq, 64 + (seq as usize * 53) % 1400);
        got.push(FrameSum::of(&r));
        t.arrived.push_back((r.clone(), false));
        t.dma(|d, _| d.incoming.push_back(Arrival { frame: r, error: false }));
        t.rig.m.borrow_mut().device(64);
        t.pass();
        let _ = t.dma(|d, _| d.wire.drain(..).count());
    }
    for (i, (tx, rx)) in sent.iter().zip(&got).enumerate() {
        let n = i as u64 + 1;
        let want = (n <= HOP_WINDOW).then_some((*tx, *rx));
        let have = t.rig.rings.frame_sum(Hop::Tx(n)).zip(t.rig.rings.frame_sum(Hop::Rx(n)));
        assert_eq!(have, want, "frame {n}");
    }
    assert!(t.evictions() > 0, "the cache evicted while the sums were read");
}

/// Random frame sizes and batch sizes, a slow wire (the transmit ring fills), a starved driver
/// (the receive ring overruns), evictions and preemptions between a store and its clean.
fn block_discipline(seed: u64, frames: u32) {
    let mut t = Traffic::new(seed, ROUGH);
    let (mut mode, mut rounds) = (0, 0u32);
    while t.tx_seq + t.rx_seq < frames {
        if rounds.is_multiple_of(64) {
            mode = t.rng.below(8);
        }
        rounds += 1;
        let (mut tx, mut rx, mut device) = (t.rng.below(10), t.rng.below(10), t.rng.below(24));
        let mut drive = true;
        match mode {
            0 => (tx, rx) = (t.rng.below(120), t.rng.below(120)),
            1 => (tx, device) = (t.rng.below(40), t.rng.below(2)),
            2 => (rx, device, drive) = (t.rng.below(60), t.rng.below(100), t.rng.below(16) == 0),
            _ => {}
        }
        t.round(tx, rx, device, drive, true);
    }
    t.settle();
    assert!(t.evictions() > 0 && t.rx_lost > 0 && t.rx_bad > 0, "seed {seed}: nothing rough");
}

#[test]
fn the_block_discipline_holds_on_eight_seeds() {
    for seed in SEEDS {
        block_discipline(seed, 100_000);
    }
}

#[test]
fn test_reject_write_to_block_in_flight() {
    let m = Machine::new(1, QUIET);
    let mut ring = DescRing::new(ring_memory(&m, 0x5811_0000, RING_BYTES)).expect("a ring");
    let words = desc::tx(0x6000_0000, 60, true, false).expect("a descriptor");
    ring.write(0, &[words]).expect("the block is the CPU's");
    // Descriptor 0 is the device's in memory now: descriptor 1 shares its cache line.
    let memory = m.borrow().cache.regions[0].dram.clone();
    assert!(!ring.block_free(1));
    match catch_unwind(AssertUnwindSafe(|| ring.write(1, &[words]))) {
        Err(_) => {} // a debug build asserts
        Ok(refused) => assert_eq!(refused, Err(RingsError::BlockInFlight)),
    }
    assert_eq!(ring.read(1), desc::idle(false), "nothing was stored");
    assert_eq!(m.borrow().cache.regions[0].dram, memory, "nothing reached memory");
    // The device returns the descriptor: the block is the CPU's again.
    m.borrow_mut().cache.dev_write(0x5811_0000, &0u32.to_le_bytes());
    ring.write(1, &[words]).expect("the block is free");
    assert!(desc::device_owned(&ring.read(1)) && !ring.block_free(0));
}

#[test]
fn test_reject_rx_completion_of_unarmed_descriptor() {
    let mut t = Traffic::new(3, QUIET);
    let _ = t.rig.stack.rx_fill(4).expect("rx_fill");
    assert!(t.rig.rings.arm_rx().expect("arm_rx"), "a device without descriptors is told");
    assert_eq!(t.rig.rings.rx_armed(), 4);
    t.dma(|d, _| d.poll_rx());
    t.arrive(4, false);
    t.rig.m.borrow_mut().device(4);
    // The device goes wrong: it marks descriptor 4 — never armed — as a returned frame.
    t.dma(|d, c| d.forge_rx_return(c, 4, 100));
    let reap = t.rig.rings.reap_rx().expect("reap_rx");
    assert_eq!((reap.frames, reap.dropped, t.rig.rings.rx_armed()), (4, 0, 0));
    let mut buf = [0u8; BUF_BYTES];
    for _ in 0..4 {
        let len = t.rig.stack.rx_pop(&mut buf).expect("rx_pop").expect("a frame");
        t.account(Some(&buf[..len]));
    }
    assert_eq!(t.rig.stack.rx_pop(&mut buf), Ok(None), "the forged descriptor delivers nothing");
    // Nor later: arming its block overwrites the forged word, and a reap reads only what the
    // driver armed and the device has returned since.
    let _ = t.rig.stack.rx_fill(4).expect("rx_fill");
    assert!(t.rig.rings.arm_rx().expect("arm_rx"));
    assert_eq!(t.rig.rings.reap_rx().expect("reap_rx").frames, 0);
    assert_eq!((t.rig.stack.rx_pop(&mut buf), t.rig.stack.bad()), (Ok(None), 0));
}

#[test]
fn test_reject_short_frame_padding_leaks_old_bytes() {
    let mut t = Traffic::new(4, QUIET);
    // Every buffer holds old bytes (0xa5) behind what the stack writes now.
    let mut old = [0u8; 64];
    t.rig.mem.read(t.rig.buffers_at + 20, &mut old);
    assert_eq!(old, [0xa5; 64]);
    for len in [14, 20, 59, 60, 61] {
        assert!(t.rig.stack.tx_send(&frame(len as u32, len)).expect("tx_send").is_some());
    }
    let tx = t.rig.rings.submit_tx(true).expect("submit_tx");
    assert_eq!((tx.frames, tx.batches, tx.poll_demand), (5, 1, true));
    t.dma(|d, _| d.poll_tx());
    t.rig.m.borrow_mut().device(8);
    for len in [14usize, 20, 59, 60, 61] {
        let sent = t.dma(|d, _| d.wire.pop_front()).expect("a frame on the wire");
        assert_eq!(sent.len(), len.max(MIN_WIRE_FRAME));
        assert_eq!(sent[..len], frame(len as u32, len)[..]);
        assert!(sent[len..].iter().all(|b| *b == 0), "a byte the stack did not write went out");
    }
}

#[test]
fn test_reject_ring_overrun_keeps_order() {
    let mut t = Traffic::new(5, QUIET);
    t.pass();
    assert_eq!(t.rig.rings.rx_armed(), RING_DESCS);
    // 30 frames more than the ring holds while the driver does not run.
    t.arrive(RING_DESCS as u64 + 30, false);
    t.rig.m.borrow_mut().device(4096);
    assert_eq!(t.dma(|d, _| d.missed.len()), 30, "the device drops and counts");
    let reap = t.rig.rings.reap_rx().expect("reap_rx");
    assert_eq!((reap.frames as usize, reap.dropped), (RING_DESCS, 0));
    assert!(!reap.poll_demand && t.rig.rings.rx_starved(), "nothing to arm with yet");
    t.stack();
    assert_eq!((t.rx_got, t.arrived.len()), (RING_DESCS as u64, 30), "in order, none twice");
    // The stack lent again: the ring is armed for a device that had run out, so it is told.
    assert!(t.rig.rings.arm_rx().expect("arm_rx"), "the poll demand is owed");
    t.arrive(1, false);
    t.rig.m.borrow_mut().device(1);
    assert_eq!(t.dma(|d, _| d.missed.len()), 31, "receive stands until the poll demand");
    t.dma(|d, _| d.poll_rx());
    t.arrive(5, false);
    t.round(0, 0, 8, true, false);
    assert_eq!((t.rx_got, t.rx_lost), (RING_DESCS as u64 + 5, 31), "order kept past the gap");
    t.settle();
}

#[test]
fn a_device_that_ran_dry_behind_the_reap_gets_its_poll_demand() {
    let mut t = Traffic::new(8, QUIET);
    let _ = t.rig.stack.rx_fill(8).expect("rx_fill");
    assert!(t.rig.rings.arm_rx().expect("arm_rx"));
    t.dma(|d, _| d.poll_rx());
    t.arrive(4, false);
    t.rig.m.borrow_mut().device(4);
    let reap = t.rig.rings.reap_rx().expect("reap_rx");
    assert_eq!((reap.frames, reap.poll_demand, t.rig.rings.rx_armed()), (4, false, 4));
    t.stack();
    // The driver still counts four descriptors as armed. The device fills them and loses a
    // fifth frame before the buffers the stack lent meanwhile are armed.
    t.arrive(5, false);
    t.rig.m.borrow_mut().device(5);
    assert_eq!(t.dma(|d, _| d.missed.len()), 1);
    assert!(t.rig.rings.arm_rx().expect("arm_rx"), "it stands at the first new descriptor");
    t.dma(|d, _| d.poll_rx());
    t.arrive(1, false);
    t.round(0, 0, 4, true, false);
    assert_eq!((t.rx_got, t.rx_lost), (9, 1));
}

#[test]
fn test_reject_run_beyond_32_bit() {
    let at = |change: fn(&mut Layout)| {
        let mut layout = Layout::new(6, QUIET);
        change(&mut layout);
        Rig::new(layout).err()
    };
    assert_eq!(at(|l| l.tx_bus = 1 << 32), Some(RingsError::Reach));
    assert_eq!(at(|l| l.rx_bus = (1 << 32) + 0x4000), Some(RingsError::Reach));
    // The device ring object's second run ends above 2^32; its first does not.
    assert_eq!(at(|l| l.buf_bus = 0xffb0_0000), Some(RingsError::Reach));
    // A ring whose last byte is the last one below 2^32 is reachable.
    assert_eq!(at(|l| l.tx_bus = (1 << 32) - RING_BYTES as u64), None);
    assert_eq!(at(|l| l.rx_bus = 0x5811_4040), Some(RingsError::RingMemory), "not aligned");
}

#[test]
fn test_reject_tx_on_link_down() {
    let mut t = Traffic::new(7, QUIET);
    t.send(5);
    let tx = t.rig.rings.submit_tx(false).expect("submit_tx");
    assert_eq!((tx.frames, tx.batches, tx.unsent, tx.poll_demand), (0, 0, 5, false));
    assert_eq!((t.rig.stack.tx_reap(), t.rig.stack.errors()), (Ok(5), 5), "back at once, unsent");
    // Frames that wait behind a block in flight go back too; the one in flight is the device's.
    t.queued.clear();
    t.send(1);
    assert_eq!(t.rig.rings.submit_tx(true).expect("submit_tx").frames, 1);
    t.send(2);
    assert_eq!(t.rig.rings.submit_tx(true).expect("submit_tx").frames, 0);
    assert_eq!((t.rig.rings.tx_waiting(), t.rig.rings.tx_in_flight()), (2, 1));
    let tx = t.rig.rings.submit_tx(false).expect("submit_tx");
    assert_eq!((tx.unsent, t.rig.rings.tx_waiting(), t.rig.rings.tx_in_flight()), (2, 0, 1));
    assert_eq!(t.rig.rings.drops().tx_unsent, 7);
    t.dma(|d, _| d.poll_tx());
    t.rig.m.borrow_mut().device(8);
    assert_eq!(t.dma(|d, _| d.wire.len()), 1, "nothing was queued for the dead link");
    assert_eq!(t.rig.rings.reap_tx().expect("reap_tx").frames, 1);
    assert_eq!((t.rig.stack.tx_reap(), t.rig.stack.errors()), (Ok(3), 7));
}
