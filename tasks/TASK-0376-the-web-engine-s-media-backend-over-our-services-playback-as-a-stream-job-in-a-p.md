---
schema: 1
id: TASK-0376
title: "The web engine's media backend over our services: playback as a stream job in a per-client worker and a compositor layer, capture from our camera and microphone, sound through the mixer"
status: draft
owner: ["@runtime"]
created: 2026-12-08
updated: 2026-12-08
subsystem: media
kind: service
novelty: first
estimate: 6
goal:
  metric: "media the engine plays and captures through our services; engine wakeups during playback"
  baseline: "the engine's media backends are a desktop multimedia framework, an OpenHarmony one and a dummy; none speaks to our services; no audio or camera service exists on the OS"
  target: "the engine's Backend trait implemented over our services: a local segmented VP9+Opus page plays with the video as a compositor layer, capture streams from our camera and microphone, WebAudio into the mixer; the engine not woken per video frame"
  instrument: "QEMU and board lanes with a local media page; A/V drift and engine wakeups during playback reported"
consumer: hardware-network/W4
phases:
  - id: P1
    story: "a page's video plays from a per-client worker as a compositor layer and its sound through the mixer, the engine is not woken per frame"
    state: planned
    gate: "host: backend reject tests (test_reject_stream_job_from_another_session); QEMU: a local segmented stream plays, A/V drift reported; board: the same, fps and engine wakeups reported"
  - id: P2
    story: "a page captures from our camera and microphone and its WebAudio plays through the mixer"
    state: planned
    gate: "QEMU: getUserMedia on the virtual camera and microphone shows a preview layer; WebAudio tone audible on the board (operator-acked)"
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
