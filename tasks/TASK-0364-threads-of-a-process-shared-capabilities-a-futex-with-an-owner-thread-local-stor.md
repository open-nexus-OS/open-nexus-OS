---
schema: 1
id: TASK-0364
title: "Threads of a process: shared capabilities, a futex with an owner, thread-local storage, guarded stacks and join"
status: in_progress
owner: ["@kernel-team", "@runtime"]
created: 2026-11-10
updated: 2026-12-07
subsystem: kernel
kind: service
novelty: first
estimate: 3
started: 2026-12-07
dates_source: recorded
goal:
  metric: "threads of one process that share its capabilities and identity; syscalls a contended lock needs; a lock's holder running on its waiter's time right"
  baseline: "a thread holds its own table with a copy of slot 0 and sends as service id 0; no futex, no join, caller-made stacks with a canary; the workpool parks in fence_wait"
  target: "one table per process, the process's service id on every thread's message; FUTEX_WAIT/WAKE with the owner loan; kernel-guarded stacks, join through wait; the workpool and the heap on it"
  instrument: "SELFTEST: thread caps shared ok, futex ok, futex pi ok, thread tls ok, thread stack guard ok, thread join ok; KINIT: time rights lent="
consumer: TASK-0366/P1
implements: [RFC-0124]
phases:
  - id: P1
    story: "the contract: a process owns its capabilities, its children and its identity; a thread is not a principal — no thread without the table; waiting on a word, the owner's loan, the guarded stack and join, with their refusals"
    state: done
    gate: "RFC-0124 and ADR-0105 seeded with three lenses; every test_reject below named in RFC-0124"
    started: 2026-12-07
    done: 2026-12-07
    evidence: docs/rfcs/RFC-0124-threads-of-a-process-one-capability-table-waiting-on-a-word-an-owner-that-borrows-a-guarded-stack-join.md
  - id: P2
    story: "a process's threads use its one capability table under its one identity, and authority over children is the process's"
    state: planned
    gate: "SELFTEST: thread caps shared ok (the receiver sees the process's service id from a non-leader thread); test_reject_cap_transfer_into_a_thread, test_reject_a_thread_of_a_dying_process_reaches_its_table, test_reject_join_a_thread_of_another_process; process exit takes threads ok and KSELFTEST: lock budgets ok at 8 harts kept"
  - id: P3
    story: "a thread waits on a word and is woken through it, with a deadline, and the owner of a contended lock borrows its waiter's time right (no requeue)"
    state: planned
    gate: "host model: wake order R2, loan rules R1/R3, no lost wake over random interleavings; SELFTEST: futex ok (wait, wake n, timeout), futex pi ok; test_reject_futex_on_unmapped_word, test_reject_wake_in_a_foreign_space, test_reject_futex_owner_outside_the_process"
  - id: P4
    story: "a thread has a register of its own, a stack with a guard page from the kernel's address allocator, and its end is awaited with wait"
    state: planned
    gate: "SELFTEST: thread tls ok (distinct tp kept across yields and harts), thread stack guard ok (the fault line names the thread, the process ends), thread join ok; test_reject_thread_stack_out_of_bounds; retired-name gate for spawn_thread"
---

<!-- `nx ledger new task` copies everything below this line; the frontmatter above shows the
     planning fields (RFC-0115). Write state with `nx ledger`, never by hand. -->

## The ask

The operator, 2026-12-07: "schau dass L lane fertig wird" — lane L (milestone `hardware-network`)
closed with the end-state architecture, times best effort. Step L7's last piece: threads that are
part of their process, so the runtime (TASK-0366) can use every hart.

## Measured before the cut

Read in the code (architect, `build/agents/arch-lane-l-finish-2026-12-07.md`): a thread gets a
table of its own with a copy of the parent's slot 0 (`task/spawn.rs:197-212`); its `service_id` is
never set, so it sends as 0 (`set_service_id` only from `syscall/api/exec.rs:491`); no futex, TLS
or join syscall exists (the highest number in use is 74); the workpool parks in `fence_wait` and
moves its fences into each worker; scheduling records are never reused (65 536 spawns per boot).

## Three lenses

- **Scope** — in: `sched/record/*`, `task/{spawn,process,exit,reap,transfer}.rs`, a `futex`
  module, `sched/loan.rs` callers, the authority checks in `syscall/api`, `nexus-abi`'s task
  syscalls, the workpool's and three selftest probes' thread start · out: per-thread capability
  sets (none), requeue, shared-memory keys, robust lists, record reuse (asked, not minted).
- **Invariant** — one table per process, reached only under the leader's process lock; no user
  memory read under a rank ≥ 5 lock; no lost wake; no loan leaves the process; no wake crosses
  spaces (`test_reject_*` in RFC-0124 "Invariants").
- **Contract** — RFC-0124 (seeded), ADR-0105 (seeded), RFC-0120 amendment (the owner loan).

## Not doing here

- Record reuse past 65 536 spawns per boot — the bound is printed and refused by name; whether to
  build reuse is the operator's decision (no task).
- Requeue and shared-memory futex keys — no consumer; additive later.
- Static thread-locals (the ELF TLS segment) — with the std target (TASK-0332).

## Definition of Done

- Every phase `done` with its evidence; the goal's target reached on the instrument.
- Host tests, the QEMU lanes and the board cycle the phases name are green.
- Security-relevant work has its `test_reject_*` and hardening markers
  (`docs/standards/SECURITY_STANDARDS.md`).
- Docs swept: CHANGELOG, affected docs, the RFC's status; `active_days` and, when the estimate
  missed, a `variance_note`.
