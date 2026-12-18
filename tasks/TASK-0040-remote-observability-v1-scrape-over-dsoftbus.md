---
schema: 1
id: TASK-0040
title: "Remote observability v1: scrape logs/metrics over DSoftBus (host-first, OS-gated; VMO backfill deferred) (rebased 2026-08-14 onto shipped logd/metricsd/dsoftbus)"
status: done
owner: ["@runtime"]
created: 2025-12-22
updated: 2026-12-18
subsystem: distributed
kind: service
novelty: first
estimate: 3
started: 2026-12-11
done: 2026-12-18
active_days: 2
dates_source: recorded
variance_note: "built as one package with TASK-0024 (see its variance note): 2 active days for the family"
goal:
  metric: "remote log and metric reads under ACL"
  baseline: "0: no remote observability"
  target: "node A reads node B's record and a metric series; node B is refused (acl) and A's 12 requests hit the rate limit"
  instrument: "just ci-os-os2vm: obs lines on both nodes; obs_codec suite"
  result: "node A reads node B's log record and the dsoftbusd.session.ok series under ACL; node B is refused (acl); 12 requests against burst 8 rate-limited"
consumer: hardware-network/N5
depends_on: [TASK-0003, TASK-0006, TASK-0014, TASK-0020, TASK-0030, TASK-0031]
links:
  - label: Vision
    target: docs/architecture/vision.md
  - label: "DSoftBus base"
    target: docs/network/dsoftbus.md
  - label: "Testing contract"
    target: scripts/qemu-test.sh
phases:
  - id: P1
    story: "a node reads another node's logs and metrics over the bus, under its ACL, as a bounded stream"
    state: done
    gate: "host: obs codec and cursor bounds and test_reject_* suites; QEMU 2-VM: node A reads node B's log and metric under ACL"
    started: 2026-12-11
    done: 2026-12-11
    evidence: build/logs/os2vm--2026-12-11T10-36-09
    note: "2026-12-11: package B3.9 — os2vm green at 7.7 % loss (every phase, evidence, chain markers A 32/32 B 15/15); headless/dhcp/smp/many-apps, check, test-host, dep-gate green; board cycle board--2026-12-11T11-33-51 regression-clean (FAIL set = board--2026-12-09T14-48-42)."
---

## Short description

- **Scope**: Add host-first remote log/metrics scrape over DSoftBus with ACL/rate/sampling controls.
- **Deliver**: Deterministic collector/storage behavior and bounded retention; OS proofs remain gated until prerequisites exist.
- **Out of scope**: VMO bulk backfill and kernel-level observability plumbing.

## Production Closure Phases (RFC-0034 alignment)

This task follows the shared production gate profile (`Core + Performance`) from `RFC-0034`.
No phase may be marked green without the linked proof evidence.

- **Phase A (Contract lock)**: lock ACL/rate/sampling/retention bounds and transport trust boundaries.
- **Phase B (Host proof)**: requirement-named host suites (including reject paths) are green.
- **Phase C (OS-gated proof)**: canonical marker ladder is green once OS dependencies are real.
- **Phase D (Performance gate)**: bounded scrape/storage overhead and backpressure behavior meet deterministic budgets.
- **Phase E (Closure & handoff)**: docs/testing + board/order + RFC state are synchronized with proof evidence, and for distributed claims the `tools/os2vm.sh` release artifacts are reviewed (`summary.{json,txt}` + `release-evidence.json`).

Canonical gate commands:

- Host: task-owned requirement suites for collector correctness and boundedness.
- OS: `cd /home/jenning/open-nexus-OS && RUN_UNTIL_MARKER=1 RUN_TIMEOUT=190s just test-os`
- 2-VM distributed: `cd /home/jenning/open-nexus-OS && RUN_OS2VM=1 RUN_TIMEOUT=180s tools/os2vm.sh`
- Regression: `cd /home/jenning/open-nexus-OS && just test-e2e && just test-os-dhcp`
- Release evidence review (if distributed behavior is asserted): `artifacts/os2vm/runs/<runId>/summary.{json,txt}` and `artifacts/os2vm/runs/<runId>/release-evidence.json`

## Context

We want remote collection of logs and metrics across nodes via DSoftBus with:

- ACL and rate limits,
- sampling for logs,
- retention/rotation on the collector,
- a small query API for recent data.

## Rebase note (2026-08-14) — verified against repo reality

The original "Repo reality today" paragraph here was false and is replaced. Corrected reality:

- **logd v1 is Done and marker-gated** (`logd: ready` in `scripts/qemu-test.sh`):
  `source/services/logd/src/` has 8 source files including a real `journal.rs`, protocol, security,
  and os_lite server. NOT a planned task.
- **metricsd is Done and marker-gated** (`metricsd: ready`): `source/services/metricsd/src/lib.rs`
  (1004 LOC) + `os_lite.rs` (605 LOC). NOT a planned task.
- **The OS DSoftBus path is real**, not a placeholder: TASK-0003/0005 are Done; dsoftbusd runs
  authenticated sessions + mux_v2 in the OS build (only `userspace/dsoftbus/src/os.rs` remains a
  bypassed placeholder shim).
- `obsscraped` does **not** exist anywhere in the repo — the collector service is genuinely
  greenfield, so the scope of this task stands.
- **depends-on TASK-0031 is satisfied for v1**: VMO bulk backfill is already an explicit non-goal
  here, so nothing in v1 waits on VMO plumbing.
- The RFC-0034 production-gate phase structure and the security section with the named
  `test_reject_*` tests below are the newest, verified-correct parts of this ledger — they are
  kept verbatim and remain binding.

**Hard gate on cross-node proof:** OS cross-node scrape markers are blocked on the
`tasks/TRACK-NETWORK-PROOF-LANES.md` repair (2-VM lane red in `OS2VM_E_DISCOVERY_TIMEOUT`;
`quic-required` lane missing all `REQUIRE_DSOFTBUS` markers). Host-first phases can proceed now.

Repo reality today (corrected):

- logd v1 + metricsd are shipped and queryable (see above).
- OS DSoftBus sessions + mux v2 are real; only the proof lanes are red.
- True “VMO bulk backfill over DSoftBus” depends on VMO sharing + mux VMO frames (not available yet).

Therefore v1 is **host-first**, OS proofs are gated on the proof-lane repair, and VMO backfill
stays explicitly deferred.

## Goal

Deliver remote observability v1 where, on host builds:

- a “server” provides `obs.logs` and `obs.metrics` endpoints over DSoftBus (using existing host backend),
- a “collector” connects to peers, enforces ACL/rate/sampling, stores data with rotation,
- deterministic tests prove correctness (including negative cases).

Once the network proof lanes are green (TRACK-NETWORK-PROOF-LANES), add QEMU markers and enable
the same flow on OS.

## Non-Goals

- VMO-based bulk log backfill (deferred to follow-up once VMO + mux v2 VMO frames exist).
- Full OpenTelemetry compliance.
- Kernel changes.

## Constraints / invariants (hard requirements)

- Kernel untouched.
- Deterministic and bounded:
  - rate limit token buckets with fixed parameters,
  - bounded in-memory buffers,
  - bounded file retention/rotation.
- No `unwrap/expect`; no blanket `allow(dead_code)`.
- No fake markers.

## Explicit prerequisites (from TASK-0006 / RFC-0011)

This task assumes:

- `logd` v1 exists and is queryable (bounded `QUERY`), and records carry authenticated origin (`sender_service_id`).
- The record `fields` blob is bounded and can be interpreted by higher layers using the RFC-0011 deterministic convention (`key=value\n`, sorted by key).

This task does **not** assume:

- Any logd streaming/subscriptions or persistence; v1 logd is in-RAM query-only.
- That JSON is the logd on-wire contract. JSONL may be used on the DSoftBus side as a transport format, but logd’s OS on-wire contract remains byte frames (RFC-0011).

## Red flags / decision points

- **RED (gating)**:
  - logd/metricsd/DSoftBus prerequisites are Done (see rebase note); the remaining OS gate is the
    `tasks/TRACK-NETWORK-PROOF-LANES.md` repair — no cross-node OS markers until those lanes are
    green.
- **YELLOW (wire formats)**:
  - Logs as JSONL is fine, but must be bounded and optionally sampled.
  - Metrics deltas must cap label cardinality; prefer a small, versioned frame format.
- **YELLOW (backfill)**:
  - Backfill over the network should not be implemented until VMO plumbing is proven; otherwise it will devolve into large copy paths.

## Contract sources (single source of truth)

- DSoftBus stream/session traits: `userspace/dsoftbus`
- log sink contract: TASK-0006
- metrics/span export contract: TASK-0014

## Security considerations

### Threat model

- Unauthorized remote scrape requests for logs/metrics.
- Resource exhaustion via scrape frequency, payload size, or retention abuse.
- Sensitive data leakage through observability transport or error paths.

### Security invariants (MUST hold)

- Remote scrape is ACL- and policy-gated.
- Sampling/rate/retention limits are enforced deterministically.
- Secrets/credentials are never emitted in transported observability data or markers.

### DON'T DO (explicit prohibitions)

- DON'T allow unrestricted remote scrape without explicit policy.
- DON'T accept unbounded payload/query sizes.
- DON'T log secret material while reporting failures.

### Attack surface impact

- Significant: remote data access and storage pipeline.

### Mitigations

- Explicit ACL + token-bucket limits, bounded storage windows, deterministic rejection semantics.

## Security proof

### Audit tests (negative cases / attack simulation)

- Commands:
  - `cargo test -p dsoftbus -- observability --nocapture`
- Required tests:
  - `test_reject_obs_query_without_acl`
  - `test_reject_obs_payload_over_limit`
  - `test_reject_obs_rate_limit_exceeded`

### Hardening markers (QEMU, if applicable)

- `obs: scrape rejected (acl)`
- `obs: scrape rejected (rate_limit)`

## Stop conditions (Definition of Done)

### Proof (Host) — required

New deterministic host tests (`tests/remote_obs_host/`):

- log stream:
  - sampling reduces volume deterministically
  - rate limiting caps events/sec and does not crash
- metrics stream:
  - delta frames reconstruct counters/gauges/histograms
  - label cardinality caps are enforced
- ACL deny:
  - denied peers are not connected
- retention:
  - rotation triggers on size/time budget and is deterministic.

### Proof (OS / QEMU) — gated on TRACK-NETWORK-PROOF-LANES repair

Once the proof lanes are green, extend `scripts/qemu-test.sh` with:

- `logd: obs logs live ready`
- `metricsd: obs metrics live ready`
- `obsscraped: connect logs <peer> ok`
- `obsscraped: connect metrics <peer> ok`
- `SELFTEST: obs logs connect ok`
- `SELFTEST: obs metrics connect ok`
- `SELFTEST: obs logs rate/sampling ok`
- `SELFTEST: obs metrics query ok`

## Touched paths (allowlist)

- `userspace/dsoftbus/` (host integration for obs streams)
- `source/services/logd/` (shipped; expose obs.logs endpoint)
- `source/services/metricsd/` (shipped; expose obs.metrics endpoint)
- `source/services/obsscraped/` (new collector service; greenfield, host-first)
- `tests/`
- `docs/network/dsoftbus.md` (the obs services) and `docs/reliability/observability.md`
- `scripts/qemu-test.sh` (gated)

## Plan (small PRs)

1. **Define service names + wire formats**
   - DSoftBus services: `obs.logs`, `obs.metrics`.
   - Logs: JSONL lines with a small header for sampling/rate config.
   - Metrics: compact binary delta frames with version byte; bounded labels.

2. **Host-only implementations**
   - Implement an in-proc `obs.logs` and `obs.metrics` server for tests (can live inside the test crate initially).
   - Implement `obsscraped` collector:
     - connects to peers (host discovery),
     - enforces ACL/rate/sampling,
     - writes rotated files under a host temp dir (in tests).

3. **Query API (host-first)**
   - Local-only API (CLI or simple in-proc query) for:
     - “recent metrics snapshot”
     - “recent logs window”.
   - Keep network binding out of scope until sandboxing/ABI policy exists.

4. **Docs**
   - Document formats, limits, ACL expectations, and deferred backfill plan.

## Follow-ups (separate tasks)

- VMO bulk backfill once:
  - VMO sharing is proven (TASK-0031) and
  - mux v2 can carry bulk descriptors safely (TASK-0020 extension).
