// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the one secret a paste can take (RFC-0094 "A secret", RFC-0138 part 2) — a slot in
//! fixed storage BESIDE the history. Nothing here hands the bytes to the history, so a list or a
//! restore cannot reach them. A secret lives [`LIFE_NS`]; every end overwrites its bytes and
//! leaves its reason for the loop's line ([`Secret::take_end`]).
//!
//! The clock is the caller's: [`NO_CLOCK`] stands for one that did not answer. Then no secret is
//! taken, and one that is held counts as over — it never outlives what can be measured.
//! OWNERS: @ui @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: unit tests below (the bytes); tests/secret.rs (the contract)

use nexus_wire::clipboardd::TEXT_MAX_BYTES;
use zeroize::Zeroize as _;

/// How long a secret can be pasted.
pub const LIFE_NS: u64 = 60_000_000_000;

/// The time of a clock that did not answer.
pub const NO_CLOCK: u64 = u64::MAX;

/// Why a secret ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// Its time was over.
    Time,
    /// Another item became the newest.
    Replaced,
    /// The clipboard was cleared.
    Cleared,
}

impl End {
    /// The reason as the line names it.
    #[must_use]
    pub const fn why(self) -> &'static str {
        match self {
            Self::Time => "time",
            Self::Replaced => "replaced",
            Self::Cleared => "cleared",
        }
    }
}

/// The slot. It stays in place: a move would leave a copy of the bytes behind.
pub struct Secret {
    text: [u8; TEXT_MAX_BYTES],
    /// 0 = nothing is held.
    len: usize,
    seq: u64,
    ends_ns: u64,
    ended: Option<End>,
}

impl Default for Secret {
    fn default() -> Self {
        Self::new()
    }
}

impl Secret {
    /// An empty slot.
    #[must_use]
    pub const fn new() -> Self {
        Self { text: [0; TEXT_MAX_BYTES], len: 0, seq: 0, ends_ns: 0, ended: None }
    }

    /// Holds `text` until [`LIFE_NS`] from now, in place of the one before it. `false`, and
    /// nothing changed, for a text of no or too great a length and without a clock.
    #[must_use]
    pub fn hold(&mut self, text: &str, seq: u64, now_ns: u64) -> bool {
        let Some(ends_ns) = now_ns.checked_add(LIFE_NS) else { return false };
        if !(1..=TEXT_MAX_BYTES).contains(&text.len()) {
            return false;
        }
        self.end(End::Replaced);
        self.text[..text.len()].copy_from_slice(text.as_bytes());
        self.len = text.len();
        self.seq = seq;
        self.ends_ns = ends_ns;
        true
    }

    /// The secret and its `seq`, while it lives.
    #[must_use]
    pub fn read(&self, now_ns: u64) -> Option<(u64, &str)> {
        if self.len == 0 || now_ns >= self.ends_ns {
            return None;
        }
        core::str::from_utf8(&self.text[..self.len]).ok().map(|text| (self.seq, text))
    }

    /// When the loop must end it; `None` = nothing is held.
    #[must_use]
    pub fn deadline(&self) -> Option<u64> {
        (self.len != 0).then_some(self.ends_ns)
    }

    /// Ends a secret whose time is over.
    pub fn expire(&mut self, now_ns: u64) {
        if now_ns >= self.ends_ns {
            self.end(End::Time);
        }
    }

    /// Ends the secret, if one is held: its bytes are overwritten.
    pub fn end(&mut self, why: End) {
        if self.len == 0 {
            return;
        }
        self.text.zeroize();
        self.len = 0;
        self.seq = 0;
        self.ends_ns = 0;
        self.ended = Some(why);
    }

    /// The end nobody has reported yet.
    pub fn take_end(&mut self) -> Option<End> {
        self.ended.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SYNTHETIC: &str = "gulls-at-noon";

    fn held() -> Secret {
        let mut secret = Secret::new();
        assert!(secret.hold(SYNTHETIC, 3, 1_000));
        assert_eq!(&secret.text[..SYNTHETIC.len()], SYNTHETIC.as_bytes());
        secret
    }

    #[test]
    fn every_end_overwrites_the_bytes_and_is_said_once() {
        for why in [End::Time, End::Replaced, End::Cleared] {
            let mut secret = held();
            match why {
                End::Time => secret.expire(1_000 + LIFE_NS),
                other => secret.end(other),
            }
            assert_eq!(secret.text, [0; TEXT_MAX_BYTES], "{why:?}");
            assert_eq!((secret.read(1_001), secret.deadline()), (None, None));
            assert_eq!(secret.take_end(), Some(why));
            assert_eq!(secret.take_end(), None);
            secret.end(End::Cleared);
            assert_eq!(secret.take_end(), None, "nothing was held");
        }
    }

    #[test]
    fn a_shorter_secret_leaves_nothing_of_the_longer_one() {
        let mut secret = held();
        assert!(secret.hold("ab", 4, 2_000));
        assert_eq!(secret.text[2..], [0; TEXT_MAX_BYTES - 2]);
        assert_eq!(secret.read(2_000), Some((4, "ab")));
        assert_eq!(secret.deadline(), Some(2_000 + LIFE_NS), "a new secret has its own minute");
        assert_eq!(secret.take_end(), Some(End::Replaced));
    }

    #[test]
    fn test_reject_a_secret_without_a_clock_or_a_length() {
        let mut secret = held();
        assert!(!secret.hold("ab", 4, NO_CLOCK));
        assert!(!secret.hold("", 4, 0));
        assert!(!secret.hold(&"x".repeat(TEXT_MAX_BYTES + 1), 4, 0));
        assert_eq!(secret.read(1_000), Some((3, SYNTHETIC)), "a refused write changes nothing");
        assert_eq!(secret.read(NO_CLOCK), None, "what cannot be measured is over");
    }
}
