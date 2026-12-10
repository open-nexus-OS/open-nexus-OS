---
schema: 1
id: RFC-0125
title: "The shared ring: one single-producer/single-consumer ring over a shared memory object, one notify per direction, no kernel call per item"
status: draft
owners: ["@runtime"]
created: 2026-12-09
subsystem: kernel
tasks: [TASK-0375]
depends_on: [RFC-0033, RFC-0124]
links:
  - label: "Network driver split and socket contract v2"
    target: docs/rfcs/RFC-0105-the-network-driver-is-a-process-socket-contract-v2.md
  - label: ADR
    target: docs/adr/0106-the-network-driver-and-the-sockets-share-memory-with-the-stack-never-a-capability-to-each-other.md
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# RFC-0125: The shared ring

## Why

Streams between processes today move as request/reply frames: netstackd's facade answers a read
of at most 480 bytes per round trip with 4 copies on receive and 5 on send, and a client polls
`WOULD_BLOCK` (TASK-0375 P0: 17.6 Mbit/s client-visible on QEMU; netstackd ~400 and ingressd ~730
wakeups per second idle). One streaming primitive replaces that for the network device ring, the
socket rings, and later audio periods, camera frames and compressed media samples: a memory object
holding a single-producer/single-consumer ring, no kernel call per item while both sides run,
exactly one notify on the empty→non-empty edge, zero wakeups when idle. Measured cost of the one
notify hop on the board: ~20–25 µs (M4, `build/agents/m4-notify-hop-board-2026-12-09.md`).

## Contract

**Where it lives.** Three pieces, one mechanism:
- `source/libs/nexus-abi/src/shared_mem.rs` — the trait `SharedMem` and the OS mapping `MappedMem`
  (the only unsafe: atomics and volatile copies over a mapped object; same shape as `console_ring.rs`).
  ```rust
  pub trait SharedMem {
      fn len(&self) -> usize;
      fn load32(&self, at: usize) -> u32;            // SeqCst
      fn store32(&self, at: usize, v: u32);          // SeqCst
      fn swap32(&self, at: usize, v: u32) -> u32;    // SeqCst
      fn load64(&self, at: usize) -> u64;
      fn store64(&self, at: usize, v: u64);
      fn read(&self, at: usize, out: &mut [u8]);     // volatile, bounds-checked, short = panic-free clamp
      fn write(&self, at: usize, src: &[u8]);
  }
  ```
  `MappedMem::{map(vmo, len), of_dma(&DmaVmo)}`; word accessors refuse (return 0 / no-op, counted) an
  unaligned or out-of-range offset — never index past the mapping.
- `source/libs/nexus-driverkit/src/shared_ring.rs` — the ring, pure, safe, generic over `SharedMem`,
  beside `SubmitRing` (which stays: it is in-process slot bookkeeping, a different thing).
  `HostMem` (safe: `Box<[AtomicU32]>` header words + `Box<[AtomicU8]>` data) under `nexus_env="host"`.
- `source/libs/nexus-driverkit/src/netring.rs` — descriptors and buffer ownership of RFC-0105 §1
  (built with its first consumer, same package).

**Header (192 bytes, three 64-byte lines, one writer per line; little-endian u32).**

| off | field | writer | rule |
|---|---|---|---|
| 0 | `magic` = `0x3152584E` ("NXR1") | creator, once | |
| 4 | `version` = 1 (u16), `header_bytes` = 192 (u16) | creator | |
| 8 | `slot_bytes` S, power of two, 1..=64 | creator | |
| 12 | `slots` N, power of two, 2..=2^24 | creator | |
| 16 | `data_offset` from the ring's base, multiple of 64 | creator | |
| 20..64 | reserved, 0 | | |
| 64 | `head` — next slot the producer writes, free-running | producer | |
| 68 | `prod_need_wake` | producer stores 1, consumer swaps 0 | |
| 128 | `tail` — next slot the consumer reads, free-running | consumer | |
| 132 | `cons_need_wake` | consumer stores 1, producer swaps 0 | |

Const-asserted: `header_bytes == 192`, the three lines disjoint, `S·N ≤ 2^30`.

**Attach (once).** `Ring::attach(mem, base, role, expect_slot_bytes, max_slots)` reads the first line
ONCE, checks magic, version, `S == expect`, `N` a power of two `≤ max_slots`,
`base + data_offset + S·N ≤ mem.len()`, and keeps private copies. The static words are never read
again — a peer rewriting them later changes nothing on this side.

**Index protocol.** Each side keeps its own index privately and only publishes it (it never reads its
own index back). Reading the peer's index is ONE load into a local, then:
- consumer: `avail = head_seen − tail_mine` (wrapping); valid iff `avail ≤ N` and
  `head_seen − head_last_seen ≤ N` (never backwards);
- producer: `used = head_mine − tail_seen`; valid iff `used ≤ N` and `tail_seen − tail_last_seen ≤ used_before`.
An invalid peer index makes the ring `Dead(PeerIndex)` for this side: no slot is touched, the error
is returned on every later call and counted; the owner of the ring closes what it stands for.
Slot position = `index & (N−1)`; byte offset = `base + data_offset + pos·S`. A length taken from a
slot's content (a descriptor, a record) is the consumer protocol's to bound — the ring bounds slots.

**Wake protocol (no lost wake, no kernel call while both run).**
- Consumer about to sleep: `store(cons_need_wake, 1)`; reload `head`; items there → `store(…, 0)` and
  do not sleep; else park on ITS notify endpoint. On wake it stores 0.
- Producer after publishing `head`: `swap(cons_need_wake, 0) == 1` → send ONE zero-length,
  non-blocking notify. A full notify queue is ignored (a queued wake is already there).
- Symmetric with `prod_need_wake` when the producer waits for space.
All four accesses are SeqCst (store-then-load on both sides: at least one side sees the other).
The ring itself sends nothing: `publish()`/`consume()` return `must_notify: bool`; the caller owns the
endpoint. **One notify endpoint per direction**, named by the contract that uses the ring (RFC-0105
names them); it is an ordinary waitset member. Shared futex keys stay out (RFC-0124).

**API (the whole surface).** `Producer::{free, slot_write(i, bytes), publish(n) -> bool, wait_space_arm() -> bool}`,
`Consumer::{available, slot_read(i, out), consume(n) -> bool, sleep_arm() -> bool, sleep_disarm()}`,
`Ring::init(mem, base, S, N)` (creator), `RingError::{BadHeader, PeerIndex, Range}`.

**Reject tests (host).** `test_reject_attach_bad_magic`, `…_bad_version`, `…_slot_size_mismatch`,
`…_slots_not_power_of_two`, `…_data_beyond_mapping`, `test_reject_published_beyond_capacity`,
`test_reject_consumed_beyond_published` (ledger name), `test_reject_index_moves_backwards`,
`header_rewritten_after_attach_changes_nothing`; `no_lost_wake_two_threads` (10^6 items, 0 lost, 0
duplicated, notifies ≤ consumer sleeps); miri over the module.

Lenses — Scope: nexus-abi `shared_mem.rs`, driverkit `shared_ring.rs`/`netring.rs`; out: any IPC, any
futex, audio/camera users. Invariant: no index, count or header word from shared memory is used
unbounded, and a side never trusts its own published copy (the rejects above). Contract: RFC-0125 (new).


## Proof

Host: `cargo test -p nexus-driverkit` (every reject test above by name, `no_lost_wake_two_threads`
with 10^6 items and none lost, miri over `shared_ring`). QEMU: the network device ring and the
socket rings of RFC-0105 run on it (`virtionetd: stats (… drop_nobuf=0 bad=0)`, the idle window's
`KINIT: wake top` naming no network process).
