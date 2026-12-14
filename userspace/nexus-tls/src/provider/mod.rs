// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The crypto provider rustls runs on (RFC-0129 §Algorithms): pure Rust over RustCrypto, with
//! every random byte from the injected `Entropy`. The set is written out here and depends on no
//! crate feature: three TLS 1.3 suites, two groups, verification-only signatures, no client key,
//! no TLS 1.2, no QUIC.
//!
//! Randomness has exactly three consumers, all handed the same `Entropy`: `Random` (rustls's
//! `SecureRandom`) and the two key-exchange groups in `kx`. Nothing in this tree names another
//! source.

mod aead;
mod hash;
mod hmac;
mod kx;
mod sigverify;

use crate::Entropy;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use core::fmt;
use rustls::crypto::tls13::HkdfUsingHmac;
use rustls::crypto::{
    CryptoProvider, GetRandomFailed, KeyProvider, SecureRandom, WebPkiSupportedAlgorithms,
};
use rustls::pki_types::PrivateKeyDer;
use rustls::sign::SigningKey;
use rustls::{CipherSuite, CipherSuiteCommon, Error, SupportedCipherSuite, Tls13CipherSuite};

/// Records under one key before rustls rekeys. AES-GCM: 2^24 full records keep the
/// distinguishing advantage below 2^-60 (the AEAD limits analysis rustls cites on
/// `CipherSuiteCommon::confidentiality_limit`); ChaCha20-Poly1305 has no such limit in reach.
const AES_GCM_CONFIDENTIALITY_LIMIT: u64 = 1 << 24;

static HKDF_SHA256: HkdfUsingHmac<'static> = HkdfUsingHmac(&hmac::HmacSha256);
static HKDF_SHA384: HkdfUsingHmac<'static> = HkdfUsingHmac(&hmac::HmacSha384);

static TLS13_CHACHA20_POLY1305_SHA256: Tls13CipherSuite = Tls13CipherSuite {
    common: CipherSuiteCommon {
        suite: CipherSuite::TLS13_CHACHA20_POLY1305_SHA256,
        hash_provider: &hash::Sha256,
        confidentiality_limit: u64::MAX,
    },
    hkdf_provider: &HKDF_SHA256,
    aead_alg: &aead::ChaCha20Poly1305,
    quic: None,
};

static TLS13_AES_128_GCM_SHA256: Tls13CipherSuite = Tls13CipherSuite {
    common: CipherSuiteCommon {
        suite: CipherSuite::TLS13_AES_128_GCM_SHA256,
        hash_provider: &hash::Sha256,
        confidentiality_limit: AES_GCM_CONFIDENTIALITY_LIMIT,
    },
    hkdf_provider: &HKDF_SHA256,
    aead_alg: &aead::Aes128Gcm,
    quic: None,
};

static TLS13_AES_256_GCM_SHA384: Tls13CipherSuite = Tls13CipherSuite {
    common: CipherSuiteCommon {
        suite: CipherSuite::TLS13_AES_256_GCM_SHA384,
        hash_provider: &hash::Sha384,
        confidentiality_limit: AES_GCM_CONFIDENTIALITY_LIMIT,
    },
    hkdf_provider: &HKDF_SHA384,
    aead_alg: &aead::Aes256Gcm,
    quic: None,
};

/// The provider for a TLS client whose randomness is `entropy` and nothing else.
///
/// Suites in preference order: ChaCha20-Poly1305 (the SoC has no AES acceleration), AES-128-GCM,
/// AES-256-GCM. Groups: X25519, then secp256r1. A failed `Entropy::fill` fails the operation
/// that asked; there is no fallback.
///
/// rustls wants `&'static` objects, so each call leaks three small ones (the randomness adapter
/// and the two groups, each one pointer wide). Build the provider once per process.
pub fn crypto_provider(entropy: &'static dyn Entropy) -> CryptoProvider {
    let random: &'static Random = Box::leak(Box::new(Random(entropy)));
    let x25519: &'static kx::X25519 = Box::leak(Box::new(kx::X25519::new(entropy)));
    let secp256r1: &'static kx::Secp256r1 = Box::leak(Box::new(kx::Secp256r1::new(entropy)));
    CryptoProvider {
        cipher_suites: vec![
            SupportedCipherSuite::Tls13(&TLS13_CHACHA20_POLY1305_SHA256),
            SupportedCipherSuite::Tls13(&TLS13_AES_128_GCM_SHA256),
            SupportedCipherSuite::Tls13(&TLS13_AES_256_GCM_SHA384),
        ],
        kx_groups: vec![x25519, secp256r1],
        signature_verification_algorithms: sigverify::ALGORITHMS,
        secure_random: random,
        key_provider: &NoClientKeys,
    }
}

/// The signature verification set, for the certificate verifier (`crate::verify`): the same
/// table the provider hands rustls, so a chain and a handshake are judged by one set.
pub(crate) fn signature_algorithms() -> WebPkiSupportedAlgorithms {
    sigverify::ALGORITHMS
}

/// The RSA floor in bits: one number for the provider's verification and the verifier's
/// end-entity key check.
pub(crate) const RSA_MIN_BITS: usize = sigverify::RSA_MIN_BITS;

/// rustls's randomness (the ClientHello random, the legacy session id) from the injected source.
struct Random(&'static dyn Entropy);

impl fmt::Debug for Random {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Random(injected Entropy)")
    }
}

impl SecureRandom for Random {
    fn fill(&self, buf: &mut [u8]) -> Result<(), GetRandomFailed> {
        self.0.fill(buf).map_err(|_| GetRandomFailed)
    }
}

/// v1 presents no client certificate: every private key is refused, whatever its encoding.
#[derive(Debug)]
struct NoClientKeys;

impl KeyProvider for NoClientKeys {
    fn load_private_key(
        &self,
        _key_der: PrivateKeyDer<'static>,
    ) -> Result<Arc<dyn SigningKey>, Error> {
        Err(Error::General(String::from("nexus-tls: client keys are not supported")))
    }
}
