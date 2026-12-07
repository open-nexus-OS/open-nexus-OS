// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the broker's job line (RFC-0122 §7) — per window of 64 answered jobs, and at most
//! once a second: how many of which class, how long they waited behind other jobs, how long
//! they ran, and the broker's own cost per job (`overhead`: what lies between a request's
//! receipt and its event that is neither the wait nor the job). Counts and times only.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below

use crate::protocol::CLASSES;
use crate::sys::Sys;

/// Jobs per line.
pub const WINDOW: usize = 64;
const SECOND_NS: u64 = 1_000_000_000;

/// The line's window and the counters since start.
pub struct Stats {
    queue_us: [u32; WINDOW],
    run_us: [u32; WINDOW],
    overhead_us: [u32; WINDOW],
    filled: usize,
    classes: [u32; CLASSES],
    cancelled: u32,
    lost: u32,
    last_line_ns: u64,
    /// Jobs answered since start.
    pub answered: u32,
    /// Frames and answers dropped since start: a request before `OPEN`, a worker's answer
    /// out of turn, an event a client's full backlog had no room for.
    pub dropped: u32,
}

/// One job's times.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Times {
    pub queue_us: u32,
    pub run_us: u32,
    pub overhead_us: u32,
}

/// The middle and the largest of `values` (sorted in place).
fn p50_max(values: &mut [u32]) -> (u32, u32) {
    values.sort_unstable();
    (values.get(values.len() / 2).copied().unwrap_or(0), values.last().copied().unwrap_or(0))
}

impl Stats {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            queue_us: [0; WINDOW],
            run_us: [0; WINDOW],
            overhead_us: [0; WINDOW],
            filled: 0,
            classes: [0; CLASSES],
            cancelled: 0,
            lost: 0,
            last_line_ns: 0,
            answered: 0,
            dropped: 0,
        }
    }

    pub fn cancelled(&mut self) {
        self.cancelled += 1;
    }

    pub fn lost(&mut self) {
        self.lost += 1;
    }

    /// Counts one answered job; writes the line when the window is full and a second has
    /// passed since the last one.
    pub fn answered<S: Sys>(
        &mut self,
        sys: &mut S,
        class: u8,
        times: Times,
        workers: usize,
        now_ns: u64,
    ) {
        self.answered = self.answered.wrapping_add(1);
        if self.filled < WINDOW {
            self.queue_us[self.filled] = times.queue_us;
            self.run_us[self.filled] = times.run_us;
            self.overhead_us[self.filled] = times.overhead_us;
            self.filled += 1;
        }
        self.classes[usize::from(class).min(CLASSES - 1)] += 1;
        if self.filled < WINDOW || now_ns.saturating_sub(self.last_line_ns) < SECOND_NS {
            return;
        }
        let n = self.filled;
        let (queue, run, overhead) = (
            p50_max(&mut self.queue_us[..n]),
            p50_max(&mut self.run_us[..n]),
            p50_max(&mut self.overhead_us[..n]),
        );
        sys.line(format_args!(
            "pinched: jobs n={} class={}/{}/{} queue_us={}/{} run_us={}/{} overhead_us={}/{} cancelled={} lost={} workers={}",
            self.classes.iter().sum::<u32>(),
            self.classes[0],
            self.classes[1],
            self.classes[2],
            queue.0,
            queue.1,
            run.0,
            run.1,
            overhead.0,
            overhead.1,
            self.cancelled,
            self.lost,
            workers,
        ));
        self.filled = 0;
        self.classes = [0; CLASSES];
        self.cancelled = 0;
        self.lost = 0;
        self.last_line_ns = now_ns;
    }
}

impl Default for Stats {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::p50_max;

    #[test]
    fn the_middle_and_the_largest() {
        assert_eq!(p50_max(&mut []), (0, 0));
        assert_eq!(p50_max(&mut [7]), (7, 7));
        assert_eq!(p50_max(&mut [9, 1, 5, 3]), (5, 9));
    }
}
