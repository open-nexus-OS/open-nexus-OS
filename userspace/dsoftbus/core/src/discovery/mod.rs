// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: Discovery refuses before it trusts (RFC-0128 §5, TASK-0030 P1): the announce order is
//! bounded parse → global bucket → self-certification → injected admission (Allow cache ≤ 32) → peer
//! table; an unadmitted announce leaves no state. MSG1 is admitted only from a live admitted peer's
//! address, then rate-limited per source. Sans-IO: `now` (ns) is an argument; `next_deadline` returns the
//! loop's `discovery` (TTL / backoff) and `announce` deadlines; the buckets have none.
//! OWNERS: @runtime
//! STATUS: Functional (host-proven; the daemon wiring is CW5)
//! API_STABILITY: Unstable
//! TEST_COVERAGE: userspace/dsoftbus/core/tests/discovery_hardening.rs
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

pub mod admission;
pub mod buckets;
pub mod identity;
pub mod peers;
pub mod schedule;

use alloc::string::String;
use alloc::vec::Vec;

use nexus_discovery_packet::{
    decode_announce_v1, encode_announce_v1, AnnounceV1, PacketError, MAX_DEVICE_ID_BYTES,
    MAX_SERVICE_COUNT, MAX_SERVICE_NAME_BYTES,
};

pub use admission::{Admission, AdmissionCache, Admit, ADMISSION_CACHE};
pub use buckets::{Msg1Limiter, TokenBucket};
pub use identity::{self_certified, DeviceId, DEVICE_ID_LEN};
pub use peers::{AuthReject, Peer, PeerAddr, PeerTable, Upsert, PEER_CAPACITY};
pub use schedule::AnnounceSchedule;

/// An IPv4 address.
pub type Ipv4 = [u8; 4];

/// One millisecond in the core's time unit (nanoseconds, passed in by the caller).
pub const MS: u64 = 1_000_000;
/// RFC 6762 §10: a peer lives 120 s after its last admitted announce.
pub const PEER_TTL_NS: u64 = 120_000 * MS;
/// The longest NXSB v1 announce: magic, version, id, port, key, services — anything longer is refused
/// before parsing.
pub const MAX_ANNOUNCE_BYTES: usize =
    4 + 1 + 1 + MAX_DEVICE_ID_BYTES + 2 + 32 + 1 + MAX_SERVICE_COUNT * (1 + MAX_SERVICE_NAME_BYTES);

const _: () = assert!(MAX_ANNOUNCE_BYTES <= crate::transport::MAX_DATAGRAM);

/// Why an announce was refused. Every refusal leaves no per-peer state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Longer than `MAX_ANNOUNCE_BYTES`.
    Oversize,
    /// The bounded parse failed.
    Malformed,
    /// The global discovery bucket is empty (`rate-limit active (discovery)`).
    RateLimited,
    /// The id is not the fingerprint of the key the announce carries.
    NotSelfCertified,
    /// The admission authority refused (`peer refused (acl)`).
    Acl,
    /// Our own announce (multicast loopback).
    Own,
    /// The id is admitted with another key (a fingerprint collision).
    KeyMismatch,
}

/// The result of one announce.
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnnounceOutcome {
    /// `device` is set once the id self-certified (for `Acl`, `Own`, `KeyMismatch`).
    Refused { reason: Refusal, device: Option<DeviceId> },
    /// Admitted; `upsert` says what the table did.
    Admitted { device: DeviceId, upsert: Upsert },
}

/// The result of a MSG1 arrival.
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Msg1Verdict {
    Accept,
    /// Not the address of a live admitted peer (`msg1 refused (unadmitted)`): no state.
    RefusedUnadmitted,
    /// The source's MSG1 bucket is empty.
    RateLimited,
}

/// The two deadline sources discovery feeds (RFC-0128 §4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Deadlines {
    /// `discovery` (slack 1 s): the earliest peer TTL expiry or backoff end.
    pub discovery: Option<u64>,
    /// `announce` (slack 50 ms): the next announce.
    pub announce: u64,
}

/// What a deadline pass found.
#[must_use]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeadlineEvents {
    /// Send an announce now.
    pub announce_due: bool,
    /// Peers whose TTL ran out (close their sessions).
    pub expired: Vec<DeviceId>,
    /// Peers whose backoff ended (may be dialed again).
    pub dial_ready: Vec<DeviceId>,
}

/// Counters (aggregate only — never per stranger).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiscoveryStats {
    pub admitted: u64,
    pub refused_malformed: u64,
    pub refused_rate: u64,
    pub refused_self_cert: u64,
    pub refused_acl: u64,
    pub msg1_refused_unadmitted: u64,
    pub msg1_rate_limited: u64,
    pub expired: u64,
}

/// The discovery/admission core of one node.
#[derive(Debug)]
pub struct Discovery {
    own: DeviceId,
    schedule: AnnounceSchedule,
    global: TokenBucket,
    cache: AdmissionCache,
    peers: PeerTable,
    msg1: Msg1Limiter,
    stats: DiscoveryStats,
}

impl Discovery {
    /// A node with id `own`, started at `now` (its first announce is due at once).
    #[must_use]
    pub fn new(own: DeviceId, now: u64) -> Self {
        Self {
            own,
            schedule: AnnounceSchedule::start(now),
            global: TokenBucket::full(
                buckets::DISCOVERY_PER_TOKEN_NS,
                buckets::DISCOVERY_BURST,
                now,
            ),
            cache: AdmissionCache::new(),
            peers: PeerTable::new(),
            msg1: Msg1Limiter::new(),
            stats: DiscoveryStats::default(),
        }
    }

    #[must_use]
    pub fn own_id(&self) -> &DeviceId {
        &self.own
    }

    /// Our announce bytes (the id is ours; `static_public` must be the key it certifies).
    pub fn announce_packet(
        &self,
        port: u16,
        static_public: &[u8; 32],
        services: &[&str],
    ) -> Result<Vec<u8>, PacketError> {
        let pkt = AnnounceV1 {
            device_id: String::from(self.own.as_str()),
            port,
            noise_static: *static_public,
            services: services.iter().map(|s| String::from(*s)).collect(),
        };
        encode_announce_v1(&pkt)
    }

    /// One announce datagram from `src`. Order: bounded parse → global bucket → self-certification →
    /// admission → peer table; a refusal returns before any per-peer state is touched.
    pub fn on_announce<A: Admission + ?Sized>(
        &mut self,
        now: u64,
        src: Ipv4,
        bytes: &[u8],
        authority: &mut A,
    ) -> AnnounceOutcome {
        let refuse = |reason, device| AnnounceOutcome::Refused { reason, device };
        // 1. bounded parse
        if bytes.len() > MAX_ANNOUNCE_BYTES {
            self.stats.refused_malformed += 1;
            return refuse(Refusal::Oversize, None);
        }
        let Ok(pkt) = decode_announce_v1(bytes) else {
            self.stats.refused_malformed += 1;
            return refuse(Refusal::Malformed, None);
        };
        // 2. global bucket
        if !self.global.try_take(now) {
            self.stats.refused_rate += 1;
            return refuse(Refusal::RateLimited, None);
        }
        // 3. self-certification
        let Some(id) = self_certified(&pkt.device_id, &pkt.noise_static) else {
            self.stats.refused_self_cert += 1;
            return refuse(Refusal::NotSelfCertified, None);
        };
        if id == self.own {
            return refuse(Refusal::Own, Some(id));
        }
        // 4. admission (Allow cache, else the injected authority)
        if !self.cache.admit(&id, src, authority) {
            self.stats.refused_acl += 1;
            return refuse(Refusal::Acl, Some(id));
        }
        // 5. peer table — admitted peers only
        let from = PeerAddr { ip: src, port: pkt.port };
        match self.peers.upsert(now, id, pkt.noise_static, from) {
            Upsert::KeyMismatch => refuse(Refusal::KeyMismatch, Some(id)),
            upsert => {
                self.stats.admitted += 1;
                AnnounceOutcome::Admitted { device: id, upsert }
            }
        }
    }

    /// A MSG1 from `src`: only a live admitted peer's address may start a handshake, then the
    /// per-source bucket applies. A stranger touches no state.
    pub fn on_msg1(&mut self, now: u64, src: Ipv4) -> Msg1Verdict {
        if !self.peers.admitted_source(src, now) {
            self.stats.msg1_refused_unadmitted += 1;
            return Msg1Verdict::RefusedUnadmitted;
        }
        if !self.msg1.try_take(src, now) {
            self.stats.msg1_rate_limited += 1;
            return Msg1Verdict::RateLimited;
        }
        Msg1Verdict::Accept
    }

    /// A handshake authenticated the static key `key` from `from`. The id is derived here from the key,
    /// so the caller cannot name another peer. `Ok(moved)`; `Err(Unlisted)`: close the session.
    pub fn on_handshake_authenticated(
        &mut self,
        now: u64,
        key: &[u8; 32],
        from: PeerAddr,
    ) -> Result<bool, AuthReject> {
        let id = DeviceId::from_static_key(key);
        self.peers.authenticated(now, &id, key, from)
    }

    /// A dial or handshake with `id` gave up or failed: backoff (1 s doubling to 60 s).
    pub fn on_connect_failed(&mut self, now: u64, id: &DeviceId) -> Option<u64> {
        self.peers.connect_failed(now, id)
    }

    /// Our address changed: restart the announce burst.
    pub fn on_address_change(&mut self, now: u64) {
        self.schedule.restart(now);
    }

    /// The deadlines of the `discovery` and `announce` sources.
    #[must_use]
    pub fn next_deadline(&self) -> Deadlines {
        Deadlines { discovery: self.peers.next_deadline(), announce: self.schedule.next_at() }
    }

    /// Runs everything due at `now`: the announce schedule, TTL expiry, backoff ends.
    pub fn on_deadline(&mut self, now: u64) -> DeadlineEvents {
        let announce_due = self.schedule.fire(now);
        let mut expired = Vec::new();
        for p in self.peers.expire(now) {
            self.msg1.forget(p.addr.ip);
            if let Some(c) = p.candidate {
                self.msg1.forget(c.ip);
            }
            self.stats.expired += 1;
            expired.push(p.id);
        }
        let dial_ready = self.peers.end_backoffs(now);
        DeadlineEvents { announce_due, expired, dial_ready }
    }

    /// The live admitted peer `id`.
    #[must_use]
    pub fn peer(&self, id: &DeviceId, now: u64) -> Option<&Peer> {
        self.peers.get(id, now)
    }

    /// Live admitted peers.
    pub fn peers(&self, now: u64) -> impl Iterator<Item = &Peer> {
        self.peers.iter(now)
    }

    /// Where to dial `id` now: `None` if it is not a live admitted peer or waits out a backoff.
    #[must_use]
    pub fn dial_target(&self, id: &DeviceId, now: u64) -> Option<PeerAddr> {
        let p = self.peers.get(id, now)?;
        match p.backoff_until() {
            Some(t) if t > now => None,
            _ => Some(p.dial_target()),
        }
    }

    /// Roles come from the ids, never from the IP: the lower id of a pair initiates.
    #[must_use]
    pub fn initiates_to(&self, peer: &DeviceId) -> bool {
        self.own < *peer
    }

    #[must_use]
    pub fn stats(&self) -> DiscoveryStats {
        self.stats
    }

    /// MSG1 sources tracked (only admitted ones ever are).
    #[must_use]
    pub fn msg1_sources(&self) -> usize {
        self.msg1.len()
    }

    /// Allow decisions cached.
    #[must_use]
    pub fn cached_admissions(&self) -> usize {
        self.cache.len()
    }
}
