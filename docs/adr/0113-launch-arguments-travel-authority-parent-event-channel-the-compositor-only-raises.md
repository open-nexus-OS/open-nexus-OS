<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# ADR-0113: launch arguments travel authority → parent → the app's event channel; the compositor only raises

- Status: Proposed (TASK-0122B P0, 2026-12-18)
- Date: 2026-12-18
- Links:
  - Tasks: `tasks/TASK-0122B-dsl-app-platform-v1-shell-routing-launch-contract.md` (P0–P3, the
    launch/open contract's launch arguments and focus semantics)
  - RFCs: RFC-0132 (the contract: the four wires, the manifest's `pages`, `OpenEvent`,
    `svc.shell.open`), RFC-0065 (the launch wire), RFC-0111 §5 (execd's orders), RFC-0112 (the
    one-instance answer), RFC-0086 (the shell's raise)
  - ADRs: ADR-0036 (abilitymgr decides, execd carries, nobody else spawns)
  - Decision source: `build/agents/arch-launch-page-2026-12-18.md`

## Context

The shell has to open Settings on a page — its network, sound or energy page — and bring a
Settings that already runs forward on that page. A launch today names an app and an ability and
nothing else (`OP_LAUNCH`), and a second launch of an ordinary app starts a second instance. Three
services could carry the extra argument: the compositor (which raises windows), the lifecycle
authority (which decides launches) and execd (which spawns every app and owns every app's event
channel, keeping its send half). The argument must reach a fresh process before its first frame
and a running one without a new channel, and the authority must judge it before anything moves.

## Decision

- **A launch argument travels the launch's own path**: the caller names it in the launch frame;
  abilitymgr judges it (against what the target declares) and decides launch-or-keep; execd, the
  parent, delivers it on the app's event channel — queued before the child's first instruction for
  a fresh instance, by a lifecycle order for a running one. The app reads it like any other frame
  on that channel.
- **The compositor only raises.** Bringing a running app forward stays the desktop owner's raise
  (`TASKBAR_ACTIVATE`), judged where it is judged today. windowd carries no launch argument and
  keeps no launch state.
- **An app is opened only on what it declares.** The argument that reaches a program is one of the
  target's own declared constants (its manifest's `pages`), never caller-chosen bytes; a launch
  naming anything else is refused before an instance is created or a frame is sent.
- Out of scope: a URI or data argument (`openUri`), caller-specific pages, a single-instance
  manifest flag, intents. Each needs its own decision.

## Consequences

- **Positive**: one path for a fresh and a running instance; every launch gate (the session, the
  pre-session rule, the grants) holds for an argument-carrying launch by construction, because it
  is the same frame; the argument dies with the process it was meant for — no pending state in
  any service.
- **Negative / accepted cost**: execd speaks on an app's channel before the app attached (a send by
  the owner into an empty queue); the launch wire, execd's spawn request and its orders each grow
  an append-only field; a launch frame with trailing bytes becomes malformed instead of ignored.
- **Follow-ups**: RFC-0132 and TASK-0122B P0–P3 make it real; `openUri` and multi-window launch
  arguments stay with TASK-0122B's later work.

## Alternatives considered

- windowd carries the page and pushes it at attach: launch state in the compositor for windows that
  do not exist, no honest expiry, the judgment outside the authority — and windowd is not patched
  for app semantics.
- The child asks abilitymgr at start: every app would need the launch route to ask; two instances
  share a sender id; a running instance still needs a push.
- A kernel spawn argument or the payload header: a kernel ABI or a golden-locked header for a
  userspace policy, and the fresh case only.
- A new abilitymgr operation: every launch gate would have to be taught it — a launch before login
  if one is missed.
- abilitymgr orders the raise at windowd, or the target raises itself: a new leg into the
  compositor, or a focus-stealing verb for every app.
