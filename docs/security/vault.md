---
schema: 1
title: "The vault: one place for passwords and keys"
role: guide
subsystem: security
sources: [source/services/keystored/src/vault.rs, source/services/keystored/src/vault_os.rs, source/services/keystored/src/vault, source/libs/nexus-wire/src/vault.rs, source/services/settingsd/src/nets.rs]
contracts: [RFC-0138, ADR-0117, RFC-0136]
verified: 2026-12-27
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# The vault: one place for passwords and keys

> **Purpose** — where a saved password lives, who can work with it, who can see it again, and what a damaged one costs.
> **Owns** — `source/services/keystored/src/vault*`, `source/libs/nexus-wire/src/vault.rs`
> **Contracts** — [RFC-0138](../rfcs/RFC-0138-one-place-for-secrets-the-vault-in-keystored.md) (item, seals, wire, rights), [ADR-0117](../adr/0117-secrets-live-in-one-process-used-by-a-service-or-revealed-to-a-person.md) (why one process, two rights)
> **Invariants** — using a secret and showing it are two rights, never one. No line, error or debug form carries a part, a label or a password. Whoever says "sealed" names the seal's root.
> **Read next** — [identity.md](identity.md), [network-policy.md](network-policy.md), [../network/wifi.md](../network/wifi.md)

## An item has two parts

| Part | Who gets it | For a WiFi network |
|---|---|---|
| `use` | a service the item names, holding `vault.use` | the derived network key, for the radio's driver |
| `reveal` | a person who proved to be the owner a moment ago | the passphrase as typed |

The driver faces the air. If a frame takes it over, it can fetch the keys of the known networks, one
request each, counted. It can never fetch a passphrase, which often opens more than one door.

Settings stores nothing itself: `settingsd` derives the key, puts both parts into the vault and keeps
only the item's number beside the network's name.

## What is built

- Store, use, delete (`ITEM_PUT`, `ITEM_USE`, `ITEM_DEL`). First consumer: the known WiFi networks.
- **Not built: showing a saved password again.** It needs a login password, and the login checks
  none today. Settings' eye turns the mask of what is being typed, nothing else. RFC-0138 part 2.
- Accounts and the browser are new values of `kind`, not a new store.

## What the seal is worth

Seal 1 has a software root: the device key lies on the same disk. It keeps secrets out of a dump, a log,
a report or a copied folder, and it shows every changed or moved byte. **It does not protect against
someone who reads the whole disk.** Seal 3 (a login password) will; seal 2 needs hardware no
supported board is known to have.

## What a damaged item costs

| Damage | Consequence |
|---|---|
| one record does not open | that one item is missing, said and counted; store it again. Every other item has its own record and seal |
| the counter of the numbers | counted anew from the items |
| the device key is gone | the next save makes a new one; old items do not open and are stored again |
| the disk, in the middle of `statefs`' journal | everything behind the damage is gone, for every service. Not the vault's to repair: [statefs.md](../storage/statefs.md) |

Nothing here locks a login: the login does not read the vault.

## Read a run

| Line | Says |
|---|---|
| `keystored: vault ready (items= root=software)` | first use since the start, and how many items there are |
| `keystored: vault stats (items= use= refused=)` | how often a service used one or was refused |
| `SELFTEST: vault item use ok` | an item went to the disk, came back to the service it names and is gone after its delete |
| `SELFTEST: vault use denied ok` | its owner does not get the `use` part, and nobody gets the `reveal` part |

An item across a restart: `just ci-os-wlan-sim` boots twice; the second boot joins with a key from the vault.
Host: `cargo test -p keystored`.
