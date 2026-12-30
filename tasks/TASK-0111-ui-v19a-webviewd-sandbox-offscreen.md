---
schema: 1
id: TASK-0111
title: "The web engine as an isolated component: a provider, Context/Frame/Navigation, a page into surface layers"
status: in_progress
status_note: "operator 2026-12-28: engine = HTML, CSS, JavaScript only, an unmodified submodule, licence stated; browser, codecs, media, files are ours"
owner: ["@ui"]
created: 2025-12-23
updated: 2026-12-29
subsystem: security
kind: service
novelty: first
estimate: 7
started: 2026-12-28
dates_source: recorded
goal:
  metric: "a page of HTML, CSS and JavaScript, drawn by an engine in a process of its own"
  baseline: "no engine; an app's heap ends at 64 MiB"
  target: "3 local reference pages drawn, scrolled at 60 frames/s (best effort), the engine's death ends no other process"
  instrument: "QEMU lane + board cycle"
consumer: TASK-0113
tracks: [TRACK-DSL-V1-DEVX, TRACK-ADS-SAFETY-FAMILYMODE]
links:
  - label: Vision
    target: docs/architecture/vision.md
  - label: Playbook
    target: CLAUDE.md
  - label: "DSL app platform"
    target: tasks/TASK-0122B-dsl-app-platform-v1-shell-routing-launch-contract.md
  - label: "DSL syntax/layout convention"
    target: tasks/TASK-0075-dsl-v0_1a-syntax-ir-cli.md
  - label: "Content provider API"
    target: tasks/TASK-0081-ui-v11a-mime-registry-content-providers.md
  - label: "Text stack (find semantics)"
    target: tasks/TASK-0094-ui-v15a-text-primitives-uax-bidi-hittest.md
  - label: "UI renderer baseline"
    target: tasks/TASK-0054-ui-v1a-cpu-renderer-host-snapshots.md
  - label: "Testing contract"
    target: scripts/qemu-test.sh
phases:
  - id: P0
    story: "an app's memory and a window's elements grow with their use: the heap is no fixed region any more and its limit is memd's (from the machine's RAM, more when the manifest declares it and policyd grants it); the layout's elements grow with the scene"
    state: done
    gate: "host: a heap that grows past 64 MiB and gives back, a scene of 20,000 elements laid out, test_reject_* for growth past the limit (the refusal names app, figure and limit); QEMU: an app that declares the need allocates and touches 256 MiB, one that does not is refused at its limit; the idle memory of the desktop not above today's, best effort"
    started: 2026-12-28
    done: 2026-12-28
    evidence: build/logs/board--2026-12-28T21-50-13
    note: "QEMU and board: 256 MiB granted and touched, refused at the limit with app, figure and limit named; the idle desktop's processes hold 178 MB where they held 211; board: 41 windows, 0 refused allocations of an app"
  - id: P1
    story: "a program with hundreds of connections cannot fill the network service: each session has a budget in bytes; above it a new connection gets smaller buffers, none is refused (operator 2026-12-28: the first step of the browser work; RFC-0105 §2 amendment, design in build/agents/arch-tcp-window-2026-12-28.md)"
    state: done
    gate: "host: test_reject_session_over_its_socket_budget, test_reject_header_sizes_outside_the_object; 64 sockets that ask for 2^20 stay inside the budget (134 MiB today) and all of them carry data; QEMU: the network lanes green"
    started: 2026-12-28
    done: 2026-12-29
    evidence: build/logs/net-kill--2026-12-29T01-46-32
---

## Context

We want a WebView that is **strictly offline** in v1:

- allow `about:`, `content://`, `pkg://`, `data:`,
- block `http(s)` and other schemes outright,
- render offscreen into BGRA buffers (VMO-backed),
- provide text extraction for find-in-page and accessibility stubs.

Servo integration is a future path; v19a defines a stable service interface and implements a constrained renderer now.

Browser UX, downloads shelf, and Open With wiring are separate tasks (v19b/v19c).

UI posture:

- `webviewd` owns the sandboxed offscreen engine and frame/text APIs
- any visible browser/web container UI should still be authored in the DSL and host the web content through a **blessed embedded surface** / `NativeWidget` path

Scope note (fixtures-only “HTTP”):

- Deterministic fixture fetch over `http://fixture.local/*` (routed to an in-OS stub service, no sockets) is tracked as
  `TASK-0176`/`TASK-0177`. This does **not** change the v1 offline stance: all non-fixture `http(s)` remains blocked.

## Goal

Deliver:

1. `webviewd` service:
   - `create/navigate/resize/frame/input/find/findNext/getHtml/getText` API
   - offscreen rendering into BGRA VMO with bounded frame size
   - per-view worker isolation (thread by default; process-per-view optional and flag-gated)
2. URL policy enforcement:
   - allowlist: `about:blank`, `content://`, `pkg://`, `data:`
   - deny `http(s)` and everything else with clear error codes and markers
3. Find-in-page:
   - `getText` exposes text content (best-effort)
   - `find` + `findNext` deterministic cycling
4. Markers:
   - `webviewd: ready`
   - `webview: create id=..`
   - `webview: nav uri=..`
   - `webview: frame ts=..`
   - `policy: webview sandbox on`
   - `policy: webview block http`
5. Host tests for URL policy, rendering snapshot stability, and find behavior.
   - later browser/web surfaces should use this service through DSL shell pages rather than bypassing the DSL

## Non-Goals

- Kernel changes.
- External networking.
- Full HTML/CSS/JS engine.
- Real accessibility tree (text extraction only v1).

## Constraints / invariants (hard requirements)

- Strict deny-by-default URL policy.
- Bounded rendering:
  - clamp size by `max_bitmap_bytes`,
  - cap DOM/node counts (if applicable),
  - cap input event queue length.
- Deterministic snapshots for fixture pages.
- No `unwrap/expect`; no blanket `allow(dead_code)`.

## Needed before it starts (operator 2026-12-26)

An app may use as much of the machine's memory as it needs; no constant stops it. Two constants
still do, and both go before the first engine code (ADR-0093, "Still bounded by a constant"):

- **The heap of a process**: one region of 64 MiB (`nexus-service-entry`, `HEAP_SIZE`), committed
  as it is touched but never larger. It has to grow with its use. What bounds it is the app's
  limit, held by `memd`: a default taken from the machine's RAM, and more when the app declares the
  need in its manifest and `policyd` grants it. A refusal names the app, its figure and its limit.
- **The elements of one window**: 4096 (`userspace/ui/layout`, `DEFAULT_MAX_NODES`); past it the
  window keeps its old layout without a word. It has to grow with the scene, and a refusal has to
  be said.

Both count for every app, not for the engine alone. `TASK-0332` gives `std` its heap: it must not
build a second fixed one.

## Stop conditions (Definition of Done)

### Proof (Host) — required

`tests/ui_v19a_host/`:

- navigation policy:
  - `http://example.com` rejected deterministically
  - `pkg://...` and `data:` accepted
- rendering:
  - render `pkg://tests/web/box.html` to PNG; snapshot matches golden (pixel-exact preferred; SSIM threshold if needed)
- find:
  - `find("lorem")` returns stable hit count; `findNext` cycles deterministically

### Proof (OS/QEMU) — gated

UART markers:

- `webviewd: ready`

## Touched paths (allowlist)

- `source/services/webviewd/` (new)
- `source/services/webviewd/idl/webview.capnp` (new)
- `tests/ui_v19a_host/`
- `docs/dev/ui/blessed-surfaces/webview.md` (new)

## Plan (small PRs)

1. webviewd IDL + URL policy + markers
2. offscreen rendering implementation (subset) + frame VMO plumbing
3. text extraction + find/findNext
4. host tests + docs
