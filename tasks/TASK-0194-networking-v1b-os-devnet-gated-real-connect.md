---
schema: 1
id: TASK-0194
title: "TLS in the system services on the device: a pure-Rust crypto provider, entropy from the SoC's TRNG, ingress's TLS slot"
status: in_progress
owner: ["@networking"]
created: 2025-12-27
updated: 2026-12-16
subsystem: networking
kind: service
novelty: first
estimate: 3
started: 2026-12-14
dates_source: recorded
goal:
  metric: "entropy and TLS on the device"
  baseline: "the board's rng entropy FAIL is allow-listed; no TLS on the device"
  target: "rngd fed by the SoC's TRNG (no tolerated rng FAIL); a TLS fetch over Ethernet; ingressd's TLS slot filled"
  instrument: "board cycle + QEMU TLS fetch from a host server"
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
    story: "TLS in the system services with the pure-Rust provider: a fetch over Ethernet, ingressd's TLS slot filled"
    state: planned
    gate: "QEMU: a TLS fetch from a host server; board: a TLS fetch over Ethernet; test_reject_* for bad certificates on the device"
---

## Context

OS/QEMU is offline and deterministic by default. We want an optional devnet mode that enables real outbound
TCP/TLS only when:

- the OS networking stack exists (virtio-net + smoltcp; requires MMIO access work),
- devnet is explicitly enabled by config/caps,
- and trust store rules are applied.

If OS networking is not present, this task must not claim success; it must remain explicit `stub/placeholder`.

## Goal

Deliver:

1. OS devnet gating:
   - even with caps, real connect is denied unless `network.devnet.enabled=true`
   - markers:
     - `net: devnet off deny`
2. OS `fetchd` real backend enablement (gated):
   - keep `httpstubd` path as default
   - enable `http(s)` real backend only when:
     - `TASK-0003` OS sockets path exists, and
     - devnet enabled + caps allow
3. Trust store integration:
   - use canonical trust roots (`pkg://trust/` + `state:/trust/installed/`) from `TASK-0160`
   - pinning optional; certificate time validation policy must be explicit
4. OS selftests (bounded):
   - with devnet disabled:
     - attempt `https://...` fetch → denied → `SELFTEST: net dev off deny ok`
   - with devnet enabled:
     - only if OS networking exists, fetch a deterministic local endpoint and prove `SELFTEST: net https ok`
     - otherwise explicit placeholder markers (never “ok”)
5. Docs:
   - devnet security model and why it is disabled by default
   - dependency gates (MMIO + virtio-net + trust store)

## Non-Goals

- Kernel changes in this task (kernel MMIO is `TASK-0010`).
- Internet connectivity in CI.

## Constraints / invariants (hard requirements)

- No fake success: OS tests must not claim real TLS unless the OS stack truly performed it.
- Determinism: local fixture endpoints only; no external DNS.
- No `unwrap/expect`; no blanket `allow(dead_code)`.

## Red flags / decision points (track explicitly)

- **RED (requires OS networking + MMIO)**:
  - Real connect requires `TASK-0003` and `TASK-0010`. Without them, OS-side must remain disabled/stubbed.

- **RED (rustls/no_std viability)**:
  - If OS userland cannot support rustls in the target environment, we must keep TLS OS-disabled and document it.
  - Host devnet (TASK-0193) still provides coverage for fetchd integration and policy semantics.

## Stop conditions (Definition of Done)

- **Proof (QEMU)**:
  - `RUN_UNTIL_MARKER=1 RUN_TIMEOUT=200s ./scripts/qemu-test.sh`
  - Required markers (minimal):
    - `SELFTEST: net dev off deny ok`
  - Optional markers (only if unblocked):
    - `SELFTEST: net https ok`

## Touched paths (allowlist)

- `source/services/fetchd/` (OS backend gating)
- `source/apps/selftest-client/`
- `schemas/network.schema.json`
- `docs/networking/`
- `scripts/qemu-test.sh`

## Plan (small PRs)

1. Wire config+caps gating and “devnet off deny” selftest
2. Add OS enablement only when OS networking exists (explicit gate/feature flag)
3. Docs and marker contract updates

## Acceptance criteria (behavioral)

- In QEMU, devnet is denied by default and proven by selftest markers; enabling devnet only works when the OS network stack exists and is explicitly gated.
