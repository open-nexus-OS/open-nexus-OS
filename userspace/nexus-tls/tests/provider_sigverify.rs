// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! G3 (TASK-0193 P1), signature half: every verification algorithm of RFC-0129 §Algorithms
//! accepts its vectors and refuses a changed bit, a short signature and a short key. Vectors from
//! the fixture certificates and from an independent implementation (OpenSSL) over the fixture keys.

use rustls::crypto::CryptoProvider;
use rustls::pki_types::{alg_id, AlgorithmIdentifier, SignatureVerificationAlgorithm};

mod support;
use support::*;

/// One DER TLV: (tag, the whole TLV, its contents, the rest).
fn tlv(input: &[u8]) -> (u8, &[u8], &[u8], &[u8]) {
    let (len, header) = match input[1] {
        short @ 0..=0x7f => (usize::from(short), 2),
        0x81 => (usize::from(input[2]), 3),
        0x82 => (usize::from(u16::from_be_bytes([input[2], input[3]])), 4),
        other => panic!("fixture length form {other:#x}"),
    };
    let end = header + len;
    (input[0], &input[..end], &input[header..end], &input[end..])
}

/// The TLVs inside a constructed value: (tag, whole TLV, contents) each.
fn children(mut content: &[u8]) -> Vec<(u8, &[u8], &[u8])> {
    let mut out = Vec::new();
    while !content.is_empty() {
        let (tag, whole, inner, rest) = tlv(content);
        out.push((tag, whole, inner));
        content = rest;
    }
    out
}

/// The key bytes webpki hands a verifier: the SubjectPublicKeyInfo's bit string, unwrapped.
fn spki_key(spki: &[u8]) -> &[u8] {
    let (_, _, content, _) = tlv(spki);
    &children(content)[1].2[1..]
}

struct Cert<'a> {
    tbs: &'a [u8],
    signature_alg: &'a [u8],
    signature: &'a [u8],
    key: &'a [u8],
}

fn cert(der: &[u8]) -> Cert<'_> {
    let (_, _, content, _) = tlv(der);
    let parts = children(content);
    // tbsCertificate: [0] version, serial, signature, issuer, validity, subject, spki, ...
    let spki = children(parts[0].2)[6].1;
    Cert {
        tbs: parts[0].1,
        signature_alg: parts[1].2,
        signature: &parts[2].2[1..],
        key: spki_key(spki),
    }
}

fn sig_alg(
    provider: &CryptoProvider,
    key: AlgorithmIdentifier,
    sig: AlgorithmIdentifier,
) -> &'static dyn SignatureVerificationAlgorithm {
    let mut found = provider
        .signature_verification_algorithms
        .all
        .iter()
        .filter(|a| a.public_key_alg_id() == key && a.signature_alg_id() == sig);
    let alg = *found.next().expect("algorithm in the provider");
    assert!(found.next().is_none(), "one algorithm per (key, signature) pair");
    alg
}

/// Accepts the triple, and refuses it with one bit changed in the message or the signature.
fn assert_verifies(alg: &dyn SignatureVerificationAlgorithm, key: &[u8], msg: &[u8], sig: &[u8]) {
    assert!(alg.verify_signature(key, msg, sig).is_ok(), "{alg:?} accepts");
    assert!(alg.verify_signature(key, &flipped(msg, msg.len() / 2), sig).is_err(), "{alg:?} msg");
    assert!(alg.verify_signature(key, msg, &flipped(sig, sig.len() - 1)).is_err(), "{alg:?} sig");
    assert!(alg.verify_signature(key, msg, &sig[..sig.len() - 1]).is_err(), "{alg:?} short sig");
    assert!(alg.verify_signature(&key[..key.len() - 1], msg, sig).is_err(), "{alg:?} short key");
}

// Signature verification
// ---------------------------------------------------------------------------------------------

const EC_ROOT_SPKI: &[u8] = include_bytes!("fixtures/ec-root.spki.der"); // P-256
const EC_INT_SPKI: &[u8] = include_bytes!("fixtures/ec-int.spki.der"); // P-384
const RSA_ROOT_SPKI: &[u8] = include_bytes!("fixtures/rsa-root.spki.der"); // RSA-2048

/// What the vectors below sign.
const SIGNED: &[u8] = b"nexus-tls signature known answer";

const SIG_ECDSA_P256_SHA256: &str = "\
    3046022100dbde79a45b7888d1e96898fd6bd4ea495aae10b913acb6ecce1b930e099413c90221008d76df7f\
    802de7a1cfb0053c2e5d9c2e465aa24b8022f61ce7cd8e6bb4e43611";
const SIG_ECDSA_P256_SHA384: &str = "\
    3046022100a318486f3ecea9d6e359ad9b5bdb13bc0fac1a513dad6dcf28f45be6ef43f94402210085339a17\
    deebd44a11109a0e7096006e809c151834e51f01971a3dc32f1981d8";
const SIG_ECDSA_P384_SHA256: &str = "\
    3065023100dad0a8730124fb8fb2a0acdd21af31e26f701be4d0e502dd4849b2ad7a5b012952a797889d56f7\
    285d67780a001b06aa02302289a6e2a68e85203c260a7b71db8e2e4be15f6030023ef301244ede68e8a00ab9\
    5fe3719f33315b8209aada8f8878f2";
const SIG_ECDSA_P384_SHA384: &str = "\
    306502306b250fdb5be6acb444cda39472966f2e92b6b1066f3dd6ac3294824ef5ca19e82e6bf76bc8193c7a\
    5ad0a537aaeabd8d023100b87fa1146014b04db232c54a2e1febccaab616c1d0787d888c3120100159e767fc\
    e0c5054f77f06ced3b3ba69c9dbc39";
const SIG_RSA_PKCS1_SHA256: &str = "\
    918ea6b5b3301fe670fc77fcca3663aa26aafe17cc60cac7659852cee0bf80ec0e7b3189bf86ecab03873f22\
    9fb759e71af02f92d2faaf878ec84a49ce82bdf9b6ece9d2000d58a59303012de1979fb19250d1852d811862\
    cb9d78285f67a843b54a3cb473b3902c03feba2980c341cd3b5374225f04a54af9ced289a21c4478fa586525\
    a2bce5faf9aa38762f6e3d12d679549334b0200d32cae5c8fe84e6b807a32bb4b2b864fee7ef067e9cc37d59\
    e487dabf98db5b3aa790509d35a100606aa8cc7f2470dc3f602611e1f41e5c7d45a65e9d71f3db9c4796d637\
    5439a5e794d0988b47ebf6519cdb5220024592727dedb404544d7fd795d99e74a317f401";
const SIG_RSA_PKCS1_SHA384: &str = "\
    948e7fd57f15def7dd3831d940d1fd922aa4ece693d422fa1e76aade25b78b6e0a48bf816bcdb66b5947d9b0\
    93428837a8dbe4ef52a9499d4b173499ee1178f513536a910c0c4797cf5cc7cbd83533fad1d5b0b011661c07\
    c4424de1d8db1ed978f5eaf131bdc8c3e37cbb8db512154d1b8d38e19e6469cbcf662804f70a7f2c63dffaf6\
    5bc8600cd1174761cebdf465f5b37640a453721be67d62b220372d6a256ec7e16faaa4c6ba555aa69a576edb\
    ecde5d8a03bce8b16ddf4c6d087a74fd4392702881f80c95f25b2a1996fcd8ff37c554711b5a3cb2c8f1a874\
    928ddd21eb9e9dc620f2456af96ebbbdf2f696269334cc516a4f3d44822dc397f63dcc92";
const SIG_RSA_PKCS1_SHA512: &str = "\
    2f87d5e344cac8254b0559fda34ee9d28b1ac0c2807bc38920e45f2ebc3466af0a11ca629c8ac9a98c9a25de\
    283c5c2cb2e3e7b14549229cb80fbf96c2f9297fa6f3b6ba7611d9fba3d29c6e189d69f169c197fed7ee3e73\
    3e5e95cff10dc54969211ea4fec863ac29da5eea0f7811fdcc3d0f497a3f0af2af75cdd46e3772b6b4e827aa\
    02d42e9d8551eb1ab3b15f3fc392c5eafc7d62a53a48376140ca359f3fd9b04acc75a4cccaf23eda35723864\
    39b0e343e2d92943e3ecb8b42a74727b4eef95b9c10895d971e9715da7962144bdc499b80275d2b9cb6c779b\
    5eeecedb495857b1dba2af02bc768bf1a3021078a1ee528b49f18094c7234ea77cc5c59d";
const SIG_RSA_PSS_SHA256: &str = "\
    7f690333959f32f86544705533f333c240419a98b16ad5aa8a675e31e5d1710c2f7409d3fb820ea2a8bf9eb1\
    1f22fd4e045ff76030bd409884b7b5a6abc2f02f557e7c29732b2de4c009e3582f818e5e603884e6e882df9b\
    c3557e7e7af6b9089c6f1edbcffdccd1137af45b2afc1db4445a749dc5623bdbdb3932698b2f363ba8aedd4d\
    f88dc56b95bffaad64561de646ab0c7efa7fdb9f7afa4b84b9b84b6e79888a9f243614a8456c9a9118432ffb\
    0703378f54bf3a2e4a66031423a0821da863946895bdc0b881482d497213d78837e3ecfc46305dc127c11a84\
    cfa229c58cee8c373a22be12889b8d443eb2ea2b6a96d06a0eed44fd49b491a926ed3111";
const SIG_RSA_PSS_SHA384: &str = "\
    53f533fcd28045493da0269fca841a4f565a3003618381dd4c0b1d166af8a7a2977715b0f0a7cb645f3516aa\
    29103208f772fe5434811f3c11f39ee8deecb88fdaaff1ac77ad4bb3b5fa0486298d7b74301834295212ba64\
    01022541c0d3141212cf865953473ddc277973c5ed72749559b04a24b5ad5d3c3035e3da13c7372a2d3a305e\
    d4d3dbe99bf39e087f26eeb16b1d060972395a4ac91f22e7eb1918129c77680db0ad17f46aab63048e0214d9\
    8722c5a26c944a9a6d757801c4bc1f2bd59a8fff55a525cb4b0c0df23603dba71b00fcd879e3b3464405f815\
    0b2e4dd8c1624f27a4cc10f6213a2b1998144a03ce4836a97d0ee03c52699c55a9092618";
const SIG_RSA_PSS_SHA512: &str = "\
    41a407e9a169ab97a8ea623579102ed49bac7701d50a95bced6aae6883c539548b4394ad94fa6bf70dcfc2a3\
    9ad25e820d64925e71171996d13d0aebc28ca9cc6c66b9ce26d890d6f309e584f8121efe1be0a7e85cf3f04f\
    007ee67b500f6e3d65869dabd11e4814e60d621d556bdc35df8d5f25e320aa4447fe2a8e6bd009113e2300f1\
    72492a159596abc7353eb79da494198cee2d20eac4d2ad25f463406e1c5cc1ad6cfe3505f9070b5beecfbbbe\
    68704ff96186ee88daf6d640e3bc477c7a135ab44cbecc55bce67ba0c47147b1c500f3a56c4585b14e775cbf\
    b79aa8e8d1e13ae8d661c3dd912446fea1848f4ae1cd2cac7ca4f9aba5116706c75c59dc";
/// A valid PKCS#1 v1.5 SHA-256 signature over `SIGNED` by the 1024-bit key of `rsa1024-leaf`.
const SIG_RSA1024_PKCS1_SHA256: &str = "\
    758715374a718df1c67160348f0450371337d4d7a34f3930a2923483354721eab89435c04734dfe8d5a08f18\
    021ccd80fa5da2b1fdb24329e04eda746e3ca6872f27f127aa9389ceb848c61fbd6a8f2baec75054c753f111\
    db2695d1b946107cef1ee0c01d5ddf66dceb0da9e95a9f88f4726bd3c05962d2805f01b942411284";

#[test]
fn ecdsa_verifies_every_curve_and_hash_pair() {
    let p = provider();
    let (p256, p384) = (spki_key(EC_ROOT_SPKI), spki_key(EC_INT_SPKI));
    let pairs = [
        (alg_id::ECDSA_P256, alg_id::ECDSA_SHA256, p256, SIG_ECDSA_P256_SHA256),
        (alg_id::ECDSA_P256, alg_id::ECDSA_SHA384, p256, SIG_ECDSA_P256_SHA384),
        (alg_id::ECDSA_P384, alg_id::ECDSA_SHA256, p384, SIG_ECDSA_P384_SHA256),
        (alg_id::ECDSA_P384, alg_id::ECDSA_SHA384, p384, SIG_ECDSA_P384_SHA384),
    ];
    for (key_alg, sig_id, key, sig) in pairs {
        let alg = sig_alg(&p, key_alg, sig_id);
        assert_verifies(alg, key, SIGNED, &hex(sig));
        // The digest is part of the algorithm: the same signature under the other hash fails.
        let other = if sig_id == alg_id::ECDSA_SHA256 {
            alg_id::ECDSA_SHA384
        } else {
            alg_id::ECDSA_SHA256
        };
        assert!(sig_alg(&p, key_alg, other).verify_signature(key, SIGNED, &hex(sig)).is_err());
        // A point of the other curve is not a key of this one.
        let foreign = if key_alg == alg_id::ECDSA_P256 { p384 } else { p256 };
        assert!(alg.verify_signature(foreign, SIGNED, &hex(sig)).is_err());
    }
}

#[test]
fn ecdsa_verifies_the_fixture_chain() {
    let p = provider();
    // ec-int is signed by ec-root (P-256), ec-leaf by ec-int (P-384), both with SHA-384.
    let int = cert(include_bytes!("fixtures/ec-int.der"));
    let leaf = cert(include_bytes!("fixtures/ec-leaf.der"));
    for (signed, issuer_key, key_alg) in
        [(&int, spki_key(EC_ROOT_SPKI), alg_id::ECDSA_P256), (&leaf, int.key, alg_id::ECDSA_P384)]
    {
        assert_eq!(signed.signature_alg, alg_id::ECDSA_SHA384.as_ref());
        assert_verifies(
            sig_alg(&p, key_alg, alg_id::ECDSA_SHA384),
            issuer_key,
            signed.tbs,
            signed.signature,
        );
    }
}

#[test]
fn test_reject_ecdsa_signature_encoding() {
    let p = provider();
    let alg = sig_alg(&p, alg_id::ECDSA_P256, alg_id::ECDSA_SHA256);
    let key = spki_key(EC_ROOT_SPKI);
    let good = hex(SIG_ECDSA_P256_SHA256);
    let mut trailing = good.clone();
    trailing.push(0);
    // r = s = 0, DER-valid in shape but zero is no scalar; r = 0 is refused by the DER reader.
    let zeros = [0x30, 0x06, 0x02, 0x01, 0x00, 0x02, 0x01, 0x00];
    // The fixed-width r || s form is not what X.509 or TLS carry.
    let raw = [0x11u8; 64];
    for bad in [&trailing[..], &zeros, &raw, &[]] {
        assert!(alg.verify_signature(key, SIGNED, bad).is_err(), "{bad:02x?}");
    }
    // A compressed key is refused although it names the same point.
    let mut compressed = key[..33].to_vec();
    compressed[0] = 0x02 | (key[64] & 1);
    assert!(alg.verify_signature(&compressed, SIGNED, &good).is_err());
}

#[test]
fn ed25519_rfc8032_test_1() {
    let p = provider();
    let alg = sig_alg(&p, alg_id::ED25519, alg_id::ED25519);
    let key = hex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
    let sig = hex("e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155\
                   5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b");
    assert!(alg.verify_signature(&key, b"", &sig).is_ok());
    assert!(alg.verify_signature(&key, b"x", &sig).is_err());
    assert!(alg.verify_signature(&key, b"", &flipped(&sig, 0)).is_err());
    assert!(alg.verify_signature(&key, b"", &flipped(&sig, 63)).is_err());
    assert!(alg.verify_signature(&key, b"", &sig[..63]).is_err());
    assert!(alg.verify_signature(&flipped(&key, 0), b"", &sig).is_err());
    assert!(alg.verify_signature(&key[..31], b"", &sig).is_err());
    // The fixture's Ed25519 key parses as one (its certificate is signed by the P-384 CA).
    let ed_leaf = cert(include_bytes!("fixtures/ed-leaf.der"));
    assert_eq!(ed_leaf.key.len(), 32);
    assert!(alg.verify_signature(ed_leaf.key, b"", &sig).is_err());
}

#[test]
fn rsa_verifies_pkcs1_and_pss_with_every_hash() {
    let p = provider();
    let key = spki_key(RSA_ROOT_SPKI);
    let vectors = [
        (alg_id::RSA_PKCS1_SHA256, SIG_RSA_PKCS1_SHA256),
        (alg_id::RSA_PKCS1_SHA384, SIG_RSA_PKCS1_SHA384),
        (alg_id::RSA_PKCS1_SHA512, SIG_RSA_PKCS1_SHA512),
        (alg_id::RSA_PSS_SHA256, SIG_RSA_PSS_SHA256),
        (alg_id::RSA_PSS_SHA384, SIG_RSA_PSS_SHA384),
        (alg_id::RSA_PSS_SHA512, SIG_RSA_PSS_SHA512),
    ];
    for (sig_id, sig) in vectors {
        let sig = hex(sig);
        assert_verifies(sig_alg(&p, alg_id::RSA_ENCRYPTION, sig_id), key, SIGNED, &sig);
        // Padding and digest are part of the algorithm: no other one accepts this signature.
        for (other, _) in vectors.iter().filter(|(other, _)| *other != sig_id) {
            let other = sig_alg(&p, alg_id::RSA_ENCRYPTION, *other);
            assert!(other.verify_signature(key, SIGNED, &sig).is_err(), "{other:?}");
        }
    }
    // The fixture chain: rsa-leaf is signed by rsa-root with sha256WithRSAEncryption.
    let leaf = cert(include_bytes!("fixtures/rsa-leaf.der"));
    assert_eq!(leaf.signature_alg, alg_id::RSA_PKCS1_SHA256.as_ref());
    let alg = sig_alg(&p, alg_id::RSA_ENCRYPTION, alg_id::RSA_PKCS1_SHA256);
    assert_verifies(alg, key, leaf.tbs, leaf.signature);
}

#[test]
fn test_reject_rsa_modulus_below_2048() {
    let p = provider();
    let weak = cert(include_bytes!("fixtures/rsa1024-leaf.der")).key;
    let sig = hex(SIG_RSA1024_PKCS1_SHA256);
    assert_eq!(sig.len(), 128, "a 1024-bit signature");
    // The signature is genuine (OpenSSL made and accepts it); only the key size refuses it.
    // provider/sigverify.rs's unit tests pin the typed reason and both ends of 2048..=8192.
    for sig_id in [alg_id::RSA_PKCS1_SHA256, alg_id::RSA_PSS_SHA256] {
        let alg = sig_alg(&p, alg_id::RSA_ENCRYPTION, sig_id);
        assert!(alg.verify_signature(weak, SIGNED, &sig).is_err(), "{alg:?}");
    }
    // The control: the same call shape with the 2048-bit key and its signature is accepted.
    let alg = sig_alg(&p, alg_id::RSA_ENCRYPTION, alg_id::RSA_PKCS1_SHA256);
    assert!(alg
        .verify_signature(spki_key(RSA_ROOT_SPKI), SIGNED, &hex(SIG_RSA_PKCS1_SHA256))
        .is_ok());
}

#[test]
fn test_reject_rsa_key_that_is_not_a_key() {
    let p = provider();
    let alg = sig_alg(&p, alg_id::RSA_ENCRYPTION, alg_id::RSA_PKCS1_SHA256);
    let key = spki_key(RSA_ROOT_SPKI);
    let sig = hex(SIG_RSA_PKCS1_SHA256);
    let mut trailing = key.to_vec();
    trailing.push(0);
    // An even modulus (the last byte of n sits just before the exponent's five-byte TLV).
    let even = flipped(key, key.len() - 6);
    assert_eq!(&key[key.len() - 5..], [0x02, 0x03, 0x01, 0x00, 0x01], "e = 65537 ends the key");
    for bad in [&trailing[..], &even, &key[..key.len() - 5], &[]] {
        assert!(alg.verify_signature(bad, SIGNED, &sig).is_err());
    }
    // A signature of the wrong length for the modulus.
    let mut long = sig.clone();
    long.insert(0, 0);
    assert!(alg.verify_signature(key, SIGNED, &long).is_err());
}

#[test]
fn test_reject_sha1_signature_has_no_algorithm() {
    let sha1 = cert(include_bytes!("fixtures/sha1-leaf.der")).signature_alg;
    let p = provider();
    assert!(p
        .signature_verification_algorithms
        .all
        .iter()
        .all(|a| a.signature_alg_id().as_ref() != sha1));
    // The control: the same question for a SHA-256 certificate finds its algorithm.
    let sha256 = cert(include_bytes!("fixtures/rsa-leaf.der")).signature_alg;
    assert!(p
        .signature_verification_algorithms
        .all
        .iter()
        .any(|a| a.signature_alg_id().as_ref() == sha256));
}
