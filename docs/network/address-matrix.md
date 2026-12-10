---
schema: 1
title: "Network address matrix"
role: reference
subsystem: networking
sources: [source/services/netstackd/src/os/address.rs, source/services/dsoftbusd/src/os/entry_pure.rs, source/services/dsoftbusd/src/os/session/cross_vm.rs, tools/os2vm.sh]
contracts: [ADR-0026, ADR-0025, RFC-0105]
verified: 2026-12-10
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# Network address matrix

> **Purpose** — the one normative table of subnets, addresses, gateways and DNS targets used by runtime proofs.
> **Owns** — the address table in `source/services/netstackd/src/os/address.rs` and the role constants in `source/services/dsoftbusd/src/os/entry_pure.rs`
> **Contracts** — [ADR-0026](../adr/0026-network-address-profiles-and-validation.md) (address profiles and validation), [ADR-0025](../adr/0025-qemu-smoke-proof-gating.md) (smoke proof gating)
> **Invariants** — no address outside this table. A change updates the ADR, this table and the harness gates together. DNS proofs are protocol-semantic, never source-IP-pinned.
> **Read next** — [authority.md](authority.md), [dsoftbus.md](dsoftbus.md)

## Address Profiles

| Profile | Scope | Address source | Local address/cidr | Gateway | DNS target(s) | Primary consumers |
| --- | --- | --- | --- | --- | --- | --- |
| `qemu-smoke-dhcp` | 1-VM QEMU smoke (every MAC not in the static table) | slirp DHCP lease | lease-provided (commonly `10.0.2.15/24`) | lease-provided (commonly `10.0.2.2`) | the server `IF_INFO` names | the selftest's net phase (v2 clients) |
| `os2vm-static` | 2-VM socket/mcast harness | DECLARED table MAC → address in netstackd (`net: static address <ip>/<prefix> (profile os2vm)`) | `10.42.0.<lsb-or-1>/24` | none | n/a | `netstackd` (os2vm path) |
| `os2vm-node-roles` | 2-VM role mapping for session bootstrap | fixed role assignment | node-a `10.42.0.10`, node-b `10.42.0.11` | none | n/a | `dsoftbusd` cross-VM session orchestration |

## Validation Rules

1. No new subnet/range may be introduced without updating:
   - this matrix,
   - the relevant ADR,
   - runtime tests/harness gates.
2. DNS proof acceptance must be protocol-semantic, not source-IP-pinned:
   - source port `53`,
   - DNS response header bit (QR),
   - expected TXID for probe correlation.
3. Marker contracts must remain deterministic:
   - no random IDs in gating markers,
   - no success markers on fallback/error paths unless contract says so.

## Runtime Code Anchors

- `source/services/netstackd/src/os/address.rs`
  - the declared table MAC → static address (2-VM nodes), DHCP for every other MAC — no
    fallback by deadline (RFC-0105 §2 "Timers"); the address markers and the `ADDR` event
- `source/apps/selftest-client/src/os_lite/net/` — the DNS and ping proofs (v2 clients; they left
  the stack with RFC-0105)
- `source/services/dsoftbusd/src/os/session/cross_vm.rs`
  - node-a/node-b cross-VM role mapping

## Test and Harness Anchors

- `source/services/netstackd/tests/contract/attach.rs`
  - the profile per MAC, the address lines, the `ADDR` event
- `scripts/qemu-test.sh`
  - DHCP strict gate and DNS proof checks
- `tools/os2vm.sh`
  - cross-VM marker and typed failure classification
