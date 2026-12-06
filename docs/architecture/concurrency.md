---
schema: 1
title: "Concurrency model"
role: guide
subsystem: kernel
sources: [source/kernel/neuron/src/sync, source/kernel/neuron/src/core/trap/ipc_entry.rs, source/kernel/neuron/src/core/trap/budgets.rs, source/kernel/neuron/src/core/smp, source/libs/nexus-sync]
contracts: [RFC-0021, RFC-0102, ADR-0102, ADR-0104]
verified: 2026-12-06
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# Concurrency model

> **Purpose** — how the kernel shares state across harts, the rules every change must keep, and the anti-patterns that have cost real boots.
> **Owns** — `source/kernel/neuron/src/sync/`
> **Contracts** — [RFC-0021](../rfcs/RFC-0021-kernel-smp-v1-percpu-runqueues-ipi-contract.md), [RFC-0102](../rfcs/RFC-0102-smp-lock-decomposition-lock-classes-ranks-and-budgets.md), [ADR-0102](../adr/0102-a-thread-blocks-in-two-steps-and-a-waker-never-waits-ipc-leaves-the-kernel-lock.md); history: [ADR-0049](../adr/0049-bkl-lockclass-and-softrt-cpu-placement.md)
> **Invariants** — there is no kernel lock; locks are taken in ascending rank and none is held past a syscall; no guard across a context switch; every wait ends in a decision on a path the missing signal cannot starve.
> **Read next** — [../kernel/smp.md](../kernel/smp.md), [../standards/RUST_STANDARDS.md](../standards/RUST_STANDARDS.md)

## The model in one paragraph

The kernel has **no global lock** (ADR-0104). Shared state belongs to one of nine lock classes
with one rank order (RFC-0102, `sync/lock_rank.rs`). Every lock is a `RankedLock`
(`sync/ranked.rs`): it masks the hart's interrupts for the hold, asks the rank rule on every
take and measures its hold and wait. A task is its record (`sched/record.rs`): a trap reaches
the task it serves through the record its hart runs. Each class has a budget
(`sync/lock_budget.rs`), judged at the boot-end fence (`KSELFTEST: lock budgets ok`;
[../kernel/smp.md](../kernel/smp.md)).

## Ownership

- Kernel subsystems are `!Send`/`!Sync` by assertion (`static_assertions::assert_not_impl_any!`):
  `Scheduler`, `TaskTable`, `Router`, `CapTable`, `AddressSpaceManager`, `AddressSpace`,
  `PageTable`. Moving one across harts is a compile error, not a convention.
- The kernel's objects (router, spaces, timers, waitsets, fences) are installed once at boot
  (`core/trap/ipc_entry.rs`) and reached by shared reference; `TaskTable::facade()` and
  `Scheduler::unlocked()` are stateless handles — the state is in the records and the queues.
- Hart-local state (`HartLocal`, `source/kernel/neuron/src/core/smp/mod.rs`) is written only by its
  own hart, or by the boot hart strictly before that hart starts.
- Newtypes carry identity and construction authority (`source/kernel/neuron/src/types.rs`):
  `Pid` from `TaskTable`, `Asid` from `AddressSpaceManager`, `AsHandle` from the kernel only,
  `HartId` vs `CpuId` kept apart.

## Lock hierarchy (normative)

| rank | class | guards | hold / wait (µs) |
|---|---|---|---|
| 1 | registry | a table from an id to its object | 150 / 200 |
| 2 | process | capability table, thread list, lifecycle | 50 / 200 |
| 3 | space | an address space's regions and page-table edits | 100 / 200 |
| 4 | object | a memory object's pages, commit state, seals | 100 / 200 |
| 5 | IPC | an endpoint, a waitset, a fence, a timer | 200 / 200 |
| 6 | thread | run state, block reason, wait links | 150 / 200 |
| 7 | run queue | one hart's queues and its current task | 50 / 200 |
| 8 | leaf | a frame magazine, a device line, small counts | 25 / 50 |
| 9 | console | ring, serial line, half lines | 100 / 200 |

Rules:

- Ascending rank; two of one class in the class's order (IPC objects by address, processes
  by pid, a second run queue by try-lock).
- SIE is cleared before a take. A waiter reads before it takes; hot words own a cache line
  (`sync/cache_line.rs`, `just cache-lines`).
- No lock past a syscall (`ranked::holds_none()`) or across a context switch: a blocking call
  prepares, looks, then commits under the thread's lock (ADR-0102).
- A shootdown waits with nothing held; a hart spinning for a lock answers them.

## Atomic orderings

| ordering | use |
|---|---|
| `Relaxed` | counters and statistics |
| `Acquire` / `Release` | flags that publish data (online mask, resched pending, mailbox epochs) |
| `AcqRel` swap / `fetch_max` | claim-or-coalesce (one IPI per outstanding resched, shootdown epochs) |
| `SeqCst` | only with a written reason |

Every `unsafe impl Send/Sync` carries a `SAFETY` comment naming the invariant and what enforces it.

## Userspace

Services are no_std processes; shared-memory locking is the exception. `source/libs/nexus-sync/`
provides a plain `SpinLock` (Acquire/Release, non-reentrant). Cross-process data moves by IPC and
VMOs, not shared mutable state. `parking_lot` is forbidden in the OS graph (RFC-0009).

## Anti-patterns

### 1. Unsynchronized global state

`static mut` written from more than one hart is a data race. Use an atomic or a `RankedLock` of
the class the state belongs to.

### 2. Unbounded queues

Every kernel queue has a capacity and a deterministic reject on saturation (scheduler QoS queues,
IPC budgets). Growth or unbounded retry is a DoS vector.

### 3. The wrong lock in trap context

A lock that does not mask interrupts, taken on a path a trap can reach, deadlocks the hart the
first time the trap lands while it is held.

### 4. O(tasks) on a per-transition path

Work that is cheap per call becomes the machine's ceiling when it runs on every scheduling
transition — under a global lock then, on every hart's own time now. The deadline walk (`syscall::api::expire_deadlines`; its decision
`task/deadline_rule.rs`, host-tested; proof `SELFTEST: wait deadline ok`) once held the then kernel lock for
seconds per 10 s. The fix: an O(1) gate (`trap::own_deadlines::blocked_gate`, lowered when a task
blocks, recomputed by each walk) read without a lock. Publish such a bound
([idle](../kernel/idle.md)) — as two words when the party that lowers it and the walk that sets
it share no lock (`sync/noted_bound.rs`).

### 5. A deadline on the path it bounds

The most expensive bug class in the boot path is not a missing timeout but a timeout that cannot
run in the case it exists for:

```rust
// BAD: the reveal is bounded... inside the present handler.
fn on_present(&mut self) {
    let elapsed = now() - self.first_content_ns;
    if self.plane0 && (self.cursor_ready || elapsed > FALLBACK) { self.reveal(); }
}
// If the peer stops presenting (it lost the ack that returns its credits),
// this never runs again: no present, no cap.

// BAD: a credit that is promised but never expires.
if self.frames_in_flight >= MAX_IN_FLIGHT { return false; } // forever, if an ack is lost
```

Two normative rules:

1. **Every wait terminates in a decision** — ready or explicitly degraded, never "still waiting".
   A credit is a lease: when it expires, proceed loudly rather than freeze. A one-shot precondition
   (attach, cursor upload, content rect) is state to re-drive, not an event to hope for.
2. **The deadline is evaluated on a path the bounded thing cannot starve** — a timer, a pacer or a
   supervisor, never the handler the missing signal suppresses.

Observed instances, all the same shape: windowd waiting for an attach that had already been
consumed; app-host waiting for a content rect and then inventing a desktop size; gpud holding the
splash because its bounded reveal sat inside the present path while windowd had stopped presenting
on lost credits.

## How it is tested

| layer | proof |
|---|---|
| compile time | `assert_not_impl_any!` / `assert_impl_all!` on the types above |
| host | `just test-kernel` — `PerCpu`, `RankedLock`, the rank rule, the budgets' verdict and the pure SMP logic |
| QEMU | `KSELFTEST: kernel lock contention bounded ok` (lock ping: exact count across harts), `KSELFTEST: smp online ok`, `KSELFTEST: tlb shootdown ok`, `KSELFTEST: lock budgets ok (…)` (judged on the one-hart lanes and the board); lanes `just test-os smp`, `just ci-os-smp` and `just ci-os-smp8` (the rank check at eight harts) |
