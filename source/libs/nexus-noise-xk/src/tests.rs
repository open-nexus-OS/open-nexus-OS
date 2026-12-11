// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! Unit tests of the X25519 wrapper and the handshake's refusal of forged messages.

use super::*;

fn parse_hex_32(hex: &str) -> [u8; 32] {
    assert_eq!(hex.len(), 64, "hex must be 32 bytes");
    let mut out = [0u8; 32];
    let bytes = hex.as_bytes();
    for i in 0..32 {
        let hi = from_hex_nibble(bytes[i * 2]);
        let lo = from_hex_nibble(bytes[i * 2 + 1]);
        out[i] = (hi << 4) | lo;
    }
    out
}

fn from_hex_nibble(b: u8) -> u8 {
    match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        b'A'..=b'F' => b - b'A' + 10,
        _ => panic!("invalid hex nibble"),
    }
}

#[test]
fn x25519_wrapper_matches_rfc7748_vector() {
    // RFC 7748 section 6.1 test vectors.
    let alice_secret =
        parse_hex_32("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a");
    let alice_public_expected =
        parse_hex_32("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a");
    let bob_secret =
        parse_hex_32("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb");
    let bob_public_expected =
        parse_hex_32("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f");
    let shared_expected =
        parse_hex_32("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");

    let alice = X25519Secret::from_bytes(alice_secret);
    let bob = X25519Secret::from_bytes(bob_secret);
    let alice_public = alice.public_key();
    let bob_public = bob.public_key();

    assert_eq!(alice_public.to_bytes(), alice_public_expected);
    assert_eq!(bob_public.to_bytes(), bob_public_expected);

    let alice_shared = alice.diffie_hellman(&bob_public).unwrap().to_bytes();
    let bob_shared = bob.diffie_hellman(&alice_public).unwrap().to_bytes();
    assert_eq!(alice_shared, shared_expected);
    assert_eq!(bob_shared, shared_expected);
}

#[test]
fn x25519_wrapper_rejects_all_zero_shared_secret() {
    let secret = X25519Secret::from_bytes([0x42; 32]);
    let low_order_public = X25519Public::from_bytes([0u8; 32]);
    let result = secret.diffie_hellman(&low_order_public);
    assert!(matches!(result, Err(NoiseError::InvalidSharedSecret)));
}

fn pair() -> (XkInitiator, XkResponder) {
    let i_static = StaticKeypair::from_secret([1u8; 32]);
    let r_static = StaticKeypair::from_secret([2u8; 32]);
    let (i_pub, r_pub) = (i_static.public, r_static.public);
    (XkInitiator::new(i_static, r_pub, [3u8; 32]), XkResponder::new(r_static, i_pub, [4u8; 32]))
}

/// A forged MSG2 (an off-path sender who knows the connection id) is refused and changes
/// nothing: the real MSG2 that arrives after it still completes the handshake.
#[test]
fn test_reject_forged_msg2_leaves_the_handshake_intact() {
    let (mut ini, mut resp) = pair();
    let mut m1 = [0u8; MSG1_LEN];
    ini.write_msg1(&mut m1);
    let mut m2 = [0u8; MSG2_LEN];
    resp.read_msg1_write_msg2(&m1, &mut m2).unwrap();

    let mut forged = m2;
    forged[40] ^= 0x01;
    let mut m3 = [0u8; MSG3_LEN];
    assert!(ini.read_msg2_write_msg3(&forged, &mut m3).is_err());
    let mut other_e = m2;
    other_e[..32].copy_from_slice(&X25519Secret::from_bytes([9u8; 32]).public_key().to_bytes());
    assert!(ini.read_msg2_write_msg3(&other_e, &mut m3).is_err());

    let ik = ini.read_msg2_write_msg3(&m2, &mut m3).expect("the real MSG2 still completes");
    let rk = resp.read_msg3_finish(&m3).expect("the responder finishes");
    assert_eq!(ik.send, rk.recv);
    assert_eq!(ik.recv, rk.send);
}

/// A forged MSG3 is refused and changes nothing: the real MSG3 still finishes.
#[test]
fn test_reject_forged_msg3_leaves_the_handshake_intact() {
    let (mut ini, mut resp) = pair();
    let mut m1 = [0u8; MSG1_LEN];
    ini.write_msg1(&mut m1);
    let mut m2 = [0u8; MSG2_LEN];
    resp.read_msg1_write_msg2(&m1, &mut m2).unwrap();
    let mut m3 = [0u8; MSG3_LEN];
    let ik = ini.read_msg2_write_msg3(&m2, &mut m3).unwrap();

    let mut forged = m3;
    forged[5] ^= 0x80;
    assert!(resp.read_msg3_finish(&forged).is_err());
    let rk = resp.read_msg3_finish(&m3).expect("the real MSG3 still finishes");
    assert_eq!(ik.send, rk.recv);
}
