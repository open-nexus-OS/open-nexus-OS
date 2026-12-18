// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The `[remote."<id>"]` grammar (ADR-0107), a child of `schema.rs` loaded by `#[path]` so
//! policyd's build.rs, which includes `schema.rs` by path, compiles the identical rules.
//! `allow = [<closed remote vocabulary>]`, `cidr = "<optional canonical v4 cidr>"`. The id is a
//! self-certifying device id (32 lowercase hex). A right outside the vocabulary is a parse error, and a
//! local capability is one of them. The decision itself lives in `remote_rights.rs`.
//!
//! A REMOTE OVERLAY (amendment 2026-12-18) is how a lab or a test lane adds principals to ONE image
//! at build time (`NEXUS_REMOTE_OVERLAY`, read by policyd's build.rs): a file that holds
//! `[remote."<id>"]` tables and nothing else. Every row must carry a cidr inside a private range, and
//! none may name an id the policy already names — an overlay cannot grant a local capability, open a
//! principal to every address, or change an existing row. The shipped policy names no remote principal.
//! OWNERS: @runtime @security
//! STATUS: Experimental
//! API_STABILITY: Internal
//! TEST_COVERAGE: tests/schema_corpus.rs (`ok_remote_principals`, `reject_remote_*`),
//!   tests/remote_principals.rs (`test_reject_overlay_*`, `shipped_policy_names_no_remote_principal`)
//! ADR: docs/adr/0107-a-remote-device-is-a-principal-of-the-policy-authority-the-bus-is-its-only-seam.md

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::remote_rights::{
    is_remote_id, right_bit, RemoteEntry, MAX_REMOTE_PRINCIPALS, REMOTE_ID_LEN,
};
use super::{parse_cidr, SchemaError};

/// `[remote."<id>"]` as authored.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawRemote {
    pub allow: Vec<String>,
    #[serde(default)]
    pub cidr: Option<String>,
}

/// A validated remote principal: the granted rights as a vocabulary bit set and the optional cidr.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct RemotePrincipal {
    pub allow: u16,
    pub cidr: Option<([u8; 4], u8)>,
}

impl RemotePrincipal {
    /// The runtime row for `id` (`None` if `id` is not a well-formed remote id).
    #[must_use]
    pub fn entry(&self, id: &str) -> Option<RemoteEntry> {
        if !is_remote_id(id.as_bytes()) {
            return None;
        }
        let id = <[u8; REMOTE_ID_LEN]>::try_from(id.as_bytes()).ok()?;
        Some(RemoteEntry { id, allow: self.allow, cidr: self.cidr })
    }
}

/// Validates one `[remote."<id>"]` row. The id is taken as written: an uppercase or padded id is
/// malformed, not folded.
pub fn compile_remote(id: &str, raw: &RawRemote) -> Result<RemotePrincipal, SchemaError> {
    if !is_remote_id(id.as_bytes()) {
        return Err(SchemaError::RemoteBadId(id.to_string()));
    }
    if raw.allow.is_empty() {
        return Err(SchemaError::RemoteNoRights { id: id.to_string() });
    }
    let mut allow = 0u16;
    for right in &raw.allow {
        let Some(bit) = right_bit(right.as_bytes()) else {
            return Err(SchemaError::RemoteRight { id: id.to_string(), right: right.clone() });
        };
        if allow & bit != 0 {
            return Err(SchemaError::RemoteDuplicateRight {
                id: id.to_string(),
                right: right.clone(),
            });
        }
        allow |= bit;
    }
    let cidr = match raw.cidr.as_deref() {
        Some(c) => Some(parse_cidr(c)?),
        None => None,
    };
    Ok(RemotePrincipal { allow, cidr })
}

/// A policy names at most [`MAX_REMOTE_PRINCIPALS`] remote principals.
pub fn check_remotes_bounded(count: usize) -> Result<(), SchemaError> {
    if count > MAX_REMOTE_PRINCIPALS {
        return Err(SchemaError::TooManyRemotes { count, max: MAX_REMOTE_PRINCIPALS });
    }
    Ok(())
}

/// Compiles one file's rows into `into` and checks the bound. The id is kept as written. A later file's
/// row for the same id replaces the earlier one, as in `[allow]`. On error, returns the failing id (or
/// `"remote"` for the bound).
pub fn merge_remotes(
    into: &mut BTreeMap<String, RemotePrincipal>,
    raw: BTreeMap<String, RawRemote>,
) -> Result<(), (String, SchemaError)> {
    for (id, raw_remote) in raw {
        let principal = compile_remote(&id, &raw_remote).map_err(|e| (id.clone(), e))?;
        into.insert(id, principal);
    }
    check_remotes_bounded(into.len()).map_err(|e| ("remote".to_string(), e))
}

/// A remote overlay as authored: `[remote."<id>"]` tables and nothing else (any other section is a
/// parse error — an overlay cannot carry a local `[allow]`, a profile or an exposure).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawOverlay {
    #[serde(default)]
    pub remote: BTreeMap<String, RawRemote>,
}

/// The ranges an overlay row may be bound to: the private ranges (RFC 1918).
pub const OVERLAY_RANGES: [([u8; 4], u8); 3] =
    [([10, 0, 0, 0], 8), ([172, 16, 0, 0], 12), ([192, 168, 0, 0], 16)];

/// `true` if the range `inner` lies inside `outer`.
fn within(inner: ([u8; 4], u8), outer: ([u8; 4], u8)) -> bool {
    let mask = if outer.1 == 0 { 0 } else { u32::MAX << (32 - u32::from(outer.1)) };
    inner.1 >= outer.1 && u32::from_be_bytes(inner.0) & mask == u32::from_be_bytes(outer.0)
}

/// Adds an overlay's rows to `into` (the principals the policy's own files named). Each row is
/// validated like a policy row and must also carry a cidr inside [`OVERLAY_RANGES`]; an id `into`
/// already holds is refused. On error nothing of the overlay stays in `into`, and the failing id is
/// returned (or `"remote"` for the bound).
pub fn merge_overlay(
    into: &mut BTreeMap<String, RemotePrincipal>,
    overlay: RawOverlay,
) -> Result<(), (String, SchemaError)> {
    let mut added = BTreeMap::new();
    for (id, raw_remote) in overlay.remote {
        let fail = |e| (id.clone(), e);
        if into.contains_key(&id) {
            return Err(fail(SchemaError::OverlayIdNamed { id: id.clone() }));
        }
        let principal = compile_remote(&id, &raw_remote).map_err(fail)?;
        match principal.cidr {
            None => return Err(fail(SchemaError::OverlayNoCidr { id: id.clone() })),
            Some(cidr) if !OVERLAY_RANGES.iter().any(|outer| within(cidr, *outer)) => {
                return Err(fail(SchemaError::OverlayCidrNotPrivate { id: id.clone() }));
            }
            Some(_) => {}
        }
        added.insert(id, principal);
    }
    check_remotes_bounded(into.len() + added.len()).map_err(|e| ("remote".to_string(), e))?;
    into.append(&mut added);
    Ok(())
}
