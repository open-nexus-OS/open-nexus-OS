---
schema: 1
id: RFC-0124
title: "Threads of a process: one capability table, waiting on a word, an owner that borrows, a guarded stack, join"
status: draft
owners: ["@runtime", "@kernel"]
created: 2026-12-07
subsystem: kernel
tasks: [TASK-0364, TASK-0366]
depends_on: [RFC-0102, RFC-0120]
links:
  - label: ADR
    target: docs/adr/0105-a-process-owns-its-capabilities-its-children-and-its-identity-a-thread-is-not-a-principal.md
  - label: RFC
    target: "docs/rfcs/RFC-0120-time-is-a-right-a-share-derived-as-a-subset-a-reservation-admitted-per-hart-revoked-in-one-step.md (the loan a futex owner borrows)"
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# RFC-0124: Threads of a process — one capability table, waiting on a word, an owner that borrows, a guarded stack, join

## Why

A task can start threads in its own address space (ADR-0091), but a thread is half a process:

- every thread holds a capability table of its own, with a copy of the parent's slot 0
  (`task/spawn.rs` dups the bootstrap endpoint into it); the ABI's comment says the table is
  empty, the workpool's header says the same — both are wrong;
- a thread's `service_id` is never set, so a message a thread sends is stamped `0` and every
  service that checks its sender refuses it;
- there is no way to wait on a word: the workpool parks its workers in `fence_wait` and hands
  each worker its fences by capability transfer, and the service heap is guarded by a spin lock
  whose preempted holder stalls every hart that wants the heap;
- a thread's stack is made by its caller, guarded by a canary; nothing joins a thread.

The runtime that uses every hart (TASK-0366, milestone step L9.1) needs threads that share the
process's authority and identity, a lock that costs no syscall when uncontended and lends its
waiter's time right to its holder, and stacks the kernel guards.

## Scope

- **Owns:** where a thread's capabilities, identity and authority over children live; the
  syscalls `THREAD_SPAWN` (75), `THREAD_EXIT` (76), `FUTEX_WAIT` (77), `FUTEX_WAKE` (78); the
  owner loan at a wait (amends RFC-0120); a thread's register `tp`; join through `wait`.
- **Does not own:** isolation of untrusted compute (a worker process per client, RFC-0122);
  statically laid-out thread-locals (the ELF TLS segment arrives with the std target,
  TASK-0332); the library on top (TASK-0366, `nexus-sync`); shared-memory futex keys; requeue.

## Contract (normative)

### 1. A process owns its capabilities, its children and its identity

- One capability table per process: the leader's. Every thread reaches it; no thread has a table
  of its own; there is no spawn flag for a thread without capabilities (ADR-0105).
- A thread's messages carry the process's `sender_service_id` (copied from the leader at the
  thread's birth; `exec` sets the leader's before any thread exists).
- A child spawned or exec'd by any thread has the process (the leader) as its parent;
  `task_resume`, `task_suspend`, `task_kill`, `wait`, `child_exit_bind` and `cap_transfer_to` are
  authorised against the caller's leader.
- `exit` (11) from any thread ends the process. A thread ends alone through `THREAD_EXIT`.
- `SYSCALL_CAP_TRANSFER` into a thread of the caller's own process is refused (there is no table
  to transfer into).

### 2. Waiting on a word

```
FUTEX_WAIT(addr: usize, expected: u32, deadline_ns: u64, flags: u32) -> 0 | error
FUTEX_WAKE(addr: usize, n: u32) -> woken: u32
```

- The key is (the caller's address space, `addr`). No call names another space.
- `FUTEX_WAIT` returns `0` when woken; it refuses with "try again" when the word is not
  `expected`, "timed out" when the deadline passes, "bad address" for an unaligned address or one
  that is not a readable user mapping of the caller, and "owner gone" (§3). Spurious wakes are
  allowed; the library loops.
- `FUTEX_WAKE` wakes up to `n` waiters on the key and answers how many woke.
- The kernel never writes the word.
- Check-and-sleep is the two-step block of ADR-0102: prepare, register on the bucket, read the
  word with no lock held, commit — or unregister and answer "try again". A waker that changed the
  word before the registration is seen by the read; one after it finds the registration.
- An exit, a kill, a freeze and a deadline unlink the waiter (`BlockReason::Futex`).

### 3. The owner borrows its waiter's time right

- `flags` bit 0 `OWNER`: bits 0..29 of the word name the thread that will wake the caller. The
  kernel lends the waiter's time right to that thread with the loan RFC-0120 defines for a call
  (`sched::loan::lend`), with its refusals.
- (R1) The owner must be a live thread of the caller's process; otherwise the wait is refused
  with "owner gone" — no loan leaves the process, no wait on a lock nobody holds.
- (R2) A wake takes waiters that hold a reservation first, earliest deadline first, then the
  others in arrival order.
- (R3) A wake by a thread that borrows from a waiter on that word gives the loan back in the
  same step.
- Stated limit: a reserved waiter behind an owner whose own reservation is exhausted waits at
  most that owner's period.

### 4. A thread's register, stack and end

- `THREAD_SPAWN(entry, arg, stack_bytes, flags = 0) -> thread id`. The kernel takes
  `[guard page | stack]` from its own address allocator in the caller's space (a lazily committed
  object charged to the process), page-rounds `stack_bytes` and bounds it by a floor and a ceiling
  (constants), records the guard in the thread's record and starts the thread with `a0 = arg`,
  the caller's `gp`, `tp = 0`, `ra = 0`. A thread born into a frozen process is born frozen.
- `tp` is part of the thread's saved frame and its own across preemption and a move between
  harts; the kernel interprets nothing in it. The library's trampoline places the thread control
  block directly below `tp`; static thread-locals later start at `tp`.
- A write into the guard ends the process; the fault line names the thread and the service.
- `THREAD_EXIT(status)` ends the calling thread; the leader calling it ends the process.
- Join is `wait` (12) / `wait_nohang` (52): any thread of the process reaps a thread of the
  process; the reap releases the stack mapping.
- The userspace thread start through `SYSCALL_SPAWN` (7) — a caller-made stack, the slot-0 copy,
  the suspended start — is deleted with `spawn_thread` and `spawn_thread_suspended`.

### 5. Bounds

- A thread id is valid until the thread is joined. Scheduling records are not reused today
  (65 536 spawns per boot, `task/pids.rs`); a spawn past the bound is refused by name and the
  spawns since boot are printed in a `KINIT` line.
- A thread waits on at most one word; waiters are linked through their records: no allocation at
  a wait and nothing to refuse at a count. The bucket table's width is a const-asserted power of
  two.

## Invariants

- One table per process, reached only under the leader's process lock; no path holds a thread's
  process lock while taking its leader's (`test_reject_a_thread_of_a_dying_process_reaches_its_table`,
  `test_reject_cap_transfer_into_a_thread`).
- No user memory is read or faulted under a lock of rank 5 or above (the futex bucket is
  `Class::Ipc`, rank 5).
- No interleaving loses a wake (host model over random interleavings).
- One reservation, one thread running with it; a loan never leaves the process
  (`test_reject_futex_owner_outside_the_process`).
- No wake crosses address spaces (`test_reject_wake_in_a_foreign_space`).
- A thread's stack is bounded by the kernel (`test_reject_thread_stack_out_of_bounds`); join
  across processes is refused (`test_reject_join_a_thread_of_another_process`).

## Failure model

- A wait on an unmapped or unaligned word: "bad address", nothing registered
  (`test_reject_futex_on_unmapped_word`).
- A wait whose owner is not a live thread of the process: "owner gone".
- A thread's stack overflow: the process ends with the thread named.
- A process that exits while threads wait: every waiter is unlinked in the exit.

## Security

- Threat: a thread treated as a principal of its own would promise a boundary that a shared
  address space cannot keep — one thread writes another's memory. Mitigation: no per-thread
  capability set exists; compute that must be isolated runs in a worker process (RFC-0122).
- Threat: a loan to another process's thread. Mitigation: R1.
- DON'T: read the futex word under the bucket lock; let the kernel write a user word; key a wait
  by an address another process can name.

## Proof

```bash
cargo test -p nexus-sched                 # loan, wake order, no lost wake (model)
just lint-kernel
just test-os                              # SELFTEST: thread caps shared ok, futex ok, futex pi ok,
                                          # thread tls ok, thread stack guard ok, thread join ok
just test-os smp                          # KSELFTEST: lock budgets ok at 8 harts kept
```

## Alternatives considered

- Per-thread capability tables for "capless" compute workers — no boundary inside one address
  space; RFC-0122 isolates by process.
- A kernel mutex object with hand-off — convoys, the kernel writing user memory, a second concept
  beside the loan.
- Requeue — no consumer; with an owner word it is the hardest futex operation. Additive later.
- Shared-memory keys now — no consumer; the address-derived key keeps the ABI open.
- Join through an exit word the kernel clears — the kernel would write user memory; `wait`
  exists.
- TLS set up by the kernel — the thread sets its own register before any other code runs.
