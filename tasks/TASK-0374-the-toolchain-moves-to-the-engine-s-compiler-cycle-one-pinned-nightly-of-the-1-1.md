---
schema: 1
id: TASK-0374
title: "The toolchain moves to the engine's compiler cycle: one pinned nightly of the 1.101 line, and the dependencies it held back follow"
status: done
owner: ["@runtime"]
created: 2026-12-08
updated: 2026-12-09
subsystem: devx
kind: tooling
novelty: variant
estimate: 3
started: 2026-12-09
done: 2026-12-09
active_days: 1
dates_source: recorded
variance_note: "1 day against 3: the candidate was measured before the first edit, mechanical lint sites went through clippy --fix and a scripted dependency fixed point; the new compiler's real finds (loader stack, linker alignment, gp, a dead test) each surfaced in a lane within minutes"
goal:
  metric: "the pin's age and the advisory exceptions it forces"
  baseline: "nightly-2025-01-15 (rustc 1.86, 15 releases behind 1.100); just check red at deny-check (snow RUSTSEC-2026-0626 needs snow 0.10.3 = rustc 1.87); heapless 0.7.17 in netstackd's OS graph through smoltcp 0.10 (cargo tree, 2026-12-08) under 9 exceptions whose comment says it is not; 11 deny ignores tied to the pin"
  target: "the last 1.101.0-nightly; just check green; the exceptions tied to the pin gone; one toolchain without the floating stable for cargo-deny"
  instrument: "rustc -V; just check; grep -c RUSTSEC config/deny.toml; cargo tree -i heapless for the OS graph"
  result: "pin nightly-2026-11-07 (rustc 1.101, the engine's 1.99.1 and edition 2024 within reach); just check green; deny ignores 17 → 6 (all host-only, none tied to the pin); heapless 0.9.4 in the OS graph via smoltcp 0.14, vendored copy gone; one toolchain without the floating stable (cargo-deny built on the pin); found and fixed on the way: nxboot stack overrun, kernel .data alignment, gp without small data, every dependency scoped, a windowd test that never ran — board--2026-12-09T12-32-04"
consumer: TASK-0370/P0
phases:
  - id: P0
    story: "the candidate compiler is measured before anything moves: its date found by probing, its lint hits counted under host, os and kernel cfgs, the kernel built with its panic flag, a core-only build-std for a custom target"
    state: done
    gate: "the candidate's rustc -V; a counted number of lint hits per cfg; just test-os headless boots on the candidate"
    started: 2026-12-09
    done: 2026-12-09
    evidence: build/agents/m1-toolchain-candidate-2026-12-09.md
    note: "candidate nightly-2026-11-07 = rustc 1.101.0-nightly (c980177d8), the last 1.101 nightly (11-08 is 1.102); counted: host lint 566 (445 one cause: the lint recipe lacked --check-cfg), OS 243 + 1 error, kernel 16 errors, lint-kernel refused the panic_immediate_abort build-std feature; boots on the candidate: build/logs/smp--2026-12-09T10-43-14"
  - id: P1
    story: "everything builds and lints on the new pin: the six pin literals, lint fixes, rustfmt drift, the alloc_error_handler decision, the unknown_lints guards swept"
    state: done
    gate: "just check, just test-host, just diag, just lint-kernel, just dep-gate green; QEMU headless and the SMP lane; one board cycle"
    started: 2026-12-09
    done: 2026-12-09
    evidence: build/logs/board--2026-12-09T11-13-30
    note: "board (8 harts, 57-window stress) on nightly-2026-11-07: nxboot complete to jump (stack floor guard intact), every selftest marker as on the old pin, no panic/stall/refused free; KSELFTEST lock budgets ok (yesterday FAIL); alloc scale x10=35, workpool scale x10=77 (identical); QEMU smp--2026-12-09T10-43-14, headless--2026-12-09T10-50-00; check/diag/lint/lint-kernel/dep-gate/test-host/test-kernel/build-os-workspace green"
  - id: P2
    story: "the crates the old pin held back are current: snow 0.10.3, curve25519-dalek 5.1 with ed25519-dalek 3, the newest smoltcp off heapless 0.7, the vendored copy and its patch deleted, cargo-deny built on the pin"
    state: done
    gate: "just check green with the shortened deny.toml; bootfmt's test_reject_* and known-answer vectors unchanged; the net ladder on QEMU"
    started: 2026-12-09
    done: 2026-12-09
    evidence: build/logs/board--2026-12-09T12-32-04
    note: "board (8 harts, 53-window stress): nxboot verify ok under ed25519-dalek 3, swap seal ok (sealed=312 as before), 557 ok markers (555 before), no panic/stall, the same 8 board FAIL lines as before the move; QEMU smp--2026-12-09T12-08-52 (dhcp bound, ping, dns); bootfmt KAT from ed25519-dalek 2 byte-identical under 3"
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
