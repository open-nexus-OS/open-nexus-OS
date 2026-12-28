---
schema: 1
id: TASK-0194
title: "TLS in the system services on the device: a pure-Rust crypto provider, entropy from the SoC's TRNG, fetchd"
status: done
owner: ["@networking"]
created: 2025-12-27
updated: 2026-12-28
subsystem: networking
kind: service
novelty: first
estimate: 3
started: 2026-12-14
done: 2026-12-28
active_days: 2
dates_source: recorded
variance_note: "2 active days against 3: P1 (TRNG) rode in the Ethernet package, P2 (fetchd) was one day on TASK-0193's library"
goal:
  metric: "entropy and TLS on the device"
  baseline: "the board's rng entropy FAIL is allow-listed; no TLS on the device"
  target: "rngd fed by the SoC's TRNG (no tolerated rng FAIL); a TLS fetch over Ethernet by a system service"
  instrument: "board cycle + QEMU TLS fetch from the lane's lab server"
  result: "rngd on the SoC's TRNG (P1); fetchd fetches over Ethernet with the image's trust set: 3 key types, handshake 12/11/13 ms on the board (target <= 1000), 4 refusals by label, the lab server counted exactly 3 requests"
consumer: TASK-0111
links:
  - label: Vision
    target: docs/architecture/vision.md
  - label: Playbook
    target: CLAUDE.md
  - label: "Networking step 1 (virtio-net + smoltcp)"
    target: tasks/TASK-0003-networking-virtio-smoltcp-dsoftbus-os.md
  - label: "Device MMIO access model (kernel work)"
    target: tasks/TASK-0010-device-mmio-access-model.md
  - label: "WebView Net v1 OS slice (fetchd/httpstubd)"
    target: tasks/TASK-0177-webview-net-v1b-os-httpstubd-fetchd-downloadd-policy-selftests.md
  - label: "Networking v1 host devnet slice"
    target: tasks/TASK-0193-networking-v1a-host-devnet-tls-fetchd-integration.md
  - label: "Trust store unification"
    target: tasks/TASK-0160-identity-keystore-v1_1-os-attestd-trust-unification-selftests.md
  - label: "Persistence substrate (/state trust/custom roots)"
    target: tasks/TASK-0009-persistence-v1-virtio-blk-statefs.md
  - label: "Testing contract"
    target: scripts/qemu-test.sh
phases:
  - id: P1
    story: "rngd draws from the SoC's TRNG, so the device key and statefs encryption have real entropy on the board"
    state: done
    gate: "board: SELFTEST: rng entropy ok and device key persist ok without an allow-list entry"
    started: 2026-12-14
    done: 2026-12-16
    evidence: "board--2026-12-16T09-00-00: rngd: trng up (startup ok), rngd: ready, SELFTEST: rng entropy ok, SELFTEST: device key persist ok, no allow-list entry; board-test board-headless PASS (112 rungs)"
  - id: P2
    story: "TLS in the system services with the pure-Rust provider: fetchd, the process that owns outbound HTTPS for callers without a connection of their own, fetches over Ethernet with the image's trust set"
    state: done
    gate: "QEMU: a TLS fetch from the lane's lab server per leaf key type (ECDSA, Ed25519, RSA), the lab server counting exactly those requests; board: the same fetch over Ethernet, handshake <= 1000 ms per key type, best effort; test_reject_* for bad certificates and four refusals observed on the device (wrong root, wrong name, expired, pin mismatch)"
    started: 2026-12-18
    done: 2026-12-18
    evidence: "build/logs/dhcp--2026-12-18T11-51-17 (3 fetches, 4 refusals, lab-tls.json requests=3 handshakes_ok=3); build/logs/board--2026-12-18T11-40-50 (the same over Ethernet, handshake 12/11/13 ms ecdsa/ed25519/rsa, the desk lab server counted 3 requests)"
---

## Context

TLS is a library in the process that owns the connection (RFC-0129): `userspace/nexus-tls` and
`userspace/fetch` are host-proven (TASK-0193) and have no host/OS split. P1 gave the device real
entropy (rngd on the SoC's TRNG, ADR-0108); TASK-0299 gave it real time; TASK-0138 a real lease.
What is missing on the device are the three seams — the stack's stream, entropy, the clock — a
trust set in the image, and a process that performs a fetch.

## Goal (P2)

`fetchd` answers one operation, `OP_GET`: an HTTPS GET of a pinned host for a caller holding
`net.fetch`, answered with the status, the timings and the body up to one IPC frame, within 20 s
of acceptance. It runs over the three OS seams:

- the stream: `nexus_net::TcpStream` over the stack client (`userspace/nexus-net/src/client/io.rs`),
- entropy and the clock: `userspace/nexus-tls-os` (rngd per fill, timed per read; an unanchored
  clock refuses before any packet),
- the trust set: `pkg:/trust/tls/{roots.bin,pins.bin}` — what `build/trust/tls/` holds at image
  build; absent, two empty bundles (deny by default). The repository carries no root.

Proof: against the lane's lab server (`nx lab tls`, an independent TLS implementation) on QEMU and
over Ethernet on the board — three leaf key types fetched, four certificate refusals observed on
the device with no request sent.

Order of the checks, the invariant of the package: frame bounds → `net.fetch` on the kernel's
sender → the host has a pin entry → timed says the clock is valid → connect; no request byte before
chain, name, dates and pin pass; every accepted request gets exactly one answer.

## Not doing here

- Termination at the gateway (RFC-0092 §4, `tls`/`mtls`): not in this task. It is built in the
  task that brings the first exposure needing confidentiality, so it is tested against a real
  consumer (operator 2026-12-18); its design is recorded in TASK-0323.
- The public CA set (operator decision); a product caller of fetchd; bodies above one frame,
  quotas, progress, pause/resume, transfers to storage, per-app URL policy (TASK-0177).
- Redirects; TLS 1.2, resumption, client certificates, revocation; the installed trust set
  (TASK-0160); update acquisition over the network (RFC-0089 §9); authenticated time; static host
  entries in the resolver.
- Deleted from the earlier plan: devnet flags and markers, httpstubd, a clockless mode.

## Constraints

- No root or private key in the repository: the lab's keys live under `build/` and are never
  packed, printed or committed. No log line carries a URL, a name, an address or a time value.
- `selftest-client` asks and judges; the fetch is fetchd's.
- No `nexus_env` in `nexus-tls` or `fetch`; forbidden crates stay out of the OS graph (RFC-0009).

## Stop conditions

- Host: `cargo test -p nexus-net -p nexus-tls-os -p fetchd -p timed -p nx` with the named
  `test_reject_*`; `just dep-gate` without `os_bound_libs`; `just diag`, `just check`,
  `just build-os-workspace`.
- QEMU (the DHCP lane): `fetchd: ready`, `fetchd: trust loaded (roots=1 pins=7)`,
  `SELFTEST: tls fetch ecdsa|ed25519|rsa ok`, `SELFTEST: tls reject bad_chain|name_mismatch|expired|unpinned ok`;
  the lab server's summary shows exactly three requests and three handshakes.
- Board: the same seven markers over Ethernet; handshake ms per key type and fetchd's text bytes
  recorded, best effort.

## Touched paths

`source/services/fetchd/`, `userspace/nexus-tls-os/`, `userspace/nexus-net/src/client/`,
`source/services/timed/src/lib.rs`, `tools/nx/` (`trust tls`, `lab tls`),
`source/libs/nexus-service-topology/`, `source/init/`, `policies/`, `config/os-services.txt`,
`justfile`, `scripts/{qemu-test,board-test}.sh`, `source/apps/selftest-client/`, `docs/`.
