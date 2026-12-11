// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The node's bus identity (RFC-0128 §2, ADR-0107, D2.1b): the static keypair derived
//! from the NIC's MAC (`IF_INFO`; bring-up TEST keys, the accepted risk of the ADR-0061
//! amendment until N1 moves the key source to keystored), the self-certifying device id (the
//! fingerprint of the public key), a fresh ephemeral seed per handshake, and the connection
//! ids this node picks as an initiator.
//! SECURITY: the secret never leaves this module's values; lines print the device id only.
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: the derivation is `dsoftbus_core::discovery::identity` (pin-sync test
//!   `bringup_pins_match_the_shipped_policy`); QEMU: `dsoftbusd: identity bound peer=`
//! ADR: docs/adr/0107-a-remote-device-is-a-principal-of-the-policy-authority-the-bus-is-its-only-seam.md

use blake2::digest::Digest;
use blake2::Blake2s256;
use dsoftbus_core::discovery::identity::bringup_secret_from_mac;
use dsoftbus_core::discovery::DeviceId;
use dsoftbus_core::transport::{ConnectionId, Identity};
use nexus_noise_xk::StaticKeypair;

/// Domain of the per-handshake ephemeral seed.
const EPH_DOMAIN: &[u8] = b"nexus-bus eph v1";

/// This node on the bus.
pub(crate) struct Local {
    keys: StaticKeypair,
    id: DeviceId,
    handshakes: u64,
    next_cid: u32,
}

impl Local {
    /// The identity of the node whose NIC has `mac`.
    pub(crate) fn from_mac(mac: [u8; 6]) -> Self {
        let keys = StaticKeypair::from_secret(bringup_secret_from_mac(mac));
        let id = DeviceId::from_static_key(&keys.public);
        // The first connection id is spread by the id so two nodes rarely start equal; the
        // demux key is (source address, cid) anyway.
        let seed = u32::from_le_bytes([id.as_bytes()[0], id.as_bytes()[1], id.as_bytes()[2], 0]);
        Self { keys, id, handshakes: 0, next_cid: seed | 1 }
    }

    pub(crate) fn id(&self) -> &DeviceId {
        &self.id
    }

    pub(crate) fn public(&self) -> &[u8; 32] {
        &self.keys.public
    }

    /// The identity of one handshake with the peer whose static key is `remote`: the static
    /// pair, the pinned peer key, and an ephemeral seed no other handshake of this boot uses
    /// (BLAKE2s over the secret, the peer key, a counter and the time).
    pub(crate) fn handshake(&mut self, remote: [u8; 32], now_ns: u64) -> Identity {
        self.handshakes = self.handshakes.wrapping_add(1);
        let mut h = Blake2s256::new();
        h.update(EPH_DOMAIN);
        h.update(self.keys.secret);
        h.update(remote);
        h.update(self.handshakes.to_le_bytes());
        h.update(now_ns.to_le_bytes());
        Identity { local: self.keys, remote_static: remote, eph_seed: h.finalize().into() }
    }

    /// The connection id of this node's next dial (never 0).
    pub(crate) fn next_cid(&mut self) -> ConnectionId {
        let cid = self.next_cid;
        self.next_cid = self.next_cid.wrapping_add(2).max(1);
        ConnectionId(cid)
    }
}
