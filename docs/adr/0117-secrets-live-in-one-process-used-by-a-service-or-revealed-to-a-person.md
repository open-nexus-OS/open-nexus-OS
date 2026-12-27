<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# ADR-0117: secrets live in one process; a secret is used by a service or revealed to a person, never both by one right

- Status: Proposed (TASK-0249 P3, 2026-12-26)
- Date: 2026-12-26
- Links:
  - Tasks: `tasks/TASK-0249-bringup-rv-virt-v1_2b-os-virtionetd-netstackd-fetchd-echod-selftests.md`,
    TASK-0378, TASK-0107, TASK-0108
  - RFCs: RFC-0138 (the vault), RFC-0136 (the WiFi control contract)
  - ADRs: ADR-0115 (the driver never sees a passphrase)
  - Decision source: `build/agents/arch-vault-wlan-join-2026-12-26.md` D1, D3

## Context

A saved WiFi network needs its key at every start, before anyone logs in, and its owner wants to see
the passphrase again. Accounts and the browser will bring more of the same. Each could keep its own
secrets, or one place keeps them all.

## Decision

- **keystored is that place.** It already holds the device key, asks rngd and policyd, and owns the
  prefix on the disk. A second service would hold a second root for the same seed.
- **An item has two parts with two rights.** `use` goes to a service the item names. `reveal` goes to
  a person who has just proven to be its owner. No capability gives both.
- **The seal's root is named.** Today it is the device key on the same disk: that keeps a secret out
  of dumps, reports and copies, not from someone who reads the whole disk. Nobody writes "encrypted"
  without that.
- **The login password is checked where it unlocks something**: it opens the user's key in the vault.
  sessiond says who is logged in and asks the vault.

## Consequences

- settingsd holds no secret and has no op that returns one. The WiFi driver asks the vault itself.
- A new user of secrets adds a kind and a reader, not a store.
- A taken-over driver can fetch the network keys that name it. It can never fetch a passphrase.
- A better root (hardware, the user's password) replaces the seal of a part, not the record.

## Alternatives

- **One right for the whole item**: the WiFi driver could read what a person typed.
- **A process per kind of secret**: three wires, three stores and three sets of rejects.
- **A hash in sessiond**: a second truth about one password, in a process without a store.
