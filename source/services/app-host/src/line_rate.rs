// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: How often an app writes a line about a gesture (`apphost: tap (…`, `apphost: drag (…`).
//! The bound is a rate, never a total: a storm of taps cannot flood the log, and the fortieth tap
//! of a long session is still written. A total of 32 left the lane with forty launches blind from
//! its 32nd on (2026-12-28). Pure, host-tested; `probe/paint.rs` and `probe/drag.rs` ask it.
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: the unit tests below.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// The stretch a rate counts in: it begins with the first line after the one before it ran out.
pub(crate) const SPAN_NS: u64 = 10_000_000_000;

/// The lines of one kind in the running stretch. Only the UI thread asks; the atomics are what a
/// `static` needs, not an order between threads.
pub(crate) struct LineRate {
    began_ns: AtomicU64,
    written: AtomicU32,
}

impl LineRate {
    pub(crate) const fn new() -> Self {
        Self { began_ns: AtomicU64::new(0), written: AtomicU32::new(0) }
    }

    /// Whether a line may be written at `now_ns`: at most `most` in one stretch.
    pub(crate) fn admit(&self, now_ns: u64, most: u32) -> bool {
        let began = self.began_ns.load(Ordering::Relaxed);
        let mut written = self.written.load(Ordering::Relaxed);
        if now_ns.saturating_sub(began) >= SPAN_NS {
            self.began_ns.store(now_ns, Ordering::Relaxed);
            written = 0;
        }
        let admitted = written < most;
        self.written.store(written.saturating_add(u32::from(admitted)), Ordering::Relaxed);
        admitted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_storm_is_cut_at_the_bound() {
        let rate = LineRate::new();
        let admitted = (0..1000).filter(|i| rate.admit(*i, 32)).count();
        assert_eq!(admitted, 32);
    }

    #[test]
    fn a_long_session_is_written_to_its_end() {
        let rate = LineRate::new();
        // One tap a second, three times the bound: none is lost.
        assert!((0..96).all(|i| rate.admit(i * 1_000_000_000, 32)));
    }

    #[test]
    fn after_a_storm_the_next_stretch_writes_again() {
        let rate = LineRate::new();
        assert_eq!((0..100).filter(|_| rate.admit(5, 8)).count(), 8);
        assert!(!rate.admit(SPAN_NS - 1, 8));
        assert!(rate.admit(SPAN_NS + 5, 8));
    }

    #[test]
    fn a_clock_that_stands_still_keeps_the_bound() {
        let rate = LineRate::new();
        assert_eq!((0..100).filter(|_| rate.admit(0, 8)).count(), 8);
    }
}
