---
schema: 1
id: TASK-0122B
title: "DSL App Platform v1: shared app shell + launch/open contract + host proofs"
status: draft
owner: ["@ui"]
created: 2026-03-28
updated: 2026-12-18
subsystem: app-platform
kind: protocol
novelty: variant
estimate: 3
goal:
  metric: "a shell link opens Settings on the page it names"
  baseline: "impossible: a launch names only the app (OP_LAUNCH carries app + ability), a second launch starts a second Settings"
  target: "the page, from a closed Settings and from a running one, no frame of the restored section, one Settings instance"
  instrument: "QEMU lane markers SELFTEST: open page ok (fresh|running) + the board cycle"
consumer: TASK-0139
split_from: TASK-0122
links:
  - label: Vision
    target: docs/architecture/vision.md
  - label: Playbook
    target: CLAUDE.md
  - label: "SystemUI DSL Phase 2b"
    target: tasks/TASK-0122-systemui-dsl-migration-phase2b-os-wiring-postflight-docs.md
  - label: "App shell baseline"
    target: tasks/TASK-0074-ui-v10b-app-shell-adoption-modals.md
  - label: "DSL v0.2 app mechanics"
    target: tasks/TASK-0077-dsl-v0_2a-state-nav-i18n-core.md
  - label: "Document picker/openWith app contract"
    target: tasks/TASK-0083-ui-v11c-document-picker-open-save-openwith.md
phases:
  - id: P0
    story: "the contract is written before the code: RFC-0132 (the four wires, the manifest's pages, the host event, the shell verb, the markers, the reject set) and ADR-0113 (launch arguments travel authority, parent, the app's event channel; the compositor only raises)"
    state: planned
    gate: "just ledger-gate green; RFC-0132 and ADR-0113 in the ledger"
  - id: P1
    story: "a launch that names a page is judged by the authority: abilitymgr launches only on a page the target's manifest declares, a running instance answers instead of a second one, and Settings' program puts the page over its restored section"
    state: planned
    gate: "cargo test: abilitymgr 6 test_reject_* + 2 positives + the page-less golden, nexus-wire/execd/display-proto/app-host/nxb-pack rejects, runtime settings_open_page; just check"
  - id: P2
    story: "Settings opens on the page; a running Settings comes forward on it: execd queues the page on the app's event channel before its first instruction or by an order, app-host applies it after the restore and before the first layout"
    state: planned
    gate: "QEMU lane: SELFTEST: open page ok (fresh page=sound) and (running page=power), abilitymgr: launch (app=settings == 1 between the taps, open denied == 0, FAIL open == 0"
  - id: P3
    story: "the shell's links lead there: Netzwerk-Einstellungen, Ton-Einstellungen and Energie-Einstellungen in the top bar's dropdowns and the control center open Settings on connections/ethernet, sound and power"
    state: planned
    gate: "board cycle: each link from a closed, a background and a frozen Settings lands on its page; raise-to-page time measured, best effort; 60-window stress: no FAIL open, no stall"
---

## Context

After SystemUI itself is visibly mounted through DSL, the next source of drift is app-by-app shell code.
Files, Text, Images, Notes, Accounts, and similar apps should not each invent their own launch/open/titlebar/focus
pattern.

We need one shared DSL app platform contract before the app wave lands.

## Goal

Deliver:

1. Shared DSL app shell contract:
   - common titlebar / toolbar / content slots
   - standard window title and icon wiring
   - common empty/loading/error surfaces
2. Shared launch/open contract:
   - launch args
   - optional `openUri`
   - restore/focus semantics for single-window vs multi-window capable apps
3. Canonical DSL app structure:
   - app pages and components follow the `TASK-0075` layout
   - page-level files may colocate `Store`, `Event`, `reduce`, `@effect`, and `Page`
   - larger apps may extract pure stores to `ui/composables/**.store.nx` and service adapters to `ui/services/**.service.nx`
   - app shell logic must consume resolved profile/shell IDs from the declarative manifest/runtime contract rather than
     assuming a closed built-in set of profiles
4. Host-first proof:
   - app shell snapshots
   - launch/open fixture tests

## Non-Goals

- Implementing all apps.
- Full desktop/window manager policy.
- Deep file/content/media adapters (separate integration kit task).

## Constraints / invariants (hard requirements)

- No per-app reinvention of app chrome.
- No direct service IO from reducers or view code.
- Launch/open semantics must be deterministic and documented.
- App shell routing must not hardcode the upstream starter profile list as the only valid universe.

## Stop conditions (Definition of Done)

### Proof (Host) — required

- app shell snapshots stable across themes
- fixture-driven launch/open flows deterministic

## Touched paths (allowlist)

- shared DSL app shell package(s)
- app platform docs
- `tests/dsl_app_platform_host/` (new)
- `docs/dev/dsl/overview.md`
- `docs/dev/ui/patterns/app-shell.md`

## Plan (small PRs)

1. shell contract and docs
2. launch/open contract fixtures
3. snapshots/tests + handoff to app tasks
