// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The pass rule's proof (RFC-0105 §1 amendment 2026-12-14): one type every net driver shares.

/// Proof that a driver's pass acknowledged its device and then drained both directions to empty
/// — the only value a net driver's interrupt completion accepts.
#[must_use = "the interrupt line stays masked until it is completed with this"]
#[derive(Debug)]
pub struct Drained(());

impl Drained {
    /// Made by a driver's pass at exactly one point: after the acknowledge and after both
    /// directions were seen empty. Nothing else may call it.
    pub const fn after_acknowledge_and_drain() -> Self {
        Drained(())
    }
}
