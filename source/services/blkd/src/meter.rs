// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the boot medium's speed as a number (TASK-0318 P1): what the disk took for each request
//! this service sent it, counted by what the request was — a read, a write or a flush; a long run,
//! a short request that goes on where the last one ended, or a short one somewhere else. The
//! requests are the system's own (the volume's programs, the user's files, the state store), so the
//! figures need no benchmark and no right of their own. The time is the disk's and its driver's
//! alone: the message and the copy to the client are outside it. Pure, the caller brings the clock.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal (the line is read by `nx disk perf`)
//! TEST_COVERAGE: `tests/meter.rs`

use core::fmt;

/// A request longer than this is a run. Clients that send their bytes in messages stay below it.
const SHORT_BYTES: usize = 8 * 1024;
/// A line says the figures after this many requests of a class, then after four times as many each
/// time: a boot prints a handful of lines per class, whatever it moves.
const FIRST_LINE: u64 = 64;

/// What a request asks of the disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Read,
    Write,
    Sync,
}

/// Where a request lies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// Longer than a message carries.
    Run,
    /// Short, and it begins where the last request of its kind ended.
    Next,
    /// Short, and somewhere else.
    Jump,
}

const CLASSES: usize = 7;

/// The figures of one class since the service began.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Figures {
    pub op: Op,
    pub shape: Shape,
    pub requests: u64,
    pub bytes: u64,
    /// The sum, the shortest and the longest of the disk's times.
    pub ns: u64,
    pub min_ns: u64,
    pub max_ns: u64,
}

/// `blkd: perf (op=read shape=run n=64 kib=4096 us=16000 min_us=240 max_us=900)`.
impl fmt::Display for Figures {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let op = match self.op {
            Op::Read => "read",
            Op::Write => "write",
            Op::Sync => "sync",
        };
        let shape = match self.shape {
            Shape::Run => "run",
            Shape::Next => "next",
            Shape::Jump => "jump",
        };
        write!(
            f,
            "blkd: perf (op={op} shape={shape} n={} kib={} us={} min_us={} max_us={})",
            self.requests,
            self.bytes / 1024,
            self.ns / 1000,
            self.min_ns / 1000,
            self.max_ns / 1000
        )
    }
}

/// The figures of every class.
#[derive(Clone, Debug)]
pub struct Meter {
    classes: [Figures; CLASSES],
    /// Where the last read and the last write ended (a sector of the disk).
    read_end: u64,
    write_end: u64,
}

impl Default for Meter {
    fn default() -> Self {
        Self::new()
    }
}

impl Meter {
    pub const fn new() -> Self {
        const fn none(op: Op, shape: Shape) -> Figures {
            Figures { op, shape, requests: 0, bytes: 0, ns: 0, min_ns: u64::MAX, max_ns: 0 }
        }
        Self {
            classes: [
                none(Op::Read, Shape::Run),
                none(Op::Read, Shape::Next),
                none(Op::Read, Shape::Jump),
                none(Op::Write, Shape::Run),
                none(Op::Write, Shape::Next),
                none(Op::Write, Shape::Jump),
                none(Op::Sync, Shape::Jump),
            ],
            read_end: u64::MAX,
            write_end: u64::MAX,
        }
    }

    /// Counts one request the disk answered: `bytes` from sector `first` on (`sector_bytes` each)
    /// in `ns`. Returns the class's figures when their line is due.
    pub fn count(
        &mut self,
        op: Op,
        first: u64,
        bytes: usize,
        sector_bytes: usize,
        ns: u64,
    ) -> Option<Figures> {
        let end = first.saturating_add((bytes / sector_bytes.max(1)) as u64);
        let last_end = match op {
            Op::Read => Some(core::mem::replace(&mut self.read_end, end)),
            Op::Write => Some(core::mem::replace(&mut self.write_end, end)),
            Op::Sync => None,
        };
        let shape = match last_end {
            Some(_) if bytes > SHORT_BYTES => Shape::Run,
            Some(last) if last == first => Shape::Next,
            _ => Shape::Jump,
        };
        let class = self.classes.iter_mut().find(|c| c.op == op && c.shape == shape)?;
        class.requests += 1;
        class.bytes = class.bytes.saturating_add(bytes as u64);
        class.ns = class.ns.saturating_add(ns);
        class.min_ns = class.min_ns.min(ns);
        class.max_ns = class.max_ns.max(ns);
        line_due(class.requests).then_some(*class)
    }
}

/// 64, 256, 1024, 4096, …
fn line_due(requests: u64) -> bool {
    requests >= FIRST_LINE
        && requests.is_power_of_two()
        && (requests.trailing_zeros() - FIRST_LINE.trailing_zeros()).is_multiple_of(2)
}
