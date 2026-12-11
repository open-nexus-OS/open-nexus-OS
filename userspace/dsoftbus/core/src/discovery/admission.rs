// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: The injected admission decision (RFC-0128 §5, ADR-0107): the daemon implements `Admission`
//! by asking policyd; core caches only Allow decisions (≤ 32 per boot, keyed by id and source address,
//! because policyd's cidr check depends on the address). A Deny is never cached: an unadmitted announce
//! leaves no state, and a cache of strangers would let them evict the admitted.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: userspace/dsoftbus/core/tests/discovery_hardening.rs
//! ADR: docs/adr/0107-a-remote-device-is-a-principal-of-the-policy-authority-the-bus-is-its-only-seam.md

use super::identity::DeviceId;
use super::Ipv4;

/// Allow decisions cached per boot.
pub const ADMISSION_CACHE: usize = 32;

/// The admission authority's answer.
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admit {
    Allow,
    Deny,
}

/// The admission authority (policyd behind the daemon). Asked only for a self-certified id, after the
/// global bucket allowed the announce.
pub trait Admission {
    fn decide(&mut self, id: &DeviceId, from: Ipv4) -> Admit;
}

/// Allow decisions, oldest overwritten first.
#[derive(Debug)]
pub struct AdmissionCache {
    slots: [Option<(DeviceId, Ipv4)>; ADMISSION_CACHE],
    next: usize,
}

impl Default for AdmissionCache {
    fn default() -> Self {
        Self::new()
    }
}

impl AdmissionCache {
    #[must_use]
    pub const fn new() -> Self {
        Self { slots: [None; ADMISSION_CACHE], next: 0 }
    }

    /// The cached decision, else the authority's; only an Allow is remembered.
    pub fn admit<A: Admission + ?Sized>(
        &mut self,
        id: &DeviceId,
        from: Ipv4,
        authority: &mut A,
    ) -> bool {
        if self.slots.iter().flatten().any(|(i, a)| i == id && *a == from) {
            return true;
        }
        match authority.decide(id, from) {
            Admit::Allow => {
                self.slots[self.next] = Some((*id, from));
                self.next = (self.next + 1) % ADMISSION_CACHE;
                true
            }
            Admit::Deny => false,
        }
    }

    /// Cached Allow decisions.
    #[must_use]
    pub fn len(&self) -> usize {
        self.slots.iter().flatten().count()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
