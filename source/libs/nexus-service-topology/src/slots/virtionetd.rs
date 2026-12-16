// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: virtio-net's driver process (`virtionetd`, RFC-0105 §1, ADR-0106, TASK-0375): its
//! slots are the shared net-driver table (`slots/netdriver.rs`) and nothing more — no timer, no
//! deadline.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal — the numbers are the contract between init and virtionetd

pub use super::netdriver::*;
