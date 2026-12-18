---
schema: 1
id: TASK-0138
title: "The board's Ethernet MAC as a network device: a real lease and the resolver in the stack"
status: done
owner: ["@platform"]
created: 2025-12-25
updated: 2026-12-18
subsystem: networking
kind: driver
novelty: first
estimate: 4
started: 2026-12-14
done: 2026-12-18
active_days: 3
dates_source: recorded
variance_note: "3 active days against 4: the stock measurement first (P0) left no register to guess; the I2C controller came with P2 and was reused by the RTC"
goal:
  metric: "the board on a real network: link, lease, name resolution, idle cost"
  baseline: "no network device on the board (no driver for its Ethernet MAC)"
  target: "link up, a lease from the desk's router, a name resolves, 0 wakeups/s of the driver and the stack on an idle link"
  instrument: "board cycle: net lines + KINIT wake top"
  result: "link up 1000/full, a lease from the desk's router at the first exchange (answers by irq <= 1 ms), a name resolves, idle: 0 wakeups without a frame (empty delta 0); TCP rate not measured (no load tool on the device, operator 2026-12-16)"
consumer: TASK-0194
links:
  - label: Vision
    target: docs/architecture/vision.md
  - label: Playbook
    target: CLAUDE.md
  - label: "Real OS networking (virtio-net/smoltcp)"
    target: tasks/TASK-0003-networking-virtio-smoltcp-dsoftbus-os.md
  - label: "Real DHCP/ICMP (on-device)"
    target: tasks/TASK-0004-networking-dhcp-icmp-dsoftbus-dual-node.md
  - label: "Config system (future defaults)"
    target: tasks/TASK-0046-config-v1-configd-schemas-layering-2pc-nx-config.md
  - label: "Policy gates (network.configure)"
    target: tasks/TASK-0136-policy-v1-capability-matrix-foreground-adapters-audit.md
  - label: "Data formats rubric (JSON vs Cap'n Proto)"
    target: docs/adr/0021-structured-data-formats-json-vs-capnp.md
phases:
  - id: P0
    story: "the stock system measured first: the MAC's link, its descriptor rings, interrupt and throughput as the board's own OS drives them"
    state: done
    gate: "a measurement note in docs/board/measurements/: link speed, ring layout, IRQ, stock TCP throughput"
    started: 2026-12-14
    done: 2026-12-14
    evidence: "docs/board/measurements/2026-12-14-ethernet-entropy-clock/README.md: 1000/full RGMII, 2x1024x16 B rings, PLIC 131 edge, stock TCP TX 514 / RX 797 Mbit/s (host on WLAN), idle 1.5 IRQ/s from real frames"
  - id: P1
    story: "the MAC driver is a process like virtionetd: it owns the MAC's MMIO, IRQ and DMA and hands the stack a device ring over the shared ring"
    state: done
    gate: "host: descriptor-ring suites against a fake MMIO, test_reject_* for malformed descriptors; QEMU ladder unchanged"
    started: 2026-12-14
    done: 2026-12-16
    evidence: "emacd host suites 52 green (rings/desc/device/counters against the MMIO+DMA model, test_reject_* for malformed descriptors); QEMU headless + dhcp unchanged and green, net-lease chain PASS (build/logs/headless--2026-12-16T09-07-18, dhcp--2026-12-16T09-10-30); board: emacd bound/ready, refused=0, driver classes = MAC counters (board--2026-12-16T09-00-00)"
  - id: P2
    story: "the board gets a real lease and resolves a name: its MAC address read from the board's EEPROM over the SoC's I2C controller (one controller driver, reused by TASK-0299's RTC), DHCP renewal and the resolver in the stack as declared deadlines"
    state: done
    gate: "board: net: link up, the MAC address from the EEPROM (ONIE TLV 0x24) over I2C, a lease from the desk's router, a name resolves; idle link: no empty wakeup (emacd stats empty delta 0) and wakes <= rx + 2*tx_batches + deadlines over 10 s (operator 2026-12-14); TCP over the stock path (host on WLAN) TX >= 410 / RX >= 640 Mbit/s = 80 % of the stock 514 / 797, best effort; host: I2C controller + EEPROM TLV suites with test_reject_* (NAK, bus deadline, bad TLV header/CRC, MAC TLV missing or multicast) (2026-12-14-ethernet-entropy-clock)"
    started: 2026-12-14
    done: 2026-12-16
    evidence: "board--2026-12-16T13-16-30: emacd mac from eeprom over i2cd, link up, dhcp bound at first exchange (boot + cable pull), net resolve ok, net-lease 2 bound 0 WARN (answers by irq <= 1 ms), idle empty delta 0, wakes 346 <= 357; board-test PASS 112 rungs; host i2c/eeprom suites with test_reject_*"
    note: "TCP rate not measured (no TCP load tool on the device; operator 2026-12-16: close without it)"
---

## Context

The board has an Ethernet port, and the stock system runs it at 1000/full. Our OS has no driver
for it: the only network device it knows is QEMU's virtio-net, served by `virtionetd` over the
device ring of RFC-0105. The board's MAC address lives only in an I2C EEPROM (ONIE TLV format);
our boot chain carries no address at all. Measurement:
`docs/board/measurements/2026-12-14-ethernet-entropy-clock/` (MAC registers and rings, interrupt,
throughput, PHY, pads, the I2C controllers, the EEPROM).

This file once described an offline control-plane simulation (`netcfgd`, `dhcpcd`, `dnsd`,
`timesyncd`). That cut was replaced on 2026-12-14: the stack already has DHCP, and the device ring
already has a link word. What the board lacks is a driver, an address, link edges in the stack and
a resolver.

Decision: `build/agents/arch-mac-trng-pkg2-2026-12-14.md` (§1–§8, follow-up F1–F8).
Contracts: RFC-0105 amendment 2026-12-14, RFC-0106 amendment 2026-12-14, RFC-0130 (I2C),
ADR-0106 addendum.

## Goal

The board on a real network: link up, its own MAC address from the EEPROM, a lease from the desk's
router, a name resolves, and an idle link costs no wakeup without a frame or a declared deadline.

## Non-Goals

- A second interface in the stack (routes, source selection, default): its own RFC, before WLAN on
  the board.
- `LINK` events, `IF_INFO` v2, admin up/down and the configuration op: TASK-0139.
- WLAN: TASK-0248/0249. INIT-REBOOT, lease persistence, a DNS cache.
- Respawning a net driver, and any driver-kill test on QEMU or hardware: these wait for the rule on
  a dead driver's DMA memory (`build/agents/arch-dead-driver-dma-2026-12-14.md`).
- Kernel changes.

## Constraints / invariants (hard requirements)

- One driver process per network card, the device ring unchanged (version 1). One slot table and
  one control module for every net driver. A driver is resumed when the tree names a device it
  binds.
- The pass rule (RFC-0105 §1 amendment): one pass per wake, and completion only with a `Drained`
  proof. A stuck status bit is masked, never spun on.
- Descriptor rings: block discipline for four 16-byte descriptors per 64-byte cache line. No cache
  block ever holds bytes of two writers (Delicate 1).
- The interface state machine and the configuration role. The address is removed only by expiry,
  NAK or a different lease. The DHCP unit never reads the link.
- i2cd: devices by tree path, authority by class, and the identity EEPROM is never written. emacd
  knows no EEPROM and no board.
- No MAC address, EEPROM byte or serial in any log. No `unwrap`/`expect` on device or network
  input. Bounds before parsing.
- QEMU ladder marker-identical: on virt, neither emacd nor i2cd is resumed.

## Stop conditions (Definition of Done)

- P1: `cargo test -p emacd` (descriptor and ring suites against the MMIO model, the rejects of
  §5), the refactor step marker-identical on QEMU (headless, `ci-os-dhcp`).
- P2: the follow-up host gates 1–8 (link flap on the same network, flap to another network,
  missed flap, no cable means no wakes, expiry while down, renewal failing, driver restart,
  interface bound), the resolver rejects, the i2cd and nvmem rejects (RFC-0130), and the board
  lines H1–H13 + H3b against the P2 gate.

## Touched paths (allowlist)

- `source/drivers/net/emacd/` (new), `source/drivers/net/virtionetd/` (shared modules out)
- `source/drivers/i2c/i2cd/` (new), `userspace/nvmem/` (new)
- `source/libs/nexus-driverkit/` (netring control + `Drained`), `source/libs/nexus-ipc/` (netdev
  attach), `source/libs/nexus-service-topology/` (plane drivers, slots), `source/libs/nexus-soc/`
  (classes, reset pulse) — protection zone, with approval
- `source/init/nexus-init/` (per-driver binding), `source/services/netstackd/`,
  `userspace/nexus-net-os/` (DHCP park/resume, DNS)
- `config/board/*/board.dts` + goldens, `policies/base.toml` — protection zone, with approval
- `docs/network/`, `docs/rfcs/RFC-0105*`, `docs/rfcs/RFC-0106*`, `docs/rfcs/RFC-0130*`, `docs/adr/0106*`

## Plan

The architect's step list with the follow-up deltas; done-marks live in the work order.

1. Contracts (RFC-0105/0106 amendments, RFC-0130, ADR-0106 addendum, this body).
2. Refactor without behaviour change: shared control module and `Drained`, netdev attach, one slot
   table, per-driver binding, per-interface netstackd. Gate: QEMU marker-identical.
3. nexus-soc and the tree: classes, reset pulse, I2C nodes with the EEPROM's TLV layout,
   `nvmem-cells` on `emac0`, the PHY's reset pad, policy rows.
4. emacd host half (regs, desc, mdio, phy, model; rings and pass via the critical-writer).
   4b: the i2c backend + model, i2cd, nvmem.
5. emacd OS half, socd glue, topology/init wiring.
6. netstackd: configuration role with park/resume, `ADDR` causes, resolver.
7. (TASK-0194 P1 in the same package: rngd's TRNG pipeline.)
8. check, diag, dep-gate, QEMU lanes.
9. One board cycle, measurement note, docs sweep, ledger, commit proposal.
