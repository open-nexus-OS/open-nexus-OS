// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the ciphers and derivations against published vectors: the 802.11 standard's annex
//! (passphrase, pseudo-random function, CCMP, BIP) and RFC 3394's key wrap. The values were taken
//! from the documents and computed a second time with an independent implementation
//! (tests/vectors/README.md); none of them comes from this crate.

use nexus_wlan::cipher::{
    bip_open, bip_seal, ccmp_header, ccmp_open, ccmp_seal, read_bip, read_ccmp_header,
};
use nexus_wlan::crypto::{kdf_sha256, prf_sha1, wrap_key_data, KeyData, Secret};
use nexus_wlan::secret::derive;

fn hex(text: &str) -> Vec<u8> {
    let digits: Vec<u8> = text.bytes().filter(|b| b.is_ascii_hexdigit()).collect();
    digits
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

fn key(text: &str) -> Secret<16> {
    Secret::read(&hex(text)).unwrap()
}

#[test]
fn a_passphrase_becomes_the_standards_key() {
    for (passphrase, name, want) in [
        ("password", "IEEE", "f42c6fc52df0ebef9ebb4b90b38a5f902e83fe1b135a70e23aed762e9710a12e"),
        (
            "ThisIsAPassword",
            "ThisIsASSID",
            "0dc0d6eb90555ed6419756b9a15ec3e3209b63df707dd508d14581f8982721af",
        ),
        (
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "ZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZ",
            "becb93866bb8c3832cb777c2f559807c8c59afcb6eae734885001300a981cc62",
        ),
    ] {
        let derived = derive(passphrase.as_bytes(), name.as_bytes()).unwrap();
        assert_eq!(derived.expose().as_slice(), hex(want));
    }
}

#[test]
fn the_pseudo_random_function_gives_the_standards_values() {
    let mut out = [0u8; 64];
    prf_sha1(&[0x0b; 20], b"prefix", b"Hi There", &mut out);
    assert_eq!(
        out.as_slice(),
        hex("bcd4c650b30b9684951829e0d75f9d54b862175ed9f00606e17d8da35402ffee
             75df78c3d31e0f889f012120c0862beb67753e7439ae242edb8373698356cf5a")
    );
    prf_sha1(b"Jefe", b"prefix", b"what do ya want for nothing?", &mut out);
    assert_eq!(
        out.as_slice(),
        hex("51f4de5b33f249adf81aeb713a3c20f4fe631446fabdfa58244759ae58ef9009
             a99abf4eac2ca5fa87e692c440eb40023e7babb206d61de7b92f41529092b8fc")
    );
}

#[test]
fn the_sha256_derivation_gives_a_second_implementations_value() {
    let input: Vec<u8> = (0..32).collect();
    let mut out = [0u8; 48];
    kdf_sha256(&input, b"label", b"context", &mut out);
    assert_eq!(out.as_slice(), hex(KDF_SHA256));
}

const KDF_SHA256: &str = "7ff8c88aa1220f2dd5a6c309da0aab3404dbdf6baf6b6efffe819298fadc6f12c1d683cc55d5d3490e1cae1a115390ee";

#[test]
fn key_data_unwraps_as_rfc_3394_says() {
    let wrap = key("000102030405060708090a0b0c0d0e0f");
    let plain = hex("00112233445566778899aabbccddeeff");
    let wrapped = hex("1fa68b0a8112b447aef34bd8fb5a7b829d3e862371d2cfe5");
    assert_eq!(KeyData::unwrap(&wrap, &wrapped).unwrap().as_bytes(), plain);
    let mut out = [0u8; 24];
    assert_eq!(wrap_key_data(&wrap, &plain, &mut out).unwrap(), wrapped);
}

#[test]
fn test_reject_key_data_that_was_changed_or_does_not_fit() {
    let wrap = key("000102030405060708090a0b0c0d0e0f");
    let mut wrapped = hex("1fa68b0a8112b447aef34bd8fb5a7b829d3e862371d2cfe5");
    wrapped[9] ^= 1;
    assert!(KeyData::unwrap(&wrap, &wrapped).is_none(), "one bit changed");
    assert!(KeyData::unwrap(&wrap, &wrapped[..23]).is_none(), "not whole blocks");
    assert!(KeyData::unwrap(&wrap, &[]).is_none());
    assert!(KeyData::unwrap(&wrap, &[0; 8]).is_none(), "nothing inside");
    assert!(KeyData::unwrap(&wrap, &[0; 528]).is_none(), "longer than key data may be");
}

/// Standard, annex on test vectors, "CCMP test vector".
#[test]
fn ccmp_gives_the_standards_data_frame() {
    let tk = key("c97c1f67ce371185514a8a19f2bdd52f");
    let header = hex("0848c32c0fd2e128a57c5030f1844408abaea5b8fcba8033");
    let packet = 0xb503_9776_e70c;
    let plain = hex("f8ba1a55d02f85ae967bb62fb6cda8eb7e78a050");
    let mut body = plain.clone();
    let check = ccmp_seal(&tk, &header, packet, &mut body).unwrap();
    assert_eq!(ccmp_header(packet, 0).as_slice(), hex("0ce700207697 03b5"));
    assert_eq!(body, hex("f3d0a2fe9a3dbf2342a643e43246e80c3c04d019"));
    assert_eq!(check.as_slice(), hex("7845ce0b16f97623"));
    assert_eq!(read_ccmp_header(&hex("0ce70020769703b5")), Some((packet, 0)));
    assert!(ccmp_open(&tk, &header, packet, &mut body, &check));
    assert_eq!(body, plain);
}

/// Standard, "CCMP with unicast Deauthentication frame".
#[test]
fn ccmp_gives_the_standards_management_frame() {
    let tk = key("66ed21042f9f26d7115706e40414cf2e");
    let header = hex("c00000000200000001000200000000000200000000006000");
    let mut body = hex("0200");
    let check = ccmp_seal(&tk, &header, 1, &mut body).unwrap();
    assert_eq!(body, hex("1d07"));
    assert_eq!(check.as_slice(), hex("cafd0409bb8bafef"));
}

#[test]
fn test_reject_ccmp_frame_with_any_covered_part_changed() {
    let tk = key("c97c1f67ce371185514a8a19f2bdd52f");
    let header = hex("8841c32c0fd2e128a57c5030f1844408abaea5b8fcba80330500");
    let plain = hex("f8ba1a55d02f85ae967bb62fb6cda8eb7e78a050");
    let mut sealed = plain.clone();
    let check = ccmp_seal(&tk, &header, 7, &mut sealed).unwrap();
    let open = |header: &[u8], packet: u64, body: &[u8], check: &[u8; 8]| {
        let mut body = body.to_vec();
        ccmp_open(&tk, header, packet, &mut body, check) && body == plain
    };
    assert!(open(&header, 7, &sealed, &check));
    let mut repeated = header.clone();
    repeated[1] |= 0x08;
    repeated[23] ^= 0xf0;
    assert!(open(&repeated, 7, &sealed, &check), "a repeat's own bits are not covered");

    assert!(!open(&header, 8, &sealed, &check), "another packet number");
    for at in [0, 5, 11, 17, 24] {
        let mut other = header.clone();
        other[at] ^= 0x01;
        assert!(!open(&other, 7, &sealed, &check), "header byte {at}");
    }
    let mut other = sealed.clone();
    other[3] ^= 1;
    assert!(!open(&header, 7, &other, &check));
    let mut wrong = check;
    wrong[7] ^= 1;
    assert!(!open(&header, 7, &sealed, &wrong));
    assert!(!open(&header[..25], 7, &sealed, &check), "a header shorter than its bits say");
}

/// Standard, "BIP with broadcast Deauthentication frame".
#[test]
fn bip_gives_the_standards_group_management_frame() {
    let igtk = key("4ea9543e09cf2b1eca66ffc58bdecbcf");
    let frame = hex("c0000000ffffffffffff02000000000002000000000009000200");
    let element = bip_seal(&igtk, &frame, 4, 4).unwrap();
    assert_eq!(element.as_slice(), hex("4c1004000400000000004 8dfbfa7b8278872"));
    let whole = [frame.as_slice(), &element].concat();
    assert_eq!(read_bip(&whole), Some((4, 4, frame.as_slice())));
    assert!(bip_open(&igtk, &whole));
}

#[test]
fn test_reject_group_management_frame_that_was_changed() {
    let igtk = key("4ea9543e09cf2b1eca66ffc58bdecbcf");
    let frame = hex("c0000000ffffffffffff02000000000002000000000009000200");
    let whole = [frame.as_slice(), &bip_seal(&igtk, &frame, 4, 4).unwrap()].concat();
    for at in [0, 4, 12, 18, 24, 28, 30, 40] {
        let mut other = whole.clone();
        other[at] ^= 1;
        assert!(!bip_open(&igtk, &other), "byte {at}");
    }
    assert!(!bip_open(&key("00000000000000000000000000000000"), &whole));
    assert!(!bip_open(&igtk, &whole[..17]));
    assert_eq!(read_bip(&whole[3..]), None, "no room for a header before the element");
}
