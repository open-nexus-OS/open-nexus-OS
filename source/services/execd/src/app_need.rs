// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the memory an app declared it needs (TASK-0111 P0, ADR-0118), read from the grants
//! policyd holds for it (`nexus.permission.MEMORY:<mib>`, RFC-0111 §6). Pure and host-tested
//! (`os_lite` is RISC-V-only); the limit made of it is the memory authority's rule
//! (`memd::limit`).
//! OWNERS: @runtime @security
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: unit tests below

use nexus_wire::policyd::memory_grant_mib;

/// The need among `grants`, in MiB. `None`: none is declared, or policyd gave no answer
/// (`grants` is `None`) — the app then gets the default. Of several the largest counts:
/// policyd checked each.
pub(crate) fn need_mib(grants: Option<&[impl AsRef<str>]>) -> Option<u32> {
    grants?.iter().filter_map(|grant| memory_grant_mib(grant.as_ref().as_bytes())).max()
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAM: u64 = 1024 << 20;

    fn limit(grants: Option<&[&str]>) -> u64 {
        memd::limit::for_app(RAM, need_mib(grants)).get()
    }

    #[test]
    fn an_app_s_limit_follows_its_memory_grant() {
        let grants = ["nexus.permission.NETWORK", "nexus.permission.MEMORY:512"];
        assert_eq!(need_mib(Some(&grants)), Some(512));
        assert_eq!(limit(Some(&grants)), 512 << 20);
    }

    #[test]
    fn a_failed_grant_ask_gives_the_default() {
        assert_eq!(need_mib(None::<&[&str]>), None);
        assert_eq!(limit(None), RAM / 4);
        assert_eq!(limit(Some(&["nexus.permission.NETWORK"])), RAM / 4);
    }

    #[test]
    fn test_reject_a_need_outside_the_grammar() {
        for grant in ["nexus.permission.MEMORY:", "nexus.permission.MEMORY:0512", "MEMORY:512"] {
            assert_eq!(need_mib(Some(&[grant])), None, "{grant}");
        }
    }

    /// Whatever the grants say, the birth carries a limit: the type has no word for an app
    /// without one, and the machine's memory is the most it can be.
    #[test]
    fn test_reject_app_spawn_without_a_limit() {
        for grants in [None, Some(&["nexus.permission.MEMORY:1048576"][..])] {
            let limit = memd::limit::for_app(RAM, need_mib(grants));
            assert!(limit.get() <= RAM);
            assert_ne!(nexus_abi::Birth::app(limit).word() >> 12, 0);
        }
    }
}
