---
schema: 1
id: TASK-0370
title: "Every service waits on events: one service loop, declared deadlines, no yield and no clock-bound wait in the fleet"
status: in_progress
owner: ["@runtime"]
created: 2026-11-11
updated: 2026-12-09
subsystem: app-platform
kind: service
novelty: variant
estimate: 5
started: 2026-12-09
dates_source: recorded
goal:
  metric: "yield call sites outside the selftest; IpcError::Timeout matches; periodic kernel timers in userspace"
  baseline: "~160 yield sites outside the selftest (netstackd 65, dsoftbusd 33, userspace/dsoftbus 5, ~25 services/init/drivers 1-5 each), 61 IpcError::Timeout matches in 47 files (dead arms), 3 periodic timers (netstackd, ingressd, blkd) — counted 2026-12-08"
  target: "0 yield sites outside a selftest ratchet; 0 IpcError::Timeout; 0 periodic timers; every remaining timer a declared deadline source with a kind and a slack"
  instrument: "scripts/check-wait-not-poll.sh rules 5-8; KINIT: yield top naming no service in a steady window"
consumer: hardware-network/B3.9
phases:
  - id: P0
    story: "a small service, init and a driver sleep until something happens: one service loop in nexus-ipc with declared deadline sources, the dead WouldBlock/Timeout arms and IpcError::Timeout deleted, nexus_ipc::budget dissolved, init's halt and retry loops replaced, the periodic timers become deadline-derived"
    state: done
    gate: "host: the loop's tests incl. test_reject_serve_loop_continues_after_endpoint_defect; wait-not-poll rules 5-8 PASS; QEMU headless and SMP green with KINIT: yield top naming no service but netstackd and dsoftbusd; board cycle"
    started: 2026-12-09
    done: 2026-12-09
    evidence: build/logs/board--2026-12-09T14-48-42
    note: "2026-12-09: board cycle (60+ window stress, 54 app starts, 61 closes): FAIL set identical to board--2026-12-09T12-32-04, no hang/panic, exit storm + swap + updated probe ok, none of the new exit lines fired. QEMU headless 13-57-39 / smp 14-01-35 green. yield top: only selftest-client, netstackd, a kernel selftest payload."
  - id: P1
    story: "the distributed bus waits for its address, its peers and its sessions as events on socket contract v2 — no connect or discovery retry by yield"
    state: planned
    gate: "0 yield sites in dsoftbusd and userspace/dsoftbus (gate); the dsoftbus ladder green; the ratchet file names selftest-client only; KINIT: yield top names no service"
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
