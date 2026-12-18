// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The present-ack window (RFC-0093 §5, TASK-0324 P6-b). Every present carries a
//! strictly increasing `seq`; gpud echoes it in the ack. A credit exists ONLY for a seq that is
//! outstanding — an unknown or already-acked seq is named, never credited, never "forgotten".
//! This replaces the in-flight LEASE: `frames_in_flight` used to be a counter that any 5-byte
//! `STATUS_OK` reply decremented, with a wall-clock lease that reset it to zero when acks went
//! quiet — a "credit without evidence" path that could never tell a lost ack from a slow one.
//! Beside the ack, gpud reports a present DRAWN when its reads of client slots are done
//! (RFC-0114 §5, TASK-0355 P2): the READ floor — every present up to it drawn or acked — is when
//! a client's other slots are free; the ack stays the frame clock and the in-flight gate, and a
//! drawn notice is never a completion (`is_frame_completion`).
//! OWNERS: @ui @runtime
//! STATUS: Production (host-tested)
//! API_STABILITY: Internal
//! TEST_COVERAGE: unit tests below and `present_acks_tests.rs` (the read floor, the drawn
//! notice's rejects, its release through the slot ledger) — `cargo test -p windowd`. A crate-root
//! module like `presentation_state`: the compositor is OS-only, and a negative test that never
//! compiles proves nothing.

/// Presents that may be outstanding at once (RFC-0093 §5: "window ≤ 64 outstanding").
pub(crate) const WINDOW: usize = 64;

/// WHEN `OP_REVEAL` is sent (RFC-0093 §5, TASK-0065B): the desktop is complete (wallpaper,
/// cursor, first present) AND the session's desktop surface — the greeter, or the shell of an
/// already-active session — has presented its first frame. The frame that reveals the desktop
/// therefore contains the login: the desktop never flashes before it. Two facts, in either
/// order (the greeter may present before the first framebuffer write); ONE request.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RevealGate {
    display_complete: bool,
    session_content: bool,
    requested: bool,
    revealed: bool,
}

impl RevealGate {
    pub(crate) const fn new() -> Self {
        Self { display_complete: false, session_content: false, requested: false, revealed: false }
    }

    /// The desktop is composed and presented (first framebuffer write). `true` = request now.
    pub(crate) fn display_complete(&mut self) -> bool {
        self.display_complete = true;
        self.take()
    }

    /// The session's desktop surface presented a frame. `true` = request now.
    pub(crate) fn session_content(&mut self) -> bool {
        self.session_content = true;
        self.take()
    }

    /// The frame that revealed the desktop was acked (`STATUS_REVEALED`): it is on the glass.
    /// Only a requested reveal is ever acked (`PresentWindow::take_reveal`).
    pub(crate) fn revealed(&mut self) {
        self.revealed = self.requested;
    }

    /// The display shows the desktop: its reveal frame is on the glass (the splash held every
    /// frame before it). The desktop's motions start with the first frame after it — an
    /// entrance played behind the splash, or while the reveal frame is still on its way, is
    /// never seen (the greeter's clock and login).
    pub(crate) const fn shown(&self) -> bool {
        self.revealed
    }

    fn take(&mut self) -> bool {
        if self.requested || !self.display_complete || !self.session_content {
            return false;
        }
        self.requested = true;
        true
    }
}

/// Whether a gpud reply is a display-ring COMPLETION — the compositor loop's frame clock
/// (TASK-0324 P7-c): every reply but a drawn notice, which says only that a present's reads are
/// done (RFC-0114 §5) — it never ticks an animation, flushes a pulse or moves the clock.
pub(crate) fn is_frame_completion(reply: &[u8]) -> bool {
    nexus_display_proto::decode_present_drawn(reply).is_none()
}

/// What an ack (or a drawn notice) did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// The seq was outstanding (undrawn, for a drawn notice): credited once.
    Credited,
    /// The seq was never issued, lies outside the window, or before the last reset.
    Unknown,
    /// The seq was issued and already acked once (or reported drawn, or acked, before).
    Duplicate,
}

/// Sequence-tracked present accounting.
#[derive(Debug, Clone)]
pub(crate) struct PresentWindow {
    /// Last seq handed to a present (0 = none yet; seqs start at 1).
    last_issued: u32,
    /// Bit `i` set ⇔ seq `base + i` is outstanding, where `base = last_issued − WINDOW + 1`
    /// clamped to 1. Presents older than the window are, by construction, acked or lost.
    outstanding: u64,
    /// Same bit layout: seq `base + i` is neither reported drawn nor acked — a frame that may
    /// still read the slots it names. A subset of `outstanding` (the ack clears both).
    undrawn: u64,
    /// Seqs at or below this were issued before the last client reset: nothing on a client
    /// that is gone can be acked, so an ack for them is `Unknown` — never a stale credit.
    floor: u32,
    /// Whether `OP_REVEAL` was sent, so a `STATUS_REVEALED` ack is expected exactly once.
    reveal_requested: bool,
    reveal_seen: bool,
}

impl PresentWindow {
    pub(crate) const fn new() -> Self {
        Self {
            last_issued: 0,
            outstanding: 0,
            undrawn: 0,
            floor: 0,
            reveal_requested: false,
            reveal_seen: false,
        }
    }

    /// A window whose first present carries `seed + 1` — acks at or below `seed` are unknown.
    /// The compositor seeds it with the milliseconds since boot (RFC-0112): presents leave far
    /// slower than one a millisecond on average, so a restarted compositor's seqs run past every
    /// seq its predecessor sent, and gpud's frees stamped with those retire with its first frames.
    pub(crate) const fn starting_after(seed: u32) -> Self {
        let mut w = Self::new();
        w.last_issued = seed;
        w.floor = seed;
        w
    }

    /// Seq the NEXT present will carry.
    pub(crate) fn next_seq(&self) -> u32 {
        self.last_issued.wrapping_add(1).max(1)
    }

    /// Record that a present with `next_seq()` was sent. `None` when the window is full — the
    /// caller keeps its damage pending and retries on the next tick (backpressure, not a drop).
    pub(crate) fn issue(&mut self) -> Option<u32> {
        if self.in_flight() >= WINDOW as u32 {
            return None;
        }
        let seq = self.next_seq();
        self.outstanding = (self.outstanding << 1) | 1;
        self.undrawn = (self.undrawn << 1) | 1;
        self.last_issued = seq;
        Some(seq)
    }

    fn slot(&self, seq: u32) -> Option<u32> {
        if seq <= self.floor || seq > self.last_issued {
            return None;
        }
        let age = self.last_issued - seq;
        (age < WINDOW as u32).then_some(age)
    }

    /// Apply an ack for `seq`.
    pub(crate) fn ack(&mut self, seq: u32) -> Verdict {
        let Some(age) = self.slot(seq) else {
            return Verdict::Unknown;
        };
        let bit = 1u64 << age;
        if self.outstanding & bit == 0 {
            return Verdict::Duplicate;
        }
        self.outstanding &= !bit;
        self.undrawn &= !bit;
        Verdict::Credited
    }

    /// Apply gpud's drawn notice for `seq` (RFC-0114 §5): its reads are done. Credited once, only
    /// for an outstanding undrawn present; never touches the in-flight gate or `retired()` — the
    /// ack stays the frame clock.
    pub(crate) fn drawn(&mut self, seq: u32) -> Verdict {
        let Some(age) = self.slot(seq) else {
            return Verdict::Unknown;
        };
        let bit = 1u64 << age;
        if self.undrawn & bit == 0 {
            return Verdict::Duplicate;
        }
        self.undrawn &= !bit;
        Verdict::Credited
    }

    /// Presents sent and not yet acked.
    pub(crate) fn in_flight(&self) -> u32 {
        self.outstanding.count_ones()
    }

    pub(crate) fn last_issued(&self) -> u32 {
        self.last_issued
    }

    /// The newest present every present up to which has been acked (landed). With nothing
    /// outstanding, and after a reset, the last issued. The runtime releases at the read floor
    /// (`read_floor`); this ack floor is the tests' oracle that the read floor never falls below
    /// it.
    #[cfg(test)]
    pub(crate) fn retired(&self) -> u32 {
        self.floor_below(self.outstanding)
    }

    /// The READ floor (RFC-0114 §5): the newest present every present up to which gpud reported
    /// drawn or acked — no frame up to it reads a client slot any more. With nothing undrawn, and
    /// after a reset, the last issued. Never below `retired()` (`undrawn ⊆ outstanding`).
    pub(crate) fn read_floor(&self) -> u32 {
        self.floor_below(self.undrawn)
    }

    /// The present just before the oldest one set in `mask`; with none set, the last issued.
    fn floor_below(&self, mask: u64) -> u32 {
        if mask == 0 {
            return self.last_issued;
        }
        // The oldest present set is the highest set bit's age.
        let oldest_age = 63 - mask.leading_zeros();
        self.last_issued.wrapping_sub(oldest_age).wrapping_sub(1)
    }

    /// windowd sent `OP_REVEAL`: the next `STATUS_REVEALED` ack is legitimate.
    pub(crate) fn request_reveal(&mut self) {
        self.reveal_requested = true;
    }

    /// A `STATUS_REVEALED` ack arrived. `true` exactly once, and only after a request — a
    /// reveal nobody asked for is a protocol violation, not a reveal.
    pub(crate) fn take_reveal(&mut self) -> bool {
        if !self.reveal_requested || self.reveal_seen {
            return false;
        }
        self.reveal_seen = true;
        true
    }

    /// The gpud client was reset: nothing issued so far can be acked any more — a late ack
    /// for a pre-reset seq is `Unknown`, not a credit through the side door. Seqs keep
    /// climbing; nothing is ever reused.
    pub(crate) fn reset(&mut self) {
        self.outstanding = 0;
        self.undrawn = 0;
        self.floor = self.last_issued;
    }
}

#[cfg(test)]
#[path = "present_acks_tests.rs"]
mod read_floor_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC-0112: a seeded window starts past its seed, never acks a seq at or below it.
    #[test]
    fn a_seeded_window_runs_past_its_predecessor() {
        let mut w = PresentWindow::starting_after(60_000);
        assert_eq!(w.retired(), 60_000);
        assert_eq!(w.issue(), Some(60_001));
        assert_eq!(w.ack(42), Verdict::Unknown, "a predecessor's seq");
        assert_eq!(w.ack(60_000), Verdict::Unknown);
        assert_eq!(w.ack(60_001), Verdict::Credited);
        assert_eq!(w.retired(), 60_001);
    }

    /// RFC-0114 §5: a frame is retired once it and every frame before it were acked — an ack
    /// out of order retires nothing past the oldest frame still in flight.
    #[test]
    fn retired_is_the_newest_frame_with_nothing_older_in_flight() {
        let mut w = PresentWindow::new();
        assert_eq!(w.retired(), 0, "nothing issued: nothing to read");
        for _ in 0..3 {
            w.issue();
        }
        assert_eq!(w.retired(), 0, "1..=3 in flight");
        assert_eq!(w.ack(2), Verdict::Credited);
        assert_eq!(w.retired(), 0, "1 still in flight: 2 retired, but not before 1");
        assert_eq!(w.ack(1), Verdict::Credited);
        assert_eq!(w.retired(), 2);
        assert_eq!(w.ack(3), Verdict::Credited);
        assert_eq!(w.retired(), 3);
        w.issue();
        w.reset();
        assert_eq!(w.retired(), 4, "a reset retires everything issued");
    }

    #[test]
    fn issue_ack_roundtrip_credits_exactly_once() {
        let mut w = PresentWindow::new();
        let a = w.issue().unwrap();
        let b = w.issue().unwrap();
        assert_eq!((a, b), (1, 2));
        assert_eq!(w.in_flight(), 2);
        assert_eq!(w.ack(1), Verdict::Credited);
        assert_eq!(w.in_flight(), 1);
        assert_eq!(w.ack(2), Verdict::Credited);
        assert_eq!(w.in_flight(), 0);
    }

    /// An ack for a seq that was never issued is named, never credited — the class of "any
    /// 5-byte OK reply is a present completion" that corrupted the in-flight count.
    #[test]
    fn test_reject_unknown_ack_seq() {
        let mut w = PresentWindow::new();
        assert_eq!(w.ack(1), Verdict::Unknown, "nothing issued yet");
        w.issue();
        assert_eq!(w.ack(2), Verdict::Unknown, "ahead of the last issued");
        assert_eq!(w.ack(0xC0DE_0001), Verdict::Unknown, "a cursor magic is never a present");
        assert_eq!(w.in_flight(), 1, "unknown acks never touch the credit");
    }

    #[test]
    fn test_reject_duplicate_ack() {
        let mut w = PresentWindow::new();
        w.issue();
        assert_eq!(w.ack(1), Verdict::Credited);
        assert_eq!(w.ack(1), Verdict::Duplicate);
        assert_eq!(w.in_flight(), 0, "a duplicate does not go negative");
    }

    /// The window bounds outstanding presents at 64; issuing more is backpressure.
    #[test]
    fn window_bounds_outstanding_presents() {
        let mut w = PresentWindow::new();
        for _ in 0..WINDOW {
            assert!(w.issue().is_some());
        }
        assert_eq!(w.issue(), None, "65th present is refused, not silently dropped");
        assert_eq!(w.ack(1), Verdict::Credited, "the oldest is still in the window");
        assert!(w.issue().is_some(), "a credit frees a slot");
        assert_eq!(w.ack(1), Verdict::Unknown, "seq 1 has now aged out of the window");
    }

    /// After the gpud client is reset nothing outstanding can be acked: a late ack for a seq
    /// issued BEFORE the reset must not credit — that would be the "credit without evidence"
    /// path back in through the side door. The seq counter keeps climbing (never reused).
    #[test]
    fn test_reject_ack_after_reset() {
        let mut w = PresentWindow::new();
        w.issue();
        w.issue();
        assert_eq!(w.in_flight(), 2);
        w.reset();
        assert_eq!(w.in_flight(), 0);
        assert_eq!(w.ack(1), Verdict::Unknown, "a pre-reset seq is not outstanding any more");
        assert_eq!(w.ack(2), Verdict::Unknown);
        assert_eq!(w.issue(), Some(3), "seqs are never reused across a reset");
        assert_eq!(w.last_issued(), 3);
    }

    /// `last_issued` is the loop-cadence telemetry: presents sent, monotone.
    #[test]
    fn last_issued_tracks_the_newest_seq() {
        let mut w = PresentWindow::new();
        assert_eq!(w.last_issued(), 0);
        w.issue();
        w.issue();
        assert_eq!(w.last_issued(), 2);
        w.ack(1);
        assert_eq!(w.last_issued(), 2, "acks never move the issue counter");
    }

    /// The bare desktop (wallpaper + cursor) is not revealed: without the session's first
    /// frame the reveal would flash the desktop before the login (TASK-0065B).
    #[test]
    fn test_reject_reveal_before_session_content() {
        let mut g = RevealGate::new();
        assert!(!g.display_complete(), "desktop complete, no session frame yet");
        assert!(!g.display_complete(), "repeating the fact changes nothing");
    }

    /// A session frame before the desktop is composed cannot reveal either: the frame that
    /// reveals must be a presented desktop frame.
    #[test]
    fn test_reject_reveal_before_display_complete() {
        let mut g = RevealGate::new();
        assert!(!g.session_content(), "greeter frame, desktop not composed yet");
    }

    /// Both facts, either order: the request fires on the second fact, exactly once.
    #[test]
    fn reveal_requested_once_when_both_facts_hold() {
        let mut g = RevealGate::new();
        assert!(!g.display_complete());
        assert!(g.session_content(), "second fact requests");
        assert!(!g.session_content(), "once");
        assert!(!g.display_complete(), "once");
        let mut g = RevealGate::new();
        assert!(!g.session_content());
        assert!(g.display_complete(), "either order");
    }

    /// The desktop's entrance waits for the reveal frame on the glass: not shown while either
    /// fact is missing, nor while the reveal frame is on its way; shown from its ack on, for good.
    #[test]
    fn test_reject_desktop_motion_before_the_reveal() {
        let mut g = RevealGate::new();
        g.revealed();
        assert!(!g.shown(), "an ack nobody asked for shows nothing");
        assert!(!g.session_content());
        assert!(!g.shown(), "the greeter presented; the splash still holds");
        assert!(g.display_complete());
        assert!(!g.shown(), "the reveal frame is on its way, not on the glass");
        g.revealed();
        assert!(g.shown(), "its ack: the desktop is on the glass");
        assert!(!g.display_complete());
        assert!(g.shown(), "it stays shown");
    }

    /// A `STATUS_REVEALED` that nobody asked for is a violation, and a second one is too.
    #[test]
    fn test_reject_reveal_without_handshake() {
        let mut w = PresentWindow::new();
        assert!(!w.take_reveal(), "no OP_REVEAL was sent");
        w.request_reveal();
        assert!(w.take_reveal());
        assert!(!w.take_reveal(), "revealed exactly once");
    }
}
