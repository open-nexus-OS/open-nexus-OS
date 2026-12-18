// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: fetchd's read leg: one whole file of the verified volume through vfsd's splice
//! plane (arm a VMO, ask with a call that moves the reply capability, copy the bytes out). Used
//! for the two trust bundles, once.
//! OWNERS: @networking
//! STATUS: Experimental (TASK-0194 P2)
//! API_STABILITY: Internal
//! TEST_COVERAGE: QEMU `fetchd: trust loaded (roots= pins=)`; the bundles' parser in
//!   userspace/nexus-tls-os/tests
//! ADR: docs/adr/0112-fetchd-owns-outbound-https-for-callers-without-a-connection-of-their-own.md

use alloc::vec;
use alloc::vec::Vec;

use nexus_service_topology::slots::fetchd as topo;
use nexus_vfs_types::{
    decode_splice_header, encode_read_vmo_request, fileops::OP_ARM_VMO, CODE_OK, OP_READ_VMO,
    SPLICE_DATA_OFFSET, SPLICE_HEADER_LEN,
};

const PAGE: usize = 4096;

/// The bytes of `path`, at most `max`; `None` = no such file, a longer one, or vfsd did not
/// answer as the splice contract says.
pub(crate) fn read(path: &str, max: usize) -> Option<Vec<u8>> {
    let payload = encode_read_vmo_request(path)?;
    let mut frame = Vec::with_capacity(1 + payload.len());
    frame.push(OP_READ_VMO);
    frame.extend_from_slice(&payload);

    let vmo = nexus_abi::vmo_create((SPLICE_DATA_OFFSET + max).div_ceil(PAGE) * PAGE).ok()?;
    let bytes = splice(vmo, &frame, max);
    let _ = nexus_abi::vmo_destroy(vmo);
    bytes
}

fn splice(vmo: u32, frame: &[u8], max: usize) -> Option<Vec<u8>> {
    // The armed VMO is data (the moved capability); the read itself moves the reply capability:
    // vfsd fills the VMO payload first, header last, and answers with the header.
    let clone = nexus_abi::cap_clone(vmo).ok()?;
    if nexus_ipc::exchange::send_with_cap(topo::VFSD.send, &[OP_ARM_VMO], clone).is_err() {
        let _ = nexus_abi::cap_close(clone);
        return None;
    }
    let mut header = [0u8; SPLICE_HEADER_LEN];
    let n =
        nexus_ipc::exchange::call_into(topo::VFSD.send, topo::REPLY, frame, &mut header).ok()?;
    if n != SPLICE_HEADER_LEN {
        return None;
    }
    let (status, len) = decode_splice_header(&header)?;
    let len = usize::try_from(len).ok()?;
    if status != CODE_OK || len > max {
        return None;
    }
    let mut out = vec![0u8; len];
    if !out.is_empty() {
        nexus_abi::vmo_read(vmo, SPLICE_DATA_OFFSET, &mut out).ok()?;
    }
    Some(out)
}
