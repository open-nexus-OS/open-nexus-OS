<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# ADR-0104: A task is its record, the process lock is the lifecycle's gate — one syscall entry and no kernel lock

- Status: Proposed (2026-12-05, TASK-0330 P10; proven on the QEMU lanes, the board cycle is owed)
- Date: 2026-12-05
- Links:
  - Tasks: `tasks/TASK-0330-smp-v3-eight-harts-fdt-topology-bkl-decomposition-per-asid-shootdown.md` (P10)
  - RFCs: `docs/rfcs/RFC-0102-smp-lock-decomposition-lock-classes-ranks-and-budgets.md` (rank 2 the process, "The end"), `docs/rfcs/RFC-0111-process-lifecycle-freeze-thaw-kill-the-parent-orders-the-process.md` (the orders)
  - Related ADRs: `docs/adr/0102-a-thread-blocks-in-two-steps-and-a-waker-never-waits-ipc-leaves-the-kernel-lock.md` (the two-step block), `docs/adr/0100-a-queued-task-is-the-hart-s-that-takes-it-the-dispatch-takes-no-kernel-lock.md` (the dispatch), `docs/adr/0082-a-process-is-its-address-space-the-parent-orders-it-whole-freeze-thaw-kill-and-a-frozen-receiver-refuses-the-park.md` (the orders), `docs/adr/0103-a-fault-holds-its-own-address-space-and-nothing-else-a-shootdown-reaches-the-harts-that-hold-the-space.md` (memory), `docs/adr/0049-bkl-lockclass-and-softrt-cpu-placement.md` (the lock this ends)

## Context

After ADR-0100, ADR-0102 and ADR-0103 the kernel lock guarded one thing: the task table.
Whatever borrowed it — a process's exit, a spawn, `wait`, an order (kill, freeze, thaw), the
pressure delivery, and every syscall that had no body of its own — took the lock for the whole
borrow, and so did the syscall entry on the way to each of the 41 handlers without a body. On
the board the lock was held 34 % of a loaded ten-second window and the longest wait behind it
was 10.7 ms (RFC-0102 "Why"). The lock could not be deleted while one table was the only way to
a task.

## Decision

1. **A task is its record.** A task's state lives in its scheduling record (`sched/record.rs`,
   one per pid, at a fixed address for the life of the kernel) — the frame, the thread's state
   behind the thread lock, the process's behind the process lock. The task table is a stateless
   facade over the records (`TaskTable::facade()`), as the scheduler already was over the
   per-hart queues (`Scheduler::unlocked()`). A trap reaches the task its hart runs through
   `sched::runs_here()` and that record; no path looks a task up under a lock it shares with
   every other task.
2. **A pid names one task for the life of the kernel.** Pids come from one registry
   (`task/pids.rs`); a child's pid is above its parent's and its leader's. A reaped task's record
   is its tombstone. Two process locks are taken in ascending pid — parent before child, leader
   before thread: one rule.
3. **The process lock is the lifecycle's gate** (`task/life.rs`, pure and host-tested;
   `sched/record/process.rs`). A process is claimed for its exit once (`Live → Exiting`), in a
   hold of its process lock, before anything of it is torn down. Whatever is given to a process
   from outside — a capability, a thread, a child, an endpoint made for it — is given in a hold
   that reads `Live`, or is given, checked again and taken back. The claim takes the capability
   table, the bound endpoint and the image's blocks out of the hold; nothing is dropped, logged
   or called under a process lock.
4. **An order is a bit, set by one atomic instruction.** A kill left in the order word is never
   lost and never downgraded by a freeze. An order is run by the hart that runs the task, at the
   task's next entry into the kernel (syscall, fault, timer tick, IPI), on the task's own record:
   a kill is the exit funnel, a freeze one hold of the thread's lock. A hart never dispatches a
   task whose order is pending.
5. **`wait` and the page-in park block in ADR-0102's two steps.** `prepare_block`, look (a
   zombie child; the pager's answer), then `commit_block` or `abort_block`. A child's exit wakes
   a parent that is preparing or blocked.
6. **One syscall entry** (`core/trap/ipc_entry.rs` `serve`). Every `ecall` from user mode: the
   pending order first; the caller's frame into its record; the syscall's body where it has one
   (`ipc_ctx::body`), the syscall table otherwise or when the body asks for its handler — both
   on the ranked locks of the objects they touch. The entry ends in one of three ways: the value
   returns (the caller may be preempted on the way out), the hart leaves for its scheduling loop
   (the caller blocked or is gone), or the frame is left as it was and the caller executes its
   `ecall` again (an order or a page-in came between). No ranked lock is held past the entry
   (`ranked::holds_none()`, asserted). User mode is entered from the scheduling loop only, so a
   user trap on a hart that runs no task is a kernel defect and is named
   (`KINIT: FAIL syscall outside a task`).
7. **There is no kernel lock.** `KERNEL_LOCK`, `KernelGuard`, the right of way for CPU 0, the
   phased trampoline and the lock's budgets, markers and statistics are deleted. Every lock of
   the kernel is a `RankedLock` of one of RFC-0102's nine classes; the lock classes' verdict
   (`KSELFTEST: lock budgets`) is the kernel's one lock verdict.
8. **A handle is not an identity.** An address-space handle is a slot index and a slot is used
   again; a pid never is. A path that names a process's space across holds (a squeeze, a swap
   export) asks in every hold whether the space is still that pid's (`AddressSpace::owned_by`).

Out of scope: a per-object lock for memory objects (the board measured a 41 µs longest wait at
eight harts on the one table lock — under the 200 µs that would ask for the split), and the
handlers' signatures (they keep `Context`).

## Consequences

- **Positive**: no kernel path waits for a hart that works on another process; a syscall's cost
  is its objects' locks. The lifecycle's rule is pure code with every interleaving of two and
  three flows tested on the host. One entry to read instead of four ways through.
- **Negative / accepted cost**: a syscall that finds an order or a page to bring back executes
  again, so a handler must leave nothing half done before it answers `Reschedule`. The kernel
  selftests that call handlers before the scheduling loop runs keep a small pre-loop path
  (`ipc_ctx::locked`: pick the next, or wake the caller itself).
- **Follow-ups, done 2026-12-05**: three holds of a space ran past its budget on one hart
  (exec 235 µs, `vm_map` 116 µs, a squeeze step 115 µs). A mapping is now written in steps
  (`vm_ops::map_runs`: the region recorded unsettled, 128 leaves a hold), a squeeze copies a
  page out under the space and runs its codec with nothing held, and a swap export holds the
  space to find and copy a record, never across the cipher. The one-hart verdict is green
  (space 74 µs of 100) and its allow-list entry is gone; the retired names are in the gate
  (`scripts/check-retired-names.sh`).
- On the board (2026-12-06, three cycles): a usage read copies its regions out of the space's
  hold, the timer delivery pops and sends one timer a hold, no console line is printed inside
  an enqueue — and the boot-fence verdict is green at 8 harts (`board--2026-12-06T19-01-34`).

## Proof

| claim | proof |
|---|---|
| one claim per life; no gift, thread or child after it; a kill never downgraded | `task/life_tests.rs` (host): `test_reject_gift_to_an_exiting_process`, `test_reject_second_claim_of_one_exit`, `test_reject_thread_joining_a_dying_process`, `test_reject_a_freeze_that_downgrades_a_kill`, the interleavings |
| a pid is handed out once, a child's above its parent's | `task/pids.rs` (host): `test_reject_a_pid_handed_out_twice`, `test_reject_a_spare_pid_below_its_parent` |
| an endpoint is not made for a dead child | `KSELFTEST: process ctl ok (… for_dead=1)` |
| an exit under load frees everything and wakes its parent | `SELFTEST: exit storm ok`, `KSELFTEST: task exit releases ok`, `KSELFTEST: process exit takes threads ok` |
| no lock past a syscall, none against the order | the rank-check lanes (`just ci-os-smp8`, the two-hart lane with `lock_rank_check`) |
| a thread parked on a swapped page comes back | `SELFTEST: swap ok` |
| the locks' cost | `KSELFTEST: lock budgets` on the one-hart lanes and the board |

## Alternatives considered

- **Keep the task table and give it a ranked lock.** Rejected: every path would still meet at
  one lock, with a new name; the board's wait was behind exactly that meeting.
- **Reuse pids, guard with a generation.** Rejected: 65 536 pids per boot are enough for a
  device's uptime today, a pid that never comes back needs no generation in every reference,
  and the ascending-pid lock order would not survive reuse.
- **Keep the phased trampoline for the syscalls without a body.** Rejected: it existed to drop
  a lock the handlers no longer take.
