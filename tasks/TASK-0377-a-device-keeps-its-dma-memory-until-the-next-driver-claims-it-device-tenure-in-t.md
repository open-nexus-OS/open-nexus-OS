---
schema: 1
id: TASK-0377
title: "A device keeps its DMA memory until the next driver claims it: device tenure in the kernel"
status: done
owner: ["@runtime"]
created: 2026-12-14
updated: 2026-12-23
subsystem: kernel
kind: hardening
novelty: first
estimate: 3
started: 2026-12-22
done: 2026-12-23
active_days: 2
dates_source: recorded
variance_note: "2 active days against 3: the drivers were written reset-first before, so the claim was an addition; one extra board cycle for the MAC's transmitter (reset without the PHY's clock)"
goal:
  metric: "bytes of a dead driver's device-named DMA memory returned to the frame pool before a new driver claimed the device"
  baseline: "all of it, at the reap (vmo.rs:447 frees at once; no device quiesce anywhere: legwork 0f)"
  target: "0: parked until the claim, then exactly the parked bytes freed"
  instrument: "KSELFTEST: device tenure ok (parked= freed=) on QEMU; board kill cycle"
  result: "0 bytes before the claim: board 32768 freed at the claim (2026-12-23); QEMU 12288 parked = 12288 freed (device tenure)"
consumer: TASK-0248
phases:
  - id: P0
    story: "the rule is written and proven on the host: a device is born unclaimed, memory named to it outlives a dead driver, a claim frees exactly what only that device held"
    state: done
    gate: "ADR-0109 + RFC seed; host: device_tenure suites incl. test_reject_naming_for_an_unclaimed_device, test_reject_claim_of_a_device_with_a_live_steward, a_named_object_of_a_dead_steward_is_parked_not_freed"
    started: 2026-12-22
    done: 2026-12-22
    evidence: docs/rfcs/RFC-0134-a-driver-claims-its-device-before-it-names-memory-to-it.md
    note: "18 host tests in device_tenure; ADR-0109, RFC-0134"
  - id: P1
    story: "the kernel parks a dead driver's device memory and every driver of the fleet claims its device after its own reset, before it names DMA memory"
    state: done
    gate: "just lint-kernel, just diag; QEMU (smp1, smp, smp8 with the lock rank check, usb, visible, many-windows): KSELFTEST: device tenure ok (parked= freed= equal), every boot marker unchanged (net, blk, rng, input, gpud, xhcid), lock and IPC budgets ok on smp1; host: nothing is named before the reset completed (virtionetd, emacd, virtio-blk, virtio-input, xhcid); virtio-rng, sdhci and gpud by type (an address call takes the Tenure, the Tenure takes the reset's proof)"
    started: 2026-12-22
    done: 2026-12-22
    evidence: docs/rfcs/RFC-0134-a-driver-claims-its-device-before-it-names-memory-to-it.md
    note: "eight drivers claim; parked 12288 = freed 12288 on every lane; the harness's own DMA probe deleted. No host order test for virtio-rng, sdhci, gpud: their claim is OS-only code, the type holds the order; sdhci and the board's gpud paths are proven by the board cycle"
  - id: P2
    story: "a killed net driver comes back: init respawns the Net plane's driver, the link and lease return, the parked memory is freed at the claim"
    state: done
    gate: "QEMU kill lane: KINIT: device orphaned + device claim with freed == parked, net: virtio-net up twice, the running transfer finishes, no USER-PF; board: emacd killed under a receive flood, link and lease return, parked 0 after the claim, 60-window stress clean"
    started: 2026-12-22
    done: 2026-12-23
    evidence: docs/board/measurements/2026-12-14-ethernet-entropy-clock/README.md
    note: "QEMU ci-os-net-kill green 2026-12-22 and again 2026-12-23 (8 MiB whole, one restart); board 2026-12-23: emacd ended under the stream, 32768 bytes parked and freed at the claim, lease back 14 ms after the link, 8 MiB whole, 60 windows without a stall, cable out and in bound; the first board run was red (the MAC never sent): reset again at the first link up"
---

<!-- `nx ledger new task` copies everything below this line; the frontmatter above shows the
     planning fields (RFC-0115). Write state with `nx ledger`, never by hand. -->

## The ask

Operator 2026-12-14, while laying out the network driver's architecture for interrupts and for
later WLAN drops and reconnects: get the driver architecture right from the start. The package-2
architect named one question it could not answer: what happens to a driver's DMA memory when the
driver dies and its device keeps running. The operator decided to make that its own task, planned
after N2 and before any driver restart.

## Measured before the cut

Legwork `build/agents/legwork-dead-driver-dma-0f-2026-12-14.md` (file:line for each claim):
- DMA memory is a VMO named to a device through `SYSCALL_VMO_RUNS`. That needs the device
  capability.
- On death: exit funnel → caps dropped → address space destroyed → `vmo::destroy` →
  `frame_pool::free_blocks` (`mm/vmo.rs:447`). The frames go back at once, with no quarantine.
- Nothing quiesces a device when its driver dies: no reset, bus-master is not cleared, MMIO and the
  IRQ are not revoked. init respawns only pinched and windowd.

A crashed DMA driver therefore leaves a device writing into frames the pool hands to the next
process. On this board there is no IOMMU.

Decision: `build/agents/arch-dead-driver-dma-2026-12-14.md` ("device tenure").

## Three lenses

- **Scope**
  - In: the device record's tenure states, parking of memory named to a device whose driver died,
    `SYSCALL_DEVICE_CLAIM` (only after the new driver's own reset read back complete), the
    exit-funnel hook, the ABI and driverkit `Tenure` token, every `vmo_runs` caller adopting the
    claim (virtionetd, emacd, sdhci, virtio-blk, virtio-rng, virtio-input, xhcid, gpud), and init's
    Net respawn arm (P2). The harness drives no device any more: its own DMA probe is deleted, the
    kernel selftest proves the rule.
  - Out: USB, storage and display respawn (stay unarmed); an IOMMU; PLIC line state after a death
    (Missing in the decision).
- **Invariant**
  - No byte of memory named to a device returns to the pool while that device may still run under
    no living driver.
  - A claim frees exactly what only that device held.
  - Proven by `test_reject_naming_for_an_unclaimed_device`,
    `test_reject_naming_by_a_process_that_is_not_the_steward`,
    `test_reject_claim_of_a_device_with_a_live_steward`,
    `test_reject_claim_without_the_device_capability`.
- **Contract** — ADR-0109 (device tenure) + a new RFC (the claim syscall and the states); kernel ABI
  change, so a protection-zone package.

## Not doing here

- USB, storage and display driver respawn: their own tasks once a consumer needs them.
- An IOMMU: hardware.
- The netstackd side of a driver restart is TASK-0138 P2 (host through-test). emacd is written
  reset-first there, so it adopts the claim without a rewrite.

## Definition of Done

- Every phase `done` with its evidence; the goal's target reached on the instrument.
- Host tests, the QEMU lanes and the board cycle the phases name are green.
- Security-relevant work has its `test_reject_*` and hardening markers
  (`docs/standards/SECURITY_STANDARDS.md`).
- Docs swept: CHANGELOG, affected docs, the RFC's status; `active_days` and, when the estimate
  missed, a `variance_note`.
