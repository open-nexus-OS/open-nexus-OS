// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: Self-certifying device identity (RFC-0128 §2, D2.1b): the device id is 32 lowercase hex
//! characters of the first 16 bytes of BLAKE2s-256(static public key). An announce whose id is not the
//! fingerprint of the key it carries is refused before admission is asked.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: userspace/dsoftbus/core/tests/discovery_hardening.rs
//! ADR: docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md

use blake2::digest::Digest;
use blake2::Blake2s256;
use core::fmt;

/// Characters of a device id (16 fingerprint bytes as hex).
pub const DEVICE_ID_LEN: usize = 32;
const FINGERPRINT_BYTES: usize = DEVICE_ID_LEN / 2;

const _: () = assert!(DEVICE_ID_LEN <= nexus_discovery_packet::MAX_DEVICE_ID_BYTES);

/// A well-formed device id: exactly 32 lowercase hex characters.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeviceId([u8; DEVICE_ID_LEN]);

impl DeviceId {
    /// The fingerprint of `static_public`: the id that key certifies.
    #[must_use]
    pub fn from_static_key(static_public: &[u8; 32]) -> Self {
        let digest = Blake2s256::digest(static_public);
        let mut out = [0u8; DEVICE_ID_LEN];
        for (i, b) in digest.iter().take(FINGERPRINT_BYTES).enumerate() {
            out[2 * i] = hex_digit(b >> 4);
            out[2 * i + 1] = hex_digit(b & 0x0f);
        }
        Self(out)
    }

    /// Parses an id: exactly 32 characters of `[0-9a-f]`; anything else is `None`.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let bytes = <[u8; DEVICE_ID_LEN]>::try_from(raw.as_bytes()).ok()?;
        if bytes.iter().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) {
            Some(Self(bytes))
        } else {
            None
        }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        // Always ASCII hex by construction; the fallback is unreachable.
        core::str::from_utf8(&self.0).unwrap_or("")
    }

    #[must_use]
    pub fn as_bytes(&self) -> &[u8; DEVICE_ID_LEN] {
        &self.0
    }
}

impl fmt::Debug for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DeviceId({})", self.as_str())
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The self-certification check: `Some(id)` iff `claimed` is a well-formed id equal to the fingerprint
/// of `static_public`.
#[must_use]
pub fn self_certified(claimed: &str, static_public: &[u8; 32]) -> Option<DeviceId> {
    let id = DeviceId::parse(claimed)?;
    (id == DeviceId::from_static_key(static_public)).then_some(id)
}

/// Domain separator of the bring-up static key.
const BRINGUP_KEY_DOMAIN: &[u8] = b"nexus-bus bring-up key v1";

/// The bring-up static secret of the node whose NIC has `mac`: BLAKE2s-256(domain ‖ mac).
///
/// TEST KEYS (accepted risk until N1, ADR-0061 amendment 2026-12-10): anyone who knows the MAC knows the
/// secret. Defined once here so the daemon and the pinned ids in `policies/base.toml` share one derivation
/// (`bringup_pins_match_the_shipped_policy` keeps them equal).
#[must_use]
pub fn bringup_secret_from_mac(mac: [u8; 6]) -> [u8; 32] {
    let mut h = Blake2s256::new();
    h.update(BRINGUP_KEY_DOMAIN);
    h.update(mac);
    h.finalize().into()
}

const fn hex_digit(nibble: u8) -> u8 {
    if nibble < 10 {
        b'0' + nibble
    } else {
        b'a' + nibble - 10
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use nexus_noise_xk::StaticKeypair;
    use std::string::String;
    use std::vec::Vec;

    /// `tools/os2vm.sh` node MACs.
    const NODE_A_MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x0a];
    const NODE_B_MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x0b];

    fn node_id(mac: [u8; 6]) -> DeviceId {
        DeviceId::from_static_key(&StaticKeypair::from_secret(bringup_secret_from_mac(mac)).public)
    }

    /// The body lines of `[remote."<id>"]` in the shipped policy (up to the next table header).
    fn remote_block(policy: &str, id: &DeviceId) -> Vec<String> {
        let header = std::format!("[remote.\"{id}\"]");
        let mut lines = policy.lines().skip_while(|l| l.trim() != header);
        assert!(lines.next().is_some(), "the lane's overlay has no {header}");
        lines.take_while(|l| !l.trim_start().starts_with('[')).map(String::from).collect()
    }

    #[test]
    fn bringup_secret_is_per_mac_and_stable() {
        assert_ne!(bringup_secret_from_mac(NODE_A_MAC), bringup_secret_from_mac(NODE_B_MAC));
        assert_eq!(bringup_secret_from_mac(NODE_A_MAC), bringup_secret_from_mac(NODE_A_MAC));
        assert_ne!(node_id(NODE_A_MAC), node_id(NODE_B_MAC));
    }

    /// ADR-0107 §4: the two os2vm pins in the 2-VM lane's remote overlay are the ids the derivation
    /// gives, and they are asymmetric — node A (as a peer of B) may read obs, node B (as a peer of A)
    /// may not.
    #[test]
    fn bringup_pins_match_the_lane_overlay() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../policies/overlays/os2vm-remotes.toml");
        let policy = std::fs::read_to_string(&path).expect("read the lane's overlay");
        let remote_all = [
            "\"bus.peer\"",
            "\"remote.samgr.resolve\"",
            "\"remote.bundle.list\"",
            "\"remote.pkgfs.read\"",
            "\"remote.statefs.shared\"",
            "\"remote.bus.diag\"",
        ];
        for (mac, obs) in [(NODE_A_MAC, true), (NODE_B_MAC, false)] {
            let id = node_id(mac);
            let block = remote_block(&policy, &id).join("\n");
            for right in remote_all {
                assert!(block.contains(right), "{id} lacks {right}");
            }
            assert_eq!(block.contains("\"obs.logs.read\""), obs, "{id} obs.logs.read");
            assert_eq!(block.contains("\"obs.metrics.read\""), obs, "{id} obs.metrics.read");
            assert!(
                block.contains("cidr = \"10.42.0.0/24\""),
                "{id} must be limited to the os2vm net"
            );
        }
    }
}
