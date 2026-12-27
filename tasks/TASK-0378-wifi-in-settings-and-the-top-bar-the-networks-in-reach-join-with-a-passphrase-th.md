---
schema: 1
id: TASK-0378
title: "WiFi in Settings, the top bar and the Control Center: the networks in reach, join with a passphrase through the policy gate, one state from the stack's events"
status: done
owner: ["@ui"]
created: 2026-12-22
updated: 2026-12-27
subsystem: ui
kind: ui
novelty: variant
estimate: 2
started: 2026-12-26
done: 2026-12-27
active_days: 2
dates_source: recorded
variance_note: "2 active days as estimated: the Ethernet page (TASK-0139) gave the pattern; the way driver -> app had to be built first and was counted in TASK-0249 P3"
goal:
  metric: "the user joins a WiFi network from the desktop"
  baseline: "Settings shows Ethernet only (TASK-0139); the WiFi rows are the design's demo data"
  target: "the networks in reach listed from wifid's scan event, a join with a passphrase in <= 3 interactions, the joined network rejoined after a reboot without asking; 0 wakeups/s of Settings with the page open and no event"
  instrument: "host page goldens + board cycle (board-visual: wifi-join, KINIT wake top)"
  result: "joined from Settings' page, rejoined by itself after a reboot, one state in the page, the top bar and the Control Center; idle wakeups of the open page not measured"
consumer: hardware-network/N1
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
    state: done
    gate: "host: page goldens, the dropdown row and the Control Center tile (conformance) for 0, 1 and 20 networks, WiFi off, and no WiFi device; board: the desk's network listed after the scan event, best effort within a frame; the switch in one place moves the other two; Settings 0 wakeups/s with the page open and no event"
    metric: "list, switch and address on the board as the operator confirmed; the page's idle wakeups not measured on the board"
    started: 2026-12-26
    done: 2026-12-27
    evidence: build/logs/board--2026-12-27T12-42-30
  - id: P2
    story: "join with a passphrase: it goes to settingsd under net.configure, which derives the network's key and puts both into the vault (sealed; the seal's root is software, RFC-0138), never logged and shown again only by the vault's reveal; the joined network is rejoined at boot before anyone logs in"
    state: done
    gate: "test_reject_unprivileged_wifi_join, test_reject_passphrase_in_log (no log line carries a passphrase or a network name); board: join from the page in <= 3 interactions and the lease shown; after a reboot the network rejoined without a prompt; a wrong passphrase is said on the page (board-visual: wifi-join)"
    metric: "joined from the page, rejoined after a reboot without a prompt, 0 log lines with the network's name; a wrong passphrase shown in host tests only"
    started: 2026-12-27
    done: 2026-12-27
    evidence: build/logs/board--2026-12-27T12-42-30
---

## The ask

Operator, 2026-12-26, for Settings (what is simple is built, what is large is drawn and disabled):

1. **The row in Connections stays as it looks**: "WLAN", under it the name of the joined network, the
   switch at the right.
2. **A tap on the row opens all networks**: the switch again at the top, below it the networks. Each
   has a gear at its right.
3. **The gear opens the one network**: security, passphrase with an eye, join by itself, manage the
   router, then "More". The action bar: QR code, share, remove.

| Built (real) | Why it is simple |
|---|---|
| the row, the page with its switch, the list with signal and lock, the gear | the record of RFC-0136 has all of it; the pattern is the Ethernet page |
| security | in the record |
| the eye while a passphrase is typed | the text field masks by a value |
| join by itself | a field of the saved network; needs one small operation in RFC-0136 |
| IP address, gateway, name servers, the hardware address and its kind (random, one per network) | the stack's interface record; the kind is a fact of the saved network |
| "More" that opens the rest | layout only |
| remove | `NET_FORGET` of RFC-0136 |

| Drawn, disabled | What it needs |
|---|---|
| show the passphrase of a saved network | RFC-0136 says never: only the derived key is kept. It needs the passphrase itself at rest, the login asked again, and a decision |
| QR code, share | the same passphrase, a QR encoder; share also a share sheet, which does not exist |
| manage the router | the browser (W3); the gateway's address is known already |
| IP settings by hand | a saved address per network and its way into the stack |
| proxy | nothing in the stack or in `fetchd` knows one |
| metered | nobody would act on it yet; first consumer: updates |
| another kind of hardware address | the driver would use the chip's own address: a privacy choice per network |
| send the device's name | the device has no name yet; then one DHCP option |

A disabled row says nothing it does not know: no made-up value.

## Measured before the cut

## Three lenses

## Not doing here

- What the second table lists: drawn and disabled here, built when its need is met.

## Definition of Done
