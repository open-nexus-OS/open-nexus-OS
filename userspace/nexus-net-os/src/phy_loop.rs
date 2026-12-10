// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: `lo`, the loopback interface's device (RFC-0105 §2 "Loopback = a second interface,
//! not a second mechanism"): medium-ip, MTU 4096, a fixed pool of frames. A frame the library
//! writes on TX is the very buffer it reads on RX — handed over in place (the buffer moves, its
//! bytes do not), so a stream over `lo` costs the library's copies and nothing of ours.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/through.rs` (the TCP echo over `lo`)
//!
//! INVARIANTS: every frame buffer is in exactly one place — the free pool, the queue, or one
//! token's hands; the pool never grows (a TX with no free frame drops the frame, counted).
//! The lists are borrowed only between calls, never across the library's closure. Bounded:
//! at most [`LO_PER_ROUND`] frames per poll round.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use smoltcp::phy::{self, Device, DeviceCapabilities, Medium};
use smoltcp::time::Instant;

/// `lo`'s MTU (an IP packet, no link header).
pub const LO_MTU: usize = 4096;
/// Frames in `lo`'s pool.
pub const LO_FRAMES: usize = 32;
/// Frames `lo` yields to the library in one poll round.
pub const LO_PER_ROUND: u32 = 32;

#[derive(Default)]
struct Lists {
    free: Vec<Box<[u8]>>,
    queue: VecDeque<(Box<[u8]>, usize)>,
}

/// The loopback device.
pub struct PhyLoop {
    lists: RefCell<Lists>,
    rx_left: Cell<u32>,
    frames: Cell<u64>,
    dropped: Cell<u32>,
}

impl Default for PhyLoop {
    fn default() -> Self {
        Self::new()
    }
}

impl PhyLoop {
    /// A device with its whole pool free.
    pub fn new() -> Self {
        let free = (0..LO_FRAMES).map(|_| vec![0u8; LO_MTU].into_boxed_slice()).collect();
        Self {
            lists: RefCell::new(Lists { free, queue: VecDeque::new() }),
            rx_left: Cell::new(LO_PER_ROUND),
            frames: Cell::new(0),
            dropped: Cell::new(0),
        }
    }

    /// A new poll round: the RX budget refills.
    pub fn begin_round(&self) {
        self.rx_left.set(LO_PER_ROUND);
    }

    /// Frames written and not yet read (a turn must run again while this is not 0).
    pub fn pending(&self) -> usize {
        self.lists.try_borrow().map_or(0, |l| l.queue.len())
    }

    /// Frames carried, and frames dropped for want of a free frame.
    pub fn counters(&self) -> (u64, u32) {
        (self.frames.get(), self.dropped.get())
    }

    fn give_back(&self, buf: Box<[u8]>) {
        match self.lists.try_borrow_mut() {
            Ok(mut l) => l.free.push(buf),
            // Unreachable (never borrowed across a closure); the pool shrinks, counted.
            Err(_) => self.dropped.set(self.dropped.get().saturating_add(1)),
        }
    }
}

impl Device for PhyLoop {
    type RxToken<'a> = Rx<'a>;
    type TxToken<'a> = Tx<'a>;

    fn receive(&mut self, _: Instant) -> Option<(Rx<'_>, Tx<'_>)> {
        if self.rx_left.get() == 0 {
            return None;
        }
        let frame = self.lists.try_borrow_mut().ok()?.queue.pop_front()?;
        self.rx_left.set(self.rx_left.get() - 1);
        Some((Rx { phy: self, frame: Some(frame) }, Tx { phy: self }))
    }

    fn transmit(&mut self, _: Instant) -> Option<Tx<'_>> {
        let free = self.lists.try_borrow().is_ok_and(|l| !l.free.is_empty());
        free.then_some(Tx { phy: self })
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ip;
        caps.max_transmission_unit = LO_MTU;
        caps
    }
}

/// A queued frame, back to the pool when consumed or dropped.
pub struct Rx<'a> {
    phy: &'a PhyLoop,
    frame: Option<(Box<[u8]>, usize)>,
}

impl Drop for Rx<'_> {
    fn drop(&mut self) {
        if let Some((buf, _)) = self.frame.take() {
            self.phy.give_back(buf);
        }
    }
}

impl phy::RxToken for Rx<'_> {
    fn consume<R, F: FnOnce(&[u8]) -> R>(mut self, f: F) -> R {
        let Some((buf, len)) = self.frame.take() else { return f(&[]) };
        let r = f(buf.get(..len).unwrap_or(&[]));
        self.phy.give_back(buf);
        r
    }
}

/// The right to send one frame on `lo`.
pub struct Tx<'a> {
    phy: &'a PhyLoop,
}

impl phy::TxToken for Tx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let phy = self.phy;
        let buf = if len <= LO_MTU {
            phy.lists.try_borrow_mut().ok().and_then(|mut l| l.free.pop())
        } else {
            None
        };
        let Some(mut buf) = buf else {
            phy.dropped.set(phy.dropped.get().saturating_add(1));
            return f(&mut vec![0u8; len]);
        };
        let r = f(&mut buf[..len]);
        match phy.lists.try_borrow_mut() {
            Ok(mut l) => {
                l.queue.push_back((buf, len));
                phy.frames.set(phy.frames.get() + 1);
            }
            Err(_) => phy.dropped.set(phy.dropped.get().saturating_add(1)),
        }
        r
    }
}
