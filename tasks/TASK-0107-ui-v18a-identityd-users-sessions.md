---
schema: 1
id: TASK-0107
title: "The login password: one stored form in the vault, asked at the greeter, checked by sessiond"
status: done
owner: ["@security"]
created: 2025-12-23
updated: 2026-12-28
subsystem: security
kind: service
novelty: variant
estimate: 3
started: 2026-12-27
done: 2026-12-28
active_days: 2
dates_source: recorded
variance_note: "2 active days against 3: the vault of TASK-0108 carried the wrap and the grants, the greeter had its field"
goal:
  metric: "who can open a user's session"
  baseline: "anybody at the greeter: the password field is ignored"
  target: "the right password only: every login, credential and attempt reject passes, five wrong attempts cost 30 s doubling to 1 h"
  instrument: "keystored's and sessiond's reject tests, the board cycle"
  result: "the right password only: wrong ones refused, five cost 30 s on the board, doubling to 1 h by host test; one derivation 237 ms on the board"
consumer: TASK-0108
links:
  - label: Vision
    target: docs/architecture/vision.md
  - label: Playbook
    target: CLAUDE.md
  - label: "Persistence (/state)"
    target: tasks/TASK-0009-persistence-v1-virtio-blk-statefs.md
  - label: "Policy as Code (identity guards)"
    target: tasks/TASK-0047-policy-as-code-v1-unified-engine.md
  - label: "Config broker (argon2 params)"
    target: tasks/TASK-0046-config-v1-configd-schemas-layering-2pc-nx-config.md
  - label: "Testing contract"
    target: scripts/qemu-test.sh
  - label: "Data formats rubric (JSON vs Cap'n Proto)"
    target: docs/adr/0021-structured-data-formats-json-vs-capnp.md
phases:
  - id: P3
    story: "in Settings I set, change and remove it"
    state: done
    gate: "QEMU wlan-sim: keystored: user password set; conformance settings_passwords"
    started: 2026-12-28
    done: 2026-12-28
    evidence: build/logs/board--2026-12-28T16-25-30
  - id: P4
    story: "on the board it takes half a second, not five"
    state: done
    gate: "board: the derivation 250-500 ms or at the floor, best effort; the sixth wrong attempt waits, a restart does not shorten it"
    started: 2026-12-28
    done: 2026-12-28
    evidence: build/logs/board--2026-12-28T21-50-13
    note: "board: the derivation 237 ms at its floor (20 MiB, 2 passes); five wrong attempts, then a wait of 30 s that ended by itself; that a restart does not shorten it is host-tested"
  - id: P1
    story: "I set a login password; it exists only as the wrap of my vault key, twice on the disk (RFC-0138 part 2)"
    state: done
    gate: "host: cargo test -p keystored -p nexus-wire with the credential, attempt and grant rejects and RFC 9106's vector; a cut after every single write leaves a state the owner can log in from"
    started: 2026-12-27
    done: 2026-12-28
    evidence: build/logs/board--2026-12-28T16-25-30
  - id: P2
    story: "the greeter asks for it; a wrong one shakes, five wrong ones make me wait, and the wait ends by itself"
    state: done
    gate: "host: sessiond, app-host, the DSL runtime, the greeter's conformance test; QEMU wlan-sim-again: a session starts only after the typed password"
    started: 2026-12-27
    done: 2026-12-28
    evidence: build/logs/board--2026-12-28T16-25-30
---

Recut 2026-12-27 (operator): the login password comes with the passwords page (TASK-0108); it is
the proof everything saved is shown against.

## What is decided

- The password has one stored form: it opens the wrap of the user's vault key (Argon2id). No hash
  stands beside it. keystored holds it, no identity service of its own.
- The greeter asks, the vault answers with a grant for one login, sessiond asks the vault whether
  that grant is this user's. sessiond never sees a password.
- Attempts are counted before the derivation runs; a restart gives none back. Nothing is wiped.
- A user without a password logs in as before; a vault that does not answer lets nobody in.

The contract is RFC-0138 part 2.

## Not doing here

- Lock, auto-lock, standby: TASK-0109 (the vault is ready for it). A forgotten password, the
  first-run setup: TASK-0110. More users: TASK-0223, TASK-0224.
- PIN and biometrics: not planned. An online account: with the browser.
