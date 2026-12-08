---
schema: 1
id: RFC-0120
title: "Time is a right: a share of the harts' time derived as a subset, a reservation admitted per hart, revoked in one step"
status: in_progress
owners: ["@kernel-team"]
created: 2026-11-13
updated: 2026-11-18
subsystem: kernel
tasks: [TASK-0363, TASK-0365]
depends_on: [RFC-0118]
links:
  - label: "The track this answers (gates G1–G3)"
    target: tasks/TRACK-TIME-AS-RESOURCE.md
  - label: "Per-hart earliest deadline, steal by affinity"
    target: docs/adr/0052-per-hart-earliest-deadline-timer-and-affinity-respecting-steal.md
  - label: "The kernel lock's split order"
    target: docs/adr/0098-the-kernel-lock-is-split-in-the-order-the-desktop-in-use-holds-it.md
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# RFC-0120: Time is a right

## Why

A QoS class is a label any service may claim; when everything is `interactive`, nothing is.
Measured on the board with the desktop in use (`build/logs/board--2026-11-13T10-38-20`, TASK-0363
P0): 273 295 interactive dispatches in ten windows, 519 of them later than 1 ms — 508 behind a
**peer of the same class** on the hart both are pinned to, 9 behind a hart asleep, 2 behind a
lower class. A class cannot order two members of itself; a deadline can, and a deadline is only
honest when the time it promises was given to its holder and to nobody else.

The scheduler is rebuilt once (run queues off the kernel lock, TASK-0363 P2–P5). Built on
labels, it would be rebuilt again for `TRACK-TIME-AS-RESOURCE`. This RFC decides the contract
that rebuild implements — on a host model first (TASK-0363 P1), so no kernel code is written
against an undecided contract.

## Scope

- **Owns:** what a time right and a reservation are, the operations on them and their refusals,
  what a steal and a migration do to a reservation, the bound on a revoke, the invariants and
  the model that proves them (`nexus_sched::time_right`).
- **Also owns (appended with the kernel core, P3):** the syscall and the capability kind that
  carry these operations — "The kernel surface" below.
- **Does not own:** the run queues and their locks (P2); the order of one hart and the fair
  class's weights (ADR-0101); tickless timers (P4); placement (P5, TASK-0365); a call lending
  the caller's reservation to the server (the IPC package, TASK-0330); who is given which share
  (init's table `nexus-init/src/affinity.rs` `CHAIN` and the apps' right, execd's recipe —
  TASK-0365 P1).

## Contract (normative)

### Two objects

- A **time right** is a share of the harts' time, in parts per million of one hart (`PPM`), held
  in a derivation tree of depth ≤ 8. The root holds `harts × capacity`; `capacity` is the part
  of a hart reservations may fill (the rest is the fair class's floor — everything without a
  right still runs). A right records what it was given (`total`), what of it is neither
  derived away nor bound (`own`), and its **grain**: the smallest part a derive or a bind may
  take from it (1 000 ppm at the root). A grain is inherited and may only be made coarser on
  the way down, so a right and everything below it fill at most `total / grain` slots — what
  a holder sets when it hands a right to code it does not trust.
- A **reservation** is the part of a right one thread runs with on one hart: a share ≤ one hart
  and a period in `[1 ms, 1 s]`, giving a budget of `share × period` (≥ 50 µs) each period, a
  deadline at the period's end, earliest deadline first on its hart. A right is a holding; only
  a reservation is scheduled.

### Operations and refusals

| Operation | Does | Refused with |
|---|---|---|
| `derive(parent, share, grain)` | a child right of `share`, taken from the parent's `own`, with `grain` (0: the parent's) | `Revoked`, `Share` (share below the parent's grain; a grain finer than the parent's or above the share), `BeyondHeld`, `TooDeep`, `Full` |
| `revoke(right)` | the right and everything derived from it; its `total` is the parent's `own` again | `Revoked`, `Root` |
| `bind(right, share, period, hart, now)` | a reservation, taken from the right's `own`, admitted on `hart` | `Revoked`, `Share` (below the right's grain, above one hart), `Period`, `BeyondHeld`, `Hart`, `BeyondCapacity`, `Full` |
| `unbind(reservation, now)` | ends it; its share is the right's `own` again | `Revoked` |
| `migrate(reservation, to, now)` | moves it to another hart, admitted there | `Revoked`, `Hart`, `BeyondCapacity` |
| `charge(reservation, ns, now)` | takes run time from this period's budget, at most what is left | `Revoked`, `Exhausted` |
| `replenish(reservation, now)` | at or after the deadline: a full budget, the deadline moved on by whole periods | `Revoked`, `Early` |

A refusal changes nothing. An id carries the generation its slot had when it was made: an id of
an earlier generation never names a later right.

### Admission

A hart's reservations sum to at most `capacity`. Earliest deadline first on one hart meets
every deadline exactly when the shares sum to at most one hart; admission is that test, per
hart. A right may hold more than fits on any one hart (`BeyondCapacity` is a property of a
hart, `BeyondHeld` of a right): holding is conserved, running is admitted.

### What a steal and a migration do (the track's gate G3)

The track asked whether conservation survives work stealing and reallocation across periods
with a dynamic contingent instead of a slice table. It does, under three rules, each a test:

1. **A reservation moves whole.** Its budget of the period and its deadline belong to the
   reservation, not to a hart; a steal by an idle hart is a migration by another caller. No
   budget is created or lost by a move (`audit` after every step of the random walk).
2. **The target admits it** like a bind — a move that would over-commit the target is refused
   and leaves the reservation where it was (`test_reject_migrate_beyond_the_targets_capacity`).
   The **source stays reserved until the migrant's deadline**: what the migrant ran ahead of
   its share in this period is not handed out twice.
3. **A migrant never arrives denser than its share.** If what is left of its budget, over what
   is left of its period, exceeds its share, it starts a new period at the move (a full budget,
   a deadline one period away) — the constant-bandwidth rule. The target's residents never pay
   for a move; the migrant's deadline moves later instead
   (`a_migrant_never_arrives_denser_than_its_share`).

With these, over any interval a reservation runs at most `share × interval + one budget`
(asserted for every reservation after every step), so per-hart admission keeps its meaning
through any sequence of moves. A fair-class thread is stolen as today (ADR-0052: by affinity).

What the static table would have given and this waives: the isolation domains are not readable
from a table; they are a tree query (`held`) plus a per-hart sum (`load`). Reconfiguration is
not free; it is one bounded operation per change.

### Revocation is one step

`revoke` gives the share back to the parent and moves the right's generation on — at most
depth + 1 steps, independent of how much was derived from it. Nothing below it is walked: a
descendant right or a reservation is found dead when next touched (liveness is a walk up at most
eight parents), and the scheduler touches a reservation every time it picks, charges or
replenishes it. So a revoked right's thread stops being scheduled from its reservation at its
next scheduling decision — bounded by the budget it was running on — and its hart stays
reserved until that reservation's deadline (≤ 1 s, the period bound), after which the capacity
is free. The revoker's share is back at once; the hart's capacity within one period.

### The track's other gates

- **G2 (accounting):** `charge` is the meter; the kernel core calls it with the run time it
  measured per thread (P3, `KSELFTEST: sched runtime metered ok`).
- **G1 (bounded kernel operations):** every operation here is bounded by constants (depth 8,
  the tables' sizes). The *guarantee* a reservation states is void while kernel paths serialize
  behind the kernel lock: **no marker claims a guarantee before the lock is deleted** (the
  address-space package). Until then the mechanism runs and its lines are measurements.

## The kernel surface (normative, TASK-0363 P3)

### The capability

A time right is held as a capability of kind `TimeRight` with the right `MANAGE`. Its payload is
the right's id — slot and generation — so a capability that outlives a revoke names nothing. It
is made only by the kernel: the root's by the claim, a child's by `derive`, into the caller's
own table.

**A right is handed down as its capability** (TASK-0365 P1): the holder derives a right for its
child and transfers the capability into it — the capability transfer carries `MANAGE` for a
time right, as it does for a fence and never for an endpoint (`cap_rules::manage_travels`), and
goes into a direct child only (RFC-0112). The child holds that right: it binds and derives what
the right holds, in its grains, and has no way to its parent's. The parent keeps its own
capability of the child's right and revokes it in one step. A message never carries one (no
`MANAGE` in-band). The fleet's slot is `nexus_service_topology::TIME_RIGHT_SLOT`.

### The syscall

The operations ride the sched syscall (48) as operation 8: registers `(8, op, a, b, c, d)`, one
register back. One definition on both sides (`nexus_sched::TimeRightOp`; userspace:
`nexus_abi::time_right`).

| `op` | Arguments | Returns | Authority |
|---|---|---|---|
| 0 `ClaimRoot` | — | the root's slot | init, by kernel identity; once per boot |
| 1 `Held` | slot | `total << 32 \| own`, ppm | the capability |
| 2 `Derive` | slot, share, grain (0: the parent's) | the child's slot | the capability |
| 3 `Bind` | slot, task (0 = the caller), share, period ns | the hart that admitted it | the capability; another task: the standing that sets its class |
| 4 `Unbind` | slot, task (0 = the caller) | 0 | the capability that bound it; another task as above |
| 5 `Revoke` | slot | 0 | the capability |
| 6 `Watch` | slot, endpoint slot | 0 | the capability (amendment 2026-12-07, TASK-0365 P4) |

A slot that is empty, of another kind or without `MANAGE` is refused before anything is read
from the table. The contract's refusals map to three errors: `Revoked`, `Root` and `BeyondHeld`
are a denied permission; `BeyondCapacity` and `Full` are no space; `Share`, `Period`, `Hart` and
`TooDeep` are an invalid argument. A refusal changes nothing; a child whose slot cannot be
installed is revoked again.

### What the kernel adds to the contract

- **Where a reservation is admitted.** `Bind` tries the task's home hart, then the other online
  harts its affinity allows, and takes the first that admits it; that hart becomes the task's
  home. A holder runs there: its wake goes there and it is not stolen. The contract's `migrate`
  is not called by the kernel yet (placement of holders by load: TASK-0365).
- **A wake applies the constant-bandwidth rule** like a move does (`wake`): a holder that slept
  arrives with what is left of its budget only if that is no denser than its share over what is
  left of its period; else with a new period from its wake. A sleep brings back no time.
- **One reservation per task.** A bind ends the one the task held. A task's exit ends its
  reservation; its share is its right's again.
- **Sizes.** `capacity` is 800 000 ppm of every hart: the fair class keeps a fifth (the board's
  busiest hart ran 0.3–0.6 of its time with the desktop in use). The kernel holds 64 rights and
  64 reservations; the share floor (1 000 ppm) bounds what one holder can fill.
- **A budget is enforced to the clock**, not to the tick: the hart's timer is capped at the
  running holder's budget end. Past it the holder runs in the fair class (ADR-0101) and the
  overrun is counted.
- **What is counted.** `overruns`: budgets that ran out under their holder. `misses`: periods in
  which a runnable holder did not get its budget — what a guarantee is judged by. Both print in
  `KINIT: time rights`; the holders' waits in `KINIT: ready latency class=reserved`.

### Amendments 2026-12-07 (TASK-0365 P4, TASK-0364 P3)

- **An exhausted budget is an event for the supervisor (`Watch`).** The holder of right P binds an
  endpoint to it: `Watch` (op 6) with P's slot and a slot it may send through; the slot value
  `usize::MAX` ends the watch. When a reservation bound from a right BELOW P runs out, P's
  endpoint is owed one frame `OP_BUDGET_EXHAUSTED` (0x74, 17 bytes: `op u8, task u32le,
  run_outs u32le, right u64le` — the task whose reservation ran out, that reservation's run-outs
  since it was bound, and P's child the reservation lies under). EVERY watched strict ancestor of
  the reservation's right is owed its frame, not only the nearest: the walk starts at the parent
  of the reservation's right and goes to the root, at most the tree's depth (8). A child holds
  its own right but never its parent's, so it can watch only what it holds or derived — a watch
  it sets there takes nothing from the watchers above it, and a holder never hears of what it
  bound from its own right itself.
  - One frame per episode: when a reservation runs out after a period in which it did not; further
    periods that run out in a row only count. The count is the truth and the frame a wake: an
    endpoint that could not take the frame is owed it again at the next delivery, and a watcher
    reads the count's difference, never the number of frames.
  - Delivery is the pressure notice's pattern (`mm/pressure_endpoint.rs`): the debt is marked
    where the run-out is counted (`reserve::charged`), after the queue lock; the send happens
    where a hart next leaves the kernel, with no lock held, one delivery at a time.
  - Known limits: a notice whose reservation was unbound before its delivery is dropped (the
    task it would name holds nothing any more); a watch set in the middle of an episode hears
    from the next episode on.
  - init derives a third right beside the chain's and the apps' — the supervision right
    (50 000 ppm in a 10 ms period) — and binds it to itself; it watches the ROOT, so it hears
    of every reservation below, its own included (bound from a right below the root). It proves
    the path on every boot (`init: budget exhausted event ok (us= n=)`) and names each task
    once per boot, the first time (`init: budget exhausted svc=<name> pid= n=`); the kernel's
    count goes on in every frame. What a supervisor does about it (demote, revoke) is not built
    here.
  - `test_reject_watch_of_a_right_not_held`, `test_reject_a_child_watches_its_own_exhaustion_away`,
    `test_reject_watch_of_a_revoked_right`; `KSELFTEST: budget exhausted event ok`.
- **A lock's owner borrows its waiter's time right** (RFC-0124 §3). A `FUTEX_WAIT` (77) with the
  `OWNER` flag lends the waiter's right to the thread the word names, with the loan's refusals;
  the owner must be another live thread of the waiter's process (R1, else `ESRCH`); a wake takes
  waiters with a time right first, earliest deadline first (R2); a wake by a borrower whose
  lender still waits on the word gives the loan back in the same step (R3).
  - The loan is the call's loan (`sched::loan`), made by `lend_to_owner`. Unlike a server that
    is woken by its call, a lock's owner is usually runnable already: it is re-stamped where it
    is queued (`reserve::arrive`, the queue's `set_res`) and runs by the waiter's deadline and
    budget from its next pick.
  - The loan ends by the waiter's wake (as a call's by its reply), by R3, by every way out of
    the wait (a changed word, a deadline, an order), by the waiter's unbind and by its exit.
  - A waiter that lent reads its word again before it sleeps, so an owner that let go between
    the first read and the loan keeps nothing (RFC-0124 §3).
  - `KSELFTEST: futex pi ok` (`selftest/smp_sched/word.rs`); `test_reject_futex_owner_outside_the_process`.

### Security of the surface

- Authority is the capability and, for another task, the caller's kernel identity
  (`sender_service_id`'s source) — never a name or a number in the payload. `test_reject_*`:
  a claim by a task that is not init, a forged slot, a derive and a bind beyond what is held,
  a bind of another task without standing, every use after a revoke.
- The root is claimed once: a second claim is refused, so a later task cannot obtain it even
  with init's identity spoofed in a payload — there is no payload.
- A reservation places its task on a hart and ahead of the fair class; binding *another* task
  is therefore as privileged as setting its class. Binding oneself takes only the right, which
  is exactly the time one was given.

## Invariants

| Invariant | Proof |
|---|---|
| Every share of the root is held exactly once: by a right itself or bound in a reservation of a standing right; each right's `own` + derived + bound = its `total` | `audit`; `conservation_over_10_000_random_steps` |
| A right is derived or bound only from what it still holds | `test_reject_delegate_beyond_held` |
| A hart is never reserved past its capacity — by a bind, a move, or a share handed out twice in a period | `test_reject_admit_beyond_capacity`, `test_reject_migrate_beyond_the_targets_capacity` |
| Nothing of a revoked right runs, is replenished, moved, bound or derived from | `test_reject_run_after_revoke` |
| A reservation runs at most its budget a period, and at most `share × time + one budget` through any moves | `a_reservation_runs_its_budget_once_a_period`; the random walk |
| Bounds: depth ≤ 8, share ≥ 1 000 ppm, period 1 ms–1 s, budget ≥ 50 µs | `test_reject_a_share_below_the_floor_and_a_tree_too_deep`, `test_reject_a_period_or_a_budget_out_of_bounds` |
| No part finer than a right's grain is taken from it or below it; a grain is never refined | `test_reject_a_part_finer_than_the_rights_grain`; the random walk derives with grains |

## Failure model

- **Budget spent** (`Exhausted`): the thread leaves the deadline order until its deadline and
  runs in the fair class by its weight meanwhile; the exhaustion is counted and becomes an event
  to its supervisor (the track's candidate 030, after the lock is deleted).
- **No room on a hart** (`BeyondCapacity`): a bind is refused to its caller; a move is not made.
  Placement (P5) asks another hart; none having room is the caller's answer, never a silent
  over-commit.
- **Tables full** (`Full`): refused. A right's grain bounds how many slots it and everything
  below it can fill (`total / grain`); whoever hands a right to untrusted code sets the grain so
  that the sum stays below the kernel's tables (init: the apps' right in twentieths of a CPU,
  29 slots of 64 on eight harts).
- **Returning to a hart just left:** refused until the old deadline unless the hart has room for
  both — the conservative side of rule 2.

## Security

- A right is a capability: who may derive, bind or revoke is who holds it in its capability
  table (kernel identity, never a name or a payload). There is no operation that names a right
  by a string.
- No operation mints time: the root is fixed at boot from the hart count; `derive` and `bind`
  only take from `own`.
- A holder can starve only what it derived (it revokes its own subtree), never a sibling or its
  parent; a child cannot outlive its parent's revoke.
- Denial of service through the tables is bounded by the grain and the depth: an app holding a
  tenth of a CPU in grains of a twentieth fills two slots, not a hundred
  (`test_reject_a_part_finer_than_the_rights_grain`,
  `KSELFTEST: test_reject_an_app_claims_more_than_app_host_holds`); a share too small to pay
  for its switches is refused (`Period`).
- A right travels only from a parent into its direct child, by the kernel's transfer; a task
  cannot obtain one by naming it, and a copy of a revoked right names nothing.
- DON'T: accept a share, a period or a hart from userspace without these checks; treat a class
  label as a guarantee; print a guarantee marker before G1 holds.
- Open risk: a reservation's holder that never blocks consumes its whole budget every period —
  intended; the admission test is what protects the others.

## Proof

```bash
cargo test -p nexus-sched --test time_right
```

Kernel markers (multi-hart lanes and the board; `selftest/smp_sched/time_right.rs`):

- `KSELFTEST: sched runtime metered ok` — the meter (G2).
- `KSELFTEST: sched fair ok` — two weights share a hart in their ratio on the real clock.
- `KSELFTEST: sched time right ok` — a hundred budgets run in full, each overrun counted, no
  period missed, the books balanced after unbind and revoke.
- `KSELFTEST: test_reject_time_right_claim_by_stranger ok`, `…_forged_slot ok`,
  `…_beyond_held ok`, `…_bind_other_task ok`, `…_after_revoke ok` — the syscall's refusals.
- `KSELFTEST: time right loan ok`, `KSELFTEST: test_reject_time_right_loan ok` — a call lends
  its caller's reservation to the server it wakes (ADR-0102, `selftest/smp_sched/loan.rs`): the
  server runs its budgets, the loan ends with the reply, the server's next wait, the lender's
  unbind or exit; nobody is lent what they must not reach.
- `KSELFTEST: futex pi ok` — a lock's owner borrows its waiter's reservation (RFC-0124 §3,
  `selftest/smp_sched/word.rs`): queued behind a hog it runs the waiter's budgets from the
  moment the waiter links, and none once its wake took the waiter; R2's order and R3's return.
- `KSELFTEST: test_reject_an_app_claims_more_than_app_host_holds ok` — a right handed down: the
  child binds and derives no more than it, nothing finer than its grain; a stranger is handed
  nothing; the parent's revoke ends it.

Userspace (every lane): `init: time rights (root_ppm= delegated_ppm= apps_ppm= bound_ppm=
handed= bound= fail=)`, `execd: app time right ok (pid= share_ppm= apps_own_ppm=)`,
`apphost: time right (held_ppm= own_ppm=)`.

None of them states a guarantee (G1).

## Alternatives considered

- **Static slices `(hart, [from, to))`** — table lookup scheduling and isolation readable from
  state, at the price of a fixed allocation a desktop's frame loads cannot pay. Rejected by the
  track itself; the conservation principle is kept.
- **Global earliest deadline first** (one queue over all harts) — no per-hart admission, but one
  lock over every hart and no utilisation bound that is both simple and tight. Rejected: the
  package exists to take the scheduler off one lock.
- **Refill at exhaustion with a postponed deadline** (the soft variant) — work-conserving inside
  the class, but a holder that overruns then competes with honest holders at a later deadline.
  Rejected: an exhausted thread runs in the fair class, where its overrun costs only the floor.
- **Revoke by walking the subtree** — immediate everywhere, unbounded in the size of what was
  derived. Rejected: the recovery action must not relocate the outage (gate G1).
- **Releasing a left hart at once** — admits more, and hands out twice what a migrant ran ahead.
  Rejected; the exact release time (the migrant's zero-lag point, never later than its
  deadline) is a refinement to measure in P5 if moves prove frequent.

## Open questions

- Decided in P3 ("The kernel surface"): `capacity` is 80 % of a hart; the kernel holds 64
  rights and 64 reservations.
- Moving a holder by load: the contract's `migrate` is proven on the model and unused by the
  kernel, which keeps a holder on the hart that admitted it (TASK-0365).
- A right bound by several threads on several harts is several reservations today; whether a
  thread group shares one budget (a frame's threads, the work interval of TASK-0365) is decided
  there, on this contract.
