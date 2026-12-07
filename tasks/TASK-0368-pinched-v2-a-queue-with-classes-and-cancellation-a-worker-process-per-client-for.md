---
schema: 1
id: TASK-0368
title: "pinched v2: a queue with classes and cancellation, a worker process per client for untrusted input, completion as an event, the compute-distribution seam"
status: done
owner: ["@runtime", "@security"]
created: 2026-11-10
updated: 2026-12-07
subsystem: app-platform
kind: service
novelty: variant
estimate: 3
started: 2026-12-06
done: 2026-12-07
active_days: 2
dates_source: recorded
variance_note: "2 of 3 days: the worker process reused execd's sealed-image start and the kernel's freeze from layer 6; half a day went to two instances of one app sharing one kernel identity (a session per process, found on the board)"
goal:
  metric: "jobs in flight; the broker's overhead per job; address spaces shared between clients' untrusted jobs; heap growth over jobs"
  baseline: "1 job at a time; completion by polling the job's header; a bump allocator that never frees; 2 workers; every client's job in one address space"
  target: "64 queued jobs in 3 classes; a cancel takes effect within one chunk; broker overhead <= 200 us per job on the board; 0 address spaces shared between two clients' untrusted jobs; the heap steady over 10 000 jobs"
  instrument: "SELFTEST: pinched queue ok, cancel ok, isolation ok, heap steady ok; pinched: job line"
  result: "64 queued jobs in 3 classes; a cancel within one chunk; board: broker overhead 10 us mean / 172 us max per job over 4 505 selftest jobs (339 us mean in one window of 64 picture jobs with six instances starting); a worker process per client and session, warm start 0.8-1.6 ms; heap steady over 10 000 jobs"
consumer: TASK-0369/P2
phases:
  - id: P1
    story: "the contract: two tiers (the workpool inside a frame, pinched beside it), job classes, isolation domains, and the seam through which jobs travel and capabilities never"
    state: done
    gate: "the compute-model RFC and ADR-0074 seeded with three lenses; test_reject_remote_backend_until_built named"
    started: 2026-12-06
    done: 2026-12-07
    evidence: docs/rfcs/RFC-0122-compute-beside-the-frame-two-tiers-job-classes-a-worker-process-per-client-completion-as-an-event.md
  - id: P2
    story: "many jobs wait in classes, the visible one first; a cancelled job stops at its next chunk; a job's memory returns when it ends; its completion arrives as an event"
    state: done
    gate: "SELFTEST: pinched queue ok, cancel ok, heap steady ok; the wait-not-poll gate green for the client side"
    started: 2026-12-06
    done: 2026-12-07
    evidence: build/logs/headless--2026-12-07T00-05-50
  - id: P3
    story: "an untrusted job runs in a worker process of its client's own, without capabilities, started from the sealed image and frozen when idle"
    state: done
    gate: "SELFTEST: pinched isolation ok; test_reject_worker_ipc, test_reject_cross_client_object; a warm worker start <= 20 ms on the board"
    started: 2026-12-06
    done: 2026-12-07
    evidence: build/logs/board--2026-12-07T18-26-10
  - id: P4
    story: "the backend is chosen behind one seam, the local one runs and the remote one is refused by name"
    state: done
    gate: "host: test_reject_remote_backend_until_built; the determinism contract over the backends"
    started: 2026-12-06
    done: 2026-12-07
    evidence: source/services/pinched/src/backend.rs
---

<!-- `nx ledger new task` copies everything below this line; the frontmatter above shows the
     planning fields (RFC-0115). Write state with `nx ledger`, never by hand. -->

## The ask

The operator, 2026-12-06: "das nächstes bitte 368 und 369 … bilder mit eigenem decode glaub ich
komplett auf pinched optimiert und der images app". The broker carries the picture pipeline of
TASK-0369: many jobs at once, the visible one first, untrusted files parsed away from the app.

## Measured before the cut

The first version (survey: `build/agents/survey-pinched-v1-2026-12-06.md`): one job in flight
in a serial loop, completion by the client polling the job's header, a bump allocator that never
frees, every client's job in the broker's one address space, one client (the proof harness).

After the cut, QEMU one hart (`build/logs/headless--2026-12-07T09-19-13/uart.log`):
`pinched: jobs n=4136 class=414/3722/0 queue_us=37/38 run_us=74/158 overhead_us=19/170`
(p50/max), `pinched: worker start (slot=0 us=634)`, `SELFTEST: pinched heap steady ok` over
10 000 jobs with every tenth in a worker process.

## Three lenses

- **Scope** — in: sessions by sender identity, the queue with three classes, cancel, events,
  sealed sources, a worker process per client, the backend seam · out: a remote backend (refused
  by name until built), restart intervals cut for a parallel entropy stage (helps only files that
  carry them).
- **Invariant** — two clients' untrusted jobs never share an address space; a worker reaches one
  endpoint (the broker's done endpoint): `test_reject_worker_ipc`,
  `test_reject_cross_client_object`, `test_reject_remote_backend_until_built`, and on the device
  the worker's own probe behind `SELFTEST: pinched isolation ok`.
- **Contract** — RFC-0122 (the wire, the classes, the bounds), ADR-0074 (untrusted input is
  parsed in a worker process of its client's own).

## Not doing here

A client is not told when the broker is restarted: an app that was running keeps a send right
into a broker without its session, and its later pictures stay unanswered until it is started
again. The fix needs a signal from `init`'s restart to the route holders — a decision for the
operator, no task exists for it.

## Definition of Done

- Every phase `done` with its evidence; the goal's target reached on the instrument.
- Host tests, the QEMU lanes and the board cycle the phases name are green.
- Security-relevant work has its `test_reject_*` and hardening markers
  (`docs/standards/SECURITY_STANDARDS.md`).
- Docs swept: CHANGELOG, affected docs, the RFC's status; `active_days` and, when the estimate
  missed, a `variance_note`.
