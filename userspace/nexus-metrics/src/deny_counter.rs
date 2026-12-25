// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: one refusal counter of an enforcer (TASK-0043 P4): the tally ([`crate::deny_tally`])
//! and its flush to metricsd, at most once per interval. An enforcer counts from INSIDE its
//! request handler, and init waits for some of them while it answers nobody: so the flush uses
//! the caller's declared leg, moves no capability, never waits and never asks for a route. What
//! did not go (a full queue, a leg not pinned yet) stays counted for the next flush.
//! OWNERS: @runtime @security
//! STATUS: Experimental
//! API_STABILITY: Internal
//! TEST_COVERAGE: unit tests below; OS via statefsd, policyd, ingressd
use alloc::vec::Vec;

use crate::deny_tally::{subject_label, DenyTally};
use crate::{encode_counter_inc, BoundedFields, MetricName};

/// One counter: its name, its tally and the leg it goes out on.
pub struct DenyCounter {
    name: &'static str,
    /// The declared SEND slot of the enforcer's metricsd leg.
    #[cfg(all(feature = "os-lite", nexus_env = "os"))]
    send_slot: u32,
    tally: DenyTally,
}

impl DenyCounter {
    /// `name` is the counter (`quota_denies_total`, …), `send_slot` the declared SEND half of the
    /// enforcer's leg to metricsd.
    #[cfg(all(feature = "os-lite", nexus_env = "os"))]
    pub const fn new(name: &'static str, send_slot: u32) -> Self {
        Self { name, send_slot, tally: DenyTally::new() }
    }

    /// Counts one refusal and flushes when due; never waits.
    #[cfg(all(feature = "os-lite", nexus_env = "os"))]
    pub fn note(&mut self, subject: u64, now_ns: u64) {
        let slot = self.send_slot;
        self.note_with(subject, now_ns, |frame| {
            nexus_ipc::exchange::send_nonblocking(slot, frame).is_ok()
        });
    }

    /// Refusals counted since boot.
    pub fn total(&self) -> u64 {
        self.tally.total()
    }

    /// [`Self::note`] over `send`, which says whether the frame went.
    fn note_with(&mut self, subject: u64, now_ns: u64, mut send: impl FnMut(&[u8]) -> bool) {
        self.tally.note(subject);
        if !self.tally.flush_due(now_ns) {
            return;
        }
        let name = self.name;
        self.tally.drain(now_ns, |subject, delta| {
            // A name or label the wire refuses would be refused again: it counts as gone.
            frame(name, subject, delta).is_none_or(|frame| send(&frame))
        });
    }
}

/// The counter's increment for one subject. Nobody answers it, so it carries no nonce.
fn frame(name: &str, subject: u64, delta: u64) -> Option<Vec<u8>> {
    let mut label = [0u8; 32];
    let len = subject_label(subject, &mut label);
    let name = MetricName::new(name.as_bytes()).ok()?;
    let labels = BoundedFields::labels(&label[..len]).ok()?;
    encode_counter_inc(0, name, labels, delta).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deny_tally::FLUSH_INTERVAL_NS;
    use crate::{decode_request, Request};

    fn counter() -> DenyCounter {
        DenyCounter { name: "quota_denies_total", tally: DenyTally::new() }
    }

    fn deltas(frames: &[Vec<u8>]) -> Vec<u64> {
        let delta = |frame: &Vec<u8>| match decode_request(frame).unwrap() {
            Request::CounterInc { nonce: 0, name, delta, .. } => {
                assert_eq!(name, b"quota_denies_total");
                delta
            }
            other => panic!("{other:?}"),
        };
        frames.iter().map(delta).collect()
    }

    #[test]
    fn a_storm_of_refusals_is_one_frame_a_second() {
        let (mut counter, mut sent) = (counter(), Vec::new());
        for at in 0..1000 {
            counter.note_with(7, 1 + at, |frame| {
                sent.push(frame.to_vec());
                true
            });
        }
        assert_eq!(deltas(&sent), [1]);
        counter.note_with(7, 1 + FLUSH_INTERVAL_NS, |frame| {
            sent.push(frame.to_vec());
            true
        });
        assert_eq!(deltas(&sent), [1, 1000]);
    }

    /// metricsd's queue is full, or its leg is not pinned yet: nothing is lost, nothing repeats
    /// faster than the interval.
    #[test]
    fn what_did_not_go_is_counted_in_the_next_flush() {
        let (mut counter, mut tries) = (counter(), 0);
        for at in 0..10 {
            counter.note_with(7, 1 + at, |_| {
                tries += 1;
                false
            });
        }
        assert_eq!(tries, 1);
        let mut sent = Vec::new();
        counter.note_with(7, 1 + FLUSH_INTERVAL_NS, |frame| {
            sent.push(frame.to_vec());
            true
        });
        assert_eq!(deltas(&sent), [11]);
        assert_eq!(counter.total(), 11);
    }
}
