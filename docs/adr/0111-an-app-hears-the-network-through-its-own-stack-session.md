<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# ADR-0111: an app hears the network through its own stack session; a network preference is a gated settings key

- Status: Proposed (TASK-0139, 2026-12-17)
- Date: 2026-12-17
- Links:
  - Tasks: `tasks/TASK-0139-network-basics-v1b-ui-cli-selftests.md` (P1, P2); consumer TASK-0249
  - RFCs: RFC-0105 (amendment 2026-12-17: `LINK`, `IF_INFO` v2, the state line, admin state),
    RFC-0078 (amendment 2026-12-17: a key's write capability, `net.ethernet`)
  - Decision source: `build/agents/result-architect-task0139-network-page-2026-12-17.md`

## Context

Settings has to show the wired interface — link, address, lease, name servers — the moment the
stack's state changes, never by polling. No service could push into a DSL app: every `svc.*`
namespace is request and reply, and the two host events that exist (the clock tick, the keymap)
are made by app-host itself. The stack already tells a session every address edge. Nothing the
user can change about the network existed, and settingsd took a write from any holder of its
route. The consumer is WiFi: whatever is built here has to carry a second medium and a radio
switch without being replaced.

## Decision

- **A service pushes into an app through an endpoint pair the route's row names.** The routing
  table (`nexus-sdk-routes`) gains a column `events`; execd mints that pair only for an app that
  was granted the row's route. app-host owns the pair. The next pushing service adds a row.
  *2026-12-26 (TASK-0249 P3): a peer the table cannot name, because the machine decides which one
  runs, adds a second pair to the row of the service that introduces it: the radio's driver to the
  network's row (RFC-0136).*
- **The network reaches an app as a stack session held by app-host**, one per app process, on that
  pair. An app that declares `NetEvent::Changed` and holds `nexus.permission.NETWORK` gets one
  record per interface at mount and after every `ADDR` or `LINK` edge that changed it. There is
  no `svc.net.*` method: one mechanism, no pull beside the push. The host formats every field.
  Its two users from the start: Settings' Ethernet page and the shell's connection dropdown
  ("cable connected").
- **The permission is ceiling-gated at pack time** to the `settings` and `shell` bundle types: the
  interface level carries the MAC and asks no policy.
- **A network preference is a settings key with a write capability**, checked by settingsd for the
  kernel-attributed sender through policyd. The first key is `net.ethernet`, its capability
  `net.configure`, its holder Settings.
- **The stack follows the key by a settings watch and enforces "off" itself**: no frame leaves or
  enters the engine while the interface is not on. Drivers are not asked; power-down on
  `stack_state` bit1 comes with the radio (TASK-0249).
- **`nx net status` renders a state line of the run log**, built from the same record as the page,
  with classes and counts only. A later host-to-device transport adds a source to that renderer.

Two new edges between services: settingsd → policyd (an enforcement point), netstackd →
settingsd (a watcher).

## Consequences

- An app without the event or the permission opens no session and makes no syscall more.
- A stack session per app counts against the stack's limits (4 per identity, 32 in all); a fifth
  instance of one app gets a record that says "absent" and is not retried.
- A profile that wires the settings route to the stack must start settingsd, or the interface
  stays held; a profile without the route starts the interface on.
- *Amended 2026-12-28 (TASK-0139 P3), replacing "the MAC is zeroed for a sender without
  `net.configure`":* what a sender learns is decided by the KIND of its session, not by blanking
  fields of one reply. The stack asks policyd at `OPEN` (RFC-0105 amendment 2026-12-28):
  `net.session` gives the full session of this ADR, `net.status` a status session — link,
  addressed and medium per interface as `STATUS` events, every op refused, no socket — and
  neither gives none. A filter would fail open the day a field is added; a session that never
  receives an address cannot leak one.
- The lock screen is the first holder of the status right: `nexus.permission.NETWORK_STATUS`,
  ceiling-gated to the `greeter` bundle type, routes to the stack with the stack's pair alone
  (no radio pair). app-host raises the same `NetEvent::Changed` with the address, hardware
  address, lease and server fields empty and the interface that has a link first; the bar draws
  the cable, the WiFi glyph or "no network". Widening either ceiling to ordinary apps is a new
  decision.

## Alternatives considered

- A broker service holding one session for all apps — the same inbound endpoint per app, and the
  session ring's edge-and-level protocol built a second time.
- A push through windowd (the region path) — windowd is no network client.
- A pull (`svc.net.status`) beside the event, or a hanging call answered on change — two
  mechanisms for one state, or a call pattern the DSL does not have.
- A configuration op on the stack gated by sender id — a second store, replaced the day offline
  mode (which spans daemons) needs a key anyway.
- The session on app-host's shared reply inbox — the client drops frames that are not its answer;
  a lost `svc.*` reply hangs an effect for good.
