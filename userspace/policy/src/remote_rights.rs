// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The remote-principal decision (ADR-0107). A remote device is a principal of policyd,
//! named by its self-certifying device id (RFC-0128 §2: 32 lowercase hex characters of the first 16
//! bytes of BLAKE2s-256(static public key)). Its rights come from a closed vocabulary and live in their
//! own table, never in the local capability table. This file holds the vocabulary, the compiled entry
//! and the evaluator. It uses `core` only: the host `policy` crate loads it as a child of `schema.rs`,
//! policyd's build.rs reaches it through `schema.rs`, and policyd's no_std runtime includes it by path.
//! All three run this one decision.
//! OWNERS: @runtime @security
//! STATUS: Experimental
//! API_STABILITY: Internal
//! TEST_COVERAGE: userspace/policy/tests/remote_principals.rs, policyd `remote_eval` tests
//! ADR: docs/adr/0107-a-remote-device-is-a-principal-of-the-policy-authority-the-bus-is-its-only-seam.md

/// The bus seam: the one subject that may ask a remote evaluation (ADR-0107 §2).
pub const BUS_SEAM_SUBJECT: &str = "dsoftbusd";
/// The capability the bus seam must also hold.
pub const DELEGATE_CAP: &str = "policy.delegate";
/// Characters of a remote principal's id (16 fingerprint bytes as lowercase hex).
pub const REMOTE_ID_LEN: usize = 32;
/// Longest right name in the vocabulary (the wire bound of the right field).
pub const MAX_REMOTE_RIGHT_BYTES: usize = 32;
/// Remote principals a policy may name.
pub const MAX_REMOTE_PRINCIPALS: usize = 32;

/// The closed remote vocabulary. Bit `i` of [`RemoteEntry::allow`] is `REMOTE_RIGHTS[i]`.
pub const REMOTE_RIGHTS: [&str; 8] = [
    "bus.peer",
    "remote.samgr.resolve",
    "remote.bundle.list",
    "remote.pkgfs.read",
    "remote.statefs.shared",
    "remote.bus.diag",
    "obs.logs.read",
    "obs.metrics.read",
];

const _: () = {
    let mut i = 0;
    while i < REMOTE_RIGHTS.len() {
        assert!(REMOTE_RIGHTS[i].len() <= MAX_REMOTE_RIGHT_BYTES);
        i += 1;
    }
    assert!(REMOTE_RIGHTS.len() <= 16);
};

/// The bit of `right` in the vocabulary; `None` for any other name (exact match, no folding).
#[must_use]
pub fn right_bit(right: &[u8]) -> Option<u16> {
    REMOTE_RIGHTS.iter().position(|r| r.as_bytes() == right).map(|i| 1u16 << i)
}

/// Whether `raw` is a well-formed remote id: exactly 32 characters of `[0-9a-f]`.
#[must_use]
pub fn is_remote_id(raw: &[u8]) -> bool {
    raw.len() == REMOTE_ID_LEN && raw.iter().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whether `addr` lies in `net/len` (`len` ≤ 32; `0` matches every address).
#[must_use]
pub fn cidr_contains(net: [u8; 4], len: u8, addr: [u8; 4]) -> bool {
    if len > 32 {
        return false;
    }
    let mask = if len == 0 { 0 } else { u32::MAX << (32 - u32::from(len)) };
    u32::from_be_bytes(net) & mask == u32::from_be_bytes(addr) & mask
}

/// One compiled `[remote."<id>"]` row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RemoteEntry {
    /// The principal's id, lowercase hex ASCII.
    pub id: [u8; REMOTE_ID_LEN],
    /// Granted rights, one bit per [`REMOTE_RIGHTS`] entry.
    pub allow: u16,
    /// `(network, prefix length)` the source must lie in; `None` = any source.
    pub cidr: Option<([u8; 4], u8)>,
}

/// The decision with its reason (the reason is for the audit line; every non-`Allow` is a deny).
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteVerdict {
    Allow,
    /// The right is not in the closed vocabulary.
    UnknownRight,
    /// The id is malformed or has no row.
    UnknownPeer,
    /// The row has a cidr that does not contain the source.
    OutsideCidr,
    /// The row exists but does not grant the right.
    NotGranted,
}

impl RemoteVerdict {
    #[must_use]
    pub fn is_allow(self) -> bool {
        self == Self::Allow
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::UnknownRight => "unknown_right",
            Self::UnknownPeer => "unknown_peer",
            Self::OutsideCidr => "outside_cidr",
            Self::NotGranted => "not_granted",
        }
    }
}

/// Deny by default: only a row for `peer` whose cidr (if any) contains `source` and that grants
/// `right` allows.
pub fn evaluate(
    entries: &[RemoteEntry],
    peer: &[u8],
    right: &[u8],
    source: [u8; 4],
) -> RemoteVerdict {
    let Some(bit) = right_bit(right) else {
        return RemoteVerdict::UnknownRight;
    };
    if !is_remote_id(peer) {
        return RemoteVerdict::UnknownPeer;
    }
    let Some(entry) = entries.iter().find(|e| e.id.as_slice() == peer) else {
        return RemoteVerdict::UnknownPeer;
    };
    if let Some((net, len)) = entry.cidr {
        if !cidr_contains(net, len, source) {
            return RemoteVerdict::OutsideCidr;
        }
    }
    if entry.allow & bit == 0 {
        return RemoteVerdict::NotGranted;
    }
    RemoteVerdict::Allow
}
