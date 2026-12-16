// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! The ONIE TLV container against a synthetic golden with the board's shape (header, base MAC,
//! MAC count 2, a serial, the CRC — 2026-12-14-ethernet-entropy-clock) but test values: the
//! board's own address and serial are never in the repo.

use nvmem::onie::{crc32, Container, TlvError, MAGIC, TYPE_CRC, TYPE_MAC_BASE, TYPE_NUM_MACS};

const SERIAL: u8 = 0x23;
const BASE: [u8; 6] = [0x02, 0x00, 0x5e, 0x10, 0x00, 0xfe];

/// A container from records; the CRC appended and computed unless `crc` overrides it.
fn container(records: &[(u8, &[u8])], crc: Option<u32>) -> Vec<u8> {
    let mut area = Vec::new();
    for (kind, value) in records {
        area.push(*kind);
        area.push(value.len() as u8);
        area.extend_from_slice(value);
    }
    area.extend_from_slice(&[TYPE_CRC, 4]);
    let len = (area.len() + 4) as u16;
    let mut out = MAGIC.to_vec();
    out.push(1);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&area);
    let sum = crc.unwrap_or_else(|| crc32(&out));
    out.extend_from_slice(&sum.to_be_bytes());
    out
}

fn board_shaped() -> Vec<u8> {
    container(&[(SERIAL, b"TEST-0001"), (TYPE_MAC_BASE, &BASE), (TYPE_NUM_MACS, &[0, 2])], None)
}

#[test]
fn the_crc_is_the_ieee_checksum() {
    assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
}

/// Index 0 is the base, index 1 the base plus one (the second port), carried across the byte.
#[test]
fn the_mac_cell_is_the_base_plus_its_index() {
    let bytes = board_shaped();
    // The device is read whole (a 256-byte part): trailing bytes past the area are not ours.
    let mut device = bytes.clone();
    device.resize(256, 0xff);
    let c = Container::parse(&device).unwrap();
    assert_eq!(c.num_macs(), Ok(2));
    assert_eq!(c.mac_address(0), Ok(BASE));
    assert_eq!(c.mac_address(1), Ok([0x02, 0x00, 0x5e, 0x10, 0x00, 0xff]));
    let carry =
        container(&[(TYPE_MAC_BASE, &[2, 0, 0, 0, 0, 0xff]), (TYPE_NUM_MACS, &[0, 2])], None);
    let c = Container::parse(&carry).unwrap();
    assert_eq!(c.mac_address(1), Ok([2, 0, 0, 0, 1, 0]));
}

#[test]
fn test_reject_tlv_bad_magic() {
    let mut bytes = board_shaped();
    bytes[0] = b't';
    assert_eq!(Container::parse(&bytes).err(), Some(TlvError::BadMagic));
}

#[test]
fn test_reject_tlv_bad_version() {
    let mut bytes = board_shaped();
    bytes[8] = 2;
    assert_eq!(Container::parse(&bytes).err(), Some(TlvError::BadVersion));
}

/// The header's length reaches past what was read; a header alone is not a container either.
#[test]
fn test_reject_tlv_length_beyond_device() {
    let bytes = board_shaped();
    assert_eq!(
        Container::parse(&bytes[..bytes.len() - 1]).err(),
        Some(TlvError::LengthBeyondDevice)
    );
    assert_eq!(Container::parse(&bytes[..5]).err(), Some(TlvError::LengthBeyondDevice));
    let mut huge = bytes.clone();
    huge[9..11].copy_from_slice(&0x0900u16.to_be_bytes());
    assert_eq!(Container::parse(&huge).err(), Some(TlvError::LengthBeyondDevice));
}

/// A record whose length runs past the area, and a CRC record that is not last.
#[test]
fn test_reject_tlv_record_beyond_area_or_crc_not_last() {
    let mut bytes = board_shaped();
    bytes[12] = 0xf0; // the serial's length
    assert_eq!(Container::parse(&bytes).err(), Some(TlvError::RecordBeyondArea));
    let mut early = MAGIC.to_vec();
    early.push(1);
    let area = [TYPE_CRC, 4, 0, 0, 0, 0, TYPE_MAC_BASE, 6, 2, 0, 0, 0, 0, 1];
    early.extend_from_slice(&(area.len() as u16).to_be_bytes());
    early.extend_from_slice(&area);
    assert_eq!(Container::parse(&early).err(), Some(TlvError::NoCrc));
}

#[test]
fn test_reject_tlv_bad_crc() {
    let bytes = container(&[(TYPE_MAC_BASE, &BASE)], Some(0x1234_5678));
    assert_eq!(Container::parse(&bytes).err(), Some(TlvError::BadCrc));
    // One flipped bit inside a value is caught too.
    let mut bytes = board_shaped();
    bytes[20] ^= 1;
    assert_eq!(Container::parse(&bytes).err(), Some(TlvError::BadCrc));
}

#[test]
fn test_reject_tlv_mac_cell_wrong_length() {
    let bytes = container(&[(TYPE_MAC_BASE, &BASE[..5])], None);
    let c = Container::parse(&bytes).unwrap();
    assert_eq!(c.mac_address(0), Err(TlvError::MacCellWrongLength));
    let bytes = container(&[(TYPE_MAC_BASE, &BASE), (TYPE_NUM_MACS, &[2])], None);
    let c = Container::parse(&bytes).unwrap();
    assert_eq!(c.mac_address(0), Err(TlvError::MacCellWrongLength));
}

#[test]
fn test_reject_tlv_mac_index_beyond_count() {
    let c = board_shaped();
    let c = Container::parse(&c).unwrap();
    assert_eq!(c.mac_address(2), Err(TlvError::MacIndexBeyondCount));
    // Without a count record only the base exists.
    let bytes = container(&[(TYPE_MAC_BASE, &BASE)], None);
    let c = Container::parse(&bytes).unwrap();
    assert_eq!(
        (c.mac_address(0), c.mac_address(1)),
        (Ok(BASE), Err(TlvError::MacIndexBeyondCount))
    );
}

#[test]
fn test_reject_tlv_mac_missing_zero_or_multicast() {
    let bytes = container(&[(SERIAL, b"X")], None);
    assert_eq!(Container::parse(&bytes).unwrap().mac_address(0), Err(TlvError::MacMissing));
    for base in [[0u8; 6], [0x01, 0, 0x5e, 0, 0, 1]] {
        let bytes = container(&[(TYPE_MAC_BASE, &base)], None);
        assert_eq!(Container::parse(&bytes).unwrap().mac_address(0), Err(TlvError::MacInvalid));
    }
}

/// Any byte string: a verdict, never a panic (the bytes come from a device).
#[test]
fn arbitrary_bytes_never_panic() {
    let mut x = 0x2545_f491_4f6c_dd1du64;
    for len in 0..600 {
        let mut bytes = MAGIC.to_vec();
        bytes.push(1);
        for _ in 0..len {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            bytes.push(x as u8);
        }
        if let Ok(c) = Container::parse(&bytes) {
            let _ = c.mac_address(0);
            let _ = c.num_macs();
        }
    }
}
