---
schema: 1
title: "Network address matrix"
role: reference
subsystem: networking
sources: [source/services/netstackd/src/os/address.rs, source/services/dsoftbusd/src/os/net_io.rs, tools/os2vm.sh]
contracts: [ADR-0026, ADR-0025, RFC-0105]
verified: 2026-12-27
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# Network address matrix

> **Purpose** — the one normative table of subnets, addresses, gateways and DNS targets used by runtime proofs.
> **Owns** — the address table in `source/services/netstackd/src/os/address.rs` (no service derives a role from an address: the bus's roles come from the device ids, RFC-0128 §2)
> **Contracts** — [ADR-0026](../adr/0026-network-address-profiles-and-validation.md) (address profiles and validation), [ADR-0025](../adr/0025-qemu-smoke-proof-gating.md) (smoke proof gating)
> **Invariants** — no address outside this table. A change updates the ADR, this table and the harness gates together. DNS proofs are protocol-semantic, never source-IP-pinned.
> **Read next** — [authority.md](authority.md), [dsoftbus.md](dsoftbus.md)

## Address Profiles

| Profile | Scope | Address source | Local address/cidr | Gateway | DNS target(s) | Primary consumers |
| --- | --- | --- | --- | --- | --- | --- |
| `qemu-smoke-dhcp` | 1-VM QEMU smoke (every MAC not in the static table) | slirp DHCP lease | lease-provided (commonly `10.0.2.15/24`) | lease-provided (commonly `10.0.2.2`) | the server `IF_INFO` names | the selftest's net phase (v2 clients) |
| `board-lan-dhcp` | the board on a real LAN (TASK-0138 P2) | the LAN's DHCP server, via emacd | lease-provided (a private range) | lease-provided | the name servers the lease names — the selftest may reach port 53 in `192.168.0.0/16` and `172.16.0.0/12` only (`policies/base.toml`) | the selftest's board net step (lease + `RESOLVE`) |
| `os2vm-static` | 2-VM socket/mcast harness | DECLARED table MAC → address in netstackd (`net: static address <ip>/<prefix> (profile os2vm)`) | `10.42.0.<lsb-or-1>/24` | none | n/a | `netstackd` (os2vm path) |

An interface's switch (`net.ethernet` for the cable, `net.wlan` for the radio, default `on`) is above every profile. The table is the cable's; the radio's address is always a lease (RFC-0137): while the stack holds
a switch off — or still waits for its first value — the role reads the link as down, the DHCP unit is
parked once and a held address stays applied (`source/services/netstackd/tests/contract/link/admin.rs`).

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
  - the interface's configuration role (RFC-0105 §2, states `Absent`/`Down`/`Acquiring`/
    `Unverified`/`Bound`): the declared table MAC → static address (2-VM nodes), DHCP for every
    other MAC — no fallback by deadline (RFC-0105 §2 "Timers"). Every link generation change or
    attach resumes the DHCP unit once, every down parks it (no cable = no stack wake); the held
    address survives a flap and leaves only by expiry, NAK or another lease. The address lines
    and the `ADDR` event with its cause (`nexus_net::layout::addr_cause`: bound, changed,
    refreshed, lost, unverified)
- `source/apps/selftest-client/src/os_lite/net/` — the DNS and ping proofs (v2 clients; they left
  the stack with RFC-0105)
- `source/services/dsoftbusd/src/os/net_io.rs`
  - the bus's sockets on any address (`0.0.0.0:37020` + group `239.42.0.1`, `0.0.0.0:34567`);
    the dial target is the source address of an admitted announce, never a table entry

## Test and Harness Anchors

- `source/services/netstackd/tests/contract/attach.rs`
  - the profile per MAC, the address lines, the `ADDR` event
- `source/services/netstackd/tests/contract/link.rs`, `userspace/nexus-net-os/tests/through/link.rs`
  - link flaps on the same and another network, a missed flap, no cable no wakes, expiry while
    down, renewal unanswered, NAK on renew, a driver restart (scripted DHCP peers)
- `scripts/qemu-test.sh`
  - DHCP strict gate and DNS proof checks
- `tools/os2vm.sh`
  - cross-VM marker and typed failure classification
