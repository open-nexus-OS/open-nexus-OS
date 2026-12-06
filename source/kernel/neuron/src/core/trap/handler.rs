// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Trap dispatch split out of the former single-file trap.rs:
//! __trap_rust (interrupt dispatch S_SOFT/S_TIMER/S_EXT + exception/page-fault
//! paths). A user thread's syscall is served by `ipc_entry::serve`; a user-mode
//! interrupt delivers (`deliver`) and gives its task up (`leave`). No path here
//! takes a kernel lock (TASK-0330 P10): each object guards itself. Safety
//! invariants (sret discipline, the S_SOFT ack) are documented inline.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: neuron host tests + QEMU marker gates (just test-os / ci-os-smp)
//! ADR: docs/adr/0016-kernel-libs-architecture.md

use super::*;

use super::errno::*;
use crate::syscall::api;

// ——— Rust trap handler called from assembly ———

#[no_mangle]
extern "C" fn __trap_rust(frame: &mut TrapFrame) {
    // CRITICAL: Trap entry marker with cause (safe UART, no heap)
    uart_dbg_block!({
        let mut u = crate::uart::raw_writer();
        let _ = u.write_str("TRAP[");
        uart_write_hex(&mut u, frame.scause);
        let _ = u.write_str("] sepc=0x");
        uart_write_hex(&mut u, frame.sepc);
        let _ = u.write_str("\n");
        core::mem::drop(u);
    });

    // Liveness heartbeat on every trap entry
    crate::liveness::bump();
    // Shootdown responder on EVERY S-mode entry (2 loads when idle): a hart
    // with a lost S-soft enable still acks on its next syscall/timer trap.
    let _ = crate::smp::tlb::poll_mailbox(crate::smp::cpu_current_id());
    crate::smp::tlb::note_activity(
        crate::smp::cpu_current_id(),
        crate::smp::tlb::ACT_TRAP,
        (frame.scause << 8) | (frame.x[17] & 0xff),
    );
    let by = crate::lock_share::trap_id(frame.scause, frame.x[17]);
    crate::sync::class_stats::mine().note_by(by);
    if is_interrupt(frame.scause) {
        const S_SOFT_INT: usize = 1;
        // Supervisor timer: rearm via SBI and return.
        const S_TIMER_INT: usize = 5;
        let code = frame.scause & (usize::MAX >> 1);
        if code == S_SOFT_INT {
            let cpu = crate::smp::cpu_current_id();
            // Doorbell first: cleared later it eats an in-between IPI.
            #[cfg(all(target_arch = "riscv64", target_os = "none"))]
            unsafe {
                riscv::register::sip::clear_ssoft();
            }
            // The mailbox again, now that the doorbell is cleared: a request raised between
            // the poll at the trap's entry and the clear rang a doorbell the clear just ate,
            // and its initiator would wait a whole round (100 ms, with whatever it holds).
            let _ = crate::smp::tlb::poll_mailbox(cpu);
            let outcome = crate::smp::handle_ssoft_resched(cpu);
            // A4: an acked resched request PREEMPTS the interrupted user task, so a task woken
            // from another hart runs within IPI latency, not a full timer period. It takes the
            // tick's turn without the kernel lock (TASK-0330 P4, `leave`). Interrupted S-mode
            // (WFI idle / cpu_main) needs nothing: the loop rescans its queue right after the
            // trap.
            const SSTATUS_SPP: usize = 1 << 8;
            if matches!(outcome, crate::smp::ReschedTrapOutcome::Acked)
                && frame.sstatus & SSTATUS_SPP == 0
            {
                let task = super::leave::interrupted();
                // ADR-0082: the IPI may carry an order for the interrupted task.
                if super::pending::run_order(frame, task) {
                    return;
                }
                if let Some(rec) = task {
                    super::leave::give_up_here(frame, rec, super::leave::How::Tick);
                }
                assert!(crate::sync::ranked::holds_none(), "ranked lock held past an IPI");
            }
            return;
        }
        if code == S_TIMER_INT {
            // A7: per-hart tick bookkeeping; the FIRST tick on a secondary
            // hart is the per-hart-timer liveness proof (event-anchored).
            {
                let cpu = crate::smp::cpu_current_id();
                let prev = crate::smp::record_timer_tick(cpu);
                // TASK-0330 S2a/S2b: the console line drains here without an interrupt line.
                crate::hal::platform::console_tx_tick();
                if prev == 0 && !cpu.is_boot() {
                    log_info!(target: "smp", "KSELFTEST: smp per-hart ticks ok");
                }
                // TASK-0288: event-anchored tick-budget proof on the first
                // secondary hart — over the first 8 ticks the tick rate must
                // stay bounded (never faster than 1/ms). Emitted from the
                // experiencing hart itself (a boot-hart poll would race the
                // secondaries' park/release window).
                if !cpu.is_boot() {
                    use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
                    static WINDOW_START: AtomicU64 = AtomicU64::new(0);
                    static BUDGET_EMITTED: AtomicBool = AtomicBool::new(false);
                    const BUDGET_TICKS: usize = 8;
                    if prev == 0 {
                        let _ = WINDOW_START.compare_exchange(
                            0,
                            riscv::register::time::read() as u64,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        );
                    } else if prev + 1 == BUDGET_TICKS
                        && !BUDGET_EMITTED.swap(true, Ordering::AcqRel)
                    {
                        let start = WINDOW_START.load(Ordering::Acquire);
                        let window_ms = ((riscv::register::time::read() as u64)
                            .saturating_sub(start)
                            / (super::budgets::ticks_per_us() * 1_000))
                            .max(1);
                        if (BUDGET_TICKS as u64) <= window_ms {
                            log_info!(target: "smp", "KSELFTEST: runtime timer budget ok");
                        } else {
                            log_error!(
                                target: "smp",
                                "KSELFTEST: runtime timer budget FAIL ticks={} window_ms={}",
                                BUDGET_TICKS,
                                window_ms
                            );
                        }
                    }
                }
            }
            // Supervisor timer tick. Delivery and preemption only when we interrupted a USER-mode
            // task (sstatus.SPP == 0): that context holds no lock, and SIE stays clear for the
            // whole trap. Since TASK-0330 P4 neither takes the kernel lock (ADR-0102). An
            // interrupted S-mode context may be this hart's own walk, stash take or hold, so it
            // only re-arms its net and resumes untouched.
            const SSTATUS_SPP: usize = 1 << 8;
            let interrupted_user = frame.sstatus & SSTATUS_SPP == 0;
            #[cfg(feature = "selftest_kernel_fault")]
            if interrupted_user {
                super::fault_fixture::tick();
            }
            if interrupted_user {
                let task = super::leave::interrupted();
                // ADR-0082: an order left for the interrupted task runs first.
                if super::pending::run_order(frame, task) {
                    return;
                }
                // TASK-0363 P6: the one gated deadline walk, then the fired timer caps (their
                // re-arm reads the walk's exact gate and keeps the tick armed), then the device
                // lines. The lines are the backstop for a line that asserted in an S-mode window.
                if super::deliver::deliver_here().is_some() {
                    // ADR-0085: a memory level or a swap notice that no trap's end delivered
                    // goes out within one tick, with no kernel lock.
                    if crate::mm::pressure_endpoint::pending() {
                        if let Some((router, _)) = super::ipc_entry::exit_objects() {
                            crate::mm::pressure_endpoint::dispatch(router);
                        }
                    }
                    // Preemptive (TASK-0363 P3, ADR-0101): every timer interrupt of a user task
                    // (its tick, its budget's end, a deadline) puts it back in the order. It runs
                    // on only if the pick would hand it back; otherwise this hart returns into
                    // its loop, whose pick is the switch. Shares (TASK-0042) are weights now.
                    if let Some(rec) = task {
                        super::leave::give_up_here(frame, rec, super::leave::How::Tick);
                    }
                    assert!(crate::sync::ranked::holds_none(), "ranked lock held past a tick");
                    return;
                }
            }
            // S-mode interrupt (kernel idle/boot) or runtime not yet installed: no tick
            // (TASK-0363 P4), counted; resume untouched (`cpu_main::idle`).
            #[cfg(all(target_arch = "riscv64", target_os = "none", feature = "timer_irq"))]
            crate::cpu_main::idle::on_timer();
        }
        const S_EXT_INT: usize = 9;
        if code == S_EXT_INT {
            // External device interrupt via the PLIC, from U-mode: delivered to its bound driver
            // under the lines' and the router's own locks (TASK-0330 P4). Then (ADR-0096) a
            // driver it woke that goes ahead of the interrupted task by the order's wake rule
            // runs now: the GPU's or the input line's wake reaches gpud/hidrawd within interrupt
            // latency, not at the next tick (TASK-0351 P5). The interrupted task is requeued
            // and this hart returns into its loop (`leave`).
            const SSTATUS_SPP: usize = 1 << 8;
            if frame.sstatus & SSTATUS_SPP == 0 && super::deliver::lines_here() {
                if let Some(rec) = super::leave::interrupted() {
                    super::leave::give_up_here(frame, rec, super::leave::How::Preempt);
                }
                assert!(crate::sync::ranked::holds_none(), "ranked lock held past a line");
                return;
            }
            // S-mode interrupt (this hart's idle loop, which may be in a hold or a delivery of
            // its own, so no delivery here): claim into the per-hart stash, the source stays
            // masked, and the idle loop's `dispatch_external` delivers it. Before the runtime
            // is installed: drain without delivery so a stray source cannot storm.
            if crate::smp::runtime_ready() {
                crate::irq::stash_undelivered();
            } else {
                crate::irq::drain_undelivered();
            }
        }
        return;
    }

    // Exception path (print limited diagnostics only for exceptions)
    const ILLEGAL_INSTRUCTION: usize = 2;
    // An `ecall` from S-mode goes to the firmware and never arrives here.
    const ECALL_UMODE: usize = 8;
    const LOAD_PAGE_FAULT: usize = 13;
    const STORE_PAGE_FAULT: usize = 15;
    const INST_PAGE_FAULT: usize = 12;
    let exc = frame.scause & (usize::MAX >> 1);
    // Quiet exception banner during bring-up to avoid fmt/alloc paths
    if exc == ECALL_UMODE {
        // Debug: Log FIRST ecall only using safe UART (no heap allocation)
        static ECALL_COUNT: core::sync::atomic::AtomicUsize =
            core::sync::atomic::AtomicUsize::new(0);
        // Guard against true ECALL storms (same sepc repeating), but do not penalize
        // normal syscall-heavy workloads (e.g. init printing boot markers).
        static LAST_ECALL_SEPC: core::sync::atomic::AtomicUsize =
            core::sync::atomic::AtomicUsize::new(0);
        static SAME_ECALL_SEPC_COUNT: core::sync::atomic::AtomicUsize =
            core::sync::atomic::AtomicUsize::new(0);
        let count = ECALL_COUNT.fetch_add(1, core::sync::atomic::Ordering::SeqCst);
        if count == 0 {
            // CRITICAL: Minimal logging in separate scope, explicit drop before proceeding
            uart_dbg_block!({
                let mut u = crate::uart::raw_writer();
                let _ = u.write_str("ECALL #0 sepc=0x");
                uart_write_hex(&mut u, frame.sepc);
                let _ = u.write_str("\n");
                core::mem::drop(u);
            });
        }

        // Prevent endless ECALL storms: abort only if we observe a large number of
        // ECALLs from the exact same sepc (no forward progress).
        let last = LAST_ECALL_SEPC.load(core::sync::atomic::Ordering::Relaxed);
        let same = if last == frame.sepc {
            SAME_ECALL_SEPC_COUNT.fetch_add(1, core::sync::atomic::Ordering::Relaxed) + 1
        } else {
            LAST_ECALL_SEPC.store(frame.sepc, core::sync::atomic::Ordering::Relaxed);
            SAME_ECALL_SEPC_COUNT.store(0, core::sync::atomic::Ordering::Relaxed);
            0
        };
        if same > 10_000 {
            uart_dbg_block!({
                let mut u = crate::uart::raw_writer();
                let _ = u.write_str("ECALL-STORM throttle sepc=0x");
                uart_write_hex(&mut u, frame.sepc);
                let _ = u.write_str(" ra=0x");
                uart_write_hex(&mut u, frame.x[1]);
                let _ = u.write_str("\n");
            });
            // Throttle/quarantine behavior (no kill):
            // - Return a deterministic error to userspace
            // - Advance past the ECALL to avoid an infinite re-trap at the same sepc
            // This preserves the ABI model (syscalls return -errno) and prevents CPU-burning storms.
            frame.x[10] = errno(EINVAL);
            frame.sepc = frame.sepc.wrapping_add(4);
            return;
        }

        // The clock's read touches no object: served here and returned directly (no task
        // switch is possible, so writing the live frame is correct).
        {
            use crate::syscall::Args;
            let args = Args::new([
                frame.x[10],
                frame.x[11],
                frame.x[12],
                frame.x[13],
                frame.x[14],
                frame.x[15],
            ]);
            if let Some(result) = api::lockfree_syscall(frame.x[17], &args) {
                frame.x[10] = match result {
                    Ok(v) => v,
                    Err(err) => encode_error(err),
                };
                frame.sepc = frame.sepc.wrapping_add(4);
                record(frame);
                return;
            }
        }

        // Every other syscall, on its objects' own locks (TASK-0330 P10, ADR-0102): a body of
        // its own or the syscall table's handler, and the exit that gives the thread up or
        // returns to it.
        #[cfg(all(target_arch = "riscv64", target_os = "none"))]
        super::ipc_entry::serve(frame);
        return;
    }
    if exc == ILLEGAL_INSTRUCTION {
        // Emulated counter reads, a granted cache right (ADR-0079), a user process killed — or,
        // from S-mode, the kernel's panic (trap/illegal.rs).
        super::illegal::handle(frame);
        return;
    }

    // Handle page faults (common for user processes)
    if exc == LOAD_PAGE_FAULT || exc == STORE_PAGE_FAULT || exc == INST_PAGE_FAULT {
        #[cfg(all(target_arch = "riscv64", target_os = "none"))]
        {
            let stval_now = riscv::register::stval::read();
            const SSTATUS_SPP: usize = 1 << 8;
            let from_user = (frame.sstatus & SSTATUS_SPP) == 0;

            // ADR-0077: a lazy page is filled and the instruction resumed, not a kill.
            if from_user && super::fault::fill_user_fault(frame, exc, stval_now) {
                return;
            }
            if from_user {
                let report_t0 = crate::arch::riscv::read_time();
                // User page fault - ROBUST logging via direct MMIO (no heap, no fmt)
                // This cannot crash because it uses no dynamic allocation

                // RFC-0068: an interactive boot keeps the ONE head line per
                // fault (the error is never hidden) and folds the register/
                // stack dump — a supervision probe crashing five times used to
                // cost ~180 raw lines. Proof boots and `NEXUS_LOG_EXPAND=trap`
                // print the full dump.
                let expand_dump = !crate::boot_mode::fold_verdicts() || trap_dump_expanded();
                {
                    // The console the tree named (RFC-0098 C3), lock-free inside a trap.
                    let write_byte = crate::hal::platform::console_write_byte;

                    // Write "[USER-PF] type @ sepc=0x... stval=0x...\n"
                    for &b in b"[USER-PF] " {
                        write_byte(b);
                    }

                    // Fault type
                    let fault_name: &[u8] = match exc {
                        LOAD_PAGE_FAULT => b"LOAD",
                        STORE_PAGE_FAULT => b"STORE",
                        INST_PAGE_FAULT => b"INST",
                        _ => b"???",
                    };
                    for &b in fault_name {
                        write_byte(b);
                    }

                    for &b in b" @ sepc=0x" {
                        write_byte(b);
                    }
                    for shift in (0..16).rev() {
                        let nibble = ((frame.sepc >> (shift * 4)) & 0xf) as u8;
                        let ch = if nibble < 10 { b'0' + nibble } else { b'a' + (nibble - 10) };
                        write_byte(ch);
                    }

                    for &b in b" stval=0x" {
                        write_byte(b);
                    }
                    for shift in (0..16).rev() {
                        let nibble = ((stval_now >> (shift * 4)) & 0xf) as u8;
                        let ch = if nibble < 10 { b'0' + nibble } else { b'a' + (nibble - 10) };
                        write_byte(ch);
                    }

                    for &b in b" pid=0x" {
                        write_byte(b);
                    }
                    {
                        let pid = crate::sched::runs_here().as_index();
                        for shift in (0..4).rev() {
                            let nibble = ((pid >> (shift * 4)) & 0xf) as u8;
                            let ch = if nibble < 10 { b'0' + nibble } else { b'a' + (nibble - 10) };
                            write_byte(ch);
                        }
                    }
                    write_byte(b'\n');

                    // RFC-0004 Phase 1 diagnostics: if this fault hits a known guard page, emit a tag.
                    {
                        let tasks = task::TaskTable::facade();
                        let current_pid = tasks.current_pid();
                        if let Some(task) = tasks.task(current_pid) {
                            if let Some(info) = task.user_guard_info() {
                                let guard_tag: &[u8] = if stval_now == info.stack_guard_va {
                                    b"STACK"
                                } else if info.info_guard_va == Some(stval_now) {
                                    b"BOOTINFO"
                                } else {
                                    b""
                                };
                                if !guard_tag.is_empty() {
                                    for &b in b"[USER-PF] guard=" {
                                        write_byte(b);
                                    }
                                    for &b in guard_tag {
                                        write_byte(b);
                                    }
                                    write_byte(b'\n');
                                }
                            }
                        }
                    }

                    if !expand_dump {
                        for &b in b"[USER-PF] dump folded (NEXUS_LOG_EXPAND=trap)\n" {
                            write_byte(b);
                        }
                    }
                    if expand_dump {
                        for &b in b"[USER-PF] regs ra=0x" {
                            write_byte(b);
                        }
                        for shift in (0..16).rev() {
                            let nibble = ((frame.x[1] >> (shift * 4)) & 0xf) as u8;
                            let ch = if nibble < 10 { b'0' + nibble } else { b'a' + (nibble - 10) };
                            write_byte(ch);
                        }
                        for &b in b" sp=0x" {
                            write_byte(b);
                        }
                        for shift in (0..16).rev() {
                            let nibble = ((frame.x[2] >> (shift * 4)) & 0xf) as u8;
                            let ch = if nibble < 10 { b'0' + nibble } else { b'a' + (nibble - 10) };
                            write_byte(ch);
                        }
                        write_byte(b'\n');

                        for &b in b"[USER-PF] regs gp=0x" {
                            write_byte(b);
                        }
                        for shift in (0..16).rev() {
                            let nibble = ((frame.x[3] >> (shift * 4)) & 0xf) as u8;
                            let ch = if nibble < 10 { b'0' + nibble } else { b'a' + (nibble - 10) };
                            write_byte(ch);
                        }
                        write_byte(b'\n');

                        for &b in b"[USER-PF] regs a0=0x" {
                            write_byte(b);
                        }
                        for shift in (0..16).rev() {
                            let nibble = ((frame.x[10] >> (shift * 4)) & 0xf) as u8;
                            let ch = if nibble < 10 { b'0' + nibble } else { b'a' + (nibble - 10) };
                            write_byte(ch);
                        }
                        write_byte(b'\n');

                        for &b in b"[USER-PF] regs a1=0x" {
                            write_byte(b);
                        }
                        for shift in (0..16).rev() {
                            let nibble = ((frame.x[11] >> (shift * 4)) & 0xf) as u8;
                            let ch = if nibble < 10 { b'0' + nibble } else { b'a' + (nibble - 10) };
                            write_byte(ch);
                        }
                        write_byte(b'\n');

                        for &b in b"[USER-PF] regs a2=0x" {
                            write_byte(b);
                        }
                        for shift in (0..16).rev() {
                            let nibble = ((frame.x[12] >> (shift * 4)) & 0xf) as u8;
                            let ch = if nibble < 10 { b'0' + nibble } else { b'a' + (nibble - 10) };
                            write_byte(ch);
                        }
                        write_byte(b'\n');

                        for &b in b"[USER-PF] regs a3=0x" {
                            write_byte(b);
                        }
                        for shift in (0..16).rev() {
                            let nibble = ((frame.x[13] >> (shift * 4)) & 0xf) as u8;
                            let ch = if nibble < 10 { b'0' + nibble } else { b'a' + (nibble - 10) };
                            write_byte(ch);
                        }
                        write_byte(b'\n');

                        // Additional diagnostics to catch stray branch targets.
                        let regs_to_dump = [
                            (&b"t0"[..], 5usize),
                            (&b"t1"[..], 6usize),
                            (&b"t2"[..], 7usize),
                            (&b"s0"[..], 8usize),
                            (&b"s1"[..], 9usize),
                            (&b"s2"[..], 18usize),
                            (&b"s3"[..], 19usize),
                            (&b"s4"[..], 20usize),
                            (&b"s5"[..], 21usize),
                            (&b"s6"[..], 22usize),
                            (&b"s7"[..], 23usize),
                            (&b"s8"[..], 24usize),
                            (&b"s9"[..], 25usize),
                            (&b"s10"[..], 26usize),
                            (&b"s11"[..], 27usize),
                            (&b"t3"[..], 28usize),
                            (&b"t4"[..], 29usize),
                            (&b"t5"[..], 30usize),
                            (&b"t6"[..], 31usize),
                        ];
                        for &(label, reg_idx) in regs_to_dump.iter() {
                            for &b in b"[USER-PF] regs " {
                                write_byte(b);
                            }
                            for &b in label.iter() {
                                write_byte(b);
                            }
                            for &b in b"=0x" {
                                write_byte(b);
                            }
                            let value = frame.x[reg_idx];
                            for shift in (0..16).rev() {
                                let nibble = ((value >> (shift * 4)) & 0xf) as u8;
                                let ch =
                                    if nibble < 10 { b'0' + nibble } else { b'a' + (nibble - 10) };
                                write_byte(ch);
                            }
                            write_byte(b'\n');
                        }
                    }
                }

                // Saved-frame + user-stack snapshot (fault.rs); folded like the registers.
                if expand_dump {
                    dump_task_frame_snapshot(frame.x[2]);
                }

                super::fault::note_user_fault_report(report_t0);
                super::fault::kill_faulting_user_task(frame);
                return;
            }

            // A kernel page fault is a kernel bug: the hart claims the last words, leaves the
            // space it faulted on, names where it stood, then panics (`fatal`, TASK-0330 P7).
            let dying = super::fatal::begin();
            super::fatal::fault_line("KPGF", &dying, frame, stval_now);
            record(frame);
            panic!("KPGF");
        }
    }

    // Other exceptions
    {
        // Non-Illegal exceptions: emit minimal diagnostics
        #[cfg(all(target_arch = "riscv64", target_os = "none"))]
        {
            let stval_now = riscv::register::stval::read();
            uart_print_exc(frame.scause, frame.sepc, stval_now);

            // Check if fault is from user mode (SPP=0) or kernel mode (SPP=1)
            const SSTATUS_SPP: usize = 1 << 8;
            let from_user = (frame.sstatus & SSTATUS_SPP) == 0;

            if from_user {
                // User task fault - log and halt
                // CRITICAL: Use safe UART (no allocation/formatting)
                use core::fmt::Write as _;
                let mut u = crate::uart::raw_writer();
                let _ = u.write_str("[USER-FAULT] scause=0x");
                uart_write_hex(&mut u, frame.scause);
                let _ = u.write_str(" sepc=0x");
                uart_write_hex(&mut u, frame.sepc);
                let _ = u.write_str(" stval=0x");
                uart_write_hex(&mut u, stval_now);
                let _ = u.write_str("\n");
                // Hang user task: leave `sepc` unchanged so the faulting
                // instruction re-executes indefinitely (no PC advance).
                return;
            }

            // Kernel fault - this is a bug: the fault line first, by the hart that speaks.
            let dying = super::fatal::begin();
            super::fatal::fault_line("KEXC", &dying, frame, stval_now);
            if stval_now < 0x1000 {
                panic!("KNULL");
            }
        }
        record(frame);
        panic!("KEXC");
    }
}

/// `NEXUS_LOG_EXPAND=trap` reveals the full user-fault dump in interactive boots.
fn trap_dump_expanded() -> bool {
    match option_env!("NEXUS_LOG_EXPAND") {
        Some(list) => list.split(',').any(|g| g.trim() == "trap"),
        None => false,
    }
}
