---
schema: 1
id: RFC-0138
title: "One place for secrets: the vault in keystored; a secret is used by a service or revealed to a person"
status: draft
owners: ["@runtime", "@security"]
created: 2026-12-26
updated: 2026-12-28
subsystem: security
tasks: [TASK-0249, TASK-0378, TASK-0107, TASK-0108]
depends_on: [RFC-0071, RFC-0136, RFC-0139]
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

- **Owns:** the item, its seals, the wire, the rights. Part 1 (store, use, delete) and part 2 (the
  login password, the proof, the reveal, the list; TASK-0107, TASK-0108) are normative.
- **Does not own:** sync, export, autofill, key lifecycle and keys that never leave (TASK-0159),
  several users' policy (TASK-0223, TASK-0224). The passwords page is Settings'; its ops are here.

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
  | part `use` (≤ 128 bytes) and its seal | the derived network key | what a service works with |
  | part `reveal` (≤ 256 bytes) and its seal | the passphrase as typed | what a person may see again |

  Either part may be absent, not both. The `use` bound is 128 because a network's part holds the
  WPA2 key (32 bytes), the WPA3 point (64) or both (96, RFC-0136). Stored as `ver=1 | kind | owner_service | owner_user |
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

  `ITEM_PUT` writes seal 1 only. Whoever writes or shows "sealed" names the root with it.
- *Ops* (keystored's wire; the codec is `nexus_wire::vault`):

  | Op | Request | Answer | Right |
  |---|---|---|---|
  | 20 `ITEM_PUT` | kind, readers, label, use, reveal | `id`, `persisted` | `vault.store` |
  | 21 `ITEM_USE` | id | kind, the `use` part | `vault.use` **and** the sender is one of the item's readers |
  | 22 `ITEM_DEL` | id | — | `vault.store` **and** the sender is the item's owner service |

  The sender is the kernel's. `persisted = 0`: the store could not keep it on the disk, the item
  lives for this start. At most 256 items and 64 per owner service, else `FULL`.
- *The active user* comes from sessiond's watch, never from a request.
- *The vault's label is signed for nobody*: keystored's signing op refuses every payload that starts
  with `keystored.vault.`, whatever the caller may sign.
- *Lines*: `keystored: vault ready (items= root=software)` at the first use, and the stats line of
  part 2. Counts and classes; never a label, a name or a byte of a part.

## Contract, part 2 (normative)

- *Fields*: `user` 1..=64 bytes; `password` 1..=128 bytes (a new one 6..=128); `grant` 16 bytes,
  all zero = none. Who asks is the kernel's sender id. The active user is sessiond's watch. In
  `USER_STATE` and `PROVE` an empty `user` means the active one (`DENY` while nobody is): Settings
  asks about the user it runs for without holding a right to sessiond's list of users.
- *The login password has one stored form*: the wrap of the user's vault key `UK` (32 random
  bytes). `KEK = HKDF-SHA256(salt, Argon2id(password, salt, m, t, p=1 → 32 bytes) ‖ D)`, info
  `keystored.vault.v1.user-kek`; `D` is derived from the device key's signature of
  `keystored.vault.v1.user` (never signed for anybody, part 1). The right password opens the wrap,
  a wrong one fails the tag. No hash stands beside it.
- *The credential record* (100 bytes, in keystored's Integrity envelope):
  `ver:u8=1 | gen:u32 | kdf:u8=1 (Argon2id 1.3) | m_kib:u32 | t:u8 | p:u8=1 | salt[16] | nonce[24] |
  wrapped[32] | tag[16]`; XChaCha20-Poly1305 under `KEK`, associated text `"NXC1" | user_len | user |
  the record's first 28 bytes`. A record with `m_kib` outside 19456..=32768, `t` outside 2..=16,
  `p ≠ 1` or `kdf ≠ 1` is not one. A new password is first derived at the floor (19456 KiB, 2
  passes) and timed; a device faster than 250 ms gets more memory (whole MiB, up to the cap), then
  more passes. Never less than the floor, whatever the time.
- *Two copies*: `/state/keystore/user/<h>/cred.a` and `…/cred.b`, `<h>` = 32 hex digits of
  SHA-256(user). Written `a`, then `b`, then the store's checkpoint (RFC-0139: one write lies in
  one region of the disk, the checkpoint puts both copies into both). Read: both good → the higher
  `gen` wins and the other is written anew; one good → it wins and the other is written anew
  (`keystored: credential healed`); none good but one present, **or none present while an item of
  this user has a part under seal 3** → `damaged`; `none` only when the mounted store said
  `NOT_FOUND` for both copies, no such part exists, and both copies say the same when asked again
  after the items were read. A store that fails, is not mounted or has not answered is
  `UNAVAILABLE`, never `none`: keystored has no store in memory (RFC-0139).
- *Attempts*: `/state/keystore/user/<h>/tries` = `ver:u8=1 | failed:u8`, written **before** the
  derivation runs; if that write fails the attempt is not taken. Five free; from the fifth failure
  a wait of `min(3600, 30 << (failed − 5))` seconds before the next is taken. The wait's end is in
  memory; after a start of keystored it begins anew in full (a restart never shortens it). A
  right password writes 0. A record that does not open counts as 5. Nothing is ever wiped.
- *Seal 3*: a part's key is `HKDF-SHA256(UK, "keystored.vault.v1.seal3")`, the associated text is
  part 1's. `ITEM_PUT` still writes seal 1 (the vault does not hold `UK`); every right proof of
  that user moves his `reveal` parts from seal 1 to seal 3. A `use` part stays under seal 1: it is
  needed before anyone logs in. A move is one write of the item's record: the `use` part's
  associated text covers the stored `reveal` part, so it is sealed anew with it.
- *Ops*:

  | Op | Request (after `[K,S,1,op]`) | Answer value | Right |
  |---|---|---|---|
  | 23 `USER_STATE` | `user_len:u8, user (0 = the active one)` | `state:u8 (0 none, 1 set, 2 damaged), wait_s:u32` | `vault.prove` |
  | 24 `USER_SET` | `grant[16], new_len:u8, new (0 = remove, else 6..=128)` | `persisted:u8` | `vault.credential` |
  | 25 `PROVE` | `purpose:u8 (1 login, 2 reveal), user_len:u8, user, pw_len:u8, pw` | `OK`: `grant[16]`; `WRONG`, `WAIT`: `wait_s:u32` | `vault.prove` |
  | 26 `ITEM_REVEAL` | `id:u32, grant[16]` | `kind:u8`, the `reveal` part | `vault.reveal` |
  | 27 `LOGIN_CHECK` | `user_len:u8, user, grant[16], prover:u64` | — | `vault.login` |
  | 28 `ITEM_LIST` | `after:u32` (ids above it; 0 = from the start) | `more:u8, n:u8 (≤ 16), n × entry` | `vault.list` |

  A list entry is `len:u8 | id:u32 | kind:u8 | flags:u8 | label_len:u8 | label`; `len` counts what
  follows it, a reader skips what it does not know. Flags: 1 has `use`, 2 has `reveal`, 4 the
  reveal part is under seal 3, 8 the item's owner is the active user (0 = it has none). Listed: the
  items of the active user and those without an owner; with nobody active, none.
  New statuses: 8 `WRONG` (the password does not open), 9 `WAIT` (the attempt was not taken),
  13 `DAMAGED`. `PROVE` for a user without a password is `NOT_FOUND`.
- `USER_SET` acts on the active user only. Without a credential the grant must be none and `new`
  not empty: `UK` is made, wrapped, both copies written and checkpointed, the user's `reveal`
  parts moved to seal 3. With a credential it needs a reveal grant of this sender for this user:
  `new` not empty wraps `UK` anew (`gen + 1`, new salt; `a`, `b`, the checkpoint); `new` empty
  moves the parts back to seal 1 — each onto the disk, none left that does not open, else
  `UNAVAILABLE` or `DAMAGED` and the password stays — then deletes both copies and the attempts,
  then the checkpoint. Every grant of that user ends. `OK` only when the checkpoint said so, and
  `persisted` is then always 1; a store that is unavailable is `UNAVAILABLE` and nothing is set.
- `PROVE`, in this order: the right; purpose 2 only for the active user; the credential (above);
  the wait (`WAIT`, nothing derived); the device's secret and the derivation's memory (not to be
  had: `UNAVAILABLE`, nothing counted); the attempt written; the derivation; `WRONG` or: attempts
  0, parts moved to seal 3, the grant made.
- *The grant*: 16 random bytes, never all zero; bound to the sender that proved, the user and the
  purpose, compared in constant time; one use; 30 seconds, ended by a deadline of keystored's
  loop (and checked again at use), not by the next look; at most 4 alive (a fifth ends the
  oldest); in memory only. A request that shows a living grant's bytes uses it up, whatever else
  of it matched. A reveal grant holds `UK` until its use or end and is wiped then. Grants end with
  keystored's restart, with `USER_SET`, and — reveal grants — when the active user changes.
- `ITEM_REVEAL`: the grant is this sender's, for reveal, its user is the active user **and** the
  item's owner; then the part is opened by its seal (1: the device key, 3: `UK`). The grant is
  used up whether or not the item answers.
- `LOGIN_CHECK` (sessiond): OK when the user's state is `none` and the grant is none, or the grant
  is a login grant for this user made for `prover` (sessiond passes the kernel's sender id of its
  own `LOGIN` request). `set` without such a grant: `DENY`. `damaged`: `DAMAGED`.
- sessiond's wire is version 2: `LOGIN` = `[S,N,2,2, id_len:u8, id, grant[16]]`; statuses 5
  `DENIED` (the vault refused the proof), 6 `UNAVAILABLE` (the vault did not answer), 7 `DAMAGED`.
  sessiond asks `LOGIN_CHECK` for every login, after its own state check. A vault that does not
  answer refuses every login, also of a user without a password. `auto_login` in the image's user
  manifest asks nobody: it is a build's decision, the shipped manifest has none, and the vault's
  reveal still needs the password.
- *Rights*: `vault.prove` → `app:greeter`, `app:settings`; `vault.login` → `sessiond`;
  `vault.credential`, `vault.list`, `vault.reveal` → `app:settings`. Nothing in keystored names an
  app: a later vault app gets its own row and its own grants (a grant is its sender's).
- *Lines*: `keystored: user password set|changed|removed (m_kib= t= ms= kept=)`,
  `keystored: user wait (s=)`, `keystored: credential healed`, `keystored: credential damaged`
  (once per start), `keystored: vault stats (items= use= reveal= refused= wrong=)`. No user, no
  label, no length of a password.

## Invariants

- A `use` part goes to a reader the item names and to nobody else. A `reveal` part goes out only
  with a grant.
- No part, label or password is in a line, an error or a debug form. A password is in one request
  frame and in the derivation, nowhere else in keystored.
- An id is never given twice, a nonce never reused. Without entropy nothing is sealed.
- A session of a user with a password starts only by a login grant made from that password, for
  that prover, within 30 s.
- The absence of a credential or of the device key is believed only from a store that answered
  `NOT_FOUND`. A power cut, a restart or a failed write is never a free attempt.

## Failure model

- The store refuses keystored, has no disk, or cannot take the record: the item lives for this
  start, and its `ITEM_PUT` says `persisted = 0`. Only an item does: a login password, an attempt
  and the device key are on the disk or the op fails (`UNAVAILABLE`). keystored's key-value ops and
  its device key have no store in memory; an error of the store is that op's error (RFC-0139).
- The store fails while a record is read: that one op is `UNAVAILABLE`, not `NOT_FOUND`.
- A record does not open: that one item is absent, counted, said at most four times per start; every
  other item is its own record under its own seal. Its owner stores it again.
- The counter is damaged: the ids are counted from the items'; the next `ITEM_PUT` writes it anew.
- The mounted store says that it holds no device key: the next `ITEM_PUT` or first `USER_SET`
  makes one, stores it and checkpoints it before anything is sealed under it. The items of an old
  one no longer open and are stored again. A store that failed or has not answered makes none
  (`UNAVAILABLE`): a second device key would orphan every item and every credential.
- A block of the disk is damaged: RFC-0139 (`statefs` keeps what was not written into it, and says
  `DAMAGED` instead of `NOT_FOUND` where a key may have been). The two copies lie in both regions
  after the checkpoint, so one damaged block does not take the credential.
- No entropy or no device key: `UNAVAILABLE`, nothing is written.
- keystored starts before the disk is mounted: it keeps no list of items, every op reads the store.
- keystored restarts: grants are void, waits begin anew, items are read again. Between `PROVE` and
  `LOGIN`: the login is `DENIED`, the password is typed again, no attempt was counted.
- Both copies do not open: `damaged`; nobody logs in as that user and it is said; the way out is
  the device's reset (TASK-0110), never a silent "no password".
- A cut inside `USER_SET`: after copy `a` of a first or changed password the new one holds (and
  the answer was not `OK`); inside the move to seal 3 or back both seals open and the next proof
  finishes it; after the copies of a removed password are deleted no part lies under seal 3. A
  checkpoint that fails after both copies were written: `UNAVAILABLE`, and the new password may
  hold all the same — nothing is rolled back.
- The derivation's memory (up to 32 MiB) cannot be had: `UNAVAILABLE`, no attempt counted.

## Security

Threats: a reader service is taken over (it gets the `use` parts that name it, one request each,
counted); the disk is read (seal 1: everything; seal 3: bounded by the password); an old record is
put back (the envelope's sequence); a part or a reader is moved to another item (the associated
text). Tests: `test_reject_item_use_from_a_sender_the_item_does_not_name`,
`test_reject_item_use_without_the_capability`, `test_reject_item_del_from_another_owner`,
`test_reject_a_part_spliced_onto_another_item`, `test_reject_put_without_entropy`,
`no_error_or_debug_output_carries_a_secret`.

Part 2's threats: the password is guessed at the door (the attempts, counted before they are
tried, across restarts and cuts); a grant is stolen, replayed or shown by another sender (bound,
one use, 30 s, ended when shown wrongly); a credential is weakened, swapped or made to look absent
(the floor, the user in the associated text, the two copies, the witness under seal 3, a store that
must have answered); the password leaks from keystored itself (one frame, wiped; the derivation's
memory wiped by keystored on every path). Tests (`tests/vault_user_contract.rs`, each
`test_reject_…`): `prove_without_the_capability`, `prove_for_reveal_of_a_user_who_is_not_active`,
`a_sixth_attempt_before_its_wait`, `an_attempt_when_its_count_cannot_be_written`,
`a_wait_shortened_by_a_restart`, `a_wrong_password`, `a_credential_below_the_floor`,
`a_credential_moved_to_another_user`, `none_while_a_copy_is_damaged`,
`none_while_a_seal_3_part_exists`, `none_from_a_store_that_did_not_answer`,
`kdf_memory_that_cannot_be_had`, `user_set_without_the_capability`, `user_set_with_nobody_active`,
`a_change_without_a_grant`, `a_change_with_a_login_grant`, `a_new_password_under_six_bytes`,
`a_first_password_with_a_grant`, `reveal_without_a_grant`, `reveal_with_a_login_grant`,
`reveal_with_a_grant_of_another_sender`, `reveal_for_another_user`,
`reveal_of_an_item_without_an_owner`, `reveal_after_30_s`, `a_grant_used_twice`,
`a_grant_after_user_set`, `a_fifth_grant_keeps_the_first`, `reveal_without_the_capability`,
`list_without_the_capability`, `list_of_another_users_items`,
`login_check_from_a_sender_that_is_not_sessiond`, `login_without_a_grant_when_a_password_is_set`,
`login_with_a_reveal_grant`, `login_with_a_grant_of_another_prover`,
`login_when_the_credential_is_damaged`, `password_in_log`; and the store's
(`tests/store_contract.rs`): `access_denied_is_not_an_empty_store`,
`unavailable_store_is_not_absence`, `device_key_not_regenerated_on_error`.

Not protected (say it where "sealed" is said): the session's door against whoever writes the disk
(he deletes both copies while no item is under seal 3 — or simply reads the seed); seal 3 holds
against him as far as the password is strong. An item stored after the last proof lies under seal 1
until the next one. Whoever holds `vault.prove` can make the user wait (up to an hour) by wrong
attempts. The derivation's working values on keystored's stack are the library's to wipe.

## Proof

Host: the codec, seal and open, every reject, the canary; the RFC 9106 Argon2id vector and one
derivation at the floor with its time; `USER_SET` (set, change, remove) cut after every single
write and started again. QEMU: `SELFTEST: vault item use ok`, `SELFTEST: vault use denied ok`, an
item across a second boot; part 2's lines above from a login with a password. Board: TASK-0249 P3
(the network is joined again before anyone logs in); the derivation's time at the floor
(`ms=` of `keystored: user password set`).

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
