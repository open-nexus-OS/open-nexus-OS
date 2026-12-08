---
schema: 1
id: RFC-0124
title: "Threads of a process: one capability table, waiting on a word, an owner that borrows, a guarded stack, join"
status: done
owners: ["@runtime", "@kernel"]
created: 2026-12-07
updated: 2026-12-08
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
- `SYSCALL_CAP_TRANSFER` and `cap_transfer_to` into a thread are refused (`EPERM`), from the
  thread's own process and from that process's parent: there is no table to transfer into, and a
  transfer names the process.
- What a thread creates is the process's: an endpoint, a timer, a waitset, a fence and the
  memory pressure sink are owned by the leader's pid. A thread's end frees none of them; the
  process's end frees all.
- A receiver reads the process's pid as the sender of a frame (`MsgHeader.dst` on receive),
  whichever thread sent. `getpid` names the calling thread.
- `task_suspend`, `task_kill` and `task_squeeze` name a child process; a thread of the caller's
  own process is `ESRCH`. Until §4's `THREAD_SPAWN` starts a thread running, `task_resume` still
  starts a suspended thread of the caller's own process.
- `wait` and `wait_nohang` are the join: any thread of a process reaps a thread or a child of
  that process; a thread of another process is `ESRCH`, the caller itself `EINVAL`.
- Between the claim of a process's exit and its funnel the process has a table without a slot,
  which never grows: a thread still running finds no capability and leaves none.

### 2. Waiting on a word

```
FUTEX_WAIT (77)(addr: usize, expected: u32, deadline_ns: u64, flags: usize) -> 0 | error
FUTEX_WAKE (78)(addr: usize, n: usize) -> woken: usize
```

- The key is (the caller's address space, `addr`). No call names another space.
- `addr` is a 32-bit word of the caller's user memory: not null, aligned to 4, below the user
  half's top. `deadline_ns` is absolute on the clock of `nsec`; 0 is no deadline.
- `FUTEX_WAIT` returns `0` when woken. It refuses with `EAGAIN` when the word is not `expected`,
  `ETIMEDOUT` when the deadline passes (at once for one that has passed), `EFAULT` for a word
  that is no aligned, readable user word of the caller, `EINVAL` for a flag bit no kernel
  defines, and `ESRCH` for an owner word that names no owner (§3). Spurious wakes are allowed;
  the library looks at its condition again.
- `FUTEX_WAKE` wakes up to `n` waiters on the key and answers how many woke. A user changes the
  word first and wakes after.
- The kernel never writes the word.
- Check-and-sleep is the two-step block of ADR-0102: prepare, link among the bucket's waiters,
  read the word with no lock held, sleep — or take the link back and answer `EAGAIN`. A waker
  that changed the word before the link is seen by the read; one after it finds the link. A
  page of the word that is not ready is committed with no waiter linked, and the wait begins
  again.
- **A wake's answer is a mark in the waiter, not the word.** A blocked call re-executes when
  its thread runs again, and the word may hold `expected` once more by then (a lock taken by a
  third thread): the hold that takes a waiter for a wake marks it woken, and the waiter's call
  — on every way out of the wait — takes the mark once and answers `0`. A wake is counted for
  exactly the waiters it marked.
- An exit, a kill, a freeze and a deadline unlink the waiter (`BlockReason::Futex`).
- The waiters of a word are linked through a node in each thread's scheduling record, in one of
  64 buckets, each behind its own lock (class `ipc`, rank 5). A wake takes its waiters a batch
  of 16 a hold and makes them runnable with no lock held.

### 3. The owner borrows its waiter's time right

- `flags` bit 0 `OWNER`: bits 0..29 of the word name the thread that will wake the caller; the
  bits above are the lock's own. The kernel lends the waiter's time right to that thread with
  the loan RFC-0120 defines for a call (`sched::loan`), with its refusals: a waiter that runs
  with no reservation lends none, an owner that holds one of its own or may not run on the
  reservation's hart borrows none — the wait is taken all the same.
- The loan takes effect at once: an owner that is queued when its waiter links is re-stamped
  where it waits and runs by the waiter's deadline and budget from its next pick.
- (R1) The owner must be another live thread of the caller's process; an owner word that names
  nobody, the caller itself, a thread of another process or a thread that has ended is refused
  with `ESRCH` — no loan leaves the process, no wait on a lock nobody holds.
- (R2) A wake takes waiters that wait with a time right first, earliest deadline first, then
  the others in arrival order.
- (R3) A wake by a thread that borrows from a waiter still on that word gives the loan back in
  the same step; a waiter the wake takes has its right back by its wake.
- A waiter that lent reads its word once more before it sleeps: an owner that let go between
  the first read and the loan had its R3 look before the loan existed, and it changed the word
  before it woke — the second read sees that, the loan is taken back and the wait answers
  `EAGAIN`.
- Every way out of a wait takes back what the waiter lent.
- Stated limit: a reserved waiter behind an owner whose own reservation is exhausted waits at
  most that owner's period.

### 4. A thread's register, stack and end

- `THREAD_SPAWN(entry, arg0, arg1, stack_bytes, flags = 0) -> thread id` (75). The kernel takes
  `[guard page | stack]` as ONE region from its own address allocator in the caller's space (a
  lazily committed object charged to the process), page-rounds `stack_bytes` and bounds it:
  16 KiB to 8 MiB, refused outside with "invalid argument" — never clamped, so a caller that
  asked for more than it gets does not find out by overflowing. The thread starts at `entry`
  with `a0 = arg0`, `a1 = arg1`, the caller's `gp`, `tp = 0`, `ra = 0` and `sp` at the stack's
  top, and it runs at once: there is no suspended start. Two argument words, so the library's
  trampoline receives the function and its argument in registers and no start record lies in
  memory a thread could race. A thread born into a frozen process is born frozen. No flag is
  defined; a set bit is refused, not ignored. The kernel's own task starts no thread.
- The stack region is the kernel's: `vm_unmap` refuses it, and its lowest page — the guard —
  is recorded and never committed. A touch of the guard is a violation, not a fill, whether it
  is the thread's own store or a syscall's copy on its behalf ("bad address").
- `tp` is part of the thread's saved frame and its own across preemption and a move between
  harts; the kernel interprets nothing in it. What a runtime keeps there (a thread control block
  below `tp`, static thread-locals from `tp`) is the library's. Since TASK-0366 the library
  points `tp` at a thread control block on the thread's own stack — its id, its reply channel,
  its heap magazines (`docs/services/runtime.md`); a program does not write `tp`.
- A fault of any thread ends the PROCESS, and so does `exit` (11) from any thread: the process
  ends with that thread's status or fault, the fault line names the thread
  (`[USER-PF] … pid=`, `guard=STACK` for a store into its guard). A thread that ends alone calls
  `THREAD_EXIT(status)` (76); the leader calling it ends the process.
- Join is `wait` (12) / `wait_nohang` (52) with the thread's id: any thread of the process
  reaps a thread of the process and reads its status; the reap gives the stack region back. A
  thread's end is announced on the process's child-exit endpoint like a child's, and a
  `wait_nohang` over "any child" reaps a thread too — a process that sweeps joins its threads
  by id.
- Retired with this: `spawn` (7) into a space named by raw handle on a caller-made stack with
  its suspended start, `spawn_last_error` (29) and `as_self` (49); `spawn_thread` and
  `spawn_thread_suspended` in the library, and the workpool's stack canary — the guard page is
  the bound.

### 5. Bounds

- A thread id is valid until the thread is joined. Scheduling records are not reused today
  (65 536 spawns per boot, `task/pids.rs`); a spawn past the bound is refused ("out of memory")
  and the kernel says so once: `KINIT: task records spent (spawns=65536)`.
- A thread waits on at most one word; waiters are linked through their records: no allocation at
  a wait and nothing to refuse at a count. The bucket table's width is a const-asserted power of
  two.

## Invariants

- One table per process, reached only under the leader's process lock; no path holds a thread's
  process lock while taking its leader's (`test_reject_a_thread_of_a_dying_process_reaches_its_table`,
  `test_reject_cap_transfer_into_a_thread`).
- No user memory is read or faulted under a lock of rank 5 or above (the futex bucket is
  `Class::Ipc`, rank 5).
- No interleaving loses a wake (host model: every interleaving of one waiter and one waker,
  seeded interleavings of five waiters and two wakers).
- One reservation, one thread running with it; a loan never leaves the process
  (`test_reject_futex_owner_outside_the_process`).
- No wake crosses address spaces (`test_reject_wake_in_a_foreign_space`).
- A thread's stack is bounded by the kernel (`test_reject_thread_stack_out_of_bounds`); join
  across processes is refused (`test_reject_join_a_thread_of_another_process`).

## Failure model

- A wait on an unmapped or unaligned word: `EFAULT`, no waiter left linked
  (`test_reject_futex_on_unmapped_word`, through the syscall: `SELFTEST: futex refusals ok`).
- A wait whose owner is not another live thread of the process: `ESRCH`.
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
just test-kernel                          # futex: wake order, keys, the owner rule, no lost wake over
                                          # every interleaving of a waiter and a waker (model)
just lint-kernel
just test-os                              # SELFTEST: thread caps shared ok, futex ok, futex refusals
                                          # ok, futex owner ok, KSELFTEST: futex pi ok (the loan),
                                          # thread tls ok, thread join ok, thread stack bounds ok,
                                          # thread stack guard ok, thread exit ends process ok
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
