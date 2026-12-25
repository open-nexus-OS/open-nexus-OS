// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

#![cfg(all(nexus_env = "os", feature = "os-lite"))]
#![forbid(unsafe_code)]

//! CONTEXT: updated's policyd client (TASK-0140) — answers the `updates.manage` question over
//! the delegated capability wire, on the leg the topology declares for it: init waits for updated
//! while it answers nobody, so updated never asks init for a route. Replies ride updated's OWN
//! CAP_MOVE inbox. Transport trouble maps to `Unreachable`, which the gate treats as deny (fail
//! closed).
//! OWNERS: @runtime @security
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: gate mapping in `manage_gate`; QEMU deny lane (TASK-0140).
//! ADR: docs/rfcs/RFC-0089-ota-v2-component-manifest-ab-boot-images-nxboot-bsb.md

use nexus_service_topology::slots::updated::{POLICYD, REPLY};

use crate::manage_gate::{PolicyAnswer, MANAGE_CAP};

/// Asks policyd whether `sender` holds `updates.manage`.
pub(crate) fn manage_answer(sender: u64) -> PolicyAnswer {
    match nexus_ipc::policyd::check_cap_on(POLICYD.send, REPLY.send, REPLY.recv, sender, MANAGE_CAP)
    {
        nexus_ipc::policyd::CapDecision::Allow => PolicyAnswer::Allow,
        nexus_ipc::policyd::CapDecision::Deny => PolicyAnswer::Deny,
        nexus_ipc::policyd::CapDecision::Unreachable => PolicyAnswer::Unreachable,
    }
}
