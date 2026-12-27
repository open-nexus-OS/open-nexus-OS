// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: RFC-0083 async persistence — the pure decision core behind
//! settingsd's statefsd writes. A SET commits in memory and replies
//! immediately; THIS decides when the (whole, latest) prefs blob is sent to
//! statefsd, coalescing rapid changes and backing off on failure. Pure and
//! host-tested: the os_lite loop injects the actual IPC send/recv.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: Unit tests below (coalescing, timeout, backoff, recovery).
//! RFC: docs/rfcs/RFC-0083-settings-distribution-v2-single-authority-versioned-snapshots.md

/// What the loop should do for persistence right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Nothing due — serve requests.
    None,
    /// Send this blob to statefsd as it is now (the latest state, not a
    /// queued historical one — that is the whole coalescing trick).
    SendPut(Blob),
}

/// What settingsd keeps on the disk. Each is written whole, under a key of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blob {
    /// The known networks (RFC-0136); first, because a preference names one of them.
    Networks,
    /// The keys' values.
    Prefs,
}

/// The persistence state machine. Exactly one PUT is ever in flight; changes
/// arriving meanwhile only re-mark `dirty`, so N rapid SETs collapse into at
/// most one follow-up PUT carrying the final state.
pub struct Persister {
    /// The blobs that changed since their last PUT was SENT.
    networks_dirty: bool,
    prefs_dirty: bool,
    /// The blob whose PUT is in flight.
    in_flight: Option<Blob>,
    /// Consecutive failures (send refused, reply timeout, non-OK status).
    failures: u8,
    /// Backoff gate: no PUT before this instant.
    not_before_ns: u64,
}

impl Persister {
    /// First-failure backoff; doubles per consecutive failure.
    const BACKOFF_BASE_NS: u64 = 250_000_000;
    /// Backoff ceiling — a broken statefsd is retried forever at this cadence
    /// (state stays live in memory; persistence heals when statefsd does).
    const BACKOFF_CAP_NS: u64 = 4_000_000_000;
    /// Minimum spacing between PUTs even on success. Settings need no
    /// sub-second durability, and statefsd pays a policyd round-trip plus a
    /// journal write PER request — without this floor, a burst of rapid SETs
    /// (the boot keymap selftest does five in 160 ms) turns into a burst of
    /// PUTs that starves statefsd's other clients (measured: the keystored
    /// probes started failing 2-of-3 boots). The floor turns the burst into
    /// one PUT plus one coalesced follow-up.
    pub(crate) const MIN_PUT_INTERVAL_NS: u64 = 500_000_000;

    #[must_use]
    pub const fn new() -> Self {
        Self {
            networks_dirty: false,
            prefs_dirty: false,
            in_flight: None,
            failures: 0,
            not_before_ns: 0,
        }
    }

    /// The blob changed and wants persisting. Safe to call any time, including
    /// while a PUT is in flight (that is the coalesce).
    pub fn mark_dirty(&mut self, blob: Blob) {
        *self.dirty(blob) = true;
    }

    fn dirty(&mut self, blob: Blob) -> &mut bool {
        match blob {
            Blob::Networks => &mut self.networks_dirty,
            Blob::Prefs => &mut self.prefs_dirty,
        }
    }

    /// The blob to write next.
    fn due(&self) -> Option<Blob> {
        match (self.networks_dirty, self.prefs_dirty) {
            (true, _) => Some(Blob::Networks),
            (_, true) => Some(Blob::Prefs),
            _ => None,
        }
    }

    /// True when the loop may block indefinitely (no persistence work owed).
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.due().is_none() && self.in_flight.is_none()
    }

    /// Report what to do now. A PUT in flight is waited for — it ends with statefsd's answer
    /// or statefsd's death (`on_reply`), never with a clock (TASK-0324 P7-d).
    pub fn poll(&mut self, now_ns: u64) -> Action {
        match self.due() {
            // One PUT in flight: wait for it.
            Some(blob) if self.in_flight.is_none() && now_ns >= self.not_before_ns => {
                Action::SendPut(blob)
            }
            _ => Action::None,
        }
    }

    /// A PUT is in flight (its reply is owed).
    pub fn in_flight(&self) -> bool {
        self.in_flight.is_some()
    }

    /// The moment the loop must wake WITHOUT traffic to advance this machine: the PUT floor
    /// or the backoff of a dirty, not-in-flight blob. `None` = nothing clock-bound is owed
    /// (idle, or waiting for a reply) — the loop's timer stays disarmed.
    pub fn next_deadline_ns(&self) -> Option<u64> {
        (self.due().is_some() && self.in_flight.is_none()).then_some(self.not_before_ns)
    }

    /// The PUT left the building; the blob it carried is the current state.
    pub fn on_put_sent(&mut self, blob: Blob) {
        self.in_flight = Some(blob);
        *self.dirty(blob) = false;
    }

    /// The NONBLOCK send itself was refused (queue full / route missing).
    pub fn on_send_failed(&mut self, now_ns: u64) {
        self.fail(now_ns);
    }

    /// A statefsd reply arrived for the in-flight PUT: the blob it was for.
    pub fn on_reply(&mut self, ok: bool, now_ns: u64) -> Option<Blob> {
        let blob = self.in_flight;
        if ok {
            self.failures = 0;
            // Success still spaces the NEXT PUT (`MIN_PUT_INTERVAL_NS`):
            // the blob may already be dirty again (a SET raced the reply), and
            // the follow-up carrying the newer blob should absorb further
            // rapid changes instead of chasing each one.
            self.not_before_ns = now_ns.saturating_add(Self::MIN_PUT_INTERVAL_NS);
            self.in_flight = None;
        } else {
            self.fail(now_ns);
        }
        blob
    }

    /// Consecutive-failure count (for bounded markers).
    #[must_use]
    pub fn failures(&self) -> u8 {
        self.failures
    }

    fn fail(&mut self, now_ns: u64) {
        // Whatever was in flight is NOT durable; a refused send left its blob dirty.
        if let Some(blob) = self.in_flight.take() {
            self.mark_dirty(blob);
        }
        self.failures = self.failures.saturating_add(1);
        let shift = u32::from(self.failures.min(4)) - 1;
        let backoff = (Self::BACKOFF_BASE_NS << shift).min(Self::BACKOFF_CAP_NS);
        self.not_before_ns = now_ns.saturating_add(backoff);
    }
}

impl Default for Persister {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    #[test]
    fn idle_until_dirty_then_sends_once() {
        let mut p = Persister::new();
        assert!(p.is_idle());
        assert_eq!(p.poll(0), Action::None);
        p.mark_dirty(Blob::Prefs);
        assert!(!p.is_idle());
        assert_eq!(p.poll(1 * MS), Action::SendPut(Blob::Prefs));
        p.on_put_sent(Blob::Prefs);
        assert_eq!(p.poll(2 * MS), Action::None, "one PUT in flight, no second");
        p.on_reply(true, 3 * MS);
        assert!(p.is_idle(), "acked and clean");
    }

    /// The coalescing contract: N rapid SETs while a PUT is in flight produce
    /// exactly ONE follow-up PUT (carrying the latest blob), not N.
    #[test]
    fn rapid_sets_coalesce_into_one_followup_put() {
        let mut p = Persister::new();
        p.mark_dirty(Blob::Prefs);
        assert_eq!(p.poll(0), Action::SendPut(Blob::Prefs));
        p.on_put_sent(Blob::Prefs);
        for _ in 0..10 {
            p.mark_dirty(Blob::Prefs); // ten changes race the in-flight PUT
        }
        assert_eq!(p.poll(1 * MS), Action::None, "still in flight");
        p.on_reply(true, 2 * MS);
        assert_eq!(p.poll(2 * MS), Action::None, "spaced: no PUT storm on statefsd");
        let after = 2 * MS + Persister::MIN_PUT_INTERVAL_NS;
        assert_eq!(p.poll(after), Action::SendPut(Blob::Prefs), "ONE follow-up after the floor");
        p.on_put_sent(Blob::Prefs);
        p.on_reply(true, after + MS);
        assert!(p.is_idle());
    }

    /// A SET during persist must never be blocked — the machine's whole reason to exist. A
    /// PUT in flight is waited for without a clock: no deadline expires it, and the loop has
    /// no timer to arm while the reply is owed.
    #[test]
    fn test_reject_clock_expiry_of_an_in_flight_put() {
        let mut p = Persister::new();
        p.mark_dirty(Blob::Prefs);
        assert_eq!(p.poll(0), Action::SendPut(Blob::Prefs));
        p.on_put_sent(Blob::Prefs);
        assert!(p.in_flight());
        assert_eq!(p.next_deadline_ns(), None, "nothing clock-bound while a reply is owed");
        assert_eq!(p.poll(60_000 * MS), Action::None, "a minute later: still waiting");
        assert_eq!(p.failures(), 0);
        // statefsd died (EOF on the inbox): the PUT failed, the blob is dirty again, backoff.
        p.on_reply(false, 60_000 * MS);
        assert!(!p.in_flight());
        assert_eq!(p.failures(), 1);
        assert_eq!(p.poll(60_001 * MS), Action::None, "backoff gates");
        assert_eq!(p.next_deadline_ns(), Some(60_000 * MS + 250 * MS), "the timer's deadline");
        assert_eq!(p.poll(60_251 * MS), Action::SendPut(Blob::Prefs));
    }

    /// The loop's timer deadline is the PUT floor after a success and the backoff after a
    /// failure; idle = nothing to arm.
    #[test]
    fn next_deadline_is_the_floor_or_the_backoff() {
        let mut p = Persister::new();
        assert_eq!(p.next_deadline_ns(), None, "idle");
        p.mark_dirty(Blob::Prefs);
        assert_eq!(p.next_deadline_ns(), Some(0), "dirty, no floor yet: due now");
        assert_eq!(p.poll(0), Action::SendPut(Blob::Prefs));
        p.on_put_sent(Blob::Prefs);
        p.mark_dirty(Blob::Prefs);
        p.on_reply(true, 5 * MS);
        assert_eq!(p.next_deadline_ns(), Some(5 * MS + Persister::MIN_PUT_INTERVAL_NS), "floor");
    }

    #[test]
    fn backoff_doubles_and_caps_and_recovery_resets() {
        let mut p = Persister::new();
        let mut now = 0u64;
        p.mark_dirty(Blob::Prefs);
        for expect_failures in 1..=6u8 {
            assert_eq!(p.poll(now), Action::SendPut(Blob::Prefs));
            p.on_put_sent(Blob::Prefs);
            p.on_reply(false, now);
            assert_eq!(p.failures(), expect_failures);
            // Jump past any backoff (cap is 4s).
            now += 5_000 * MS;
        }
        // One success heals everything.
        assert_eq!(p.poll(now), Action::SendPut(Blob::Prefs));
        p.on_put_sent(Blob::Prefs);
        p.on_reply(true, now);
        assert_eq!(p.failures(), 0);
        assert!(p.is_idle());
    }

    /// Two blobs, one PUT at a time: each is written once, and an answer is about the one sent.
    #[test]
    fn two_dirty_blobs_go_one_after_the_other() {
        let mut p = Persister::new();
        p.mark_dirty(Blob::Prefs);
        p.mark_dirty(Blob::Networks);
        assert_eq!(p.poll(0), Action::SendPut(Blob::Networks), "a preference may name one");
        p.on_put_sent(Blob::Networks);
        assert_eq!(p.poll(MS), Action::None);
        assert_eq!(p.on_reply(false, 2 * MS), Some(Blob::Networks));
        let again = 2 * MS + 250 * MS;
        assert_eq!(p.poll(again), Action::SendPut(Blob::Networks), "the failed one is owed");
        p.on_put_sent(Blob::Networks);
        assert_eq!(p.on_reply(true, again), Some(Blob::Networks));
        let next = again + Persister::MIN_PUT_INTERVAL_NS;
        assert_eq!(p.poll(next), Action::SendPut(Blob::Prefs));
        p.on_put_sent(Blob::Prefs);
        assert_eq!(p.on_reply(true, next), Some(Blob::Prefs));
        assert!(p.is_idle());
        assert_eq!(p.on_reply(true, next), None, "nobody asked");
    }

    #[test]
    fn send_refusal_is_a_failure_with_backoff() {
        let mut p = Persister::new();
        p.mark_dirty(Blob::Prefs);
        assert_eq!(p.poll(0), Action::SendPut(Blob::Prefs));
        p.on_send_failed(0);
        assert_eq!(p.poll(1 * MS), Action::None, "backoff after refused send");
        assert!(!p.is_idle(), "still owes a PUT");
        assert_eq!(p.poll(300 * MS), Action::SendPut(Blob::Prefs));
    }
}
