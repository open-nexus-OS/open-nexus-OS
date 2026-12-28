---
schema: 1
id: TASK-0139
title: "Settings' network page over the stack's link and lease events, the nx-net CLI, the policy gate"
status: done
owner: ["@ui"]
created: 2025-12-25
updated: 2026-12-28
subsystem: ui
kind: ui
novelty: variant
estimate: 2
started: 2026-12-17
done: 2026-12-28
active_days: 2
dates_source: recorded
variance_note: "1 active day against 2: the stack's link and lease events existed (TASK-0138); the page and the CLI only read them"
goal:
  metric: "the network visible and controllable in Settings"
  baseline: "Settings' Connections page has no live data (its controls are disabled)"
  target: "link, address, lease and DNS live from the stack's events; the nx net CLI shows the same; changes only through policy"
  instrument: "board cycle + host page goldens"
  result: "board: the Ethernet page and the top bar's dropdown follow the stack's events (lease after link up in 9-13 ms, cable out and in, 4 lease segments, 0 FAIL); the switch off and on goes through settingsd's net.configure gate (the selftest's write refused policy=deny); nx net status reads the same state from the run log"
consumer: TASK-0249
links:
  - label: Vision
    target: docs/architecture/vision.md
  - label: Playbook
    target: CLAUDE.md
  - label: "Offline net daemons"
    target: tasks/TASK-0138-network-basics-v1a-offline-controlplane-daemons.md
  - label: "SystemUI→DSL Settings baseline"
    target: tasks/TASK-0121-systemui-dsl-migration-phase2a-settings-notifs-host.md
  - label: "Policy gates (network.configure)"
    target: tasks/TASK-0136-policy-v1-capability-matrix-foreground-adapters-audit.md
  - label: "Testing contract"
    target: scripts/qemu-test.sh
  - label: "Data formats rubric (JSON vs Cap'n Proto)"
    target: docs/adr/0021-structured-data-formats-json-vs-capnp.md
phases:
  - id: P1
    story: "Settings' network page shows link, address, lease and DNS from the stack's link and lease events, never by polling; the top bar's connection dropdown says from the same event that the cable is connected"
    state: done
    gate: "host: page goldens, the shell's dropdown row (conformance); board: the page shows the real lease after the lease event, best effort within a frame, and the dropdown says cable connected, cable out says so"
    started: 2026-12-17
    done: 2026-12-17
    evidence: build/logs/board--2026-12-17T17-30-19
  - id: P2
    story: "the nx net CLI reads the same state, and a change of the network configuration goes through the policy gate"
    state: done
    gate: "test_reject_unprivileged_net_config; QEMU ladder with the CLI's output"
    started: 2026-12-17
    done: 2026-12-17
    evidence: build/logs/board--2026-12-17T17-30-19
  - id: P3
    story: "the lock screen shows the network from a status-only right: link and medium as events, no socket, no MAC, no address; the greeter's status bar (a mockup since 2026-12-18) draws the cable from it"
    state: done
    gate: "test_reject_status_session_opens_a_socket + the greeter bar follows the cable on the board"
    started: 2026-12-28
    done: 2026-12-28
    evidence: build/logs/board--2026-12-28T21-50-13
    note: "board: the greeter's status session has no address and no socket; two starts with the cable, two on WiFi alone"
---

## Context

The stack (netstackd, RFC-0105) holds a real lease on QEMU and on the board since TASK-0138.
Settings' Connections section still shows the design's demo data, nothing the user can change
about the network exists, and no service can push its state into a DSL app. The body this task
had before 2026-12-17 described an older cut (simulated DHCP daemons, a hosts editor, a CLI with
mode, static and DNS verbs); it is replaced by this one.

Contracts: RFC-0105 amendment 2026-12-17, RFC-0078 amendment 2026-12-17, ADR-0111. Decision:
`build/agents/result-architect-task0139-network-page-2026-12-17.md`.

Three lenses (architecture-review):
- **Scope** — in: the stack's wire (`LINK`, `IF_INFO` v2, the state line, admin state), a route
  with an events pair for apps, app-host's network event, settingsd's write gate and one key,
  one row and one sub-page in Settings, one row in the shell's connection dropdown,
  `nx net status`. Out: drivers, windowd, the status pill's glyph, static addressing, a DNS
  override, offline mode, a host-to-device transport.
- **Invariant** — a network preference changes only for a kernel-attributed sender that holds
  `net.configure` (`test_reject_unprivileged_net_config`); while an interface is off the stack
  neither sends nor accepts a frame on it (`test_reject_frames_while_admin_down`).
- **Contract** — the two RFC amendments, the routing table's `net` row with its `events` column,
  ADR-0111.

## Goal

1. **The page (P1).** Settings → Connections gets a real "Ethernet" row that opens a sub-page:
   status, speed, address, gateway, name servers, addressing (DHCP with the lease's end, or
   declared), hardware address. The values come from one host event, `NetEvent::Changed`, that
   app-host dispatches at mount and after every address or link edge of the stack. The page
   never asks. Existing row components only; the design's other rows stay as they are.
   The top bar's connection dropdown (the shell's WLAN panel) shows from the same event a row
   "Ethernet" that says the cable is connected, or that it is not (operator, 2026-12-17). The
   shell declares the event and the permission; the host does nothing more for it.
2. **The switch and its gate (P2).** Ethernet on/off is the settings key `net.ethernet`. Only a
   sender that holds `net.configure` may write it; the stack follows the key and enforces "off"
   itself.
3. **`nx net status` (P2).** Renders the last `net: state …` line per interface of a run log: the
   same record the page shows, without an address, a MAC or a server in it.

## Non-Goals

- Static addressing, a DNS override, a hosts editor, offline mode, WiFi rows (TASK-0249).
- The status pill's glyph itself and the Control Center's tiles (their design has no wired state).
- A host-to-device transport; any `nx net` verb that changes the device.
- Driver changes (`stack_state` bit1 comes with the radio, TASK-0249).

## Constraints / invariants (hard requirements)

- No polling and no timeout: the Store is written by the host event only.
- Log lines and markers carry no MAC, no address, no server; tests use synthetic values.
- Identity is the kernel's sender id; a denial changes nothing and reaches the app as an error.
- No `unwrap`/`expect` on untrusted input; no blanket `allow(dead_code)`.

## Stop conditions (Definition of Done)

- **Host:** the wire's round trips and rejects (`nexus-net`), the stack's contract tests (link
  edge, admin state, `IF_INFO` rejects), settingsd's three rejects, the routing table's guard,
  app-host's record tests, Settings' conformance tests and one golden, `nx net status` over a
  fixture log.
- **QEMU:** every lease lane shows one `net: state … state=bound …` line and
  `nx net status --require link=up --require state=bound` exits 0; the state lines carry no
  address; `apphost: net applied` in the lane that opens Settings.
- **Board:** the page shows the real lease; cable out and in; switch off, reboot, switch on.

## Touched paths (allowlist)

- `userspace/nexus-net/`, `source/services/netstackd/`
- `source/libs/nexus-sdk-routes/`, `source/libs/nexus-service-topology/`, `source/libs/nexus-wire/`
- `source/services/execd/`, `source/services/app-host/`, `source/services/settingsd/`
- `source/init/nexus-init/`, `policies/`
- `userspace/apps/settings/`, `userspace/apps/desktop-shell/`, `tests/dsl_apps_conformance/`,
  `tests/dsl_goldens/`
- `tools/nx/`, `scripts/qemu-test.sh`, `source/apps/selftest-client/proof-manifest/`
- `docs/rfcs/`, `docs/adr/`, `docs/dev/dsl/`, `docs/network/`, `docs/testing/`

## Not doing here

- `time.server` stays without a write capability (which capability and holder is open).
- Existing stack lines that print the leased address are not changed.
