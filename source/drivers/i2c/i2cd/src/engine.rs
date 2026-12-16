// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: one bus's queue around its transfer machine (RFC-0130): admitted requests wait in
//! arrival order (at most `QUEUE`; one more is refused, never parked), the head runs, and the
//! engine owns the bus's ONE deadline — the machine's hold (a unit reset, a recovery pulse) or
//! the running transfer's limit. A transfer that ends badly (NAK, arbitration, bus error, its
//! deadline) is answered and the unit reset before the next starts; a bus still stuck after
//! recovery fails the transfer waiting on it, never the service. The OS half feeds it the line,
//! the deadline and the requests; every answer leaves through the caller's `on_done`, with the
//! reply token the request came with (the requester's reply capability on the OS).
//! OWNERS: @runtime @drivers
//! STATUS: Experimental (TASK-0138 P2)
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/host/engine.rs (queue order, NAK then the next, deadline → reset,
//!   `test_reject_i2c_queue_full`, `test_reject_i2c_bus_deadline`)

use nexus_hal::Bus;
use nexus_wire::i2c::{COUNT_MAX, STATUS_IO, STATUS_NAK, STATUS_OK};

use crate::controller::{Controller, Outcome, Speed, Step, Transfer, SR, SR_W1C};

/// Requests a bus holds, the running one included.
pub const QUEUE: usize = 8;

/// One admitted request.
pub struct Job<R> {
    pub transfer: Transfer,
    /// A write's bytes (`transfer.count` of them); unused for a read.
    pub data: [u8; COUNT_MAX],
    pub nonce: u32,
    pub reply: R,
}

impl<R> Job<R> {
    /// A job for `transfer`; `bytes` (a write's data) is copied, bounded by `COUNT_MAX`.
    pub fn new(transfer: Transfer, bytes: &[u8], nonce: u32, reply: R) -> Self {
        let mut data = [0u8; COUNT_MAX];
        let n = bytes.len().min(COUNT_MAX);
        data[..n].copy_from_slice(&bytes[..n]);
        Job { transfer, data, nonce, reply }
    }
}

/// An answered job: the wire status and, for a read that completed, the bytes.
pub struct Done<'a, R> {
    pub reply: R,
    pub nonce: u32,
    /// `true` for a read (the answer carries bytes), `false` for a write.
    pub read: bool,
    pub status: u8,
    /// The bytes read (empty unless `read` and `status == STATUS_OK`).
    pub bytes: &'a [u8],
}

/// A request a full queue refused: what its answer needs (`STATUS_IO`, answered at once).
pub struct Refused<R> {
    pub reply: R,
    pub nonce: u32,
    pub read: bool,
}

/// What the bus did since it started (one line per stats request).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub done: u32,
    pub nak: u32,
    pub io: u32,
    pub timeout: u32,
    pub refused: u32,
    /// Recoveries that left the lines held low.
    pub stuck: u32,
}

/// What the one deadline is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wait {
    Nothing,
    /// A hold the machine asked for: `on_deadline` continues it.
    Hold,
    /// The running transfer's limit: expiry fails it and resets the unit.
    Transfer,
}

/// One bus.
pub struct Engine<R> {
    ctrl: Controller,
    queue: [Option<Job<R>>; QUEUE],
    head: usize,
    len: usize,
    /// The head job was handed to the machine (it may be waiting for a recovery first).
    running: bool,
    /// The unit was initialised once (`begin`'s reset finished).
    ready: bool,
    wait: Wait,
    deadline: Option<u64>,
    buf: [u8; COUNT_MAX],
    stats: Stats,
}

/// Steps followed per event: each one either waits or answers a job, so a full queue ends well
/// inside it; the bound only guards against a machine that never settles.
const STEPS_MAX: usize = 4 * QUEUE + 8;

impl<R> Engine<R> {
    pub fn new(speed: Speed) -> Self {
        Engine {
            ctrl: Controller::new(speed),
            queue: [const { None }; QUEUE],
            head: 0,
            len: 0,
            running: false,
            ready: false,
            wait: Wait::Nothing,
            deadline: None,
            buf: [0u8; COUNT_MAX],
            stats: Stats::default(),
        }
    }

    /// The absolute time the engine wants `on_deadline`, if any.
    pub const fn next_deadline(&self) -> Option<u64> {
        self.deadline
    }

    pub const fn stats(&self) -> Stats {
        self.stats
    }

    /// Requests waiting or running.
    pub const fn queued(&self) -> usize {
        self.len
    }

    /// Resets the unit (once, at start); requests submitted meanwhile run after it.
    pub fn begin<B: Bus>(&mut self, bus: &B, now: u64, on_done: &mut impl FnMut(Done<'_, R>)) {
        let step = self.ctrl.reset(bus);
        self.follow(bus, step, now, on_done);
    }

    /// Queues `job`; a full queue refuses it (the caller answers it at once).
    pub fn submit<B: Bus>(
        &mut self,
        bus: &B,
        now: u64,
        job: Job<R>,
        on_done: &mut impl FnMut(Done<'_, R>),
    ) -> Result<(), Refused<R>> {
        if self.len == QUEUE {
            self.stats.refused = self.stats.refused.saturating_add(1);
            let Job { reply, nonce, transfer, .. } = job;
            return Err(Refused { reply, nonce, read: transfer.read });
        }
        self.queue[(self.head + self.len) % QUEUE] = Some(job);
        self.len += 1;
        if self.ready && !self.running && self.wait == Wait::Nothing {
            let step = self.start_head(bus, now);
            self.follow(bus, step, now, on_done);
        }
        Ok(())
    }

    /// The controller's line fired: the status is read, acknowledged (W1C) and fed to the
    /// machine. A line with no status bit set is spurious and changes nothing.
    pub fn on_irq<B: Bus>(&mut self, bus: &B, now: u64, on_done: &mut impl FnMut(Done<'_, R>)) {
        let status = bus.read(SR);
        bus.write(SR, status & SR_W1C);
        if status & SR_W1C == 0 {
            return;
        }
        let data = match self.queue[self.head].as_ref() {
            Some(job) if self.running => &job.data[..],
            _ => &[][..],
        };
        let step = self.ctrl.on_irq(bus, status, data, &mut self.buf);
        self.follow(bus, step, now, on_done);
    }

    /// The deadline source ran at `now`: a hold continues, an expired transfer fails (`STATUS_IO`)
    /// and the unit is reset before the next request.
    pub fn on_deadline<B: Bus>(
        &mut self,
        bus: &B,
        now: u64,
        on_done: &mut impl FnMut(Done<'_, R>),
    ) {
        match self.deadline {
            Some(at) if now >= at => {}
            _ => return,
        }
        self.deadline = None;
        match core::mem::replace(&mut self.wait, Wait::Nothing) {
            Wait::Hold => {
                let step = self.ctrl.on_deadline(bus);
                self.follow(bus, step, now, on_done);
            }
            Wait::Transfer => {
                self.stats.timeout = self.stats.timeout.saturating_add(1);
                let step = self.ctrl.on_timeout(bus);
                self.answer_head(Outcome::Io, on_done);
                self.follow(bus, step, now, on_done);
            }
            Wait::Nothing => {}
        }
    }

    /// Hands the head job to the machine and arms its limit (a recovery the machine starts
    /// first replaces the limit by its holds; the job is started again after it).
    fn start_head<B: Bus>(&mut self, bus: &B, now: u64) -> Step {
        let Some(job) = self.queue[self.head].as_ref() else { return Step::AwaitIrq };
        let transfer = job.transfer;
        self.running = true;
        self.wait = Wait::Transfer;
        self.deadline = Some(now.saturating_add(self.ctrl.deadline_ns(&transfer)));
        self.ctrl.start(bus, transfer, &job.data[..])
    }

    fn follow<B: Bus>(
        &mut self,
        bus: &B,
        mut step: Step,
        now: u64,
        on_done: &mut impl FnMut(Done<'_, R>),
    ) {
        for _ in 0..STEPS_MAX {
            step = match step {
                // The transfer's limit stays as `start_head` armed it.
                Step::AwaitIrq => return,
                Step::Hold { ns } => {
                    self.wait = Wait::Hold;
                    self.deadline = Some(now.saturating_add(ns));
                    return;
                }
                Step::Recovered(free) => {
                    self.ready = true;
                    self.wait = Wait::Nothing;
                    self.deadline = None;
                    if !free {
                        self.stats.stuck = self.stats.stuck.saturating_add(1);
                        // The job the recovery ran for cannot run on a stuck bus.
                        if self.running {
                            self.answer_head(Outcome::Io, on_done);
                        }
                    }
                    if self.len == 0 {
                        return;
                    }
                    self.start_head(bus, now)
                }
                Step::Ended(outcome) => {
                    if self.running {
                        self.answer_head(outcome, on_done);
                    }
                    if outcome != Outcome::Done {
                        // NAK, arbitration or bus error: a clean unit for the next transfer.
                        self.ctrl.reset(bus)
                    } else if self.len > 0 {
                        self.start_head(bus, now)
                    } else {
                        return;
                    }
                }
            };
        }
    }

    /// Answers the running head job with `outcome` and drops it from the queue.
    fn answer_head(&mut self, outcome: Outcome, on_done: &mut impl FnMut(Done<'_, R>)) {
        self.running = false;
        if self.wait == Wait::Transfer {
            self.wait = Wait::Nothing;
            self.deadline = None;
        }
        let Some(job) = self.queue[self.head].take() else { return };
        self.head = (self.head + 1) % QUEUE;
        self.len -= 1;
        let status = match outcome {
            Outcome::Done => STATUS_OK,
            Outcome::Nak => STATUS_NAK,
            Outcome::Io => STATUS_IO,
        };
        let counter = match outcome {
            Outcome::Done => &mut self.stats.done,
            Outcome::Nak => &mut self.stats.nak,
            Outcome::Io => &mut self.stats.io,
        };
        *counter = counter.saturating_add(1);
        let read = job.transfer.read;
        let n = if read && status == STATUS_OK { usize::from(job.transfer.count) } else { 0 };
        on_done(Done {
            reply: job.reply,
            nonce: job.nonce,
            read,
            status,
            bytes: &self.buf[..n.min(COUNT_MAX)],
        });
    }
}
