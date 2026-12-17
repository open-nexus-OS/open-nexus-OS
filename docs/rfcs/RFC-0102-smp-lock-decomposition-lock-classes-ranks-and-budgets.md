---
schema: 1
id: RFC-0102
title: "SMP lock decomposition: no global kernel lock — lock classes, one rank order, a budget per class"
status: draft
owners: ["@kernel-team"]
created: 2026-11-10
subsystem: kernel
tasks: [TASK-0330, TASK-0363, TASK-0364]
depends_on: [RFC-0021, RFC-0096, RFC-0118]
links:
  - label: "Today's lock classes"
    target: docs/adr/0049-bkl-lockclass-and-softrt-cpu-placement.md
  - label: "Object lifetime"
    target: docs/adr/0073-an-object-dies-with-its-last-capability-a-death-is-an-event-on-an-endpoint.md
  - label: "Time as a right (gate G1)"
    target: tasks/TRACK-TIME-AS-RESOURCE.md
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# RFC-0102: SMP lock decomposition: no global kernel lock — lock classes, one rank order, a budget per class

## Why

Every mutable kernel structure — run queues, tasks, the IPC router, address spaces, timers,
waitsets, fences — is reached through one lock (`KernelGuard`). ADR-0049 bounded it by policy
(phased syscalls, a lock-free class, right of way for CPU 0) and the display chain was pinned to
one hart so it would not queue behind the others. With eight harts the pin is the cost: seven
services share one hart while three to seven idle. A bound that is a measurement is also not a
property (TRACK-TIME-AS-RESOURCE, gate G1). The end state is no global lock.

The order in which the lock is taken apart is **not decided here**: it is ADR-0098
(`docs/adr/0098-the-kernel-lock-is-split-in-the-order-the-desktop-in-use-holds-it.md`), written
from the board's windows with the desktop in use (`KINIT: bkl held us`, the lock's time per
subsystem) — the idle loop and the run queues, then IPC, then memory.

## Scope

- **Owns:** the lock classes, their rank order, what may be held across what, the debug rank
  check, the budget per class and its gate.
- **Does not own:** the CPU set and per-hart state (RFC-0118), the scheduler's policy and time
  rights (TASK-0363's RFC), threads and the wait-on-a-word ABI (TASK-0364's RFC).

## Contract (normative)

### Classes and ranks

A hart takes locks in ascending rank only. Two locks of one class are taken in the order the
class states, or never together.

| Rank | Class | Guards | Two at once |
|---|---|---|---|
| 1 | registry | a table from an id to its object (tasks, endpoints, memory objects, address spaces) | never; held for the lookup only |
| 2 | process | a process's capability table, thread list and lifecycle state | parent before child |
| 3 | address space | a space's regions and page-table edits | never |
| 4 | memory object | an object's pages, commit state and seals | never |
| 5 | IPC object | an endpoint's queues and waiters; a waitset; a fence; the timer table | by object address; the timer table first (it sends while it is held) |
| 6 | thread | a thread's run state, block reason and wait links | never |
| 7 | run queue | one hart's queues and its current task | ascending CPU index |
| 8 | leaf | a frame magazine or bank, the time rights' table, the pressure tracker and the sink's writers, the swap notices, the interrupt lines (`LINES`: claim, complete, bind) | never; nothing but the console is taken under a leaf |
| 9 | console | the console's ring, its serial line, the tasks' half lines (TASK-0330 P10: a line is printed under any lock, a leaf included) | by key: ring, line, half lines; nothing is taken under it |

- A **registry** lock is released before the object's own lock is taken: the lookup returns a
  counted reference (ADR-0073's lifetime), so an object cannot die under its user.
  Under a registry a hart takes a leaf (a frame for the table's growth) and the console, nothing
  else: the rank check refuses the rest (TASK-0330 P10). A registry held around an object's lock,
  or for a walk over the objects, is a global lock by another name — the IPC router's was, at
  every creation and every exit. An id table that needs no lock has none (`sync::slot_table`).
- **A lock held across a codec or cipher call** (the squeeze's scratch, the swap's key) has no
  class yet: interrupts may not stay off that long. TASK-0330 P10 S3 decides it with their park.
- A lock that is only ever tried, never waited for (the debug trap log), has no class.
- The **wake** path is why threads and run queues rank below the IPC objects: a send holds the
  endpoint, marks the receiver runnable (thread), and enqueues it (run queue).
- The **fault** path takes the address space, then the object, then a leaf for the frame.
- Per-hart data that only its own hart touches is not locked (`PerCpu`); counters are atomics.
- **No path walks another process's table.** What a path must know about an object's holders,
  the object carries: an endpoint counts the capabilities that name it (send, receive, any)
  and a memory object its names, updated where a capability is installed, moved into a
  message, received or dropped; the last-capability rule of ADR-0073, the last-sender end of a
  queue and the reclaim of an unnamed memory object read the counts. The walk over every table
  that a blocking receive and a capability close ran under the global lock — the two largest
  holders of TASK-0330 P0's first measurement — is deleted before the IPC objects leave the
  lock (TASK-0330 P5): under the rank order it could not be written at all.

### A held capability is counted at its object

The counts are not kept by the paths that install or drop a capability — there are sixty of
them — but by the type that is held (TASK-0330 P5, `cap/held.rs`):

- An endpoint and a memory object each own a **header** (`HeldCounts`): the object's identity,
  an endpoint's owner, and four atomic counts — the capabilities held to it (`any`), those with
  the send right, those with the receive right, and the send ones that sit in the owner's own
  table.
- A **held capability** (`Held`) is one capability someone holds: its descriptor (kind,
  rights) and a reference to the header. It is neither copied nor cloned. Its drop counts it
  off.
- A table slot holds a `Held`, and so does a message that moves one. A move changes no count:
  it is the same held capability in the sender's slot, in the queue and in the receiver's
  slot, so no observer ever sees a count lower than the truth.
- A table knows its holder. Installing a send capability of an endpoint into its owner's
  table, or taking it out, is the one place the fourth count changes: the owner keeps the send
  base of its own reply channel and is never its own peer.
- A descriptor (kind and rights without the reference) stays a plain value: what a rights
  check, a query or a log line reads. It holds nothing and installs nowhere — every door into
  a table and into a message takes a `Held`.

**What a held capability is never.** Its kind and its rights are fixed when it comes into
being; the fields are private to one file and nothing writes them. So the object a capability
names and what it may do with it cannot be changed by whoever holds it, by a message that
carries it, or by a kernel path that handles it — the receive path used to rewrite the
endpoint a moved capability named from a second field of the message; that field and the
rewrite are deleted. A held capability comes into being through five doors, none of them
widening:

| Door | Makes | Refuses |
|---|---|---|
| `mint` at the header (the router for a live endpoint; the object table for a memory object at its birth, and only then) | the object's capability with the rights the kernel path states — a memory object's first, answered together with its id | a dead endpoint; a memory object by its id — an object that exists is held or mapped, and a later capability is a `dup` |
| `mint_read_only` at a memory object's header, at its birth | the read-only first capability of an object nobody ever holds writably (the boot image's files and table page) | an endpoint |
| `dup` of a held capability | the same kind at the same object, a subset of its rights | any right the source lacks |
| `read_only_alias` of a held writable memory-object capability | the read-only kind at the same object, a subset of its rights | every other kind — a read-only alias has no alias, and no door leads back to the writable kind |
| `plain` from a descriptor | a kind that carries no counts (a timer, a waitset, a fence, a device window, an interrupt, a factory, a scheduling right) | an endpoint or a memory object: a counted kind is never made from a number |

Each refusal has its `test_reject_*` on the host (`cap/tests_prop.rs`), beside the model test
that holds the counts against a census over 10 000 random operations.

A memory object is not destroyed while a capability is held to it (`VmoError::Held`): the
object's id goes back to the table only at `any` zero, so a held capability never names the
next object that gets the id. A dead endpoint's id is handed out again only at `any` zero for
the same reason.

What the paths read: a foreign sender remains while `send` exceeds the owner's own; a receiver
remains while `recv` is above zero; an endpoint dies at `any` zero; a memory object is
reclaimed at `any` zero once nothing maps it, and destroyed by its sole owner at `any` one. A
path that dropped a capability judges after the drop. The counts are atomics (rank 8, no
lock): a capability is dropped under its process's lock, the judgement that follows takes the
object's lock — ascending.

The walks over the address spaces that ask who maps a memory object (the reclaim's, the
seal's, the squeeze's) are the same sin on the other table; a memory object counts its
mappings when the address spaces leave the lock (TASK-0330 P3). Until then the reclaim's runs
only when the last capability to an object has gone; the seal's and the squeeze's stay at
their own syscalls.

State 2026-11-24 (ADR-0103): the address spaces have left the lock — a fault, a mapping, an
unmap and a device's runs hold the caller's space and nothing else — and a memory object
counts the address spaces that map it, and those that map it writably, in its header
(`cap/held.rs`: `Mapped`, one per space, held by the space's record of its objects,
`cap/space_maps.rs`). The three walks are deleted: the reclaim, the destroy, the seal, the
purge unlock and the squeeze's rule read the counts, each in the hold of the object table
that acts on them, and a mapping takes its count in a hold of the same table
(`mm/vmo/mapping.rs`) — a seal and a writable mapping can no longer each miss the other.
State 2026-11-25 (ADR-0103, decisions 8 and 9): a memory object is born with its first
capability (`vmo::Born`), every syscall that names one by a slot holds a second for the call
(`syscall/api/pinned.rs`), and the judge of an object nobody holds takes the object table's
lock alone — its detour through the kernel lock is deleted. `vmo_write` and `vmo_read` run
before the kernel lock as well: the copy takes the object's count through the mapping's door
for its length, so a seal, an unlock and a destroy see a copy in flight where they used to
see the kernel lock held.

State 2026-11-25 (ADR-0100, ADR-0102): the idle loop's steal takes the run-queue locks alone —
the thief's own, then by try its victim's and a refused task's home — and a hart that gives a
thread up under no kernel lock leaves its address space in that hold. `yield` and every
capability's clone and close (an endpoint's death included, ADR-0102) run before the lock. A
deadline's bounds (the walk's gate, each hart's floor) are kept by the blocking thread and the
walk under no common lock (`sync::noted_bound`). The walks' sequence is no lock and has no rank:
a walk only tries to begin and never waits for another; a reader waits out a walk only outside
any hold a walk takes, and inside one it reads without waiting (`Walks::peek`).

### What a lock may be held across

- Every lock is a `RankedLock`: interrupts are off on the hart while it is held. No lock is
  held across a context switch, a return to user mode, a wait for another hart, or a console
  write that can wait.
- A hart spinning for a lock holds none below rank 8 that a shootdown responder needs, and keeps
  answering shootdown requests (the rule the global lock's spin followed).
- Work whose length a caller decides (a copy, a zero fill, a range of pages) is staged under the
  lock and done outside it (ADR-0049's phased class becomes the general rule), or bounded per
  take by a constant the budget covers.

### Spin discipline (amendment 2026-11-27, board cycle 5)

Without the Zacas extension a compare-and-swap is a load-reserved/store-conditional loop, and a
store-conditional fails when another hart takes the line. On the board a holder of the timer
table spun in such a loop on a sequence word that shared a line with the kernel lock, while
eight harts' compare-and-swap on the kernel lock took that line on every turn: the exit that
held the kernel lock waited for the table, and the board hung (inferred from the spin tags and
the layout; QEMU's emulation does not show it). Three rules follow:

- A waiter spins by reading, and takes in the order it arrived (amendment 2026-12-17, TASK-0330
  P11). A take draws a ticket by one atomic add and waits by reading the ticket being served; a
  release advances it. The lock path has no compare-and-swap loop at all. `try_lock` is one
  compare-and-swap attempt that succeeds only when nobody holds the lock and nobody waits for it;
  `lock_within` repeats that attempt a bounded number of times and never joins the line — a
  ticket once drawn is served, none is given up (`RankedLock`; `waiters_take_in_the_order_they_arrived`,
  `test_reject_a_try_while_another_waits`, `test_reject_a_bounded_take_that_would_queue`). The
  take it replaces let a hart that arrived fresh take ahead of a waiter that was reading: on the
  board eight harts faulting in one address space passed a waiter for 275 us while the longest
  hold was 47 us.
- A sequence word another hart may spin near changes by one atomic instruction (`fetch_or`,
  `fetch_add`), never by a compare-and-swap loop (`noted_bound::Walks`).
- The hottest statics own their cache line (`sync::CacheLine`, 64 bytes, asserted; `#[used]`, or
  the linker shrinks the padding; the link asserts one line per word, `just cache-lines`): each
  walk sequence, the class statistics' bank — and, while it lasted, the kernel lock's words. A device tree
  that names a wider line prints one `KINIT:` line, and the kernel runs on.

### The rank check

Debug builds keep the highest rank a hart holds in its `HartLocal`; taking a rank at or below it
(outside the stated two-at-once orders) panics with both lock names. The check is the lock
type's, not the caller's, so no take can skip it. Its logic is host-tested.

### Budgets

Each class has a longest hold and a longest wait in microseconds (`sync/lock_budget.rs`, the one
table), set from the board's measurement when the class leaves the global lock and judged at the
boot-end fence over the span since the first user dispatch: `KSELFTEST: lock budgets ok (harts=
windows= class=max_hold/max_wait … us hold/wait)`; a breach (`>hold/wait`), a class nobody took
(`unmeasured`) or a hart that took no lock is the FAIL form and fails the lane. After the fence
every window carries the running count of windows over budget and of stalls (`KINIT: lock classes
(w= over= stalls= …)`). The global lock's budget line (`KSELFTEST: bkl budget ok`) and the
console's hold line (`KSELFTEST: console off lock ok`, its class judged here) were deleted with
the lock, in the same change as their entries in `qemu-test.sh`, the marker lists and the docs.
A multi-hart QEMU lane times a hold by the wall clock of a host thread, so the verdict is the
one-hart lanes' and the board's; the line is owed on every lane.
A breach names its take site: every hold above its class's budget prints `KINIT: lock long hold
… at=<file>:<line>` (the take functions are `#[track_caller]`, so the line is the caller's), and a
take that waited above its wait budget prints `KINIT: lock long wait … turns= answered= holder=`
(TASK-0330 P11, 2026-12-16). The uncontended take pays one constant pointer for it; the verdict
and its maxima do not pass through the breach record.

The first sites the board named (2026-12-17) were not the leaf class: a thread hold of 153 us at the
wake's take and an ipc hold of 259 us at the timer table's delivery around it. The hold was
`Scheduler::purge`, which took every hart's run-queue lock in turn — work that grows with the hart
count inside a hold, which the staging rule above forbids. The purge now follows the task record's
owner word to the one hart that holds the task and takes that queue lock alone (none for a free
record: a wake's); the word stops naming a hart only inside a hold of that hart's queue lock, and
a steal reports its move inside the holds of the move (`sched/owner.rs`, `sched/purge.rs`;
`test_reject_a_purge_on_a_stale_owner`). The timer table's delivery keeps its send inside the
table's hold: an endpoint's id is given out again after its death, so a send after the release
could reach the id's next tenant.

A wait has a bound since the take is by ticket: at most the holds of the harts that arrived
before — (harts − 1) holds of that one lock. With eight harts and the hold budgets as they are
that sum is not below the wait budgets by arithmetic, so the wait budgets stay measured gates;
what the order adds is that a wait cannot grow with the arrivals behind it. Its cost is a waiter
that is next in line and not running: on the board that is firmware time, on a multi-hart QEMU
lane a descheduled host thread — judged by `stalls=0` and the lane's wall time.

### The end

`KERNEL_LOCK`, `KernelGuard` and the right of way for CPU 0 are deleted; their names are retired.
The lock-free syscall class and the phased class of ADR-0049 remain as what they are: a syscall
that takes no lock, and work done outside the lock.

State 2026-12-05 (TASK-0330 P10): done in the code. A task is its record: the trap paths reach
the task their hart runs through `sched::runs_here()` and its record, the task table is a
stateless facade, and a process's lifecycle is its own lock (class 2). One syscall entry
(`core/trap/ipc_entry.rs` `serve`) serves every user `ecall` on the ranked locks of the objects
it touches — a body where there is one, the syscall table otherwise — and ends by returning,
by leaving for the scheduling loop, or by leaving the frame for the caller to execute the call
again; no ranked lock is held past it. The phased trampoline went with the lock (its work is
done outside every lock by the bodies themselves), and so did `SpinIrqLock`, which guarded
nothing else. The lock ping (`KSELFTEST: kernel lock contention bounded ok`) proves the ranked
lock's exclusion across harts. No hold is as long as what its caller names: a mapping is
written in steps, a squeeze and a swap export run their codec and cipher outside the space, and
the ASID recycle flushes every hart with the registry free. The one-hart verdict is green
(`headless--2026-12-06T15-23-33`: space 74 µs of 100), and under memory pressure no window is
over (`lowmem--2026-12-06T15-32-51`: space 42 µs where a swap export held it 4166). On the
board at 8 harts the boot-fence verdict is green too (`board--2026-12-06T19-01-34`: process 24,
space 90, ipc 75, thread 27 µs), after three holds only several harts showed: a usage read
across the count of an object's pages, a console line inside the enqueue, and the timer table
across every send of a tick. Open: a wake purges the task from every hart's run queue under
its thread lock, which reaches 150 to 190 µs under load — the scheduler's, not the locks'.

## Invariants

| Invariant | Proof |
|---|---|
| a lower rank is never taken under a higher one | `test_reject_lock_rank_inversion` (host) + the debug check on every QEMU lane |
| two locks of a class only in the class's order | `test_reject_two_run_queues_descending`, `test_reject_two_endpoints_out_of_order` |
| nothing but the console is taken under a leaf, nothing under the console | `test_reject_lock_under_a_leaf`, `test_reject_a_lock_under_the_console` |
| a registry is never held around an object | `test_reject_an_object_lock_under_a_registry` |
| no lock across a switch or a return to user mode | the debug check at the switch and at `sret`: held rank must be none |
| an object outlives its users | the lifetime selftests of ADR-0073 kept green at 8 harts |
| an endpoint's and a memory object's counts equal the capabilities naming them | host model: the counts against a census after 10 000 random capability operations; retired-name gate for the census walk |
| a hold stays within its class's budget | `KSELFTEST: lock budgets ok` on the board at 8 harts |

## Failure model

A rank violation or a lock held at a switch is a kernel bug: debug builds panic with the names,
release builds have no check and no cost. A budget breach fails the gate, not the boot. A lost
shootdown acknowledgement stays a panic (RFC-0021).

## Security

Identity, capability checks and policy calls do not move: a check that ran under the global lock
runs under the lock of the object it reads. A capability table belongs to its process and is
never read under another process's lock. No check becomes a check-then-use across a lock release:
where a path drops and retakes a lock (the phased class), it re-validates what it kept.

## Proof

```bash
just test-kernel            # rank check, class orders
just ci-os-smp1 && just ci-os-smp
just ci-os-smp8             # the stress lane: the rank check at eight harts, part of test-all
```

Board: `KSELFTEST: lock budgets ok` at 8 harts; `KSELFTEST: ipc call budget ok` on every hart.

## Alternatives considered

- **Keep the global lock, shorten its holds.** Rejected: that is ADR-0049, and its bound is a
  measurement; eight harts queue behind one syscall however short.
- **A kernel per hart (a multikernel).** Rejected in TASK-0330: every capability, task and
  memory object twice on a coherent eight-hart SoC, for a scaling the lock decomposition gives.
- **Read-copy-update for the registries.** Not now: a short registry lock with counted
  references is simpler to prove; if the registry class shows in the budgets, that is its ADR.
- **A preemptible kernel with sleeping locks.** Rejected: holds are bounded and short by this
  contract; sleeping locks add priority inversion inside the kernel for nothing.
