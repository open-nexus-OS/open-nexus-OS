// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The system trust set as the image carries it (RFC-0129 "Locations"): two bundles on the
//! verified volume, written at image build from `build/trust/tls/` — or two empty bundles, and
//! then nothing connects (`PinPolicy::Required`). Reading the files is the consumer's (its own
//! leg to the volume); the bounds and the parse are here.

use nexus_tls::{
    PinSet, Reject, TrustStore, MAX_HOST_LEN, MAX_PINS_PER_HOST, MAX_PIN_HOSTS, MAX_ROOTS,
    MAX_ROOT_DER,
};

/// The anchors.
pub const ROOTS_PATH: &str = "pkg:/trust/tls/roots.bin";
/// The pins per host.
pub const PINS_PATH: &str = "pkg:/trust/tls/pins.bin";

/// `"NXTR" | version | kind | count:u16`.
const BUNDLE_HEAD: usize = 8;
/// The longest roots bundle the format allows; a longer file is refused unread.
pub const ROOTS_BYTES_MAX: usize = BUNDLE_HEAD + MAX_ROOTS * (2 + MAX_ROOT_DER);
/// The longest pins bundle the format allows.
pub const PINS_BYTES_MAX: usize =
    BUNDLE_HEAD + MAX_PIN_HOSTS * (1 + 1 + MAX_HOST_LEN + 1 + MAX_PINS_PER_HOST * 32);

/// What a process's `ClientContext` is built from.
#[derive(Clone, Debug)]
pub struct SystemTrust {
    pub store: TrustStore,
    pub pins: PinSet,
}

impl SystemTrust {
    /// Parses the two bundles, each bounded before it is read.
    pub fn from_bytes(roots: &[u8], pins: &[u8]) -> Result<Self, Reject> {
        if roots.len() > ROOTS_BYTES_MAX || pins.len() > PINS_BYTES_MAX {
            return Err(Reject::Oversize);
        }
        Ok(Self { store: TrustStore::from_bundle(roots)?, pins: PinSet::from_bundle(pins)? })
    }

    /// `(roots, pinned hosts)` — what a consumer's one line about its trust set says.
    pub fn counts(&self) -> (usize, usize) {
        (self.store.len(), self.pins.len())
    }
}
