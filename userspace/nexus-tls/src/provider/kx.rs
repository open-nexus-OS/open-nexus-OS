// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The two key-exchange groups of RFC-0129 §Algorithms: X25519 (RFC 7748) and secp256r1.
//! rustls calls `SupportedKxGroup::start()` without a randomness argument, so each group holds
//! the injected `Entropy` itself: every ephemeral scalar is drawn from it and from nothing else.
//! A failed fill ends `start()` with an error. Scalars are zeroized on drop. An all-zero X25519
//! result and a P-256 share that is not a valid uncompressed curve point are refused.

use crate::Entropy;
use alloc::boxed::Box;
use core::fmt;
use curve25519_dalek::montgomery::MontgomeryPoint;
use rustls::crypto::{ActiveKeyExchange, SharedSecret, SupportedKxGroup};
use rustls::{Error, NamedGroup, PeerMisbehaved};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

const X25519_LEN: usize = 32;
/// An uncompressed SEC1 point: 0x04, x, y.
const P256_SHARE_LEN: usize = 65;
/// A P-256 scalar must lie in 1..n; 32 uniform bytes miss that with probability below 2^-32.
/// Rejection sampling from the same source, bounded: a source that misses this often is broken.
const P256_DRAWS: usize = 4;

fn invalid_share() -> Error {
    Error::PeerMisbehaved(PeerMisbehaved::InvalidKeyShare)
}

pub(super) struct X25519 {
    entropy: &'static dyn Entropy,
}

impl X25519 {
    pub(super) fn new(entropy: &'static dyn Entropy) -> Self {
        Self { entropy }
    }
}

impl fmt::Debug for X25519 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("X25519")
    }
}

impl SupportedKxGroup for X25519 {
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, Error> {
        let mut secret = Zeroizing::new([0u8; X25519_LEN]);
        self.entropy.fill(&mut secret[..]).map_err(|_| Error::FailedToGetRandomBytes)?;
        let public = MontgomeryPoint::mul_base_clamped(*secret).to_bytes();
        Ok(Box::new(X25519Exchange { secret, public }))
    }

    fn name(&self) -> NamedGroup {
        NamedGroup::X25519
    }
}

struct X25519Exchange {
    secret: Zeroizing<[u8; X25519_LEN]>,
    public: [u8; X25519_LEN],
}

impl ActiveKeyExchange for X25519Exchange {
    fn complete(self: Box<Self>, peer_pub_key: &[u8]) -> Result<SharedSecret, Error> {
        let peer: [u8; X25519_LEN] = peer_pub_key.try_into().map_err(|_| invalid_share())?;
        let shared = Zeroizing::new(MontgomeryPoint(peer).mul_clamped(*self.secret).to_bytes());
        // RFC 7748 §6.1 / RFC 8446 §7.4.2: a small-order peer point gives all zero; that is not
        // a key.
        if bool::from(shared.ct_eq(&[0u8; X25519_LEN])) {
            return Err(invalid_share());
        }
        Ok(SharedSecret::from(&shared[..]))
    }

    fn pub_key(&self) -> &[u8] {
        &self.public
    }

    fn group(&self) -> NamedGroup {
        NamedGroup::X25519
    }
}

pub(super) struct Secp256r1 {
    entropy: &'static dyn Entropy,
}

impl Secp256r1 {
    pub(super) fn new(entropy: &'static dyn Entropy) -> Self {
        Self { entropy }
    }
}

impl fmt::Debug for Secp256r1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("secp256r1")
    }
}

impl SupportedKxGroup for Secp256r1 {
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, Error> {
        for _ in 0..P256_DRAWS {
            let mut bytes = Zeroizing::new([0u8; 32]);
            self.entropy.fill(&mut bytes[..]).map_err(|_| Error::FailedToGetRandomBytes)?;
            // `from_slice` takes exactly the field size and refuses zero and values >= n.
            let Ok(secret) = p256::SecretKey::from_slice(&bytes[..]) else {
                continue;
            };
            let public = secret.public_key().to_sec1_bytes();
            if public.len() != P256_SHARE_LEN {
                return Err(Error::FailedToGetRandomBytes);
            }
            return Ok(Box::new(Secp256r1Exchange { secret, public }));
        }
        Err(Error::FailedToGetRandomBytes)
    }

    fn name(&self) -> NamedGroup {
        NamedGroup::secp256r1
    }
}

struct Secp256r1Exchange {
    /// Zeroized on drop by `SecretKey`.
    secret: p256::SecretKey,
    public: Box<[u8]>,
}

impl ActiveKeyExchange for Secp256r1Exchange {
    fn complete(self: Box<Self>, peer_pub_key: &[u8]) -> Result<SharedSecret, Error> {
        // RFC 8446 §4.2.8.2: only the uncompressed form is legal.
        if peer_pub_key.len() != P256_SHARE_LEN || peer_pub_key.first() != Some(&0x04) {
            return Err(invalid_share());
        }
        // Decoding checks the curve equation; the identity has no uncompressed encoding.
        let peer = p256::PublicKey::from_sec1_bytes(peer_pub_key).map_err(|_| invalid_share())?;
        let scalar = Zeroizing::new(self.secret.to_nonzero_scalar());
        // By reference: the scalar is `Copy`, and a by-value argument would be a second copy
        // that nothing zeroizes. The result is the x-coordinate, zeroized on drop by its type.
        let scalar: &p256::NonZeroScalar = &scalar;
        let shared = p256::ecdh::diffie_hellman(scalar, peer.as_affine());
        Ok(SharedSecret::from(shared.raw_secret_bytes().as_slice()))
    }

    fn pub_key(&self) -> &[u8] {
        &self.public
    }

    fn group(&self) -> NamedGroup {
        NamedGroup::secp256r1
    }
}
