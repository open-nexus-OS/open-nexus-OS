// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Server-certificate verification (RFC-0129 §Verification order, §Pins, §Refusals).
//!
//! One order, in one function (`validate`): bounds → parse → path with the injected time →
//! name → pins. Every step can only refuse; the single `Ok` is the last line of the pin step.
//! Pins read the path webpki returned, never the list the server presented.
//!
//! Which label a refusal gets (labels are a contract, `reject.rs`):
//! - no anchor, a wrong signature in the path, an issuer that is not a CA, a violated path
//!   length or name constraint, an unknown critical extension, a wrong extended key usage:
//!   `BadChain`. The wrong EKU is `BadChain` because the chain leads to no anchor *for server
//!   authentication*; RFC-0129 has no label of its own for it.
//! - a signature algorithm outside the provider's set (SHA-1 included): `UnsupportedAlgorithm`.
//!   webpki reports it apart from a wrong signature, and prefers it over `UnknownIssuer`.
//! - an end-entity RSA key under 2048 bits: `WeakKey`. webpki never uses the end entity's key
//!   while building the path, so this is read from the validated end entity's SPKI here. A CA
//!   key under the floor cannot verify its child in the provider and is `BadChain`.
//! - DER that does not parse, in any certificate webpki had to read: `BadEncoding`.

mod rustls_adapter;

pub use rustls_adapter::{reject_from_rustls, server_cert_verifier};

use crate::{PinPolicy, PinSet, Reject, TrustStore};
use alloc::vec::Vec;
use core::time::Duration;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use webpki::{EndEntityCert, KeyUsage, VerifiedPath};

/// At most this many certificates in a presented chain, the end entity included.
pub const MAX_CHAIN_CERTS: usize = 8;
/// At most this many bytes per presented certificate.
pub const MAX_CERT_DER: usize = 8192;
// The end entity always counts, and every length this module decodes fits the two-byte DER form.
const _: () = assert!(MAX_CHAIN_CERTS >= 1);
const _: () = assert!(MAX_CERT_DER <= u16::MAX as usize);

/// The RSA floor for an end-entity key (RFC-0129 §Algorithms): the provider's own constant.
use crate::provider::RSA_MIN_BITS;
/// rsaEncryption, 1.2.840.113549.1.1.1.
const OID_RSA_ENCRYPTION: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];

const TAG_INTEGER: u8 = 0x02;
const TAG_BIT_STRING: u8 = 0x03;
const TAG_OID: u8 = 0x06;
const TAG_SEQUENCE: u8 = 0x30;

/// Decides whether the presented chain authenticates `name` at the time `now` (seconds since
/// the Unix epoch): the chain must lead to an anchor of `store`, be valid at `now`, name the
/// server, and satisfy the host's pins under `policy`.
pub fn verify_server(
    store: &TrustStore,
    pins: &PinSet,
    policy: PinPolicy,
    now: u64,
    name: &ServerName<'_>,
    end_entity: &[u8],
    intermediates: &[&[u8]],
) -> Result<(), Reject> {
    // The count is checked here as well, so the list below is never built for a refused chain.
    if intermediates.len() >= MAX_CHAIN_CERTS {
        return Err(Reject::Oversize);
    }
    let intermediates: Vec<CertificateDer<'_>> =
        intermediates.iter().map(|der| CertificateDer::from(*der)).collect();
    validate(store, pins, policy, now, name, &CertificateDer::from(end_entity), &intermediates)
}

/// The five steps. Both entries (`verify_server`, the rustls adapter) end here, and nothing
/// else in the crate accepts a chain.
fn validate(
    store: &TrustStore,
    pins: &PinSet,
    policy: PinPolicy,
    now: u64,
    name: &ServerName<'_>,
    end_entity: &CertificateDer<'_>,
    intermediates: &[CertificateDer<'_>],
) -> Result<(), Reject> {
    // 1. Bounds, on lengths alone.
    check_bounds(end_entity, intermediates)?;

    // 2. Parse the end entity. Intermediates are parsed by the path builder as it reads them.
    let cert = EndEntityCert::try_from(end_entity).map_err(from_webpki)?;

    // 3. A path to an anchor, valid at `now`, for server authentication, with the provider's
    //    signature algorithms. No revocation data in v1.
    let path = cert
        .verify_for_usage(
            crate::provider::signature_algorithms().all,
            store.anchors(),
            intermediates,
            UnixTime::since_unix_epoch(Duration::from_secs(now)),
            KeyUsage::server_auth(),
            None,
            None,
        )
        .map_err(from_webpki)?;
    check_end_entity_key(path.end_entity().subject_public_key_info().as_ref())?;

    // 4. The name, on the end entity of the validated path.
    path.end_entity().verify_is_valid_for_subject_name(name).map_err(from_webpki)?;

    // 5. Pins, on the validated path. The only accept of this function is in there.
    check_pins(pins, policy, name, &path)
}

fn check_bounds(
    end_entity: &CertificateDer<'_>,
    intermediates: &[CertificateDer<'_>],
) -> Result<(), Reject> {
    if intermediates.len() >= MAX_CHAIN_CERTS {
        return Err(Reject::Oversize);
    }
    let within = |der: &CertificateDer<'_>| der.len() <= MAX_CERT_DER;
    if !within(end_entity) || !intermediates.iter().all(within) {
        return Err(Reject::Oversize);
    }
    Ok(())
}

/// A host's pins match if any certificate of the validated path matches: the end entity, an
/// intermediate webpki used, or the anchor. Certificates the server presented but the path does
/// not contain are never looked at.
fn check_pins(
    pins: &PinSet,
    policy: PinPolicy,
    name: &ServerName<'_>,
    path: &VerifiedPath<'_>,
) -> Result<(), Reject> {
    let Some(wanted) = pinned_host(name).and_then(|host| pins.for_host(host)) else {
        return match policy {
            PinPolicy::Required => Err(Reject::Unpinned),
            PinPolicy::WhereDeclared => Ok(()),
        };
    };
    let matches = |spki_der: &[u8]| wanted.contains(&PinSet::spki_sha256(spki_der));

    let mut hit = matches(path.end_entity().subject_public_key_info().as_ref());
    for cert in path.intermediate_certificates() {
        hit |= matches(cert.subject_public_key_info().as_ref());
    }
    // webpki keeps an anchor's SubjectPublicKeyInfo without its outer SEQUENCE header; a pin is
    // the hash over the full DER, so the header goes back on first.
    let anchor = wrap_sequence(path.anchor().subject_public_key_info.as_ref())?;
    hit |= matches(&anchor);

    if hit {
        Ok(())
    } else {
        Err(Reject::Unpinned)
    }
}

/// The host a pin entry is looked up under. One trailing dot (the absolute form of the same
/// name) is dropped, so it cannot step around an entry. Pins are declared per DNS name: an IP
/// address has no entry, and the policy decides.
fn pinned_host<'a>(name: &'a ServerName<'_>) -> Option<&'a str> {
    match name {
        ServerName::DnsName(dns) => {
            let host: &str = dns.as_ref();
            Some(host.strip_suffix('.').unwrap_or(host))
        }
        _ => None,
    }
}

/// Refuses an RSA end-entity key under the floor. Other key types pass: the provider's
/// algorithm set bounds them when the handshake signature is verified.
fn check_end_entity_key(spki_der: &[u8]) -> Result<(), Reject> {
    match rsa_modulus_bits(spki_der) {
        Some(Some(bits)) if bits < RSA_MIN_BITS => Err(Reject::WeakKey),
        Some(_) => Ok(()),
        None => Err(Reject::BadEncoding),
    }
}

/// The modulus size of an RSA SubjectPublicKeyInfo: `Some(None)` for another key type, `None`
/// when the structure does not parse.
fn rsa_modulus_bits(spki_der: &[u8]) -> Option<Option<usize>> {
    let (spki, _) = tlv(spki_der, TAG_SEQUENCE)?;
    let (algorithm, key) = tlv(spki, TAG_SEQUENCE)?;
    let (oid, _) = tlv(algorithm, TAG_OID)?;
    if oid != OID_RSA_ENCRYPTION {
        return Some(None);
    }
    let (bits, _) = tlv(key, TAG_BIT_STRING)?;
    // The first byte counts unused bits; a key is a whole number of bytes.
    let (unused, rsa_key) = bits.split_first()?;
    if *unused != 0 {
        return None;
    }
    let (rsa_key, _) = tlv(rsa_key, TAG_SEQUENCE)?;
    let (modulus, _) = tlv(rsa_key, TAG_INTEGER)?;
    let start = modulus.iter().position(|b| *b != 0)?;
    let significant = modulus.get(start..)?;
    let top = significant.first()?;
    Some(Some((significant.len() - 1) * 8 + (8 - top.leading_zeros() as usize)))
}

/// Reads one DER element with the expected tag: its contents and what follows it. Lengths up
/// to two bytes, which covers everything inside a certificate of at most `MAX_CERT_DER` bytes.
fn tlv(input: &[u8], tag: u8) -> Option<(&[u8], &[u8])> {
    let (found, rest) = input.split_first()?;
    if *found != tag {
        return None;
    }
    let (first, rest) = rest.split_first()?;
    let (len, rest) = match *first {
        short if short < 0x80 => (usize::from(short), rest),
        0x81 => {
            let (len, rest) = rest.split_first()?;
            (usize::from(*len), rest)
        }
        0x82 => {
            let (len, rest) = rest.split_first_chunk::<2>()?;
            (usize::from(u16::from_be_bytes(*len)), rest)
        }
        _ => return None,
    };
    rest.split_at_checked(len)
}

/// `contents` as a DER SEQUENCE. An anchor comes from a root of at most `MAX_ROOT_DER` bytes,
/// so the two-byte length form always fits; anything longer is refused, never truncated.
fn wrap_sequence(contents: &[u8]) -> Result<Vec<u8>, Reject> {
    let len = contents.len();
    let mut out = Vec::with_capacity(len + 4);
    out.push(TAG_SEQUENCE);
    if len < 0x80 {
        out.push(len as u8);
    } else if len <= 0xff {
        out.extend_from_slice(&[0x81, len as u8]);
    } else {
        let len = u16::try_from(len).map_err(|_| Reject::Oversize)?;
        out.push(0x82);
        out.extend_from_slice(&len.to_be_bytes());
    }
    out.extend_from_slice(contents);
    Ok(out)
}

/// webpki's reason as one label (the table in the module header).
fn from_webpki(err: webpki::Error) -> Reject {
    use webpki::Error as E;
    match err {
        E::CertExpired { .. } => Reject::Expired,
        E::CertNotValidYet { .. } => Reject::NotYetValid,
        E::CertNotValidForName(_) | E::UnsupportedNameType => Reject::NameMismatch,
        E::UnsupportedSignatureAlgorithmContext(_)
        | E::UnsupportedSignatureAlgorithmForPublicKeyContext(_) => Reject::UnsupportedAlgorithm,
        E::BadDer
        | E::BadDerTime
        | E::TrailingData(_)
        | E::MalformedExtensions
        | E::ExtensionValueInvalid
        | E::InvalidSerialNumber
        | E::InvalidCertValidity
        | E::EmptyEkuExtension
        | E::MalformedDnsIdentifier
        | E::MalformedNameConstraint
        | E::InvalidNetworkMaskConstraint
        | E::UnsupportedCertVersion => Reject::BadEncoding,
        // Unknown issuer, a wrong signature, an end entity used as a CA, a wrong EKU, path and
        // name constraints, the path-building budgets, and whatever a later webpki adds: the
        // chain is not one this client trusts.
        _ => Reject::BadChain,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn wrap_sequence_uses_the_shortest_length_form() {
        assert_eq!(wrap_sequence(&[]), Ok(vec![0x30, 0x00]));
        assert_eq!(wrap_sequence(&[7; 0x7f]).map(|v| v[..2].to_vec()), Ok(vec![0x30, 0x7f]));
        assert_eq!(wrap_sequence(&[7; 0x80]).map(|v| v[..3].to_vec()), Ok(vec![0x30, 0x81, 0x80]));
        assert_eq!(
            wrap_sequence(&[7; 0x1234]).map(|v| v[..4].to_vec()),
            Ok(vec![0x30, 0x82, 0x12, 0x34])
        );
    }

    #[test]
    fn test_reject_sequence_above_two_length_bytes() {
        assert_eq!(wrap_sequence(&vec![0; 0x1_0000]), Err(Reject::Oversize));
    }

    #[test]
    fn tlv_reads_what_wrap_sequence_wrote() {
        for len in [0usize, 1, 0x7f, 0x80, 0xff, 0x100, 0x1234] {
            let body = vec![0xa5; len];
            let mut der = wrap_sequence(&body).expect("wraps");
            der.push(0xee);
            assert_eq!(tlv(&der, TAG_SEQUENCE), Some((body.as_slice(), &[0xee][..])));
        }
    }

    #[test]
    fn test_reject_tlv_truncated_or_wrong_tag() {
        assert_eq!(tlv(&[], TAG_SEQUENCE), None);
        assert_eq!(tlv(&[0x30], TAG_SEQUENCE), None);
        assert_eq!(tlv(&[0x30, 0x02, 0x00], TAG_SEQUENCE), None);
        assert_eq!(tlv(&[0x30, 0x82, 0x00], TAG_SEQUENCE), None);
        assert_eq!(tlv(&[0x30, 0x83, 0, 0, 0], TAG_SEQUENCE), None);
        assert_eq!(tlv(&[0x31, 0x00], TAG_SEQUENCE), None);
    }

    /// An RSA SubjectPublicKeyInfo whose modulus has exactly `bits` bits.
    fn rsa_spki(bits: usize) -> Vec<u8> {
        let mut modulus = vec![0x00, 1 << ((bits - 1) % 8)];
        modulus.extend(vec![0xff; (bits - 1) / 8]);
        let mut key = vec![TAG_INTEGER, 0x82];
        key.extend_from_slice(&(modulus.len() as u16).to_be_bytes());
        key.extend_from_slice(&modulus);
        key.extend_from_slice(&[TAG_INTEGER, 0x03, 0x01, 0x00, 0x01]);
        let mut bit_string = vec![0x00];
        bit_string.extend(wrap_sequence(&key).expect("wraps"));
        let mut algorithm = vec![TAG_OID, OID_RSA_ENCRYPTION.len() as u8];
        algorithm.extend_from_slice(OID_RSA_ENCRYPTION);
        algorithm.extend_from_slice(&[0x05, 0x00]);
        let mut spki = wrap_sequence(&algorithm).expect("wraps");
        spki.extend_from_slice(&[TAG_BIT_STRING, 0x82]);
        spki.extend_from_slice(&(bit_string.len() as u16).to_be_bytes());
        spki.extend_from_slice(&bit_string);
        wrap_sequence(&spki).expect("wraps")
    }

    #[test]
    fn rsa_key_at_the_floor_passes() {
        assert_eq!(rsa_modulus_bits(&rsa_spki(RSA_MIN_BITS)), Some(Some(RSA_MIN_BITS)));
        assert_eq!(check_end_entity_key(&rsa_spki(RSA_MIN_BITS)), Ok(()));
        assert_eq!(check_end_entity_key(&rsa_spki(4096)), Ok(()));
    }

    #[test]
    fn test_reject_rsa_key_one_bit_under_the_floor() {
        assert_eq!(rsa_modulus_bits(&rsa_spki(RSA_MIN_BITS - 1)), Some(Some(RSA_MIN_BITS - 1)));
        assert_eq!(check_end_entity_key(&rsa_spki(RSA_MIN_BITS - 1)), Err(Reject::WeakKey));
        assert_eq!(check_end_entity_key(&rsa_spki(1024)), Err(Reject::WeakKey));
    }

    #[test]
    fn test_reject_rsa_key_that_does_not_parse() {
        let mut spki = rsa_spki(RSA_MIN_BITS);
        spki.truncate(spki.len() - 100);
        assert_eq!(check_end_entity_key(&spki), Err(Reject::BadEncoding));
        assert_eq!(check_end_entity_key(&[]), Err(Reject::BadEncoding));
    }

    #[test]
    fn another_key_type_is_left_to_the_provider() {
        // id-ecPublicKey with prime256v1, a 65-byte point.
        let mut algorithm = vec![TAG_OID, 7, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
        algorithm.extend_from_slice(&[TAG_OID, 8, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07]);
        let mut spki = wrap_sequence(&algorithm).expect("wraps");
        spki.extend_from_slice(&[TAG_BIT_STRING, 66, 0x00]);
        spki.extend_from_slice(&[0x04; 65]);
        let spki = wrap_sequence(&spki).expect("wraps");
        assert_eq!(rsa_modulus_bits(&spki), Some(None));
        assert_eq!(check_end_entity_key(&spki), Ok(()));
    }
}
