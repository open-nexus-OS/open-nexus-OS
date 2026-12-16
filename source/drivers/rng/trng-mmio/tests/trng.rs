// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the TRNG source against a model of the block from the fact sheet: seed-valid and
//! data-valid come after a few polls, the data word changes after each flush, a stale word sits
//! in the data register before start. Rejects: a stuck output, a block that never becomes ready,
//! the stale latched word.
//! OWNERS: @runtime @security

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use nexus_hal::Bus;
use trng_mmio::*;

const STALE: u32 = 0x6aeb_5bef;

struct Block {
    regs: RefCell<HashMap<usize, u32>>,
    polls_to_valid: u32,
    polls: Cell<u32>,
    x: Cell<u64>,
    /// Every word the same.
    stuck: bool,
    /// Valid bits never set.
    dead: bool,
}

impl Block {
    fn new() -> Self {
        let b = Block {
            regs: RefCell::new(HashMap::new()),
            polls_to_valid: 2,
            polls: Cell::new(0),
            x: Cell::new(0x9e37_79b9_7f4a_7c15),
            stuck: false,
            dead: false,
        };
        b.regs.borrow_mut().insert(DATA, STALE);
        b
    }

    fn next(&self) -> u32 {
        if self.stuck {
            return 0x1234_5678;
        }
        let mut x = self.x.get();
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.x.set(x);
        (x >> 16) as u32
    }

    fn word(&self, a: usize) -> u32 {
        self.regs.borrow().get(&a).copied().unwrap_or(0)
    }
}

impl Bus for Block {
    fn read(&self, addr: usize) -> u32 {
        if addr == CONTROL && !self.dead {
            let n = self.polls.get() + 1;
            self.polls.set(n);
            let mut c = self.word(CONTROL);
            if n >= self.polls_to_valid {
                if c & CONTROL_SEEDING != 0 {
                    c |= CONTROL_SEED_VALID;
                }
                if c & CONTROL_ENABLE != 0 {
                    c |= CONTROL_DATA_VALID;
                }
            }
            return c;
        }
        self.word(addr)
    }

    fn write(&self, addr: usize, value: u32) {
        if addr == SQU_CONTROL && value & SQU_FLUSH != 0 {
            self.polls.set(0);
            let fresh = self.next();
            self.regs.borrow_mut().insert(DATA, fresh);
            return;
        }
        self.regs.borrow_mut().insert(addr, value);
        if addr == CONTROL {
            self.polls.set(0);
        }
    }
}

/// Run until `n` words came out or the source failed; returns the words and the failure.
fn take(t: &mut Trng, b: &Block, n: usize) -> (Vec<u32>, Option<Failure>) {
    let mut words = Vec::new();
    let mut step = t.start(b, 0xdead_beef);
    for _ in 0..100_000 {
        match step {
            Step::Word(w) => {
                words.push(w);
                if words.len() == n {
                    return (words, None);
                }
            }
            Step::Failed(f) => return (words, Some(f)),
            Step::Wait { .. } => {}
        }
        step = t.step(b);
    }
    panic!("the source never finished");
}

#[test]
fn the_source_delivers_requested_words_across_runs() {
    let b = Block::new();
    let mut t = Trng::new();
    let (words, failed) = take(&mut t, &b, 64);
    assert_eq!((words.len(), failed), (64, None));
    assert!(words.windows(2).all(|w| w[0] != w[1]), "no consecutive repeat passes");
    // The seed went to its register; it is not among the words (not entropy).
    assert_eq!(b.word(SEED), 0xdead_beef);
    assert!(!words.contains(&0xdead_beef));
}

#[test]
fn test_reject_trng_stale_latched_word() {
    let b = Block::new();
    let mut t = Trng::new();
    let (words, _) = take(&mut t, &b, 32);
    assert!(!words.contains(&STALE), "the word latched before start never comes out");
}

/// A constant output: the first repeat is discarded and re-read, the second fails the source —
/// one word out at most, and the source stays failed.
#[test]
fn test_reject_trng_stuck_output() {
    let mut b = Block::new();
    b.stuck = true;
    let mut t = Trng::new();
    let (words, failed) = take(&mut t, &b, 8);
    assert_eq!(failed, Some(Failure::Stuck));
    assert!(words.len() <= 1, "{}", words.len());
    assert!(t.failed());
    assert_eq!(t.step(&b), Step::Failed(Failure::Stuck));
    assert_eq!(b.word(CONTROL), 0, "the generator is stopped");
}

/// A block whose valid bits never come: the source fails after the bounded number of polls,
/// with no word out.
#[test]
fn test_reject_trng_never_ready() {
    let mut b = Block::new();
    b.dead = true;
    let mut t = Trng::new();
    let mut step = t.start(&b, 1);
    let mut polls = 0;
    while let Step::Wait { .. } = step {
        polls += 1;
        step = t.step(&b);
    }
    assert_eq!(step, Step::Failed(Failure::NeverReady));
    assert_eq!(polls, READY_POLLS);
}

#[test]
fn stop_clears_the_generator_and_a_restart_works() {
    let b = Block::new();
    let mut t = Trng::new();
    let _ = take(&mut t, &b, 4);
    t.stop(&b);
    assert_eq!(b.word(CONTROL), 0);
    assert_eq!(take(&mut t, &b, 4).0.len(), 4);
}
