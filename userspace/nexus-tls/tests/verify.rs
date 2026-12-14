// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! G1 (TASK-0193 P1) and the chain half of G2: the server-certificate verifier accepts the
//! fixture chains and refuses, with one label each, a chain that does not lead to the store, a
//! wrong name, a date outside the validity, a missing pin, an algorithm or key outside the set
//! and an input above its bound. The same refusals keep their label through the rustls adapter.

use nexus_tls::{
    reject_from_rustls, server_cert_verifier, verify_server, Clock, Pin, PinEntry, PinPolicy,
    PinSet, Reject, TrustStore, MAX_CERT_DER, MAX_CHAIN_CERTS,
};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use std::sync::Arc;
use std::time::Duration;

const EC_ROOT: &[u8] = include_bytes!("fixtures/ec-root.der");
const EC_INT: &[u8] = include_bytes!("fixtures/ec-int.der");
const EC_LEAF: &[u8] = include_bytes!("fixtures/ec-leaf.der");
const ED_LEAF: &[u8] = include_bytes!("fixtures/ed-leaf.der");
const OTHER_LEAF: &[u8] = include_bytes!("fixtures/other-leaf.der");
const NOEKU_LEAF: &[u8] = include_bytes!("fixtures/noeku-leaf.der");
const NONCA_LEAF: &[u8] = include_bytes!("fixtures/nonca-leaf.der");
const ROGUE_ROOT: &[u8] = include_bytes!("fixtures/rogue-root.der");
const ROGUE_LEAF: &[u8] = include_bytes!("fixtures/rogue-leaf.der");
const RSA_ROOT: &[u8] = include_bytes!("fixtures/rsa-root.der");
const RSA_LEAF: &[u8] = include_bytes!("fixtures/rsa-leaf.der");
const RSA1024_LEAF: &[u8] = include_bytes!("fixtures/rsa1024-leaf.der");
const SHA1_LEAF: &[u8] = include_bytes!("fixtures/sha1-leaf.der");

// SHA-256 over the full SubjectPublicKeyInfo DER, as the generator (OpenSSL) computed it.
const EC_ROOT_PIN: &str = include_str!("fixtures/ec-root.spki-sha256.hex");
const EC_INT_PIN: &str = include_str!("fixtures/ec-int.spki-sha256.hex");
const EC_LEAF_PIN: &str = include_str!("fixtures/ec-leaf.spki-sha256.hex");
const RSA_ROOT_PIN: &str = include_str!("fixtures/rsa-root.spki-sha256.hex");
const ROGUE_ROOT_PIN: &str = include_str!("fixtures/rogue-root.spki-sha256.hex");

/// 2026-01-01T00:00:00Z, every fixture's notBefore.
const NOT_BEFORE: u64 = 1_767_225_600;
/// 2036-01-01T00:00:00Z, every fixture's notAfter.
const NOT_AFTER: u64 = 2_082_758_400;
/// 2027-01-01T00:00:00Z.
const NOW: u64 = 1_798_761_600;

const HOST: &str = "fetch.test";

fn name(host: &str) -> ServerName<'static> {
    ServerName::try_from(host).expect("a server name").to_owned()
}

fn store(roots: &[&[u8]]) -> TrustStore {
    TrustStore::from_roots(roots).expect("fixture roots load")
}

fn pin(hex: &str) -> Pin {
    let hex = hex.trim();
    assert_eq!(hex.len(), 64, "a SHA-256 in hex");
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).expect("hex");
    }
    out
}

fn pins_for(host: &str, pins: &[Pin]) -> PinSet {
    let entry = PinEntry { host, include_subdomains: false, pins };
    PinSet::from_bundle(&PinSet::encode_bundle(&[entry]).expect("encodes")).expect("loads")
}

/// One call of `verify_server`. `Chain::ec()` is the accepted EC chain for `fetch.test` at
/// `NOW` with no pins in the way; a test changes the one field it is about.
struct Chain<'a> {
    roots: &'a [&'a [u8]],
    pins: PinSet,
    policy: PinPolicy,
    now: u64,
    host: &'a str,
    leaf: &'a [u8],
    intermediates: &'a [&'a [u8]],
}

impl Chain<'_> {
    fn ec() -> Chain<'static> {
        Chain {
            roots: &[EC_ROOT],
            pins: PinSet::empty(),
            policy: PinPolicy::WhereDeclared,
            now: NOW,
            host: HOST,
            leaf: EC_LEAF,
            intermediates: &[EC_INT],
        }
    }

    /// The EC chain with `pins` required.
    fn pinned(pins: PinSet) -> Chain<'static> {
        Chain { pins, policy: PinPolicy::Required, ..Chain::ec() }
    }

    /// `leaf` directly under the RSA root.
    fn rsa(leaf: &[u8]) -> Chain<'_> {
        Chain { roots: &[RSA_ROOT], leaf, intermediates: &[], ..Chain::ec() }
    }

    fn check(&self) -> Result<(), Reject> {
        verify_server(
            &store(self.roots),
            &self.pins,
            self.policy,
            self.now,
            &name(self.host),
            self.leaf,
            self.intermediates,
        )
    }
}

fn ec_leaf_at(leaf: &[u8], now: u64) -> Result<(), Reject> {
    Chain { leaf, now, ..Chain::ec() }.check()
}

// ---- accepts ----------------------------------------------------------------------------

#[test]
fn accepts_ec_chain() {
    assert_eq!(Chain::ec().check(), Ok(()));
}

#[test]
fn accepts_ed25519_leaf() {
    assert_eq!(ec_leaf_at(ED_LEAF, NOW), Ok(()));
}

#[test]
fn accepts_rsa_leaf() {
    assert_eq!(Chain::rsa(RSA_LEAF).check(), Ok(()));
}

#[test]
fn accepts_at_not_before() {
    assert_eq!(ec_leaf_at(EC_LEAF, NOT_BEFORE), Ok(()));
}

#[test]
fn accepts_at_not_after() {
    assert_eq!(ec_leaf_at(EC_LEAF, NOT_AFTER), Ok(()));
}

#[test]
fn accepts_pin_on_leaf() {
    assert_eq!(Chain::pinned(pins_for(HOST, &[pin(EC_LEAF_PIN)])).check(), Ok(()));
}

#[test]
fn accepts_pin_on_intermediate() {
    assert_eq!(Chain::pinned(pins_for(HOST, &[pin(EC_INT_PIN)])).check(), Ok(()));
}

/// The anchor's SPKI is hashed as full DER: the pin is the generator's own hash of the root key.
#[test]
fn accepts_pin_on_root() {
    assert_eq!(
        pin(EC_ROOT_PIN),
        PinSet::spki_sha256(include_bytes!("fixtures/ec-root.spki.der")),
        "the fixture hash is over the full SubjectPublicKeyInfo"
    );
    assert_eq!(Chain::pinned(pins_for(HOST, &[pin(EC_ROOT_PIN)])).check(), Ok(()));
}

/// The same for an anchor whose SPKI needs the two-byte length form (294 bytes).
#[test]
fn accepts_pin_on_rsa_root() {
    let pins = pins_for(HOST, &[pin(RSA_ROOT_PIN)]);
    let chain = Chain { pins, policy: PinPolicy::Required, ..Chain::rsa(RSA_LEAF) };
    assert_eq!(chain.check(), Ok(()));
}

#[test]
fn accepts_one_matching_pin_among_others() {
    let pins = pins_for(HOST, &[pin(ROGUE_ROOT_PIN), [0x5a; 32], pin(EC_INT_PIN)]);
    assert_eq!(Chain::pinned(pins).check(), Ok(()));
}

#[test]
fn accepts_where_declared_without_an_entry() {
    let pins = pins_for("elsewhere.test", &[pin(ROGUE_ROOT_PIN)]);
    assert_eq!(Chain { pins, ..Chain::ec() }.check(), Ok(()));
}

#[test]
fn accepts_a_chain_of_exactly_the_bound() {
    // The path uses one of them; the bound counts what was presented.
    let intermediates = [EC_INT; MAX_CHAIN_CERTS - 1];
    assert_eq!(Chain { intermediates: &intermediates, ..Chain::ec() }.check(), Ok(()));
}

#[test]
fn accepts_extra_presented_certificates_the_path_does_not_use() {
    let chain = Chain { intermediates: &[ROGUE_ROOT, EC_INT, EC_ROOT], ..Chain::ec() };
    assert_eq!(chain.check(), Ok(()));
}

// ---- refusals: chain ----------------------------------------------------------------------

#[test]
fn test_reject_bad_chain() {
    let chain = Chain { leaf: ROGUE_LEAF, intermediates: &[ROGUE_ROOT], ..Chain::ec() };
    assert_eq!(chain.check(), Err(Reject::BadChain));
}

#[test]
fn test_reject_empty_store() {
    let chain = Chain { roots: &[], intermediates: &[EC_INT, EC_ROOT], ..Chain::ec() };
    assert_eq!(chain.check(), Err(Reject::BadChain));
}

#[test]
fn test_reject_missing_intermediate() {
    assert_eq!(Chain { intermediates: &[], ..Chain::ec() }.check(), Err(Reject::BadChain));
}

#[test]
fn test_reject_tampered_signature() {
    // The last byte of a certificate is the last byte of its signature.
    let mut leaf = EC_LEAF.to_vec();
    *leaf.last_mut().expect("not empty") ^= 0x01;
    assert_eq!(ec_leaf_at(&leaf, NOW), Err(Reject::BadChain));

    let mut intermediate = EC_INT.to_vec();
    *intermediate.last_mut().expect("not empty") ^= 0x01;
    let chain = Chain { intermediates: &[&intermediate], ..Chain::ec() };
    assert_eq!(chain.check(), Err(Reject::BadChain));
}

#[test]
fn test_reject_tampered_body() {
    // A changed bit in the signed part (the serial number) breaks the issuer's signature.
    let mut leaf = EC_LEAF.to_vec();
    leaf[16] ^= 0x01;
    assert_eq!(ec_leaf_at(&leaf, NOW), Err(Reject::BadChain));
}

#[test]
fn test_reject_issuer_not_ca() {
    let chain = Chain { leaf: NONCA_LEAF, intermediates: &[EC_LEAF, EC_INT], ..Chain::ec() };
    assert_eq!(chain.check(), Err(Reject::BadChain));
}

#[test]
fn test_reject_wrong_eku() {
    assert_eq!(ec_leaf_at(NOEKU_LEAF, NOW), Err(Reject::BadChain));
}

#[test]
fn test_reject_weak_rsa_key() {
    assert_eq!(Chain::rsa(RSA1024_LEAF).check(), Err(Reject::WeakKey));
}

#[test]
fn test_reject_sha1_signature() {
    assert_eq!(Chain::rsa(SHA1_LEAF).check(), Err(Reject::UnsupportedAlgorithm));
}

#[test]
fn test_reject_bad_encoding() {
    assert_eq!(ec_leaf_at(&[0x30, 0x03, 0x02, 0x01, 0x00], NOW), Err(Reject::BadEncoding));
    assert_eq!(ec_leaf_at(&[], NOW), Err(Reject::BadEncoding));
    assert_eq!(ec_leaf_at(&EC_LEAF[..EC_LEAF.len() - 1], NOW), Err(Reject::BadEncoding));
}

// ---- refusals: name and time --------------------------------------------------------------

#[test]
fn test_reject_name_mismatch() {
    assert_eq!(ec_leaf_at(OTHER_LEAF, NOW), Err(Reject::NameMismatch));
    let subdomain = Chain { host: "sub.fetch.test", ..Chain::ec() };
    assert_eq!(subdomain.check(), Err(Reject::NameMismatch));
}

#[test]
fn test_reject_ip_address_for_a_dns_certificate() {
    assert_eq!(Chain { host: "192.0.2.1", ..Chain::ec() }.check(), Err(Reject::NameMismatch));
}

#[test]
fn test_reject_expired() {
    assert_eq!(ec_leaf_at(EC_LEAF, NOT_AFTER + 1), Err(Reject::Expired));
}

#[test]
fn test_reject_not_yet_valid() {
    assert_eq!(ec_leaf_at(EC_LEAF, NOT_BEFORE - 1), Err(Reject::NotYetValid));
    assert_eq!(ec_leaf_at(EC_LEAF, 0), Err(Reject::NotYetValid));
}

// ---- refusals: pins -----------------------------------------------------------------------

#[test]
fn test_reject_unpinned() {
    let pins = pins_for(HOST, &[pin(ROGUE_ROOT_PIN), [0u8; 32]]);
    assert_eq!(Chain::pinned(pins).check(), Err(Reject::Unpinned));
}

#[test]
fn test_reject_unpinned_host_without_entry() {
    assert_eq!(Chain::pinned(PinSet::empty()).check(), Err(Reject::Unpinned));
    let elsewhere = pins_for("elsewhere.test", &[pin(EC_LEAF_PIN)]);
    assert_eq!(Chain::pinned(elsewhere).check(), Err(Reject::Unpinned));
}

/// A declared pin holds under `WhereDeclared` too: the policy only decides hosts without one.
#[test]
fn test_reject_unpinned_where_declared_with_an_entry() {
    let pins = pins_for(HOST, &[pin(ROGUE_ROOT_PIN)]);
    assert_eq!(Chain { pins, ..Chain::ec() }.check(), Err(Reject::Unpinned));
}

/// Pins are read from the validated path: a certificate the server merely presented does not
/// satisfy one.
#[test]
fn test_reject_pin_on_presented_certificate_outside_the_path() {
    for intermediates in [[EC_INT, ROGUE_ROOT], [ROGUE_ROOT, EC_INT]] {
        let pins = pins_for(HOST, &[pin(ROGUE_ROOT_PIN)]);
        let chain = Chain { intermediates: &intermediates, ..Chain::pinned(pins) };
        assert_eq!(chain.check(), Err(Reject::Unpinned));
    }
}

/// A pin never replaces the chain: the rogue chain with its own root pinned is still a bad chain.
#[test]
fn test_reject_pinned_but_untrusted_chain() {
    let pins = pins_for(HOST, &[pin(ROGUE_ROOT_PIN)]);
    let chain = Chain { leaf: ROGUE_LEAF, intermediates: &[ROGUE_ROOT], ..Chain::pinned(pins) };
    assert_eq!(chain.check(), Err(Reject::BadChain));
}

/// The absolute form of a pinned name cannot step around its entry.
#[test]
fn test_reject_trailing_dot_does_not_skip_the_pin() {
    const ABSOLUTE: &str = "fetch.test.";
    if ServerName::try_from(ABSOLUTE).is_err() {
        return; // The name type refuses the form itself.
    }
    let pins = pins_for(HOST, &[pin(ROGUE_ROOT_PIN)]);
    let out = Chain { host: ABSOLUTE, pins, ..Chain::ec() }.check();
    assert!(matches!(out, Err(Reject::Unpinned | Reject::NameMismatch)), "{out:?}");
}

// ---- refusals: bounds, before anything is parsed ------------------------------------------

#[test]
fn test_reject_chain_too_long() {
    let intermediates = [EC_INT; MAX_CHAIN_CERTS];
    let chain = Chain { intermediates: &intermediates, ..Chain::ec() };
    assert_eq!(chain.check(), Err(Reject::Oversize));
    // Refused on the count alone: none of these would parse.
    let garbage: &[u8] = &[0xff; 4];
    let chain = Chain { leaf: garbage, intermediates: &[garbage; MAX_CHAIN_CERTS], ..Chain::ec() };
    assert_eq!(chain.check(), Err(Reject::Oversize));
}

#[test]
fn test_reject_cert_oversize() {
    // Not certificates at all: the bound answers before the parser sees them.
    let big = vec![0xffu8; MAX_CERT_DER + 1];
    assert_eq!(ec_leaf_at(&big, NOW), Err(Reject::Oversize));
    let chain = Chain { intermediates: &[EC_INT, &big], ..Chain::ec() };
    assert_eq!(chain.check(), Err(Reject::Oversize));
}

#[test]
fn cert_of_exactly_the_bound_reaches_the_parser() {
    let at_bound = vec![0xffu8; MAX_CERT_DER];
    assert_eq!(ec_leaf_at(&at_bound, NOW), Err(Reject::BadEncoding));
    // An unused presented certificate of the bound's size does not disturb the valid path.
    let chain = Chain { intermediates: &[EC_INT, &at_bound], ..Chain::ec() };
    assert_eq!(chain.check(), Ok(()));
}

// ---- the rustls adapter -------------------------------------------------------------------

struct FixedClock(u64);

impl Clock for FixedClock {
    fn unix_now(&self) -> Option<u64> {
        Some(self.0)
    }
}

struct NoClock;

impl Clock for NoClock {
    fn unix_now(&self) -> Option<u64> {
        None
    }
}

fn at(secs: u64) -> Arc<dyn Clock> {
    Arc::new(FixedClock(secs))
}

/// One call of the adapter's `verify_server_cert`. `Case::good()` is the accepted EC chain,
/// pinned on its leaf, with a clock at `NOW`.
struct Case {
    clock: Arc<dyn Clock>,
    roots: &'static [&'static [u8]],
    pins: PinSet,
    host: &'static str,
    leaf: Vec<u8>,
    intermediates: Vec<Vec<u8>>,
}

impl Case {
    fn good() -> Self {
        Self {
            clock: at(NOW),
            roots: &[EC_ROOT],
            pins: pins_for(HOST, &[pin(EC_LEAF_PIN)]),
            host: HOST,
            leaf: EC_LEAF.to_vec(),
            intermediates: vec![EC_INT.to_vec()],
        }
    }

    fn rsa(leaf: &[u8]) -> Self {
        Self { roots: &[RSA_ROOT], leaf: leaf.to_vec(), intermediates: vec![], ..Self::good() }
    }

    fn rogue() -> Self {
        Self { leaf: ROGUE_LEAF.to_vec(), intermediates: vec![ROGUE_ROOT.to_vec()], ..Self::good() }
    }

    /// `rustls_now` is what rustls would pass as the time; the adapter must not read it.
    fn run_at(&self, rustls_now: u64) -> Result<(), rustls::Error> {
        let verifier = server_cert_verifier(
            self.clock.clone(),
            store(self.roots),
            self.pins.clone(),
            PinPolicy::Required,
        );
        let intermediates: Vec<CertificateDer<'_>> =
            self.intermediates.iter().map(|der| CertificateDer::from(der.as_slice())).collect();
        verifier
            .verify_server_cert(
                &CertificateDer::from(self.leaf.as_slice()),
                &intermediates,
                &name(self.host),
                &[],
                UnixTime::since_unix_epoch(Duration::from_secs(rustls_now)),
            )
            .map(|_| ())
    }

    fn run(&self) -> Result<(), rustls::Error> {
        self.run_at(NOW)
    }

    fn label(&self) -> Option<Reject> {
        self.run().err().map(|err| reject_from_rustls(&err))
    }
}

#[test]
fn adapter_accepts_the_pinned_chain() {
    assert_eq!(Case::good().run(), Ok(()));
}

#[test]
fn test_reject_no_trusted_time() {
    let case = Case { clock: Arc::new(NoClock), ..Case::good() };
    assert_eq!(case.run(), Err(rustls::Error::FailedToGetCurrentTime));
    assert_eq!(case.label(), Some(Reject::NoTrustedTime));
    // Without a time nothing else is looked at: a chain that parses nowhere gets the same answer.
    let garbage = Case { leaf: vec![0xff; MAX_CERT_DER + 1], ..case };
    assert_eq!(garbage.label(), Some(Reject::NoTrustedTime));
}

/// The injected clock decides, not the time rustls passes in.
#[test]
fn adapter_reads_only_the_injected_clock() {
    assert_eq!(Case::good().run_at(NOT_AFTER + 1), Ok(()));
    assert_eq!(Case::good().run_at(0), Ok(()));
    let late = Case { clock: at(NOT_AFTER + 1), ..Case::good() };
    assert_eq!(late.run_at(NOW).err().map(|e| reject_from_rustls(&e)), Some(Reject::Expired));
}

/// Every label the verifier can produce, each through the adapter and back.
#[test]
fn labels_survive_the_round_trip_through_rustls() {
    let too_many = vec![EC_INT.to_vec(); MAX_CHAIN_CERTS];
    let cases: Vec<(Reject, Case)> = vec![
        (Reject::BadChain, Case::rogue()),
        (Reject::BadChain, Case { leaf: NOEKU_LEAF.to_vec(), ..Case::good() }),
        (Reject::NameMismatch, Case { leaf: OTHER_LEAF.to_vec(), ..Case::good() }),
        (Reject::Expired, Case { clock: at(NOT_AFTER + 1), ..Case::good() }),
        (Reject::NotYetValid, Case { clock: at(NOT_BEFORE - 1), ..Case::good() }),
        (Reject::Unpinned, Case { pins: pins_for(HOST, &[pin(ROGUE_ROOT_PIN)]), ..Case::good() }),
        (Reject::Unpinned, Case { pins: PinSet::empty(), ..Case::good() }),
        (Reject::NoTrustedTime, Case { clock: Arc::new(NoClock), ..Case::good() }),
        (Reject::UnsupportedAlgorithm, Case::rsa(SHA1_LEAF)),
        (Reject::WeakKey, Case::rsa(RSA1024_LEAF)),
        (Reject::BadEncoding, Case { leaf: vec![0x30, 0x03, 0x02, 0x01, 0x00], ..Case::good() }),
        (Reject::Oversize, Case { leaf: vec![0xff; MAX_CERT_DER + 1], ..Case::good() }),
        (Reject::Oversize, Case { intermediates: too_many, ..Case::good() }),
    ];
    for (want, case) in &cases {
        assert_eq!(case.label(), Some(*want), "{want}");
    }
}

/// A pin failure, and only a pin failure, reaches rustls as `ApplicationVerificationFailure`.
#[test]
fn only_unpinned_is_an_application_verification_failure() {
    let carrier =
        rustls::Error::InvalidCertificate(rustls::CertificateError::ApplicationVerificationFailure);
    let unpinned = Case { pins: pins_for(HOST, &[pin(ROGUE_ROOT_PIN)]), ..Case::good() };
    assert_eq!(unpinned.run(), Err(carrier.clone()));
    let no_entry = Case { pins: PinSet::empty(), ..Case::good() };
    assert_eq!(no_entry.run(), Err(carrier.clone()));

    let others = [
        Case::rogue(),
        Case::rsa(SHA1_LEAF),
        Case::rsa(RSA1024_LEAF),
        Case { leaf: OTHER_LEAF.to_vec(), ..Case::good() },
        Case { leaf: NOEKU_LEAF.to_vec(), ..Case::good() },
        Case { clock: at(NOT_AFTER + 1), ..Case::good() },
        Case { clock: at(NOT_BEFORE - 1), ..Case::good() },
        Case { clock: Arc::new(NoClock), ..Case::good() },
        Case { leaf: vec![0xff; MAX_CERT_DER + 1], ..Case::good() },
        Case { leaf: vec![0x30, 0x00], ..Case::good() },
    ];
    for case in &others {
        let err = case.run().expect_err("refused");
        assert_ne!(err, carrier, "{err:?}");
        assert_ne!(reject_from_rustls(&err), Reject::Unpinned, "{err:?}");
    }
}

#[test]
fn adapter_offers_the_providers_schemes() {
    let verifier =
        server_cert_verifier(at(NOW), store(&[EC_ROOT]), PinSet::empty(), PinPolicy::Required);
    let schemes = verifier.supported_verify_schemes();
    assert!(schemes.contains(&rustls::SignatureScheme::ED25519));
    assert!(schemes.contains(&rustls::SignatureScheme::ECDSA_NISTP256_SHA256));
    assert!(schemes.contains(&rustls::SignatureScheme::RSA_PSS_SHA256));
    assert!(!schemes.contains(&rustls::SignatureScheme::RSA_PKCS1_SHA1));
    assert!(!schemes.contains(&rustls::SignatureScheme::ECDSA_SHA1_Legacy));
}
