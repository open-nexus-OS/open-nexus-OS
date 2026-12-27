// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the engine's `RESOLVE` entry points (RFC-0105 §2): a query of the
//! default interface's name servers (its lease's; RFC-0137), its result an [`super::EngineEvent::Resolved`]
//! from a later turn; the owner cancels what it no longer wants. The resolver itself is
//! `crate::dns`.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0138 P2)
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests/through.rs`

use super::{Engine, Nic, NicId};
use crate::dns::ResolveError;

impl Engine {
    /// `RESOLVE` of `name` (checked by the caller with `nexus_net::wire::valid_name`): one A
    /// record from the default interface's name servers; the result carries `tag`. `NoServer`
    /// without a device or without a server in the lease.
    pub fn resolve(&mut self, name: &str, tag: u32, now_ns: u64) -> Result<(), ResolveError> {
        let at = self.default_nic().idx();
        let port = &mut self.ports[at];
        let dns = port.dhcp.current().map_or([[0; 4]; 2], |s| s.dns);
        let Some(Nic { iface, phy: Some(_) }) = &mut port.nic else {
            return Err(ResolveError::NoServer);
        };
        port.resolver.set_servers(&mut self.sets[at], dns);
        port.resolver.start(&mut self.sets[at], iface.context(), name, tag)?;
        self.next_ns = Some(now_ns);
        Ok(())
    }

    /// Cancels the query carrying `tag` (its session closed); `false` if none is outstanding.
    pub fn resolve_cancel(&mut self, tag: u32) -> bool {
        let Self { ports, sets, .. } = self;
        ports.iter_mut().zip(sets).any(|(port, set)| port.resolver.cancel(set, tag))
    }

    /// `nic` lost its network while another one has it: its outstanding queries end without an
    /// answer in the next turn. `true` = there were any.
    pub fn resolve_abandon(&mut self, nic: NicId) -> bool {
        self.ports[nic.idx()].resolver.abandon(&mut self.sets[nic.idx()])
    }
}
