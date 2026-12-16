// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The MAC's statistics block as the measurement lines read it: index + start bit, the start
//! bit clears, high and low half — and a block that never completes reads `BUSY`, bounded.

use std::cell::{Cell, RefCell};

use emacd::counters::{read, BUSY, BUSY_READS, RX_COUNTERS, TX_COUNTERS};
use nexus_hal::Bus;

/// A statistics block whose counter `i` of the transmit side holds `0x1_0000 * i + 7` and of
/// the receive side `i + 100`; the start bit clears after `delay` reads of the control word.
struct Block {
    delay: u32,
    reads: Cell<u32>,
    control: RefCell<[u32; 2]>,
    longest: Cell<u32>,
}

impl Block {
    fn new(delay: u32) -> Self {
        Block { delay, reads: Cell::new(0), control: RefCell::new([0; 2]), longest: Cell::new(0) }
    }
    fn side(addr: usize) -> Option<(usize, usize)> {
        match addr {
            0x1b4..=0x1bc => Some((0, addr - 0x1b4)),
            0x1a8..=0x1b0 => Some((1, addr - 0x1a8)),
            _ => None,
        }
    }
    fn value(side: usize, index: u32) -> u32 {
        if side == 0 {
            0x1_0000 * index + 7
        } else {
            index + 100
        }
    }
}

impl Bus for Block {
    fn read(&self, addr: usize) -> u32 {
        match Self::side(addr) {
            Some((side, 0)) => {
                let r = self.reads.get() + 1;
                self.reads.set(r);
                self.longest.set(self.longest.get().max(r));
                let c = self.control.borrow()[side];
                if r > self.delay {
                    c & !(1 << 15)
                } else {
                    c
                }
            }
            Some((side, 4)) => Self::value(side, self.control.borrow()[side] & 0x1f) >> 16,
            Some((side, 8)) => Self::value(side, self.control.borrow()[side] & 0x1f) & 0xffff,
            _ => match addr {
                0x024 => 3,
                0x028 => 1,
                _ => 0,
            },
        }
    }
    fn write(&self, addr: usize, value: u32) {
        if let Some((side, 0)) = Self::side(addr) {
            self.control.borrow_mut()[side] = value;
            self.reads.set(0);
        }
    }
}

#[test]
fn counters_are_read_in_hardware_order_as_two_halves() {
    let b = Block::new(2);
    let c = read(&b);
    for i in 0..TX_COUNTERS {
        assert_eq!(c.tx[i], 0x1_0000 * i as u32 + 7, "tx {i}");
    }
    for i in 0..RX_COUNTERS {
        assert_eq!(c.rx[i], i as u32 + 100, "rx {i}");
    }
    assert_eq!((c.missed, c.stop_flush), (3, 1));
}

#[test]
fn test_reject_a_counter_read_that_never_completes() {
    let b = Block::new(u32::MAX);
    let c = read(&b);
    assert!(c.tx.iter().chain(c.rx.iter()).all(|&v| v == BUSY), "never a guessed value");
    assert_eq!(b.longest.get(), BUSY_READS, "bounded per counter");
}
