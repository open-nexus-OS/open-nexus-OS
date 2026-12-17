---
schema: 1
title: "Memory and its locks"
role: reference
subsystem: kernel
sources: [source/kernel/neuron/src/mm/populate.rs, source/kernel/neuron/src/core/trap/fault_entry.rs, source/kernel/neuron/src/mm/frames/magazine.rs, source/kernel/neuron/src/mm/space_regions.rs, source/kernel/neuron/src/mm/vmo/mapping.rs, source/kernel/neuron/src/cap/space_maps.rs, source/kernel/neuron/src/mm/hart_spaces.rs, source/kernel/neuron/src/core/smp/tlb.rs, source/kernel/neuron/src/syscall/api/vm_map.rs, source/kernel/neuron/src/syscall/api/vmo_runs.rs, source/kernel/neuron/src/syscall/api/vmo_copy.rs, source/kernel/neuron/src/syscall/api/pinned.rs, source/kernel/neuron/src/mm/reclaim.rs]
contracts: [ADR-0103, RFC-0102, RFC-0100]
verified: 2026-12-17
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# Memory and its locks

> **Purpose** — which lock a page fault, a mapping, an unmap, a device's runs and a copy through an object hold, what keeps an object alive under them, and which harts an unmap reaches.
> **Read first** — [README.md](README.md) (how a syscall enters), [hart-spaces.md](hart-spaces.md).
> **Contract** — ADR-0103; the ranks are RFC-0102's (address space 3, memory object 4, a frame magazine 8).

## Who holds what

| path | holds | never |
|---|---|---|
| a user page fault (`populate::fill_free`, asked first by `trap/fault_entry.rs`) | its own space for the look, **nothing** while it takes and zeroes the frame, its own space for the install — which happens only if the region is still what the look saw | a second space, or a lock across the zeroing (a violation, a squeezed or swapped page, an empty pool start the fault from the beginning — `fault_entry::whole`, `fill_unheld`: the space held to look and to install only, a swapped page parks the thread in the two steps of a block; a syscall's buffer check the same, page by page) |
| `vm_map`, `vmo_runs`, an image's segments (`vm_ops::map_runs`, `map_runs_at`) | the object's capability for the call (`pinned::pin`: a second, counted one), then the caller's space: the region recorded unsettled, its leaves written 128 to a hold, the last hold settles it | a second space, or a hold as long as the mapping (a failure between steps takes the region down as an unmap would) |
| `vmo_write`, `vmo_read` (`vmo_copy`) | the object's capability and its count for the copy's length; **no lock** while bytes move — the caller's buffer is translated (`mm::user_copy`), a page of it not ready is filled as its fault would (`Ipc::fill`); four pages a stretch, the shootdown mailbox read between | a lock while bytes move (what the free fill refuses is filled as the fault's second pass would) |
| `vm_unmap` (`vm_ops::unmap_range`) | the space for the clear, 256 leaves at a time, **nothing** across the shootdown, the space for the forget | a lock across the wait for another hart |
| a squeeze batch (`squeeze::run`) | the child's space to copy a page out (or for 64 looks), **nothing** for the codec, the space again to enter the record if the page still has its frame; one shootdown and the frees after the batch | the same, and a codec call under a space |
| a swap export batch (`swap::export`) | the exported process's space to find a record and copy it out (or for 64 looks), **nothing** for the cipher and the write to the pager | a cipher call under a space |
| a new space's ASID (`asid::name`) | the registry of names to take one; an exhausted pool is recycled with the registry **free** across the flush of every hart, then exactly the names parked before it are released (`asid_pool`) | a lock across the wait for another hart |
| a usage read (`usage::each_region`: the stats syscall, the growth report at a reap, the boot-end record, a reap's orphan list) | the space to copy 16 regions out, **nothing** for the count of an object's pages or the list's growth; it resumes behind the last region copied | an object's lock waited for under a space |

The object table (class object), the frame pool and the magazines (leaf) are ranked locks since
TASK-0330 P10; the device table is a registry and is never asked under a process's lock. A space's
slot comes from a bitmap in the registry of names (`asid::SpaceNames`), never from a slot's lock.

Single frames come from a magazine per hart (sixteen, refilled under the pool's lock); a free
goes straight to the pool, so a double free is refused where it happens.

## A region and its object

- **Unsettled.** An unmap marks its region (`VaSpace::begin_unmap`), a map records its own
  so (`settle` ends it): still recorded, filled by no fault, refused to an unmap, its address
  nobody else's until the shootdown landed or the last leaf is written.
- **Counted.** A memory object counts the address spaces that map it, and those that hold a
  writable region of it, in its header. A space holds one token per object (`cap::SpaceMaps`);
  every write to a region table goes through `mm/space_regions.rs` — count, then record;
  forget, then give back. The token is made in the hold of the object table that checks the
  object's state (`vmo::mapping`): an object unlocked for purging is mapped by nobody, a
  sealed one by no writer. The reclaim, the destroy, the seal, the purge unlock and the
  squeeze read the counts; no path asks every address space.
- **Born held, held for a call.** `vmo::create` and the adoptions answer the id with the
  object's first capability (`vmo::Born`); nothing mints one from an id. A syscall that names
  an object by a slot holds a second capability for the call, and its drop judges the object
  (`reclaim::judge`): an object nobody holds and nobody maps is garbage for any judge, in one
  hold of the table. The kernel keeps the boot image's capabilities for its whole life.
- **A copy counts.** `vmo_write` and `vmo_read` take the object's count through the mapping's
  door for their length — a write as a writer. A seal, an unlock for purging and a destroy
  are refused under a copy in flight; a sealed object refuses a write, an unlocked one both.
- **Named for a device.** `vmo_runs` tells a device the runs only of an object claimed for it
  in one hold of the table (`vmo::name_for_device`): not sealed, not unlocked, and neither
  from then on.

## One space, the harts that hold it

An unmap in one address space calls `shootdown_of(raw)` and reaches only the harts that may
hold a translation of that space; the recycling of the ASIDs keeps `shootdown_all`.

| | |
|---|---|
| the set | one word per space in `HartSpaces` (`mm/hart_spaces.rs`), a bit per CPU |
| a hart enters it | itself, before it can load a translation: in `enter_space` before its `satp` names the space, and before a copy through the space's tables without a lock (`Ipc::read`/`write`) |
| a hart leaves it | itself, after a full flush that finds it on another space — the responder's, when its mailbox names that one space (`tlb_space`; requests for two spaces pending at once name none), or the initiator's own |
| why none is missed | the unmap clears its entries, then reads the set; the hart sets its bit, then reads the tables — a full barrier on both sides, so one sees the other |
| a new space under an old handle | starts with an empty set: its ASID is fresh, or was recycled behind a flush of every hart |

## Proof and numbers

Markers: `KSELFTEST: tlb shootdown targeted ok (harts= ran= reached= left= spared=)` — a space
no hart read through reaches nobody, the one hart recorded is reached, acknowledges and leaves
the set; `KSELFTEST: exec image reject ok (…)` — the seal refuses a writable mapper, a sealed
object a writer; `KSELFTEST: vm map reject ok`; `KSELFTEST: vmo purge ok (… reject=…,mapped)`;
`KSELFTEST: vmo copy ok (reject=seal,unlock,destroy,sealed,unlocked)` — a copy in flight against
the three, and the two states against a copy.
Host: `cap/tests_maps.rs`, `va_space_tests.rs`, `mm/hart_spaces.rs`.

The boot-end fence's lines (twice: the boot window, the steady window):

| line | reads as |
|---|---|
| `KINIT: mm faults (served= longest_us=)` | user page faults served in the window and the longest first fill |
| `KINIT: mm magazines (harts= held= served= refills= flushed=)` | frames served from the magazines against the refills; `flushed`: a dry pool took them back |
| `KINIT: tlb shootdowns (all= space= reached=)` | shootdowns of every hart, for one space, and the harts the latter reached |
| `KINIT: tlb slow ack hart= … sent= soft_traps= in_loop= activity=` | a shootdown's round (100 ms) ended without that hart's acknowledgement (the first few) |
| `KINIT: long call <us> cpu<n> nr=<syscall>` | a syscall ran above 10 ms from its entry to its end (the first few) |
| `SELFTEST: fault scale (threads= pages= one_us= all_us= x10=)` | fresh pages touched by one thread, then by one per CPU; `x10` the rates' factor in tenths — the board's number (gate: ≥ 0.9 × the zero-fill scale of the same boot; the board reads 12–13, the path is bound by memory), an emulation shares host cores |

A `KINIT: lock stall … act=[…]` line names the first eight CPUs' activity tags. A tag is hex, the
low byte the class, above it the detail: `1` in a trap (syscall number or cause), `2`/`3` a
create's zero or copy, `4` idle, `6` spinning for a lock (detail: its address without the top
byte), `7` waiting for shootdown acks (epoch), `a` arming the timer, `b` an unmap (1 clear,
shootdown and forget, 3 reclaim), `c` holding the timer table (detail: its operation).
