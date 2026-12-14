---
schema: 1
id: TASK-0139
title: "Settings' network page over the stack's link and lease events, the nx-net CLI, the policy gate"
status: draft
owner: ["@ui"]
created: 2025-12-25
updated: 2026-12-11
subsystem: ui
kind: ui
novelty: variant
estimate: 2
goal:
  metric: "the network visible and controllable in Settings"
  baseline: "Settings' Connections page has no live data (its controls are disabled)"
  target: "link, address, lease and DNS live from the stack's events; the nx net CLI shows the same; changes only through policy"
  instrument: "board cycle + host page goldens"
consumer: TASK-0249
links:
  - label: Vision
    target: docs/architecture/vision.md
  - label: Playbook
    target: CLAUDE.md
  - label: "Offline net daemons"
    target: tasks/TASK-0138-network-basics-v1a-offline-controlplane-daemons.md
  - label: "SystemUI→DSL Settings baseline"
    target: tasks/TASK-0121-systemui-dsl-migration-phase2a-settings-notifs-host.md
  - label: "Policy gates (network.configure)"
    target: tasks/TASK-0136-policy-v1-capability-matrix-foreground-adapters-audit.md
  - label: "Testing contract"
    target: scripts/qemu-test.sh
  - label: "Data formats rubric (JSON vs Cap'n Proto)"
    target: docs/adr/0021-structured-data-formats-json-vs-capnp.md
phases:
  - id: P1
    story: "Settings' network page shows link, address, lease and DNS from the stack's link and lease events, never by polling"
    state: planned
    gate: "host: page goldens; board: the page shows the real lease after the lease event, best effort within a frame"
  - id: P2
    story: "the nx net CLI reads the same state, and a change of the network configuration goes through the policy gate"
    state: planned
    gate: "test_reject_unprivileged_net_config; QEMU ladder with the CLI's output"
---

## Context

Once the offline networking control-plane daemons exist (`TASK-0138`), we need user-visible controls and
developer tooling:

- Settings → Network page (DSL),
- a small CLI (`nx net`) for deterministic automation,
- OS selftests and a postflight that proves the QEMU run without relying on external networking.

## Goal

Deliver:

1. Settings → Network (DSL) page:
   - status card: mode, iface, address/gateway/DNS, lease seconds (if present)
   - controls:
     - mode selector (Offline / Airplane / Sim DHCP / Static)
     - static fields (IP/mask/gw/dns)
     - hosts editor (writes to `state:/net/hosts.nxs` if `/state` exists; otherwise uses in-memory override with explicit “non-persistent” label)
       - authoring/debug view remains JSON: `nx net hosts export --json` (and optional import) uses deterministic JSON
     - “Sync Time Now” (calls timesyncd)
   - markers:
     - `settings:network open`
     - `settings:network mode=<...>`
     - `settings:network static set`
     - `settings:network dns host added`
2. CLI `nx-net`:
   - `nx net status`
   - `nx net mode get|set ...`
   - `nx net static set ...`
   - `nx net dns resolve/preload/flush/stats`
   - `nx net time sync`
   - stable output lines designed for deterministic parsing
3. Policy integration (optional but preferred):
   - configuration operations require `policyd.require(network.configure)` (system-only by default)
   - if policyd is not present yet in the OS build, the task must:
     - either gate config operations to “system subject” only, or
     - emit an explicit `stub` marker and skip enforcement (must be honest)
4. OS selftests (bounded):
   - wait for `netcfgd/dhcpcd/dnsd/timesyncd: ready`
   - switch to simDhcp, resolve `example.local`, add a hosts override, run syncNow
   - print:
     - `SELFTEST: net v1 dhcp ok`
     - `SELFTEST: net v1 dns ok`
     - `SELFTEST: net v1 hosts ok`
     - `SELFTEST: net v1 time ok`
5. Postflight + docs:
   - `tools/postflight-net-v1.sh` delegates to host tests + bounded QEMU run
   - docs under `docs/network/` plus testing marker list

## Non-Goals

- Kernel changes.
- Enabling webviewd http(s) navigation (stays blocked).
- Real DHCP/DNS/NTP networking (that’s `TASK-0004`+future).

## Constraints / invariants (hard requirements)

- Offline-only: no external network sockets and no dependency on QEMU net backends.
- Deterministic UI tests and deterministic CLI output.
- No `unwrap/expect`; no blanket `allow(dead_code)`.

## Stop conditions (Definition of Done)

### Proof (Host) — required

- `network_basics_v1_host` stays green
- new host tests for UI/CLI (goldens) if added

### Proof (OS/QEMU) — required

UART includes:

- `netcfgd: ready`
- `dhcpcd: ready`
- `dnsd: ready`
- `timesyncd: ready`
- `SELFTEST: net v1 dhcp ok`
- `SELFTEST: net v1 dns ok`
- `SELFTEST: net v1 hosts ok`
- `SELFTEST: net v1 time ok`

## Touched paths (allowlist)

- `userspace/systemui/dsl/pages/settings/Network.nx` (new)
- `userspace/systemui/dsl_bridge/` (extend for netcfg/dns/time)
- `tools/nx-net/` (new)
- `source/apps/selftest-client/`
- `tools/postflight-net-v1.sh`
- `docs/network/`

## Plan (small PRs)

1. DSL Network page + bridge adapters + markers (host-first)
2. nx-net CLI + stable output
3. selftests + postflight + docs
