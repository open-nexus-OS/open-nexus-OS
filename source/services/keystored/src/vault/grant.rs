// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The grants a right login password gives (RFC-0138 part 2): at most four, in memory
//!   only, each for one use by one sender for one user and one purpose within 30 seconds
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable (service-internal; the grant's wire form is `nexus_wire::vault::user`)
//! TEST_COVERAGE: unit tests below (zero, one use, wrong hands, age, the fifth, the ends);
//!   tests/vault_user_contract.rs through the vault
//!
//! PUBLIC API:
//!   - Grants::make: a grant from 16 random bytes; a fifth ends the oldest
//!   - Grants::take: the one use — `Some` only for the right sender, user, purpose and age
//!   - Grants::end_user / end_reveal / expire: the other ends
//!   - Grants::next_end: when the oldest grant ends (the loop's declared deadline)
//!
//! INVARIANTS:
//!   - A grant is as good as the password for 30 seconds: its bytes are compared in constant
//!     time, over every living grant, with no early exit; sender, user digest, purpose and age
//!     are folded into the same answer.
//!   - A token that matches ends its grant, whatever else matched: one use, and a grant that
//!     was shown by the wrong sender or for the wrong purpose is dead.
//!   - All zero is "no grant" on the wire: it is never made and never taken.
//!   - A reveal grant holds the user's vault key until its use or end; ending wipes it and the
//!     token. Nothing here has `Debug`.
//!   - The age is checked at the take as well: a deadline that runs late opens nothing.
//!
//! ADR: docs/adr/0117 (secrets live in one process), RFC-0138

use nexus_wire::vault::user::{Grant, Purpose, GRANT_LEN};
use zeroize::Zeroizing;

use super::credential::{UserId, UserKey};

/// How long a grant lives, in nanoseconds of the kernel's clock.
pub const TTL_NS: u64 = 30 * 1_000_000_000;
/// Most grants alive at once.
pub const MAX_ALIVE: usize = 4;

struct Live {
    token: Zeroizing<[u8; GRANT_LEN]>,
    /// The kernel's sender id of who proved.
    sender: u64,
    user: UserId,
    purpose: Purpose,
    born_ns: u64,
    /// A reveal grant's vault key.
    key: Option<UserKey>,
}

/// What a taken grant leaves: a reveal grant's vault key. No `Debug`; wiped on drop.
pub struct Taken {
    key: Option<UserKey>,
}

impl Taken {
    /// The user's vault key, if the grant was a reveal grant.
    #[must_use]
    pub fn key(&self) -> Option<&UserKey> {
        self.key.as_ref()
    }
}

/// The living grants.
pub struct Grants {
    live: [Option<Live>; MAX_ALIVE],
}

impl Default for Grants {
    fn default() -> Self {
        Self::new()
    }
}

/// 1 if the slices are equal, else 0; the time depends on their length only.
fn same(a: &[u8], b: &[u8]) -> u8 {
    if a.len() != b.len() {
        return 0;
    }
    let diff = a.iter().zip(b).fold(0u8, |all, (x, y)| all | (x ^ y));
    u8::from(core::hint::black_box(diff) == 0)
}

const fn purpose_byte(purpose: Purpose) -> u8 {
    match purpose {
        Purpose::Login => 1,
        Purpose::Reveal => 2,
    }
}

impl Grants {
    /// No grant.
    #[must_use]
    pub const fn new() -> Self {
        Self { live: [None, None, None, None] }
    }

    /// Makes a grant of `token` (16 fresh random bytes) for `sender`, `user` and `purpose`.
    /// `None` — and nothing made — for an all-zero token or one that lives already: that is no
    /// entropy. With four alive the oldest ends.
    #[must_use]
    pub fn make(
        &mut self,
        token: &[u8; GRANT_LEN],
        sender: u64,
        user: UserId,
        purpose: Purpose,
        key: Option<UserKey>,
        now_ns: u64,
    ) -> Option<Grant> {
        let token = Zeroizing::new(*token);
        let grant = Grant::new(*token);
        let lives = self.live.iter().flatten().any(|live| same(&*live.token, &*token) == 1);
        if grant.is_none() || lives {
            return None;
        }
        let free = self.live.iter().position(Option::is_none);
        let oldest = || {
            let born = |slot: &Option<Live>| slot.as_ref().map_or(0, |live| live.born_ns);
            (0..MAX_ALIVE).min_by_key(|at| born(&self.live[*at]))
        };
        let at = free.or_else(oldest)?;
        self.live[at] = Some(Live { token, sender, user, purpose, born_ns: now_ns, key });
        Some(grant)
    }

    /// The one use of a grant. `Some` only if `token` lives, was made for `sender` (for a login
    /// check: the prover), `user` and `purpose`, and is younger than 30 seconds. A token that
    /// lives ends here either way.
    #[must_use]
    pub fn take(
        &mut self,
        token: &Grant,
        sender: u64,
        user: &UserId,
        purpose: Purpose,
        now_ns: u64,
    ) -> Option<Taken> {
        let mut hit = None;
        let mut whole = 0u8;
        for (at, slot) in self.live.iter().enumerate() {
            let Some(live) = slot else { continue };
            let young = u8::from(now_ns.saturating_sub(live.born_ns) < TTL_NS);
            let rest = same(&live.sender.to_le_bytes(), &sender.to_le_bytes())
                & same(live.user.digest(), user.digest())
                & same(&[purpose_byte(live.purpose)], &[purpose_byte(purpose)])
                & young;
            if same(&*live.token, token.bytes()) == 1 {
                hit = Some(at);
                whole = rest;
            }
        }
        // Ended whatever `whole` says; the key and the token are wiped when `live` drops.
        let live = self.live.get_mut(hit?)?.take()?;
        (whole == 1 && !token.is_none()).then_some(Taken { key: live.key })
    }

    /// Ends every grant of `user` (his password was set, changed or removed).
    pub fn end_user(&mut self, user: &UserId) {
        for slot in &mut self.live {
            if slot.as_ref().is_some_and(|live| same(live.user.digest(), user.digest()) == 1) {
                *slot = None;
            }
        }
    }

    /// Ends every reveal grant (the active user changed).
    pub fn end_reveal(&mut self) {
        for slot in &mut self.live {
            if slot.as_ref().is_some_and(|live| live.purpose == Purpose::Reveal) {
                *slot = None;
            }
        }
    }

    /// Ends every grant that is 30 seconds old at `now_ns`.
    pub fn expire(&mut self, now_ns: u64) {
        for slot in &mut self.live {
            if slot.as_ref().is_some_and(|live| now_ns.saturating_sub(live.born_ns) >= TTL_NS) {
                *slot = None;
            }
        }
    }

    /// When the oldest living grant ends; `None` while none lives.
    #[must_use]
    pub fn next_end(&self) -> Option<u64> {
        self.live.iter().flatten().map(|live| live.born_ns.saturating_add(TTL_NS)).min()
    }

    /// How many grants live.
    #[must_use]
    pub fn alive(&self) -> usize {
        self.live.iter().flatten().count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GREETER: u64 = 0x61;
    const SEC: u64 = 1_000_000_000;

    fn user(name: &[u8]) -> UserId {
        UserId::of(name)
    }

    fn made(grants: &mut Grants, byte: u8, purpose: Purpose, now: u64) -> Grant {
        let key = (purpose == Purpose::Reveal).then(|| UserKey::new(Zeroizing::new([byte; 32])));
        grants.make(&[byte; GRANT_LEN], GREETER, user(b"ada"), purpose, key, now).unwrap()
    }

    #[test]
    fn a_grant_is_taken_once_by_its_sender_for_its_user_and_purpose() {
        let mut grants = Grants::new();
        let grant = made(&mut grants, 7, Purpose::Reveal, 5 * SEC);
        assert_eq!((grants.alive(), grants.next_end()), (1, Some(35 * SEC)));
        let taken = grants.take(&grant, GREETER, &user(b"ada"), Purpose::Reveal, 6 * SEC);
        assert!(taken.is_some_and(|t| t.key().is_some_and(|k| k.bytes() == &[7; 32])));
        assert_eq!((grants.alive(), grants.next_end()), (0, None));
        assert!(grants.take(&grant, GREETER, &user(b"ada"), Purpose::Reveal, 6 * SEC).is_none());
    }

    #[test]
    fn test_reject_a_grant_in_the_wrong_hands_and_it_ends() {
        type Wrong = (u64, &'static [u8], Purpose, u64);
        let wrong: [Wrong; 5] = [
            (GREETER + 1, b"ada", Purpose::Login, SEC),
            (GREETER, b"bob", Purpose::Login, SEC),
            (GREETER, b"ada", Purpose::Reveal, SEC),
            (GREETER, b"ada", Purpose::Login, 30 * SEC),
            (GREETER, b"ada", Purpose::Login, u64::MAX),
        ];
        for (sender, name, purpose, now) in wrong {
            let mut grants = Grants::new();
            let grant = made(&mut grants, 9, Purpose::Login, 0);
            assert!(grants.take(&grant, sender, &user(name), purpose, now).is_none());
            assert_eq!(grants.alive(), 0, "a grant that was shown is used up");
            assert!(grants.take(&grant, GREETER, &user(b"ada"), Purpose::Login, SEC).is_none());
        }
        // A token nobody was given ends nothing.
        let mut grants = Grants::new();
        let grant = made(&mut grants, 9, Purpose::Login, 0);
        let guess = Grant::new([8; GRANT_LEN]);
        assert!(grants.take(&guess, GREETER, &user(b"ada"), Purpose::Login, SEC).is_none());
        assert_eq!(grants.alive(), 1);
        assert!(grants.take(&grant, GREETER, &user(b"ada"), Purpose::Login, 29 * SEC).is_some());
    }

    #[test]
    fn test_reject_the_zero_grant_and_a_repeated_token() {
        let mut grants = Grants::new();
        let ada = user(b"ada");
        assert!(grants.make(&[0; GRANT_LEN], GREETER, ada, Purpose::Login, None, 0).is_none());
        assert!(grants.take(&Grant::NONE, GREETER, &ada, Purpose::Login, 0).is_none());
        let _ = made(&mut grants, 3, Purpose::Login, 0);
        assert!(grants.make(&[3; GRANT_LEN], GREETER, ada, Purpose::Login, None, 1).is_none());
        assert_eq!(grants.alive(), 1);
    }

    #[test]
    fn a_fifth_grant_ends_the_oldest_and_the_ends_end() {
        let mut grants = Grants::new();
        let first = made(&mut grants, 1, Purpose::Login, SEC);
        let second = made(&mut grants, 2, Purpose::Reveal, 2 * SEC);
        for byte in 3..=5 {
            let _ = made(&mut grants, byte, Purpose::Login, u64::from(byte) * SEC);
        }
        assert_eq!(grants.alive(), MAX_ALIVE);
        assert!(grants.take(&first, GREETER, &user(b"ada"), Purpose::Login, 6 * SEC).is_none());
        assert_eq!((grants.alive(), grants.next_end()), (MAX_ALIVE, Some(32 * SEC)));

        grants.end_reveal();
        assert_eq!((grants.alive(), grants.next_end()), (3, Some(33 * SEC)));
        assert!(grants.take(&second, GREETER, &user(b"ada"), Purpose::Reveal, 6 * SEC).is_none());
        grants.expire(33 * SEC - 1);
        assert_eq!(grants.alive(), 3);
        grants.expire(34 * SEC);
        assert_eq!((grants.alive(), grants.next_end()), (1, Some(35 * SEC)));
        grants.end_user(&user(b"bob"));
        assert_eq!(grants.alive(), 1);
        grants.end_user(&user(b"ada"));
        assert_eq!((grants.alive(), grants.next_end()), (0, None));
    }
}
