---
schema: 1
id: RFC-0138
title: "One place for secrets: the vault in keystored; a secret is used by a service or revealed to a person"
status: draft
owners: ["@runtime", "@security"]
created: 2026-12-26
subsystem: security
tasks: [TASK-0249, TASK-0378, TASK-0107, TASK-0108]
depends_on: [RFC-0071, RFC-0136]
links:
  - label: ADR
    target: docs/adr/0117-secrets-live-in-one-process-used-by-a-service-or-revealed-to-a-person.md
  - label: "Decision (architect, 2026-12-26)"
    target: build/agents/arch-vault-wlan-join-2026-12-26.md
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# RFC-0138: One place for secrets: the vault in keystored

## Why

A WiFi passphrase must survive a restart, be usable before anyone logs in, and be shown again only
to its owner. Accounts and the browser will need the same. One record and one process now, or three
stores later.

## Scope

- **Owns:** the item, its seals, the wire, the rights. Part 1 (store, use, delete) is normative now;
  part 2 (the login password, the proof, the reveal) when TASK-0107 and TASK-0108 build it.
- **Does not own:** sync, export, autofill, a passwords page, key lifecycle and keys that never
  leave (TASK-0159), several users' policy (TASK-0223, TASK-0224).

## Contract, part 1 (normative)

- *Item*:

  | Field | Now | Later use |
  |---|---|---|
  | `id:u32` | a counter, never given twice | — |
  | `owner_service:u64` | the kernel's sender id of who stored it | an app's id is its namespace |
  | `owner_user` (≤ 64 bytes, empty = nobody) | the active session's user | whose proof reveals it |
  | `kind:u8` | 1 = network key | 2 account token, 3 web login, … |
  | `label` (1..=64 bytes) | the network's name | what a passwords page lists |
  | `readers` (≤ 2 service ids) | the declared WLAN drivers | the service that works with it |
  | part `use` (≤ 64 bytes) and its seal | the derived network key | what a service works with |
  | part `reveal` (≤ 256 bytes) and its seal | the passphrase as typed | what a person may see again |

  Either part may be absent, not both. Stored as `ver=1 | kind | owner_service | owner_user |
  readers | label | part use | part reveal`, each part `seal:u8 | nonce[24] | len:u16 | ciphertext |
  tag[16]`, inside keystored's Integrity envelope at `/state/keystore/vault/<id as 8 hex>`; the
  counter at `/state/keystore/vault/next`.
- *Seals*: each part is sealed alone with XChaCha20-Poly1305, a random nonce, and an associated text
  that binds it to its place: `"NXV1" | part:u8 | id:u32 | owner_service:u64 | kind:u8 | context[32]`.
  The context is the SHA-256 of the record's clear header; for the `use` part of the header and the
  stored `reveal` part behind it. So no byte of a record can be changed or moved unseen.

  | Seal | Key | Protects against | Does not protect against |
  |---|---|---|---|
  | 1 device, software root | derived from the device key's signature of the vault's label | plaintext in a dump, a log, a report or a copy of the directory; a changed, moved or replayed record | **whoever reads the whole disk: the device key's seed lies beside it** |
  | 2 device, hardware root | the same label under a key that never leaves hardware | the disk | not built: no such key is known on a supported board |
  | 3 user | a random key per user, wrapped under the login password and the device key | the disk, as far as the password is strong | a password guessed offline |

  Part 1 writes seal 1 only. Whoever writes or shows "sealed" names the root with it.
- *Ops* (keystored's wire; the codec is `nexus_wire::vault`):

  | Op | Request | Answer | Right |
  |---|---|---|---|
  | 20 `ITEM_PUT` | kind, readers, label, use, reveal | `id`, `persisted` | `vault.store` |
  | 21 `ITEM_USE` | id | kind, the `use` part | `vault.use` **and** the sender is one of the item's readers |
  | 22 `ITEM_DEL` | id | — | `vault.store` **and** the sender is the item's owner service |
  | 23–27 | `USER_STATE`, `USER_SET`, `PROVE`, `ITEM_REVEAL`, `LOGIN_CHECK` | `UNSUPPORTED` until part 2 | — |

  The sender is the kernel's. `persisted = 0`: the store could not keep it on the disk, the item
  lives for this start. At most 256 items and 64 per owner service, else `FULL`.
- *The active user* comes from sessiond's watch, never from a request.
- *The vault's label is signed for nobody*: keystored's signing op refuses every payload that starts
  with `keystored.vault.`, whatever the caller may sign.
- *Lines*: `keystored: vault ready (items= root=software)` at the first use,
  `keystored: vault stats (items= use= refused=)`. Counts and classes; never a label, a name or a
  byte of a part.

## Contract, part 2 (the next package; not normative yet)

- The login password has one stored form: the wrap of the user's vault key under Argon2id (at least
  19 MiB, 2 passes, 1 lane; the values from a board measurement of 250–500 ms, stored in the
  record). The right password opens the wrap, a wrong one does not. No hash stands beside it.
- `PROVE{user, password, purpose}` gives a grant: 16 random bytes, 30 seconds, one use, bound to the
  sender, the user and the purpose (login or reveal), in memory only.
- `ITEM_REVEAL{id, grant}` gives the `reveal` part. The grant's user is the active user and the
  item's owner. Without a login password nothing is revealed: there is nothing to prove.
- Attempts are counted before the derivation runs: five free, then a wait of 30 seconds doubling to
  one hour. Nothing is wiped.
- A damaged login credential is never "no password", and never the end of the account: it is stored
  twice, apart, and one good copy heals the other. With both gone the login is refused and says why.
- `LOGIN_CHECK{user, grant}` for sessiond, whose `LOGIN` gains the grant.

## Invariants

- A `use` part goes to a reader the item names and to nobody else. A `reveal` part goes out only
  with a grant; in part 1 not at all.
- No part, label or password is in a line, an error or a debug form.
- An id is never given twice, a nonce never reused. Without entropy nothing is sealed.

## Failure model

- The store refuses keystored, or cannot take the record: the item lives for this start, and its
  `ITEM_PUT` says `persisted = 0`. A store that itself runs in memory (a machine without a disk)
  takes the record and does not say that it will be gone; `statefsd` has that line.
- The store fails while a record is read: that one op is `UNAVAILABLE`, not `NOT_FOUND`.
- A record does not open: that one item is absent, counted, said at most four times per start; every
  other item is its own record under its own seal. Its owner stores it again.
- The counter is damaged: the ids are counted from the items'; the next `ITEM_PUT` writes it anew.
- The device key is gone: the next `ITEM_PUT` makes a new one. The items of the old one no longer
  open and are stored again; nothing is locked.
- The disk is damaged in the middle of `statefs`' journal: what lies behind the damage is gone, here
  and for every other service. No copy inside this prefix helps against that, it would lie in the same
  journal; it is `statefs`' to survive (open, before part 2).
- No entropy or no device key: `UNAVAILABLE`, nothing is written.
- keystored starts before the disk is mounted: it keeps no list of items, every op reads the store.
- keystored restarts: grants are void, items are read again.

## Security

Threats: a reader service is taken over (it gets the `use` parts that name it, one request each,
counted); the disk is read (seal 1: everything; seal 3: bounded by the password); an old record is
put back (the envelope's sequence); a part or a reader is moved to another item (the associated
text). Tests: `test_reject_item_use_from_a_sender_the_item_does_not_name`,
`test_reject_item_use_without_the_capability`, `test_reject_item_del_from_another_owner`,
`test_reject_a_part_spliced_onto_another_item`, `test_reject_put_without_entropy`,
`test_reject_reveal_before_its_package`, `no_error_or_debug_output_carries_a_secret`.

## Proof

Host: the codec, seal and open, every reject, the canary. QEMU: `SELFTEST: vault item use ok`,
`SELFTEST: vault use denied ok`, an item across a second boot. Board: TASK-0249 P3 (the network is
joined again before anyone logs in).

```bash
cargo test -p keystored -p nexus-wire
```

## Alternatives considered

- The secret in settingsd under statefs' record encryption: a second store, and the vault's own
  prefix cannot use that encryption (its key hangs on the device key stored there).
- A new service for keys: a second root of trust for the same seed.
- A password hash in sessiond: two truths about one password.
- Not keeping the passphrase: nothing could be shown again (the operator decided otherwise).
- Reveal without asking on a device without a password: whoever holds the session would hold every
  saved passphrase.
