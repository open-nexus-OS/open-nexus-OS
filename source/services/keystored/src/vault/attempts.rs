// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The attempts at a login password (RFC-0138 part 2): the count on the disk, and the
//!   wait it asks for — whose end lives in memory and begins anew with every start
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable (service-internal; the count's record is `credential::encode_tries`)
//! TEST_COVERAGE: unit tests below (the wait's length, a look, a new start, a forgotten user);
//!   tests/vault_user_contract.rs through the vault
//!
//! PUBLIC API:
//!   - wait_seconds: five free, then `min(3600, 30 << (failed - 5))`
//!   - failed: the count as the store has it — an error if the store did not answer
//!   - Waits::left / begin / forget: the ends of the waits
//!
//! INVARIANTS:
//!   - A count that cannot be read is never 0: a record that does not open counts as five, a
//!     store that failed is an error.
//!   - A wait is never shorter than its count asks for. Its end is known for a count this
//!     start has seen; for any other count — after a start, after the table forgot the user —
//!     it begins anew in full at the first look.
//!   - The table is bounded; who falls out of it waits in full again, never less.
//!   - Nothing is ever wiped because of wrong attempts.
//!
//! ADR: docs/adr/0117 (secrets live in one process), RFC-0138

extern crate alloc;

use alloc::vec::Vec;

use super::credential::{self, Found, Slot, UserId, UserShelf};
use super::VaultError;

/// Wrong attempts in a row that cost no wait.
pub const FREE_ATTEMPTS: u8 = 5;
/// The longest wait, in seconds.
pub const MAX_WAIT_S: u32 = 3600;
/// Users whose wait's end is remembered.
pub const MAX_WAITS: usize = 8;

const FIRST_WAIT_S: u32 = 30;
const NS_PER_S: u64 = 1_000_000_000;

/// Seconds to wait before the next attempt is taken, after `failed` wrong ones in a row.
#[must_use]
pub const fn wait_seconds(failed: u8) -> u32 {
    if failed < FREE_ATTEMPTS {
        return 0;
    }
    let doublings = failed - FREE_ATTEMPTS;
    // 30 << 7 is past the hour already.
    if doublings >= 7 {
        return MAX_WAIT_S;
    }
    let wait = FIRST_WAIT_S << doublings;
    if wait > MAX_WAIT_S {
        MAX_WAIT_S
    } else {
        wait
    }
}

/// The wrong attempts in a row as the store has them: 0 only if it said that there is no
/// record or the record says so. A record that does not open counts as five.
pub fn failed(users: &mut dyn UserShelf, user: &UserId) -> Result<u8, VaultError> {
    Ok(match users.slot(user, Slot::Tries)? {
        Found::Absent => 0,
        Found::Bytes(bytes) => credential::decode_tries(&bytes).unwrap_or(FREE_ATTEMPTS),
        Found::Unreadable => FREE_ATTEMPTS,
    })
}

struct Waiting {
    user: [u8; 32],
    /// The count this wait was begun for.
    failed: u8,
    until_ns: u64,
}

/// The ends of the waits, for this start.
#[derive(Default)]
pub struct Waits {
    known: Vec<Waiting>,
}

impl Waits {
    /// No wait known.
    #[must_use]
    pub const fn new() -> Self {
        Self { known: Vec::new() }
    }

    /// Seconds until the next attempt of `user` is taken, whose count is `failed`; the flag
    /// says that the wait began with this look (it is said once then).
    pub fn left(&mut self, user: &UserId, failed: u8, now_ns: u64) -> (u32, bool) {
        if wait_seconds(failed) == 0 {
            self.forget(user);
            return (0, false);
        }
        let known = self.known.iter().find(|w| w.user == *user.digest() && w.failed == failed);
        match known {
            Some(waiting) => {
                let left = waiting.until_ns.saturating_sub(now_ns).div_ceil(NS_PER_S);
                (u32::try_from(left).unwrap_or(MAX_WAIT_S).min(MAX_WAIT_S), false)
            }
            // A count this start has not seen: the whole wait, from now.
            None => (self.begin(user, failed, now_ns), true),
        }
    }

    /// Begins the wait `failed` asks for at `now_ns` and returns its seconds (0: none).
    pub fn begin(&mut self, user: &UserId, failed: u8, now_ns: u64) -> u32 {
        self.forget(user);
        let wait = wait_seconds(failed);
        if wait == 0 {
            return 0;
        }
        if self.known.len() >= MAX_WAITS {
            // Whoever is nearest to his end goes: he waits in full again, never less.
            let nearest = (0..self.known.len()).min_by_key(|at| self.known[*at].until_ns);
            if let Some(at) = nearest {
                self.known.swap_remove(at);
            }
        }
        let until_ns = now_ns.saturating_add(u64::from(wait) * NS_PER_S);
        self.known.push(Waiting { user: *user.digest(), failed, until_ns });
        wait
    }

    /// Forgets `user`'s wait (a right password, or the password is gone).
    pub fn forget(&mut self, user: &UserId) {
        self.known.retain(|w| w.user != *user.digest());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ada() -> UserId {
        UserId::of(b"ada")
    }

    #[test]
    fn five_are_free_then_the_wait_doubles_up_to_an_hour() {
        for failed in 0..5 {
            assert_eq!(wait_seconds(failed), 0);
        }
        let waits: Vec<u32> = (5..=13).map(wait_seconds).collect();
        assert_eq!(waits, [30, 60, 120, 240, 480, 960, 1920, 3600, 3600]);
        assert_eq!(wait_seconds(u8::MAX), 3600);
    }

    #[test]
    fn a_look_counts_down_and_never_begins_twice() {
        let mut waits = Waits::new();
        assert_eq!(waits.left(&ada(), 4, 0), (0, false));
        assert_eq!(waits.begin(&ada(), 5, 10 * NS_PER_S), 30);
        assert_eq!(waits.left(&ada(), 5, 10 * NS_PER_S), (30, false));
        assert_eq!(waits.left(&ada(), 5, 10 * NS_PER_S + 1), (30, false));
        assert_eq!(waits.left(&ada(), 5, 39 * NS_PER_S), (1, false));
        assert_eq!(waits.left(&ada(), 5, 40 * NS_PER_S), (0, false));
        assert_eq!(waits.left(&ada(), 5, 90 * NS_PER_S), (0, false), "it is over, not anew");
    }

    #[test]
    fn test_reject_a_wait_cut_short_by_a_start_or_by_the_tables_bound() {
        // A start: nothing is known, the count is on the disk — the whole wait, from the look.
        let mut waits = Waits::new();
        assert_eq!(waits.left(&ada(), 7, 500 * NS_PER_S), (120, true));
        assert_eq!(waits.left(&ada(), 7, 501 * NS_PER_S), (119, false));
        // Another count than the one the wait was begun for: anew, in full.
        assert_eq!(waits.left(&ada(), 8, 502 * NS_PER_S), (240, true));
        // More users than the table holds: who fell out (the nearest to his end) waits in
        // full again.
        for n in 0..MAX_WAITS as u8 {
            let _ = waits.begin(&UserId::of(&[n]), 12, 600 * NS_PER_S);
        }
        assert_eq!(waits.known.len(), MAX_WAITS);
        assert_eq!(waits.left(&ada(), 8, 700 * NS_PER_S), (240, true));
        // A right password ends it.
        waits.forget(&ada());
        assert_eq!(waits.left(&ada(), 0, 701 * NS_PER_S), (0, false));
    }

    #[test]
    fn a_count_at_its_ceiling_still_begins_a_wait() {
        let mut waits = Waits::new();
        assert_eq!(waits.begin(&ada(), u8::MAX, 0), 3600);
        assert_eq!(waits.left(&ada(), u8::MAX, 3600 * NS_PER_S), (0, false));
        assert_eq!(waits.begin(&ada(), u8::MAX, 3600 * NS_PER_S), 3600);
        assert_eq!(waits.left(&ada(), u8::MAX, 3601 * NS_PER_S), (3599, false));
    }
}
