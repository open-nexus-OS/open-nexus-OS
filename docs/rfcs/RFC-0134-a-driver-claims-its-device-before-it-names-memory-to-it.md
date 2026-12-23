---
schema: 1
id: RFC-0134
title: "A driver claims its device before it names memory to it: the claim syscall, the states, what a dead driver leaves"
status: draft
owners: ["@kernel-team", "@runtime"]
created: 2026-12-22
subsystem: kernel
tasks: [TASK-0377]
depends_on: [RFC-0098, RFC-0100, RFC-0105]
links:
  - label: ADR
    target: docs/adr/0109-a-device-keeps-its-memory-until-its-next-driver-claims-it.md
  - label: "Decision (architect, 2026-12-14)"
    target: build/agents/arch-dead-driver-dma-2026-12-14.md
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# RFC-0134: A driver claims its device before it names memory to it

## Why

A dead driver's DMA memory goes back to the frame pool at the reap while its device keeps running,
and there is no IOMMU to stop it (ADR-0109). Restarting a driver needs a contract between the
kernel, which owns the frames, and the driver, which alone can make its device stop.

## Scope

- **Owns:** the tenure states of a device record, `SYSCALL_DEVICE_CLAIM`, the refusal of
  `vmo_runs` to anyone but the steward, what happens to named memory at its end, the driverkit
  type that carries the claim, and the conditions under which a device driver may be restarted.
- **Does not own:** the device record and its DMA reach (RFC-0098 C4); the lifetime of an object no
  device was told of (RFC-0100 §1); how a class resets its device; a restart's supervision
  (RFC-0087); the network stack's side of a driver restart (RFC-0105 §1).

## Contract (normative)

### States

A device record is `Unclaimed` or `Claimed(process)`; the process is its leader's pid, which is
never reused.

| from | event | to |
|---|---|---|
| — | `device_cap_create` makes the record | `Unclaimed` |
| `Unclaimed` | `device_claim` by a holder of the capability | `Claimed(caller)` |
| `Claimed(p)` | `device_claim` by `p` | unchanged, answers the bytes freed |
| `Claimed(p)` | `device_claim` by another process | refused, unchanged |
| `Claimed(p)` | `p` exits, for any cause | `Unclaimed` |

The end of a thread that is not the leader changes nothing.

### `SYSCALL_DEVICE_CLAIM` = 79

`device_claim(device_slot, flags) -> bytes freed`

| condition | answer |
|---|---|
| `device_slot` holds no device capability with `MAP` | `EPERM` |
| `flags != 0` (none is defined; the word is reserved) | `EINVAL` |
| the caller is a thread of a process whose exit has begun | `EPERM`: it holds no capability any more |
| another living process is the steward | `EBUSY` |
| exits kept passing while the claim looked whether its own process lives (four looks) | `EBUSY`: it may be tried again |
| otherwise | the bytes of the parked objects this claim freed, 0 for none |

The caller states with it that the device holds no address of pool memory except what is named to
it from now on. It makes that true first, by the reset its device has, read back complete.
Bus-master off, an orderly exit of the previous driver and an `ATTACH` are not that proof.

### Naming

`vmo_runs` answers only to the steward of the device in `device_slot`: `EPERM` to every other
holder, before the object is committed, marked or read. Everything else about it is RFC-0098 C4's.

### The end of a named object

When no capability names an object and no address space maps it (RFC-0100 §1), and it was named to
devices:

- every one of them has a steward: its frames go to the pool at once;
- otherwise it is **parked** for those that have none. It keeps its frames, answers to no id, and is
  counted apart from the live objects. A claim takes the claimed device off its list; with the last
  one its frames go to the pool, and its bytes are part of that claim's answer.

### `Tenure` and `Quiesced`

A driver cannot get the order wrong and still compile:

- `Quiesced` is a trait for a proof type: a value its driver can only make at the read that showed
  the device quiet. Its implementations are the whole list of what the fleet's claims rest on
  (`rg 'Quiesced for'`), and a new one is reviewed as such.
- `Tenure::claim(device, &proof)` is the claim. A `Tenure` has private fields, is neither `Clone`
  nor `Copy`, and has no other constructor.
- `vmo_runs`, `vmo_dma_base` and `DmaVmo` take `&Tenure`. Making an object for a device
  (`vmo_create_for`, `vmo_create_contiguous`, `LazyDmaVmo`) names nothing and takes the capability.

| driver | proof | the read it is made at |
|---|---|---|
| virtionetd, virtio-blk, virtio-rng, virtio-input, gpud on virtio | `nexus_virtio::StatusZero` | status written 0 and read back 0 |
| sdhci | `HostReset` | the full-reset bit read back clear |
| xhcid | `HcReset` | HCRST and CNR read clear |
| emacd | `ResetDone` | the soft-reset bit read clear after both holds, no run bit, both current-descriptor words zero; then both ring bases written 0 and read back 0 |
| gpud, display controller | `PipelineStopped` | with the pixel clock on, the line counter stood still for longer than a vertical blank |
| gpud, GPU | `CoreIdle` | the four boot-address remaps of the firmware processor read zero |

Six rules follow from the table:

- A proof reads something the reset itself changes. A register that holds only what the driver just
  wrote proves nothing, so emacd reads the current-descriptor words beside its reset bit.
- An address the reset leaves is cleared before the claim. The Ethernet MAC's soft reset clears its
  current-descriptor words and keeps both ring bases (measured on the stock system, 2026-12-22), and
  a kept base is a dead driver's memory. emacd clears both once it has seen the reset
  (`a_dead_drivers_ring_bases_are_cleared`).
- The two display devices are observed, not reset: neither has a reset their driver runs. Found
  running, they are named (`gpud: FAIL dc claim (`, `gpud: FAIL gpu claim (`) and not claimed. The
  stop sequence is built with the display driver's restart, not before.
- A device found in reset is released before it is read. On the board's Ethernet MAC a register read
  while the soft-reset bit is set never returns, and the hart that made it stops with the whole
  machine (measured on the stock system, 2026-12-22). A driver that died between setting that bit
  and clearing it leaves exactly this state. So emacd's first access is a write that clears the bit,
  then the hold, then the first read (`a_mac_left_in_reset_is_released_before_it_is_read`).
- The proof says the device is quiet, not that it will work. The Ethernet MAC's transmitter needs the
  PHY's clock while it is reset, and a restarted driver resets the MAC before the PHY gives it: the
  MAC then receives and never sends (measured on both systems, 2026-12-23). So emacd claims after its
  first reset and resets the MAC once more at the first link up, before it programs it
  (`a_restarted_driver_sends_after_a_reset_without_the_phys_clock`).
- socd's answer is never the proof. A clock, a domain or a reset line that is already as asked for
  is left alone, so a restarted driver finds the device as the dead one left it.

A driver whose reset ends in a later pass (emacd, xhcid) holds no memory until then: emacd's `Reset`
owns the registers and has no rings, and the hand-over of the device ring to the stack follows the
claim.

A process that drives no device can name no memory. The selftest client's DMA probe is gone for that
reason.

### Restarting a device driver

A service that drives a DMA device may be restarted when all of these hold:

- it claims on start;
- its device is granted again by the function that granted it at boot, with no new authority
  (ADR-0057);
- its class has a contract for its clients when the driver comes back. The network class has one
  (RFC-0105 §1). USB, storage and display do not;
- it has one thread. A sibling thread on another hart may write a register until its hart takes the
  kill order, which is sent before the exit is published. That is one interrupt's latency against a
  process start and a device reset: bounded, not closed. No DMA driver has a second thread today; one
  that gets one needs the claim to wait for the last thread of the previous steward first.

init restarts every driver the topology lists on the network plane, by one arm:

1. the sealed image is executed again; the new process is suspended;
2. it gets what died with the old one, minted new (its server pair, reply inbox, interrupt and
   doorbell endpoints, timer), and its declared legs to the services it calls;
3. policyd is asked again and the device window is granted by boot's own function
   (`grant_net_plane`): the same window, the same class;
4. its clients' legs are pinned again over their dead capabilities;
5. the restart count is written, then the process is resumed.

init never touches the device. A step that fails leaves the service down, by name.

### Ending a network driver for the proof

`netring::control::OP_SELFTEST_CRASH` (5) asks a network driver to end while its device runs. It is
honoured only when the kernel attributes the request to the proof harness
(`netring::control::from_harness`); anyone else is counted and named
(`<driver>: crash denied (foreign sender)`), and gets no answer. An honoured request prints
`<driver>: selftest crash requested (running= rx=)`, read from the device, and the process exits with
101. It writes no register, closes nothing and notifies nobody: that is the crash the rule is about.
An image without the harness has no process with that identity and no capability to the driver's
endpoint; the operation is dead code there.

## Invariants

| what must hold | proof |
|---|---|
| a byte named to a device enters the pool only once that device had a steward at or after the object's end | `no_order_of_claims_deaths_and_frees_leaks_or_frees_early`, `a_named_object_of_a_dead_steward_is_parked_not_freed` |
| a claim frees exactly what waited for that device alone | `a_claim_frees_what_only_this_device_held`, `an_object_named_to_two_devices_waits_for_both` |
| no naming without a claim, none by a process that is not the steward | `test_reject_naming_for_an_unclaimed_device`, `test_reject_naming_by_a_process_that_is_not_the_steward`, `test_reject_naming_after_the_steward_died` |
| one steward at a time | `test_reject_claim_of_a_device_with_a_live_steward` |
| the capability is the authority | `test_reject_claim_without_the_device_capability` |
| the reserved word stays closed | `test_reject_claim_unknown_flags` |
| nothing is parked behind a claim's walk | `an_object_that_dies_during_the_walk_is_not_left_behind`: the claim ends the unclaimed state before its first step, and the end of an object reads that state in the same hold of the table that takes the object |
| parking cannot fail | a parked object keeps its place in the object table; its end allocates nothing |
| memory no device was told of is unchanged | `an_unnamed_object_of_a_dead_driver_is_freed_at_once` |

## Failure model

- **The reset does not complete.** The driver does not claim. Its start fails, the device stays
  `Unclaimed`, the parked memory stays parked.
- **The driver never comes back.** Its named memory stays parked: at most one tenure's worth per
  device, counted, never reused.
- **A driver dies in a loop.** Each start frees what the last tenure left before it names anything,
  so the parked memory does not grow.
- **The claim is refused with `EBUSY`.** Two processes hold one device's capability: a wiring fault.
  The second fails its start and names it.

## Security

- **Closed:** a crashed driver's device writing into memory another process was given. On a network
  card the content of those writes comes from the link.
- **Not closed:** a hostile driver. It can program any address in its device's reach, with or
  without a claim; that needs an IOMMU (RFC-0017).
- **DON'T DO:** claim before the reset was read back complete; claim to silence an `EPERM` of
  `vmo_runs`; give one device's capability to two processes that both name memory.

## Proof

```bash
cargo test -p neuron --lib device_tenure
just test-os headless        # KSELFTEST: device tenure ok (parked= freed=)
just ci-os-net-kill          # a network driver ended under its own transfer, and back
```

The kill lane is judged in order: `virtionetd: selftest crash requested (running=1 rx=N)` with N
above 0, `KINIT: device orphaned (`, `init: service exit name=virtionetd`, `virtionetd: found (` with
`DRIVER_OK` still set (the device ran through the gap with nobody driving it), `KINIT: device claim (`
with freed bytes above 0, a second `net: virtio-net up`, `SELFTEST: net driver restart ok (`: the
transfer that was running finished complete, and init recorded one restart more. init's own
`service restarted` line is asked for once but has no place in that order: init resumes the process
before it prints the line. The checker is `scripts/check-net-restart.sh`; on the board it judges
`emacd` the same way, ended under a stream from the desk (an image built with `NEXUS_LAB_BULK_ADDR`).

## Alternatives considered

ADR-0109 lists them. Two concern the interface:

- **Two calls, a claim and a later settle that frees.** Would let a display driver take over a
  running picture. No consumer has been measured; the reserved `flags` word keeps the door.
- **A release right separate from the device capability.** The holder of the capability already
  speaks for the device where there is no IOMMU.
