// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: A storm stays bounded on the console (TASK-0330 P10). The exit storm rung — two
//! hundred processes born and dead within half a second — printed six hundred kernel lines, a
//! third of a boot's console, each saying what the sixteen before it said. A line an event
//! prints once each (a process's exec, its exit) passes this gate: so many a second, the rest
//! counted and named by the next one printed. A line about another thing than the one before
//! it always passes: a boot starts forty services within a second, each from its own image,
//! and each is a line. Pure, NOT target-gated: the rule runs on the host; `log::admit` and
//! `log::admit_keyed` bind it to the kernel's clock.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: host (`tests` below); `KINIT: exec image (…) (+N not shown)` on every lane's
//!   storm
//! INVARIANTS: never around a line that is a proof's only one; no lock, three plain words

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Lines of one kind printed within a [`BURST_WINDOW_NS`]; the rest of the window are counted.
pub const BURST_LINES: u32 = 16;
/// The window a burst is counted in.
pub const BURST_WINDOW_NS: u64 = 1_000_000_000;

/// One kind of line's gate: printed [`BURST_LINES`] times a second at most, and the next one
/// printed says how many were not ([`Skipped`]). What a person opens and closes by hand never
/// comes that fast; two hundred processes dying in half a second do.
pub struct Burst {
    since: AtomicU64,
    lines: AtomicU32,
    skipped: AtomicU32,
    /// What the last keyed line was about (0: none yet).
    last: AtomicU64,
}

impl Burst {
    pub const fn new() -> Self {
        Self {
            since: AtomicU64::new(0),
            lines: AtomicU32::new(0),
            skipped: AtomicU32::new(0),
            last: AtomicU64::new(0),
        }
    }

    /// Whether the line is printed at `now` (nanoseconds), with what was skipped since the
    /// last printed one. Harts racing at a window's edge may print one line more or count one
    /// less: the bound is on a console, not on a proof.
    pub fn admit_at(&self, now: u64) -> Option<Skipped> {
        if now.wrapping_sub(self.since.load(Ordering::Relaxed)) >= BURST_WINDOW_NS {
            self.since.store(now, Ordering::Relaxed);
            self.lines.store(0, Ordering::Relaxed);
        }
        if self.lines.fetch_add(1, Ordering::Relaxed) < BURST_LINES {
            Some(Skipped(self.skipped.swap(0, Ordering::Relaxed)))
        } else {
            self.skipped.fetch_add(1, Ordering::Relaxed);
            None
        }
    }

    /// [`Self::admit_at`] for a line that names a thing (`key`, never 0): a line about another
    /// thing than the one before it is always printed — only a run about the same one is a
    /// storm. A boot's forty services, each from its own image within a second, are forty
    /// lines; a hundred processes of one image are sixteen.
    pub fn admit_keyed_at(&self, now: u64, key: u64) -> Option<Skipped> {
        if self.last.swap(key, Ordering::Relaxed) != key {
            return Some(Skipped(self.skipped.swap(0, Ordering::Relaxed)));
        }
        self.admit_at(now)
    }
}

/// How many lines of its kind were not printed before this one: nothing, or ` (+N not shown)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Skipped(pub u32);

impl core::fmt::Display for Skipped {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.0 {
            0 => Ok(()),
            n => write!(f, " (+{n} not shown)"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_burst_prints_its_first_lines_and_counts_the_rest() {
        let burst = Burst::new();
        let t0 = 5 * BURST_WINDOW_NS;
        for n in 0..BURST_LINES {
            assert_eq!(burst.admit_at(t0 + u64::from(n)), Some(Skipped(0)));
        }
        for n in 0..184 {
            assert_eq!(burst.admit_at(t0 + 1_000 + n), None);
        }
        // The next window's first line names what the last one left out.
        assert_eq!(burst.admit_at(t0 + BURST_WINDOW_NS), Some(Skipped(184)));
        assert_eq!(burst.admit_at(t0 + BURST_WINDOW_NS + 1), Some(Skipped(0)));
    }

    #[test]
    fn lines_at_a_persons_pace_are_all_printed() {
        let burst = Burst::new();
        // Ten a second, for a minute.
        for n in 0..600u64 {
            assert_eq!(burst.admit_at(n * BURST_WINDOW_NS / 10), Some(Skipped(0)));
        }
    }

    #[test]
    fn lines_about_different_things_are_all_printed_however_fast() {
        let burst = Burst::new();
        // A boot: forty services, each from its own image, a millisecond apart.
        for image in 1..=40u64 {
            assert_eq!(burst.admit_keyed_at(image * 1_000_000, image), Some(Skipped(0)));
        }
        // A storm: a hundred processes of one image.
        let printed = (0..100u64).filter(|n| burst.admit_keyed_at(50_000_000 + n, 77).is_some());
        assert_eq!(printed.count() as u32, 1 + BURST_LINES, "the first, then the burst's lines");
        // The next image's line is printed and names what the storm left out.
        assert_eq!(burst.admit_keyed_at(60_000_000, 78), Some(Skipped(100 - 1 - BURST_LINES)));
    }

    #[test]
    fn what_was_skipped_reads_as_a_suffix_or_nothing() {
        extern crate alloc;
        assert_eq!(alloc::format!("line{}", Skipped(0)), "line");
        assert_eq!(alloc::format!("line{}", Skipped(184)), "line (+184 not shown)");
    }
}
