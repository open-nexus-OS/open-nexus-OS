---
schema: 1
id: RFC-0132
title: "A launch names a page: an app is opened on what it declares, a running one comes forward on it"
status: draft
owners: ["@ui", "@runtime"]
created: 2026-12-18
subsystem: app-platform
tasks: [TASK-0122B]
depends_on: [RFC-0065, RFC-0086, RFC-0100, RFC-0111, RFC-0112]
links:
  - label: ADR
    target: docs/adr/0113-launch-arguments-travel-authority-parent-event-channel-the-compositor-only-raises.md
  - label: "Decision (architect, 2026-12-18)"
    target: build/agents/arch-launch-page-2026-12-18.md
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# RFC-0132: A launch names a page — an app is opened on what it declares, a running one comes forward on it

## Why

The shell's status panels need links that open Settings on a page: "Netzwerk-Einstellungen …" on
its Ethernet page, "Ton-Einstellungen …" on its sound section, "Energie-Einstellungen …" on its
power section. Today a launch names an app and an ability and nothing more (`OP_LAUNCH`,
RFC-0065): the shell can start Settings only on the section it restores, and a second launch of an
ordinary app starts a second instance (`DEFAULT_INSTANCES_PER_APP = 64`). There is no way to say
"this app's window, on this page". The argument crosses three services and reaches a program, so
it is a contract (ADR-0113 records where it travels).

## Scope

- **Owns:** the page tail of `OP_LAUNCH`, the page tail of execd's `OP_EXEC_IMAGE`, execd's order
  `OP_OPEN`, the event-channel frame `OP_APP_OPEN`, the manifest key `pages`, the host-raised DSL
  event `OpenEvent`, the shell verb `svc.shell.open`, their bounds, markers and reject set.
- **Does not own:** raising a window (RFC-0086's `TASKBAR_ACTIVATE`, unchanged); a URI or data
  argument and multi-window launch arguments (TASK-0122B); intents (TASK-0126); a single-instance
  manifest flag (parked, `abilitymgr/src/lifecycle.rs` `instances_per_app`).

## Contract (normative)

### What a page is

A page is **a place in the app**: never an action, never data. Its id is 1..=48 bytes of
`[a-z0-9._/-]` (`PAGE_ID_MAX = 48`). An app declares the pages it can be opened on in its
manifest:

```toml
pages = ["connections/ethernet", "sound", "power"]
```

At most 32 (`PAGES_MAX`); duplicates, an empty id, a byte outside the charset or an id over the
bound are refused at pack time (nxb-pack) and at build time (abilitymgr's `build.rs`, beside
`APP_EXPORTS`). Absent = none: an app that declares no page is opened on no page — the one-instance
roles (shell, greeter, keyboard) declare none.

### The path

```
shell's app-host ──OP_LAUNCH [app, abil, page]──► abilitymgr       judges the page; launch or keep
abilitymgr ──OP_EXEC_IMAGE [… app, page]──► execd                  a fresh instance
abilitymgr ──OP_OPEN [pid, page]──► execd                          a running instance
execd ──OP_APP_OPEN [page]──► the app's event channel             fresh: before its first instruction
app-host ──OpenEvent::Page(id)──► the program                      after the restore, before layout
shell's app-host ──OP_SURFACE_TASKBAR (ACTIVATE)──► windowd        the raise, unchanged
```

### The wires

1. **`OP_LAUNCH` (abilitymgr, op 1), append-only tail.**
   `[A,M,1,1, app_len:u8, app…, abil_len:u8, abil…]` + optional `[page_len:u8, page…]`, nothing
   after it. VERSION stays 1; absent = the frame of today, byte for byte. A frame with bytes after
   the page, a `page_len` of 0 or over 48, a truncated page or a page outside the charset is
   `STATUS_MALFORMED`. The response is unchanged: `[A,M,1,0x81, status, instance:u32le, state]`.
2. **`OP_EXEC_IMAGE` (execd, op 1), append-only tail.** After the optional app id:
   `[… app_len:u8, app…, page_len:u8, page…]` — a page only after an app id; the same bounds. The
   request fits abilitymgr's 128-byte spawn request: abilitymgr, the only spawner of apps, names
   itself in 10 bytes, so 7 + 10 + 1 + 48 + 1 + 48 = 115 (const-asserted in its encoder).
3. **`OP_OPEN = 9` (execd, a lifecycle order).** `[E,X,1,9, pid:u32le, page_len:u8, page…]` →
   `[E,X,1,0x89, status:u8, pid:u32le]`. Taken from abilitymgr's kernel sender id alone, for a live
   child alone — the gate of the freeze/thaw/kill/squeeze orders.
4. **`OP_APP_OPEN = 42` (the app's event channel, `nexus-display-proto`).** The envelope's
   append-only op space, next after `OP_APPS_ALIVE = 41`: `[hdr…, page_len:u8, page…]`, the frame
   const-asserted ≤ 96 bytes (app-host's boot receive buffers). Only execd sends it.

### Launch or keep

abilitymgr decodes strictly, then in this order: a page present and not declared by the target
(`caps::declares_page`) → `STATUS_DENIED`, `abilitymgr: open denied (app=…)`, the undeclared bytes
not echoed, nothing created → the one-instance role answer (RFC-0112, unchanged) → a page present
and a live instance of the app (spawned, not dying) → that instance answers: nothing is spawned,
the page goes to it (`OP_OPEN`), `abilitymgr: open (app= inst= page= fresh=0)` → the grants
(RFC-0111 §6) → a new instance, spawned with the page, `abilitymgr: open (… fresh=1)`. A page-less
launch behaves exactly as today: it means "an instance" (the launcher's tile); a page-carrying one
means "the app's window, on this page". The page answer never arms the roles' relaunch bookkeeping.

### Delivery

- **Fresh**: execd queues `OP_APP_OPEN` on the child's event channel after granting it and before
  `task_resume`, non-blocking, on the send half it keeps. The queue is new and empty; the frame is
  the first the child reads. `execd: open queued (pid= at=spawn)`.
- **Running**: on `OP_OPEN`, execd sends the same frame, non-blocking. A full queue (a busy or a
  frozen app) leaves the page **owed**: one slot per child, the latest wins, retried when the queue
  is writable, dropped with the child. `execd: open queued (pid= at=run)`.
- A failed delivery never fails the launch: the app starts on its restored page
  (`execd: FAIL open (pid= …)`).

### The program

- **Host event** (`docs/dev/dsl/runtime.md`): `Event OpenEvent { Page(Str) }`. A program without
  the case does no work. The reducer is the mapping to the app's navigation and maps only the ids
  the app declares; any other id changes nothing.
- **Order at mount**: `persist_restore` → `OpenEvent::Page` → the load effects → the first layout.
  The page wins over the restored place and is persisted by the next save like any navigation. A
  re-mount (theme, profile) applies none.
- **Running**: the frame is dispatched where it arrives in the event loop.
  `apphost: open (page= handled=0|1 at=mount|run)`; app-host proves each case once after the
  present that shows it: `SELFTEST: open page ok (fresh page=…)`, `SELFTEST: open page ok (running page=…)`.

### The shell verb

`svc.shell.open(appId, page) -> Bool` (`docs/dev/dsl/services.md`): raise the app's window when the
shell's window feed lists it (`TASKBAR_ACTIVATE`), then always the page-carrying launch (the wait
ring only when nothing was raised). Empty app or page, or a page over the bound → `ERR_SVC_SHAPE`,
nothing sent. `svc.shell.activate` is unchanged. Only a holder of the launch route
(`nexus.permission.LAUNCH`) can open anything.

## Invariants

- **The only bytes that reach a program as a page are one of the ids its own manifest declares**,
  judged before an instance is created or a frame is sent —
  `test_reject_launch_page_undeclared`, `test_reject_launch_page_for_an_app_that_declares_none`.
- Every buffer is bounded: page ≤ 48 bytes, ≤ 32 pages per app, the spawn request ≤ 128 bytes, the
  event frame ≤ 96 bytes (const-asserted); one owed page per child —
  `test_reject_launch_page_oversize_or_outside_the_charset`, `test_reject_launch_bytes_after_the_page`,
  `test_reject_launch_truncated_page`, `test_reject_exec_image_page_tail_malformed`,
  `test_reject_open_order_malformed`, `test_reject_app_open_frame_empty_oversize_or_truncated`,
  `test_reject_shell_open_empty_or_oversize_page`, `test_reject_manifest_pages_malformed`.
- Only abilitymgr orders an open, only for a live child —
  `test_reject_open_order_from_a_stranger_or_for_a_dead_child`.
- A page never goes to a dying or unspawned instance (it launches fresh instead) —
  `test_reject_page_delivery_to_a_dying_or_unspawned_instance`.
- A page-less launch is unchanged: a golden of its bytes, and RFC-0112's kept tests stay green.
- One page path for a fresh and a running instance; no pending launch state in any service.

## Failure model

| Condition | Behaviour |
|---|---|
| page undeclared | `STATUS_DENIED`, `abilitymgr: open denied`, nothing created |
| page malformed, trailing bytes | `STATUS_MALFORMED`, nothing created |
| the app's event channel missing at spawn | the app starts on its restored page, `execd: FAIL open (pid= no channel)` |
| the queue full (running) | the page owed, delivered when writable; a later open replaces it |
| the instance dies before delivery | the page dies with it |
| the window not in the shell's feed | no raise (`taskbar activate miss`), the launch still goes |
| a program without `OpenEvent` | `apphost: open (… handled=0)`, the app stays where it is |

## Security

- **Threat**: a launching caller steers a privileged program (Settings) with chosen bytes. **Mitigation**:
  the allowlist — a page is one of the target's own constants; the reducer maps only declared ids.
- **Threat**: a stranger orders an open into another app. **Mitigation**: `OP_OPEN` is taken from
  abilitymgr's kernel sender id alone, for a live child alone; the event frame is sent only by
  execd, the channel's owner.
- **Threat**: an open before login. **Mitigation**: the same op byte — the session gate sees every
  page launch; no second launch entry exists.
- Hardening markers on the refusal (the lane asserts 0 on the green path): `abilitymgr: open denied`,
  `execd: order denied`.
- **DON'T**: echo an undeclared page in a log; carry data or an action in a page; add a launch op
  beside `OP_LAUNCH`.

## Proof

```bash
cargo test -p abilitymgr        # the reject set, two positives, the page-less golden
cargo test -p nexus-wire -p nexus-display-proto -p execd -p app-host -p nxb-pack
cargo test -p nexus-dsl-runtime --test settings_open_page
just check && just diag && just build-os-workspace
```

QEMU (one scenario on the lane that proves `SELFTEST: app restore ok`): Settings opened, moved to
another section and closed; the sound link from the shell; with Settings running, the power link.
Expected per process, in order: `apphost: dsl svc shell.open ok` → `abilitymgr: open (app=settings,
… page=sound, fresh=1)` → `execd: open queued (pid= at=spawn)` → `SELFTEST: app restore ok` →
`apphost: open (page=sound handled=1 at=mount)` → `SELFTEST: open page ok (fresh page=sound)`; then
`windowd: taskbar activate ok`, `abilitymgr: open (… page=power, fresh=0)`, `execd: open queued (pid=
at=run)`, `apphost: open (page=power handled=1 at=run)`, `SELFTEST: open page ok (running page=power)`.
Counts: one `abilitymgr: launch (app=settings` between the two links; `open denied` 0; `FAIL open` 0;
`order denied` 0. Board: each link from a closed, a background and a frozen Settings lands on its
page; the raise-to-page time is measured and written down.

## Alternatives considered

- windowd carries the page, the child asks at start, a kernel spawn argument, the payload header,
  a new abilitymgr op, the page as the ability name, pages as policy grants, abilitymgr or the
  target raising the window: see ADR-0113 and the decision source.
- A manifest single-instance flag now: it would change what the launcher's tile does for a running
  app — a window-model decision of its own.
- Folding `activate` into `open(app, "")`: rewrites a proven path and its markers for nothing.
