// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the remote table of a policy as policyd compiles it (ADR-0107) — the policy's own
//! `[remote."<id>"]` rows, and the same rows with a build-time remote overlay merged in
//! (`NEXUS_REMOTE_OVERLAY`; the overlay's rules live in `schema_remote.rs`).
//! OWNERS: @runtime @security
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: tests/remote_principals.rs
//! ADR: docs/adr/0107-a-remote-device-is-a-principal-of-the-policy-authority-the-bus-is-its-only-seam.md

use std::path::Path;

use super::{read_bounded, remote, remote_rights, schema_error, Error, PolicyDoc};

impl PolicyDoc {
    /// ADR-0107: every remote principal as the runtime row policyd compiles (id order).
    pub fn remote_entries(&self) -> Vec<remote_rights::RemoteEntry> {
        self.remote.iter().filter_map(|(id, p)| p.entry(id)).collect()
    }

    /// The remote table of an image built with the remote overlay at `overlay`
    /// (`NEXUS_REMOTE_OVERLAY`; rules: `schema_remote.rs`): this policy's rows and the overlay's,
    /// compiled exactly as policyd's build.rs compiles them. The policy itself is not changed.
    pub fn remote_entries_with_overlay(
        &self,
        overlay: &Path,
    ) -> Result<Vec<remote_rights::RemoteEntry>, Error> {
        let data = read_bounded(overlay)?;
        let raw: remote::RawOverlay = toml::from_str(&data)
            .map_err(|source| Error::Parse { path: overlay.to_path_buf(), source })?;
        let mut rows = self.remote.clone();
        remote::merge_overlay(&mut rows, raw)
            .map_err(|(id, source)| schema_error(overlay, &id)(source))?;
        Ok(rows.iter().filter_map(|(id, p)| p.entry(id)).collect())
    }
}
