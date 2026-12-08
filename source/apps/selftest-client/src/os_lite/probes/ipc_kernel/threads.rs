// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: A thread is not a principal (TASK-0364 P2, ADR-0105) — proven from userspace.
//!   * `thread_caps_shared_probe` -- a second thread of the harness sends on a capability of
//!     the process (the bootstrap endpoint's slot, which no one handed it), and the receiver
//!     sees the PROCESS: the kernel-attested sender pid and service id of the thread's frame
//!     are the ones of a frame the first thread sent, and the pid is not the thread's own.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU marker ladder (`SELFTEST: thread caps shared ok`) — ipc_kernel phase.
//!
//! ADR: docs/adr/0105-a-process-owns-its-capabilities-its-children-and-its-identity-a-thread-is-not-a-principal.md

use core::sync::atomic::{AtomicU32, Ordering};

/// The frames: the first thread's, then the second's.
const FROM_FIRST: &[u8] = b"THR1";
const FROM_SECOND: &[u8] = b"THR2";
/// A frame not heard within this time fails the probe (a live sender answers in microseconds).
const HEARD_WITHIN_NS: u64 = 5_000_000_000;

/// What the second thread's send answered: 0 not yet, 1 sent, 2 refused.
static SENT: AtomicU32 = AtomicU32::new(0);
/// The second thread's stack: the kernel makes it (RFC-0124 §4), this names its size.
const STACK_BYTES: usize = 16 * 1024;

fn send(frame: &[u8]) -> bool {
    let header = nexus_abi::MsgHeader::new(0, 0, 0, 0, frame.len() as u32);
    nexus_abi::ipc_send_v1(nexus_abi::BOOTSTRAP_CAP_SLOT, &header, frame, 0, 0).is_ok()
}

/// The second thread: one send on the process's capability.
extern "C" fn second(_arg: usize) {
    SENT.store(if send(FROM_SECOND) { 1 } else { 2 }, Ordering::Release);
}

/// The next frame of the bootstrap inbox as (sender pid, sender service id), if it is `frame`.
fn hear(frame: &[u8]) -> Option<(u32, u64)> {
    let mut header = nexus_abi::MsgHeader::new(0, 0, 0, 0, 0);
    let mut buf = [0u8; 16];
    let mut service = 0u64;
    let deadline = nexus_abi::nsec().ok()?.saturating_add(HEARD_WITHIN_NS);
    let len = nexus_abi::ipc_recv_v2(
        nexus_abi::BOOTSTRAP_CAP_SLOT,
        &mut header,
        &mut buf,
        &mut service,
        nexus_abi::IPC_SYS_TRUNCATE,
        deadline,
    )
    .ok()?;
    (buf.get(..len as usize) == Some(frame)).then_some((header.dst, service))
}

pub(crate) fn thread_caps_shared_probe() -> core::result::Result<(), ()> {
    let me = nexus_abi::pid().map_err(|_| ())?;
    // The process as its first thread is seen.
    if !send(FROM_FIRST) {
        return Err(());
    }
    let first = hear(FROM_FIRST).ok_or(())?;

    SENT.store(0, Ordering::Release);
    let thread = nexus_abi::thread::spawn(second, 0, STACK_BYTES).map_err(|_| ())?;
    let heard = hear(FROM_SECOND);
    let joined = nexus_abi::wait(thread as i32).is_ok();
    let sent = SENT.load(Ordering::Acquire) == 1;

    // One principal: the same pid and name whichever thread sent — the process's, which is
    // the first thread's pid and never the second's.
    if joined && sent && heard == Some(first) && first.0 == me && thread != me && first.1 != 0 {
        Ok(())
    } else {
        Err(())
    }
}
