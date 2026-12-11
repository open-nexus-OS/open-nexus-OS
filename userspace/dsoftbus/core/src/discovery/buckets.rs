// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: Token buckets refilled lazily on arrival, with NO deadline (RFC-0128 §5, D2.16): dropped work
//! is never deferred, so a refill timer would only add wakes. A bucket holds "time credit": each token
//! costs `per_token_ns`, the credit grows with elapsed time up to `burst · per_token_ns`. Also the MSG1
//! per-source table (≤ 16, LRU) — it only ever holds sources of admitted peers.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: userspace/dsoftbus/core/tests/discovery_hardening.rs, userspace/dsoftbus/core/tests/obs_codec.rs
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use super::{Ipv4, MS};

/// Discovery, global: 10/s, burst 20.
pub const DISCOVERY_PER_TOKEN_NS: u64 = 100 * MS;
pub const DISCOVERY_BURST: u32 = 20;
/// MSG1 per source address: 1 per 10 s, burst 3 (≤ 3 per 30 s).
pub const MSG1_PER_TOKEN_NS: u64 = 10_000 * MS;
pub const MSG1_BURST: u32 = 3;
/// Sources the MSG1 table tracks (= the peer table's capacity); above it the least recently used goes.
pub const MSG1_SOURCES: usize = 16;
/// Obs requests per remote principal: 4/s, burst 8.
pub const OBS_PER_TOKEN_NS: u64 = 250 * MS;
pub const OBS_BURST: u32 = 8;

/// A lazily refilled token bucket (no deadline: refilled when a request arrives).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TokenBucket {
    per_token_ns: u64,
    cap_ns: u64,
    credit_ns: u64,
    last_ns: u64,
}

impl TokenBucket {
    /// A full bucket of `burst` tokens, one token per `per_token_ns`.
    #[must_use]
    pub const fn full(per_token_ns: u64, burst: u32, now: u64) -> Self {
        let cap_ns = per_token_ns.saturating_mul(burst as u64);
        Self { per_token_ns, cap_ns, credit_ns: cap_ns, last_ns: now }
    }

    /// Refills for the time since the last call (time never runs backwards here) and takes one token.
    pub fn try_take(&mut self, now: u64) -> bool {
        let elapsed = now.saturating_sub(self.last_ns);
        self.last_ns = self.last_ns.max(now);
        self.credit_ns = self.credit_ns.saturating_add(elapsed).min(self.cap_ns);
        if self.credit_ns >= self.per_token_ns {
            self.credit_ns -= self.per_token_ns;
            true
        } else {
            false
        }
    }

    /// Whole tokens available at the last refill.
    #[must_use]
    pub fn tokens(&self) -> u64 {
        self.credit_ns.checked_div(self.per_token_ns).unwrap_or(0)
    }
}

#[derive(Clone, Copy, Debug)]
struct Msg1Slot {
    src: Ipv4,
    bucket: TokenBucket,
    last_used: u64,
}

/// MSG1 buckets per source address. The caller inserts only sources of admitted peers, so strangers
/// can neither occupy nor evict a slot.
#[derive(Debug, Default)]
pub struct Msg1Limiter {
    slots: [Option<Msg1Slot>; MSG1_SOURCES],
}

impl Msg1Limiter {
    #[must_use]
    pub const fn new() -> Self {
        Self { slots: [None; MSG1_SOURCES] }
    }

    /// Takes a MSG1 token for `src` (an admitted source), creating its bucket (evicting the least
    /// recently used one when full).
    pub fn try_take(&mut self, src: Ipv4, now: u64) -> bool {
        if let Some(slot) = self.slots.iter_mut().flatten().find(|s| s.src == src) {
            slot.last_used = now;
            return slot.bucket.try_take(now);
        }
        let idx = match self.slots.iter().position(Option::is_none) {
            Some(i) => i,
            None => {
                let mut lru = 0;
                let mut oldest = u64::MAX;
                for (i, s) in self.slots.iter().enumerate() {
                    if let Some(s) = s {
                        if s.last_used < oldest {
                            oldest = s.last_used;
                            lru = i;
                        }
                    }
                }
                lru
            }
        };
        let mut bucket = TokenBucket::full(MSG1_PER_TOKEN_NS, MSG1_BURST, now);
        let ok = bucket.try_take(now);
        self.slots[idx] = Some(Msg1Slot { src, bucket, last_used: now });
        ok
    }

    /// Forgets `src` (its peer expired).
    pub fn forget(&mut self, src: Ipv4) {
        for slot in &mut self.slots {
            if slot.is_some_and(|s| s.src == src) {
                *slot = None;
            }
        }
    }

    /// Sources tracked.
    #[must_use]
    pub fn len(&self) -> usize {
        self.slots.iter().flatten().count()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
