// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: The peer table (RFC-0128 §5, D2.14/D2.15/D2.17): admitted peers only, ≤ 16; TTL 120 s after
//! the last admitted announce; connect backoff 1 s doubling to 60 s, ended early by an announce; once a
//! peer authenticated, its address moves only by a handshake authenticated from the new address — an
//! announce from elsewhere only leaves a candidate dial hint.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: userspace/dsoftbus/core/tests/discovery_hardening.rs
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use alloc::vec::Vec;

use super::identity::DeviceId;
use super::{Ipv4, MS, PEER_TTL_NS};

/// Admitted peers held; above it the peer closest to its TTL expiry is evicted (degrade, not refuse).
pub const PEER_CAPACITY: usize = 16;
pub const CONNECT_BACKOFF_FIRST_NS: u64 = 1_000 * MS;
pub const CONNECT_BACKOFF_MAX_NS: u64 = 60_000 * MS;

const _: () = assert!(CONNECT_BACKOFF_FIRST_NS < CONNECT_BACKOFF_MAX_NS);
const _: () = assert!(CONNECT_BACKOFF_MAX_NS < PEER_TTL_NS);

/// A session endpoint: the announce's source address and the session port it announced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeerAddr {
    pub ip: Ipv4,
    pub port: u16,
}

/// One admitted peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Peer {
    pub id: DeviceId,
    /// The static public key the id certifies (the XK initiator's `remote_static`).
    pub key: [u8; 32],
    /// The address bound to the peer; after the first authentication only a handshake moves it.
    pub addr: PeerAddr,
    /// A different address an admitted announce came from, after the peer authenticated (dial hint).
    pub candidate: Option<PeerAddr>,
    /// A handshake with this peer authenticated at least once.
    pub authenticated: bool,
    expires_at: u64,
    backoff_until: Option<u64>,
    backoff_next: u64,
}

impl Peer {
    #[must_use]
    pub const fn expires_at(&self) -> u64 {
        self.expires_at
    }

    #[must_use]
    pub const fn backoff_until(&self) -> Option<u64> {
        self.backoff_until
    }

    /// Where to dial: the candidate if one is pending (a failed dial clears it), else the bound address.
    #[must_use]
    pub fn dial_target(&self) -> PeerAddr {
        self.candidate.unwrap_or(self.addr)
    }

    fn live(&self, now: u64) -> bool {
        now < self.expires_at
    }

    fn knows(&self, ip: Ipv4) -> bool {
        self.addr.ip == ip || self.candidate.is_some_and(|c| c.ip == ip)
    }
}

/// What an admitted announce did to the table.
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Upsert {
    /// A new entry; `evicted` is the peer that made room.
    Inserted { evicted: Option<DeviceId> },
    /// An existing entry refreshed (TTL, backoff wait ended); the address is unchanged or, before the
    /// first authentication, followed the announce.
    Refreshed,
    /// An authenticated peer announced from another address: recorded as a candidate only.
    AddressCandidate,
    /// The id is in the table with another key (a fingerprint collision): nothing changed.
    KeyMismatch,
}

/// Why `authenticated` refused.
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthReject {
    /// No live admitted entry for this id: the session must close.
    Unlisted,
    /// The handshake's static key is not the admitted one.
    KeyMismatch,
}

#[derive(Debug, Default)]
pub struct PeerTable {
    peers: Vec<Peer>,
}

impl PeerTable {
    #[must_use]
    pub fn new() -> Self {
        Self { peers: Vec::with_capacity(PEER_CAPACITY) }
    }

    /// Records an ADMITTED announce. Only `Discovery::on_announce` calls this, after the bucket,
    /// self-certification and admission allowed it.
    pub(super) fn upsert(
        &mut self,
        now: u64,
        id: DeviceId,
        key: [u8; 32],
        from: PeerAddr,
    ) -> Upsert {
        let expires_at = now.saturating_add(PEER_TTL_NS);
        // An entry past its TTL is gone even if `expire` has not run yet: start over.
        self.peers.retain(|p| p.id != id || p.live(now));
        if let Some(p) = self.peers.iter_mut().find(|p| p.id == id) {
            if p.key != key {
                return Upsert::KeyMismatch;
            }
            p.expires_at = expires_at;
            p.backoff_until = None;
            if from == p.addr {
                p.candidate = None;
                return Upsert::Refreshed;
            }
            if p.authenticated {
                p.candidate = Some(from);
                return Upsert::AddressCandidate;
            }
            p.addr = from;
            return Upsert::Refreshed;
        }
        let mut evicted = None;
        if self.peers.len() >= PEER_CAPACITY {
            if let Some(i) = (0..self.peers.len()).min_by_key(|&i| self.peers[i].expires_at) {
                evicted = Some(self.peers.swap_remove(i).id);
            }
        }
        self.peers.push(Peer {
            id,
            key,
            addr: from,
            candidate: None,
            authenticated: false,
            expires_at,
            backoff_until: None,
            backoff_next: CONNECT_BACKOFF_FIRST_NS,
        });
        Upsert::Inserted { evicted }
    }

    /// A handshake authenticated `key` from `from`: the one place an authenticated peer's address moves.
    /// Returns whether the address moved.
    pub fn authenticated(
        &mut self,
        now: u64,
        id: &DeviceId,
        key: &[u8; 32],
        from: PeerAddr,
    ) -> Result<bool, AuthReject> {
        let p = self.live_mut(id, now).ok_or(AuthReject::Unlisted)?;
        if p.key != *key {
            return Err(AuthReject::KeyMismatch);
        }
        let moved = p.addr != from;
        p.addr = from;
        p.candidate = None;
        p.authenticated = true;
        p.backoff_until = None;
        p.backoff_next = CONNECT_BACKOFF_FIRST_NS;
        Ok(moved)
    }

    /// A dial or handshake with `id` gave up or failed: wait out the backoff; a pending candidate is
    /// dropped (the failed dial disproved it). Returns the end of the wait.
    pub fn connect_failed(&mut self, now: u64, id: &DeviceId) -> Option<u64> {
        let p = self.live_mut(id, now)?;
        let until = now.saturating_add(p.backoff_next);
        p.backoff_until = Some(until);
        p.backoff_next = p.backoff_next.saturating_mul(2).min(CONNECT_BACKOFF_MAX_NS);
        p.candidate = None;
        Some(until)
    }

    /// Removes every entry whose TTL ran out at `now`.
    pub fn expire(&mut self, now: u64) -> Vec<Peer> {
        let mut gone = Vec::new();
        let mut i = 0;
        while i < self.peers.len() {
            if self.peers[i].live(now) {
                i += 1;
            } else {
                gone.push(self.peers.swap_remove(i));
            }
        }
        gone
    }

    /// Ends every backoff wait that is over at `now`; returns those peers (ready to dial again).
    pub fn end_backoffs(&mut self, now: u64) -> Vec<DeviceId> {
        let mut ready = Vec::new();
        for p in self.peers.iter_mut().filter(|p| p.live(now)) {
            if p.backoff_until.is_some_and(|t| t <= now) {
                p.backoff_until = None;
                ready.push(p.id);
            }
        }
        ready
    }

    /// The earliest TTL expiry or backoff end.
    #[must_use]
    pub fn next_deadline(&self) -> Option<u64> {
        self.peers.iter().flat_map(|p| core::iter::once(p.expires_at).chain(p.backoff_until)).min()
    }

    /// The live entry for `id` (an entry past its TTL counts as absent even before `expire`).
    #[must_use]
    pub fn get(&self, id: &DeviceId, now: u64) -> Option<&Peer> {
        self.peers.iter().find(|p| p.id == *id && p.live(now))
    }

    /// Whether `ip` is the address or candidate of a live admitted peer.
    #[must_use]
    pub fn admitted_source(&self, ip: Ipv4, now: u64) -> bool {
        self.peers.iter().any(|p| p.live(now) && p.knows(ip))
    }

    /// Live entries.
    pub fn iter(&self, now: u64) -> impl Iterator<Item = &Peer> {
        self.peers.iter().filter(move |p| p.live(now))
    }

    /// Entries held (live or not yet expired by `expire`).
    #[must_use]
    pub fn len(&self) -> usize {
        self.peers.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.peers.is_empty()
    }

    fn live_mut(&mut self, id: &DeviceId, now: u64) -> Option<&mut Peer> {
        self.peers.iter_mut().find(|p| p.id == *id && p.live(now))
    }
}
