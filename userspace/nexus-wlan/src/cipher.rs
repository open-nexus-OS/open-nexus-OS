// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the two frame ciphers of a WPA2 network in software: CCMP for data and for the
//! management frames sent to one station, BIP for those sent to all. A chip that ciphers by its
//! own key table does not run them; the model access point, the tests and a chip without them do.
//! The packet number's header is read here for every chip, because the replay check is ours.
//! OWNERS: @runtime @security
//! STATUS: Experimental (TASK-0249 P1)
//! TEST_COVERAGE: tests/crypto.rs (the standard's vectors for each)

use aes::Aes128;
use ccm::aead::{consts, AeadInOut};
use ccm::Ccm;
use cmac::{Cmac, KeyInit, Mac};

use crate::crypto::{same, Secret};

type Ccm8 = Ccm<Aes128, consts::U8, consts::U13>;

/// Bytes between the 802.11 header and the body of a CCMP frame.
pub const CCMP_HEADER: usize = 8;
/// Bytes behind the body.
pub const CCMP_CHECK: usize = 8;
/// The element that ends a protected group management frame.
pub const BIP_ELEMENT: usize = 18;

/// Frame control bits.
const TYPE_MASK: u8 = 0x0c;
const TYPE_DATA: u8 = 0x08;
const TYPE_MANAGEMENT: u8 = 0x00;
const SUBTYPE_QOS: u8 = 0x80;
const TO_AND_FROM_DS: u8 = 0x03;
const PROTECTED: u8 = 0x40;

/// A frame that no cipher can take: its header is shorter than its own bits say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadFrame;

/// The packet number header of a CCMP frame.
#[must_use]
pub fn ccmp_header(packet: u64, key: u8) -> [u8; CCMP_HEADER] {
    let pn = packet.to_le_bytes();
    [pn[0], pn[1], 0, 0x20 | (key & 3) << 6, pn[2], pn[3], pn[4], pn[5]]
}

/// The packet number and the key index of a CCMP frame, from the bytes behind the 802.11 header.
/// `None` when they are missing or name another cipher.
#[must_use]
pub fn read_ccmp_header(bytes: &[u8]) -> Option<(u64, u8)> {
    let head: &[u8; CCMP_HEADER] = bytes.first_chunk()?;
    if head[3] & 0x20 == 0 {
        return None;
    }
    let packet = u64::from_le_bytes([head[0], head[1], head[4], head[5], head[6], head[7], 0, 0]);
    Some((packet, head[3] >> 6))
}

/// Encrypts `body` in place and returns its check. `header` is the 802.11 header.
pub fn ccmp_seal(
    key: &Secret<16>,
    header: &[u8],
    packet: u64,
    body: &mut [u8],
) -> Result<[u8; CCMP_CHECK], BadFrame> {
    let (nonce, aad, aad_len) = ccmp_inputs(header, packet)?;
    let cipher = Ccm8::new(key.expose().into());
    let aad = aad.get(..aad_len).ok_or(BadFrame)?;
    let tag =
        cipher.encrypt_inout_detached(&nonce.into(), aad, body.into()).map_err(|_| BadFrame)?;
    Ok(tag.into())
}

/// Decrypts `body` in place; `false` when its check does not hold, and `body` is then not to be
/// used.
#[must_use]
pub fn ccmp_open(
    key: &Secret<16>,
    header: &[u8],
    packet: u64,
    body: &mut [u8],
    check: &[u8; CCMP_CHECK],
) -> bool {
    let Ok((nonce, aad, aad_len)) = ccmp_inputs(header, packet) else { return false };
    let Some(aad) = aad.get(..aad_len) else { return false };
    let cipher = Ccm8::new(key.expose().into());
    cipher.decrypt_inout_detached(&nonce.into(), aad, body.into(), check.into()).is_ok()
}

/// The nonce and the bytes of the header the check covers: what a repeat of the frame may change
/// is masked out.
fn ccmp_inputs(header: &[u8], packet: u64) -> Result<([u8; 13], [u8; 30], usize), BadFrame> {
    let fixed: &[u8; 24] = header.first_chunk().ok_or(BadFrame)?;
    let kind = fixed[0] & TYPE_MASK;
    let four = fixed[1] & TO_AND_FROM_DS == TO_AND_FROM_DS;
    let quality = kind == TYPE_DATA && fixed[0] & SUBTYPE_QOS != 0;

    let mut aad = [0u8; 30];
    aad[0] = if kind == TYPE_DATA { fixed[0] & 0x8f } else { fixed[0] };
    aad[1] = (fixed[1] & if quality { 0x47 } else { 0xc7 }) | PROTECTED;
    aad[2..20].copy_from_slice(&fixed[4..22]);
    aad[20] = fixed[22] & 0x0f;
    let mut len = 22;
    let mut at = 24;
    if four {
        aad[22..28].copy_from_slice(header.get(24..30).ok_or(BadFrame)?);
        len = 28;
        at = 30;
    }
    let mut priority = 0;
    if quality {
        priority = header.get(at..at + 2).ok_or(BadFrame)?[0] & 0x0f;
        aad[len] = priority;
        len += 2;
    }

    let mut nonce = [0u8; 13];
    nonce[0] = priority | if kind == TYPE_MANAGEMENT { 0x10 } else { 0 };
    nonce[1..7].copy_from_slice(&fixed[10..16]);
    let pn = packet.to_be_bytes();
    nonce[7..].copy_from_slice(&pn[2..]);
    Ok((nonce, aad, len))
}

/// The element that protects a group management frame: `frame` is the header and the body without
/// it.
pub fn bip_seal(
    key: &Secret<16>,
    frame: &[u8],
    key_index: u16,
    packet: u64,
) -> Result<[u8; BIP_ELEMENT], BadFrame> {
    let mut element = [0u8; BIP_ELEMENT];
    element[0] = 76;
    element[1] = 16;
    element[2..4].copy_from_slice(&key_index.to_le_bytes());
    element[4..10].copy_from_slice(&packet.to_le_bytes()[..6]);
    let check = bip_check(key, frame, &element)?;
    element[10..].copy_from_slice(&check);
    Ok(element)
}

/// The key index and the packet number of a protected group management frame, and the frame
/// without its element. `None` when the frame does not end in one.
#[must_use]
pub fn read_bip(frame: &[u8]) -> Option<(u16, u64, &[u8])> {
    let (rest, element) = frame.split_last_chunk::<BIP_ELEMENT>()?;
    if rest.len() < 24 || element[0] != 76 || element[1] != 16 {
        return None;
    }
    let index = u16::from_le_bytes([element[2], element[3]]);
    let packet = u64::from_le_bytes([
        element[4], element[5], element[6], element[7], element[8], element[9], 0, 0,
    ]);
    Some((index, packet, rest))
}

/// Whether the element at the end of `frame` holds for it.
#[must_use]
pub fn bip_open(key: &Secret<16>, frame: &[u8]) -> bool {
    let Some((rest, element)) = frame.split_last_chunk::<BIP_ELEMENT>() else { return false };
    let mut blank = *element;
    blank[10..].fill(0);
    bip_check(key, rest, &blank).is_ok_and(|check| same(&check, &element[10..]))
}

fn bip_check(key: &Secret<16>, frame: &[u8], element: &[u8]) -> Result<[u8; 8], BadFrame> {
    let header: &[u8; 24] = frame.first_chunk().ok_or(BadFrame)?;
    let mut mac = <Cmac<Aes128> as KeyInit>::new(key.expose().into());
    mac.update(&[header[0], header[1] & 0xc7]);
    mac.update(&header[4..22]);
    mac.update(frame.get(24..).unwrap_or(&[]));
    mac.update(element);
    let whole = mac.finalize().into_bytes();
    let mut check = [0u8; 8];
    check.copy_from_slice(&whole[..8]);
    Ok(check)
}
