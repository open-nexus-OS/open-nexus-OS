---
schema: 1
id: TASK-0331
title: "Network proof lanes on a real network: cross-device discovery (W1), a peer for `quic-required` (W2), runner truth (W3h) — board ↔ QEMU/host"
status: done
status_note: "seeded 2026-09-21 by the hardware fast track — `tasks/IMPLEMENTATION-ORDER.md`; rewritten to end state at its block's P0"
owner: ["@runtime"]
created: 2026-09-21
updated: 2026-12-18
subsystem: networking
kind: protocol
novelty: variant
estimate: 4
started: 2026-12-10
done: 2026-12-18
active_days: 3
dates_source: recorded
variance_note: "3 active days against 4: P0 two days inside package B3.9, P1 one day — the second device was a desk process on the bus's own core, not a second machine or a ported host stack"
goal:
  metric: "nodes of the 2-VM lane that find each other and hold a QUIC bus session"
  baseline: "0 of 2 (the lane panics at boot: its payload lacks the hand-off files since 989b1474; quic-required red since 2026-08)"
  target: "2 of 2: discovery, a QUIC-only session and the bus ladder on both nodes"
  instrument: "just ci-os-os2vm verdict + both nodes' UART markers"
  result: "2 of 2 on QEMU (os2vm green with the remote overlay) and board to desk on the real link: discovery by the group, a QUIC session (handshake 20 ms), 262144 verified bytes each way, a traced resolve, a refused right, a stranger unanswered"
consumer: TASK-0024
depends_on: [TASK-0248, TASK-0249, TASK-0193]
implements: [RFC-0014]
links:
  - label: "Execution order (the lane this belongs to)"
    target: tasks/milestones/hardware-network.md
  - label: Playbook
    target: CLAUDE.md
  - label: "Extracted from"
    target: tasks/TRACK-NETWORK-PROOF-LANES.md
  - label: "Marker contract"
    target: source/apps/selftest-client/proof-manifest/markers/net.toml
  - label: "2-VM harness"
    target: "tools/os2vm.sh, docs/rfcs/RFC-0010-*.md"
  - label: Prerequisites
    target: "tasks/TASK-0248-*.md, tasks/TASK-0249-*.md (real NIC), tasks/TASK-0193-*.md (TLS)"
phases:
  - id: P0
    story: "two QEMU machines find each other and the QUIC lane has its peer: discovery across the 2-VM harness, a peer for quic-required, the runner's truth"
    state: done
    gate: "just ci-os-os2vm green — it runs the declared runner; QUIC markers required, TCP fallback forbidden; quic-required folded into os2vm, ci-os-quic deleted; the rewritten bus ladder on both nodes"
    started: 2026-12-10
    done: 2026-12-11
    evidence: build/logs/os2vm--2026-12-11T10-36-09
    note: "2026-12-11: package B3.9 — os2vm green at 7.7 % loss (every phase, evidence, chain markers A 32/32 B 15/15); headless/dhcp/smp/many-apps, check, test-host, dep-gate green; board cycle board--2026-12-11T11-33-51 regression-clean (FAIL set = board--2026-12-09T14-48-42)."
  - id: P1
    story: "the board and a host find each other on the real link and the distributed ladders run across it"
    state: done
    gate: "just ci-network green board to host; a two-device proof"
    started: 2026-12-18
    done: 2026-12-18
    evidence: build/logs/board--2026-12-18T15-23-39
    note: "2026-12-18: board and a desk lab node on the LAN — discovery by the group, the desk dials, handshake 20 ms, 262144 verified bytes each way (up 14378 kbit/s, down 18893), ping 12 ms, a traced resolve, a refused right, a stranger unanswered (msg1 refused 1); board-test green (127 rungs, section 3e: peer, trace and stranger match); ci-network green (dhcp--2026-12-18T13-05-23, os2vm--2026-12-18T13-08-36 with the remote overlay); net-lease chain green across two switch toggles (3 segments bound, 0 FAIL)"
---

## Origin

Extracted from `tasks/TRACK-NETWORK-PROOF-LANES.md` (W1/W2/W3h; `just ci-network` red since ≥ 2026-07-24). The track is dissolved; the network family `0024 → 0030 → 0038 → 0040` follows this ledger once its lanes are green.

## Context

dsoftbus cross-device discovery never happens in the 2-VM lane (`OS2VM_E_DISCOVERY_TIMEOUT`, 1 of 5 exit criteria met); `quic-required` demands a peer the single-VM profile cannot have; the declared `runner` is documentation only. With the board on a real network (N1/N2), the peer becomes real: board ↔ QEMU/host.

## Goal

`just ci-network` green with a real second device: discovery over the real link, a QUIC peer, the profile runner executed as declared; exit criteria of the dissolved track met and recorded here.

## Non-Goals

The network family's own content (0024 QUIC v2, 0030 discovery hardening, 0038 tracing, 0040 remote observability) — they run after this ledger.

## Packages (from the order file; the P0 rewrite fixes them)

- **N5** — W1 discovery on the real link, W2 peer for `quic-required`, W3h runner truth; then the family in order. Gate: `just ci-network` green + a two-device proof (board ↔ QEMU/host).

## P1 (2026-12-18): the real link

Design (architect, `build/agents/result-architect-task0331-p1-real-link-2026-12-18.md`):

- **Scope** — the second device is a process on the desk (`nx lab peer`, the bus's core over LAN
  sockets); the gateway services beyond samgr and bus/diag are not asked on the real link (the
  2-VM lane proves them).
- **Invariant** — the shipped policy names no remote principal; a row reaches an image only through
  the build-time overlay (`test_reject_overlay_*`, `shipped_policy_names_no_remote_principal`); a
  summary of another boot cannot pass the judge (`test_reject_a_summary_of_another_boot`).
- **Contract** — ADR-0107 amendment 2026-12-18, RFC-0128 Proof, RFC-0105 amendment 2026-12-18 (a
  driver delivers the group frames the link carries); guide `docs/network/bus-real-link.md`.

Found on the way: the board's MAC dropped every group frame (its hash words were never written);
the driver now passes all of them and the stack filters
(`docs/board/measurements/2026-12-14-ethernet-entropy-clock/README.md`, follow-up 2026-12-18).

Observed, not acted on: two daemons that open a stream of the same service with the same call
number at the same moment collide on the session's one name space (the lab node counts from its
own base instead).

## Constraints / invariants (hard requirements)

- **No fake success**: no `*: ready` / `SELFTEST: * ok` markers unless the real behavior happened; a
  human-visible board check is an operator-acked `board-visual:` marker, never prose.
- **The FDT is the one hardware truth**: no address, IRQ, frequency or hart count outside the parser.
- **Firmware blobs** only under `resources/firmware/<device>/` with provenance + license and a gate.
- **Vendor kernel code is reference only**; openly licensed userspace driver code may be ported.
- **Rust hygiene**: no `unwrap`/`expect` on untrusted input; `forbid(unsafe_code)` in userspace crates
  except the one documented MMIO/DMA seam per driver.

## Red flags / decision points

- **RED**: the measurements named in the order file (R-items) are done BEFORE the end-state rewrite.
- **YELLOW**: —
- **GREEN**: —

## Definition of Done

Filled at P0 from the order file's gates: host tests → QEMU profile → board lane marker(s), old
mechanism deleted with a gate against its return, docs sweep (CHANGELOG, board, RFC/ADR status).
