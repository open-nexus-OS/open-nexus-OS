---
schema: 1
title: "Network and distributed debugging"
role: reference
subsystem: devx
sources: [tools/os2vm.sh, scripts/qemu-test.sh, scripts/board-test.sh, tests/remote_e2e, userspace/dsoftbus, source/services/dsoftbusd, tools/nx/src/lab_peer, tools/nx/src/lab_bulk.rs, tools/nx/src/net_perf.rs, tools/pcap_summary.py]
contracts: [RFC-0007, RFC-0010, ADR-0025]
verified: 2026-12-27
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# Network and distributed debugging

> **Purpose** — how to prove and debug networking and DSoftBus: the host suites, the single-VM network lanes, and the `tools/os2vm.sh` 2-VM harness with its knobs, artifacts and typed failures.
> **Owns** — operations of `tools/os2vm.sh` and the network gates of `scripts/qemu-test.sh`; addresses and subnets are in `docs/network/address-matrix.md`
> **Contracts** — [RFC-0007](../rfcs/RFC-0007-dsoftbus-os-transport-v1.md) (DSoftBus OS transport), [RFC-0010](../rfcs/RFC-0010-dsoftbus-cross-vm-harness-v1.md) (cross-VM harness), [ADR-0025](../adr/0025-qemu-smoke-proof-gating.md) (network proofs are opt-in per profile)
> **Invariants** — host first. A transport claim needs marker and wire evidence together. Network gates are selected by profile, never by `REQUIRE_*` in a recipe.
> **Read next** — [e2e.md](e2e.md), [run-logs.md](run-logs.md), [os-markers.md](os-markers.md)

## Proof ladder

| Layer | Proves | Run |
|---|---|---|
| Host unit | wire formats, Noise/session state machines, mux bounds, `test_reject_*` | `just test-dsoftbus-host`, `just test-dsoftbus-mux`, `just test-dsoftbus-quic`, `cargo test -p nexus-net-os` |
| Host E2E | discovery → auth → remote proxy over `FakeNet` | `cargo test -p remote_e2e` |
| QEMU 1-VM | smoltcp interface, DHCP; dsoftbusd's discovery socket (no session without a peer) | `just ci-os-dhcp`, `just ci-os-dhcp-strict` |
| QEMU 1-VM, driver killed | the network's speed is read; then the driver exits with its device running; init restarts it, the new one resets and claims the device, lease and sockets live on (RFC-0134) | `just ci-os-net-kill` |
| QEMU 1-VM, a second device | a simulated WiFi joined from Settings, its lease, the default way to the radio and back, drivers and access points gone and back, the login password set; the next boot joins without a user and asks for it (RFC-0136, RFC-0137, RFC-0138) | `just ci-os-wlan-sim` |
| QEMU 2-VM | discovery and admission (UDP group), the QUIC session over a lossy link, mux, remote packagefs/statefs, diag transfer, acl, trace, obs, perf budgets, soak | `just ci-os-os2vm` |
| Board ↔ desk | discovery, admission, session, 256 KiB each way, ping, a traced resolve, a refused right, a stranger — over the desk's LAN | `just lab-peer run` + `scripts/board-test.sh` section 3e ([bus-real-link.md](../network/bus-real-link.md)) |

`just ci-network` runs `ci-os-dhcp`, `ci-os-net-kill`, `ci-os-wlan-sim` and `ci-os-os2vm`. Neither `just test-all` nor CI runs it.

## Single-VM gates (`scripts/qemu-test.sh`)

Every lane requires `net: smoltcp iface up`. Profiles add:

| Profile | Env it declares | Requires |
|---|---|---|
| `dhcp` | `REQUIRE_QEMU_DHCP=1` | a DHCP lease (no fallback by deadline, RFC-0105 §2) |
| `dhcp-strict` | + `REQUIRE_QEMU_DHCP_STRICT=1` | DHCP bound, ping and DNS proof; DNS fail markers rejected |
| `net-kill` | `NEXUS_SELFTEST_PROFILE=net-kill` (extends `dhcp`) | a whole speed reading (`nx net perf --check`), a driver's return in order (`scripts/check-net-restart.sh`), `nx lab bulk`: one whole stream, four runs each way, none broken |
| `wlan-sim`, `wlan-sim-again` | `NEXUS_SELFTEST_PROFILE=wlan-sim`; the second boots the first one's disk | join, returns and login in order, the way back within 10 s, no name, passphrase or password in the log (`scripts/check-wlan-sim.sh`) |
| `os2vm` | `OS2VM_DROP_SESSION_EVERY=13` | runs under `tools/os2vm.sh` (below), not this script |

No lease? Read the stack's account first: `nx net status <uart.log>` prints the switch, the link
and the state each interface ended in. `switch held` = the settings never said `net.ethernet`
(`net: admin held (settings)` with no `net: admin up` after it: settingsd did not answer the watch);
`switch off` = the key is `off`; `link down` = the driver's word. `SELFTEST: net config denied ok`
proves the gate; the line `settingsd: set denied key=net.ethernet policy=<deny|unreachable|unattributed>`
names why a write was refused. The same marker covers the known WiFi networks (RFC-0136): the harness
asks to save, join, change, forget and list, and each is refused with its own line,
`settingsd: net denied op=<op> policy=<…>`.

How fast is the network? `nx net perf <uart.log>` prints rate, answer time, CPU cost per megabyte
and idle wakes, each beside the stock system's. A board needs an
image with `NEXUS_LAB_BULK_ADDR=<desk>:12500` and `nx lab bulk --listen <desk>:12500`;
`nx ledger series add` keeps the cycle's values.

A bus session needs a peer (RFC-0128): a single VM prints `dsoftbusd: discovery up (group
239.42.0.1:37020)` and `dsoftbusd: ready` and no session.

## 2-VM harness (`tools/os2vm.sh`)

Recipes: `just ci-os-os2vm` (= `just test-os os2vm`: runs the harness — whose `end` phase checks
the `os2vm` chain group on both nodes' logs — then the group's plain lines once more against node
A's log), `just os2vm` (harness only), `just os2vm-pcap` /
`just test-dsoftbus-2vm-pcap` (with packet capture). Direct:
`RUN_OS2VM=1 RUN_TIMEOUT=180s OS2VM_PROFILE=ci tools/os2vm.sh`.

Phases, in order: `build`, `launch`, `discovery`, `session`, `mux`, `remote`, `perf`, `soak`, `end`.
`RUN_PHASE=<phase>` stops after that phase on success.

The ladder (RFC-0128; TASK-0331 P0, TASK-0024/0030/0038/0040 P1). One image; the selftest takes
its role from its address — node A 10.42.0.10 (id `09ee9c84…`, may read B's obs), node B
10.42.0.11 (id `a553711b…`, may not read A's). dsoftbusd has no role.

| Phase | Waits for | On |
|---|---|---|
| `discovery` | `dsoftbusd: discovery up (group 239.42.0.1:37020)`, then `dsoftbusd: peer admitted device=` | both |
| `session` | `dsoftbusd: session up peer=` with `transport=quic`; `dsoftbusd: transport selected tcp` is forbidden | both |
| `mux` | `dsoftbus:mux session up`, `dsoftbus:mux data ok` | both |
| `remote` | `SELFTEST: remote resolve ok`, `remote query ok`, `remote statefs rw ok`, the five `remote pkgfs … ok`, `quic data transfer ok (bytes=262144 kbps=N)`, `quic recovery ok (retransmits=N)` (only when `OS2VM_DROP_SESSION_EVERY` > 0), `quic backpressure ok`, `mux bulk ok`, `bus ping ok (rtt_us=N)`, `trace cross-node ok (trace=T parent=S)`, `obs logs read ok`, `obs metrics read ok`, `acl deny ok`, `acl allow ok`, `obs logs rate ok`; dsoftbusd's `peer refused (acl) device=`, `rate-limit active (discovery)`, `msg1 refused (unadmitted)`, `obs: scrape rejected (acl)` | A |
| `remote` | `dsoftbusd: remote statefs served`, `remote packagefs served`, `trace context propagated root=`, `SELFTEST: obs scrape denied ok`, `SELFTEST: intruder sent`, `dsoftbusd: obs: scrape rejected (rate_limit)` | B |
| `remote` | no FAIL line of the phase on either node; `link-summary.json` `dropped` ≥ 1 in both directions when the link is lossy | both |
| `end` | `scripts/check-chain-markers.sh --groups os2vm --node A` / `--node B` on each log (`tools/nx/chains/markers.txt`: plain lines on both nodes, `[A]`/`[B]` lines on one) | both |

Node A's `recovery` and `backpressure` counts come from the diag transfer's own counter deltas
(`SELFTEST: quic transfer stats (retransmits=… lost=… pto=… send_full=…)` prints them). Node B's
selftest plays the unlisted device: 40 announces of an unpinned self-certified id to the group
and two MSG1-shaped datagrams to 10.42.0.10:34567 from one client socket (two, so a deterministic
every-Nth drop cannot lose both).

### Knobs

| Knob | Values (default) | Effect |
|---|---|---|
| `OS2VM_PROFILE` | `debug` (default), `ci`, `fast-local` | `debug`: full run, PCAP on; `ci`: full run, PCAP auto; `fast-local`: through `session`, skip build, PCAP off. All use typed exits. |
| `OS2VM_DROP_SESSION_EVERY` | N (`13` from the `os2vm` profile) | the `nx lab link` relay drops every Nth bus-session frame (UDP port 34567) per direction; `0` = lossless. A value in the caller's environment beats the profile's |
| `OS2VM_SKIP_BUILD` | `0`/`1` | skip the build, check artifacts exist |
| `RUN_TIMEOUT` | duration | global bound |
| `OS2VM_MARKER_TIMEOUT_DISCOVERY` / `_SESSION` / `_MUX` / `_REMOTE` | duration | per-phase wait; falls back to `MARKER_TIMEOUT` / `RUN_TIMEOUT` |
| `OS2VM_PCAP` | `off`, `on`/`1`, `auto` | `auto` keeps captures only on failure |
| `OS2VM_PCAP_BASENAME` | (`packets`) | `<name>-A.pcap`, `<name>-B.pcap` |
| `OS2VM_EXIT_CODE_MODE` | `typed`, `legacy` | `legacy` collapses failures to `1` |
| `OS2VM_BUDGET_ENABLE` | (`1`) | enforce phase budgets |
| `OS2VM_BUDGET_DISCOVERY_MS` / `_SESSION_MS` / `_MUX_MS` / `_REMOTE_MS` / `_TOTAL_MS` | (`15000`/`5000`/`5000`/`60000`/`120000`) | `perf` phase thresholds |
| `OS2VM_SOAK_ENABLE`, `OS2VM_SOAK_DURATION`, `OS2VM_SOAK_ROUNDS` | (`1`, `15s`, `1`) | `soak` phase: liveness and no FAIL/panic markers |
| `OS2VM_SUMMARY_JSON`, `OS2VM_SUMMARY_TXT`, `OS2VM_SUMMARY_STDOUT` | paths, `0`/`1` | summary outputs |
| `OS2VM_ARTIFACT_ROOT` | (`build/logs`) | where run dirs go |
| `OS2VM_RETENTION_*` | `ENABLE` (`1`), `KEEP_SUCCESS` (`4`), `KEEP_FAILURE` (`12`), `MAX_TOTAL_MB` (`3072`), `MAX_AGE_DAYS` (`14`) | run-dir retention |
| `OS2VM_SANDBOX_CACHE_*` | `GC` (`auto`), `DIR`, `MAX_MB`, `TARGET_FREE_MB`, `MIN_AGE_SECS` | build-cache GC during `build` |

### Artifacts

A run writes `build/logs/os2vm--<ts>/`:

| File | Content |
|---|---|
| `uart-A.txt`, `uart-B.txt` | each node's serial output |
| `host-A.txt`, `host-B.txt` | each node's QEMU host stream |
| `<basename>-A.pcap`, `<basename>-B.pcap` | captures, when kept |
| `summary.json`, `summary.txt` | phase durations and budgets, first failure (`errorCode`, `phase`, `node`, `subsystem`, hint), marker hits per node, packet counters |
| `release-evidence.json` | gate snapshot for mux/link/perf/soak with artifact pointers |
| `link-summary.json`, `link.txt` | the relay's counters per direction (`forwarded`, `session`, `dropped`) and its log |
| `chain-contract-A.txt`, `chain-contract-B.txt` | the `end` phase's chain-contract check per node |
| `hypothesis.json` | triage records ([run-logs.md](run-logs.md)) |
| `result.txt`, `pids.env` | result and node PIDs |

Each node also assembles an evidence bundle ([evidence-bundle.md](evidence-bundle.md)).

### Typed failures

| Code | Exit | Subsystem |
|---|---:|---|
| `OS2VM_E_DISCOVERY_TIMEOUT` | 31 | dsoftbusd/discovery (UDP 37020 path) |
| `OS2VM_E_DISCOVERY_NODE_A_ENDED` / `_B_ENDED` | 32 / 33 | a node ended before discovery |
| `OS2VM_E_SESSION_TIMEOUT` | 41 | dsoftbusd/session |
| `OS2VM_E_SESSION_NODE_A_ENDED` / `_B_ENDED` | 42 / 43 | a node ended before the session |
| `OS2VM_E_SESSION_NO_SYN` | 44 | netstackd/connect: no SYN on the wire |
| `OS2VM_E_SESSION_NO_SYNACK` | 45 | netstackd/accept or network: SYN without SYN-ACK |
| `OS2VM_E_MUX_TIMEOUT` | 46 | dsoftbusd/mux-crossvm |
| `OS2VM_E_MUX_NODE_A_ENDED` / `_B_ENDED` | 47 / 48 | a node ended before mux |
| `OS2VM_E_REMOTE_RESOLVE_MISSING`, `_QUERY_MISSING` | 51, 52 | remote proxy resolve, query |
| `OS2VM_E_REMOTE_PKGFS_STAT/_OPEN/_READ/_CLOSE_MISSING` | 53–56 | remote packagefs steps |
| `OS2VM_E_REMOTE_PKGFS_FLOW_MISSING` | 57 | final `remote pkgfs read ok` |
| `OS2VM_E_REMOTE_SERVED_MISSING` | 58 | node B never served packagefs |
| `OS2VM_E_REMOTE_TRANSFER_MISSING` | 59 | node A's diag transfer, recovery, backpressure, bulk or ping |
| `OS2VM_E_REMOTE_STATEFS_FLOW_MISSING` | 60 | remote statefs flow |
| `OS2VM_E_REMOTE_ACL_MISSING` | 63 | the intruder burst (B) or its refusals and acl verdicts (A) |
| `OS2VM_E_REMOTE_TRACE_MISSING` | 64 | the cross-node trace (A) or its propagation (B) |
| `OS2VM_E_REMOTE_OBS_MISSING` | 67 | an obs read, B's record, or an obs refusal (acl on A, rate on B) |
| `OS2VM_E_LINK_NO_LOSS` | 69 | a lossy lane dropped nothing in a direction (`link-summary.json`) |
| `OS2VM_E_LAUNCH_LINK_FAILED` | 70 | the relay did not start |
| `OS2VM_E_CHAIN_CONTRACT` | 73 | a chain-contract line missing on a node (`end` phase) |
| `OS2VM_E_BUILD_ARTIFACT_MISSING` | 61 | build/artifacts |
| `OS2VM_E_HOST_ENOSPC` | 62 | host storage full |
| `OS2VM_E_REMOTE_STATEFS_SERVED_MISSING` | 65 | node B never served statefs |
| `OS2VM_E_REMOTE_NEGATIVE_MARKER` | 66 | selftest-client/remote |
| `OS2VM_E_LAUNCH_NODE_A_FAILED` / `_B_FAILED` | 71 / 72 | qemu/launch |
| `OS2VM_E_PERF_BUDGET_DISCOVERY/_SESSION/_MUX/_REMOTE/_TOTAL` | 81–85 | a `perf` budget exceeded |
| `OS2VM_E_SOAK_NODE_A_ENDED` / `_B_ENDED`, `OS2VM_E_SOAK_FAIL_MARKER` | 86 / 87, 88 | `soak` phase |
| `OS2VM_E_UNEXPECTED` | 99 | unclassified |

Evidence-pipeline failures (`OS2VM_E_EVIDENCE_BIN`, `_DISABLED`, `_NODE_A`, `_NODE_B`) are
recorded with the same mechanism.

## Packet capture

```bash
RUN_OS2VM=1 RUN_TIMEOUT=180s OS2VM_PCAP=on tools/os2vm.sh
```

Filters: `arp`, `udp.port == 37020` (discovery), `tcp.port == 34567 || tcp.port == 34568`
(sessions). Connections to `127/8` or the interface's own address are served inside netstackd
(RFC-0092 §5; loopback is a second smoltcp interface `lo`) and never reach the NIC, so they are invisible to a capture.

| Markers say | Wire shows | Look at |
|---|---|---|
| dial | no SYN | the connect path |
| dial | SYN, no SYN-ACK | peer listen/readiness or the network |
| session up | SYN/SYN-ACK present | transport proof holds |

## Workflow

1. Host suites first (`remote_e2e`, `dsoftbus`, `nexus-net-os`).
2. `tools/os2vm.sh` phase by phase: `RUN_PHASE=discovery`, then `session`, then `remote`.
3. `summary.json` first (classified root cause), then the UART logs, then the PCAP.
4. A distributed mux claim needs the `mux` phase checks on both nodes, not session markers alone.

## Other aids

- **Slot mismatch:** sends succeed but the receiver's queue stays empty and waits time out. Compare
  init's slot (init log) with the service's constant; prefer routing-query
  resolution.
- **Init diagnostics:** `INIT_LITE_LOG_TOPICS=general,svc-meta,probe RUN_UNTIL_MARKER=1 just test-os`
  (baked in at build time).
