// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the engine's `RESOLVE` entry points (RFC-0105 §2): a query of the device
//! interface's name servers (the current lease's), its result an [`super::EngineEvent::Resolved`]
//! from a later turn; the owner cancels what it no longer wants. The resolver itself is
//! `crate::dns`.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0138 P2)
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/through.rs`

use super::{Engine, Nic};
use crate::dns::ResolveError;

impl Engine {
    /// `RESOLVE` of `name` (checked by the caller with `nexus_net::wire::valid_name`): one A
    /// record from the lease's name servers; the result carries `tag`. `NoServer` without a
    /// device or without a server in the lease.
    pub fn resolve(&mut self, name: &str, tag: u32, now_ns: u64) -> Result<(), ResolveError> {
        let dns = self.dhcp.current().map_or([[0; 4]; 2], |s| s.dns);
        let Some(Nic { iface, phy: Some(_) }) = &mut self.nic else {
            return Err(ResolveError::NoServer);
        };
        self.resolver.set_servers(&mut self.sets[0], dns);
        self.resolver.start(&mut self.sets[0], iface.context(), name, tag)?;
        self.next_ns = Some(now_ns);
        Ok(())
    }

    /// Cancels the query carrying `tag` (its session closed); `false` if none is outstanding.
    pub fn resolve_cancel(&mut self, tag: u32) -> bool {
        self.resolver.cancel(&mut self.sets[0], tag)
    }
}
