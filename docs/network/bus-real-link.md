---
schema: 1
title: "The bus on the real link (board and desk)"
role: guide
subsystem: distributed
sources: [tools/nx/src/lab_peer, scripts/board-test.sh, source/apps/selftest-client/src/os_lite/phases/remote.rs, source/apps/selftest-client/proof-manifest/markers/remote.toml, policies/overlays, source/services/policyd/build.rs, source/drivers/net/emacd/src/device/start.rs]
contracts: [RFC-0128, ADR-0107, RFC-0105]
verified: 2026-12-18
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# The bus on the real link (board and desk)

> **Use this when** you prove DSoftBus between the board and a second device over the desk's LAN,
> or read why that proof is red.
> **Read next** — [dsoftbus.md](dsoftbus.md), [../testing/network-distributed-debugging.md](../testing/network-distributed-debugging.md)

## Shape

The second device is a process on the desk: `nx lab peer` (`tools/nx/src/lab_peer`) runs the
bus's own core (`userspace/dsoftbus/core`: discovery, the QUIC-v2 session, mux, the diag sink)
over the desk's LAN sockets, with a random lab key under `build/lab/bus/` (git-ignored, never
printed). It needs no root.

The board admits it by ONE build-time overlay. The shipped policy names no remote principal;
`NEXUS_REMOTE_OVERLAY=<absolute path>` adds `[remote."<id>"]` rows to the image being built
(policyd's build script; ADR-0107, amendment 2026-12-18). A row needs a `cidr` inside a private
range and an id the policy does not name yet; anything else fails the build with its reason. The
2-VM lane sets the variable to `policies/overlays/os2vm-remotes.toml`.

The board's MAC hands the stack every group frame (`emacd: rx filter (groups=all …`); the stack
drops what it did not join.

## Steps

| Step | Command | Does |
|---|---|---|
| 1 | `just lab-peer pin` (the board running our system on the LAN) | hears the board's announce on the group, writes its id to `build/lab/bus/board.id` |
| 2 | `just lab-peer init --cidr <the desk's private range>` | the lab key (its id below the board's, so the desk dials) and the overlay row with `bus.peer`, `remote.bus.diag`, `remote.samgr.resolve` |
| 3 | `env $(just lab-peer env) <the board image build>` | the image with the overlay and `NEXUS_LAB_BUS_PEER` (the selftest's peer) |
| 4 | `just lab-peer run` while the board boots | the ladder, the stranger, `build/lab/bus/summary.json`; ends by itself |
| 5 | `scripts/board-test.sh` (section 3e) | `nx lab peer judge --log <uart.log>`: trace and summary must describe the same boot |

An image built without step 3 prints `SELFTEST: bus real link skipped (no lab peer)`: reported,
never a proof.

## Rungs

| Rung | Asked by | Seen in |
|---|---|---|
| discovery by the group, admission, key binding, session | both | summary `host_to_board=group`; `dsoftbusd: peer admitted`, `identity bound`, `session up` with the lab id |
| 262144 bytes up, ping | the board's selftest | `SELFTEST: quic data transfer ok (bytes=262144`, `mux bulk ok`, `bus ping ok` |
| 262144 bytes down | the desk | summary `asked.diag_ok` |
| a resolve with a forced trace | the desk | `dsoftbusd: trace context propagated root=… trace=…` with the summary's trace id |
| a right the row does not grant | the desk | summary `right_refused` |
| a stranger: two announces, one MSG1 | the desk | `dsoftbusd: peer refused (acl) … stage=announce`, `msg1 refused (unadmitted)`, summary `answers=0` |

The gateway services beyond samgr and bus/diag are not asked on the real link; the 2-VM lane
proves them.

## Reading a red

The judge names each failed check and prints "missing", never an id or an address; the summary's
`missing` list names the desk's rung.

| Sign | Cause to look at |
|---|---|
| `host_to_board=unicast` or `none`, `board_announces_heard>0` | the board never heard the group: `emacd: rx filter (`, the switch |
| `board_announces_heard=0` | the desk's interface or range (`--addr`), the cable, the board's lease |
| the lab id is missing in the board's lines | the image was built without step 3, or with another lab key |
| the trace id is missing | the summary is from another boot: run step 4 again with this boot |
