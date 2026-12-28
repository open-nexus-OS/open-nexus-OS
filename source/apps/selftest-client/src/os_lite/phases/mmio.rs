// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Phase 8 of 12 — mmio (TASK-0010 userspace MMIO capability mapping:
//!   mmio_map_probe / cap_query_mmio_probe / cap_query_vmo_probe).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU marker ladder (just test-os) — MMIO / cap-query slice.
//!
//! Extracted in Cut P2-04 of TASK-0023B. Marker order and marker strings are
//! byte-identical to the pre-cut body. No service routing performed here;
//! mmio probes only invoke kernel cap APIs.
//!
//! ADR: docs/adr/0027-selftest-client-two-axis-architecture.md

use crate::markers::{emit_bytes, emit_line, emit_u64};
use crate::os_lite::context::PhaseCtx;
use crate::os_lite::mmio;

pub(crate) fn run(_ctx: &mut PhaseCtx) -> core::result::Result<(), ()> {
    // RFC-0068 mmio migration: the TASK-0010 userspace MMIO-MAP probe (mapped the virtio-net MMIO
    // window via the blocking `mmio_map` syscall) is retired — networking moved off virtio-mmio
    // (netstackd / GPU-PCIe), so that map now BLOCKS and hung the whole selftest after ipc_kernel.
    // Live MMIO mapping is already proven by the real drivers (`rngd: mmio window mapped ok`,
    // `virtio-blk` queue setup). The non-blocking cap-query probes below stay (the `cap_query`
    // syscall itself is still exercised). See task #103. The cap_query on the NET MMIO cap (slot 48)
    // is also retired — it hits the same dead virtio-net cap and blocks. The VMO cap_query below is
    // independent (allocates its own VMO) and stays.
    // RFC-0085: the userspace vm_map/vm_unmap roundtrip (kernel-chosen VA).
    if mmio::vm_map_roundtrip_probe().is_ok() {
        emit_line(crate::markers::M_SELFTEST_VM_MAP_ROUNDTRIP_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_VM_MAP_ROUNDTRIP_FAIL);
    }
    // TASK-0333 6b-1 (ADR-0077): memory committed on first touch, proven from user mode.
    match mmio::commit_on_touch_probe() {
        Ok(proof) => {
            emit_bytes(crate::markers::M_SELFTEST_VM_COMMIT_ON_TOUCH_OK.as_bytes());
            emit_bytes(b"reserved=");
            emit_u64(proof.reserved);
            emit_bytes(b" committed=");
            emit_u64(proof.committed);
            emit_bytes(b" us_per_fault=");
            emit_u64(proof.us_per_fault);
            emit_line(")");
        }
        Err(()) => emit_line(crate::markers::M_SELFTEST_VM_COMMIT_ON_TOUCH_FAIL),
    }
    // TASK-0352 P8, TASK-0111 P0 (ADR-0118): 32 MiB allocated and touched by a client that
    // declared no heap size cost the pool the pages touched, and the free gives them back.
    match crate::os_lite::heap::heap_32m_probe() {
        Ok(proof) => {
            emit_bytes(crate::markers::M_SELFTEST_HEAP_32M_OK.as_bytes());
            emit_bytes(b"bytes=");
            emit_u64(proof.bytes);
            emit_bytes(b" committed_pages=");
            emit_u64(proof.committed_pages);
            emit_bytes(b" given_back=");
            emit_u64(u64::from(proof.given_back));
            emit_line(")");
        }
        Err(()) => emit_line(crate::markers::M_SELFTEST_HEAP_32M_FAIL),
    }
    // TASK-0327B P4 H0b: this proves a DEVICE capability's contract; a boot that granted
    // the selftest-client no device (the board has no virtio-net) skips it and says so —
    // a `FAIL` would blame the kernel for a plane the tree does not have.
    if !mmio::device_granted() {
        emit_line(crate::markers::M_SELFTEST_CAP_QUERY_VMO_SKIPPED_NO_DEVICE_GRANTED);
        return Ok(());
    }
    if mmio::cap_query_vmo_probe().is_ok() {
        emit_line(crate::markers::M_SELFTEST_CAP_QUERY_VMO_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_CAP_QUERY_VMO_FAIL);
    }
    Ok(())
}
