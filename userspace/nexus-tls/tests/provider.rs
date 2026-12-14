// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! G3 (TASK-0193 P1): the crypto provider against known answers — every primitive rustls is
//! handed, reached the way rustls reaches it (through `crypto_provider`), plus the refusals the
//! invariant names. Published vectors carry their RFC; the TLS record and the signature vectors
//! over `SIGNED` were produced by an independent implementation (OpenSSL) from the fixture keys.
//! Fixtures: tests/fixtures (test vectors, not secrets).

use nexus_tls::{Entropy, EntropyError};
use rustls::crypto::cipher::{InboundOpaqueMessage, OutboundPlainMessage};
use rustls::crypto::tls13::OkmBlock;
use rustls::crypto::{CryptoProvider, SupportedKxGroup};
use rustls::{
    CipherSuite, ContentType, Error, NamedGroup, PeerMisbehaved, ProtocolVersion, SignatureScheme,
    SupportedCipherSuite, Tls13CipherSuite,
};

mod support;
use support::*;

// ---------------------------------------------------------------------------------------------
// Doubles and helpers
// ---------------------------------------------------------------------------------------------

/// The source that is down.
struct FailingEntropy;

impl Entropy for FailingEntropy {
    fn fill(&self, _out: &mut [u8]) -> Result<(), EntropyError> {
        Err(EntropyError)
    }
}

fn suite(provider: &CryptoProvider, id: CipherSuite) -> &'static Tls13CipherSuite {
    provider
        .cipher_suites
        .iter()
        .find_map(|s| match s {
            SupportedCipherSuite::Tls13(s) if s.common.suite == id => Some(*s),
            _ => None,
        })
        .expect("suite in the provider")
}

fn group(provider: &CryptoProvider, name: NamedGroup) -> &'static dyn SupportedKxGroup {
    *provider.kx_groups.iter().find(|g| g.name() == name).expect("group in the provider")
}

// ---------------------------------------------------------------------------------------------
// The set
// ---------------------------------------------------------------------------------------------

#[test]
fn provider_is_the_v1_set_in_order() {
    let p = provider();
    let suites: Vec<_> = p.cipher_suites.iter().map(|s| s.suite()).collect();
    assert_eq!(
        suites,
        [
            CipherSuite::TLS13_CHACHA20_POLY1305_SHA256,
            CipherSuite::TLS13_AES_128_GCM_SHA256,
            CipherSuite::TLS13_AES_256_GCM_SHA384,
        ]
    );
    for s in &p.cipher_suites {
        assert!(s.tls13().expect("TLS 1.3 only").quic.is_none(), "no QUIC in v1");
    }
    let groups: Vec<_> = p.kx_groups.iter().map(|g| g.name()).collect();
    assert_eq!(groups, [NamedGroup::X25519, NamedGroup::secp256r1]);

    assert_eq!(p.signature_verification_algorithms.all.len(), 11);
    let schemes: Vec<_> = p.signature_verification_algorithms.mapping.iter().map(|m| m.0).collect();
    assert_eq!(
        schemes,
        [
            SignatureScheme::ECDSA_NISTP384_SHA384,
            SignatureScheme::ECDSA_NISTP256_SHA256,
            SignatureScheme::ED25519,
            SignatureScheme::RSA_PSS_SHA512,
            SignatureScheme::RSA_PSS_SHA384,
            SignatureScheme::RSA_PSS_SHA256,
            SignatureScheme::RSA_PKCS1_SHA512,
            SignatureScheme::RSA_PKCS1_SHA384,
            SignatureScheme::RSA_PKCS1_SHA256,
        ]
    );
}

#[test]
fn test_reject_client_private_key() {
    let key = include_bytes!("fixtures/ec-leaf.key.der").to_vec();
    let der = rustls::pki_types::PrivateKeyDer::Pkcs8(key.into());
    assert!(provider().key_provider.load_private_key(der).is_err());
}

// ---------------------------------------------------------------------------------------------
// Hash, HMAC, HKDF
// ---------------------------------------------------------------------------------------------

const SHA256_ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
const SHA384_ABC: &str = "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed\
                          8086072ba1e7cc2358baeca134c825a7";

#[test]
fn sha256_and_sha384_fips180_abc() {
    let p = provider();
    for (id, expected) in [
        (CipherSuite::TLS13_AES_128_GCM_SHA256, SHA256_ABC),
        (CipherSuite::TLS13_AES_256_GCM_SHA384, SHA384_ABC),
    ] {
        let hash = suite(&p, id).common.hash_provider;
        let expected = hex(expected);
        assert_eq!(hash.output_len(), expected.len());
        assert_eq!(hash.hash(b"abc").as_ref(), expected);

        // The transcript form: incremental, forked mid-way.
        let mut ctx = hash.start();
        ctx.update(b"a");
        let mut fork = ctx.fork();
        ctx.update(b"bc");
        assert_eq!(ctx.fork_finish().as_ref(), expected);
        assert_eq!(ctx.finish().as_ref(), expected);
        fork.update(b"bc");
        assert_eq!(fork.finish().as_ref(), expected);
    }
}

#[test]
fn hmac_rfc4231_cases_1_and_2() {
    let p = provider();
    let sha256 = suite(&p, CipherSuite::TLS13_CHACHA20_POLY1305_SHA256).hkdf_provider;
    let sha384 = suite(&p, CipherSuite::TLS13_AES_256_GCM_SHA384).hkdf_provider;
    let case1 = (&[0x0b_u8; 20][..], &b"Hi There"[..]);
    let case2 = (&b"Jefe"[..], &b"what do ya want for nothing?"[..]);
    for (hkdf, (key, data), expected) in [
        (sha256, case1, "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"),
        (sha256, case2, "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"),
        (
            sha384,
            case1,
            "afd03944d84895626b0825f4ab46907f15f9dadbe4101ec682aa034c7cebc59c\
             faea9ea9076ede7f4af152e8b2fa9cb6",
        ),
        (
            sha384,
            case2,
            "af45d2e376484031617f78d2b58a6b1b9c7ef464f5a01b47e42ec3736322445e\
             8e2240ca5e69e2c78b3239ecfab21649",
        ),
    ] {
        assert_eq!(hkdf.hmac_sign(&OkmBlock::new(key), data).as_ref(), hex(expected));
    }
}

#[test]
fn hkdf_rfc5869_case_1() {
    let hkdf = suite(&provider(), CipherSuite::TLS13_AES_128_GCM_SHA256).hkdf_provider;
    let expander = hkdf.extract_from_secret(Some(&hex("000102030405060708090a0b0c")), &[0x0b; 22]);
    let mut okm = [0u8; 42];
    expander.expand_slice(&[&hex("f0f1f2f3f4f5f6f7f8f9")], &mut okm).expect("42 bytes fit");
    assert_eq!(
        okm[..],
        hex("3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865")
    );
}

// ---------------------------------------------------------------------------------------------
// AEAD: the primitives against their published vectors, then the TLS 1.3 record around them
// ---------------------------------------------------------------------------------------------

const SUNSCREEN: &[u8] = b"Ladies and Gentlemen of the class of '99: If I could offer you only \
one tip for the future, sunscreen would be it.";

#[test]
fn chacha20_poly1305_rfc8439_2_8_2() {
    use chacha20poly1305::aead::{Aead, KeyInit, Payload};
    let key: Vec<u8> = (0x80..0xa0).collect();
    let cipher = chacha20poly1305::ChaCha20Poly1305::new_from_slice(&key).expect("key");
    let nonce: [u8; 12] = hex("070000004041424344454647").try_into().expect("nonce");
    let sealed = cipher
        .encrypt(&nonce.into(), Payload { msg: SUNSCREEN, aad: &hex("50515253c0c1c2c3c4c5c6c7") })
        .expect("seal");
    assert_eq!(
        sealed,
        hex("d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d6\
             3dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b36\
             92ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc\
             3ff4def08e4b7a9de576d26586cec64b6116\
             1ae10b594f09e26a7e902ecbd0600691")
    );
}

/// The GCM specification's test cases 4 (AES-128) and 16 (AES-256): 60 bytes, 20 bytes of AAD.
#[test]
fn aes_gcm_specification_cases_4_and_16() {
    use aes_gcm::aead::{Aead, KeyInit, Payload};
    let plain = hex("d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a72\
                     1c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39");
    let aad = hex("feedfacedeadbeeffeedfacedeadbeefabaddad2");
    let nonce: [u8; 12] = hex("cafebabefacedbaddecaf888").try_into().expect("nonce");
    let key = hex("feffe9928665731c6d6a8f9467308308feffe9928665731c6d6a8f9467308308");
    let payload = || Payload { msg: &plain, aad: &aad };

    let aes128 = aes_gcm::Aes128Gcm::new_from_slice(&key[..16]).expect("key");
    assert_eq!(
        aes128.encrypt(&nonce.into(), payload()).expect("seal"),
        hex("42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e\
             21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e091\
             5bc94fbc3221a5db94fae95ae7121a47")
    );
    let aes256 = aes_gcm::Aes256Gcm::new_from_slice(&key).expect("key");
    assert_eq!(
        aes256.encrypt(&nonce.into(), payload()).expect("seal"),
        hex("522dc1f099567d07f47f37a32a84427d643a8cdcbfe5c0c97598a2bd2555d1aa\
             8cb08e48590dbb3da7b08b1056828838c5f61e6393ba7a0abcc9f662\
             76fc6ece0f4e1768cddf8853bb2d551b")
    );
}

const RECORD_CONTENT: &[u8] = b"nexus-tls record known answer";
const RECORD_SEQ: u64 = 0x0102_0304_0506_0708;

/// The traffic secret 0x40, 0x41, … of the suite's hash length; key and iv are derived from it by
/// HKDF-Expand-Label (RFC 8446 §7.3), the record is §5.2 with sequence `RECORD_SEQ`.
const RECORD_CHACHA20_POLY1305: &str = "\
    4083dad1a6da82cb4aefc030bf6940ece6b55492a607a3a34c9f5a676504e43a68e96708f136eb4c77039e89\
    a432";
const RECORD_AES_128_GCM: &str = "\
    18be3299e32939f4e68fe361a681c7695bcc862871f608ebf2947d7ced31698caffd84a47a23ce3d40aed55f\
    214f";
const RECORD_AES_256_GCM: &str = "\
    218692a96d22796fddf817ff3ae11a7e27422c2a2442c994d7d4e7e44d282380dc9c375e2ee0cbd7c6b99ec9\
    f897";

const RECORDS: [(CipherSuite, &str); 3] = [
    (CipherSuite::TLS13_CHACHA20_POLY1305_SHA256, RECORD_CHACHA20_POLY1305),
    (CipherSuite::TLS13_AES_128_GCM_SHA256, RECORD_AES_128_GCM),
    (CipherSuite::TLS13_AES_256_GCM_SHA384, RECORD_AES_256_GCM),
];

/// The suite's traffic keys as rustls derives them, through our HKDF.
fn traffic_keys(
    suite: &Tls13CipherSuite,
) -> (rustls::crypto::cipher::AeadKey, rustls::crypto::cipher::Iv) {
    let secret: Vec<u8> = (0x40u8..).take(suite.common.hash_provider.output_len()).collect();
    let expander = suite.hkdf_provider.expander_for_okm(&OkmBlock::new(&secret));
    (
        rustls::internal::derive_traffic_key(expander.as_ref(), suite.aead_alg),
        rustls::internal::derive_traffic_iv(expander.as_ref()),
    )
}

fn open(
    suite: &Tls13CipherSuite,
    record: &mut [u8],
    seq: u64,
) -> Result<(ContentType, Vec<u8>), Error> {
    let (key, iv) = traffic_keys(suite);
    let msg =
        InboundOpaqueMessage::new(ContentType::ApplicationData, ProtocolVersion::TLSv1_2, record);
    let plain = suite.aead_alg.decrypter(key, iv).decrypt(msg, seq)?;
    Ok((plain.typ, plain.payload.to_vec()))
}

#[test]
fn tls13_record_known_answers() {
    let p = provider();
    for (id, expected) in RECORDS {
        let suite = suite(&p, id);
        let expected = hex(expected);
        let (key, iv) = traffic_keys(suite);
        let mut encrypter = suite.aead_alg.encrypter(key, iv);
        let msg = OutboundPlainMessage {
            typ: ContentType::ApplicationData,
            version: ProtocolVersion::TLSv1_3,
            payload: RECORD_CONTENT.into(),
        };
        assert_eq!(encrypter.encrypted_payload_len(RECORD_CONTENT.len()), expected.len());
        let wire = encrypter.encrypt(msg, RECORD_SEQ).expect("encrypt").encode();
        // The header is the AAD: application_data, 0x0303, the ciphertext length.
        assert_eq!(wire[..5], [0x17, 0x03, 0x03, 0x00, expected.len() as u8], "{id:?}");
        assert_eq!(wire[5..], expected[..], "{id:?}");

        let mut record = expected.clone();
        let (typ, plain) = open(suite, &mut record, RECORD_SEQ).expect("decrypt");
        assert_eq!((typ, &plain[..]), (ContentType::ApplicationData, RECORD_CONTENT));
    }
}

#[test]
fn test_reject_aead_bad_tag() {
    let p = provider();
    for (id, expected) in RECORDS {
        let suite = suite(&p, id);
        let good = hex(expected);
        // A flipped bit in the tag, in the ciphertext, in the first byte; and the wrong sequence.
        for at in [good.len() - 1, good.len() - 16, good.len() / 3, 0] {
            let tampered = flipped(&good, at);
            let mut record = tampered.clone();
            assert_eq!(
                open(suite, &mut record, RECORD_SEQ).err(),
                Some(Error::DecryptError),
                "{id:?}"
            );
            // Nothing was decrypted in place: the buffer still holds what the peer sent.
            assert_eq!(record, tampered, "{id:?} byte {at}");
        }
        let mut record = good.clone();
        assert_eq!(open(suite, &mut record, RECORD_SEQ + 1).err(), Some(Error::DecryptError));
        assert_eq!(record, good, "{id:?} wrong sequence");
        // Shorter than a tag: refused before any arithmetic.
        let mut short = good[..15].to_vec();
        assert_eq!(open(suite, &mut short, RECORD_SEQ).err(), Some(Error::DecryptError));
        assert_eq!(open(suite, &mut [], RECORD_SEQ).err(), Some(Error::DecryptError));
    }
}

// ---------------------------------------------------------------------------------------------
// Key exchange and randomness
// ---------------------------------------------------------------------------------------------

const X25519_ALICE_SECRET: &str =
    "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a";
const X25519_ALICE_PUBLIC: &str =
    "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a";
const X25519_BOB_PUBLIC: &str = "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f";
const X25519_SHARED: &str = "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742";

fn invalid_key_share() -> Option<Error> {
    Some(Error::PeerMisbehaved(PeerMisbehaved::InvalidKeyShare))
}

#[test]
fn x25519_rfc7748_6_1() {
    let p = provider_over(FixedEntropy(hex(X25519_ALICE_SECRET)));
    let kx = group(&p, NamedGroup::X25519).start().expect("start");
    assert_eq!(kx.group(), NamedGroup::X25519);
    assert_eq!(kx.pub_key(), hex(X25519_ALICE_PUBLIC));
    let shared = kx.complete(&hex(X25519_BOB_PUBLIC)).expect("complete");
    assert_eq!(shared.secret_bytes(), hex(X25519_SHARED));
}

#[test]
fn test_reject_x25519_all_zero_shared() {
    let p = provider_over(FixedEntropy(hex(X25519_ALICE_SECRET)));
    let x25519 = group(&p, NamedGroup::X25519);
    // The points of small order every scalar sends to zero: 0, 1, and p - 1.
    let mut one = [0u8; 32];
    one[0] = 1;
    let p_minus_1 = hex("ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f");
    for peer in [&[0u8; 32][..], &one, &p_minus_1] {
        let kx = x25519.start().expect("start");
        assert_eq!(kx.complete(peer).err(), invalid_key_share(), "{peer:02x?}");
    }
    for peer in [&[9u8; 31][..], &[9u8; 33], &[]] {
        let kx = x25519.start().expect("start");
        assert_eq!(kx.complete(peer).err(), invalid_key_share(), "length {}", peer.len());
    }
}

// RFC 5903 §8.1: i, g^i, g^r, and the x-coordinate of g^ir.
const P256_SECRET: &str = "c88f01f510d9ac3f70a292daa2316de544e9aab8afe84049c62a9c57862d1433";
const P256_PUBLIC: &str = "04dad0b65394221cf9b051e1feca5787d098dfe637fc90b9ef945d0c3772581180\
                           5271a0461cdb8252d61f1c456fa3e59ab1f45b33accf5f58389e0577b8990bb3";
const P256_PEER: &str = "04d12dfb5289c8d4f81208b70270398c342296970a0bccb74c736fc7554494bf63\
                         56fbf3ca366cc23e8157854c13c58d6aac23f046ada30f8353e74f33039872ab";
const P256_SHARED: &str = "d6840f6b42f6edafd13116e0e12565202fef8e9ece7dce03812464d04b9442de";

#[test]
fn p256_ecdh_rfc5903_8_1() {
    let p = provider_over(FixedEntropy(hex(P256_SECRET)));
    let kx = group(&p, NamedGroup::secp256r1).start().expect("start");
    assert_eq!(kx.group(), NamedGroup::secp256r1);
    assert_eq!(kx.pub_key(), hex(P256_PUBLIC));
    let shared = kx.complete(&hex(P256_PEER)).expect("complete");
    assert_eq!(shared.secret_bytes(), hex(P256_SHARED));
}

#[test]
fn test_reject_p256_invalid_peer_point() {
    let p = provider_over(FixedEntropy(hex(P256_SECRET)));
    let secp256r1 = group(&p, NamedGroup::secp256r1);
    let peer = hex(P256_PEER);
    let off_curve = flipped(&peer, 64);
    let mut compressed = peer[..33].to_vec();
    compressed[0] = 0x03; // the same point, compressed: y of g^r is odd
    let mut zero_point = vec![0u8; 65];
    zero_point[0] = 0x04;
    let mut hybrid = peer.clone();
    hybrid[0] = 0x07;
    for bad in [&off_curve[..], &compressed, &zero_point, &hybrid, &[0x00], &peer[..64], &[]] {
        let kx = secp256r1.start().expect("start");
        assert_eq!(kx.complete(bad).err(), invalid_key_share(), "{bad:02x?}");
    }
}

#[test]
fn test_reject_entropy_unavailable() {
    let p = provider_over(FailingEntropy);
    for name in [NamedGroup::X25519, NamedGroup::secp256r1] {
        assert_eq!(group(&p, name).start().err(), Some(Error::FailedToGetRandomBytes), "{name:?}");
    }
    let mut buf = [0xa5u8; 32];
    assert!(p.secure_random.fill(&mut buf).is_err());
    assert_eq!(buf, [0xa5u8; 32], "a failed fill invents no bytes");

    // A source too short for the request fails the same way: no partial, no padded scalar.
    let p = provider_over(FixedEntropy(vec![7; 16]));
    for name in [NamedGroup::X25519, NamedGroup::secp256r1] {
        assert_eq!(group(&p, name).start().err(), Some(Error::FailedToGetRandomBytes), "{name:?}");
    }
    assert!(p.secure_random.fill(&mut buf).is_err());
}

#[test]
fn test_reject_p256_scalar_outside_the_group() {
    // A source that only ever yields zero, or only the all-ones value above the group order,
    // gives no valid scalar: start() ends in an error after its bounded draws, with no fallback.
    for byte in [0x00, 0xff] {
        let p = provider_over(FixedEntropy(vec![byte; 32]));
        let started = group(&p, NamedGroup::secp256r1).start();
        assert_eq!(started.err(), Some(Error::FailedToGetRandomBytes));
    }
}

#[test]
fn secure_random_is_the_injected_entropy() {
    let p = provider();
    let mut buf = [0u8; 48];
    p.secure_random.fill(&mut buf).expect("fill");
    assert_eq!(buf.to_vec(), (1..=48).collect::<Vec<u8>>());
}

// ---------------------------------------------------------------------------------------------
