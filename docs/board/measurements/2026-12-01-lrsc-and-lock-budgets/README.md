<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# 2026-12-01 — what a neighbour does to an LR/SC, and what the lock classes cost (TASK-0330 P10)

Status: **measured on the board (`board--2026-12-01T09-14-07`, image `dev-8fa917cc`, eight harts).
28 windows of 10 s under the operator's stress test — not the 200 the cycle asked for.**

## LR/SC

The boot hart adds to a word, one LR/SC attempt at a time, for at most 50 ms, while seven harts do
one thing (`core/smp/lrsc.rs`):

| the seven harts | attempts | stores that took | time |
|---|---|---|---|
| write a word of the same line | 39168 | **0** | 50.1 ms (the bound) |
| write a word of another line | 20000 | 20000 | 0.24 ms |
| read a word of the same line | 20000 | 20000 | 4.7 ms |

- A steady stream of writes into a line starves an LR/SC in it completely. The mechanism of cycle
  5's hang, inferred until now, exists on this core.
- Reads never break a reservation; they make an attempt 20 times slower. A waiter that only reads
  (RFC-0102's spin discipline) is safe.
- The emulator does not show it: 20000 of 20000 in every mode.
- The first form of this measurement hung three boots (`board--2026-12-01T08-53-55`, no picture):
  the compiler makes of a `compare_exchange`, weak or not, a loop that ends only when the store
  takes, so a bound around it is never reached.

## Lock classes, longest over the kept windows (hold / wait, us)

| class | measured | budget | longest holder |
|---|---|---|---|
| registry | 40 / 0 | 150 / 200 | |
| process | 31 / 0 | 50 / 200 | |
| space | **781 / 292** | 100 / 200 | squeeze 781, fault 614, unmap 408 (45 times) |
| object | 87 / 41 | 100 / 200 | |
| ipc | **356** / 173 | 200 / 200 | the timer trap |
| thread | **193** / 21 | 150 / 200 | the timer trap, `waitset_wait` |
| runq | 45 / 19 | 50 / 200 | |
| leaf | **78 / 63** | 25 / 50 | `vmo_runs`, fault, `vmo_write`, `vmo_create` |
| console | 26 / 9 | 1000 / 200 | |

21 of 28 windows were over a budget, 0 stalls. The memory-object lock's longest wait is 41 us over
1.24 million takes: the operator's bound for a split per object is 200 us.

Causes, found after the run: the squeeze held the space for its whole batch; the unmap for every
leaf of its region; the `fault` holds were the crash report printing eight stack lines with the
space held (six of exactly 267 us on the instruction-counted lane, one per report — not a page's
inflate, as first assumed); the leaf holds were a device-reach allocation searching the bank's
bitmap word by word. The operator's rule for the gate: boot and normal use stay inside the
budgets, a stress run may exceed them.

## After the shorter holds

`board--2026-12-01T11-10-44`, image of 10:52, 37 windows of 10 s (about 6 minutes; normal use, then
the operator's stress test; stopped by the operator, "all smooth, windows open faster, closing felt
slower"). Longest over the kept windows (hold / wait, us), with the boot verdict's numbers behind:

| class | before | after | boot verdict after |
|---|---|---|---|
| space | 781 / 292 | 114 / 208 | 114 / 208 |
| leaf | 78 / 63 | 42 / 16 | 17 / 16 |
| ipc | 356 / 173 | 426 / 115 (stress) | 113 / 23 |
| thread | 193 / 21 | 215 / 23 (stress) | 73 / 14 |
| object | 87 / 41 | 128 / 38 | 28 / 38 |

Windows over a budget: 9 of 37, against 21 of 28. The boot verdict is red for one class, the space
(114 over 100 once, waits 208 over 200). The object holds above 100 us are `mm_stats` (syscall 61):
its walk over every object in one hold. 0 stalls, 0 panics. The LR/SC measurement repeated itself:
0 stores of the same-line attempts took, 20000 of 20000 in the other modes.
Not proven: 200 windows (cycle 5 hung near its 180th); closing: the trace holds no close latency.
