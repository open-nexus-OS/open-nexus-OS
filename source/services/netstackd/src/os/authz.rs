// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the RFC-0091 §7 network seam at the control plane (RFC-0105 §2 "Policy"): every
//! `TCP_CONNECT` and `PING` (`net.connect`; `PING` asks for (addr, echo = port 0)), every
//! `UDP_JOIN` (`net.connect` to (group, the bound socket's port)), every
//! `TCP_LISTEN` and `UDP_BIND` to a fixed port (`net.bind`), and every UDP record's destination
//! at its first use on a socket (`net.connect` — a destination is a connect's argument) is
//! decided by policyd (`OP_ABI_EVAL`) for the kernel-attributed sender. netstackd holds no
//! policy of its own. `net.bind` carries the address class: `Loopback` = 127/8, `Any` =
//! everything else. A `UDP_BIND` to port 0 (a client socket) asks nothing. Every client is
//! governed: an un-profiled subject is refused like a deny (`seam_admits`). A refusal answers
//! `DENY` (a record: dropped and counted by the engine) and writes
//! `!cap-deny: enforcer=netstackd …` (`dst=<ip>:0` = the echo).
//!
//! `RADIO` (the introduction to the radio's driver) is decided by policyd too, as the named
//! capability `net.survey` (`OP_CHECK_CAP_DELEGATED`; the stack holds `policy.delegate`): a
//! refusal answers `DENY`, counts, and writes `!cap-deny: enforcer=netstackd cap=net.survey
//! subject=0x<sid>` (4 lines per boot).
//!
//! `OPEN` is decided the same way (amendment 2026-12-28): `net.session` makes a full session,
//! else `net.status` a status session, else `DENY`. An op on a status session is refused for
//! want of `net.session` too; both write `!cap-deny: enforcer=netstackd cap=net.session
//! subject=0x<sid>` (4 lines per boot between them).
//! OWNERS: @runtime @security
//! STATUS: Experimental
//! API_STABILITY: Internal
//! TEST_COVERAGE: `tests/contract/status.rs` (`test_reject_open_without_a_session_right`,
//!   `test_reject_open_when_policyd_is_unreachable`, the status session's rejects);
//!   `tests/contract/radio.rs` (`test_reject_radio_without_net_survey`,
//!   `test_reject_radio_from_an_unattributed_sender`,
//!   `test_reject_radio_when_policyd_is_unreachable`); `tests/contract/policy.rs` (`test_reject_unattributed_connect`,
//!   `test_reject_udp_record_to_unadmitted_destination`, a refusal is asked again,
//!   `test_reject_connect_to_port_zero_never_asks_policy`,
//!   `test_reject_unprofiled_subject_at_the_network_seam`); the decision itself in nexus-ipc
//!   (`policyd::seam_admits`)
//! RFC: docs/rfcs/RFC-0091-policy-profile-v2-schema-wire-argument-matchers.md
//!
//! INVARIANTS:
//! - The subject is the kernel's sender id. Id 0 (unattributed) is refused without asking.
//! - Fail closed: policyd unreachable or the subject un-profiled = refused (`seam_admits`).
//! - Only admissions are remembered (the per-boot tuple cache here, a UDP socket's ring of
//!   admitted remotes in the engine); a refusal is evaluated again every time.

use nexus_abi::policyd::{ABI_CLASS_NET_BIND, ABI_CLASS_NET_CONNECT};
use nexus_ipc::policyd::seam_admits;
use nexus_net::wire::WireAddr;
use nexus_net_os::udp::UdpId;

use super::observability;
use super::state::{Counters, Kind, Marks, Owners, Session, Sock, Sys};

/// Wire address classes of `OP_ABI_EVAL` (`net.bind`).
pub(crate) const ADDR_LOOPBACK: u8 = 0;
pub(crate) const ADDR_ANY: u8 = 1;

/// Admitted control-plane tuples remembered per boot.
pub(crate) const ADMIT_CACHE_ENTRIES: usize = 16;

/// Refusal lines one UDP socket's records may write (every refusal is counted).
const RECORD_DENY_LINES: u8 = 8;

/// The capability that admits a subject to the radio's driver (`RADIO`).
const SURVEY: &str = "net.survey";
/// Senders admitted to it, remembered per boot (a ring: the oldest is asked again).
const SURVEYORS: usize = 8;
/// Refusal lines `RADIO` may write per boot (every refusal is counted).
const SURVEY_DENY_LINES: u8 = 4;

/// The capability of a full session, and the one of a status session (`OPEN`).
const SESSION: &str = "net.session";
const STATUS: &str = "net.status";
/// Senders admitted to a session with their kind, remembered per boot (a ring: the oldest is
/// asked again).
const HOLDERS: usize = 16;
/// Refusal lines for want of `net.session` per boot (every refusal is counted).
const SESSION_DENY_LINES: u8 = 4;

/// One admitted evaluation tuple.
#[derive(Clone, Copy, PartialEq, Eq)]
struct AdmitKey {
    sender: u64,
    class: u8,
    addr_class: u8,
    port: u16,
    addr: [u8; 4],
}

/// Bounded ring of admitted tuples (refusals are never cached).
pub(crate) struct AdmitCache {
    keys: [Option<AdmitKey>; ADMIT_CACHE_ENTRIES],
    next: usize,
    /// Senders admitted to `net.survey` (0 = an empty place; id 0 is never admitted).
    surveyors: [u64; SURVEYORS],
    next_surveyor: usize,
    /// Senders admitted to a session, each with the kind policyd gave it.
    holders: [Option<(u64, Kind)>; HOLDERS],
    next_holder: usize,
}

impl AdmitCache {
    pub(crate) const fn new() -> Self {
        Self {
            keys: [None; ADMIT_CACHE_ENTRIES],
            next: 0,
            surveyors: [0; SURVEYORS],
            next_surveyor: 0,
            holders: [None; HOLDERS],
            next_holder: 0,
        }
    }

    fn contains(&self, key: &AdmitKey) -> bool {
        self.keys.iter().any(|k| k.as_ref() == Some(key))
    }

    fn insert(&mut self, key: AdmitKey) {
        self.keys[self.next % ADMIT_CACHE_ENTRIES] = Some(key);
        self.next = self.next.wrapping_add(1);
    }
}

/// `Loopback` when the address never reaches the NIC.
pub(crate) fn addr_class(ip: [u8; 4]) -> u8 {
    if ip[0] == 127 {
        ADDR_LOOPBACK
    } else {
        ADDR_ANY
    }
}

/// One decision. An unattributed sender is refused whatever policyd would say.
fn decide<K: Sys>(sys: &mut K, key: &AdmitKey) -> bool {
    let status = match key.sender {
        0 => None,
        sender => sys.policy(sender, key.class, key.addr_class, key.port, key.addr),
    };
    seam_admits(key.sender, status)
}

fn refused<K: Sys>(sys: &mut K, counters: &mut Counters, key: &AdmitKey, line: bool) {
    counters.denied = counters.denied.wrapping_add(1);
    if line {
        let connect = key.class == ABI_CLASS_NET_CONNECT;
        let any = key.addr_class == ADDR_ANY;
        sys.witness(&observability::cap_deny(key.sender, connect, key.addr, key.port, any));
    }
}

fn evaluate<K: Sys>(
    sys: &mut K,
    cache: &mut AdmitCache,
    counters: &mut Counters,
    key: AdmitKey,
) -> bool {
    if key.sender != 0 && cache.contains(&key) {
        return true;
    }
    let admitted = decide(sys, &key);
    if admitted {
        cache.insert(key);
    } else {
        refused(sys, counters, &key, true);
    }
    admitted
}

/// `net.connect` gate (`TCP_CONNECT`; `PING` with port 0).
pub(crate) fn admit_connect<K: Sys>(
    sys: &mut K,
    cache: &mut AdmitCache,
    counters: &mut Counters,
    sender: u64,
    to: WireAddr,
) -> bool {
    let key = AdmitKey {
        sender,
        class: ABI_CLASS_NET_CONNECT,
        addr_class: 0,
        port: to.port,
        addr: to.ip,
    };
    evaluate(sys, cache, counters, key)
}

/// `net.connect` gate of `UDP_JOIN`: membership of `group.ip` for a bound socket on
/// `group.port` is a connect to (group, port). The matcher and grammar are the connect's.
pub(crate) fn admit_join<K: Sys>(
    sys: &mut K,
    cache: &mut AdmitCache,
    counters: &mut Counters,
    sender: u64,
    group: WireAddr,
) -> bool {
    admit_connect(sys, cache, counters, sender, group)
}

/// `net.bind` gate (`TCP_LISTEN`, `UDP_BIND`).
pub(crate) fn admit_bind<K: Sys>(
    sys: &mut K,
    cache: &mut AdmitCache,
    counters: &mut Counters,
    sender: u64,
    local: WireAddr,
) -> bool {
    let key = AdmitKey {
        sender,
        class: ABI_CLASS_NET_BIND,
        addr_class: addr_class(local.ip),
        port: local.port,
        addr: [0; 4],
    };
    evaluate(sys, cache, counters, key)
}

/// `net.survey` gate of `RADIO`: may `sender` be introduced to the radio's driver (which
/// networks are in reach is a location). policyd decides the named capability for the kernel's
/// sender id; id 0 is refused without asking, and no answer is a refusal.
pub(crate) fn admit_survey<K: Sys>(
    sys: &mut K,
    cache: &mut AdmitCache,
    counters: &mut Counters,
    marks: &mut Marks,
    sender: u64,
) -> bool {
    if sender != 0 && cache.surveyors.contains(&sender) {
        return true;
    }
    if sender != 0 && sys.may(sender, SURVEY) {
        cache.surveyors[cache.next_surveyor % SURVEYORS] = sender;
        cache.next_surveyor = cache.next_surveyor.wrapping_add(1);
        return true;
    }
    counters.denied = counters.denied.wrapping_add(1);
    if marks.survey_deny_lines < SURVEY_DENY_LINES {
        marks.survey_deny_lines += 1;
        sys.witness(&observability::cap_deny_named(SURVEY, sender));
    }
    false
}

/// The gate of `OPEN`: which kind of session `sender` gets — `net.session` a full one, else
/// `net.status` a status one, else none. policyd decides both for the kernel's sender id; id 0
/// is refused without asking, and no answer is a refusal. Nothing the client sent takes part.
pub(crate) fn admit_session<K: Sys>(
    sys: &mut K,
    cache: &mut AdmitCache,
    counters: &mut Counters,
    marks: &mut Marks,
    sender: u64,
) -> Option<Kind> {
    if sender != 0 {
        if let Some((_, kind)) = cache.holders.iter().flatten().find(|(s, _)| *s == sender) {
            return Some(*kind);
        }
        let kind = if sys.may(sender, SESSION) {
            Some(Kind::Full)
        } else if sys.may(sender, STATUS) {
            Some(Kind::Status)
        } else {
            None
        };
        if let Some(kind) = kind {
            cache.holders[cache.next_holder % HOLDERS] = Some((sender, kind));
            cache.next_holder = cache.next_holder.wrapping_add(1);
            return Some(kind);
        }
    }
    refuse_session(sys, counters, marks, sender);
    None
}

/// Counts one refusal for want of `net.session` — an `OPEN` with no right, or an op on a
/// status session — and writes its line while the boot's budget lasts.
pub(crate) fn refuse_session<K: Sys>(
    sys: &mut K,
    counters: &mut Counters,
    marks: &mut Marks,
    sender: u64,
) {
    counters.denied = counters.denied.wrapping_add(1);
    if marks.session_deny_lines < SESSION_DENY_LINES {
        marks.session_deny_lines += 1;
        sys.witness(&observability::cap_deny_named(SESSION, sender));
    }
}

/// The engine's admit hook: one UDP record of socket `id` to `to`, asked only when `to` is
/// not in the socket's ring of admitted remotes (the engine's, 8; a yes enters it, replacing
/// the oldest; on a client socket the same ring is the receive filter). Every call is a
/// policyd question. A socket nobody owns sends nothing.
pub(crate) fn admit_record<K: Sys>(
    sys: &mut K,
    sessions: &mut [Session],
    owners: &Owners,
    counters: &mut Counters,
    id: UdpId,
    to: WireAddr,
) -> bool {
    let Some(owner) = owners.udp(id) else { return false };
    let Some(session) = sessions.iter_mut().find(|s| s.epoch == owner.epoch) else { return false };
    let sender = session.sender;
    let entry = session.socks.get_mut(usize::from(owner.index)).and_then(Option::as_mut);
    let Some(Sock::Udp(udp)) = entry.map(|e| &mut e.sock) else { return false };
    if udp.id != id {
        return false;
    }
    let key = AdmitKey {
        sender,
        class: ABI_CLASS_NET_CONNECT,
        addr_class: 0,
        port: to.port,
        addr: to.ip,
    };
    let admitted = decide(sys, &key);
    if !admitted {
        let line = udp.deny_lines < RECORD_DENY_LINES;
        udp.deny_lines = udp.deny_lines.saturating_add(u8::from(line));
        refused(sys, counters, &key, line);
    }
    admitted
}
