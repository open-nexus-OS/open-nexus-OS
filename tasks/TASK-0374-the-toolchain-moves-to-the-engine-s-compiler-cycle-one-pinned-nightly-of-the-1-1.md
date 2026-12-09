---
schema: 1
id: TASK-0374
title: "The toolchain moves to the engine's compiler cycle: one pinned nightly of the 1.101 line, and the dependencies it held back follow"
status: draft
owner: ["@runtime"]
created: 2026-12-08
updated: 2026-12-08
subsystem: devx
kind: tooling
novelty: variant
estimate: 3
goal:
  metric: "the pin's age and the advisory exceptions it forces"
  baseline: "nightly-2025-01-15 (rustc 1.86, 15 releases behind 1.100); just check red at deny-check (snow RUSTSEC-2026-0626 needs snow 0.10.3 = rustc 1.87); heapless 0.7.17 in netstackd's OS graph through smoltcp 0.10 (cargo tree, 2026-12-08) under 9 exceptions whose comment says it is not; 11 deny ignores tied to the pin"
  target: "the last 1.101.0-nightly; just check green; the exceptions tied to the pin gone; one toolchain without the floating stable for cargo-deny"
  instrument: "rustc -V; just check; grep -c RUSTSEC config/deny.toml; cargo tree -i heapless for the OS graph"
consumer: TASK-0370/P0
phases:
  - id: P0
    story: "the candidate compiler is measured before anything moves: its date found by probing, its lint hits counted under host, os and kernel cfgs, the kernel built with its panic flag, a core-only build-std for a custom target"
    state: planned
    gate: "the candidate's rustc -V; a counted number of lint hits per cfg; just test-os headless boots on the candidate"
  - id: P1
    story: "everything builds and lints on the new pin: the six pin literals, lint fixes, rustfmt drift, the alloc_error_handler decision, the unknown_lints guards swept"
    state: planned
    gate: "just check, just test-host, just diag, just lint-kernel, just dep-gate green; QEMU headless and the SMP lane; one board cycle"
  - id: P2
    story: "the crates the old pin held back are current: snow 0.10.3, curve25519-dalek 5.1 with ed25519-dalek 3, the newest smoltcp off heapless 0.7, the vendored copy and its patch deleted, cargo-deny built on the pin"
    state: planned
    gate: "just check green with the shortened deny.toml; bootfmt's test_reject_* and known-answer vectors unchanged; the net ladder on QEMU"
---

<!-- `nx ledger new task` copies everything below this line; the frontmatter above shows the
     planning fields (RFC-0115). Write state with `nx ledger`, never by hand. -->

## The ask

Who asked, in their words, and the outcome they want.

## Measured before the cut

What the code and the system do today — numbers, log paths, the measurement folder. A plan
that names no measurement is a guess.

## Three lenses

- **Scope** — in: … · out: … (with where each "out" goes).
- **Invariant** — what must hold, and the `test_reject_*` that proves it.
- **Contract** — the RFC/ADR this implements or seeds.

## Not doing here

The scope firewall: what is deliberately left out, and which task or milestone step takes it.

## Definition of Done

- Every phase `done` with its evidence; the goal's target reached on the instrument.
- Host tests, the QEMU lanes and the board cycle the phases name are green.
- Security-relevant work has its `test_reject_*` and hardening markers
  (`docs/standards/SECURITY_STANDARDS.md`).
- Docs swept: CHANGELOG, affected docs, the RFC's status; `active_days` and, when the estimate
  missed, a `variance_note`.
