// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the user file system's speed as a client sees it (TASK-0318 P1): one file of 4 MiB in
//! the home, written whole from a memory object and read back whole into one, the way a picture or
//! a download is. Two bench lines, `SELFTEST: disk perf file (dir=write bytes= us= kib_s=)` and
//! `dir=read`; the bytes read back are compared, so a fast wrong answer is a FAIL. No threshold:
//! the disk's own time for the same bytes is blkd's (`blkd: perf (`), and `nx disk perf` sets the
//! two beside each other. The file is removed at the end; one left by a run that died is replaced.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: QEMU and board (the two bench lines)

extern crate alloc;

use alloc::vec::Vec;

use nexus_service_topology::slots::selftest_client::{REPLY, VFSD};
use nexus_vfs_types::{
    decode_splice_header, encode_read_vmo_request, fileops, CODE_OK, OP_READ_VMO,
    SPLICE_DATA_OFFSET, SPLICE_HEADER_LEN,
};

use crate::markers::{emit_bytes, emit_line, emit_u64};

/// The bench's file: a hidden name in the home, gone when the bench is over.
const PATH: &str = "/.disk-perf";
/// Its length: far beyond what one request carries, small beside the partition.
const BYTES: usize = 4 * 1024 * 1024;
/// The pattern is written and compared in pieces of this size.
const PIECE: usize = 4096;

/// A memory object that is closed when the bench is done with it.
struct Object(u32);

impl Object {
    fn new(len: usize) -> Option<Self> {
        nexus_abi::vmo_create(len).ok().map(Self)
    }
}

impl Drop for Object {
    fn drop(&mut self) {
        let _ = nexus_abi::cap_close(self.0);
    }
}

/// Runs the bench and prints its lines, or the FAIL line with the step that failed.
pub(crate) fn disk_perf_bench() {
    let result = bench();
    let _ = file_op(fileops::OP_REMOVE, fileops::encode_path_request(PATH));
    if let Err(step) = result {
        emit_line(&alloc::format!("{}{step})", crate::markers::M_SELFTEST_DISK_PERF_FAIL_STEP));
    }
}

fn bench() -> Result<(), &'static str> {
    // One left by a run that died first; none is the normal case.
    let _ = file_op(fileops::OP_REMOVE, fileops::encode_path_request(PATH));
    let source = Object::new(BYTES).ok_or("object")?;
    for piece in 0..BYTES / PIECE {
        nexus_abi::vmo_write(source.0, piece * PIECE, &pattern(piece)).map_err(|_| "fill")?;
    }
    file_op(fileops::OP_CREATE, fileops::encode_path_request(PATH)).ok_or("create")?;
    let begin = nexus_abi::nsec().map_err(|_| "clock")?;
    arm(&source).ok_or("arm")?;
    file_op(fileops::OP_WRITE_VMO, fileops::encode_write_vmo(PATH, BYTES as u32)).ok_or("write")?;
    let end = nexus_abi::nsec().map_err(|_| "clock")?;
    report(crate::markers::M_SELFTEST_DISK_PERF_FILE_DIR_WRITE_BYTES, end.saturating_sub(begin));
    drop(source);

    let target = Object::new(SPLICE_DATA_OFFSET + BYTES).ok_or("object")?;
    let request = encode_read_vmo_request(PATH).ok_or("encode")?;
    let begin = nexus_abi::nsec().map_err(|_| "clock")?;
    arm(&target).ok_or("arm")?;
    let mut header = [0u8; SPLICE_HEADER_LEN];
    let n = call(OP_READ_VMO, &request, &mut header).ok_or("read")?;
    let end = nexus_abi::nsec().map_err(|_| "clock")?;
    let answer = header.get(..n).and_then(decode_splice_header);
    if answer != Some((CODE_OK, BYTES as u32)) {
        return Err("read");
    }
    let mut back = [0u8; PIECE];
    for piece in 0..BYTES / PIECE {
        nexus_abi::vmo_read(target.0, SPLICE_DATA_OFFSET + piece * PIECE, &mut back)
            .map_err(|_| "compare")?;
        if back != pattern(piece) {
            return Err("compare");
        }
    }
    report(crate::markers::M_SELFTEST_DISK_PERF_FILE_DIR_READ_BYTES, end.saturating_sub(begin));
    Ok(())
}

/// The bytes of one piece: no two pieces are alike, so a block at the wrong place shows.
fn pattern(piece: usize) -> [u8; PIECE] {
    let mut bytes = [0u8; PIECE];
    for (i, word) in bytes.chunks_exact_mut(4).enumerate() {
        let value = ((piece * PIECE / 4 + i) as u32).wrapping_mul(0x9e37_79b1);
        word.copy_from_slice(&value.to_le_bytes());
    }
    bytes
}

/// `<label><bytes> us=… kib_s=…)`.
fn report(label: &str, ns: u64) {
    let us = (ns / 1_000).max(1);
    for (part, value) in [
        (label.as_bytes(), BYTES as u64),
        (b" us=".as_slice(), us),
        (b" kib_s=".as_slice(), BYTES as u64 / 1024 * 1_000_000 / us),
    ] {
        emit_bytes(part);
        emit_u64(value);
    }
    emit_bytes(b")\n");
}

/// Gives vfsd the object its next bulk request of ours is about.
fn arm(object: &Object) -> Option<()> {
    let clone = nexus_abi::cap_clone(object.0).ok()?;
    let sent = nexus_ipc::exchange::send_with_cap(VFSD.send, &[fileops::OP_ARM_VMO], clone);
    if sent.is_err() {
        let _ = nexus_abi::cap_close(clone);
    }
    sent.ok()
}

/// One request at vfsd that answers with a status; `None` = refused or no answer.
fn file_op(op: u8, payload: Option<Vec<u8>>) -> Option<()> {
    let mut answer = [0u8; 8];
    let n = call(op, &payload?, &mut answer)?;
    (answer.get(..n).and_then(fileops::decode_status_reply)? == CODE_OK).then_some(())
}

fn call(op: u8, payload: &[u8], answer: &mut [u8]) -> Option<usize> {
    let mut frame = [0u8; 64];
    frame[0] = op;
    frame.get_mut(1..1 + payload.len())?.copy_from_slice(payload);
    nexus_ipc::exchange::call_into(VFSD.send, REPLY, &frame[..1 + payload.len()], answer).ok()
}
