// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the source stage of rngd's pipeline (ADR-0108 §2: **source** → health →
//! conditioner → generator). A source is an in-process library of rngd, stepped without
//! waiting: each `poll` does one short device access and says what comes next — a delay on
//! rngd's `Device` deadline, raw bytes for the health stage, or a failure that stays. It names
//! the min-entropy it claims per raw byte (TRNG: 4 until a raw-sample measurement says
//! otherwise; virtio-rng: 8). `TrngSource` puts the SoC TRNG's step machine (`trng-mmio`)
//! behind it: only the words the step machine returns count — the seed it writes to the block
//! is not entropy and never reaches the pipeline. Raw bytes are returned, never formatted.
//! OWNERS: @runtime @security
//! STATUS: Experimental (TASK-0194 P1)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/pipeline.rs (TRNG model through the pipeline, never-ready, stuck)

use nexus_hal::Bus;
use trng_mmio::{Failure, Step, Trng};

/// The largest raw block one `poll` returns (virtio-rng's bounded read).
pub const RAW_BLOCK: usize = 256;

/// Why a source failed (named once by rngd; never with a byte).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceFailure {
    /// The device never signalled ready within its bound.
    NeverReady,
    /// The device repeated its output (two equal consecutive words twice in a row).
    Stuck,
    /// The device's read failed past its retry bound.
    Read,
}

impl SourceFailure {
    /// The name in rngd's failure line.
    pub const fn name(self) -> &'static str {
        match self {
            SourceFailure::NeverReady => "never-ready",
            SourceFailure::Stuck => "stuck",
            SourceFailure::Read => "read",
        }
    }
}

/// What one `poll` produced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pull {
    /// Poll again after `ns`.
    Wait { ns: u64 },
    /// `n` raw bytes were written to the front of the block (1..=`RAW_BLOCK`).
    Raw(usize),
    /// The source failed; it stays failed.
    Failed(SourceFailure),
}

/// An entropy source of rngd.
pub trait Source {
    /// Claimed min-entropy per raw byte (1..=8).
    fn claimed_bits_per_byte(&self) -> u32;
    /// One non-blocking step; raw bytes land at the front of `out`.
    fn poll(&mut self, out: &mut [u8; RAW_BLOCK]) -> Pull;
    /// Nothing is wanted for a while: the device may stop. The next `poll` starts it again.
    fn pause(&mut self) {}
}

/// The SoC TRNG as a source: the step machine over the block's registers.
#[derive(Debug)]
pub struct TrngSource<B: Bus> {
    trng: Trng,
    bus: B,
    seed: u32,
    running: bool,
}

impl<B: Bus> TrngSource<B> {
    /// The block behind `bus`; `seed` is written to it at each start (a clock value is fine —
    /// it is not entropy and is counted as none).
    pub const fn new(bus: B, seed: u32) -> Self {
        TrngSource { trng: Trng::new(), bus, seed, running: false }
    }
}

impl<B: Bus> Source for TrngSource<B> {
    fn claimed_bits_per_byte(&self) -> u32 {
        trng_mmio::CLAIMED_BITS_PER_BYTE
    }

    fn poll(&mut self, out: &mut [u8; RAW_BLOCK]) -> Pull {
        let step = if self.running || self.trng.failed() {
            self.trng.step(&self.bus)
        } else {
            self.running = true;
            self.trng.start(&self.bus, self.seed)
        };
        match step {
            Step::Wait { ns } => Pull::Wait { ns },
            Step::Word(word) => {
                out[..4].copy_from_slice(&word.to_le_bytes());
                Pull::Raw(4)
            }
            Step::Failed(Failure::NeverReady) => Pull::Failed(SourceFailure::NeverReady),
            Step::Failed(Failure::Stuck) => Pull::Failed(SourceFailure::Stuck),
        }
    }

    fn pause(&mut self) {
        if self.running {
            self.trng.stop(&self.bus);
            self.running = false;
        }
    }
}
