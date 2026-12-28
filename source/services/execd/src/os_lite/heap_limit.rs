// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the memory limit proven on a real process (TASK-0111 P0, ADR-0118). On the
//! selftest's order execd starts the bootfs file `heap-probe` with the birth every app gets —
//! once with nothing declared, and once more with a declared need where the machine has the
//! memory but the default limit does not reach — and waits for its verdict by name. The probe
//! prints the proofs; execd says when the growth is not run, and names a probe that never got to
//! speak.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal
//! TEST_COVERAGE: QEMU and board (`SELFTEST: heap limit refuse ok (`, `SELFTEST: heap grow 256m
//!   ok (` or `… skipped (ram=`); who runs what: `heap_probe::growth` (host)

use heap_probe::{growth, Growth, GROW_NEED_MIB};
use nexus_abi::{DebugLine, ExitReason};
use nexus_service_topology::slots::execd as topo;

use super::limit;

/// The probe's stack, in pages.
const STACK_PAGES: usize = 16;

/// One probe process with the birth an app with `need_mib` gets; `true` when every proof held.
fn probe(image: u32, need_mib: Option<u32>) -> bool {
    let why = match nexus_abi::exec_vmo(image, STACK_PAGES, 0, "", limit::app_birth(need_mib)) {
        Ok(pid) if nexus_abi::task_resume(pid).is_ok() => {
            match nexus_abi::wait_with_reason(pid as i32) {
                Ok((_, 0, ExitReason::Clean)) => return true,
                Ok((_, _, ExitReason::Error)) => "proof",
                Ok(_) => "ended",
                Err(_) => "wait",
            }
        }
        Ok(_) => "resume",
        Err(_) => "spawn",
    };
    fail(why)
}

fn fail(why: &str) -> bool {
    DebugLine::new().put(b"SELFTEST: heap probe FAIL (").str(why).put(b")").emit();
    false
}

/// Runs the proofs this machine can hold; `true` when none failed.
pub(super) fn run() -> bool {
    let Some(image) = super::images::handed_over(topo::HEAPPROBE_IMAGE) else {
        return fail("image");
    };
    let ram = limit::total_bytes();
    let undeclared = probe(image, None);
    match growth(ram, limit::of_app(None).get()) {
        Growth::ByDefault => undeclared,
        Growth::Declared => probe(image, Some(GROW_NEED_MIB)) && undeclared,
        Growth::Skipped => {
            DebugLine::new()
                .put(b"SELFTEST: heap grow 256m skipped (ram=")
                .u64(ram)
                .put(b")")
                .emit();
            undeclared
        }
    }
}
