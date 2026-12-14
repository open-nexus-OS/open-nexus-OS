---
schema: 1
id: TASK-0138
title: "The board's Ethernet MAC as a network device: a real lease and the resolver in the stack"
status: in_progress
owner: ["@platform"]
created: 2025-12-25
updated: 2026-12-14
subsystem: networking
kind: driver
novelty: first
estimate: 4
started: 2026-12-14
dates_source: recorded
goal:
  metric: "the board on a real network: link, lease, name resolution, idle cost"
  baseline: "no network device on the board (no driver for its Ethernet MAC)"
  target: "link up, a lease from the desk's router, a name resolves, 0 wakeups/s of the driver and the stack on an idle link"
  instrument: "board cycle: net lines + KINIT wake top"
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
    state: planned
    gate: "host: descriptor-ring suites against a fake MMIO, test_reject_* for malformed descriptors; QEMU ladder unchanged"
  - id: P2
    story: "the board gets a real lease and resolves a name: its MAC address read from the board's EEPROM over the SoC's I2C controller (one controller driver, reused by TASK-0299's RTC), DHCP renewal and the resolver in the stack as declared deadlines"
    state: planned
    gate: "board: net: link up, the MAC address from the EEPROM (ONIE TLV 0x24) over I2C, a lease from the desk's router, a name resolves; idle link: no empty wakeup (emacd stats empty delta 0) and wakes <= rx + 2*tx_batches + deadlines over 10 s (operator 2026-12-14); TCP over the stock path (host on WLAN) TX >= 410 / RX >= 640 Mbit/s = 80 % of the stock 514 / 797, best effort; host: I2C controller + EEPROM TLV suites with test_reject_* (NAK, bus deadline, bad TLV header/CRC, MAC TLV missing or multicast) (2026-12-14-ethernet-entropy-clock)"
---

## Context

Real networking milestones (`TASK-0003`/`TASK-0004`) are blocked on a userspace device/MMIO access model.
We still need an **offline, deterministic** networking slice for QEMU and host tests so UI and platform
code can depend on stable “network state” semantics without sending any external traffic.

This task defines a **control-plane simulation** only:

- no packets are sent,
- DNS resolves from local hosts + cache only,
- time sync provides a deterministic offset model (no external NTP).

## Goal

Deliver:

1. `netcfgd` (interface manager for a single logical interface `simnet0`):
   - modes: `offline`, `airplane`, `static`, `simDhcp`
   - stores current iface config and exposes it via a small IDL
   - in `simDhcp` mode, requests a simulated lease from `dhcpcd` and applies it
   - markers:
     - `netcfgd: ready`
     - `net: mode=<...>`
     - `net: iface up name=simnet0 addr=...`
2. `dhcpcd` (simulated, deterministic):
   - returns a fixed lease for `simnet0` and calls `netcfgd.applyLease`
   - never sends packets
   - markers:
     - `dhcpcd: ready`
     - `dhcp: lease 10.0.0.10/24 gw=10.0.0.1`
3. `dnsd` (hosts + cache only):
   - resolves from:
     - `pkg://net/hosts.json` (fixtures)
     - optional `state:/net/hosts.nxs` overrides (Cap'n Proto snapshot; canonical) (gated until `/state` exists)
   - cache with negative caching (deterministic TTL using injectable clock)
   - **never** performs upstream lookups
   - markers:
     - `dnsd: ready`
     - `dns: resolve q=... rc=Ok ip=...`
     - `dns: resolve q=... rc=NxDomain`
4. `timesyncd` (deterministic, offline time model):
   - reads a deterministic seed epoch (e.g. `pkg://net/time.seed`)
   - computes and exposes a bounded offset relative to a userspace “wallclock shim”
   - **does not** require a kernel “set time” syscall; consumers can use `timesyncd` as a time source
   - markers:
     - `timesyncd: ready`
     - `timesync: sync offsetUs=...`
5. Host tests proving deterministic behavior for all of the above.

## Non-Goals

- Kernel changes.
- Real packet I/O, routing, ARP/ICMP, or upstream DNS.
- Claiming “system time was set” without a real kernel time API.

## Constraints / invariants (hard requirements)

- Offline-by-design: no sockets opened for upstream networking, no broadcast/mcast.
- Deterministic behavior: injectable clock in tests; stable markers.
- No `unwrap/expect`; no blanket `allow(dead_code)`.

## Stop conditions (Definition of Done)

### Proof (Host) — required

`tests/network_basics_v1_host/`:

- sim DHCP lease request/renew stable
- netcfgd mode transitions stable and reflected in `list()`
- dnsd:
  - hosts resolve OK
  - cache hit/miss stats deterministic
  - negative caching TTL deterministic
- timesyncd:
  - syncNow produces bounded offset and getLast returns the same value deterministically

## Touched paths (allowlist)

- `source/services/netcfgd/` (new)
- `source/services/dhcpcd/` (new, sim)
- `source/services/dnsd/` (new)
- `source/services/timesyncd/` (new)
- `tools/nexus-idl/schemas/{netcfg,dhcp,dns,time}.capnp` (new)
- `tests/network_basics_v1_host/` (new)
- `docs/network/` (added in follow-up task)

## Plan (small PRs)

1. Add IDL schemas + netcfgd core + markers
2. Add sim dhcpcd + applyLease wiring + markers
3. Add dnsd hosts+cache (injectable clock) + markers
4. Add timesyncd local-offset model + markers
5. Host tests
