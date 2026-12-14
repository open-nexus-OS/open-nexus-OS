// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! G2 (TASK-0193 P1): the trust and pin bundles refuse every malformed or oversized input, and
//! round-trip what they accept. Fixtures: tests/fixtures (test vectors, not secrets).

use nexus_tls::{
    Pin, PinEntry, PinSet, Reject, TrustStore, MAX_PINS_PER_HOST, MAX_PIN_HOSTS, MAX_ROOTS,
};
use proptest::prelude::*;

const EC_ROOT: &[u8] = include_bytes!("fixtures/ec-root.der");
const RSA_ROOT: &[u8] = include_bytes!("fixtures/rsa-root.der");

fn hex32(s: &str) -> Pin {
    let s = s.trim();
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).expect("fixture hex");
    }
    out
}

fn roots_bundle() -> Vec<u8> {
    TrustStore::encode_bundle(&[EC_ROOT, RSA_ROOT]).expect("two fixture roots")
}

#[test]
fn trust_bundle_round_trips() {
    let store = TrustStore::from_bundle(&roots_bundle()).expect("loads");
    assert_eq!(store.len(), 2);
}

#[test]
fn test_reject_trust_bundle_truncated() {
    let b = roots_bundle();
    for cut in 0..b.len() {
        assert_eq!(
            TrustStore::from_bundle(&b[..cut]).err(),
            Some(Reject::BadEncoding),
            "cut at {cut}"
        );
    }
}

#[test]
fn test_reject_trust_bundle_bad_magic() {
    let mut b = roots_bundle();
    b[0] = b'X';
    assert_eq!(TrustStore::from_bundle(&b).err(), Some(Reject::BadEncoding));
    let mut v = roots_bundle();
    v[4] = 2; // a version this reader does not know
    assert_eq!(TrustStore::from_bundle(&v).err(), Some(Reject::BadEncoding));
    let mut k = roots_bundle();
    k[5] = 2; // a pins bundle is not a roots bundle
    assert_eq!(TrustStore::from_bundle(&k).err(), Some(Reject::BadEncoding));
}

#[test]
fn test_reject_trust_bundle_too_many_roots() {
    let mut b = roots_bundle();
    b[6..8].copy_from_slice(&((MAX_ROOTS + 1) as u16).to_le_bytes());
    assert_eq!(TrustStore::from_bundle(&b).err(), Some(Reject::Oversize));
    let many = vec![EC_ROOT; MAX_ROOTS + 1];
    assert_eq!(TrustStore::encode_bundle(&many).err(), Some(Reject::Oversize));
}

#[test]
fn test_reject_trust_bundle_trailing_bytes() {
    let mut b = roots_bundle();
    b.push(0);
    assert_eq!(TrustStore::from_bundle(&b).err(), Some(Reject::BadEncoding));
}

#[test]
fn test_reject_trust_bundle_root_oversize() {
    let mut b = roots_bundle();
    b[8..10].copy_from_slice(&5000u16.to_le_bytes());
    assert_eq!(TrustStore::from_bundle(&b).err(), Some(Reject::Oversize));
}

#[test]
fn test_reject_trust_bundle_root_not_a_certificate() {
    let junk: &[u8] = &[0x30, 0x03, 0x02, 0x01, 0x00];
    assert_eq!(TrustStore::encode_bundle(&[junk]).err(), Some(Reject::BadEncoding));
}

#[test]
fn spki_sha256_matches_the_generator() {
    for (der, hex) in [
        (
            &include_bytes!("fixtures/ec-root.spki.der")[..],
            include_str!("fixtures/ec-root.spki-sha256.hex"),
        ),
        (
            &include_bytes!("fixtures/ec-int.spki.der")[..],
            include_str!("fixtures/ec-int.spki-sha256.hex"),
        ),
        (
            &include_bytes!("fixtures/ec-leaf.spki.der")[..],
            include_str!("fixtures/ec-leaf.spki-sha256.hex"),
        ),
        (
            &include_bytes!("fixtures/rsa-leaf.spki.der")[..],
            include_str!("fixtures/rsa-leaf.spki-sha256.hex"),
        ),
        (
            &include_bytes!("fixtures/ed-leaf.spki.der")[..],
            include_str!("fixtures/ed-leaf.spki-sha256.hex"),
        ),
    ] {
        assert_eq!(PinSet::spki_sha256(der), hex32(hex));
    }
}

fn pins_bundle() -> Vec<u8> {
    let leaf = hex32(include_str!("fixtures/ec-leaf.spki-sha256.hex"));
    let root = hex32(include_str!("fixtures/ec-root.spki-sha256.hex"));
    PinSet::encode_bundle(&[
        PinEntry { host: "fetch.test", include_subdomains: false, pins: &[leaf] },
        PinEntry { host: "example.test", include_subdomains: true, pins: &[root, leaf] },
    ])
    .expect("pins encode")
}

#[test]
fn pin_bundle_round_trips_and_looks_up() {
    let set = PinSet::from_bundle(&pins_bundle()).expect("loads");
    let leaf = hex32(include_str!("fixtures/ec-leaf.spki-sha256.hex"));
    assert_eq!(set.for_host("fetch.test"), Some(&[leaf][..]));
    assert_eq!(set.for_host("FETCH.test"), Some(&[leaf][..]));
    assert!(set.for_host("a.fetch.test").is_none(), "no subdomains for fetch.test");
    assert_eq!(set.for_host("a.b.example.test").map(<[Pin]>::len), Some(2));
    assert!(set.for_host("badexample.test").is_none(), "label boundary");
    assert!(set.for_host("other.test").is_none());
}

#[test]
fn test_reject_pin_bundle_malformed() {
    let good = pins_bundle();
    for cut in 0..good.len() {
        assert!(PinSet::from_bundle(&good[..cut]).is_err(), "cut at {cut}");
    }
    let mut trailing = good.clone();
    trailing.push(0);
    assert_eq!(PinSet::from_bundle(&trailing).err(), Some(Reject::BadEncoding));
    let mut flags = good.clone();
    flags[8] = 0x80; // an unknown flag bit
    assert_eq!(PinSet::from_bundle(&flags).err(), Some(Reject::BadEncoding));
    let mut upper = good.clone();
    upper[10] = b'F'; // hosts are stored lowercase
    assert_eq!(PinSet::from_bundle(&upper).err(), Some(Reject::BadEncoding));
    let p = [0u8; 32];
    for bad in ["", ".fetch.test", "fetch.test.", "a..b", "fetch_test", "fetch.test\u{e9}"] {
        let e = [PinEntry { host: bad, include_subdomains: false, pins: &[p] }];
        assert_eq!(PinSet::encode_bundle(&e).err(), Some(Reject::BadEncoding), "{bad:?}");
    }
    let none = [PinEntry { host: "fetch.test", include_subdomains: false, pins: &[] }];
    assert_eq!(PinSet::encode_bundle(&none).err(), Some(Reject::BadEncoding));
    let twice = [
        PinEntry { host: "fetch.test", include_subdomains: false, pins: &[p] },
        PinEntry { host: "fetch.test", include_subdomains: true, pins: &[p] },
    ];
    assert_eq!(PinSet::encode_bundle(&twice).err(), Some(Reject::BadEncoding));
}

#[test]
fn test_reject_pin_bundle_oversize() {
    let p = [0u8; 32];
    let many_pins = vec![p; MAX_PINS_PER_HOST + 1];
    let e = [PinEntry { host: "fetch.test", include_subdomains: false, pins: &many_pins }];
    assert_eq!(PinSet::encode_bundle(&e).err(), Some(Reject::Oversize));
    let mut b = pins_bundle();
    b[6..8].copy_from_slice(&((MAX_PIN_HOSTS + 1) as u16).to_le_bytes());
    assert_eq!(PinSet::from_bundle(&b).err(), Some(Reject::Oversize));
    let long = "a".repeat(254);
    let e = [PinEntry { host: &long, include_subdomains: false, pins: &[p] }];
    assert_eq!(PinSet::encode_bundle(&e).err(), Some(Reject::BadEncoding));
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 4096, ..ProptestConfig::default() })]

    /// Arbitrary bytes never panic either parser; a header-shaped prefix exercises the records.
    #[test]
    fn bundles_never_panic(tail in proptest::collection::vec(any::<u8>(), 0..2048), kind in 1u8..=2) {
        let mut b = b"NXTR\x01".to_vec();
        b.push(kind);
        b.extend_from_slice(&tail);
        let _ = TrustStore::from_bundle(&b);
        let _ = PinSet::from_bundle(&b);
        let _ = TrustStore::from_bundle(&tail);
        let _ = PinSet::from_bundle(&tail);
    }

    /// One flipped byte in a good bundle never loads silently into something else than refused or
    /// the identical meaning (a flip inside a DER may still parse; a flip in the frame must not).
    #[test]
    fn frame_flips_refuse(at in 0usize..10, bit in 0u8..8) {
        let mut b = roots_bundle();
        b[at] ^= 1 << bit;
        prop_assert!(TrustStore::from_bundle(&b).is_err());
    }
}
