---
schema: 1
title: "OS markers"
role: reference
subsystem: devx
sources: [source/apps/selftest-client/proof-manifest/markers, source/apps/selftest-client/proof-manifest/phases.toml, tools/nx/chains/markers.txt, tools/nx/chains/net-lease.txt, scripts/qemu-test.sh, scripts/check-chain-markers.sh, scripts/check-net-lease-chain.sh, config/fail-marker-allow.txt, config/fail-marker-allow-mttcg.txt]
contracts: [RFC-0013, RFC-0014, RFC-0038, RFC-0108]
verified: 2026-12-28
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# OS markers

> **Purpose** — where the UART marker truth lives, how a marker is declared, which gates judge a run, and how to find a marker.
> **Owns** — the reference only; the data is `source/apps/selftest-client/proof-manifest/` and `tools/nx/chains/markers.txt`.
> **Contracts** — [RFC-0014](../rfcs/RFC-0014-testing-contracts-and-qemu-phases-v1.md) (phases), [RFC-0038](../rfcs/RFC-0038-selftest-client-production-grade-deterministic-test-architecture-refactor-v1.md) (manifest as the one marker source), [RFC-0013](../rfcs/RFC-0013-boot-gates-readiness-spawn-resource-v1.md) (readiness), [RFC-0108](../rfcs/RFC-0108-ux-latency-contract-instant-and-smooth-as-numbers.md) (judged measurement lines)
> **Invariants** — no fake green (CLAUDE.md `no-fake-green`): `*: ready` / `SELFTEST: * ok` only after the real behavior, stubs print `stub`/`placeholder`. A marker string is a stable contract. This page copies no marker lists.
> **Read next** — [proof-manifest.md](proof-manifest.md), [run-logs.md](run-logs.md), `.claude/skills/boot-proof/SKILL.md`

## Where the truth lives

| Source | Holds | Read by |
|---|---|---|
| `source/apps/selftest-client/proof-manifest/markers/*.toml` | every marker literal, its phase, `proves`, profile gates | `selftest-client` build (`M_*` constants), `nexus-proof-manifest` CLI, `scripts/qemu-test.sh`, `tools/os2vm.sh`, `nexus-evidence` |
| `source/apps/selftest-client/proof-manifest/phases.toml` | the 12 RFC-0014 phases and their order | the same |
| `source/apps/selftest-client/proof-manifest/profiles/*.toml` | which lane expects what (`emit_when`/`forbidden_when` resolve against these) | the same |
| `tools/nx/chains/markers.txt` | cross-service chain markers, by group | `cargo test -p nx`, `scripts/check-chain-markers.sh` |
| `scripts/qemu-test.sh` | lane-only ladders (`USB_MARKERS`, `USB_INPUT_MARKERS`, `LOWMEM_INPUT_MARKERS`, …) and `RUN_PHASE` slices | the harness itself |
| `config/fail-marker-allow.txt`, `config/fail-marker-allow-board.txt`, `config/fail-marker-allow-mttcg.txt`, `config/fail-marker-allow-<profile>.txt` | tolerated `FAIL` lines, each with its tracking reference; the third holds the timing verdicts a multi-hart QEMU lane (MTTCG, the host's wall clock) cannot judge — one-hart lanes under icount and the board keep judging them; a lane's own list (today `smp8`) names what that one lane cannot judge and the phase that removes the entry | FAIL gate |

## Phases

<!-- gen:markers -->
| # | phase | markers | declared in |
|---|---|---|---|
| 1 | `bringup` | 718 | board.toml, bringup.toml, ota.toml, ui.toml, usb.toml |
| 2 | `ipc_kernel` | 29 | ipc_kernel.toml |
| 3 | `mmio` | 14 | mmio.toml |
| 4 | `routing` | 56 | routing.toml |
| 5 | `ota` | 73 | ota.toml |
| 6 | `policy` | 64 | policy.toml |
| 7 | `exec` | 87 | exec.toml |
| 8 | `logd` | 56 | logd.toml |
| 9 | `vfs` | 32 | vfs.toml |
| 10 | `net` | 112 | board.toml, net.toml, wlan.toml |
| 11 | `remote` | 52 | remote.toml |
| 12 | `end` | 236 | board.toml, end.toml, login.toml, ui.toml, usb.toml |

1529 markers in 17 files.
<!-- /gen:markers -->

## Declaring a marker

1. Add the entry to the phase's file under `markers/`:
   ```toml
   [marker."dsoftbusd: transport selected tcp"]
   phase = "net"
   proves = "QUIC path actually used (TCP fallback banned on the 2-VM lane)"
   forbidden_when = { profile = "os2vm" }
   ```
   Optional keys: `emit_when`, `emit_when_not`, `forbidden_when` (`{ profile = "<name>" }`,
   matched along the `extends` chain), `introduced_in`. Literals match as substrings of a UART
   line, so one ending in a space or `(` acts as a prefix for a line that carries values.
2. `cargo build -p selftest-client` regenerates `markers_generated.rs` with
   `pub(crate) const M_<KEY>: &str`.
3. Emit through the constant: `emit_line(crate::markers::M_<KEY>)`. `just arch-gate` (Rule 3 in
   `scripts/check-selftest-arch.sh`) fails on a hand-written `SELFTEST:`/`dsoftbusd:` literal
   outside `markers.rs` / `markers_generated.rs`. Services other than `selftest-client` print
   their lines themselves; the manifest still declares them.
4. Changing or renaming a marker: update the emitter, the manifest, `scripts/qemu-test.sh` (if a
   lane ladder names it), `tools/nx/chains/markers.txt` + the chain contract (if it is a chain
   marker), and docs, in one change.
5. Check: `cargo test -p nexus-proof-manifest`;
   `cargo run -p nexus-proof-manifest -- list-markers --profile=<p>` prints the expected ladder.

Markers are ASCII. `dbg:` lines are never markers. A guest writes no line per keystroke or per
frame (privacy rule, `docs/standards/SECURITY_STANDARDS.md`).

## Gates on a run

| Gate | Where | Fails when | Off switch (manual only) |
|---|---|---|---|
| Ladder | `scripts/qemu-test.sh` (`list-markers --profile`) + lane ladders | a required marker is missing; prints `first_failed_phase=` and `missing_marker=` | — |
| Deny-by-default | `nexus-proof-manifest verify-uart` | an unexpected or `forbidden_when` marker appears (all lanes except the non-display list in `profile_has_display` and `display-gpu`) | `PM_VERIFY_UART=0` |
| FAIL gate | `scripts/qemu-test.sh` | any `SELFTEST:`/`KSELFTEST:` `FAIL` line not in `config/fail-marker-allow.txt` (a lane with more than one hart also reads `config/fail-marker-allow-mttcg.txt`) | `FAIL_MARKER_GATE=0` |
| Chain contract | `scripts/check-chain-markers.sh` | a chain group of `tools/nx/chains/markers.txt` the lane covers is missing | `MARKER_CONTRACT=0` |
| Net-lease chain | `scripts/check-net-lease-chain.sh` (QEMU lanes and `scripts/board-test.sh`) | a link up's segment reaches no address, a server answer reads `xid=other`, `bad≠none` or `repeat=yes`, a DHCP frame the driver never resolved, or stack and driver sums of one frame differ (order and budgets: `tools/nx/chains/net-lease.txt`; an exceeded budget is a WARN); a restarted driver counts its frames from 1 again, so frames are matched within one life of the driver | `MARKER_CONTRACT=0` |
| Network driver's return | `scripts/check-net-restart.sh --driver virtionetd\|emacd` (lane `net-kill`; `scripts/board-test.sh` when the log holds a kill) | of seven steps one is missing or out of order: the driver asked to end with its device running, the device orphaned, the death seen by init, the device found running, the claim that freed bytes, the device up again, the transfer whole; or init did not say `service restarted` exactly once | — |
| WiFi chip behind the SD host service | `scripts/check-wlan.sh` (`scripts/board-test.sh` section 3a') | the counters at the chip's first answer show more than one notify in four operations, a dead line, waits over 20 µs in the mean or refusals; one of the harness's three kills (`wifid` twice, `sdhostd` once) misses a step or init says other restarts; no radio, no ended scan, no network heard, an address in a line; with `--joined` (`WLAN_EXPECT=joined`) no network joined or no address. Times over 120 % (first event, scan) or 150 % (address) of the stock system's are said and stay green | — |
| Simulated radio | `scripts/check-wlan-sim.sh --lane join\|again` (lanes `wlan-sim`, `wlan-sim-again`) | a step (join, default way, driver's return, silence, login password) is missing or before its cause; an address over 10 s late; a failed join; an app that misses the new driver or knows the radio before a login; the network saved twice; a name, passphrase or password in the log, also in hex | — |
| Network speed | `nx net perf <uart.log> --check` (lane `net-kill`; `scripts/board-test.sh` section 3a when the image carries the desk's address) | a direction has no run, no kernel window stands behind its sum, or there is a `SELFTEST: net perf FAIL` line (`why=`; `stall`: 3 s without a byte). A rate under 80 % of the stock system's on the same path (`docs/board/measurements/net-reference.toml`) is said and stays green | — |
| Store damage | `scripts/qemu-test.sh` | on `statefs-damage` nothing was found or healed; on any other lane `statefsd: damage found (` | — |
| Memory limit | `scripts/qemu-test.sh` | `KINIT: mm limit (` names a process that is not the heap probe (`sid=0x0`); on `many-apps` no `SELFTEST: heap grow 256m ok (` | — |
| Storage speed | `nx disk perf <uart.log> --check` (`scripts/board-test.sh` section 3a0; any lane's log by hand) | the reading is not whole: `SELFTEST: disk perf file (dir=write\|read` or the `blkd: perf (op=… shape=next` line beside it is missing, or `SELFTEST: disk perf FAIL (step=`. A rate under 80 % of the stock system's is said and stays green | — |
| Network state | `nx net status <uart.log> --check` (QEMU lanes whose log has a `net: state` line; `scripts/board-test.sh` adds `--expect bound`, `NET_EXPECT=<state>` for a cycle that ends otherwise) | a `net: state` line the stack's own codec cannot parse, or (board) no interface ends in the expected state | `MARKER_CONTRACT=0` |
| TLS fetch | `scripts/qemu-test.sh` under `REQUIRE_QEMU_DHCP=1` (the lane starts `nx lab tls` and writes `lab-tls.json`); `scripts/board-test.sh` section 3d | a `SELFTEST: tls fetch`/`tls reject` marker or `fetchd: trust loaded (roots=1 pins=7)` is missing, the lab server counted other than 3 requests and 3 completed handshakes (QEMU), or a `fetchd:` line names a host, an address or a URL. Without a lab endpoint: `SELFTEST: tls fetch skipped (no lab endpoint)`, no proof | — |
| Bus on the real link | `scripts/board-test.sh` section 3e → `nx lab peer judge` (the desk ran `just lab-peer run` while the board booted) | the board's `SELFTEST: quic data transfer ok (bytes=262144`, `mux bulk ok` or `bus ping ok` is missing; the desk's summary is missing, not `ok`, not over a LAN interface, or of another boot (its ids are not in the board's `dsoftbusd:` lines); no `dsoftbusd: msg1 refused (unadmitted)`; or a line carries an id or an address. Without a lab peer: `SELFTEST: bus real link skipped (no lab peer)`, no proof | — |
| Trace contract | `scripts/qemu-test.sh` (RFC-0107) | the boot disk's kept trace differs from the UART | — |
| Pixel proof | `tools/pixel_proof_judge.py` (`visible*` lanes) | the desktop or settled frame is black, has an unpainted band, or equals the splash | — |
| Evidence seal | `scripts/qemu-test.sh` post-pass | assemble/seal fails when sealing is required ([evidence-bundle.md](evidence-bundle.md)) | `NEXUS_EVIDENCE_DISABLE=1` (rejected under `CI=1`) |

Check a chain group against any log: `just check-markers build/logs/<run>/uart.log` or
`bash scripts/check-chain-markers.sh --log <uart.log> --groups input-live`. A group a lane covers only in part, checked on a board boot: `files-batch` (RFC-0133) — `apphost: dsl svc files.<method> ok
(done=N failed=M)`, one per many-files batch of Stash, numbers only; `usb-visible` requires trash and restore.
The lease path, hop by hop with
times and the first divergence: `scripts/check-net-lease-chain.sh --log <uart.log>` (`--self-test` proves the checker).
What the stack last said of each interface, with no identifying value:
`nx net status [<uart.log>]`.
The network's speed in one line, then beside the stock system's: `nx net perf [<uart.log>]`; the storage's, with
what bounds a file: `nx disk perf [<uart.log>]`; per board cycle both: `nx ledger series add <uart.log>`.

## Kinds of lines

- **Readiness** — `<svc>: ready` (serves its contract) vs `init: up <svc>` (init saw `@ready`).
- **Proof** — `SELFTEST: … ok` / `KSELFTEST: … ok`, with a matching `FAIL` form where a probe can fail.
- **Explicit absence** — a lane without a device prints why, e.g. `init: usb plane none (no host
  controller)`; the ladder requires the honest absence line, not silence.
- **Measurement** — numbers without a verdict (e.g. `KSELFTEST: ipc stats (`); the ladder pins the prefix only.
  `apphost: raster split (rows= px= boxes= runs= pick_us= ground_us= boxes_us= text_us= alpha_us=
  clock_ns=)` is one per app-host process (TASK-0367 P0): its first full surface painted with a
  clock read between a row's stages — the ground fill, the boxes, the text runs, the straight-alpha
  conversion — each sum stated with the clock reads taken off (`clock_ns` a read, one per row and
  stage). No rung names it.
  `windowd: damage zero (… cause=blit …)` and `gpud: glass rest misses (… band=)` are measurements too.
- **Chain hops** — `<svc>: chain <X><n> …`, once per boot per hop, in groups the contract names
  (`input-route` I5–I6, `input-live` I1–I2, `input-chord` K1–K4: a keyboard chord from hidrawd
  through inputd to windowd on the key channel). A `hops` line times a hop with numbers only, e.g.
  `inputd: hops chord (code= report>push=`, `windowd: hops input (staged>applied=`,
  `apphost: hops motion (pulse>sent= ticks= paint_us= rows= px= tokens=`,
  `apphost: hops hover (n= rastered=` (hovers that changed the control, how many asked for a
  raster — a hover is motion, so 0); RFC-0108 §hops lists them all. A slow frame prints its record once, when idle (`<svc>: hops one/hist/cost`); `nx hops <uart.log>` joins them into one timeline per frame. On the board the
  last hop present names where a human's input stopped.
- **Judged measurement** (RFC-0108) — `<service>: ux <name> <ok|warn|FAIL> (… budget_<unit>=<n>)`.
  Budgets live only in `source/libs/nexus-ux-budgets/src/lib.rs`; the rung is the prefix
  (`gpud: ux frame `), the verdict is judged by the FAIL scan and its allow-lists.
- **Build provenance** — gpud's first line `gpud: features=…` names the compiled feature set;
  `scripts/check-bundle-provenance.sh` checks the bundle for it.

Interactive boots (`just start`) fold routine lines into per-service verdicts and expand only
failures (RFC-0068); proof boots print every line raw. Headless GPU coverage is
`just ci-os-display-gpu-pci`; the visible desktop is `just start` or `just start-vnc`
(judge a frame with `tools/visual-postflight.py`).

## Finding a marker

```bash
# Which phase/file declares it, what it proves, which profiles gate it
grep -rn -A4 'marker."SELFTEST: policy allow ok"' source/apps/selftest-client/proof-manifest/markers/
# Who emits it
grep -rn 'M_SELFTEST_POLICY_ALLOW_OK' source/apps/selftest-client/src/
# Is it a chain marker or in a lane ladder
grep -n 'policy allow ok' tools/nx/chains/markers.txt scripts/qemu-test.sh
# The full expected ladder of one profile
cargo run -q -p nexus-proof-manifest -- list-markers --profile=smp1
# Did the last run print it
grep -a 'SELFTEST: policy allow ok' "$(ls -dt build/logs/*--*/ | head -1)uart.log"
```
