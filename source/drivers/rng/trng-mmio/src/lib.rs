// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the SoC's true random number generator as a SOURCE of rngd's pipeline (ADR-0108:
//! source → health → conditioner → generator). From the fact sheet (two-hands rule) and the
//! measured idle window: the block is seeded (a value written to it — not entropy, counted as
//! none), the generator enabled, and each word read after a flush of the output FIFO and the
//! data-valid bit. A step machine over a register `Bus`: each step does one short register
//! access and asks for the next one after a delay on rngd's `Device` deadline — nothing waits
//! inside a handler. A run yields `WORDS_PER_RUN` words, then the generator is re-enabled. The
//! first word after every enable is discarded (it may be one latched before this process asked);
//! an equal consecutive word is discarded and re-read once, two in a row fail the source. A wait
//! past `READY_POLLS` fails the source. Words are returned, never formatted or logged here.
//! OWNERS: @runtime @security
//! STATUS: Experimental (TASK-0194 P1)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/trng.rs (`test_reject_trng_*` against a model of the block)

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

use nexus_hal::Bus;

/// The output FIFO control word: bit 30 flushes it.
pub const SQU_CONTROL: usize = 0x44;
/// Generator control and status.
pub const CONTROL: usize = 0xc0;
/// One random word per read.
pub const DATA: usize = 0xc4;
/// The seed written before seeding (the model treats it as seed only).
pub const SEED: usize = 0xc8;

pub const SQU_FLUSH: u32 = 1 << 30;
pub const CONTROL_ENABLE: u32 = 1 << 0;
pub const CONTROL_SEEDING: u32 = 1 << 1;
pub const CONTROL_SEED_VALID: u32 = 1 << 30;
pub const CONTROL_DATA_VALID: u32 = 1 << 31;

/// Words per run (16 bytes), then the generator is re-enabled.
pub const WORDS_PER_RUN: u32 = 4;
/// The delay between two polls of a valid bit (the stock rate is a word per ~68 us).
pub const POLL_NS: u64 = 50_000;
/// Polls of a valid bit before the source fails (100 ms, the reference's bound).
pub const READY_POLLS: u32 = 2_000;
/// The claimed min-entropy per byte until a raw-sample measurement says otherwise (ADR-0108).
pub const CLAIMED_BITS_PER_BYTE: u32 = 4;

/// Why the source failed (named once by rngd; never with a byte).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// A valid bit never came within `READY_POLLS`.
    NeverReady,
    /// Two equal consecutive words in a row.
    Stuck,
}

/// What the caller does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Call `step` again after `ns`.
    Wait { ns: u64 },
    /// One raw word, for the health tests. Call `step` again (at once) for the next.
    Word(u32),
    /// The source failed; it stays failed.
    Failed(Failure),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Off,
    Seeding {
        polls: u32,
    },
    /// Enabled: the next word is the run's first and is discarded.
    Flush {
        discard: bool,
    },
    Data {
        polls: u32,
        discard: bool,
    },
    Failed(Failure),
}

/// The TRNG block.
#[derive(Debug)]
pub struct Trng {
    state: State,
    run: u32,
    last: Option<u32>,
    repeats: u32,
}

impl Default for Trng {
    fn default() -> Self {
        Self::new()
    }
}

impl Trng {
    pub const fn new() -> Self {
        Trng { state: State::Off, run: 0, last: None, repeats: 0 }
    }

    /// Seed the block with `seed` (a clock value is fine: it is not counted as entropy) and
    /// start seeding.
    pub fn start<B: Bus>(&mut self, bus: &B, seed: u32) -> Step {
        bus.write(CONTROL, 0);
        bus.write(SQU_CONTROL, SQU_FLUSH);
        bus.write(SEED, seed);
        bus.write(CONTROL, CONTROL_SEEDING);
        self.state = State::Seeding { polls: 0 };
        Step::Wait { ns: POLL_NS }
    }

    /// Advance by one step.
    pub fn step<B: Bus>(&mut self, bus: &B) -> Step {
        match self.state {
            State::Off => Step::Wait { ns: POLL_NS },
            State::Failed(f) => Step::Failed(f),
            State::Seeding { polls } => {
                if bus.read(CONTROL) & CONTROL_SEED_VALID != 0 {
                    self.enable(bus)
                } else {
                    self.poll_again(State::Seeding { polls: polls + 1 }, polls)
                }
            }
            State::Flush { discard } => {
                bus.write(SQU_CONTROL, SQU_FLUSH);
                self.state = State::Data { polls: 0, discard };
                Step::Wait { ns: POLL_NS }
            }
            State::Data { polls, discard } => {
                if bus.read(CONTROL) & CONTROL_DATA_VALID == 0 {
                    return self.poll_again(State::Data { polls: polls + 1, discard }, polls);
                }
                let word = bus.read(DATA);
                if discard {
                    self.state = State::Flush { discard: false };
                    return Step::Wait { ns: 0 };
                }
                self.word(bus, word)
            }
        }
    }

    /// Stop the generator (flush, clear every control bit).
    pub fn stop<B: Bus>(&mut self, bus: &B) {
        bus.write(SQU_CONTROL, SQU_FLUSH);
        bus.write(CONTROL, 0);
        if !matches!(self.state, State::Failed(_)) {
            self.state = State::Off;
        }
    }

    /// `true` once the source has failed (it never recovers before a restart of rngd).
    pub const fn failed(&self) -> bool {
        matches!(self.state, State::Failed(_))
    }

    fn enable<B: Bus>(&mut self, bus: &B) -> Step {
        bus.write(CONTROL, CONTROL_SEEDING | CONTROL_ENABLE);
        self.run = 0;
        self.state = State::Flush { discard: true };
        Step::Wait { ns: POLL_NS }
    }

    fn word<B: Bus>(&mut self, bus: &B, word: u32) -> Step {
        if self.last == Some(word) {
            self.repeats += 1;
            if self.repeats >= 2 {
                return self.fail(bus, Failure::Stuck);
            }
            self.state = State::Flush { discard: false };
            return Step::Wait { ns: 0 };
        }
        self.repeats = 0;
        self.last = Some(word);
        self.run += 1;
        if self.run >= WORDS_PER_RUN {
            bus.write(CONTROL, CONTROL_SEEDING);
            let _ = self.enable(bus);
        } else {
            self.state = State::Flush { discard: false };
        }
        Step::Word(word)
    }

    fn poll_again(&mut self, next: State, polls: u32) -> Step {
        if polls + 1 >= READY_POLLS {
            self.state = State::Failed(Failure::NeverReady);
            return Step::Failed(Failure::NeverReady);
        }
        self.state = next;
        Step::Wait { ns: POLL_NS }
    }

    fn fail<B: Bus>(&mut self, bus: &B, f: Failure) -> Step {
        bus.write(SQU_CONTROL, SQU_FLUSH);
        bus.write(CONTROL, 0);
        self.state = State::Failed(f);
        Step::Failed(f)
    }
}
