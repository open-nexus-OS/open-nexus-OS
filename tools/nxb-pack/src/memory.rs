// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The manifest's `memory_mib = <n>` (RFC-0111 §6, ADR-0118) — the memory an app needs
//! beyond the default limit, in MiB. It becomes the one grant `nexus.permission.MEMORY:<n>` when
//! bundlemgrd publishes the app's grants to policyd, and execd turns that into the process's limit.
//! Not role-gated: any app may declare it, and the machine's own memory bounds it at the start. The
//! grant may not be named in `caps` directly — the manifest states the need, the publisher derives
//! the grant.
//! OWNERS: @tools-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: 1 test (the bounds, the type and the direct-name refusal)

use nexus_wire::policyd::{MEMORY_MIB_MAX, PERMISSION_MEMORY_PREFIX};

/// Reads `memory_mib` (absent = none); rejects a figure outside `1..=MEMORY_MIB_MAX`, another type
/// and a `caps` entry that names the derived grant directly.
pub(crate) fn validate(
    memory_mib: Option<&toml::Value>,
    capabilities: &[String],
) -> Result<Option<u32>, String> {
    // The name without its figure is refused too: `…MEMORY` is no permission of its own.
    let name = PERMISSION_MEMORY_PREFIX.trim_end_matches(':');
    if capabilities.iter().any(|c| c.starts_with(name)) {
        return Err(format!(
            "manifest.toml `caps` may not name `{name}` directly — declare `memory_mib = <n>` instead"
        ));
    }
    let Some(value) = memory_mib else { return Ok(None) };
    let mib = value.as_integer().and_then(|n| u32::try_from(n).ok());
    match mib {
        Some(mib) if (1..=MEMORY_MIB_MAX).contains(&mib) => Ok(Some(mib)),
        _ => Err(format!(
            "manifest.toml `memory_mib` must be a whole number of 1..={MEMORY_MIB_MAX}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_reject_memory_need_out_of_bounds_or_named_directly() {
        let caps = vec!["nexus.permission.WINDOW".to_string()];
        let int = toml::Value::Integer;
        assert_eq!(validate(None, &caps), Ok(None));
        assert_eq!(validate(Some(&int(1)), &caps), Ok(Some(1)));
        assert_eq!(validate(Some(&int(2048)), &caps), Ok(Some(2048)));
        assert_eq!(validate(Some(&int(1_048_576)), &caps), Ok(Some(1_048_576)));
        for bad in [0, -1, 1_048_577, i64::MAX, i64::MIN] {
            assert!(validate(Some(&int(bad)), &caps).is_err(), "{bad}");
        }
        assert!(validate(Some(&toml::Value::String("2048".into())), &caps).is_err(), "type");
        for named in ["nexus.permission.MEMORY:64", "nexus.permission.MEMORY"] {
            assert!(validate(None, &[named.to_string()]).is_err(), "{named}");
        }
    }
}
