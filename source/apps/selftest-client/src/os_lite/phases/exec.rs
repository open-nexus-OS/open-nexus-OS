// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Phase 5 of 12 — exec (exec-ELF E2E hello payload, exit lifecycle
//!   exit0 payload, TASK-0018 Minidump v1 proof, forged metadata /
//!   no-artifact / mismatched build_id reject paths, spoofed-requester deny,
//!   malformed execd reject).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: QEMU marker ladder (just test-os) — exec / minidump slice.
//!
//! Extracted in Cut P2-08 of TASK-0023B. Marker order and marker strings are
//! byte-identical to the pre-cut body. Timing-sensitive yield budgets (256
//! iterations to let the child print + 256 iterations to let crash logs reach
//! logd) are preserved verbatim.
//!
//! ADR: docs/adr/0027-selftest-client-two-axis-architecture.md
//!
//! `execd_client`, `logd`, `statefsd` handles are local to this phase;
//! downstream phases re-resolve via the silent `route_with_retry`.

use nexus_abi::yield_;

use crate::markers::{emit_bytes, emit_line, emit_u64};
use crate::os_lite::context::PhaseCtx;
use crate::os_lite::ipc::routing::route_with_retry;
use crate::os_lite::{probes, services};

pub(crate) fn run(_ctx: &mut PhaseCtx) -> core::result::Result<(), ()> {
    // Two windows: bring-up is complete — the kernel's measurements begin again here, so the
    // boot-end `lock budgets` verdict judges STEADY STATE (this ladder).
    nexus_abi::sched::lock_budget_reset();

    // Task #14 (SMP track): register-soak — seed every callee/caller-saved
    // GPR with a pattern, spin across several timer preemptions, verify. A
    // corrupted register here is the self-localizing proof for the
    // "f32/alloc-heavy compute is non-deterministic in this process" bug.
    probes::soaks::regsoak_proof();

    // TASK-0288: interactive floor — this task runs Interactive QoS; across
    // a yield storm under live system background load, no single scheduling
    // gap may exceed the floor budget (result-proof; generous bound so MTTCG
    // SMP=2 timing cannot flake it).
    probes::soaks::ui_runtime_floor_proof();

    // B6 (TASK-0042): the sched ABI applied from userspace — affinity and
    // shares round-trip through the REAL syscalls on this task.
    probes::sched_applied::sched_applied_proof();

    // Task #14: the direct symptom — building and rasterizing the SAME SVG
    // plan multiple times in THIS process must be deterministic and match
    // the host-pinned golden digest. This was provably broken during the D4
    // work (empty/varying plans); keep it as a standing detector.
    probes::soaks::svg_local_determinism_proof();

    // Task #14 companions: isolate the ingredient — pure f32 compute (no
    // alloc) and pure alloc traffic (no f32) with known answers.
    probes::soaks::f32_soak_proof();
    probes::soaks::alloc_soak_proof();
    probes::soaks::memset_soak_proof();

    // Phase C (SMP track): same-AS compute thread E2E — spawn a thread into
    // OUR address space, let it write a sentinel, reap it via wait(). The
    // thread has an empty cap table by construction (compute-only contract).
    probes::soaks::thread_spawn_proof();

    // TASK-0364 P4 (RFC-0124 §4): what a thread owns and how it starts and ends — its thread
    // pointer across yields and CPUs, the status its join answers and the stack the kernel
    // takes back there, and the bounds of the stack the kernel makes.
    probes::thread_life::tls_proof();
    probes::thread_life::join_proof();
    probes::thread_life::stack_bounds_proof();

    // TASK-0364 P3 (RFC-0124 §2–§3): waiting on a word and waking through it — the counts of
    // a wake, a deadline, what a wait is refused for, and a wait on a lock word that names
    // its holder.
    probes::word_wait::wait_wake_proof();
    probes::word_wait::refusals_proof();
    probes::word_wait::owner_proof();

    // TASK-0366 P1: the runtime's threads and locks as every service uses them — a mutex, a
    // condition, a once, a join — and a reply inbox per thread.
    probes::thread_lib::locks_proof();
    probes::thread_lib::reply_inbox_proof();

    // TASK-0366 P2: every service's heap with a magazine per thread — steady under threads
    // that free each other's blocks, and how it scales over the CPUs.
    probes::heap_threads::steady_proof();
    probes::heap_threads::scale();

    // TASK-0330 P3: fresh pages touched by one thread, then by one per CPU — how the kernel's
    // fault path scales (a bench line, judged on the board).
    probes::fault_scale::run();

    // RFC-0119: a thread's floating-point and vector registers are its own — for each unit
    // the kernel's answer names, two threads of this process hold their patterns across
    // 10 000 hand-overs, hops over the CPUs and preemption (the kernel's side:
    // `KSELFTEST: fp state lazy ok`, `KSELFTEST: vector state lazy ok`, `… moved ok`).
    probes::unitsoak::unit_soaks_proof();

    // ADR-0099 rule 4 (TASK-0362 P4): the painter's kernels, chosen from the same answer the
    // way app-host chooses them, leave the bytes of their scalar reference on this machine.
    probes::paintkernels::paint_kernels_proof();

    // Phase C3 (SMP track): THE process workpool — deterministic parallel
    // compute with fence coordination; result must equal the sequential
    // reference (workers=1 ≡ workers=N contract, TASK-0276).
    probes::workpool::workpool_proof();
    crate::os_lite::probes::pinched::pinched_selftest();

    // logd handle is needed for crash-log verification inside this phase.
    let logd = route_with_retry("logd")?;

    // TASK-0006: core service wiring proof is performed later, after dsoftbus tests,
    // so the dsoftbusd local IPC server is guaranteed to be running.

    // Exec-ELF E2E via execd service (spawns hello payload).
    let execd_client = crate::os_lite::ipc::routing::route_checked("execd")?;
    emit_line(crate::markers::M_SELFTEST_IPC_ROUTING_EXECD_OK);
    emit_line("HELLOHDR");
    probes::elf::log_hello_elf_header();
    let _hello_pid = services::execd::execd_spawn_image(&execd_client, "selftest-client", 1)?;
    // Allow the child to run and print crate::markers::M_CHILD_HELLO_ELF before we emit the marker.
    for _ in 0..256 {
        let _ = yield_();
    }
    emit_line(crate::markers::M_EXECD_ELF_LOAD_OK);
    emit_line(crate::markers::M_SELFTEST_E2E_EXEC_ELF_OK);

    // TASK-0324 P7: the bare app-host spawn probe (IMG_APPHOST=4, TASK-0080D R1) is DELETED.
    // Since the embedded fallback payload went (no payload = loud fail-closed mount), an
    // app-host spawned without a bundle payload can never present; the probe only ever
    // produced a child that polled 8 s for a VMO nobody granted. The real launches (greeter,
    // desktop-shell via abilitymgr → execd, `APPHOST: payload source=bundle`) prove the path.

    // TASK-0049 reanimation (2026-08-19): the chain retired under "RFC-0068
    // exec migration" is restored verbatim from af0c7a8d^. Root cause of the
    // regression ("children LOAD but no longer execute") was execd never
    // resuming its suspended-spawned children — fixed in 0080D R1 (execd
    // os_lite.rs "#102 ROOT CAUSE FIX"); boot-verified 2026-08-19 via
    // `child: hello-elf` appearing before the parent-side markers.

    // Exit lifecycle: spawn exit0 payload, wait for termination, and print markers.
    let exit_pid = services::execd::execd_spawn_image(&execd_client, "selftest-client", 2)?;
    // Wait for exit; child prints crate::markers::M_CHILD_EXIT0_START itself.
    // ADR-0056: the reply also carries the kernel-attributed exit reason.
    let (status, exit0_tag) =
        match services::execd::wait_for_pid_with_reason(&execd_client, exit_pid) {
            Some((code, tag, _cause)) => (code, Some(tag)),
            None => (-1, None),
        };
    services::execd::emit_line_with_pid_status(exit_pid, status);
    emit_line(crate::markers::M_SELFTEST_CHILD_EXIT_OK);

    // ADR-0056 exit-reason truth (TASK-0049): a clean exit must report
    // reason=clean (tag 0), and a child that dereferences VA 0 must report
    // reason=fault (tag 2) — kernel truth, not exit-code guesswork. The
    // demo.fault payload prints `child: fault start`, then loads from 0; its
    // unreachable fallback exits 7, which fails this assert loudly.
    let fault_pid = services::execd::execd_spawn_image(&execd_client, "selftest-client", 5)?;
    let fault_tag = services::execd::wait_for_pid_with_reason(&execd_client, fault_pid)
        .map(|(_code, tag, _cause)| tag);
    if status == 0 && exit0_tag == Some(0) && fault_tag == Some(2) {
        emit_line(crate::markers::M_SELFTEST_EXIT_REASON_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_EXIT_REASON_FAIL);
    }

    // TASK-0333 6c-1a (ADR-0079): user-mode cache maintenance is a non-coherent device's right.
    // The demo.cache payload holds no device capability and runs `cbo.clean` on a mapped line:
    // the kernel must refuse it — reason=fault (tag 2) with cause IllegalInstruction (2), never
    // a kernel panic. Allowed, it would fall through to exit 7 and fail here.
    const ILLEGAL_INSTRUCTION: u8 = 2;
    let cache_pid = services::execd::execd_spawn_image(&execd_client, "selftest-client", 7)?;
    match services::execd::wait_for_pid_with_reason(&execd_client, cache_pid) {
        Some((_code, 2, ILLEGAL_INSTRUCTION)) => {
            emit_line(crate::markers::M_SELFTEST_CACHE_MAINTENANCE_REFUSED_OK)
        }
        _ => emit_line(crate::markers::M_SELFTEST_CACHE_MAINTENANCE_REFUSED_FAIL),
    }

    // TASK-0364 P4 (RFC-0124 §4, ADR-0105): a thread ends its PROCESS. One child's thread
    // writes the lowest byte of its stack, says so, and writes the byte below — the guard page
    // the kernel put there: reason=fault (tag 2), cause a store page fault (15); a guard that
    // took the write lets the leader exit 7. Another child's thread calls `exit(42)` under a
    // leader that yields for ever: the process ends with the thread's status (tag 1, its own
    // exit with a status that is not 0).
    const STORE_PAGE_FAULT: u8 = 15;
    let overflow_pid =
        services::execd::execd_spawn_image(&execd_client, "selftest-client", IMG_THREAD_OVERFLOW)?;
    match services::execd::wait_for_pid_with_reason(&execd_client, overflow_pid) {
        Some((_code, 2, STORE_PAGE_FAULT)) => {
            emit_line(crate::markers::M_SELFTEST_THREAD_STACK_GUARD_OK)
        }
        _ => emit_line(crate::markers::M_SELFTEST_THREAD_STACK_GUARD_FAIL),
    }
    let exit_pid =
        services::execd::execd_spawn_image(&execd_client, "selftest-client", IMG_THREAD_EXIT)?;
    match services::execd::wait_for_pid_with_reason(&execd_client, exit_pid) {
        Some((42, 1, _)) => emit_line(crate::markers::M_SELFTEST_THREAD_EXIT_ENDS_PROCESS_OK),
        _ => emit_line(crate::markers::M_SELFTEST_THREAD_EXIT_ENDS_PROCESS_FAIL),
    }

    // TASK-0018: Minidump v1 proof. Spawn a deterministic non-zero exit (42), then
    // verify execd appended crash metadata and wrote a bounded minidump path.
    // The statefs route lands in the child's slots 7/8 via EXECD before resume
    // (grants-before-resume, TASK-0049 reanimation) — the old selftest-side
    // post-spawn transfer raced the child's exit once children actually run.
    let statefsd = route_with_retry("statefsd").ok();
    let crash_pid = services::execd::execd_spawn_image(&execd_client, "selftest-client", 3)?;
    let crash_status = services::execd::wait_for_pid(&execd_client, crash_pid).unwrap_or(-1);
    services::execd::emit_line_with_pid_status(crash_pid, crash_status);
    let mut dump_written = false;
    // TASK-0051B: the redaction expectation derives from the SOURCE frame —
    // the container must carry a stack preview exactly when the capture had
    // one (stack-only is the granted level).
    let mut source_had_stack = false;
    if let Some(statefsd) = statefsd.as_ref() {
        if let Ok((build_id, dump_path, dump_bytes)) = services::statefs::locate_minidump_for_crash(
            statefsd,
            crash_pid,
            crash_status,
            "demo.minidump",
        ) {
            source_had_stack = crash::MinidumpFrame::decode(dump_bytes.as_slice())
                .map(|frame| !frame.stack_preview.is_empty())
                .unwrap_or(false);
            if services::execd::execd_report_exit_with_dump(
                &execd_client,
                crash_pid,
                crash_status,
                build_id.as_str(),
                dump_path.as_str(),
                dump_bytes.as_slice(),
            )
            .is_ok()
            {
                dump_written = true;
            } else {
                emit_line(crate::markers::M_SELFTEST_MINIDUMP_REPORT_FAIL);
            }
        } else {
            emit_line(crate::markers::M_SELFTEST_MINIDUMP_LOCATE_FAIL);
        }
    } else {
        emit_line(crate::markers::M_SELFTEST_MINIDUMP_ROUTE_FAIL);
    }
    // Give cooperative scheduling a deterministic window to deliver the crash append to logd.
    for _ in 0..256 {
        let _ = yield_();
    }
    let saw_crash =
        services::logd::logd_query_contains_since_paged(&logd, 0, b"crash").unwrap_or(false);
    let saw_name = services::logd::logd_query_contains_since_paged(&logd, 0, b"demo.minidump")
        .unwrap_or(false);
    let saw_event = services::logd::logd_query_contains_since_paged(&logd, 0, b"event=crash.v1")
        .unwrap_or(false);
    let saw_build_id =
        services::logd::logd_query_contains_since_paged(&logd, 0, b"build_id=").unwrap_or(false);
    let saw_dump_path =
        services::logd::logd_query_contains_since_paged(&logd, 0, b"dump_path=/state/crash/")
            .unwrap_or(false);
    let crash_logged = saw_crash && saw_name && saw_event && saw_build_id && saw_dump_path;
    if crash_status == 42 && crash_logged {
        emit_line(crate::markers::M_SELFTEST_CRASH_REPORT_OK);
    } else {
        if !saw_crash {
            emit_line(crate::markers::M_SELFTEST_CRASH_REPORT_MISSING_CRASH);
        }
        if !saw_name {
            emit_line(crate::markers::M_SELFTEST_CRASH_REPORT_MISSING_DEMO_MINIDUMP);
        }
        if !saw_event {
            emit_line(crate::markers::M_SELFTEST_CRASH_REPORT_MISSING_EVENT_CRASH_V1);
        }
        if !saw_build_id {
            emit_line(crate::markers::M_SELFTEST_CRASH_REPORT_MISSING_BUILD_ID);
        }
        if !saw_dump_path {
            emit_line(crate::markers::M_SELFTEST_CRASH_REPORT_MISSING_DUMP_PATH_STATE_CRASH);
        }
        emit_line(crate::markers::M_SELFTEST_CRASH_REPORT_FAIL);
    }
    let dump_present = route_with_retry("statefsd")
        .ok()
        .and_then(|statefsd| services::statefs::statefs_has_crash_dump(&statefsd).ok())
        .unwrap_or(false);
    if crash_status == 42 && dump_written && crash_logged && dump_present {
        emit_line(crate::markers::M_SELFTEST_MINIDUMP_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_MINIDUMP_FAIL);
    }
    // TASK-0051B: at-rest artifact truth — canonical `.nxcd` with magic,
    // `.nmd` intermediate deleted by the conversion.
    let artifact_ok = route_with_retry("statefsd")
        .ok()
        .and_then(|statefsd| services::statefs::statefs_crash_artifact_ok(&statefsd).ok())
        .unwrap_or(false);
    if artifact_ok {
        emit_line(crate::markers::M_SELFTEST_CRASH_ARTIFACT_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_CRASH_ARTIFACT_FAIL);
    }
    // Redaction contract at rest: allowed sections only, previews present
    // exactly per the granted stack-only level.
    let redaction_ok = route_with_retry("statefsd")
        .ok()
        .and_then(|statefsd| {
            services::statefs::statefs_crash_redaction_ok(&statefsd, source_had_stack).ok()
        })
        .unwrap_or(false);
    if redaction_ok {
        emit_line(crate::markers::M_SELFTEST_CRASH_REDACTION_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_CRASH_REDACTION_FAIL);
    }

    // Negative Soll-Verhalten: forged metadata publish must be rejected fail-closed.
    let forged_status = services::execd::execd_report_exit_with_dump_status(
        &execd_client,
        crash_pid,
        crash_status,
        "binvalid",
        "/state/crash/forged.demo.minidump.nmd",
        b"forged",
    )
    .unwrap_or(0xff);
    if forged_status != 0 {
        emit_line(crate::markers::M_SELFTEST_MINIDUMP_FORGED_METADATA_REJECTED);
    } else {
        emit_line(crate::markers::M_SELFTEST_MINIDUMP_FORGED_METADATA_FAIL);
    }
    let no_artifact_status = services::execd::execd_report_exit_with_dump_status_legacy(
        &execd_client,
        crash_pid,
        crash_status,
        "binvalid",
        "/state/crash/forged.demo.minidump.nmd",
    )
    .unwrap_or(0xff);
    if no_artifact_status != 0 {
        emit_line(crate::markers::M_SELFTEST_MINIDUMP_NO_ARTIFACT_METADATA_REJECTED);
    } else {
        emit_line(crate::markers::M_SELFTEST_MINIDUMP_NO_ARTIFACT_METADATA_FAIL);
    }
    let mismatch_status = if let Some(statefsd) = statefsd.as_ref() {
        if let Ok((_, _, dump_bytes)) = services::statefs::locate_minidump_for_crash(
            statefsd,
            crash_pid,
            crash_status,
            "demo.minidump",
        ) {
            services::execd::execd_report_exit_with_dump_status(
                &execd_client,
                crash_pid,
                crash_status,
                "binvalid",
                "/state/crash/child.demo.minidump.nmd",
                dump_bytes.as_slice(),
            )
            .unwrap_or(0xff)
        } else {
            0xff
        }
    } else {
        0xff
    };
    if mismatch_status != 0 {
        emit_line(crate::markers::M_SELFTEST_MINIDUMP_MISMATCHED_BUILD_ID_REJECTED);
    } else {
        emit_line(crate::markers::M_SELFTEST_MINIDUMP_MISMATCHED_BUILD_ID_FAIL);
    }

    // Security: spoofed requester must be denied because execd binds identity to sender_service_id.
    let rsp = services::execd::execd_spawn_image_raw_requester(&execd_client, "demo.testsvc", 1)?;
    if rsp.len() == 9
        && rsp[0] == b'E'
        && rsp[1] == b'X'
        && rsp[2] == 1
        && rsp[3] == (1 | 0x80)
        && rsp[4] == 4
    {
        emit_line(crate::markers::M_SELFTEST_EXEC_DENIED_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_EXEC_DENIED_FAIL);
    }

    // Malformed execd request should return a structured error response.
    nexus_ipc::Client::send(&execd_client, b"bad", nexus_ipc::Wait::Blocking).map_err(|_| ())?;
    let rsp = nexus_ipc::Client::recv(&execd_client, nexus_ipc::Wait::Blocking).map_err(|_| ())?;
    if rsp.len() == 9 && rsp[0] == b'E' && rsp[1] == b'X' && rsp[2] == 1 && rsp[4] != 0 {
        emit_line(crate::markers::M_SELFTEST_EXECD_MALFORMED_OK);
    } else {
        emit_line(crate::markers::M_SELFTEST_EXECD_MALFORMED_FAIL);
    }

    // TASK-0333 6a (RFC-0100 §1): what a task leaves behind at exit. The VMO holder child
    // creates, maps and touches a 1 MiB VMO and exits holding it; ten of them in a row, the
    // kernel's memory record read before the loop and after every reap — the series is the
    // measurement, the verdict compares the record after the loop with the one before.
    vmo_holder_loop(&execd_client);
    // TASK-0330 P10: the exit storm — two hundred processes of three tasks die in execd's
    // hands, which prints the verdict (`SELFTEST: exit storm ok (…)`); an order execd did not
    // answer with "nothing left" is named here as well.
    use services::execd::{execd_proof, ORDER_EXIT_STORM, ORDER_HEAP_LIMIT};
    if !execd_proof(&execd_client, "selftest-client", ORDER_EXIT_STORM) {
        emit_line(crate::markers::M_SELFTEST_EXIT_STORM_FAIL_ORDER);
    }
    // TASK-0111 P0 (ADR-0118): a process with an app's memory limit is refused past it and, where
    // the machine has the memory, grows its heap by 256 MiB. The process prints the proofs.
    if !execd_proof(&execd_client, "selftest-client", ORDER_HEAP_LIMIT) {
        emit_line(crate::markers::M_SELFTEST_HEAP_PROBE_FAIL_ORDER);
    }

    let _ = (logd, execd_client, statefsd);
    Ok(())
}

/// The children a thread ends, in execd's table (`IMG_THREAD_OVERFLOW`, `IMG_THREAD_EXIT`).
const IMG_THREAD_OVERFLOW: u8 = 9;
const IMG_THREAD_EXIT: u8 = 10;
/// The VMO holder image in execd's table (`IMG_VMO_HOLDER`).
const IMG_VMO_HOLDER: u8 = 6;
/// Holders spawned in a row.
const VMO_HOLDER_CYCLES: u64 = 10;
/// The bytes one holder keeps at exit (`source/apps/demo-exit0/build.rs`).
const VMO_HOLDER_BYTES: u64 = 0x10_0000;

/// `SELFTEST: mm loop (cycle= free= vmos= vmo_bytes=)`: the kernel's record at this point of
/// the loop (`free` in frames, the objects and their bytes).
fn emit_mm_loop(cycle: u64, mm: &nexus_abi::MmStats) {
    emit_bytes(crate::markers::M_SELFTEST_MM_LOOP.as_bytes());
    emit_bytes(b"cycle=");
    emit_u64(cycle);
    emit_bytes(b" free=");
    emit_u64(mm.free);
    emit_bytes(b" vmos=");
    emit_u64(mm.vmos);
    emit_bytes(b" vmo_bytes=");
    emit_u64(mm.vmo_bytes);
    emit_bytes(b" endpoints=");
    emit_u64(mm.endpoints);
    emit_bytes(b" timers=");
    emit_u64(mm.timers);
    emit_bytes(b" waitsets=");
    emit_u64(mm.waitsets);
    emit_line(")");
}

/// Ten VMO holders spawned and reaped; `SELFTEST: rss loop ok (cycles= leaked= kobjects=0)`
/// when every holder gave back what it held, else the FAIL form with what stayed. A leak by the
/// holder is what EVERY holder leaves — the same image does the same thing ten times — so the
/// verdict reads the smallest step of the ten (TASK-0340, cycle 56): an app the operator opens on
/// the board while the loop runs is one step, never ten (it read as `leaked=876544 vmos=2
/// kobjects=4` — one launch's channels and surface). A refused spawn or a lost child is a FAIL.
fn vmo_holder_loop(execd_client: &nexus_ipc::KernelClient) {
    let Ok(before) = nexus_abi::mm_stats() else {
        emit_bytes(crate::markers::M_SELFTEST_RSS_LOOP_FAIL.as_bytes());
        emit_line("no memory record)");
        return;
    };
    emit_mm_loop(0, &before);
    let mut prev = before;
    // The smallest step of the ten: bytes, VMOs and kernel objects one cycle left behind.
    let (mut leaked, mut objects, mut kobjects) = (u64::MAX, u64::MAX, u64::MAX);
    for cycle in 1..=VMO_HOLDER_CYCLES {
        let Ok(pid) =
            services::execd::execd_spawn_image(execd_client, "selftest-client", IMG_VMO_HOLDER)
        else {
            emit_bytes(crate::markers::M_SELFTEST_RSS_LOOP_FAIL.as_bytes());
            emit_line("holder not spawned)");
            return;
        };
        if services::execd::wait_for_pid(execd_client, pid) != Some(0) {
            emit_bytes(crate::markers::M_SELFTEST_RSS_LOOP_FAIL.as_bytes());
            emit_line("holder did not exit 0)");
            return;
        }
        let Ok(now) = nexus_abi::mm_stats() else {
            emit_bytes(crate::markers::M_SELFTEST_RSS_LOOP_FAIL.as_bytes());
            emit_line("no memory record)");
            return;
        };
        emit_mm_loop(cycle, &now);
        leaked = leaked.min(now.vmo_bytes.saturating_sub(prev.vmo_bytes));
        objects = objects.min(now.vmos.saturating_sub(prev.vmos));
        // The kernel objects a child's exit must give back (endpoints, timers, waitsets, fences).
        kobjects = kobjects.min(now.kernel_objects().saturating_sub(prev.kernel_objects()));
        prev = now;
    }
    // The tolerance the total over ten cycles had (less than one holder), per cycle.
    if leaked.saturating_mul(VMO_HOLDER_CYCLES) < VMO_HOLDER_BYTES && kobjects == 0 {
        emit_bytes(crate::markers::M_SELFTEST_RSS_LOOP_OK.as_bytes());
        emit_bytes(b"cycles=");
        emit_u64(VMO_HOLDER_CYCLES);
        emit_bytes(b" leaked=");
        emit_u64(leaked);
        emit_line(" kobjects=0)");
    } else {
        emit_bytes(crate::markers::M_SELFTEST_RSS_LOOP_FAIL.as_bytes());
        emit_bytes(b"cycles=");
        emit_u64(VMO_HOLDER_CYCLES);
        emit_bytes(b" leaked=");
        emit_u64(leaked);
        emit_bytes(b" vmos=");
        emit_u64(objects);
        emit_bytes(b" kobjects=");
        emit_u64(kobjects);
        emit_line(")");
    }
}
