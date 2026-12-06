// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//!
//! CONTEXT: `sys_sched` telemetry ops — the read-only lock-class / deadline-sweep /
//!          wake-IPI / memory reports the selftest ladder asks for by op number. Split
//!          out of `sched_task.rs` (TASK-0306) so the scheduling syscalls stay
//!          scheduling syscalls and the reporting can grow with the
//!          instrumentation without pushing that file over the size ratchet.
//! OWNERS: @kernel
//! STATUS: Functional
//! API_STABILITY: Unstable — diagnostic surface, not an ABI promise
//! TEST_COVERAGE: QEMU marker ladder (`KSELFTEST: lock budgets ok`, `KSELFTEST: mm frames`)
//! ADR: docs/rfcs/RFC-0033-soft-real-time-spine-waitset-fence-driverkit.md

use super::{Args, SysResult};
use crate::mm::address_space::AddressSpaceManager;
use crate::task::TaskTable;

/// Address spaces named in the boot-end memory record, largest first.
const TOP_SPACES: usize = 12;

/// Handles the telemetry ops of `sys_sched`. `Some(_)` = this op was a report
/// and is fully handled; `None` = not a telemetry op, fall through to the real
/// scheduling path.
///
/// OP 5 (two-window): log the bring-up burst's sweep and wake numbers, then RESET the
/// windowed accounting so the boot-end lines show the steady-state window on its own.
/// OP 4: the boot-end fence — the memory record, the IPC numbers, the baseline's lines and
/// the lock classes' verdict (`KSELFTEST: lock budgets`). Called late by the ladder so the
/// verdict covers the boot from the first user dispatch.
/// OP 6: the baseline's lines for the window ending now, then a new window.
pub(super) fn sched_telemetry_op(
    args: &Args,
    spaces: &AddressSpaceManager,
    tasks: &TaskTable,
) -> Option<SysResult<usize>> {
    // OP 6 (TASK-0363 P0): a window the caller frames — the baseline's lines for the window
    // that ends here, then a new one. The boot-end fence closes before anyone uses the desktop,
    // so the interactive class's waits are read in windows the observer opens after it.
    if args.get(0) == 6 {
        #[cfg(all(target_arch = "riscv64", target_os = "none"))]
        {
            crate::trap::baseline::log_smp_baseline();
            crate::trap::budgets::reset(riscv::register::time::read() as u64);
            crate::ipc_stats::reset();
        }
        return Some(Ok(0));
    }
    if args.get(0) == 5 {
        #[cfg(all(target_arch = "riscv64", target_os = "none"))]
        {
            let (
                sweep_us,
                sweep_looked,
                sweep_calls,
                sweep_mean_us,
                sweep_skipped,
                sweep_wakes,
                sweep_wake_us,
            ) = crate::trap::budgets::sweep_report();
            log_info!(
                target: "smp",
                "KINIT: sweep bring-up max={}us looked={} calls={} mean={}us skipped={} busy={} wakes={} wakeus={}",
                sweep_us,
                sweep_looked,
                sweep_calls,
                sweep_mean_us,
                sweep_skipped,
                crate::trap::budgets::sweep_busy(),
                sweep_wakes,
                sweep_wake_us
            );
            let (ipi_max_us, ipi_mean_us, ipi_n) = crate::trap::budgets::wake_ipi_report();
            let (ipi_sent, ipi_skipped) = crate::smp::resched_ipi_counts();
            log_info!(
                target: "smp",
                "KINIT: wake ipi max={}us mean={}us n={} sent={} elided={}",
                ipi_max_us,
                ipi_mean_us,
                ipi_n,
                ipi_sent,
                ipi_skipped
            );
            // The window begins when this call's own lines are out: it and every hart queued
            // behind it began before, and count for neither window.
            crate::trap::budgets::reset(riscv::register::time::read() as u64);
            crate::ipc_stats::reset();
        }
        return Some(Ok(0));
    }
    if args.get(0) == 4 {
        // TASK-0286 P5 (RFC-0098 C4): the memory record at the same late fence —
        // pool, page tables, objects and every address space's residency.
        let (m, all) = crate::mm::usage::snapshot(spaces, None);
        log_info!(
            target: "mm",
            "KSELFTEST: mm frames (banks={} total={} free={} reserved={} excluded={} allocs={} frees={} exhausted={} pt_frames={} vmos={} vmo_bytes={} dma_bytes={} spaces={} rss_sum={} rss_max={} committed={} filled={})",
            m.banks,
            m.total,
            m.free,
            m.reserved,
            m.excluded,
            m.allocs,
            m.frees,
            m.exhausted,
            m.pt_frames,
            m.vmos,
            m.vmo_bytes,
            m.dma_bytes,
            all.spaces,
            all.rss_sum,
            all.rss_max,
            // ADR-0077: bytes the objects hold in frames, pages committed by a first touch.
            m.vmo_committed,
            crate::mm::populate::filled()
        );
        log_top_spaces(spaces, tasks);
        // TASK-0352 P0 (ADR-0093): the kernel heap at the same fence — the one table the frame
        // record does not show, measured before it grows.
        let (used, free) = (crate::kheap::used_bytes(), crate::kheap::free_bytes());
        log_info!(
            target: "mm",
            "KINIT: kheap (size={} used={} free={} reserve={} arenas={})",
            used + free,
            used,
            free,
            crate::kheap::RESERVE,
            crate::kheap::arena_count()
        );
        // TASK-0333 6e-0 (ADR-0085, RFC-0100 §3): the watermarks of the booted pool — fractions
        // of each bank's boot-time free frames, floored, in order and below the total — and the
        // level the free frames mean now. The same code prints different absolutes per machine.
        match crate::mm::pressure_endpoint::state() {
            Some((level, marks)) if marks.well_formed() && marks.warn < m.total => log_info!(
                target: "mm",
                "KSELFTEST: mem watermarks ok (total={} free={} warn={} crit={} emerg={} level={})",
                m.total,
                m.free,
                marks.warn,
                marks.critical,
                marks.emergency,
                level.name()
            ),
            state => log_error!(target: "mm", "KSELFTEST: mem watermarks FAIL ({:?})", state),
        }
        // TASK-0333 6a (RFC-0100 §1): what the reaps and the last capability closes of this
        // boot gave back — objects nobody named or mapped any more, and their bytes.
        let (reclaimed, reclaimed_bytes) = crate::mm::reclaim::stats();
        log_info!(
            target: "mm",
            "KSELFTEST: vm reclaim (vmos={} bytes={} endpoints={})",
            reclaimed,
            reclaimed_bytes,
            super::ipc_reclaim::stats()
        );
        #[cfg(all(target_arch = "riscv64", target_os = "none"))]
        {
            // TASK-0054C P1 (RFC-0096 Phase 1): the IPC path as numbers over the
            // steady-state window. No verdict — the budgets are calibrated from
            // these lines before P4 asserts them. `handoff_hit` is 0 by
            // construction until P4 lands (no direct handoff exists), so every
            // receiver wake is a handoff miss.
            let ipc = crate::ipc_stats::report();
            // TASK-0054C P3b: kernel heap bytes in use at the same fence. The inline tier makes
            // `Message` bigger to make most messages allocation-free, and a `Message` is moved on
            // every send, push, pop and error return — so whether the tier PAYS has to be a
            // number, not an argument. Nothing else prints this; only the OOM handler read it.
            let kheap_used = crate::kheap::used_bytes();
            // TASK-0054C P4c-2: `handoff_hit` is GONE from this line rather than printed as a
            // hardcoded 0 — a field that cannot be non-zero is not telemetry, it is decoration.
            // What replaces it is the cost of the thing D3 would remove: mean/max ticks in the
            // runqueue half of a wake.
            let (wake_enq_max, wake_enq_mean, _) = crate::trap::budgets::wake_enqueue_report();
            log_info!(
                target: "ipc",
                "KSELFTEST: ipc stats (sends={} heap_allocs={} copies={} copy_bytes={} wake_ipis={} handoff_miss={} kheap_used={} calls_in_regs={} wake_enq_ticks={}/{})",
                ipc.sends,
                ipc.payload_allocs,
                ipc.payload_copies,
                ipc.payload_copy_bytes,
                ipc.wake_ipis,
                ipc.recv_wakes,
                kheap_used,
                ipc.calls_in_regs,
                wake_enq_mean,
                wake_enq_max
            );
            // TASK-0054C P3a: the payload-size distribution, so the inline tier P3b builds is
            // sized by measurement and not by the guess RFC-0096 wrote down. An average cannot
            // choose it — many tiny frames and a few large ones average like all-medium ones.
            let h = ipc.payload_hist;
            log_info!(
                target: "ipc",
                "KSELFTEST: ipc payload hist (zero={} le32={} le64={} le128={} le256={} le512={} le1k={} gt1k={})",
                h[0],
                h[1],
                h[2],
                h[3],
                h[4],
                h[5],
                h[6],
                h[7]
            );
            // TASK-0330 P0, P10: what each lock class cost, how long runnable tasks waited, and
            // the boot's verdict over every class — the console's (class Console, rank 9: a
            // copy into the queue, never the UART) among them.
            crate::trap::baseline::log_smp_baseline();
            crate::trap::baseline::log_lock_budgets();
            let tpu = crate::trap::budgets::ticks_per_us();
            let (bursts, kicks, behind_max, lapped, lock_fallback) =
                crate::hal::console_queue::console_tx_report();
            log_info!(
                target: "smp",
                "KINIT: console tx (irq_bursts={} kicks={} behind_max={} lapped={} lock_fallback={})",
                bursts,
                kicks,
                behind_max,
                lapped,
                lock_fallback
            );
            // TASK-0330 S2b: how long a user fault's report held its hart (no interrupt taken
            // meanwhile) — the board's crash reports waited for the serial line before S2b.
            let (reports, max_ticks, total_ticks) = crate::trap::user_fault_report();
            log_info!(
                target: "smp",
                "KINIT: user fault reports (n={} max_us={} total_us={})",
                reports,
                max_ticks / tpu.max(1),
                total_ticks / tpu.max(1)
            );
            let by_hart = crate::ipc_stats::sends_by_hart();
            log_info!(target: "ipc", "KINIT: ipc sends by hart {:?}", by_hart);
            // TASK-0330 P2: the call budget on every hart, from the calls made there.
            let (fastest, mean, calls) = crate::ipc_stats::call_round_trips_us();
            let (trivial, trivial_n) = crate::ipc_stats::trivial_round_trips_us();
            log_info!(
                target: "ipc",
                "KINIT: ipc call rt by hart (fastest_us={:?} mean_us={:?} n={:?} trivial_fastest_us={:?} trivial_n={:?})",
                fastest,
                mean,
                calls,
                trivial,
                trivial_n
            );
            let (
                sweep_us,
                sweep_looked,
                sweep_calls,
                sweep_mean_us,
                sweep_skipped,
                sweep_wakes,
                sweep_wake_us,
            ) = crate::trap::budgets::sweep_report();
            log_info!(
                target: "smp",
                "KINIT: sweep steady max={}us looked={} calls={} mean={}us skipped={} busy={} wakes={} wakeus={}",
                sweep_us,
                sweep_looked,
                sweep_calls,
                sweep_mean_us,
                sweep_skipped,
                crate::trap::budgets::sweep_busy(),
                sweep_wakes,
                sweep_wake_us
            );
            let (ipi_max_us, ipi_mean_us, ipi_n) = crate::trap::budgets::wake_ipi_report();
            log_info!(
                target: "smp",
                "KINIT: wake ipi max={}us mean={}us n={}",
                ipi_max_us,
                ipi_mean_us,
                ipi_n
            );
        }
        return Some(Ok(0));
    }
    None
}

/// The boot-end memory record by owner: the [`TOP_SPACES`] largest address spaces, one line
/// each, named by the pid and service id of the task that owns them — the summary line says
/// how much is resident, not whose it is (TASK-0330 S0, the memory lane's baseline).
fn log_top_spaces(spaces: &AddressSpaceManager, tasks: &TaskTable) {
    // ADR-0085: who maps what, once for every line below.
    let mappers = crate::mm::usage::Mappers::census(spaces);
    let mut below = (u64::MAX, usize::MAX);
    for _ in 0..TOP_SPACES {
        let mut best: Option<(u64, usize, u64, u64, u64, u64)> = None;
        for (pid, task) in tasks.all() {
            let index = pid.as_index();
            let Some(handle) = task.address_space() else { continue };
            let usage = crate::mm::usage::space_usage(spaces, handle, Some(pid));
            // Strictly after the previous line in (rss descending, pid ascending) order.
            let after = usage.rss < below.0 || (usage.rss == below.0 && index > below.1);
            let better = best
                .is_none_or(|(rss, pid, ..)| usage.rss > rss || (usage.rss == rss && index < pid));
            if after && better {
                let shared = crate::mm::usage::shared_bytes(spaces, handle, Some(pid), &mappers);
                best =
                    Some((usage.rss, index, usage.dma, task.service_id(), usage.reserved, shared));
            }
        }
        let Some((rss, pid, dma, service, reserved, shared)) = best else { break };
        below = (rss, pid);
        log_info!(
            target: "mm",
            "KINIT: mm space pid={} sid={:#x} rss={} dma={} reserved={} shared={}",
            pid,
            service,
            rss,
            dma,
            reserved,
            shared
        );
    }
}
