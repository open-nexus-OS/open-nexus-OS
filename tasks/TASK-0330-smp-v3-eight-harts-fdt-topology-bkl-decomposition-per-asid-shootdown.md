---
schema: 1
id: TASK-0330
title: "SMP v3: n harts from the FDT (boot-sized per-hart state, 64-bit CpuSet ABI, MAX_CPUS deleted) + cluster topology, per-hart PLIC/IRQ affinity, the IPC router and the address spaces out of the BKL, per-ASID shootdown"
status: done
status_note: "recut 2026-10-06 to the end state; P0 seeded 2026-11-09 (W46), the phases after P0 are planned in the repo"
owner: ["@kernel-team"]
created: 2026-09-21
updated: 2026-12-17
subsystem: kernel
kind: service
novelty: variant
estimate: 11
started: 2026-11-10
done: 2026-12-06
active_days: 14
dates_source: recorded
variance_note: "estimate 11, 14 active: the lock's deletion (P10) took three board cycles for holds only eight harts show (usage reads, a console line inside the enqueue, the timer table across a tick's sends); one hart on QEMU never printed them"
goal:
  metric: "longest wait for a kernel lock on the board with 8 harts loaded; share of wall time the kernel lock is held"
  baseline: "max wait 10693 us (cpu2 behind vmo_runs) and the lock held 34 % of a 10 s window: vmo_runs 2.5 s at 1.9 ms a call, IPC 0.66 s in 121k takes, faults 0.12 s (loaded K4 series, build/logs/board--2026-11-23T18-35-25); harts=8 clusters=2 online since P1"
  target: "no kernel lock: every lock class's longest wait <= 200 us at 8 harts loaded, no syscall named as a kernel-lock holder, KSELFTEST: smp online ok harts=8 clusters=2 stays"
  instrument: "KINIT: bkl held us / bkl top sum / bkl long wait lines, then KSELFTEST: lock budgets (core/trap/lock_stats.rs, lock_share.rs)"
  result: "no kernel lock exists (deleted, names retired); on the board at 8 harts the boot-fence verdict is KSELFTEST: lock budgets ok — longest wait for any lock 109 us (space), longest hold 90 us, stalls=0 through a 60-window stress run (board--2026-12-06T19-01-34, board--2026-12-06T17-25-15); test-all not run for P10 (operator closed on the board gate)"
consumer: hardware-network/L8.3
depends_on: []
follow_ups: []
implements: [RFC-0102, RFC-0118]
links:
  - label: "Execution order (the lane this belongs to)"
    target: tasks/milestones/hardware-network.md
  - label: Playbook
    target: CLAUDE.md
  - label: "Lock classes and budgets"
    target: "docs/adr/0049-bkl-lockclass-and-softrt-cpu-placement.md, source/kernel/neuron/src/core/trap/budgets.rs"
  - label: "Per-hart EDT"
    target: docs/adr/0052-per-hart-earliest-deadline-timer-and-affinity-respecting-steal.md
  - label: "Scheduler half"
    target: "tasks/TASK-0306-ui-responsiveness-input-integrity-smp-rendezvous.md (Phase 3)"
  - label: "IPC fastpath numbers to hold"
    target: docs/rfcs/RFC-0096-ipc-performance-contract-v2-call-reply-recv-fastpath.md
  - label: "Gate consumer"
    target: tasks/TRACK-TIME-AS-RESOURCE.md
  - label: "RFC/ADR seeds (at P0)"
    target: "RFC-0102 SMP lock decomposition, the cluster-aware spreading ADR and the BKL split-order ADR (from R9) at the next free numbers when seeded — 0072 and 0073 were taken meanwhile (GPU programs 2026-10-15; object lifetime / death as an event 2026-10-20)"
phases:
  - id: P0
    story: "today's SMP baseline is measured after layers 6 and 8: harts online, the BKL's holds and waits with their top holders, the lost-hart rate, and the MAX_CPUS inventory re-checked against the code TASK-0352 changed"
    state: done
    gate: "board: KGATE: smp bringup and bkl budget lines logged (harts online N of 8, max_hold, max_wait, top 3 holders in ms), the kernel lock's hold split by subsystem (scheduler, IPC router, address spaces, fault path), the wake-to-run histogram per class, the cost of a resched IPI, the harts' clock against the stock system's and the tree's riscv,isa line; QEMU: 10 boots at -smp 8 with the lost-hart count; the S0 inventory table updated with the count of MAX_CPUS-sized statics and literal masks left; the hypotheses H1-H8 judged in docs/board/measurements/2026-11-10-smp-baseline (the split order's ADR is P5's, read from the boot after it)"
    started: 2026-11-10
    done: 2026-11-11
    evidence: build/logs/board--2026-11-11T09-05-45
    note: "2026-11-11 board: 4 of 8 harts, the lock held 96 % of the window (8.55 s of 8.94 s): ipc 64 % (receive id=18 alone 58 %, 144.7 us per take), sched 12 % (a yield loop, 70 000 a second), mm 11 % (id=60 commits under the lock, 1.46 ms per take), caps 5 %; interactive ready latency mean 1.5 ms, 55 % above 1 ms; harts at the stock clock (803 us = 803 us); f/d/v on all eight; ipc call rt=25us; H2 and H4 refuted, H1 H3 H5 H6 H7 H8 hold"
  - id: P1
    story: "every hart the device tree names runs: per-hart state comes from a boot slab sized by the tree, a CPU set is 64 bits wide in the ABI, MAX_CPUS is deleted, the cluster topology is exported, every hart has its PLIC context from the tree, and a hart that failed to start is started again at its physical address"
    state: done
    gate: "host: the topology equals the goldens of bpi-f3.dtb and virt.dtb, CpuSet and pin rejects; QEMU: ci-os-smp green and 0 lost harts in 10 boots at -smp 8; board: KSELFTEST: smp online ok harts=8 clusters=2, per-hart state ok (harts=8 unsized=0) and plic ctx ok on every CPU; retired-name gate for MAX_CPUS"
    started: 2026-11-11
    done: 2026-11-12
    evidence: build/logs/board--2026-11-12T10-55-43
    note: "committed ee10ce1a (2026-11-12). QEMU: ci-os-smp1 green (build/logs/smp1--2026-11-11T18-30-48), ci-os-smp green on the final tree (smp--2026-11-11T19-13-04), 10 of 10 boots at -smp 8 with all eight harts online, 0 lost, 0 panics (T18-34-13..T19-02-21; lane 8 green, 2 red on the lock budget at eight emulated harts). Board (build dev-c22532d5): KSELFTEST: smp online ok harts=8 clusters=2, per-hart state ok (harts=8 unsized=0), plic ctx cpu0..7 ok, init: affinity applied n=0x1f fail=0x0 online=0xff, bkl budget ok (max_wait=2476us max_hold=1ms), ipc call budget ok (rt=32us), not one bkl long wait/hold line. Retired-name gate green. Record: docs/board/measurements/2026-11-11-n-harts. The interrupt that follows its driver's home CPU was cut out of this phase on 2026-11-12 (operator): it is P8"
  - id: P2
    story: "an IPC between two services on two harts waits for no third: an endpoint, a waitset and a fence each carry their own lock, a process's capability table its own, and a call lends the caller's time right to the thread that serves it"
    state: done
    gate: "host: lock-rank tests for the IPC objects; QEMU: the -smp 8 stress lane green; board: KSELFTEST: ipc call budget ok (rt <= 64 us) measured on every hart and no IPC syscall among the kernel lock's holders"
    started: 2026-11-18
    done: 2026-11-27
    evidence: build/logs/board--2026-11-27T08-56-11
    note: "queued behind the sprint's proving and building phases (operator, 2026-11-18). No longer blocked on TASK-0363 (done 2026-11-18: the run queues are off the kernel lock). On a multi-hart QEMU lane 'KSELFTEST: ipc call budget' fails (rt 821-952 us at 8 harts, smp--2026-11-18). 2026-11-20 back to the backlog (cleanup, operator: blocked and not worked on = backlog)."
  - id: P3
    story: "a page fault and a mapping on one hart wait for no other process's address space: a lock per address space, frames from a per-hart magazine, and a shootdown reaches only the harts that ran the address space"
    state: done
    gate: "KSELFTEST: tlb shootdown targeted ok (harts reached <= harts that ran the ASID, counted); board: the fault path's longest hold below 100 us and 8 threads touching fresh pages reach >= 0.9x the memory's own scaling (SELFTEST: fault scale x10 >= 0.9 * SELFTEST: zero scale x10 — the board's DRAM writes scale 1.2x from one hart to eight, operator 2026-11-26)"
    started: 2026-11-24
    done: 2026-11-26
    evidence: build/logs/board--2026-11-26T12-59-10
    note: "CORRECTED 2026-11-30 (operator): the story promised a lock per memory object too; it was never built. All memory objects share one unranked lock (mm/vmo.rs TABLE), not measured as a class; P10 measures it at 8 harts, a wait above 200 us makes the split per object part of P10. The gate does not test it. Older: first step (ADR-0098) vmo_runs stops walking an object under the lock (0.4-1.5 ms per call, 234-795 ms per 10 s window on the board; number: no hold above 100 us); second (2026-11-11) a fault zeroed its frame under the kernel lock (QEMU: 44-155 ms waits, docs/board/measurements/2026-11-11-n-harts; 'KINIT: fault long step=fill')"
  - id: P4
    story: "the hot kernel paths take no global lock: IPC, faults, mappings, timers, the console, a capability's clone and close, the interrupts from user mode, the deadline walk and the idle loops run under ranked per-object locks, a wrong lock order is refused by the rank check in debug builds, and a spinning waiter never starves a holder on the board"
    state: done
    gate: "board: KINIT: bkl top sum without ids 80 and 82, id 87 <= 1 ms per 10 s window; KSELFTEST: bkl budget ok with max_wait <= 5 ms and max_hold <= 2 ms; no KINIT: bkl stall; 10 window closes without a hang; QEMU: the lock_rank_check lane and smp8 green"
    started: 2026-11-25
    done: 2026-11-30
    evidence: build/logs/board--2026-11-30T09-42-36
    note: "board cycle 6 (2026-11-30, dev-82e3bc7e): bkl budget ok max_wait=950us max_hold=0ms, no stall, ids 80/82 gone, 87 107us per window, ipc class max_hold 55-182us, idle delivery caps 2.7-5.9us. Windows: the operator's stress test, over 60 windows, no hang (operator 2026-11-30); the trace was full (983102 bytes, about 15 windows) and does not show it. Cause (inferred) and fix of cycle 5's hang: RFC-0102 spin discipline"
  - id: P5
    story: "a blocking receive and a capability close cost what they touch, not what the system holds: an endpoint and a memory object count the capabilities that name them (for an endpoint: send, receive, any) where one is installed, moved into a message, received or dropped, and no path walks another process's capability table — built right after P0, before the split order is decided, so the order is not read from a scan"
    state: done
    gate: "host: the counts equal a census after 10 000 random capability operations (model test) and the census walk is deleted (retired-name gate endpoint_census); one-hart lane (instruction-counted): KINIT: bkl held us / bkl takes per take ipc <= 15 us and caps <= 25 us (were 57 and 106, build/logs/smp1--2026-11-10T17-43-51); board: per take ipc <= 16.4 us and caps <= 23.9 us (a quarter of 65.7 and 95.5, build/logs/board--2026-11-11T09-05-45); the split order written as an ADR from that boot"
    started: 2026-11-11
    done: 2026-11-11
    evidence: build/logs/board--2026-11-11T11-05-00
    note: "board: ipc 3.3 us and caps below 25 us per take with the desktop in use; the split order is ADR-0098 (idle loop and run queues, IPC, memory), written from ten 10 s windows"
  - id: P6
    story: "a hart that has no task runs on the kernel's own address space, and a space a hart still runs on is never freed: a task killed by a fault or by an order leaves no hart on its page table when its reap frees it"
    state: done
    gate: "host: test_reject_a_free_while_any_hart_still_runs_on_the_space; QEMU 4 harts without a network device: 0 kernel page faults in 10 boots (was 1 in 4, build/logs repro 2026-11-11) and KSELFTEST: address space held by hart ok on every lane; board: 5 of 5 boots reach the desktop with a working pointer (were 1 of 5, build/logs/board--2026-11-11T11-22-31) and no KSELFTEST: address space free FAIL"
    started: 2026-11-11
    done: 2026-11-11
    evidence: build/logs/board--2026-11-11T13-43-55
    note: "gate met: host test green; QEMU 4 harts without a network device 10 of 10 boots with no kernel page fault and the marker (build/logs/smp4-nonet--2026-11-11-after; was 1 fault in 4, …-before) — the boots stand at the harness's network phase at their timeout, which waits for the withheld network owner on this artificial machine (the full profile on a machine without the plane); board 6 of 6 boots complete, no address space free FAIL (dev-0cdd0c91); ci-os-smp1 green (build/logs/smp1--2026-11-11T13-37-48)"
  - id: P7
    story: "a kernel that faults or panics says where and the words survive: the fault line (hart, sepc, stval, cause) is on the console before the panic text, and on the board the console ring outlives the reset so the next boot appends the dead boot's last lines to the trace"
    state: done
    gate: "QEMU: a lane with a forced kernel page fault shows KPGF hart= sepc= stval= before PANIC (the line was missing at the 2026-11-11 fault, the panic text garbled); board: after a forced panic the next boot's trace carries the dead boot's last 20 console lines"
    started: 2026-11-23
    done: 2026-11-26
    evidence: build/logs/board--2026-11-26T10-39-10
    note: "found 2026-11-11: four frozen boots left no kernel word in the trace — blkd writes the ring every 250 ms, a dead kernel never reaches the disk; the cause was found by reproducing on QEMU instead"
  - id: P8
    story: "a device interrupt is taken on the hart its driver runs on: a bound line is enabled in exactly one PLIC context — its driver thread's home CPU's — and follows the thread when it is pinned elsewhere or migrates, a claim is completed in the context that claimed it, every hart unmasks the external interrupt and delivers what it claimed, and a CPU the tree names no context for is never chosen"
    state: done
    gate: "host: the line-route rules (one context at a time, a move under an outstanding claim waits for its completion, completion in the claiming context, the target is an online CPU with a context) incl. test_reject_*; QEMU: ci-os-smp green with KSELFTEST: irq off boot hart ok (a bound line delivered on a CPU other than 0; today 0 lines, every binding goes to CPU 0 and only CPU 0 unmasks the external interrupt) and ci-os-smp1 green without it; board: KSELFTEST: irq off boot hart ok and board-visible ladder complete with input and storage working"
    started: 2026-11-12
    done: 2026-11-12
    evidence: build/logs/board--2026-11-12T12-31-01
    note: "built 2026-11-12, gate met, waiting for the commit. Host: core/irq_route.rs, 10 tests (one context at a time, a move under a claim waits for its completion, completion where the claim was made, target online and with a context, a dead driver's line released, 10 000 random events against a controller as specified); 280 kernel host tests green. QEMU: ci-os-smp1 green without the line (build/logs/smp1--2026-11-12T11-53-14), ci-os-smp green on the first attempt with KSELFTEST: irq off boot hart ok (cpu=1 irq=5) (smp--2026-11-12T11-56-27, the block device's line), three boots at -smp 8 green with the line on cpu 2, 7 and 6 (T11-58-47..T12-03-59). Board (build dev-0f0ef702, board--2026-11-12T12-31-01): KSELFTEST: irq off boot hart ok (cpu=6 irq=101) — the storage host; ladder complete at 109 rungs (three added: per-hart state, smp online, irq off boot hart), storage on the host controller, keyboard and pointer live, bkl budget ok (max_wait=416us). check, diag, dep-gate green. Record: docs/board/measurements/2026-11-11-n-harts (last section). Cut from P1 on 2026-11-12 (operator)"
  - id: P9
    story: "a call between two threads on one hart costs what it did before the SMP lane: the round trip that crept from 47 to 65 us on QEMU (2026-11-09 -> 2026-11-27) is measured part by part, and what was added without need is cut"
    state: dropped
    gate: "headless: KSELFTEST: ipc call budget ok with rt <= 56 us (budget 64) in three runs; board: KSELFTEST: ipc call budget ok and KINIT: ipc call rt by hart trivial_fastest_us <= 64 on every hart with trivial calls"
    started: 2026-11-27
    evidence: build/logs/headless--2026-11-27T11-38-40
    note: "operator 2026-11-27: stopped at the time-box, QEMU probe re-baselined to 72 us (RFC-0096). CORRECTED twice on 2026-11-30: the report 'nothing big hidden' had explained only 19 of 66 us, and 'TLB flush ruled out' was invalid — the one-hart lane counts instructions (icount, 1 us = 500), it cannot see a flush. A traced call burst of the same shape (server not identified): about 33 000 instructions a round over some fifteen kernel entries and scheduler passes and about fifty lock takes; the call body took 23 locks, now 15"
  - id: P10
    story: "no kernel path takes a global lock: a process's exit, the telemetry syscall and the task table leave the kernel lock, the kernel lock and its guard are deleted, and every lock class has a budget the boot gate judges"
    state: done
    gate: "retired-name gate for KERNEL_LOCK and KernelGuard; board: KSELFTEST: lock budgets ok for every class at 8 harts; the smp8 lane part of test-all and test-all green"
    started: 2026-11-30
    done: 2026-12-06
    evidence: build/logs/board--2026-12-06T19-01-34
    note: "split from P4 on 2026-11-30; built whole, two board cycles, estimate P50 7 d / P85 11 d (operator 2026-11-30, design build/agents/architect-p10-kernel-lock-deletion-2026-11-30.md). Memory objects share one unranked lock (mm/vmo.rs), although P3's story says one per object: measured as class Object at 8 harts, a wait above 200 us makes the split per object part of P10. Older findings: the telemetry operation (by=48) formats its report under the lock, 21-36 ms on a two-hart boot (2026-11-11); exit (by=11) leads the holders at boot since 2026-11-27"
  - id: P11
    story: "a lock held or waited on longer than its class's budget names where it was taken: the board's intermittent lock-budget FAIL (7 of 25 board runs, one class just over, mostly leaf 26-45 us) gets its site, and the fix decided per site removes it"
    state: done
    gate: "host: lock_budget record tests incl. test_reject_a_drain_reading_a_claimed_record, judge unchanged; just lint-kernel, diag, check; QEMU one-hart lane per-call numbers not above baseline, a multi-hart lane: every KINIT: lock long hold line ends in at=<file>:<line>, a KINIT: lock long wait line with turns>0; board (TASK-0299's cycle): every long-hold line carries at= (met, board--2026-12-17T11-12-47: ipc hold at timer.rs:184, thread hold at task/wake.rs:172, space wait at mm/address_space.rs:370). The sites' fixes (architect 2026-12-17, operator: both in this phase): Scheduler::purge follows the record's owner word (host: test_reject_a_purge_on_a_stale_owner; smp lane wake_enq_ticks mean <= 65, half of 130; board mean <= 45, thread hold <= 75, best effort) and RankedLock takes by ticket (host: waiters_take_in_the_order_they_arrived, test_reject_a_try_while_another_waits, test_reject_a_bounded_take_that_would_queue; multi-hart lane stalls=0 and wall time within 15 % of 165 s; board: every wait within budget, space wait <= 100 best effort, fault scale x10 >= 12); ten board cycles with KSELFTEST: lock budgets ok"
    started: 2026-12-16
    done: 2026-12-17
    evidence: build/logs/board--2026-12-17T15-07-48
    note: "closed 2026-12-17 on the operator's word (best effort, three clean board cycles of the ten asked: board--2026-12-17T14-07-54, 14-26-12, 15-07-48): KSELFTEST: lock budgets ok in each, thread hold 18-69 us (was 153), ipc hold 33-115 (was 259), space wait 21-25 (was 275), wake_enq_ticks mean 18-20 (was 124-133), fault scale x10 12-13, stalls=0 over=0 in every window. Not done here: the frame pool's refill hold (one 25 us leaf line at mm/frame_pool.rs:109, at the budget; the fix is the first row of the 2026-12-16 decision), the timer table's IPI kick behind its release (D3, not needed: no timer.rs hold above budget returned)."
---

> Status (migrated 2026-11-02): Draft (recut 2026-10-06 to the end state — n harts from the FDT, not `MAX_CPUS` 4 → 8; no distributed kernel; seeded 2026-09-21 by the hardware fast track — `tasks/IMPLEMENTATION-ORDER.md`; starts after Block 3)

## Origin

No ledger carried the remaining SMP work: 0012/0012B/0042/0247/0277/0283/0288 are Done, `TASK-0306` Phase 3 (BKL hold) is the scheduler half and stays its own ledger (S2). Minted for target picture S; B/C parts seeded at P0.

## Context

`MAX_CPUS = 4`, per-hart runqueues live inside ONE big kernel lock (`core/trap/runtime.rs`) covering scheduler, tasks, IPC router, address spaces, timers, waitsets and fences; TLB shootdown is a full flush on every hart; PLIC delivery is boot-hart only; the display chain is pinned to cpu0. The board has 8 harts in two clusters.

## Goal

**End state, not a bigger constant** (operator decision 2026-10-06): the hart count comes from
the FDT at boot; every per-hart structure is allocated from a boot slab sized by it; the only
compile-time ceiling is the CPU-set width (`CpuSet` = 64 bits, an ABI with its own RFC, the next free number — replacing the
`u8` affinity mask, the real limit of 8 today); `MAX_CPUS` is deleted with a retired-name gate
(`CPU_MASK_BITS` stays). The cluster topology (`cpu-map`: the board's 2 × 4 harts) is a kernel
model exported to init/execd — no literal masks anywhere in userspace. S1 (this ledger): the
above + PLIC contexts and IRQ affinity on every hart (`KSELFTEST: smp online ok harts=8
clusters=2`, IRQs served off hart 0) + the HSM retry bug fixed (`retry_missing_harts` passes a
virtual start address, `bringup.rs:273`, while the first start uses `virt_to_phys` — the likely
MTTCG "lost hart" flake behind `[profile.smp] SMP="2"`). S3 (`0330B`): IPC router + waitsets out
of the BKL. S4 (`0330C`): address spaces out of the BKL, per-ASID targeted shootdown. S6 (new,
small): the compute-distribution seam — ADR-0074 "jobs travel, capabilities never; one kernel per
machine; brokers compose", pinched `Backend::{Local, Remote}` with `Remote` refused by name, the
job's determinism contract host-tested. **Not a multikernel**: replicating kernel state per core
buys nothing on a coherent 8-hart SoC and costs every cap/task/VMO twice; the scaling the
multikernel principle promises comes from the lock decomposition (S2–S4), and distribution
across machines is a userspace concern (RFC-0028: no remote execution, no capability transfer).

### Measured inventory (S0, 2026-10-06 — what `MAX_CPUS` sizes today; `source/kernel/neuron/src/`)

| Static | Where | Boot-sized in S1 |
|---|---|---|
| `HART_LOCALS` (a `TrapFrame` each, fixed address for `trap.S`, `tp` range check) | `core/smp/mod.rs:95` | stays static at `CPU_MASK_BITS` (≈32 KiB) |
| secondary stacks 3 × 64 KiB in .bss | `core/smp/bringup.rs:42` | per started hart from the frame pool |
| resched/IPI counters, wake hints, timer ticks, steal gate | `core/smp/mod.rs:104-123`, `runtime.rs:30-85` | slab |
| IRQ stash `[[AtomicU64; 16]; N]` | `core/irq.rs:99` | slab (the boot hart's entry before the first trap) |
| PLIC S-contexts | `hal/platform.rs:50` | slab |
| deadline shadow (ADR-0052) | `core/trap/runtime.rs:357` | slab |
| console line buffers | `hal/console_line.rs:52` | slab (boot hart's entry early) |
| TLB mailboxes + activity | `core/smp/tlb.rs:46,70` | slab |
| `Scheduler.cpus`, `TaskTable.current` | `sched/mod.rs:145`, `task/mod.rs:504` | `Vec` from `hart_count()` |
| `affinity_mask: u8`, `ALL_CPUS_MASK` | `task/mod.rs:32,288`, `task/affinity.rs` | `CpuSet(u64)` |
| literal masks `0b0001/0b1111/0b1110`, `0xF`, `MAX_WORKERS = 4`, `1 << (idx & 7)`, `PINCHED_WORKERS = 2` | `init/affinity.rs`, `bootstrap/resume.rs:32`, `execd/sched_recipe.rs:18`, selftest `soaks.rs:21`, `nexus-workpool/pool.rs:29,182`, pinched | from the exported topology; never a worker on the soft-RT hart |

Bring-up today: `start_secondary_harts` loops `1..MAX_CPUS`; the board's harts 4–7 (the whole
second cluster) stay in HSM STOPPED unnamed. Boot hart ≠ 0 is a silent assumption — named as a
FAIL in S1.

## S0 measured (2026-10-10, `docs/board/measurements/2026-10-10-mgs-baseline/`)

- The lock accounting had two faults: tick bounds at the emulator's timebase (the board's
  ">10 ms" bucket counted from 4.2 ms) and a window that counted the call that reset it. Fixed
  with the instrument (`core/trap/lock_stats.rs`, host-tested); the FAIL gate of both lanes
  now reads the kernel's lines.
- Steady state on the board, four harts: `bkl budget ok (max_wait=10615us max_hold=10ms
  nr=16)`; holds above 10 ms: 1; top holders are the two console writes (10.5 ms, 5.0 ms) and
  the IPC call (2.3 ms). Bring-up: 22 ms hold, 48 ms wait, seven console writes of 10–19 ms.
- IPC sends by hart: 80 / 1 / 1969 / 2761.
- Consequence — **S2a, new and first in S2**: console writes leave the kernel lock, the board
  gets its own budget (the constants are the emulator's; the tracked line in
  `config/fail-marker-allow-board.txt` goes with it).
- Still S0's: the warm/cold series for the start hang, before S1 touches the secondary-hart
  start. `-smp 8` ×10 moves to S1's gate (four harts run until `MAX_CPUS` is gone).

## S2a — the console off the kernel lock (Block 4 layer 2, 2026-10-12 → ✅ board 2026-10-13)

- **Three lenses.** Scope: `source/kernel/neuron/src/{console_tx.rs, hal/console_queue.rs,
  hal/platform.rs, core/irq.rs, core/kmain.rs, core/panic.rs, core/trap/handler.rs,
  core/trap/lock_stats.rs, syscall/api/{sched_telemetry,sync_objects}.rs}`, the marker
  `KSELFTEST: console off lock ok (` in `end.toml`, `qemu-test.sh` and `board-test.sh`; out: the
  scheduler lock (S2), the IPC router (S3), the budgets' constants (they stay the emulator's
  until S2 measures the board), any change to what is logged. Invariant: a console byte enters
  the queue only after RFC-0107's ring recorded it and leaves in the ring's order (the trace
  contract stays byte-equal); the queue is bounded and a full queue sends its oldest bytes polled
  before it takes a new one — never a drop, never a reorder; the console's interrupt line is the
  kernel's (`irq_bind` refuses it). Contract: RFC-0107 (the ring), RFC-0098 C3 (the console from
  the tree — its `interrupts` property is what the queue drains on), ADR-0046 (the lock budgets).
- **Measured cause** (S0, `docs/board/measurements/2026-10-10-mgs-baseline/`): the steady state's
  longest lock holders were syscall 16 (10.5 ms) and 44 (5.0 ms) — the console writes — and the
  bring-up's 16–19 ms holds were `nr=44`: a line costs its length in serial time at 115 200 baud,
  under the lock.
- **Built**: `console_tx::TxRing` (8 KiB FIFO, host-tested), `hal::console_queue`: a byte goes
  to the ring, then the queue; the UART's transmitter-empty interrupt (the console node's
  `interrupts`, enabled at the PLIC for the boot hart once the runtime runs) drains a FIFO
  burst per interrupt and turns itself off with the last byte; a full queue sends a burst
  polled first; a panic turns the queue off and drains it before its words; a tree without a
  line drains at the timer tick. `irq_bind` refuses the console's line.
- **Exposed and fixed on the way** (`docs/board/measurements/2026-10-12-console-off-lock/`):
  windowd dropped frames of user intent (text commits, keys, acks, the screenshot's shutter) on a
  full client queue — `WINDOWD: FAIL app event send` — which the console's stall after every
  line had throttled out of sight; `send_app_frame` and `send_desktop_frame` now take the parking
  delivery (`Delivery::Critical`), never dropping. The first cut's byte-wise polled fallback with
  the FIFO on cost 9.6 ms a console syscall on the board (the gate red on a real fault); the
  fallback waits once and writes a burst.
- **Gate**: `KSELFTEST: console off lock ok (max_us= budget_us=1000)` — the longest hold of
  either console syscall in the steady window, REQUIRED on every QEMU lane and in the board's
  headless ladder; its FAIL form is caught by the FAIL gate. Shown red by the measured numbers
  (`lock_stats::tests::test_reject_the_boards_console_holds_against_the_budget`: 10 540 µs
  against 1 000); green on QEMU and the board with the queue.
- **Board** (`docs/board/measurements/2026-10-12-console-off-lock/`): the second cut's interrupt
  never fired on the board (`irq_bursts=0`, gate red at 16 444 µs) — the console UART is a
  PXA-style 16550 whose IER carries a DMA-requests bit (the vendor console transmits by DMA; PLIC
  42 counts zero on the stock system) and whose MCR OUT2 gates the interrupt output. Third cut:
  the DMA bit cleared, OUT2 set, both read back in the boot line; a pusher fills an idle
  transmitter itself and the drain waits for the queue's lock (the queue no longer depends on
  the line's trigger mode). `board--2026-10-13T08-28-06`: `console off lock ok (max_us=273)`,
  `console tx (irq_bursts=2348 kicks=962 full=1059 lock_fallback=0)`, `bkl budget ok
  (max_wait=3050us max_hold=0ms)`, hold histogram `le10ms=0 gt10ms=0` — the first board boot
  with the kernel-lock budget green; its allow-list line is removed. `[PASS] board-visible`
  50 rungs, 7 acks.
- **Handed on**: `KSELFTEST: ipc call budget FAIL (rt=97us budget=64)` on that boot (56/60
  before, QEMU 43 unchanged): the mean of 64 round trips to samgrd under a boot that no longer
  waits for the console, with a shifted hart placement — **S3**'s number (placement, IPI cost),
  tolerated on the board with that reference. The operator's "typing after maximizing is barely
  possible": app-host's frame arena spills on the maximized layout (input path healthy) — the
  memory lane's (TASK-0290 "Input from Block 1").

## S2b — the serial line reads the ring (Block 4 layer 2, 2026-10-18 → ✅ board 2026-10-18)

- **Three lenses.** Scope: `source/kernel/neuron/src/{console_tx.rs, hal/console_queue.rs,
  hal/console_ring.rs, hal/platform.rs, hal/console_line.rs, core/panic.rs,
  core/trap/{fault,handler}.rs, syscall/api/sched_telemetry.rs, lib.rs}`; RFC-0107 (a note: the
  serial line is the ring's reader). Out: the console syscalls' lock class (S2), the line
  discipline, the folding of crash reports (RFC-0068), the console's rate, the interrupt
  routing and the scheduler's stealing (S1–S3), the ring's layout. Invariant: no console write
  waits for the transmitter; the serial line sends the ring's bytes in the ring's order; a line
  the writers lap skips to the oldest byte kept and says so in one line, counted; every QEMU
  lane's trace contract stays byte-equal. Contract: RFC-0107 (the ring), S2a (the interrupt,
  the board's UART registers), ADR-0046 (the lock budgets).
- **Measured cause** (the GPU lane's board cycles 25–26; measurement README "S2b"): every
  bring-up filled S2a's 8 KiB queue (`full=1139`, `max_depth=8192`), and a write into a full
  queue waited for the line with its hart's interrupts off — `debug_write` under the kernel lock
  for its line's serial time (`bkl bring-up burst max_hold=20ms nr=44 gt10ms=41`), a crash
  report of the supervision probe 134 ms on its hart, which held the GPU containment rung's
  teardown for 128 ms (`f_teardown_us=129833` against 1450). The board's serial line has no
  reader: the proof is the ring on the boot disk.
- **Built**: `console_tx::Cursor` (host-tested: the ring's order a burst at a time, nothing past
  the head, the lap skipped to the oldest byte kept, a burst the writers reached while it was
  read not sent, the note's text) replaces the 8 KiB `TxRing`; `hal::console_queue` is the
  line: a write records its byte under the ring's lock and kicks the line after it — an idle
  transmitter filled at once, the transmitter-empty interrupt live while the line owes bytes;
  the switch to reading the ring happens between two bytes under the ring's lock; a panic sends
  what the line owes, polled, then its words; the tick backs up a kick that found the line's
  lock held. Lines `KINIT: console tx (irq_bursts= kicks= behind_max= lapped= lock_fallback=)`,
  `KINIT: user fault reports (n= max_us= total_us=)`.
- **QEMU** (2026-10-18): `headless`, `visible` green, the trace contract byte-equal,
  `behind_max=1 lapped=0`, `user fault reports (n=6 max_us=980)`; the two-hart `smp` lane red
  for its own reasons as before (no new FAIL), its trace contract byte-equal.
- **Gate** (board, H1–H5 of the measurement README): the bring-up's holds no longer the
  console's, `lapped=0` with `behind_max` above the old queue, a crash report below 10 ms, the
  steady console hold as before, the GPU rung's teardown near 1.5 ms.
- **Board** (cycle 27, two boots of one image, `s2b-board-lines.txt`; `[PASS] board-visible`,
  66 rungs, 7 acks on the second boot): `bkl bring-up burst max_wait=1499us max_hold=0ms nr=6
  gt10ms=0` and `1475us … gt10ms=0` (cycle 26: `28868us max_hold=20ms nr=44 gt10ms=41`) — H1;
  `console tx (… behind_max=22491 lapped=0 lock_fallback=0)` and `22249 … lapped=0` — H2; `user
  fault reports (n=6 max_us=3030)` and `3126` against the report's 133.7 ms of serial time — H3;
  `console off lock ok (max_us=249)` and `195` — H4; H5 not decided by an overlap (no report fell
  into the GPU rung; its teardown 1504 and 1501 µs). The two boots agree within a few percent.
  On the way: windowd's GPU context opens in 6.1 ms, not 10 (TASK-0215 P3's H65 corrected: the
  3.4 ms were the bring-up's lock waits); `ipc call budget ok (rt=44us)` in both boots (one
  cycle, not a verdict on its flake). The first boot's screenshot hung after a dragged selection
  — the same signature as 2026-10-14, before S2b; handed to TASK-0215 P4.

## Non-Goals

The scheduler lock itself (`TASK-0306` Phase 3 = S2), the placement policy (`TASK-0042B` = S5), heterogeneous scheduling beyond cluster awareness.

## Packages (from the order file; the P0 rewrite fixes them)

- **S0** — measure: the inventory above; `-smp 8` MTTCG ×10 boots against the retry bug (H1); R9 BKL hold histogram + IPC rate per hart on the board at 4 harts (the baseline the split order follows); the `cpu-map`.
- **S1** (0330) — n harts from the FDT (boot slab, `CpuSet` ABI, `MAX_CPUS` deleted), cluster topology exported, per-hart PLIC contexts, IRQ affinity, retry fix. Gates: host tests (topology vs `bpi-f3.dtb`/`virt.dtb` goldens, `CpuSet` rejects, pin rejects), `ci-os-smp` (2 harts) green, `smp8` best-effort until H1 holds ×10, board `KSELFTEST: smp online ok harts=8 clusters=2` + IRQ-off-boot-hart marker, `board-headless`/`-visible` green, retired-name gate.
- **S3** (0330B, at P0) — IPC router + waitsets off the BKL. Gate: RFC-0096 numbers per hart; time-as-resource gate green.
- **S4** (0330C, at P0) — address spaces off the BKL + per-ASID shootdown. Gate: shootdown-count gate (targeted, not full).
- **S6** (small) — the compute-distribution seam: ADR-0074, pinched `Backend::Remote` declared and refused by name (`test_reject_remote_backend_until_built`), the job's determinism contract over both backends host-tested. No network code; dsoftbus discovery (TASK-0331) is a later dependency.
- **Not in this lane** (operator 2026-10-06: the lane must not grow): the first parallel consumer — the band-parallel CPU present (gpud's executor on the workpool; 30 ms full frame at 1080p, the typing flicker, xhcid starved meanwhile) — rides on S5 under G3/G4 / TASK-0251 finding 6.

## Constraints / invariants (hard requirements)

- **No fake success**: no `*: ready` / `SELFTEST: * ok` markers unless the real behavior happened; a
  human-visible board check is an operator-acked `board-visual:` marker, never prose.
- **The FDT is the one hardware truth**: no address, IRQ, frequency or hart count outside the parser.
- **Firmware blobs** only under `resources/firmware/<device>/` with provenance + license and a gate.
- **Vendor kernel code is reference only**; openly licensed userspace driver code may be ported.
- **Rust hygiene**: no `unwrap`/`expect` on untrusted input; `forbid(unsafe_code)` in userspace crates
  except the one documented MMIO/DMA seam per driver.

## Red flags / decision points

- **RED**: S0's measurements (R9, the `-smp 8` boots, the inventory) are done BEFORE any kernel edit; the split order (ADR-0073) is written from the histogram, not from intuition.
- **RED**: `HART_LOCALS` at the mask width changes `trap.S` layout constants — released only with the `cpu_current_id` fallback counter at 0 on QEMU and the board.
- **YELLOW**: the boot slab must exist before the boot hart's first trap uses the IRQ stash / console line (the boot hart's entry stays static or the slab precedes the first trap).
- **YELLOW**: the board hung twice at the start of SMP scheduling after warm resets (2026-10-09,
  image `dev-e5b3a848`, kernel unchanged since a good boot that day): the rescued console ring
  ends mid-line after `KINIT: cpu0 sched loop` with cpu2's line missing, before init's first
  line; a cold power cycle booted. Evidence and reading:
  `docs/board/measurements/2026-10-09-smp-start-hang/`. S0 measures it (warm vs cold, ×N boots)
  before S1 touches the secondary-hart start.
- **GREEN**: —

## Definition of Done

Filled at P0 from the order file's gates: host tests → QEMU profile → board lane marker(s), old
mechanism deleted with a gate against its return, docs sweep (CHANGELOG, board, RFC/ADR status).
