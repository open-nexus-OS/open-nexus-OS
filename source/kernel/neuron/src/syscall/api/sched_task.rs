// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: Scheduling/task-lifecycle syscalls split out of the former
//! single-file api.rs: sys_task_qos (born-at-class QoS policy + audit),
//! sys_sched (affinity/shares), sys_yield, sys_exit/sys_wait and selftest_sched_op. A thread's
//! start and end are `thread.rs`'s (75/76); `exit` here ends the process from any thread.
//! OWNERS: @kernel-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: neuron host tests + QEMU marker gates (just test-os / ci-os-smp)
//! ADR: docs/adr/0016-kernel-libs-architecture.md

use super::*;

// Typed decoders for the Decode→Check→Execute syscall discipline

pub(super) const TASK_QOS_OP_GET_SELF: usize = 0;
pub(super) const TASK_QOS_OP_SET: usize = 1;

#[derive(Copy, Clone)]
pub(super) struct TaskQosArgsTyped {
    op: usize,
    target: task::Pid,
    qos_raw: u8,
}

impl TaskQosArgsTyped {
    #[inline]
    fn decode(args: &Args) -> Result<Self, Error> {
        let raw_target = args.get(1);
        if raw_target > u32::MAX as usize {
            return Err(AddressSpaceError::InvalidArgs.into());
        }
        let raw_qos = args.get(2);
        if raw_qos > u8::MAX as usize {
            return Err(AddressSpaceError::InvalidArgs.into());
        }
        Ok(Self {
            op: args.get(0),
            target: task::Pid::from_raw(raw_target as u32),
            qos_raw: raw_qos as u8,
        })
    }
}

/// The kernel identity of the service named `name` (FNV-1a 64 of the name init spawned it as) —
/// what `sender_service_id` carries; crate-wide for the boot proofs that act as a named service.
pub(crate) fn service_id_from_name(name: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325u64;
    for &b in name {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3u64);
    }
    h
}

/// Whether the caller is init — the one task that divides the machine's time (RFC-0120: the root
/// time right is claimed by it, once). Kernel identity, never a payload.
pub(super) fn caller_is_init(ctx: &Context<'_>) -> bool {
    let sid = ctx.tasks.current_service_id();
    sid == service_id_from_name(b"nexus-init") || sid == service_id_from_name(b"init-lite")
}

pub(super) fn caller_has_qos_admin(ctx: &Context<'_>) -> bool {
    // Declarative admin list: execd/policyd (B4 recipes) + init (P1: applies
    // the service_topology::affinity_for placement at resume time).
    const QOS_ADMINS: &[&[u8]] = &[b"execd", b"policyd", b"init-lite", b"nexus-init"];
    let sid = ctx.tasks.current_service_id();
    let mut i = 0;
    while i < QOS_ADMINS.len() {
        if sid == service_id_from_name(QOS_ADMINS[i]) {
            return true;
        }
        i += 1;
    }
    false
}

/// Born-at-class QoS — the production soft-real-time boot policy, declared in ONE place and applied
/// at task creation (`exec_v2`). The critical path to the first frame + mouse is created `Interactive`
/// so it strictly preempts the core + background → the first frame is deterministic and fast, never
/// starved by round-robin contention (that was the measured 617/1164/2133ms non-determinism). policyd
/// gates the MMIO grants; gpud/windowd are the display; inputd/hidrawd the mouse. Background services
/// not needed before the first frame are `Idle` so they can never starve it. Everything else is `Normal`.
pub(super) fn initial_qos_for(service_id: u64) -> QosClass {
    // DEFERRED: raising the display/input path (policyd/gpud/windowd/inputd/hidrawd) to Interactive
    // requires the display present loop to BLOCK reactively FIRST (boot P1) — otherwise an Interactive
    // busy-spin (gpud/windowd self-pace their present loop by polling) strictly starves the Normal
    // core + Idle background and the boot HANGS (observed at "windowd: gl procedural cursor on"). Until
    // P1 lands, keep the critical path at Normal and only DEMOTE background so it can't starve it.
    //
    // netstackd is NOT spawned Idle: spawning a background service Idle is a
    // chicken-and-egg trap — on the strict-priority scheduler the Normal
    // busy-spinners (gpud/windowd present-poll, hidrawd yield-spin) keep the
    // Normal queue perpetually non-empty, so the Idle queue NEVER runs and the
    // service never reaches its entry → never emits `ready` → never self-lowers.
    // (Boot-log-proven: netstackd/dsoftbusd/touchd/selftest-client all missed
    // `ready`; the headless ladder stalled on `netstackd: ready`.) netstackd is
    // resumed BEFORE the display drivers and self-lowers to Idle right after
    // emitting `ready` (os_entry: emit_ready_marker → task_qos_set_self(Idle)),
    // so its brief Normal bring-up window cannot starve the first frame.
    //
    // selftest-client is ALSO not spawned Idle: its `os_lite::run()` raises
    // itself to Interactive for the proof ladder (mod.rs), but it could never
    // REACH `run()` while parked at Idle (the same starvation trap) → the whole
    // selftest ladder, including the OTA phase that emits `bundlemgrd: slot a
    // active`, never ran (headless OTA-phase stall). Spawned Normal it is
    // scheduled (resumed before the display drivers), reaches `run()`, and
    // manages its own QoS from there.
    //
    // dsoftbusd/touchd keep the (latent) Idle trap until each is confirmed to
    // self-lower after a bounded bring-up — tracked with the boot P1
    // busy-spinner fix (they don't gate the proof ladder).
    if service_id == service_id_from_name(b"dsoftbusd")
        || service_id == service_id_from_name(b"touchd")
    {
        QosClass::Idle
    } else {
        QosClass::Normal
    }
}

pub(super) fn qos_label(qos: QosClass) -> &'static str {
    match qos {
        QosClass::Idle => "idle",
        QosClass::Normal => "normal",
        QosClass::Interactive => "interactive",
        QosClass::PerfBurst => "perfburst",
    }
}

pub(super) fn qos_audit(
    ctx: &Context<'_>,
    target: task::Pid,
    from: QosClass,
    to: QosClass,
    decision: &'static str,
    reason: &'static str,
) {
    // RFC-0068: QoS audit is a runtime event → DEBUG (off by default; NEXUS_LOG=qos=debug).
    log_debug!(
        target: "qos",
        "QOS-AUDIT decision={} reason={} caller_sid=0x{:016x} caller_pid={} target_pid={} from={} to={}",
        decision,
        reason,
        ctx.tasks.current_service_id(),
        ctx.tasks.current_pid().as_raw(),
        target.as_raw(),
        qos_label(from),
        qos_label(to)
    );
}

pub(super) fn qos_audit_reject_simple(ctx: &Context<'_>, target: task::Pid, reason: &'static str) {
    // RFC-0068: QoS audit is a runtime event → DEBUG (off by default; NEXUS_LOG=qos=debug).
    log_debug!(
        target: "qos",
        "QOS-AUDIT decision=deny reason={} caller_sid=0x{:016x} caller_pid={} target_pid={}",
        reason,
        ctx.tasks.current_service_id(),
        ctx.tasks.current_pid().as_raw(),
        target.as_raw()
    );
}

pub(super) fn sys_task_qos(ctx: &mut Context<'_>, args: &Args) -> SysResult<usize> {
    let typed = TaskQosArgsTyped::decode(args)?;
    match typed.op {
        TASK_QOS_OP_GET_SELF => Ok(ctx.tasks.current_task().qos() as usize),
        TASK_QOS_OP_SET => {
            let qos = match QosClass::from_u8(typed.qos_raw) {
                Some(v) => v,
                None => {
                    qos_audit_reject_simple(ctx, typed.target, "invalid_qos_class");
                    return Err(AddressSpaceError::InvalidArgs.into());
                }
            };
            let target = typed.target;
            let current = ctx.tasks.current_pid();
            let target_qos = match ctx.tasks.task(target) {
                Some(task) => task.qos(),
                None => {
                    qos_audit_reject_simple(ctx, target, "invalid_target_pid");
                    return Err(AddressSpaceError::InvalidArgs.into());
                }
            };
            let privileged = caller_has_qos_admin(ctx);

            if target != current && !privileged {
                qos_audit(ctx, target, target_qos, qos, "deny", "unauthorized_other_pid");
                return Err(Error::Capability(CapError::PermissionDenied));
            }
            if (qos as u8) > (target_qos as u8) && !privileged {
                qos_audit(ctx, target, target_qos, qos, "deny", "unauthorized_escalation");
                return Err(Error::Capability(CapError::PermissionDenied));
            }

            if matches!(ctx.scheduler.set_task_qos(target, qos), SetQosOutcome::QueueFull) {
                qos_audit(ctx, target, target_qos, qos, "deny", "scheduler_queue_full");
                return Err(Error::Ipc(ipc::IpcError::QueueFull));
            }
            let task = ctx.tasks.task(target).ok_or(AddressSpaceError::InvalidArgs)?;
            task.set_qos(qos);
            qos_audit(ctx, target, target_qos, qos, "allow", "applied");
            Ok(0)
        }
        _ => Err(AddressSpaceError::InvalidArgs.into()),
    }
}

/// B (TASK-0042): scheduling-attribute ops. args = (op, target_pid, value).
/// target 0 = self. Cross-task ops require the QoS-admin capability (same
/// privilege model as sys_task_qos).
pub(super) const SCHED_OP_GET_AFFINITY: usize = 0;
pub(super) const SCHED_OP_SET_AFFINITY: usize = 1;
pub(super) const SCHED_OP_GET_SHARES: usize = 2;
pub(super) const SCHED_OP_SET_SHARES: usize = 3;

/// Selftest entry into the REAL sched handler (proves the ABI clamp and
/// validation logic itself, not a reimplementation).
pub(crate) fn selftest_sched_op(
    ctx: &mut Context<'_>,
    op: usize,
    target: usize,
    value: usize,
) -> SysResult<usize> {
    let args = Args::new([op, target, value, 0, 0, 0]);
    sys_sched(ctx, &args)
}

pub(super) fn sys_sched(ctx: &mut Context<'_>, args: &Args) -> SysResult<usize> {
    if let Some(result) =
        super::sched_telemetry::sched_telemetry_op(args, ctx.address_spaces, ctx.tasks)
    {
        return result;
    }
    // RFC-0120: the time rights carry their own authority (the capability).
    if let Some(result) = super::time_right::time_right_op(ctx, args) {
        return result;
    }
    let op = args.get(0);
    if op == nexus_sched::TOPOLOGY_OP {
        // RFC-0118: `(op, what, index)` in registers, one register out. Any task may ask —
        // the answer carries no authority and no user memory is read or written.
        let answer = nexus_sched::TopologyQuery::from_raw(args.get(1))
            .zip(crate::topology::machine())
            .and_then(|(what, machine)| {
                let offers = crate::trap::fp::offers();
                crate::topology::answer(
                    machine,
                    crate::smp::cpu_online(),
                    offers,
                    what,
                    args.get(2),
                )
            });
        return answer.ok_or(AddressSpaceError::InvalidArgs.into());
    }
    let raw_target = args.get(1);
    if raw_target > u32::MAX as usize {
        return Err(AddressSpaceError::InvalidArgs.into());
    }
    let current = ctx.tasks.current_pid();
    let target = if raw_target == 0 { current } else { task::Pid::from_raw(raw_target as u32) };
    if target != current && !caller_has_qos_admin(ctx) {
        return Err(Error::Capability(CapError::PermissionDenied));
    }
    let value = args.get(2);
    match op {
        SCHED_OP_GET_AFFINITY => {
            let task = ctx.tasks.task(target).ok_or(AddressSpaceError::InvalidArgs)?;
            Ok(task.affinity().bits() as usize)
        }
        SCHED_OP_SET_AFFINITY => {
            // RFC-0118: the register is the set; one that is empty, names a CPU the kernel
            // does not run or names no online CPU is refused (`EINVAL`), never clamped.
            let online = crate::smp::cpu_online();
            let set = nexus_sched::CpuSet::from_bits(value as u64);
            let set = crate::task::admit_affinity(set, online)
                .map_err(|_| Error::AddressSpace(AddressSpaceError::InvalidArgs))?;
            let home = {
                let task = ctx.tasks.task(target).ok_or(AddressSpaceError::InvalidArgs)?;
                task.set_affinity(set);
                // Re-clamp the home CPU; takes effect on the next wake/dispatch.
                crate::task::clamp_home_to_affinity(set, task.home(), online)
            };
            ctx.tasks.set_home_cpu(target, home);
            Ok(0)
        }
        SCHED_OP_GET_SHARES => {
            let task = ctx.tasks.task(target).ok_or(AddressSpaceError::InvalidArgs)?;
            Ok(task.shares() as usize)
        }
        SCHED_OP_SET_SHARES => {
            // Deterministic clamp to [1, 1000] (plan contract).
            let shares = value.clamp(1, 1000) as u16;
            let task = ctx.tasks.task(target).ok_or(AddressSpaceError::InvalidArgs)?;
            task.set_shares(shares);
            Ok(shares as usize)
        }
        _ => Err(AddressSpaceError::InvalidArgs.into()),
    }
}

/// `SYSCALL_YIELD` (0), the trap entry's body (TASK-0330 P4): counted, and the hart given up
/// at the trap's exit (`Outcome::Yielded`) under its queue lock alone. A deadline that is due
/// asks for the table's handler — the walk that wakes its waiter is `sys_yield`'s, so a task
/// that polls by `yield` still delivers the deadlines of the tasks waiting beside it.
pub(super) fn yield_now(ipc: &ipc_ctx::Ipc<'_>, _args: &Args) -> ipc_ctx::IpcResult {
    if ipc.timer.now() >= crate::trap::own_deadlines::blocked_gate() {
        return Ok(ipc_ctx::Outcome::Locked);
    }
    crate::task_tally::YIELDS.record(ipc.me.as_raw(), ipc.rec.service_id());
    Ok(ipc_ctx::Outcome::Yielded)
}

pub(super) fn sys_yield(ctx: &mut Context<'_>, _args: &Args) -> SysResult<usize> {
    crate::liveness::bump();
    // TASK-0363 P0: who yields is counted per task (`KINIT: yield top`).
    crate::task_tally::YIELDS
        .record(ctx.tasks.current_pid().as_raw(), ctx.tasks.current_service_id());
    // Honor pending IPC deadlines at every scheduling transition, not just at
    // recv/send blocks. A task that polls via `yield_()` would otherwise keep the
    // scheduler perpetually runnable, so a peer blocked on a timed recv (windowd's
    // 120Hz pacer, gpud's spin-blur re-present) is never woken at its deadline —
    // the cooperative analogue of a missed timer IRQ.
    wake_expired_blocked(ctx);
    // The hart is given up at the trap exit, once the return value is in the caller's frame
    // (`trap::pending::stage_yield`): a requeued task is another hart's to take at once.
    ctx.yield_after = true;
    Ok(0)
}

/// `SYSCALL_EXIT` (11) with no kernel lock (TASK-0330 P10): the one exit funnel — the owned
/// endpoints close, the objects and the image return, the peers wake, the hart leaves the
/// task's space, and only then the exit is published and the parent hears (RFC-0005, RFC-0075
/// 8e, RFC-0079, TASK-0333 6a). Each step works on its object's own lock; the body of both
/// entries. ADR-0105: `exit` is the PROCESS's, from whichever of its threads calls it — the
/// leader publishes `status`, the other threads go with it (`thread_exit` ends one thread).
pub(super) fn exit(ipc: &ipc_ctx::Ipc<'_>, args: &Args) -> ipc_ctx::IpcResult {
    let status = args.get(0) as i32;
    super::process_kill::exit_process_and_release(
        &mut task::TaskTable::facade(),
        ipc.router,
        &mut Scheduler::unlocked(),
        ipc.exit_tables(),
        status,
        task::ExitReason::Voluntary,
    );
    Ok(ipc_ctx::Outcome::Gone)
}

pub(super) fn sys_exit(ctx: &mut Context<'_>, args: &Args) -> SysResult<usize> {
    let out = exit(&ctx.ipc()?, args);
    ipc_ctx::locked(ctx, out)
}

/// ADR-0056: `a1` of a reaped child — low 32 bits its exit code, the high bits the exit-reason
/// wire word. Old decoders cast `a1 as i32`, so the reason is invisible to them (compatible).
fn reaped_a1(status: i32, reason: task::ExitReason) -> usize {
    ((reason.wire_bits() as usize) << 32) | (status as u32 as usize)
}

/// `SYSCALL_WAIT` (12) with no kernel lock (TASK-0330 P10): reaps a zombie child, or blocks
/// until one exits — in the two steps of ADR-0102. The wait is prepared before the scan: a
/// child whose exit is published after the scan finds the wait and wakes it, and the sleep
/// answers `Woken`. The body of both entries.
pub(super) fn wait(ipc: &ipc_ctx::Ipc<'_>, args: &Args) -> ipc_ctx::IpcResult {
    use ipc_ctx::{Outcome, Slept, Waits};
    let raw_pid = args.get(0) as i32;
    let target = if raw_pid <= 0 { None } else { Some(task::Pid::from_raw(raw_pid as u32)) };
    let mut tasks = task::TaskTable::facade();
    loop {
        ipc.prepare(BlockReason::WaitChild { target });
        match tasks.reap_child(target, ipc.spaces) {
            Ok((pid, status, reason)) => {
                ipc.abort();
                ipc.rec.frame_mut().x[11] = reaped_a1(status, reason);
                return Ok(Outcome::Done(pid.as_index()));
            }
            Err(task::WaitError::WouldBlock) => match ipc.sleep() {
                Slept::Blocked => return Ok(Outcome::Blocked(Waits::Child)),
                Slept::Woken => {}
                // A kill or a freeze of the waiter runs first; the wait re-executes.
                Slept::Order => return Ok(Outcome::Locked),
            },
            Err(err) => {
                ipc.abort();
                return Err(Error::from(err));
            }
        }
    }
}

pub(super) fn sys_wait(ctx: &mut Context<'_>, args: &Args) -> SysResult<usize> {
    let out = wait(&ctx.ipc()?, args);
    ipc_ctx::locked(ctx, out)
}

/// RFC-0081: non-blocking reap. Reaps ONE ready zombie child of the caller and
/// returns its pid (a0) + exit status (a1); returns 0 (a0) WITHOUT blocking when
/// no child is ready (`WouldBlock`) or the caller has no children. A reaped
/// child is always pid >= 1 (PID 0 is the kernel), so 0 is an unambiguous
/// "nothing reaped" sentinel. Real errors propagate. `wait` (blocking) is
/// untouched — this is a pure sibling for service reaper loops.
pub(super) fn wait_nohang(ipc: &ipc_ctx::Ipc<'_>, _args: &Args) -> ipc_ctx::IpcResult {
    let (pid, a1) = match task::TaskTable::facade().reap_child(None, ipc.spaces) {
        // ADR-0056: same a1 packing as `wait` (code low, reason high).
        Ok((pid, status, reason)) => (pid.as_index(), reaped_a1(status, reason)),
        Err(task::WaitError::WouldBlock) | Err(task::WaitError::NoChildren) => (0, 0),
        Err(err) => return Err(Error::from(err)),
    };
    ipc.rec.frame_mut().x[11] = a1;
    Ok(ipc_ctx::Outcome::Done(pid))
}

pub(super) fn sys_wait_nohang(ctx: &mut Context<'_>, args: &Args) -> SysResult<usize> {
    let out = wait_nohang(&ctx.ipc()?, args);
    ipc_ctx::locked(ctx, out)
}
