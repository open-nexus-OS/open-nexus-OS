<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# ADR-0106: The network driver and the sockets share memory with the stack, never a capability to each other's resources

- Status: Accepted
- Date: 2026-12-09
- Links:
  - Tasks: `tasks/TASK-0375-the-network-data-path-the-device-driver-leaves-the-stack-packets-and-socket-data.md`, `tasks/TASK-0370-the-network-services-wait-on-events-netstackd-and-dsoftbusd-without-a-yield-loop.md`
  - RFCs: `docs/rfcs/RFC-0105-the-network-driver-is-a-process-socket-contract-v2.md`, `docs/rfcs/RFC-0125-the-shared-ring.md`
  - Related ADRs: `docs/adr/0102-a-thread-blocks-in-two-steps-and-a-waker-never-waits-ipc-leaves-the-kernel-lock.md` (the time loan), `docs/adr/0026-network-address-profiles-and-validation.md` (the address matrix)

## Context

netstackd held the virtio-net device, its DMA and its virtqueue inside the stack, and served every
socket as 480-byte request/reply frames that a client polled (TASK-0375 P0: rx 4 / tx 5 copies,
~400 wakeups/s idle, 17.6 Mbit/s client-visible on QEMU). The next network cards (the board's
Ethernet MAC, WiFi with firmware events and its own DMA) must not share an address space with every
socket and the policy seam. The measured cost of one more notify hop on the board is ~20–25 µs
(M4), an order below what would make the split too expensive.

## Decision

Two boundaries, each a shared memory object plus notify endpoints, never a capability to the
other side's resources:

1. **Driver ↔ stack.** One driver process per network card (`virtionetd` first) holds the device's
   MMIO, its interrupt and its DMA. It allocates the buffer object for its device and shares it
   with the stack; descriptors on four RFC-0125 rings move buffer numbers, and a buffer belongs to
   exactly one side at a time. The stack never holds a device capability. The driver holds a time
   right of its own (its work comes from interrupts); the stack holds none and runs on its callers'
   loan (ADR-0102).
2. **Client ↔ stack.** Control stays IPC (`exchange`), decided per flow by `sender_service_id`
   (the RFC-0091 seam). Bytes live in one object per socket that IS the stack library's socket
   storage; the client reads and writes in place within the window the stack published and
   advances a counter; readiness arrives on one event ring per client session. Possession of a
   socket's object is the authority for that flow and nothing else.

## Consequences

- Zero copies across process boundaries; one copy inside the stack per direction for TCP (frames ↔
  byte stream), two for UDP (records), stated in RFC-0105.
- Every index, length and buffer number read from shared memory is masked and bounded before use
  on both sides (RFC-0125's reject tests; RFC-0105's).
- The stack sleeps until a frame, a request or its own protocol deadline: no periodic timer, no
  yield (wait gate rule 5).
- RFC-0006's facade wire and the in-facade loopback pair are deleted, not kept beside v2.

## Alternatives considered

- The driver stays inside the stack (one process, no hop) — rejected: WiFi firmware and DMA in the
  same address space as every socket and the policy seam; the hop costs ~20 µs.
- Sockets as byte rings copied into the library's buffers — kept as the fallback if the in-place
  TX lease is refuted (one extra copy, tx 2).
- A per-socket notify endpoint — rejected: readiness is per client session (waitsets hold ≤ 64
  members; one event ring per session scales).

## Addendum 2026-12-14 (TASK-0138: a second driver of the plane)

The boundary holds unchanged for the board's Ethernet MAC: `emacd` is a second driver process of
the Net plane and shares the same device ring object with the stack, never a capability to it. The
control frames and the attach exchange live once (driverkit, `nexus_ipc::netdev`), and one slot
table serves every net driver. A driver is resumed when the tree names a device it binds. Link
state, its generation and a driver's death travel only through the shared object and the existing
notifies (RFC-0105 amendment 2026-12-14). Respawning a net driver waits for the rule on a dead
driver's DMA memory (`build/agents/arch-dead-driver-dma-2026-12-14.md`).

## Addendum 2026-12-16 (TASK-0138: who keeps the shared buffers coherent)

On a board whose DMA does not snoop the harts' caches, the DRIVER maintains the shared packet
buffers, never the stack: it writes a transmit frame back (`cbo.clean`) before the device reads it,
and writes back and drops a receive buffer (`cbo.flush`) before the device writes it and again
before the stack reads the frame. The stack never issues cache maintenance on the device ring
object. The maintained range is any range inside the mapping — any offset, any length
(`nexus_abi::within`), never the word predicate `holds`: the word predicate refused two of three
receive buffers and nearly every frame, so no `cbo` ran and device and CPU read different bytes
(board 2026-12-15, `docs/board/measurements/2026-12-14-ethernet-entropy-clock/README.md`). A
refused range is a fault the driver names once (`emacd: FAIL (step=cache-range refused=N)`, a red
the board gate does not allow), never a silent counter.
