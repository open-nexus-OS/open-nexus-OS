// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the worker's own proofs (`JOB_WORKER_PROBE`, the proof harness alone may submit
//! it): what this process can reach, that its death and its silence are noticed, that a
//! cancel reaches it between two chunks, and which process it is.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU markers `SELFTEST: pinched isolation ok` / `pinched cancel ok`

use nexus_abi::{
    ipc_recv_v1, ipc_send_v1, IpcError, MsgHeader, IPC_SYS_NONBLOCK, IPC_SYS_TRUNCATE,
};
use nexus_service_topology::slots::pinched_worker as slots;
use pinched::protocol::{
    Header, STATUS_CANCELLED, STATUS_MALFORMED, STATUS_OK, WORKER_PROBE_CHUNKS, WORKER_PROBE_DIE,
    WORKER_PROBE_HANG, WORKER_PROBE_REACH, WORKER_PROBE_WHO,
};

/// Steps of work one chunk of `WORKER_PROBE_CHUNKS` computes (tens of microseconds).
const CHUNK_WORK: u32 = 20_000;

/// Capability slots tried by the reach proof (a table is no larger).
const SLOTS: u32 = 256;

/// Endpoints this process can send to or receive from, beside the done endpoint: every slot
/// is tried both ways and whatever the kernel does not refuse outright is counted.
fn reach() -> u32 {
    let mut reached = 0;
    for slot in (0..SLOTS).filter(|slot| *slot != slots::DONE_SEND) {
        let hdr = MsgHeader::new(0, 0, 0, 0, 0);
        let sent = ipc_send_v1(slot, &hdr, &[], IPC_SYS_NONBLOCK, 0);
        if matches!(sent, Ok(_) | Err(IpcError::QueueFull | IpcError::Frozen)) {
            reached += 1;
        }
        let mut hdr = MsgHeader::new(0, 0, 0, 0, 0);
        let got =
            ipc_recv_v1(slot, &mut hdr, &mut [0u8; 8], IPC_SYS_NONBLOCK | IPC_SYS_TRUNCATE, 0);
        if matches!(got, Ok(_) | Err(IpcError::QueueEmpty)) {
            reached += 1;
        }
    }
    reached
}

/// Runs the proof `params` name. `cancelled` reads the job's cancel word.
pub(crate) fn run(params: &[u8], cancelled: &dyn Fn() -> bool) -> Header {
    let what = match params {
        [a, b, c, d, ..] => u32::from_le_bytes([*a, *b, *c, *d]),
        _ => return Header::of(STATUS_MALFORMED),
    };
    match what {
        WORKER_PROBE_REACH => Header { status: STATUS_OK, a: reach(), ..Header::default() },
        WORKER_PROBE_DIE => nexus_abi::exit(3),
        // A job that never finishes: parked, so only a kill ends it (and it costs no CPU).
        WORKER_PROBE_HANG => nexus_abi::futex::park_forever(),
        WORKER_PROBE_CHUNKS => {
            let mut chunks = 0u32;
            loop {
                if cancelled() {
                    return Header { status: STATUS_CANCELLED, a: chunks, ..Header::default() };
                }
                // A chunk: a bounded piece of real work (a job's chunk computes; it never
                // gives the hart away by hand — TASK-0370 P0).
                let mut acc = chunks;
                for i in 0..CHUNK_WORK {
                    acc = core::hint::black_box(acc.wrapping_mul(31).wrapping_add(i));
                }
                core::hint::black_box(acc);
                chunks = chunks.saturating_add(1);
            }
        }
        WORKER_PROBE_WHO => {
            Header { status: STATUS_OK, a: nexus_abi::pid().unwrap_or(0), ..Header::default() }
        }
        _ => Header::of(STATUS_MALFORMED),
    }
}
