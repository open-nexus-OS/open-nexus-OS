// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Signature verification for certificates and the handshake (RFC-0129 §Algorithms): ECDSA
//! P-256/P-384 with SHA-256/384, Ed25519, RSA PKCS#1 v1.5 and PSS with SHA-256/384/512.
//! Verification only; no private key ever enters this module. SHA-1 and MD5 have no entry.
//! RSA: the modulus must have 2048..=8192 bits and the exponent be odd and at least 3, checked
//! before any arithmetic; the padding is never parsed here, the `rsa` crate builds the expected
//! encoding and compares. Every refusal is the one `InvalidSignature` webpki knows.

use rsa::sha2::{Digest, Sha256, Sha384, Sha512};
use rsa::signature::hazmat::PrehashVerifier;
use rsa::signature::Verifier;
use rsa::BoxedUint;
use rustls::crypto::WebPkiSupportedAlgorithms;
use rustls::pki_types::{
    alg_id, AlgorithmIdentifier, InvalidSignature, SignatureVerificationAlgorithm,
};
use rustls::SignatureScheme;

/// The RSA modulus sizes v1 accepts, in bits (inclusive).
pub(crate) const RSA_MIN_BITS: usize = 2048;
pub(super) const RSA_MAX_BITS: usize = 8192;
/// The public exponent must be odd and at least this.
const RSA_MIN_EXPONENT: u64 = 3;

#[derive(Clone, Copy, Debug)]
enum Hash {
    Sha256,
    Sha384,
    Sha512,
}

#[derive(Clone, Copy, Debug)]
enum Curve {
    P256,
    P384,
}

/// The two digests ECDSA is offered with.
#[derive(Clone, Copy, Debug)]
enum EcdsaHash {
    Sha256,
    Sha384,
}

#[derive(Debug)]
struct Ecdsa {
    curve: Curve,
    hash: EcdsaHash,
}

#[derive(Debug)]
struct Ed25519;

#[derive(Debug)]
struct RsaPkcs1(Hash);

#[derive(Debug)]
struct RsaPss(Hash);

static ECDSA_P256_SHA256: Ecdsa = Ecdsa { curve: Curve::P256, hash: EcdsaHash::Sha256 };
static ECDSA_P256_SHA384: Ecdsa = Ecdsa { curve: Curve::P256, hash: EcdsaHash::Sha384 };
static ECDSA_P384_SHA256: Ecdsa = Ecdsa { curve: Curve::P384, hash: EcdsaHash::Sha256 };
static ECDSA_P384_SHA384: Ecdsa = Ecdsa { curve: Curve::P384, hash: EcdsaHash::Sha384 };
static ED25519: Ed25519 = Ed25519;
static RSA_PKCS1_SHA256: RsaPkcs1 = RsaPkcs1(Hash::Sha256);
static RSA_PKCS1_SHA384: RsaPkcs1 = RsaPkcs1(Hash::Sha384);
static RSA_PKCS1_SHA512: RsaPkcs1 = RsaPkcs1(Hash::Sha512);
static RSA_PSS_SHA256: RsaPss = RsaPss(Hash::Sha256);
static RSA_PSS_SHA384: RsaPss = RsaPss(Hash::Sha384);
static RSA_PSS_SHA512: RsaPss = RsaPss(Hash::Sha512);

/// The whole verification set, and which TLS 1.3 signature scheme means which of them. The order
/// of `mapping` is the order offered to the server.
pub(super) static ALGORITHMS: WebPkiSupportedAlgorithms = WebPkiSupportedAlgorithms {
    all: &[
        &ECDSA_P256_SHA256,
        &ECDSA_P256_SHA384,
        &ECDSA_P384_SHA256,
        &ECDSA_P384_SHA384,
        &ED25519,
        &RSA_PKCS1_SHA256,
        &RSA_PKCS1_SHA384,
        &RSA_PKCS1_SHA512,
        &RSA_PSS_SHA256,
        &RSA_PSS_SHA384,
        &RSA_PSS_SHA512,
    ],
    mapping: &[
        // TLS 1.3 binds the curve to the scheme and tries only the first entry; the second one
        // is what an X.509 chain may additionally carry under the same scheme code.
        (SignatureScheme::ECDSA_NISTP384_SHA384, &[&ECDSA_P384_SHA384, &ECDSA_P256_SHA384]),
        (SignatureScheme::ECDSA_NISTP256_SHA256, &[&ECDSA_P256_SHA256, &ECDSA_P384_SHA256]),
        (SignatureScheme::ED25519, &[&ED25519]),
        (SignatureScheme::RSA_PSS_SHA512, &[&RSA_PSS_SHA512]),
        (SignatureScheme::RSA_PSS_SHA384, &[&RSA_PSS_SHA384]),
        (SignatureScheme::RSA_PSS_SHA256, &[&RSA_PSS_SHA256]),
        (SignatureScheme::RSA_PKCS1_SHA512, &[&RSA_PKCS1_SHA512]),
        (SignatureScheme::RSA_PKCS1_SHA384, &[&RSA_PKCS1_SHA384]),
        (SignatureScheme::RSA_PKCS1_SHA256, &[&RSA_PKCS1_SHA256]),
    ],
};

impl SignatureVerificationAlgorithm for Ecdsa {
    fn verify_signature(
        &self,
        public_key: &[u8],
        message: &[u8],
        signature: &[u8],
    ) -> Result<(), InvalidSignature> {
        let mut digest = [0u8; 48];
        let digest = match self.hash {
            EcdsaHash::Sha256 => {
                digest[..32].copy_from_slice(&Sha256::digest(message));
                &digest[..32]
            }
            EcdsaHash::Sha384 => {
                digest.copy_from_slice(&Sha384::digest(message));
                &digest[..]
            }
        };
        match self.curve {
            Curve::P256 => verify_p256(public_key, digest, signature),
            Curve::P384 => verify_p384(public_key, digest, signature),
        }
    }

    fn public_key_alg_id(&self) -> AlgorithmIdentifier {
        match self.curve {
            Curve::P256 => alg_id::ECDSA_P256,
            Curve::P384 => alg_id::ECDSA_P384,
        }
    }

    fn signature_alg_id(&self) -> AlgorithmIdentifier {
        match self.hash {
            EcdsaHash::Sha256 => alg_id::ECDSA_SHA256,
            EcdsaHash::Sha384 => alg_id::ECDSA_SHA384,
        }
    }
}

macro_rules! ecdsa_verify {
    ($name:ident, $curve:ident, $len:expr) => {
        /// `key` is the uncompressed SEC1 point from the SubjectPublicKeyInfo, `signature` the
        /// DER `Ecdsa-Sig-Value`. Decoding the key checks the curve equation.
        fn $name(key: &[u8], prehash: &[u8], signature: &[u8]) -> Result<(), InvalidSignature> {
            if key.len() != 1 + 2 * $len || key.first() != Some(&0x04) {
                return Err(InvalidSignature);
            }
            let key =
                $curve::ecdsa::VerifyingKey::from_sec1_bytes(key).map_err(|_| InvalidSignature)?;
            let (r, s) = two_integers(signature).ok_or(InvalidSignature)?;
            let r = left_pad::<$len>(r).ok_or(InvalidSignature)?;
            let s = left_pad::<$len>(s).ok_or(InvalidSignature)?;
            // `from_scalars` refuses zero and values at or above the group order.
            let signature =
                $curve::ecdsa::Signature::from_scalars(r, s).map_err(|_| InvalidSignature)?;
            key.verify_prehash(prehash, &signature).map_err(|_| InvalidSignature)
        }
    };
}

ecdsa_verify!(verify_p256, p256, 32);
ecdsa_verify!(verify_p384, p384, 48);

impl SignatureVerificationAlgorithm for Ed25519 {
    fn verify_signature(
        &self,
        public_key: &[u8],
        message: &[u8],
        signature: &[u8],
    ) -> Result<(), InvalidSignature> {
        let key: &[u8; 32] = public_key.try_into().map_err(|_| InvalidSignature)?;
        let key = ed25519_dalek::VerifyingKey::from_bytes(key).map_err(|_| InvalidSignature)?;
        let signature =
            ed25519_dalek::Signature::from_slice(signature).map_err(|_| InvalidSignature)?;
        // Strict: small-order keys and non-canonical R are refused (RFC 8032 §5.1.7 and beyond).
        key.verify_strict(message, &signature).map_err(|_| InvalidSignature)
    }

    fn public_key_alg_id(&self) -> AlgorithmIdentifier {
        alg_id::ED25519
    }

    fn signature_alg_id(&self) -> AlgorithmIdentifier {
        alg_id::ED25519
    }
}

impl SignatureVerificationAlgorithm for RsaPkcs1 {
    fn verify_signature(
        &self,
        public_key: &[u8],
        message: &[u8],
        signature: &[u8],
    ) -> Result<(), InvalidSignature> {
        let key = rsa_public_key(public_key).map_err(|_| InvalidSignature)?;
        let signature =
            rsa::pkcs1v15::Signature::try_from(signature).map_err(|_| InvalidSignature)?;
        match self.0 {
            Hash::Sha256 => {
                rsa::pkcs1v15::VerifyingKey::<Sha256>::new(key).verify(message, &signature)
            }
            Hash::Sha384 => {
                rsa::pkcs1v15::VerifyingKey::<Sha384>::new(key).verify(message, &signature)
            }
            Hash::Sha512 => {
                rsa::pkcs1v15::VerifyingKey::<Sha512>::new(key).verify(message, &signature)
            }
        }
        .map_err(|_| InvalidSignature)
    }

    fn public_key_alg_id(&self) -> AlgorithmIdentifier {
        alg_id::RSA_ENCRYPTION
    }

    fn signature_alg_id(&self) -> AlgorithmIdentifier {
        match self.0 {
            Hash::Sha256 => alg_id::RSA_PKCS1_SHA256,
            Hash::Sha384 => alg_id::RSA_PKCS1_SHA384,
            Hash::Sha512 => alg_id::RSA_PKCS1_SHA512,
        }
    }
}

impl SignatureVerificationAlgorithm for RsaPss {
    fn verify_signature(
        &self,
        public_key: &[u8],
        message: &[u8],
        signature: &[u8],
    ) -> Result<(), InvalidSignature> {
        let key = rsa_public_key(public_key).map_err(|_| InvalidSignature)?;
        let signature = rsa::pss::Signature::try_from(signature).map_err(|_| InvalidSignature)?;
        // `new` fixes the salt length to the digest length, as RFC 8446 §4.2.3 demands.
        match self.0 {
            Hash::Sha256 => rsa::pss::VerifyingKey::<Sha256>::new(key).verify(message, &signature),
            Hash::Sha384 => rsa::pss::VerifyingKey::<Sha384>::new(key).verify(message, &signature),
            Hash::Sha512 => rsa::pss::VerifyingKey::<Sha512>::new(key).verify(message, &signature),
        }
        .map_err(|_| InvalidSignature)
    }

    fn public_key_alg_id(&self) -> AlgorithmIdentifier {
        alg_id::RSA_ENCRYPTION
    }

    fn signature_alg_id(&self) -> AlgorithmIdentifier {
        match self.0 {
            Hash::Sha256 => alg_id::RSA_PSS_SHA256,
            Hash::Sha384 => alg_id::RSA_PSS_SHA384,
            Hash::Sha512 => alg_id::RSA_PSS_SHA512,
        }
    }
}

/// Why an RSA public key was refused before any arithmetic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RsaKeyRefusal {
    /// Not a DER `RSAPublicKey`.
    Malformed,
    /// The modulus is outside `RSA_MIN_BITS..=RSA_MAX_BITS`.
    ModulusSize,
    /// The exponent is even, below 3, or above what the `rsa` crate bounds.
    Exponent,
    /// The `rsa` crate refused the pair (an even modulus).
    Invalid,
}

/// `der` is the `RSAPublicKey` (RFC 8017 A.1.1) from the SubjectPublicKeyInfo bit string.
pub(super) fn rsa_public_key(der: &[u8]) -> Result<rsa::PublicKey, RsaKeyRefusal> {
    let (n, e) = two_integers(der).ok_or(RsaKeyRefusal::Malformed)?;
    let top = n.first().copied().ok_or(RsaKeyRefusal::Malformed)?;
    // `n` has no leading zero byte, so its bit length follows from its first byte.
    let bits = (n.len() - 1) * 8 + (8 - top.leading_zeros() as usize);
    if !(RSA_MIN_BITS..=RSA_MAX_BITS).contains(&bits) {
        return Err(RsaKeyRefusal::ModulusSize);
    }
    if e.len() > 8 {
        return Err(RsaKeyRefusal::Exponent);
    }
    let exponent = e.iter().fold(0u64, |acc, byte| (acc << 8) | u64::from(*byte));
    if exponent < RSA_MIN_EXPONENT
        || exponent & 1 == 0
        || exponent > rsa::PublicKey::MAX_PUB_EXPONENT
    {
        return Err(RsaKeyRefusal::Exponent);
    }
    rsa::PublicKey::new_with_size_limits(
        BoxedUint::from_be_slice_vartime(n),
        BoxedUint::from(exponent),
        RSA_MIN_BITS..=RSA_MAX_BITS,
    )
    .map_err(|_| RsaKeyRefusal::Invalid)
}

// --- the one DER shape both ECDSA signatures and RSA keys have: SEQUENCE { INTEGER, INTEGER } ---

const TAG_SEQUENCE: u8 = 0x30;
const TAG_INTEGER: u8 = 0x02;

/// Splits one DER TLV with the given tag off the front: (contents, rest). Definite lengths in
/// their shortest form only, up to two length bytes (65535, far above an 8192-bit key).
fn take(input: &[u8], tag: u8) -> Option<(&[u8], &[u8])> {
    let (&first, rest) = input.split_first()?;
    if first != tag {
        return None;
    }
    let (&len0, rest) = rest.split_first()?;
    let (len, rest) = match len0 {
        0..=0x7f => (usize::from(len0), rest),
        0x81 => {
            let (&len1, rest) = rest.split_first()?;
            if len1 < 0x80 {
                return None;
            }
            (usize::from(len1), rest)
        }
        0x82 => {
            let (&hi, rest) = rest.split_first()?;
            let (&lo, rest) = rest.split_first()?;
            if hi == 0 {
                return None;
            }
            (usize::from(u16::from_be_bytes([hi, lo])), rest)
        }
        _ => return None,
    };
    if rest.len() < len {
        return None;
    }
    Some(rest.split_at(len))
}

/// A DER INTEGER that is positive and minimally encoded, as its magnitude without a leading
/// zero byte. Zero and negative values are refused.
fn positive_integer(input: &[u8]) -> Option<(&[u8], &[u8])> {
    let (value, rest) = take(input, TAG_INTEGER)?;
    let magnitude = match value {
        [] | [0] => return None,
        [0, next, ..] if next & 0x80 == 0 => return None,
        [0, tail @ ..] => tail,
        [first, ..] if first & 0x80 != 0 => return None,
        _ => value,
    };
    Some((magnitude, rest))
}

/// `SEQUENCE { INTEGER a, INTEGER b }` and nothing else, before or after.
fn two_integers(der: &[u8]) -> Option<(&[u8], &[u8])> {
    let (body, trailing) = take(der, TAG_SEQUENCE)?;
    if !trailing.is_empty() {
        return None;
    }
    let (a, body) = positive_integer(body)?;
    let (b, body) = positive_integer(body)?;
    body.is_empty().then_some((a, b))
}

/// A magnitude as a fixed-width big-endian field element; too long is refused.
fn left_pad<const N: usize>(magnitude: &[u8]) -> Option<[u8; N]> {
    let offset = N.checked_sub(magnitude.len())?;
    let mut out = [0u8; N];
    out[offset..].copy_from_slice(magnitude);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;

    /// One DER TLV with the shortest length form.
    fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        match content.len() {
            len @ 0..=0x7f => out.push(len as u8),
            len @ 0x80..=0xff => out.extend_from_slice(&[0x81, len as u8]),
            len => out.extend_from_slice(&[0x82, (len >> 8) as u8, len as u8]),
        }
        out.extend_from_slice(content);
        out
    }

    /// An `RSAPublicKey` with an odd modulus of exactly `bits` bits and the given exponent.
    fn key_der(bits: usize, exponent: &[u8]) -> Vec<u8> {
        let mut n = vec![0xffu8; bits / 8];
        n.insert(0, 0); // the top bit is set, DER needs the sign byte
        let mut body = tlv(TAG_INTEGER, &n);
        body.extend_from_slice(&tlv(TAG_INTEGER, exponent));
        tlv(TAG_SEQUENCE, &body)
    }

    #[test]
    fn rsa_key_accepts_the_bounds() {
        assert!(rsa_public_key(&key_der(RSA_MIN_BITS, &[1, 0, 1])).is_ok());
        assert!(rsa_public_key(&key_der(RSA_MAX_BITS, &[3])).is_ok());
    }

    #[test]
    fn test_reject_rsa_modulus_out_of_range() {
        for bits in [1024, RSA_MIN_BITS - 8, RSA_MAX_BITS + 8] {
            assert_eq!(
                rsa_public_key(&key_der(bits, &[1, 0, 1])).err(),
                Some(RsaKeyRefusal::ModulusSize)
            );
        }
    }

    #[test]
    fn test_reject_rsa_exponent() {
        for exponent in [&[1u8][..], &[2], &[1, 0, 0], &[2, 0, 0, 0, 1]] {
            assert_eq!(
                rsa_public_key(&key_der(RSA_MIN_BITS, exponent)).err(),
                Some(RsaKeyRefusal::Exponent)
            );
        }
    }

    #[test]
    fn test_reject_der_that_is_not_minimal() {
        // SEQUENCE { INTEGER 1, INTEGER 1 } is the accepted shape.
        assert_eq!(two_integers(&[0x30, 6, 2, 1, 1, 2, 1, 1]), Some((&[1u8][..], &[1u8][..])));
        for bad in [
            &[0x30, 6, 2, 1, 1, 2, 1, 1, 0][..], // trailing byte
            &[0x30, 7, 2, 1, 1, 2, 1, 1, 0],     // trailing byte inside
            &[0x30, 0x81, 6, 2, 1, 1, 2, 1, 1],  // long form for a short length
            &[0x30, 7, 2, 2, 0, 1, 2, 1, 1],     // padded integer
            &[0x30, 6, 2, 1, 0x80, 2, 1, 1],     // negative
            &[0x30, 6, 2, 1, 0, 2, 1, 1],        // zero
            &[0x30, 5, 2, 0, 2, 1, 1],           // empty integer
            &[0x30, 3, 2, 1, 1],                 // one integer
            &[0x31, 6, 2, 1, 1, 2, 1, 1],        // not a sequence
            &[0x30, 9, 2, 1, 1, 2, 1, 1],        // length beyond the input
        ] {
            assert_eq!(two_integers(bad), None, "{bad:02x?}");
        }
    }
}
