<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# ADR-0105: A process owns its capabilities, its children and its identity — a thread is not a principal

- Status: Proposed (2026-12-07, TASK-0364 P1)
- Date: 2026-12-07
- Links:
  - Tasks: `tasks/TASK-0364-*.md` (threads of a process), `tasks/TASK-0366-*.md` (the runtime on them)
  - RFCs: `docs/rfcs/RFC-0124-threads-of-a-process-one-capability-table-waiting-on-a-word-an-owner-that-borrows-a-guarded-stack-join.md`,
    `docs/rfcs/RFC-0122-compute-beside-the-frame-two-tiers-job-classes-a-worker-process-per-client-completion-as-an-event.md` (isolation by process)
  - Related ADRs: `docs/adr/0091-no-ambient-authority-over-address-spaces-a-task-maps-and-spawns-only-into-its-own-the-kernel-bounds-what-a-caller-sizes.md` (amended),
    `docs/adr/0104-*.md` (a task is its record; rank 2 the process), ADR-0082 (the parent orders the process; amended)

## Context

A thread started in its own address space (ADR-0091) gets a capability table of its own with a
copy of the parent's slot 0, sends with service id 0, and is the parent of whatever it spawns.
Three consequences: a service refuses a thread's message (identity 0); a child dies with the
worker thread that spawned it; and the idea of a "thread without capabilities" suggests a
boundary that does not exist — every thread can write the memory of every other thread of its
process and make it act for it.

## Decision

1. **One capability table per process: the leader's.** A thread reaches it through its record's
   leader word (set once at birth, read without a lock); a capability lookup takes exactly one
   process lock, the leader's. The per-thread table and the capability transfer into a thread are
   deleted.
2. **The process is the identity.** A thread's messages carry the leader's `sender_service_id`.
3. **The process is the parent.** Children, the orders over them (resume, suspend, kill), `wait`
   and the exit binding are authorised against the caller's leader.
4. **`exit` ends the process; `THREAD_EXIT` ends a thread.**
5. **Isolation of compute is a process**, never a thread (RFC-0122's worker process per client).

## Consequences

- The workpool's capability transfer, suspended start and caller-made stacks go (RFC-0124 §4).
- `nexus-ipc`'s client surface stops assuming one exchange in flight per process: a thread that
  calls a service uses a reply endpoint of its own (TASK-0366).
- Freeze and thaw mark the process's endpoints once, not per member.

## Proof

`SELFTEST: thread caps shared ok` (a receiver sees the process's service id from a non-leader
thread); `test_reject_cap_transfer_into_a_thread`, `test_reject_a_thread_of_a_dying_process_reaches_its_table`,
`test_reject_join_a_thread_of_another_process`; `process exit takes threads ok` and
`KSELFTEST: lock budgets ok at 8 harts` kept.

## Rejected

- A spawn flag choosing a shared or an own table — two mechanisms, the second without a user.
- Confined threads — no boundary inside one address space.
