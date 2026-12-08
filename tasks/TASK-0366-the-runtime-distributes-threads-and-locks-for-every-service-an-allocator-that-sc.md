---
schema: 1
id: TASK-0366
title: "The runtime distributes: threads and locks for every service, an allocator that scales and frees, the workpool sized by the topology"
status: draft
owner: ["@runtime"]
created: 2026-11-10
updated: 2026-12-07
subsystem: app-platform
kind: service
novelty: variant
estimate: 3
goal:
  metric: "syscalls of an uncontended lock; allocation throughput of 8 threads against 1; workpool speed-up at 8 harts; hangs on the board stress"
  baseline: "the heap behind one spin lock (nexus-service-entry), every allocation through its central lists; the workpool parks in fence_wait with fences moved into each worker; a thread calling a service shares the process's one reply inbox"
  target: "0 syscalls uncontended; alloc 8 threads >= 6x and workpool >= 6x at 8 harts (best effort); 0 hangs, the heap steady"
  instrument: "SELFTEST: thread lib ok, heap steady ok, workpool determinism ok; the alloc and workpool scale lines"
consumer: TASK-0367/P2
implements: [RFC-0124]
phases:
  - id: P1
    story: "a service spawns a thread, locks a mutex and waits on a condition like any Rust program; an uncontended lock costs no syscall; a thread that calls a service has a reply endpoint of its own"
    state: planned
    gate: "host: one API suite over host threads; SELFTEST: thread lib ok; uncontended lock/unlock syscalls counted 0; test_reject_two_threads_share_a_reply_inbox"
  - id: P2
    story: "allocation scales with threads: per-thread caches by size class over the service heap, the heap's lock is the mutex, the frame arena's scope belongs to the thread that opened it"
    state: planned
    gate: "host model + miri: a block is in exactly one place; test_reject_double_free_across_threads, test_reject_arena_placement_from_another_thread; SELFTEST: heap steady ok; alloc and memset soaks green; alloc scale 8 threads >= 6x of 1 (best effort)"
  - id: P3
    story: "the workpool's workers are kernel-stacked threads that wait on a job word and are as many as the topology offers; the fence path, the capability transfer and the canary are deleted"
    state: planned
    gate: "host equality matrix workers 1..8; SELFTEST: workpool determinism ok; retired-name gate: fence_ in nexus-workpool, spawn_thread; no hang, no poisoned pool on the board stress; workpool scale >= 6x at 8 harts (best effort)"
---

<!-- `nx ledger new task` copies everything below this line; the frontmatter above shows the
     planning fields (RFC-0115). Write state with `nx ledger`, never by hand. -->

## The ask

The operator, 2026-12-07: "schau dass L lane fertig wird" — step L9.1: the runtime and app-host
use every hart, unseen by the DSL, on the threads of TASK-0364.

## Measured before the cut

Read in the code (architect, `build/agents/arch-lane-l-finish-2026-12-07.md` §3): the service heap
is `nexus-service-entry` (one `SpinLock<Bump>`, size-class free lists, frame-arena generations) and
frees since TASK-0333 6b-3 — `nexus-alloc` is a 46-line test allocator, not the heap; `MAX_WORKERS`
is gone (`pool.rs:41` `SLOTS = CpuSet::BITS`); the workpool parks in `fence_wait` with its fences
moved into each worker; `nexus-ipc`'s client assumes one exchange in flight per process
(`exchange.rs:33-37`); the frame arena's open scope is global (`lib.rs:281-292`).

## Three lenses

- **Scope** — in: `nexus-sync` (`Mutex`, `Condvar`, `Once`, `thread`), the thread control block in
  `nexus-abi`, per-thread magazines in `nexus-service-entry`, a per-thread reply endpoint in
  `nexus-ipc`, the workpool on two words · out: workers binding reservations (a reservation fixes
  a hart), the group budget (RFC-0120's open question).
- **Invariant** — a block is in exactly one place (handed out, one magazine, a central list); a
  free of a set bit is refused; two threads never share a reply inbox; the workpool's result is
  equal for 1..8 workers (`test_reject_double_free_across_threads`,
  `test_reject_arena_placement_from_another_thread`, `test_reject_two_threads_share_a_reply_inbox`).
- **Contract** — RFC-0124 (the futex and threads it stands on), RFC-0122 (the two tiers).

## Not doing here

- "Runs inside its caller's time right" — RFC-0120's open group-budget question, unbuilt and not
  measured as a need; workers run in the fair class, placed by load.
- `SpinLock` users that must stay (named when found).

## Definition of Done

- Every phase `done` with its evidence; the goal's target reached on the instrument.
- Host tests, the QEMU lanes and the board cycle the phases name are green.
- Security-relevant work has its `test_reject_*` and hardening markers
  (`docs/standards/SECURITY_STANDARDS.md`).
- Docs swept: CHANGELOG, affected docs, the RFC's status; `active_days` and, when the estimate
  missed, a `variance_note`.
