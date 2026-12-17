---
schema: 1
title: "SMP and IPIs"
role: guide
subsystem: kernel
sources: [source/kernel/neuron/src/core/smp, source/kernel/neuron/src/sync, source/kernel/neuron/src/core/cpu_main.rs, source/kernel/neuron/src/core/trap/baseline.rs]
contracts: [RFC-0021, RFC-0118, RFC-0102, ADR-0052]
verified: 2026-12-17
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# SMP and IPIs

> **Purpose** — how NEURON runs on several harts: bring-up, identity, the lock model, rescheduling and TLB shootdown, and which IPIs may be dropped.
> **Owns** — `source/kernel/neuron/src/core/smp/`, `source/kernel/neuron/src/sync/`
> **Contracts** — [RFC-0021](../rfcs/RFC-0021-kernel-smp-v1-percpu-runqueues-ipi-contract.md), [RFC-0102](../rfcs/RFC-0102-smp-lock-decomposition-lock-classes-ranks-and-budgets.md), [ADR-0052](../adr/0052-per-hart-earliest-deadline-timer-and-affinity-respecting-steal.md)
> **Invariants** — a correctness IPI is never dropped. No lock is held across a context switch or past a syscall; locks are taken in ascending rank — there is no kernel lock. A hart without a task runs on the kernel's own space; a space a hart runs on is never freed.
> **Read next** — [README.md](README.md), [topology.md](topology.md), [idle.md](idle.md), [hart-spaces.md](hart-spaces.md), [../architecture/concurrency.md](../architecture/concurrency.md)

## Shape

- The harts are the device tree's (RFC-0118): [topology.md](topology.md).
- The interactive launcher boots `SMP=4`; proof lanes default to `SMP=1`; the `smp` profile and
  `just ci-os-smp` run several harts under MTTCG. With `SMP=1` everything lands on CPU 0 in the
  same order as a single-CPU scheduler.
- Every hart runs `cpu_main` (`source/kernel/neuron/src/core/cpu_main.rs`) and schedules from its
  own run queues. Secondaries park in WFI until `runtime_ready()` (after the kernel selftests and
  the init spawn).

## Bring-up

`source/kernel/neuron/src/core/smp/bringup.rs` starts secondaries one by one over SBI HSM, waits for
each to settle, re-issues the start for a hart that did not come online (bounded), and prints
the gate ([topology.md](topology.md)):

- `KINIT: cpuN online` and `KGATE: smp cpuN hart=… online= asm= stage= hsm=` per CPU;
- `KGATE: smp bringup ok mask=0x…`, or `KGATE: smp bringup DEGRADED expected=… got=…` (a lost hart
  degrades the boot loudly);
- `KSELFTEST: smp online ok harts= clusters=`;
- `KINIT: isa from hart=… base= f= d= v= …` — what the tree states the harts offer, one line per
  run of harts stating the same (`source/kernel/neuron/src/core/boot_fdt.rs`);
- `KINIT: cpuN speed (loop_us= iters= left=)` — one fixed two-instruction loop at the hart's first
  scheduling turn, compared with the stock system (`docs/board/measurements/2026-11-10-smp-baseline/hartspeed.rs`).

## CPU identity

`HartLocal` (one cache-line-aligned block per hart) holds the trap stack top, trap-prologue scratch
slots, the CPU index, a magic tag, the preemption tick counter and the staging slot for the next
context switch. `sscratch` and `tp` point at it; its field order is an ABI with
`source/kernel/neuron/src/arch/riscv/trap.S`. `cpu_current_id()` trusts `tp` when the magic matches
and otherwise falls back to the stack range, counting each fallback; selftests require the count to
stay 0.

## Locks

| primitive | use |
|---|---|
| `RankedLock` (`source/kernel/neuron/src/sync/ranked.rs`) | the kernel's one lock type: a class (`sync/lock_rank.rs`), SIE cleared before the take and restored on drop, the rank rule asked on every take, hold and wait measured; a take draws a ticket and waits by reading, so waiters take in the order they arrived, and `try_lock` / `lock_within` never join the line (RFC-0102) |
| `IrqOffGuard` (`source/kernel/neuron/src/sync/spin_irq.rs`) | a scope with the hart's interrupts masked, no lock |
| `PerCpu` (`source/kernel/neuron/src/sync/percpu.rs`) | a slot reachable only from its own CPU, IRQs masked; host-tested, not yet used by a subsystem |
| atomics | online/idle masks, resched flags, TLB mailboxes — leaf level |

There is no kernel lock (TASK-0330 P10, ADR-0104): every syscall, fault, interrupt and idle
loop takes the ranked locks of the objects it touches. Classes, order and rules:
[../architecture/concurrency.md](../architecture/concurrency.md). One hart's run queues sit
behind that hart's lock (`sched::RUN_QUEUES`; a second hart's only by try-lock); the queue
rules: `sched/run_queue.rs`. A task's frame is its scheduling record's (`sched/record.rs`):
written before its enqueue, read after its pick, by nobody between (a breach:
`KINIT: FAIL frame owner`).

Each class's hold and wait are measured (`sync/class_stats.rs`) against one table of budgets
(`sync/lock_budget.rs`); the boot-end fence judges them — `KSELFTEST: lock budgets ok|FAIL`,
with `KINIT: lock classes`, `lock takes`, `lock long hold` and `lock stall` beside it
([run-logs.md](../testing/run-logs.md)). A multi-hart QEMU lane's clock is the host's, so the
verdict is the one-hart lanes' and the board's
(`docs/board/measurements/2026-12-01-lrsc-and-lock-budgets/`).

`KINIT: ready latency class=…` states how long a runnable task waited for a hart, per QoS class
(`source/kernel/neuron/src/sched/ready_stats.rs`); a wait above one millisecond is attributed to
what the task's hart ran when the task became runnable — `late_idle` (the wake did not reach
the hart in time), `late_lower` (a lower class it did not preempt), `late_peer` (placement).
`KINIT: yield top` names the three tasks that called `yield` most (`sched/task_tally.rs`); `KINIT: wake top (window_ms= total= pid=<pid>:<sid>:<n> ×3)` names the three tasks woken most in the window, from the same tally. The
proof harness's observer prints the lines again in 10 s windows from
`SELFTEST: input window open` on (telemetry op 6).

## Rescheduling

`request_resched(cpu)` sets a per-CPU pending flag with a swap. Only the caller that flips it from
0 sends the IPI; a second request while one is outstanding is counted as skipped, because the
consumer rescans the whole queue. The S_SOFT trap consumes the flag and acks. Proof chain:
request accepted → `send_ipi` ok → S_SOFT trap → ack, plus a forced-failure counterfactual.

Where a woken task goes, the steal and the meter: [scheduler.md](scheduler.md). Work stealing
runs at most once per millisecond per CPU. Idle harts: [idle.md](idle.md).

## The space a hart runs on

A hart's `satp` names the space of the task current on it or, with no task, the kernel's own;
a space a hart runs on is never freed (`AddressSpaceError::HeldByHart`). The rule, the paths
that leave a hart without a task and the proof: [hart-spaces.md](hart-spaces.md).

## TLB shootdown

`source/kernel/neuron/src/core/smp/tlb.rs`, epoch-based and allocation-free:

1. The initiator flushes locally, bumps the global epoch and writes it into each online hart's
   mailbox (`fetch_max`, so concurrent shootdowns coalesce).
2. Harts parked in WFI are skipped (`source/kernel/neuron/src/core/smp/masks.rs`); they flush before
   their next user dispatch.
3. Responders flush fully from the S_SOFT trap and ack lock-free. An ack for a later epoch
   satisfies every earlier one.
4. The initiator waits up to 100 ms of timebase for all acks. A hart that does not ack is a lost-IPI
   kernel bug: `KPANIC: tlb shootdown ack timeout …`, never silent staleness.

`vm_unmap` initiates with nothing held. Markers: `KSELFTEST: tlb shootdown ok`,
`KSELFTEST: tlb shootdown counterfactual ok`, `KSELFTEST: tlb shootdown skipped (smp=1)`.

### One space, the harts that hold it

An unmap in one address space calls `shootdown_of(raw)` and reaches only the harts that may
hold a translation of that space; the recycling of the ASIDs keeps `shootdown_all`. No lock
is held across the wait. The set, the marker (`KSELFTEST: tlb shootdown targeted ok (`) and
the counts: [memory-locks.md](memory-locks.md#one-space-the-harts-that-hold-it).

## IPI classes

Not every IPI is equal; rate limiting must not create stale mappings.

| class | examples | rule |
|---|---|---|
| correctness — must not drop | TLB shootdown, ASID / page-table invalidation | may be merged or coalesced; under load apply backpressure (delay the caller, merge requests), never skip |
| best-effort — may throttle | resched, wake nudges | may be coalesced, rate-limited or dropped; the receiver rescans its queue on any delivered one |

What exists today: coalescing for both classes (pending flag, epoch mailbox) and the steal rate
gate. No per-task or global IPI budget is implemented; a future limiter applies to the best-effort
class only.
