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
    state: building
    gate: "host: the loop's tests incl. test_reject_serve_loop_continues_after_endpoint_defect; wait-not-poll rules 5-8 PASS; QEMU headless and SMP green with KINIT: yield top naming no service but netstackd and dsoftbusd; board cycle"
    started: 2026-12-09
    note: "2026-12-08 recut (operator approved the plan, build/agents/arch-net-web-plan-2026-12-08.md D2): from netstackd/dsoftbusd to the whole fleet; netstackd's loop is rebuilt once in TASK-0375 P2. The heapless advisories go with TASK-0374 P2 (heapless 0.7.17 IS in the OS graph, cargo tree 2026-12-08)."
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
