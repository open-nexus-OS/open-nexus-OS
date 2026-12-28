---
schema: 1
title: "The vault: one place for passwords and keys"
role: guide
subsystem: security
sources: [source/services/keystored/src/vault.rs, source/services/keystored/src/vault_os.rs, source/services/keystored/src/vault, source/libs/nexus-wire/src/vault.rs, source/services/settingsd/src/nets.rs]
contracts: [RFC-0138, ADR-0117, RFC-0136, RFC-0139]
verified: 2026-12-28
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# The vault: one place for passwords and keys

> **Purpose** — where a saved password lives, who can work with it, who can see it again, and what a damaged one costs.
> **Owns** — `source/services/keystored/src/vault*`, `source/libs/nexus-wire/src/vault.rs`
> **Contracts** — [RFC-0138](../rfcs/RFC-0138-one-place-for-secrets-the-vault-in-keystored.md) (item, seals, login password, wire, rights), [ADR-0117](../adr/0117-secrets-live-in-one-process-used-by-a-service-or-revealed-to-a-person.md) (why one process, two rights)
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

## The login password

A user has none until one is set in Settings. It lives in the vault as a *credential*: the user's own
vault key, wrapped by what the password and the device give together. Nothing stores the password or a
hash of it; that the wrap opens is the check.

| Step | Who | What happens |
|---|---|---|
| typed | greeter or Settings (`vault.prove`) | `PROVE`: the attempt is counted on the disk, then the key is derived (tuned to a quarter of a second, up to 32 MiB; a slow machine stays at the floor and takes longer) |
| right | keystored | a *grant*: 16 random bytes, one use, 30 seconds, for this sender, user and purpose |
| login | `sessiond` (`vault.login`) | asks the vault about the grant in every login, also of a user without a password |
| show | Settings (`vault.reveal`) | one saved secret of the active user, for one grant |
| wrong | — | five attempts are free, then a wait that grows and that no restart shortens |

Whoever does not get an answer refuses: a vault that is down, a store that has not mounted and a
damaged credential never read as "no password".

The screen that takes a password (a *secure* binding of the DSL) keeps it out of undo, saved state and
markers; a copied one ends in the clipboard after 60 seconds and is never in its history.

Accounts and the browser are new values of an item's `kind`, not a new store.

## What the seal is worth

| Seal | Root | Protects against |
|---|---|---|
| 1 | the device key, on the same disk | a dump, a log, a report, a copied folder; a changed or moved byte. **Not against someone who reads the whole disk** |
| 3 | the user's vault key, behind the login password | also someone who reads the whole disk, as well as the password is long |

A saved secret moves from seal 1 to 3 with the first proof of its user's password. The `use` parts stay
under seal 1: the network is joined before anyone logs in. Seal 2 needs hardware no supported board is
known to have.

## What damage costs

| Damage | Consequence |
|---|---|
| one record does not open | that one item is missing, said and counted; store it again. Every other item has its own record and seal |
| the counter of the numbers | counted anew from the items |
| one copy of a credential | the other one opens and heals it; both lie in different halves of the disk |
| both copies of a credential | nobody logs in as this user, and it is said; the way out is the device's reset |
| the device key is gone for sure | the next save makes a new one; old items do not open and are stored again |
| a block of the disk | at most what was written into it: [statefs.md](../storage/statefs.md) |

## Read a run

| Line | Says |
|---|---|
| `keystored: vault ready (items= root=software)` | first use since the start, and how many items there are |
| `keystored: vault stats (items= use= reveal= refused= wrong=)` | how often one was used, shown or refused, and wrong passwords |
| `keystored: user password set\|changed\|removed (m_kib= t= ms= kept=)` | the derivation's cost and time on this machine |
| `keystored: user wait (s=)` | too many wrong ones: the next attempt is taken after this |
| `keystored: credential healed`, `keystored: credential damaged` | one copy was written anew; none is one |
| `sessiond: login refused (why=)` | proof, vault, damaged or state |
| `SELFTEST: vault item use ok` | an item went to the disk, came back to the service it names and is gone after its delete |
| `SELFTEST: vault use denied ok` | its owner does not get the `use` part |
| `SELFTEST: vault reveal denied ok`, `vault prove denied ok`, `vault login check denied ok` | who holds none of the rights gets no list, no secret, no grant and no word about a login |

Across a restart: `just ci-os-wlan-sim` boots twice. The first boot sets a login password and shows a
passphrase for it, a wrong one shows nothing; the second joins with a key from the vault before
anyone logs in, and its greeter refuses a wrong password and takes the right one.
Host: `cargo test -p keystored`.
