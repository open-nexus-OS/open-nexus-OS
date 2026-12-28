// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Images of the layouts before container v3, built by hand (the
//! engine writes container v3 only): v1 = raw records from block 0; v2 =
//! one version-1 `NXS2` superblock in block 0 and raw records in region A
//! or B of the old geometry `(n-1)/2`.
//! OWNERS: @runtime
//! STATUS: Functional
//! TEST_COVERAGE: helper for the migration tests

use statefs::journal_v2::{encode_checkpoint, encode_record, JournalOpCode};
use storage::{BlockDevice, MemBlockDevice};

fn write_raw(device: &mut MemBlockDevice, first_block: u64, bytes: &[u8]) {
    let block_size = device.block_size();
    for (i, chunk) in bytes.chunks(block_size).enumerate() {
        let block = device.raw_block_mut(first_block + i as u64).expect("fixture fits the device");
        block[..chunk.len()].copy_from_slice(chunk);
    }
}

fn puts(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for (key, value) in entries {
        bytes.extend(encode_record(JournalOpCode::Put, key, value));
    }
    bytes
}

/// A legacy v1 image: one Put per entry, back to back from block 0.
pub fn legacy_v1_image(
    block_size: usize,
    blocks: u64,
    entries: &[(&str, &[u8])],
) -> MemBlockDevice {
    let mut device = MemBlockDevice::new(block_size, blocks);
    write_raw(&mut device, 0, &puts(entries));
    device
}

/// A legacy v2 image of generation `generation` whose active region
/// (0 = A, 1 = B) holds `CHECKPOINT` plus one Put per entry.
pub fn legacy_v2_image(
    block_size: usize,
    blocks: u64,
    active: u8,
    generation: u32,
    entries: &[(&str, &[u8])],
) -> MemBlockDevice {
    let mut device = MemBlockDevice::new(block_size, blocks);
    let mut sb = [0u8; 20];
    sb[0..4].copy_from_slice(b"NXS2");
    sb[4] = 1;
    sb[5] = active;
    sb[8..12].copy_from_slice(&generation.to_le_bytes());
    sb[12..16].copy_from_slice(&(entries.len() as u32).to_le_bytes());
    let crc = statefs::crc32c(&sb[..16]);
    sb[16..20].copy_from_slice(&crc.to_le_bytes());
    write_raw(&mut device, 0, &sb);
    let region_blocks = (blocks - 1) / 2;
    let first = if active == 0 { 1 } else { 1 + region_blocks };
    let mut stream = encode_checkpoint(generation, entries.len() as u32);
    stream.extend(puts(entries));
    assert!(
        stream.len() <= region_blocks as usize * device.block_size(),
        "fixture fits the region"
    );
    write_raw(&mut device, first, &stream);
    device
}
