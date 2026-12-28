// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: how much memory an app's process may create (ADR-0118). The rule is this authority's;
//! the launcher (execd) applies it at each spawn and the kernel keeps the number for the life of
//! the process. No state lives here: the limit is a fact of birth, so a restart of memd changes
//! nothing and a launch never waits for it.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: unit tests below

use core::num::NonZeroU64;

/// An app that declares no need may create this share of the machine's memory: four apps at their
/// default fill the machine, and the pressure ladder answers the fifth.
pub const DEFAULT_SHARE_DIV: u64 = 4;
/// No app gets less than the heap every process had when the heap was one fixed region.
pub const FLOOR_BYTES: u64 = 64 << 20;

/// The limit of an app on a machine with `total_bytes` of memory. `need_mib` is what its manifest
/// declares and policyd granted; `None` = nothing declared, or no answer. A need above the
/// machine becomes the machine: it is no reason to refuse the start.
#[must_use]
pub fn for_app(total_bytes: u64, need_mib: Option<u32>) -> NonZeroU64 {
    let default = (total_bytes / DEFAULT_SHARE_DIV).max(FLOOR_BYTES);
    let need = need_mib.map_or(0, |mib| u64::from(mib) << 20);
    // A machine that says it has no memory still gives a limit: one page, which starts nothing.
    let limit = default.max(need).min(total_bytes).max(4096);
    NonZeroU64::new(limit).unwrap_or(NonZeroU64::MIN)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;

    #[test]
    fn the_default_is_a_quarter_of_the_machine_and_never_below_the_floor() {
        assert_eq!(for_app(4096 * MIB, None).get(), 1024 * MIB);
        assert_eq!(for_app(1024 * MIB, None).get(), 256 * MIB);
        assert_eq!(for_app(320 * MIB, None).get(), 80 * MIB);
        assert_eq!(for_app(200 * MIB, None).get(), FLOOR_BYTES, "a quarter would be 50 MiB");
    }

    #[test]
    fn a_declared_need_raises_the_limit() {
        assert_eq!(for_app(4096 * MIB, Some(2048)).get(), 2048 * MIB);
        assert_eq!(for_app(4096 * MIB, Some(16)).get(), 1024 * MIB, "a small need lowers nothing");
    }

    #[test]
    fn a_need_above_the_machine_is_clamped_to_it() {
        assert_eq!(for_app(4096 * MIB, Some(8192)).get(), 4096 * MIB);
        assert_eq!(for_app(4096 * MIB, Some(u32::MAX)).get(), 4096 * MIB);
    }

    #[test]
    fn a_machine_smaller_than_the_floor_gives_the_machine() {
        assert_eq!(for_app(48 * MIB, None).get(), 48 * MIB);
        assert_eq!(for_app(0, None).get(), 4096);
    }
}
