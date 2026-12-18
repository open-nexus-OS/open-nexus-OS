---
schema: 1
id: TASK-0109
title: "UI v18c: lockd auto-lock + lockscreen UI overlay + notifications redaction + media pause hooks"
status: draft
owner: ["@security"]
created: 2025-12-23
updated: 2026-12-18
subsystem: sessions
tracks: [TRACK-DSL-V1-DEVX]
links:
  - label: Vision
    target: docs/architecture/vision.md
  - label: Playbook
    target: CLAUDE.md
  - label: "SystemUI bootstrap shell"
    target: tasks/TASK-0080C-systemui-dsl-bootstrap-shell-os-wiring.md
  - label: "DSL syntax/layout convention"
    target: tasks/TASK-0075-dsl-v0_1a-syntax-ir-cli.md
  - label: "Identity sessions"
    target: tasks/TASK-0107-ui-v18a-identityd-users-sessions.md
  - label: "Keychain session scoping"
    target: tasks/TASK-0108-ui-v18b-keymintd-keystore-keychain.md
  - label: "Notifications baseline"
    target: tasks/TASK-0069-ui-v8a-notifications-v2-actions-inline-reply.md
  - label: "Media sessions hook (pause on lock)"
    target: tasks/TASK-0101-ui-v16c-media-sessions-systemui-controls.md
  - label: "Config broker (idle timeout)"
    target: tasks/TASK-0046-config-v1-configd-schemas-layering-2pc-nx-config.md
phases:
  - id: P1
    story: "three lock states in sessiond: locked (the session runs, its connection stays), standby (the display off, the connection stays; waking shows locked), logged out after a boot or a logout (device level only: the cable comes up by itself, no WLAN); the lock screen's status bar is drawn from the status-only right, never by the process that takes the password"
    state: planned
    gate: "test_reject_* for each transition sessiond refuses + the board walks boot → login → lock → standby → wake"
---

## Context

Sessions need a lock state with privacy guarantees:

- auto-lock on input idle,
- explicit lock now,
- unlock via PIN/password using identityd,
- redaction of notification content while locked,
- pause media on lock (best-effort).

OOBE/greeter/account management is separate (v18d).

## Goal

Deliver:

1. `lockd` service:
   - states: Locked/Unlocked(sid)
   - API: `lockNow`, `unlockWith(userId,secret)`, `state`
   - subscribes to input idle ticks (from windowd) to auto-lock
   - markers:
     - `lockd: ready`
     - `lock: now`
     - `lock: unlocked`
2. SystemUI lockscreen overlay:
   - visible lockscreen UI is authored in the DSL and mounted as a SystemUI shell state
   - canonical placement may live under `userspace/systemui/dsl/pages/LockScreen.nx` with supporting `components/`, `composables/`, and `services/`
   - `LockScreen.nx` may colocate `Store`, `Event`, `reduce`, `@effect`, and `Page` while the shell remains small
   - an early autologin/bootstrap shell may reuse the same visual lockscreen shell state before full account wiring lands
   - shows time/date, redacted notifications
   - unlock affordances (PIN pad + password field)
   - markers:
     - `lockui: show`
     - `lockui: unlock ok`
3. Integrations:
   - pause media via mediasessd.control("pause") when locking (if present)
   - redaction policy for notifications while locked
4. Host tests:
   - idle timeout triggers lock deterministically (clock injected)
   - wrong PIN backoff (deterministic sequence) if implemented in v18c

## Non-Goals

- Kernel changes.
- Full secure input path (no TEE; userspace only).

## Constraints / invariants

- Deterministic idle timing in tests.
- No `unwrap/expect`; no blanket `allow(dead_code)`.
- Lock state must gate access to sensitive UI (notifications content redacted).

## Stop conditions (Definition of Done)

### Proof (Host) — required

`tests/ui_v18c_host/`:

- lockNow sets locked state
- idle timeout transitions to locked
- unlockWith succeeds with correct secret and fails deterministically otherwise

### Proof (OS/QEMU) — gated

UART markers:

- `lockd: ready`
- `lock: now`
- `lock: unlocked`
- `lockui: unlock ok`
- `SELFTEST: ui v18 lock ok` (v18d selftest owns full flow)

## Touched paths (allowlist)

- `source/services/lockd/` (new)
- SystemUI lockscreen overlay
- `tests/ui_v18c_host/`
- `docs/dev/ui/patterns/identity-and-trust/oobe-greeter-lock.md` (new/extend)

## Plan (small PRs)

1. lockd core + idle integration + markers + host tests
2. lockscreen overlay + redaction + markers
3. docs
