// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: rngd's pipeline, one piece (ADR-0108): source → health → conditioner → generator.
//! `step` is what rngd's `Device` deadline runs: one source poll; raw bytes go through the
//! health stage (`Admission`: startup test, continuous tests, the latch); only blocks admitted
//! for use reach the conditioner; its outputs key, then reseed, the generator. The device is
//! wanted until the generator is seeded, afterwards only to gather the next reseed block once
//! `RESEED_REQUESTS` outputs were served — no periodic wake. `fill` serves from the generator
//! alone and never touches the source: nothing before the startup test passed AND the
//! generator is seeded, nothing after a latched failure (the key is erased). Each step reports
//! at most one `Event`; a failure is reported once.
//! OWNERS: @runtime @security
//! STATUS: Experimental (TASK-0194 P1)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/pipeline.rs

use crate::conditioner::Conditioner;
use crate::generator::{GenError, Generator};
use crate::health::{Admission, Admit, Test};
use crate::secret::wipe;
use crate::source::{Pull, Source, SourceFailure, RAW_BLOCK};

/// Outputs served before the device gathers the next reseed block.
pub const RESEED_REQUESTS: u32 = 32;

/// What a step found worth one line (rngd prints it; never a byte).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The source passed its startup test.
    StartupPassed,
    /// The generator was keyed for the first time: rngd can answer (`rngd: ready`).
    Seeded,
    /// A continuous test failed twice in a row: the source is latched failed.
    HealthFailed(Test),
    /// The source itself failed (it stays failed).
    SourceFailed(SourceFailure),
}

/// When the deadline wants the next step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Step again after `ns` (0 = at once).
    After(u64),
    /// Nothing wanted from the device now.
    Idle,
}

/// Why `fill` served nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unavailable {
    /// Startup test not passed or generator not seeded yet.
    NotSeeded,
    /// The source latched failed.
    Failed,
    /// More than the generator serves in one output.
    Oversized,
}

/// The pipeline over one source.
#[derive(Debug)]
pub struct Pipeline<S: Source> {
    source: S,
    admission: Admission,
    conditioner: Conditioner,
    generator: Generator,
    failed: bool,
    /// Outputs served since the last reseed (or the seed).
    served: u32,
}

impl<S: Source> Pipeline<S> {
    pub fn new(source: S) -> Self {
        let bits = source.claimed_bits_per_byte();
        Pipeline {
            source,
            admission: Admission::new(bits),
            conditioner: Conditioner::new(bits),
            generator: Generator::new(),
            failed: false,
            served: 0,
        }
    }

    /// `true` when `fill` can answer: startup passed, seeded, not failed.
    pub fn ready(&self) -> bool {
        !self.failed && self.admission.started() && self.generator.seeded()
    }

    /// `true` once a failure latched (until rngd restarts).
    pub const fn failed(&self) -> bool {
        self.failed
    }

    /// `true` while the pipeline wants device steps: the startup test running (at start, or
    /// again after a discarded block), not seeded yet, or a reseed block due.
    pub fn wants_device(&self) -> bool {
        !self.failed
            && (!self.admission.started()
                || !self.generator.seeded()
                || self.served >= RESEED_REQUESTS)
    }

    /// One source poll through health, conditioner and generator.
    pub fn step(&mut self) -> (Next, Option<Event>) {
        if !self.wants_device() {
            return (Next::Idle, None);
        }
        let mut raw = [0u8; RAW_BLOCK];
        let pulled = self.source.poll(&mut raw);
        let result = match pulled {
            Pull::Wait { ns } => (Next::After(ns), None),
            Pull::Failed(f) => (Next::Idle, Some(self.latch(Event::SourceFailed(f)))),
            Pull::Raw(n) => self.admit(&raw[..n.min(RAW_BLOCK)]),
        };
        wipe(&mut raw);
        if result.0 == Next::Idle && !self.failed {
            self.source.pause();
        }
        result
    }

    /// One output from the generator; never touches the source.
    pub fn fill(&mut self, out: &mut [u8]) -> Result<(), Unavailable> {
        if self.failed {
            return Err(Unavailable::Failed);
        }
        if !self.ready() {
            return Err(Unavailable::NotSeeded);
        }
        match self.generator.fill(out) {
            Ok(()) => {
                self.served = self.served.saturating_add(1);
                Ok(())
            }
            Err(GenError::Oversized) => Err(Unavailable::Oversized),
            Err(GenError::NotSeeded) => Err(Unavailable::NotSeeded),
        }
    }

    fn admit(&mut self, block: &[u8]) -> (Next, Option<Event>) {
        let was_started = self.admission.started();
        match self.admission.push(block) {
            Admit::Startup => {
                let event =
                    (!was_started && self.admission.started()).then_some(Event::StartupPassed);
                (Next::After(0), event)
            }
            Admit::Discarded(_) => (Next::After(0), None),
            Admit::Failed(t) => (Next::Idle, Some(self.latch(Event::HealthFailed(t)))),
            Admit::Use => {
                let event = self.condition(block);
                let next = if self.wants_device() { Next::After(0) } else { Next::Idle };
                (next, event)
            }
        }
    }

    /// Admitted bytes into the conditioner; each output keys or reseeds the generator.
    fn condition(&mut self, block: &[u8]) -> Option<Event> {
        let mut event = None;
        let mut rest = block;
        // Each round absorbs at least one byte: bounded by the block's length.
        while !rest.is_empty() {
            let (out, left) = self.conditioner.absorb(rest);
            rest = left;
            if let Some(fresh) = out {
                if !self.generator.seeded() {
                    event = Some(Event::Seeded);
                }
                self.generator.seed(&fresh);
                self.served = 0;
            }
        }
        event
    }

    fn latch(&mut self, event: Event) -> Event {
        self.failed = true;
        self.generator.erase();
        self.source.pause();
        event
    }
}
