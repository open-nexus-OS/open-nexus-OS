// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: a net driver's hops of the `net-lease` chain (`tools/nx/chains/net-lease.txt`,
//! checked by `scripts/check-net-lease-chain.sh`): which frames a pass resolved, numbered as
//! the stack numbers them — the `n`th frame the stack handed the ring is the `n`th the driver
//! resolves (sent, or given back unsent), the `n`th frame the driver completes is the `n`th
//! the stack reads. The driver formats and prints; this only counts, in a window of
//! [`HOP_WINDOW`] frames per direction opened at bind and at every link up, so a hop line is
//! bounded and a lease's frames after a flap are in it.
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P2)
//! API_STABILITY: Internal
//! TEST_COVERAGE: the unit tests below (the window, a jump past it, no hop before `open`)
//!
//! The frame sum ([`FrameSum`], FNV-1a over the frame's bytes) is the one function both sides
//! of the ring compute: the stack over the frame it wrote or read, the driver over the bytes
//! it hands the device or got from it ([`Sums`], the frames of the open window by number). Two
//! sums of one frame that differ name the hop where the bytes changed — no hypothesis needed.
//!
//! INVARIANTS:
//! - A frame number is reported at most once, in increasing order per direction.
//! - At most [`HOP_WINDOW`] hops per direction per `open`, whatever the totals jump by.
//! - [`Sums`] holds at most [`HOP_WINDOW`] sums per direction, allocated at the first record;
//!   a sum is returned only for the number it was recorded with.

use alloc::vec::Vec;

/// Frames per direction reported after each `open`.
pub const HOP_WINDOW: u64 = 64;

/// FNV-1a over a frame's bytes, fed in pieces (a driver reads its buffer in chunks).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameSum(u32);

impl Default for FrameSum {
    fn default() -> Self {
        Self(0x811c_9dc5)
    }
}

impl FrameSum {
    /// Feeds the next bytes of the frame.
    pub fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u32::from(b)).wrapping_mul(0x0100_0193);
        }
    }

    /// The sum of everything fed.
    pub fn value(self) -> u32 {
        self.0
    }

    /// The sum of one whole frame.
    pub fn of(bytes: &[u8]) -> u32 {
        let mut s = Self::default();
        s.feed(bytes);
        s.value()
    }
}

/// The driver's sums of the frames in the window [`Hops`] opened, by frame number.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sums {
    tx_until: u64,
    rx_until: u64,
    tx: Vec<(u64, u32)>,
    rx: Vec<(u64, u32)>,
}

impl Sums {
    /// Takes the window `hops` just opened.
    pub fn open(&mut self, hops: &Hops) {
        (self.tx_until, self.rx_until) = (hops.tx_until, hops.rx_until);
    }

    /// Whether frame `hop` lies in the window (only then is its sum worth computing).
    pub fn wants(&self, hop: Hop) -> bool {
        let (n, until) = match hop {
            Hop::Tx(n) => (n, self.tx_until),
            Hop::Rx(n) => (n, self.rx_until),
        };
        n <= until && n.saturating_add(HOP_WINDOW) > until
    }

    /// Records frame `hop`'s sum (ignored outside the window).
    pub fn record(&mut self, hop: Hop, sum: u32) {
        if !self.wants(hop) {
            return;
        }
        let (n, held) = match hop {
            Hop::Tx(n) => (n, &mut self.tx),
            Hop::Rx(n) => (n, &mut self.rx),
        };
        if held.is_empty() {
            held.resize(HOP_WINDOW as usize, (0, 0));
        }
        held[(n % HOP_WINDOW) as usize] = (n, sum);
    }

    /// Frame `hop`'s sum, if it was recorded and not overwritten.
    pub fn get(&self, hop: Hop) -> Option<u32> {
        let (n, held) = match hop {
            Hop::Tx(n) => (n, &self.tx),
            Hop::Rx(n) => (n, &self.rx),
        };
        let &(at, sum) = held.get((n % HOP_WINDOW) as usize)?;
        (at == n && n != 0).then_some(sum)
    }
}

/// One frame resolved by the driver, numbered from 1 since the device ring was made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hop {
    /// The `n`th frame the stack handed the ring left the driver (sent or given back unsent).
    Tx(u64),
    /// The `n`th received frame was completed to the stack.
    Rx(u64),
}

/// The driver's counts as last reported and the open window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hops {
    tx: u64,
    rx: u64,
    tx_until: u64,
    rx_until: u64,
}

impl Hops {
    /// Opens a window: the next [`HOP_WINDOW`] frames of each direction are reported.
    pub fn open(&mut self) {
        self.tx_until = self.tx.saturating_add(HOP_WINDOW);
        self.rx_until = self.rx.saturating_add(HOP_WINDOW);
    }

    /// The totals after a pass — `tx` frames resolved, `rx` frames completed — and `hop` for
    /// every frame counted since the last call that lies in the window, in order.
    pub fn advance(&mut self, tx: u64, rx: u64, mut hop: impl FnMut(Hop)) {
        for n in self.tx.saturating_add(1)..=tx.min(self.tx_until) {
            hop(Hop::Tx(n));
        }
        self.tx = self.tx.max(tx);
        for n in self.rx.saturating_add(1)..=rx.min(self.rx_until) {
            hop(Hop::Rx(n));
        }
        self.rx = self.rx.max(rx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn run(h: &mut Hops, tx: u64, rx: u64) -> Vec<Hop> {
        let mut out = Vec::new();
        h.advance(tx, rx, |hop| out.push(hop));
        out
    }

    #[test]
    fn nothing_before_a_window_is_opened() {
        let mut h = Hops::default();
        assert!(run(&mut h, 3, 2).is_empty());
        h.open();
        assert_eq!(run(&mut h, 4, 2), [Hop::Tx(4)]);
    }

    #[test]
    fn every_frame_once_in_order() {
        let mut h = Hops::default();
        h.open();
        assert_eq!(run(&mut h, 2, 1), [Hop::Tx(1), Hop::Tx(2), Hop::Rx(1)]);
        assert!(run(&mut h, 2, 1).is_empty());
        assert_eq!(run(&mut h, 2, 3), [Hop::Rx(2), Hop::Rx(3)]);
    }

    #[test]
    fn test_reject_a_jump_past_the_window() {
        let mut h = Hops::default();
        h.open();
        let hops = run(&mut h, 10_000, 0);
        assert_eq!(hops.len() as u64, HOP_WINDOW);
        assert_eq!(hops.last(), Some(&Hop::Tx(HOP_WINDOW)));
        assert!(run(&mut h, 10_001, 0).is_empty());
        // A link up opens the next window after what was counted.
        h.open();
        assert_eq!(run(&mut h, 10_002, 0), [Hop::Tx(10_002)]);
    }

    #[test]
    fn a_frame_sum_fed_in_pieces_is_the_whole_frames() {
        let frame: Vec<u8> = (0..1514u32).map(|i| (i * 7) as u8).collect();
        let mut s = FrameSum::default();
        for chunk in frame.chunks(64) {
            s.feed(chunk);
        }
        assert_eq!(s.value(), FrameSum::of(&frame));
        assert_ne!(FrameSum::of(&frame[..1513]), FrameSum::of(&frame));
        assert_eq!(FrameSum::of(b""), 0x811c_9dc5, "FNV-1a's offset basis");
        assert_eq!(FrameSum::of(b"a"), 0xe40c_292c, "FNV-1a of one byte");
    }

    #[test]
    fn sums_hold_the_open_window_by_number() {
        let (mut h, mut s) = (Hops::default(), Sums::default());
        s.record(Hop::Tx(1), 7);
        assert_eq!(s.get(Hop::Tx(1)), None, "nothing before a window is opened");
        h.open();
        s.open(&h);
        s.record(Hop::Tx(1), 7);
        s.record(Hop::Rx(2), 9);
        assert_eq!((s.get(Hop::Tx(1)), s.get(Hop::Rx(2))), (Some(7), Some(9)));
        assert_eq!(s.get(Hop::Rx(1)), None);
        assert_eq!(s.get(Hop::Tx(1 + HOP_WINDOW)), None, "a slot answers only its own number");
    }

    #[test]
    fn test_reject_a_sum_outside_the_window() {
        let (mut h, mut s) = (Hops::default(), Sums::default());
        h.open();
        s.open(&h);
        assert!(!s.wants(Hop::Tx(HOP_WINDOW + 1)));
        s.record(Hop::Tx(HOP_WINDOW + 1), 5);
        assert_eq!(s.get(Hop::Tx(1)), None, "the out-of-window record took no slot");
        assert_eq!(s.get(Hop::Tx(HOP_WINDOW + 1)), None);
        assert!(!s.wants(Hop::Tx(0)), "frame numbers start at 1");
    }
}
