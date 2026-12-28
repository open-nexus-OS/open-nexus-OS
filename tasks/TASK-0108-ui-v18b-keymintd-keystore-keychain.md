---
schema: 1
id: TASK-0108
title: "The user's vault key: a saved secret is shown after the password; the passwords page in Settings"
status: done
owner: ["@security"]
created: 2025-12-23
updated: 2026-12-28
subsystem: security
kind: service
novelty: variant
estimate: 2
started: 2026-12-27
done: 2026-12-28
active_days: 1
dates_source: recorded
variance_note: "1 active day against 2: the vault and its wire existed since the WiFi join; the page is one more in Settings"
goal:
  metric: "where a saved secret can be seen again"
  baseline: "nowhere: the vault answers unsupported"
  target: "one page; only with a proof at most 30 s old; a copied one in 0 history lists"
  instrument: "keystored's and clipboardd's reject tests, the board cycle"
  result: "one page in Settings; a secret shown or copied only after the password, with a grant of 30 s and one use; a copied one ended by time on the board, in 0 history lists"
consumer: TASK-0107
links:
  - label: Vision
    target: docs/architecture/vision.md
  - label: Playbook
    target: CLAUDE.md
  - label: "Identity sessions"
    target: tasks/TASK-0107-ui-v18a-identityd-users-sessions.md
  - label: "Device keys baseline"
    target: tasks/TASK-0008B-device-identity-keys-v1-virtio-rng-rngd-keystored-keygen.md
  - label: "Persistence (/state)"
    target: tasks/TASK-0009-persistence-v1-virtio-blk-statefs.md
  - label: "Policy as Code (namespace guards)"
    target: tasks/TASK-0047-policy-as-code-v1-unified-engine.md
phases:
  - id: P2
    story: "I see my saved passwords in one place, show one after typing my password, delete one"
    state: done
    gate: "conformance settings_passwords; QEMU: apphost: dsl svc vault.reveal ok"
    started: 2026-12-28
    done: 2026-12-28
    evidence: build/logs/board--2026-12-28T16-25-30
  - id: P3
    story: "I copy one and it does not stay"
    state: done
    gate: "host: clipboardd's three rejects (list, restore, read after 60 s); board: pasted once, gone after a minute, never in the history"
    started: 2026-12-28
    done: 2026-12-28
    evidence: build/logs/board--2026-12-28T21-50-13
    note: "board: a copied password was held and ended by time; no line and no history names it"
  - id: P1
    story: "what I saved is sealed under my password, not only under the device's key"
    state: done
    gate: "host: seal 3, the move at a right proof, the reveal and list rejects"
    started: 2026-12-27
    done: 2026-12-28
    evidence: build/logs/board--2026-12-28T16-25-30
---

Recut 2026-12-27 (operator): saved passwords have one place in Settings; a vault app with more
features can come later and gets its own rights.

## What is decided

- What a person may see again is sealed under the user's vault key, which only the login password
  opens. What a service needs before anybody logs in stays under the device's key.
- The page lists without a proof (names and kinds, never a secret). Showing and copying ask the
  password each time; a shown secret leaves the row after 30 seconds.
- A copied secret is one slot of the clipboard beside its history and ends after a minute.
- Deleting goes to the service that owns the secret: a network's to settingsd, which forgets the
  network with it.

The contract is RFC-0138 part 2; the clipboard's slot is RFC-0094's amendment.

## Not doing here

- The vault app, import and export, a generator, web logins and accounts: with the browser's forms
  (tasks/TRACK-PASSWORD-MANAGER.md).
- A key that stays open for the session; a `@secret` field in the DSL.
