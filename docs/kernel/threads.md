---
schema: 1
title: "Threads of a process"
role: reference
subsystem: kernel
sources: [source/kernel/neuron/src/syscall/api/thread.rs, source/kernel/neuron/src/thread_rules.rs, source/kernel/neuron/src/futex.rs, source/kernel/neuron/src/syscall/api/futex.rs, source/kernel/neuron/src/sched/loan.rs, source/libs/nexus-abi/src/syscall/futex.rs]
contracts: [RFC-0124, RFC-0120, ADR-0105, ADR-0102]
verified: 2026-12-09
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# Threads of a process

> **Purpose** — what a thread shares with its process, what is its own, how it starts and ends,
> and how it sleeps on a word.

## What a thread is

A process owns its capabilities, its children and its identity; a thread is not a principal
(ADR-0105). Every thread of a process uses the process's one capability table and sends under
its one service id. A capability is transferred to a process, never into a thread; a thread of
a dying process reaches no table. Compute that must be isolated runs in a worker process.

A thread's own: its registers — the thread pointer `tp` among them, 0 at its start — its
stack, its scheduling record and its id.

## Start, end, join

| Call | What it does |
|---|---|
| `thread_spawn` (75) `(entry, arg0, arg1, stack_bytes, flags = 0)` | starts a thread of the caller's process at `entry`; answers its id |
| `thread_exit` (76) `(status)` | ends the calling thread; the process runs on |
| `wait(id)` | joins a thread of the caller's process: its status, and the stack goes back |

The kernel makes the stack: one region `[guard page | stack]` from its address allocator, pages
committed where they are touched. `stack_bytes` is 16 KiB to 8 MiB; a size outside is refused,
never clamped (`thread_rules.rs`). A store below the stack faults on the guard and ends the
process, the fault line names the thread. `exit` and a fault of any thread end the process.

Library: `nexus_abi::thread::spawn(entry, arg, stack_bytes)`, `thread::exit(status)`. What the
runtime builds on these — the thread control block in `tp`, locks that sleep, the heap's
magazines, the compute pool — is in [../services/runtime.md](../services/runtime.md).

## Waiting on a word

| Call | What it does |
|---|---|
| `futex_wait` (77) `(addr, expected, deadline_ns, flags)` | sleeps while the 32-bit word at `addr` holds `expected` |
| `futex_wake` (78) `(addr, n)` | wakes up to `n` threads that wait on the word; answers how many |

- The key is the caller's address space and the address: no wake crosses spaces.
- A user changes the word, then wakes. A waiter links among the word's waiters, then reads the
  word with no lock held: it sees the new value or is found linked — no order loses the wake.
- The kernel never writes the word. A wake's answer is a mark in the waiter: the blocked call
  runs again when its thread does, and the word may hold the old value once more.
- Refusals: `EAGAIN` the word holds another value; `ETIMEDOUT`; `EFAULT` no aligned, readable
  user word; `EINVAL` an unknown flag; `ESRCH` an owner word that names no owner.
- A wake may be for nothing; the caller looks at its condition again.
- The waiters hang in 64 buckets (lock class `ipc`), linked through their scheduling records: a
  wait allocates nothing. A wake takes 16 a hold and makes them runnable with no lock held.
- A deadline, an exit and a kill take a waiter off its word.

## The owner of a lock

With flag bit 0 the word's low 30 bits name the thread that holds the lock. It runs with the
waiter's time right while the waiter sleeps (`loan::lend_to_owner`, [scheduler.md](scheduler.md)):

- R1 — the owner is another live thread of the waiter's process, else `ESRCH`.
- R2 — a wake takes waiters with a time right first, earliest deadline first, then the others
  as they came.
- R3 — an owner that wakes while its lender still waits on the word gives the right back.

A lock built on it: the word is the holder's id, 0 when free, with a bit above bit 29 for
"someone waits"; taken and released by a compare-and-swap with no syscall while nobody waits.

## Bounds

- 65 536 spawns per boot (scheduling records are not reused); past it a spawn is refused and
  the kernel says so once: `KINIT: task records spent (spawns=65536)`.
- A thread waits on one word at a time.

## Proof

`SELFTEST: thread caps shared ok`, `thread tls ok`, `thread join ok`, `thread stack bounds ok`,
`thread stack guard ok`, `thread exit ends process ok`, `futex ok`, `futex refusals ok`,
`futex owner ok`; `KSELFTEST: futex pi ok`; `just test-kernel` (the wake order, the keys, no
lost wake over every interleaving of a waiter and a waker).
