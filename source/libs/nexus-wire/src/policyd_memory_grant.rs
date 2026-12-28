// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the grant a manifest's `memory_mib = <n>` becomes (RFC-0111 §6, ADR-0118):
//! `nexus.permission.MEMORY:<n>`, the memory an app needs beyond the default, in MiB. One grammar
//! for the publisher (bundlemgrd), the authority (policyd) and the launcher (execd): 1 to 7
//! digits, no leading zero, `1..=MEMORY_MIB_MAX`. Any other text is no memory grant, and policyd
//! refuses the app that carries it.
//! OWNERS: @runtime @security
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: unit tests below

use crate::policyd::MAX_GRANT_BYTES;

/// What the grant begins with; the figure follows.
pub const PERMISSION_MEMORY_PREFIX: &str = "nexus.permission.MEMORY:";
/// The largest need a manifest may name: 1 TiB, a bound on nonsense. The machine's own memory
/// bounds the limit when the app starts.
pub const MEMORY_MIB_MAX: u32 = 1_048_576;

/// The most digits a figure has.
const DIGITS_MAX: usize = 7;
const _: () = assert!(PERMISSION_MEMORY_PREFIX.len() + DIGITS_MAX <= MAX_GRANT_BYTES);

/// The need `grant` names, in MiB; `None` = not a memory grant of this grammar.
#[must_use]
pub fn memory_grant_mib(grant: &[u8]) -> Option<u32> {
    let digits = grant.strip_prefix(PERMISSION_MEMORY_PREFIX.as_bytes())?;
    if digits.len() > DIGITS_MAX || digits.first().is_none_or(|d| *d == b'0') {
        return None;
    }
    let mut mib = 0u32;
    for digit in digits {
        if !digit.is_ascii_digit() {
            return None;
        }
        mib = mib * 10 + u32::from(digit - b'0');
    }
    (mib <= MEMORY_MIB_MAX).then_some(mib)
}

/// Writes the grant for a need of `mib` into `out`; its length, or `None` for a need out of bounds.
#[must_use]
pub fn memory_grant(mib: u32, out: &mut [u8; MAX_GRANT_BYTES]) -> Option<usize> {
    if mib == 0 || mib > MEMORY_MIB_MAX {
        return None;
    }
    let prefix = PERMISSION_MEMORY_PREFIX.as_bytes();
    let mut digits = [0u8; DIGITS_MAX];
    let (mut at, mut rest) = (DIGITS_MAX, mib);
    while rest > 0 {
        at -= 1;
        digits[at] = b'0' + (rest % 10) as u8;
        rest /= 10;
    }
    let len = prefix.len() + DIGITS_MAX - at;
    out[..prefix.len()].copy_from_slice(prefix);
    out[prefix.len()..len].copy_from_slice(&digits[at..]);
    Some(len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_grant_round_trips() {
        for mib in [1, 9, 10, 64, 512, 2048, 99_999, 1_000_000, MEMORY_MIB_MAX] {
            let mut out = [0u8; MAX_GRANT_BYTES];
            let len = memory_grant(mib, &mut out).expect("in bounds");
            assert_eq!(memory_grant_mib(&out[..len]), Some(mib), "{mib}");
        }
        let mut out = [0u8; MAX_GRANT_BYTES];
        let len = memory_grant(2048, &mut out).expect("in bounds");
        assert_eq!(&out[..len], b"nexus.permission.MEMORY:2048");
    }

    #[test]
    fn test_reject_malformed_memory_grant() {
        for bad in [
            "nexus.permission.MEMORY:",
            "nexus.permission.MEMORY:0",
            "nexus.permission.MEMORY:064",
            "nexus.permission.MEMORY:1048577",
            "nexus.permission.MEMORY:9999999",
            "nexus.permission.MEMORY:10000000",
            "nexus.permission.MEMORY:99999999999999999999",
            "nexus.permission.MEMORY:64M",
            "nexus.permission.MEMORY:-1",
            "nexus.permission.MEMORY: 64",
            "nexus.permission.MEMORY",
            "nexus.permission.BACKGROUND",
            "",
        ] {
            assert_eq!(memory_grant_mib(bad.as_bytes()), None, "{bad}");
        }
        let mut out = [0u8; MAX_GRANT_BYTES];
        assert_eq!(memory_grant(0, &mut out), None);
        assert_eq!(memory_grant(MEMORY_MIB_MAX + 1, &mut out), None);
        assert_eq!(out, [0u8; MAX_GRANT_BYTES], "nothing written for a refused need");
    }
}
