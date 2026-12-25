---
schema: 1
id: TASK-0378
title: "WiFi in Settings, the top bar and the Control Center: the networks in reach, join with a passphrase through the policy gate, one state from the stack's events"
status: draft
owner: ["@ui"]
created: 2026-12-22
updated: 2026-12-23
subsystem: ui
kind: ui
novelty: variant
estimate: 2
goal:
  metric: "the user joins a WiFi network from the desktop"
  baseline: "Settings shows Ethernet only (TASK-0139); the WiFi rows are the design's demo data"
  target: "the networks in reach listed from wifid's scan event, a join with a passphrase in <= 3 interactions, the joined network rejoined after a reboot without asking; 0 wakeups/s of Settings with the page open and no event"
  instrument: "host page goldens + board cycle (board-visual: wifi-join, KINIT wake top)"
consumer: N1
depends_on: [TASK-0249]
follow_ups: []
implements: []
links:
  - label: "Ethernet page and dropdown (the pattern)"
    target: tasks/TASK-0139-network-basics-v1b-ui-cli-selftests.md
  - label: "The WiFi driver"
    target: tasks/TASK-0249-bringup-rv-virt-v1_2b-os-virtionetd-netstackd-fetchd-echod-selftests.md
phases:
  - id: P1
    story: "Settings' WiFi page, the top bar's symbol and list and the Control Center's tile with its switch show the networks in reach from wifid's scan event (name, signal, security) and the joined one's address and lease from the stack's events: one state for all three, never by polling"
    state: planned
    gate: "host: page goldens, the dropdown row and the Control Center tile (conformance) for 0, 1 and 20 networks, WiFi off, and no WiFi device; board: the desk's network listed after the scan event, best effort within a frame; the switch in one place moves the other two; Settings 0 wakeups/s with the page open and no event"
  - id: P2
    story: "join with a passphrase: it goes to settingsd under net.configure, is kept encrypted on statefs under the device key, never logged or shown again; the joined network is rejoined at boot"
    state: planned
    gate: "test_reject_unprivileged_wifi_join, test_reject_passphrase_in_log (no log line carries a passphrase or a network name); board: join from the page in <= 3 interactions and the lease shown; after a reboot the network rejoined without a prompt; a wrong passphrase is said on the page (board-visual: wifi-join)"
---

## The ask

## Measured before the cut

## Three lenses

## Not doing here

## Definition of Done
