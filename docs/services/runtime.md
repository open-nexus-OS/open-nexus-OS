---
schema: 1
title: "The runtime of a service: threads, locks, the heap, the pool"
role: reference
subsystem: app-platform
sources: [source/libs/nexus-sync, source/libs/nexus-abi/src/syscall/task.rs, source/libs/nexus-service-entry/src/magazine.rs, source/libs/nexus-service-entry/src/freelist.rs, source/libs/nexus-service-entry/src/scope_owner.rs, source/libs/nexus-service-entry/src/os/global_alloc.rs, source/libs/nexus-service-entry/src/os/frame_arena.rs, source/libs/nexus-workpool/src/pool.rs, userspace/nexus-ipc/src/exchange.rs, userspace/nexus-ipc/src/reply_rule.rs, userspace/nexus-ipc/src/service_loop.rs, userspace/nexus-ipc/src/service_loop/kernel.rs]
contracts: [RFC-0124, ADR-0105, ADR-0065, ADR-0046]
verified: 2026-12-28
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# The runtime of a service: threads, locks, the heap, the pool

> **Purpose** — what a service gets when it starts a second thread: locks that sleep, a heap
> that scales, a reply inbox of its own, and one compute pool.
> **Kernel side** — [../kernel/threads.md](../kernel/threads.md) (thread start, the wait on a word,
> the owner loan).

## A thread's control block

Every thread has one control block (`nexus_abi::thread::Tcb`), named by its register `tp`. The
kernel starts a thread with `tp` 0; the library's trampoline places the block at the top of the
thread's own stack, zeroed, before the thread's function runs. The first thread of a process
uses a static one, installed at its first use.

| In the block | Who uses it |
|---|---|
| the thread's id (asked once) | the locks' owner word |
| a reply channel of its own | `nexus_ipc::exchange` |
| 128 heap words | the allocator's magazines |

`thread::exit` runs the heap's hook and closes the thread's reply channel before the thread
ends. A program does not write `tp`.

## Locks and threads (`nexus-sync`)

| Type | What it is |
|---|---|
| `Mutex<T>` | one word: the holder's thread id, and a bit when someone waits |
| `Condvar` | a sequence word and a count of waiters |
| `Once` | runs a closure once; the others sleep until it is done |
| `thread::spawn(f)` → `JoinHandle<T>` | a thread on a kernel-made stack (256 KiB, or `spawn_with_stack`); `join` returns the closure's value |
| `word::{wait, wake}` | the sleep on a word itself, for a structure that is not a lock |

- A lock or unlock without contention is one atomic operation: no syscall
  (`nexus_sync::kernel_waits()` counts the ones made). So is a notify to nobody and a done `Once`.
- A contended lock sleeps on its word (`futex_wait`) and names its holder: the kernel lets the
  holder run with the waiter's time right (RFC-0124 §3). Unlock wakes one; a woken thread
  competes for the lock again (no hand-off).
- No lock spins. `SpinLock` is retired.
- A lock whose holder ended panics its waiter: the word names a thread that will never unlock.
- One algorithm on the device and on the host. Only the sleep differs: the kernel's wait on the
  device, a waiter table over the standard library on the host — the host tests run the
  device's locks.

## The service loop (`nexus_ipc::service_loop`)

A service declares what wakes it and runs one loop that never returns:

```rust
ServiceLoop::new("clipboardd", slots::clipboardd::SERVER, on_request).run(&mut state)
```

- **Request endpoint only:** the blocking one-trap form — the answer to one request rides out
  with the wait for the next (`serve_next`).
- **Notify endpoints and deadline sources** (`.with_notifies([...])`, `.with_deadlines(timer,
  [...])`): one waitset (at most 16 members, checked when the loop is built) and ONE one-shot
  timer. A deadline source names its kind (`Protocol`, `Device`, `Design`, `Lifecycle`), its
  slack and `next(&state)`; the loop arms the timer at the earliest `next + slack` and a fire
  runs every source already due — never before its `next`. Requests are answered at once there.
  `.on_notify_closed(hook)` tells a service that the last sender of a notify endpoint is gone: a
  driver behind another service hears that one's death there and needs no clock for it.
  `.wiping_frames()` clears each handled frame from the loop's receive buffer: for a service
  whose requests or notify answers carry secrets.
- **Errors:** a transient receive error goes back to the blocking wait. A disconnected request
  endpoint or 64 failed receives in a row (an endpoint defect) end the service with one line and
  `exit`; its supervisor decides. A client's bad request never ends it. A reply capability the
  handler neither answers nor takes is closed.
- **No yield anywhere:** a halt parks on a word nobody wakes (`nexus_abi::futex::park_forever`),
  a long computation is preempted, a driver waits on its interrupt plus its watchdog.
  `scripts/check-wait-not-poll.sh` holds yields and self-bound timers at the ratchet
  `config/wait-not-poll-ratchet.txt`.

## Service calls from more than one thread

A reply inbox belongs to one thread. The declared `@reply` inbox is the process's first
thread's. Any other thread that starts an exchange (`call_into`, `call_matching`, `send_call`)
gets a reply channel of its own — minted from init's factory at its first exchange, kept in its
control block, closed at its end (`exchange::reply_of`; the decision alone is `reply_rule.rs`).

- Two threads on one inbox would receive each other's answers; an exchange that names the
  declared inbox from another thread is refused (`Unsupported`).
- Minting stays allow-listed per identity in init (deny by default). A thread of a process that
  may not mint is refused its exchange; it never falls back to the shared inbox.
- Route asks on the control channel are serialised: one ask at a time per process.

## The heap

Every service has one heap ([ADR-0065](../adr/0065-app-host-frame-phase-allocates-from-a-generation-arena.md)):
size classes of 16 B to 2 KiB, a large list above, growth extents below, and — opt-in — a frame
arena. It is no fixed region ([ADR-0118](../adr/0118-a-process-pays-for-the-memory-objects-it-creates-an-apps-limit-is-a-fact-of-its-birth.md)):

- It starts with 1 MiB of the image. A request that does not fit maps one more extent, and the heap
  doubles; a step the kernel refuses is halved, down to what the request needs.
- A request of 1 MiB or more is a mapping of its own. Its free gives it back to the kernel. Extents
  stay: freed blocks serve the next requests.
- What bounds it is the process's memory limit, given at its birth. An app gets a quarter of the
  machine, at least 64 MiB; more when its manifest declares `memory_mib`. A service has none.
- A refusal has a name: the kernel's `KINIT: mm limit (pid= sid= want= charged= limit= n=)` and the
  heap's `alloc-fail svc= … why=limit|pool|table|slots …`. An allocation that cannot fail ends the
  process with status -12.

| Where a class block is | Who touches it | Lock |
|---|---|---|
| handed out | its owner | — |
| a thread's magazine (15 a class, in its control block) | that thread | none |
| a central list | any thread | the heap's `Mutex` |

- An allocation pops the thread's magazine; a free pushes. An empty magazine brings a batch of
  8 from the central list under the lock; a full one gives half back; a thread's end gives
  everything back.
- A block is in exactly one of the three places. One atomic bit per block slot is set exactly
  while the block is not handed out: a free claims the bit first, so a double free is refused
  whichever threads are involved — of two frees racing for one block exactly one is granted.
  A refused free prints `SELFTEST: alloc free refused FAIL (svc=… why=twice|foreign …)` once.
- A block freed by another thread than its allocator's simply parks in the freeing thread's
  magazine; the central lists are the exchange.
- **An arena scope belongs to the thread that opened it.** Only that thread's allocations are
  placed in the arena, only it closes or abandons the scope. A thread that allocates while
  another thread's scope is open gets the base heap; a thread that asks for a region whose scope
  is another's gets a guard that changes nothing. A thread that ends with a scope open abandons it.

## The compute pool (`nexus-workpool`)

One pool per process, a worker per CPU the process may run on
([../kernel/topology.md](../kernel/topology.md)). Two words of the process's memory coordinate it:

| Word | Who sleeps on it | Who moves it |
|---|---|---|
| job: the sequence number of the job posted last | a worker, while it names the job it ran last | a post, which wakes all |
| done: the workers checked in for the job | the caller | each worker; the last wakes the caller |

- The pool holds no kernel object. Starting the threads is the only step of `init` that can fail
  (`PoolError::Spawn`); the pool is then poisoned for good.
- One job at a time: a second submit is refused (`Busy`), never queued.
- `run` with a deadline that passes answers `Timeout` and poisons the pool — its workers may
  still write. A scoped job (`paint_bands`) is joined without a deadline.
- Workers run in the fair class, placed by load; they bind no reservation.
- The same code runs on the host: the host tests run real pools of 1 to 16 workers.

## Proof

| What | Where |
|---|---|
| the service loop: deadlines within slack and never early, coalesced; an endpoint defect ends the service, a client error does not | `cargo test -p nexus-ipc service_loop` (`test_reject_serve_loop_continues_after_endpoint_defect`); `just wait-not-poll` |
| locks, condition, once, join; no syscall without contention | `cargo test -p nexus-sync`; `SELFTEST: thread lib ok` |
| a reply inbox per thread; no fallback to the shared one | `cargo test -p nexus-ipc reply_rule` (`test_reject_two_threads_share_a_reply_inbox`, `test_reject_a_thread_that_may_not_mint`); `SELFTEST: thread reply inbox ok` |
| a block is in exactly one place; double free across threads refused | `cargo test -p nexus-service-entry` (also under miri) |
| arena placement from another thread refused | `scope_owner` tests |
| the heap steady under threads that free each other's blocks | `SELFTEST: heap steady ok` |
| the heap grows past 64 MiB and gives back; past the limit it is refused by name and serves on | `cargo test -p nexus-service-entry carve`; `SELFTEST: heap 32m ok`, `heap limit refuse ok`; on 1 GiB `heap grow 256m ok` |
| `workers=1 ≡ workers=N`, the bounded contract | `cargo test -p nexus-workpool`; `SELFTEST: workpool determinism ok`, `bounded ok`, `sized ok` |
| scaling (read on the board) | `SELFTEST: alloc scale (…)`, `SELFTEST: workpool scale (…)` |
