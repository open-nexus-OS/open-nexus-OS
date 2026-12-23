<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# ADR-0109: A device keeps the memory it was told until its next driver claims it

- Status: Proposed (TASK-0377 P0, 2026-12-22)
- Date: 2026-12-22
- Links:
  - Tasks: `tasks/TASK-0377-a-device-keeps-its-dma-memory-until-the-next-driver-claims-it-device-tenure-in-t.md`
  - RFCs: RFC-0134 (the claim syscall, the states, the errors), RFC-0098 C4 (`device_cap_create`,
    `vmo_runs`), RFC-0100 §1 (an object dies with its last capability), RFC-0105 §1 (a net driver
    may restart)
  - Decision source: `build/agents/arch-dead-driver-dma-2026-12-14.md`
  - Related ADRs: ADR-0073 (a death is an event), ADR-0057 (a restart re-resolves its
    capabilities), ADR-0082 (init supervises, it does not kill)

## Context

A driver's DMA memory is an ordinary object whose bus addresses the kernel names to one device
(`vmo_runs`). When the driver dies, its capabilities and its address space go, and the object's
frames return to the pool at the reap. Nothing stops the device: no reset, no revoked bus access,
and the machines this system runs on have no IOMMU. A network card whose driver crashed keeps
writing received frames into memory the pool has already given to another process. On the board the
writer is anybody on the local network.

The rule is needed before any driver of a DMA device may be restarted.

## Decision

**Memory a device was told belongs to the device until the device's next driver claims it.**

- **A device has at most one steward: the process that claimed it.** Two states per device record,
  `Unclaimed` and `Claimed(process)`. A device is **born Unclaimed**: whoever drove it before, the
  loader or a dead driver, is the same case. So a cold start and a restart take one path, proven on
  every boot.
- **Only the steward may name memory to the device.** A driver that forgets the claim cannot do DMA
  at all.
- **The claim is the driver's statement**, made after its own reset was read back complete: "this
  device holds no address of pool memory except what is named to it from now on." A reset that does
  not complete means no claim: the driver fails, the device stays Unclaimed.
- **An object named to a device that has no steward when the object ends is parked:** its frames
  stay out of the pool and no id reaches it. The claim frees exactly what waited for that device
  alone. An object named to several devices waits for each of them that had no steward at its end.
- **The steward's exit ends the tenure**, whatever the cause, before its capabilities are dropped.
- **A living driver that lets go of its own DMA memory is unchanged:** freed at once, its close is
  its statement.

The invariant, as the host model checks it: a byte named to a device enters the pool only once that
device had a steward at or after the object's end. It is deliberately not "never while the device is
unclaimed": a device whose living driver let go of an object is not waited for when that driver dies
later.

Out of scope: a hostile driver. Without an IOMMU the holder of a device capability can make the
device write any frame in its reach; a false claim is that same power, not a new one. What this
closes is the crashed driver, where nobody made any statement.

## Consequences

- **Positive:** a driver of a DMA device can be restarted. A device whose driver never comes back
  runs on parked frames: a bounded leak of at most one tenure's named memory per device, counted,
  never reused. The kernel learns one bit per device and one pid, and no register.
- **Accepted cost:** every driver that names memory adopts the claim in the same package; there is
  no path for unclaimed naming. Drivers that made their DMA memory before their reset are reordered.
- **Follow-ups:** the network driver's restart (TASK-0377 P2). USB, storage and display drivers stay
  declared but not restarted until each has a contract for "my driver came back".

A parked object keeps its place in the object table, hidden from every lookup. So parking allocates
nothing and cannot fail, and its id is not given to another object while its frames wait.

## Alternatives considered

- **Quarantine by kind (contiguous memory).** Misses lazy objects named to a GPU, catches
  contiguous objects no device was told of.
- **init stops the device at the death** (bus-master off, a bus or line reset). Bus-master off is a
  pause: the device resumes on stale addresses when the next grant turns it on. The rest puts class
  and bus knowledge into init beside the reset every driver already has.
- **The kernel resets or masks the device.** Driver knowledge in the kernel.
- **Devices born quiet, a claim only after a death.** Two start paths, the restart one proven only
  in a kill test.
- **The peer's mapping keeps the memory alive.** True only until the peer drops it, whether or not
  the device stopped.
- **Never free a dead driver's DMA memory.** Unbounded across a crash loop.
- **Reserve a parking place when memory is first named.** Needed only if a parked object leaves the
  table; it adds an out-of-memory refusal to every naming.
