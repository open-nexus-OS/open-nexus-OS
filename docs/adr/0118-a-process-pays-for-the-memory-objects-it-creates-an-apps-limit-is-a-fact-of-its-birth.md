<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# ADR-0118: a process pays for the memory objects it creates; an app's limit is a fact of its birth

- Status: Proposed (TASK-0111 P0, 2026-12-28)
- Date: 2026-12-28
- Links:
  - Tasks: `tasks/TASK-0111-ui-v19a-webviewd-sandbox-offscreen.md`, TASK-0332 (std and the engine use the same calls)
  - RFCs: RFC-0100 §2 and §3 (memory objects, the record), RFC-0111 §6 (the grant)
  - ADRs: ADR-0093 (tables grow; the heap was the last constant), ADR-0077 (commit on touch), ADR-0085 (pressure), ADR-0082 (only a parent kills), ADR-0065 (the frame arena)
  - Decision source: `build/agents/arch-heap-grows-2026-12-27.md` D1 to D7

## Context

A process's heap is one fixed region of 64 MiB. An app that needs more dies with memory free; an app
that wants everything is stopped by nothing but that constant. The web engine needs hundreds of
megabytes. So the heap must grow, and something other than a constant must say how far.

A check at the page fault cannot refuse, it can only kill: a fault has no caller to answer. A check
at the mapping is passed by an object nobody maps, because a write commits its pages too. The one
place all memory of a process passes is the creation of the object.

## Decision

- **A process pays for the objects it creates**, for their whole length, from the call to the
  object's end. The figure is its *charge*. Memory an exec makes for it (`.bss`, stacks) counts.
  Memory another process made does not (a shared image, the atlas, a surface).
- **The limit is asked at the creating call and nowhere else.** `vmo_create`, `thread_spawn` and
  `exec_vmo` answer `EDQUOT` past it. A page fault never asks. Committed memory never exceeds the
  charge, so nothing gets past it.
- **An app's limit is given at its birth and never changes.** `exec_vmo` carries it. The kernel
  refuses a killable process without one. A child of a limited process shares its parent's account,
  so starting processes is no way out. Services have an account and no limit.
- **The rule is memd's, the number is the kernel's.** `memd::limit::for_app`: a quarter of the
  machine, at least 64 MiB; more when the manifest declares `memory_mib` and policyd holds the grant
  `nexus.permission.MEMORY:<mib>`; never more than the machine. execd applies it at the spawn. No
  launch waits for memd, and its restart changes nothing.
- **The heap grows by doubling and gives large blocks back at once.** It begins with 1 MiB of the
  image and maps more as it needs it (`anon_map`). A block of 1 MiB or more has a mapping of its own,
  which its free ends.
- **A refusal has a name.** The kernel says who wanted how much with which limit. The allocator says
  which service and why (`limit`, `pool`, `table`, `slots`).

## Consequences

- An app may use the machine's memory as far as it says so, and what it does not say is bounded.
- Reserving address space costs its full length until a reservation without charge exists
  (TASK-0332, with `vm_protect` and `vm_decommit`, on the same counter).
- The sum of all limits may exceed the machine. An empty pool stays the pressure ladder's matter
  (RFC-0100 §3).
- Page tables and an image's few own frames are not charged. Surfaces stay in gpud's budget.
- Any app may declare a need; no person is asked. A row per app in the policy can change that.

## Alternatives

- **Count committed bytes and refuse at the fault**: a fault can only kill.
- **Count mapped bytes per address space**: an object that is never mapped passes.
- **Ask memd at each launch**: a start would depend on it, and the fallback would be the same rule
  in a second place.
- **A call to change a running process's limit**: nothing needs it.
