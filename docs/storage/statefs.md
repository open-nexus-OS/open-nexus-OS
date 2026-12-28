---
schema: 1
title: StateFS
role: spec
subsystem: storage
sources: [userspace/statefs, source/services/statefsd, tools/fsck-statefs]
contracts: [RFC-0018, RFC-0019, RFC-0072, RFC-0139, ADR-0023, ADR-0043]
verified: 2026-12-28
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# StateFS

> **Purpose** — the `/state` service-state KV store: its wire surface, the normative v2 formats (authenticity envelope, 2PC journal, record encryption) that no RFC covers, and how the container of RFC-0139 is built and read.
> **Owns** — `userspace/statefs/`, `source/services/statefsd/`, `tools/fsck-statefs/`
> **Contracts** — [RFC-0018](../rfcs/RFC-0018-statefs-journal-format-v1.md) (v1 record framing, frozen), [RFC-0019](../rfcs/RFC-0019-ipc-request-reply-correlation-v1.md) (nonce-correlated v2 frames), [RFC-0072](../rfcs/RFC-0072-vfs-v2-writable-providers-readdir-stable-errors.md) (quota amendment), [RFC-0139](../rfcs/RFC-0139-statefs-survives-a-damaged-block.md) (container v3, damage, statuses 13/14), [ADR-0023](../adr/0023-statefs-persistence-architecture.md), [ADR-0043](../adr/0043-user-data-in-dedicated-cow-fs-statefs-stays-service-kv.md) (statefs stays a KV)
> **Invariants** — Opcodes and status codes are appended, never renumbered. Every v2 record rides the unchanged v1 framing. No file, path or large-value semantics here — user files go to nxfs.
> **Read next** — [quotas.md](quotas.md), [README.md](README.md), [nxfs.md](nxfs.md)

## What it is

Small values, few writers, replayed fully into RAM at start. Engine: `userspace/statefs/src/lib.rs`
(`JournalEngine`). Service: `source/services/statefsd/` (`os_lite.rs` — policy gate, backend,
audit). Client: `statefs::client::StatefsClient`.

Backend: statefsd opens on a `MemBlockDevice` to reach `ready`, then upgrades to the GPT `state`
partition served by `blkd` (`RemoteBlockDevice`, `route_os.rs`) while still pristine. The upgrade
window is a host-tested state machine (`upgrade_window.rs`); a degrade to RAM-only is announced
once and is fatal in proof profiles. What a reader is told about a missing key depends on that
backing (§Damage, the read gate).

## Known consumers

| consumer | keys | path |
|---|---|---|
| keystored | `/state/keystore/*` (incl. `device.signing`) | `statefs::writer` Integrity envelopes; boot-critical |
| bootctld | `/state/boot/bootctl.v1` | sole owner (ADR-0055); `updated` reaches it only through bootctld |
| settingsd | `/state/settingsd/prefs` | `statefs::client::StatefsClient` |
| logd | `/state/logd/evidence/*` | evidence spill ring |
| execd | `/state/crash/*` | crash artifacts, `statefs.crash` |
| metricsd | `/state/observability/metricsd/*` | WAL + rollups |
| init | `/state/init/restarts/*` | restart counters |
| apps (`restorable = true`) | `/state/app/@self/*` | SDK route `svc.state` from app-host; `@self` is rewritten to the sender's kernel identity (`app_key.rs`) |
| memd | `/state/memd/journal` | what memory pressure ended, the newest sixteen |
| imed | `/state/ime/<lang>/personal` | what the input method learned |
| dsoftbusd | remote `/state` gateway | RFC-0030 |

## Limits

- `MAX_KEY_LEN = 255`, keys rooted at `/state/`, canonical (`.`/`..` rejected).
- `MAX_VALUE_SIZE = 64 KiB` in the engine, but one IPC frame carries at most
  `IPC_PAYLOAD_MAX` (8 KiB): a plain put is ≤ `MAX_INLINE_VALUE_BYTES` (frame − 64). Larger values
  go through a transaction in ≤ 8 KiB chunks.
- Replay is bounded: `MAX_REPLAY_RECORDS = 100_000` per scan.
- A region holds `(n − 2) / 2` blocks of `block_size − 20` stream bytes: about 15 KiB on the
  64-block RAM store, about 31 MiB on the 64 MiB `state` partition.
- One list answer is ≤ `MAX_LIST_RESPONSE_BYTES` (4096, every client's receive buffer); longer
  lists are paged (op 13).

## Wire surface

Wire v1 plus nonce-correlated v2 framing (RFC-0019) for shared reply inboxes; every op exists in
both. SSOT: `userspace/statefs/src/protocol.rs`, `protocol/list.rs`, `protocol/txn.rs`.

| op | code | notes |
|---|---|---|
| Put / Get / Delete | 1 / 2 / 3 | |
| List | 4 | prefix + limit (≤ 256); the answer ends in one byte `more` (1 = cut by the limit or the byte bound) |
| Sync / Reopen | 5 / 6 | Reopen = soft-reboot replay |
| TxnBegin / TxnPut / TxnCommit / TxnAbort | 7 / 8 / 9 / 10 | §Journal v2 |
| FsckCheck / FsckRepair | 11 / 12 | online fsck; both `STATUS_BUSY` while a txn is open |
| ListFrom | 13 | `prefix_len u16 \| limit u16 \| after_len u16 \| prefix \| after`: the keys behind `after`; answer as op 4. `StatefsClient::list` pages with it |
| Checkpoint | 14 | no payload; compacts now, `OK` after the readback = every key lies in both regions. `BUSY` while a txn is open, `UNAVAILABLE` off the disk |

Ops 13 and 14 are decoded apart (`protocol::LocalRequest`, `decode_local_request_with_nonce`):
the remote `/state` gateway decodes the six ordinary ops only and does not offer them.

Statuses: `OK 0`, `NOT_FOUND 1`, `ACCESS_DENIED 2`, `VALUE_TOO_LARGE 3`, `KEY_TOO_LONG 4`,
`INVALID_KEY 5`, `MALFORMED 6`, `IO_ERROR 7`, `UNSUPPORTED 8`, `INTEGRITY_VIOLATION 9`,
`ROLLBACK_DETECTED 10`, `11` (= `TXN_LIMIT` on `TxnBegin`, `BUSY` on the fsck ops and on
`Checkpoint`), `QUOTA_EXCEEDED 12` ([quotas.md](quotas.md)), `UNAVAILABLE 13` (the disk's store has
not answered: absence cannot be said), `DAMAGED 14` (the key may be among what a damaged block
lost). The client maps them to `StatefsError::{Unavailable, Damaged}`, never to `NotFound`.

### Policy (per-key capability table)

Checked against the kernel `sender_service_id` via policyd, deny-by-default, denials audited:

| key prefix | mutating ops need |
|---|---|
| `/state/keystore/` | `statefs.keystore` |
| `/state/boot/` | `statefs.boot` (reads too) |
| `/state/crash/` | `statefs.crash` |
| `/state/statefsd/` (admin keys) | `statefs.admin` |
| `/state/app/<own identity>/` | the `svc.state` route itself |
| anything else | `statefs.write` (reads: `statefs.read`) |

`TxnBegin/Commit/Abort` carry no key and mirror `Sync`/`Reopen`; every `TxnPut` key passes the
same table (`txn.rs::required_txn_put_cap`). `FsckCheck` needs `statefs.read`, `FsckRepair`
`statefs.admin`, `ListFrom` what `List` needs, `Checkpoint` `statefs.keystore` or `statefs.boot`.

## v1 record framing (RFC-0018)

```
Magic "NXSF" (4) | OpCode (1) | KeyLen (u16 LE) | ValueLen (u32 LE) | Key | Value | CRC32C (4)
```

v1 ops: `Put 0x01`, `Delete 0x02`, `Checkpoint 0x03`. Replay applies Put/Delete into a `BTreeMap`.
The records are unchanged; where they lie on the device and what replay does behind one it cannot
read is §Container v3.

## §Authenticity envelope (normative)

Value-internal (journal bytes untouched): `{ver, alg, seq, hmac?, meta{subject, purpose, ts}}`.
Byte layout and caps: module header of `userspace/statefs/src/envelope.rs` (byte-level SSOT).

- Per-prefix class (`statefsd::hardening`): **Authenticated** (MAC mandatory) =
  `/state/selftest/secure/`; **Integrity** floor (seq, `alg = none`) = `/state/keystore/`,
  `/state/boot/`. Boot-critical prefixes carry no MAC: their authenticity comes from the boot
  chain (bootstrap chicken-and-egg).
- Replay tracks the max-seen `seq` per key. A stale `seq` → `ROLLBACK_DETECTED (10)`. A failed MAC,
  downgrade or missing envelope under an Authenticated prefix → `INTEGRITY_VIOLATION (9)`.
- Writers use `statefs::writer`: read-modify-write, `seq = last_seen + 1`, first write `seq = 1`.
  Legacy raw bytes classify as `Legacy` and are accepted with an audit line
  (`statefsd: envelope migration accept path=…`).
- **MAC key:** ikm = the deterministic Ed25519 device-key signature over the label
  `"statefs.envelope.v1"`; HKDF-SHA256(salt = info = label) → 32 bytes. statefsd computes it from
  the stored `/state/keystore/device.signing` record (before keygen, authenticated puts fail
  closed). Writers get the same ikm from keystored `OP_DEVICE_SIGN`; signing exactly that label
  needs only `crypto.derive.statefs` (`statefs::derive::device_sign_allowed`), any other payload
  needs `crypto.sign`. Every holder of that capability derives the one envelope key.
- Write budget: 250 ms per put (`WRITE_BUDGET_NS`), overruns audited.
- Not covered: rollback of the whole journal to before every tracked seq (needs an out-of-band
  anchor).

## §Journal v2 — 2PC (normative)

Engine SSOT: `userspace/statefs/src/journal_v2.rs` (records, replay, txn API),
`userspace/statefs/src/compact.rs` (compaction). v1 records replay byte-identically.

### Records (a shape violation makes the record a gap, §Container v3)

| record | op | KeyLen | Value |
|---|---|---|---|
| `PREPARE{txn_id}` | `0x10` | 0 | `txn_id u64 LE` |
| `PAYLOAD{txn_id, key, chunk}` | `0x11` | 1..=255 (target key) | `txn_id u64 LE ++ chunk` (≤ 8192 B) |
| `COMMIT{txn_id}` | `0x12` | 0 | `txn_id u64 LE` |
| `ABORT{txn_id}` | `0x13` | 0 | `txn_id u64 LE` |
| `SYNC{}` | `0x14` | 0 | empty — durability barrier (`SyncBarrier` in code, distinct from wire op 5) |
| `CHECKPOINT{gen, entries}` | `0x03` | 0 | `gen u32 LE ++ entries u32 LE` — written only by compaction |

### Replay (committed-only)

- `PAYLOAD` chunks for one key concatenate in journal order (≤ 64 KiB assembled).
- `COMMIT` applies the txn atomically. Prepared-without-commit is discarded wholesale. Ids are
  never reused (§Container v3, transaction ids).
- `DELETE` stays a non-transactional v1 record.
- `CHECKPOINT` is the first record of a region; one found behind it is ignored and counted.
- Anomalies never panic (journal bytes are untrusted):
  - unknown-txn `COMMIT`/`PAYLOAD`/`ABORT` → ignored, counted (`replay_orphans`);
  - cap violation inside a txn → txn poisoned, replay continues;
  - bad CRC, unknown opcode, wrong shape, oversized chunk → the record is a gap: replay goes on at
    the next record start a block header names; every txn open at the gap is dropped (one of its
    chunks may have been in it).
- Bounds: `MAX_TXN_CHUNK` 8 KiB, `MAX_OPEN_TXNS` 8, `MAX_TXN_KEYS` 32, `MAX_TXN_BYTES` 128 KiB,
  `MAX_TXN_TOTAL_BYTES` 256 KiB.

### Wire ops

| op | request | response |
|---|---|---|
| `TXN_BEGIN 7` | empty | status ++ `txn_id u64 LE` (0 unless OK) |
| `TXN_PUT 8` | `txn_id u64 ++ key_len u16 ++ chunk_len u32 ++ key ++ chunk` | status |
| `TXN_COMMIT 9` | `txn_id u64` | status |
| `TXN_ABORT 10` | `txn_id u64` | status |

Errors: open-txn cap at `TXN_BEGIN` → `TXN_LIMIT (11)` (retry later, not a device failure);
unknown id → `NOT_FOUND`; chunk/key/byte caps or > 64 KiB assembled → `VALUE_TOO_LARGE`; append
failure → `IO_ERROR`; bad frame → `MALFORMED`. Service glue: `source/services/statefsd/src/txn.rs`
(host-tested) + `txn_os.rs`.

Envelopes are verified at `TXN_PUT` time, so a forged or stale value never reaches the journal.
Consequences: an Authenticated value arrives as one complete chunk; a verified-then-aborted txn
burns its seq.

## §Container v3 (RFC-0139)

The normative text is [RFC-0139](../rfcs/RFC-0139-statefs-survives-a-damaged-block.md); this is
where it lives in the code.

| part | file |
|---|---|
| block header `NXJ3`, geometry, the one rule for `first_rec` | `frame.rs` |
| superblock `NXS2` version 2, the pair write (far, sync, near, sync) | `superblock.rs` |
| the one walker over a region (replay, repair, fsck, `locate()`) | `scan.rs` |
| mount, `MountReport`, lost intervals, the id rule | `mount.rs` |
| restore from the previous generation, with proof | `repair.rs` |
| framed append, rotation before a write, the scrub window, the id allocator | `append.rs` |
| the legacy layouts, read-only | `legacy.rs` |

### Layout

Block 0 and block `n−1` carry the superblock; between them lie the regions A and B of
`(n − 2) / 2` blocks each. Every region block has a 20-byte header (generation, index, where the
first record starts in it); its other bytes are stream. The stream holds the RFC-0018 records.

### Replay

- A record is applied only where a block header of the active generation names a record start, or
  directly behind an applied record in the same block. Bytes are never searched.
- A block that cannot be read, or a record that fails its CRC, costs the records in it: replay
  goes on at the next named start (a **gap**). A block of another generation ends the journal; so
  do zeros at a named start, and more than 16 unusable blocks in a row.
- A record cut at the head with nothing valid behind it is a torn tail: crash residue.
- A gap inside the snapshot is restored from the other region (the previous generation) when the
  result reproduces the superblock's `snapshot_bytes`, `entries` and `snapshot_crc`; otherwise the
  key range between its neighbours is a lost interval (§Damage).
- Reopen cost is proportional to the live journal, not lifetime writes.

### Compaction

- A cycle writes `CHECKPOINT{gen+1, n}` + one v1 `Put` per live key (key order) into the
  **inactive** region and syncs; then the superblock pair: far copy, sync, near copy, sync. The
  region left behind stays intact: it is the second copy of every key of the snapshot until the
  next cycle.
- Trigger: journal bytes ≥ `min_journal_bytes` AND ≥ `live_bytes × ratio` (defaults 8 KiB / 2×),
  never while a txn is open. Work per cycle is O(live entries), capped by `max_entries_per_cycle`.
  A cycle that failed is tried again after the journal grew by another `min_journal_bytes`.
- A store with a damaged region, and a legacy store, is rewritten into the other region before it
  takes a write (`heal_now`, and the first mutation).
- statefsd runs `maybe_compact` after each request when no txn is open. It emits
  `statefsd: compaction done (gen=<n>, entries=<m>)` only after `verify_last_compaction` — a
  bounded readback of both superblock copies, checkpoint and snapshot bytes against what the cycle
  serialized (no engine reopen: that would hold a second state in memory). Failure: `statefsd: compaction verify failed`, no done marker. `Checkpoint` (op 14) is
  the same cycle on request.

### Transaction ids

Both superblock copies carry `txn_limit` before any id below it is used (65536 per reservation,
`CompactionConfig::txn_reserve`). One allocator (`alloc_txn_id`) serves `TxnBegin` and sealed
puts. After a clean or exactly repaired mount the next id is above every id a scanned record
carries; after anything else, a torn tail included, it is `txn_limit`.

### Legacy stores

v1 (records from block 0) and v2 (one 20-byte `NXS2` version 1 superblock, regions from block 1)
are read by the old loop and written as container v3 at the first mount: snapshot into the free
region, far superblock, sync, near superblock, sync. Until the far copy is durable the legacy
store is whole. A blank device is formatted as generation 1.

### fsck

Core `userspace/statefs/src/fsck.rs` + `fsck_v3.rs` (no_std + alloc; the walker's second
consumer); CLI `tools/fsck-statefs` — `fsck-statefs [--repair] [--dry-run] <journal-image>` (512 B
blocks); online via ops 11/12 (the 34-byte report is unchanged, its layout byte has the value 3).

- Checks: both superblock copies, checkpoint ↔ superblock (gen + entries), block headers,
  framing/CRC, txn completeness; finds orphaned txns (PREPARE/PAYLOAD without COMMIT/ABORT) and
  prints `damage: bad= gaps= lost= repaired= exact= sb=` when the mount found any.
- Exit codes: **0** clean, **1** orphans, a legacy layout or damage (with `--repair`: healed),
  **2** unrecoverable.
- Repair: an orphan on a sound v3 store gets one `ABORT` at the head; a damaged region or a legacy
  layout is rewritten into the other region; a bad superblock copy is rewritten. It counts only if
  the store re-validates clean.
- Unrecoverable = both superblock copies invalid, the checkpoint contradicting the superblock, or
  a legacy v2 store without its superblock (report carries byte offset + stable reason). Damage
  inside a region is never unrecoverable. A torn tail is reported (`tail_dirty`), not a failure.

## §Damage

What one damaged block costs:

| where | cost | what the next start says |
|---|---|---|
| a superblock copy | nothing; the copy is rewritten | `damage found (… sb=primary\|secondary)`, `damage healed (superblock)` |
| a block of the snapshot | nothing when the previous generation proves the keys (`exact=1`); otherwise the keys of one key range | `damage found`, `damage healed (gen=, entries=)` |
| a block of the appended records | the records in it: an older value, a deleted key back | `damage found (… exact=0 …)`, `damage healed (gen=, entries=)` |
| the head block, nothing valid behind | the record being written (torn tail) | nothing |
| the inactive region, unused blocks | nothing | nothing |

The read gate (`statefsd/src/read_gate.rs`, host-tested; glue `read_os.rs`). A value that is there
is always served. For a missing key:

| backing | `/state/keystore/`, `/state/boot/`, `/state/selftest/secure/` | other keys |
|---|---|---|
| waiting for the disk | `UNAVAILABLE` (every `Get`, hit or miss, and `List`) | `UNAVAILABLE` |
| memory for good (no disk) | `UNAVAILABLE` | `NOT_FOUND` |
| disk | `NOT_FOUND`; `DAMAGED` inside a lost interval | `NOT_FOUND` |

The backing is read from the engine's device at each request. Lost intervals are merged at every
mount and kept until the next boot (the heal removes them from the medium, not from the answer).

Lines, each once per event, counts only (`statefsd/src/after_mount.rs`, run after the upgrade to
the disk, after `Reopen` and after an fsck re-open):

- `statefsd: damage found (bad=<n> gaps=<n> lost=<bytes> repaired=<keys> exact=<0|1> sb=<ok|primary|secondary>)`
- `statefsd: damage healed (gen=<g>, entries=<m>)` · `statefsd: damage healed (superblock)` ·
  `statefsd: damage not healed (writes refused)` (reads are served)
- `statefsd: store migrated (v<1|2> -> v3, gen=<g>)` · `statefsd: store formatted (v3)` ·
  `statefsd: store not written (writes refused)` (a legacy or blank store that could not be
  written as v3)
- `statefsd: absence refused (not mounted)` · `statefsd: absence refused (damaged)` — the first
  read answered 13 and the first answered 14 of a boot
- audit record `event=statefs.damage.v1 bad= gaps= lost= repaired= exact= sb= healed=`

Proof image: `nx image damage --image <img> --part state --statefs <sb0|sb1|snapshot|tail>`
overwrites the block `statefs::locate()` names with a fixed pattern.

## §Record encryption (normative)

Opt-in per-prefix AEAD (XChaCha20-Poly1305) of values under non-boot-critical prefixes. Threat
model: the block device at rest. The wire carries plaintext; keys and paths stay plaintext. No
sealed key storage exists: an attacker with the device seed derives the keys.

- **Sealed value `NXR1` v1** (36-byte overhead):
  `magic(4) | ver(1) | class(1) | reserved(2) | txn_id u64 LE | chunk_idx u32 LE | ciphertext | tag(16)`.
  Sealed at write, kept sealed in memory and through compaction; `get` opens on demand,
  `INTEGRITY_VIOLATION (9)` on tamper or splice.
- **Nonce (24 B, deterministic):** `salt(12) || txn_id LE(8) || chunk_idx LE(4)`. Plain puts take
  an id from the one allocator, below the limit both superblock copies carry (§Container v3,
  transaction ids): an id is not used twice even when the record that carried it was lost, so
  nonces never repeat. Enrolled values in a txn are single-chunk.
- **AAD:** the sealed header + the full key path.
- **Keys:** per class, HKDF-SHA256 over the device-key signature of
  `statefs.record.v1.<class>` (label = salt = info). Only statefsd derives them, locally.
- **Enrolled:** `enc_svc::ENCRYPTED_PREFIXES` = `/state/app/` → class `app`. `/state/keystore/`,
  `/state/boot/`, `/state/statefsd/` cannot be enrolled.
- **Enablement (default off):** admin record `/state/statefsd/enc.v1`
  (`NXEM v1: magic | ver | salt(12) | crc32c`, zero salt rejected), writable only with
  `statefs.admin`. The salt is fixed for the store's life. statefsd enables after a seal → open →
  tamper-reject self-check. Disabling only stops sealing new writes. Tampering with the meta record
  at rest is out of scope.
- **Markers:** `statefsd: encryption off` · `statefsd: encryption on (xchacha20poly1305)` ·
  `statefsd: encryption unavailable (keys)` · `statefsd: enc self-check failed` ·
  `statefsd: enc meta invalid` · `SELFTEST: statefs enc roundtrip ok`.
- **fsck:** counts sealed values (`enc_records`); with `--enc-key-hex/--enc-class/--enc-salt-hex`
  AEAD-verifies them (`enc_failures`, exit ≥ 1), report-only.
- Not here: key rotation, path encryption, `/data` encryption (RFC-0071 Phase 4).

## Durability proof

The launcher rewrites `build/nexus.img` on every boot unless `NEXUS_KEEP_BLK=1`, so plain persist
markers prove soft-reboot replay only. Cold boot is a double boot:

```bash
just test-os                                                 # boot 1: SELFTEST: statefs cold-boot seeded
NEXUS_KEEP_BLK=1 REQUIRE_STATEFS_COLD_BOOT=1 just test-os    # boot 2: SELFTEST: statefs cold-boot persist ok REQUIRED
```

`just ci-os-statefs-damage` overwrites the first superblock copy and a snapshot block between the two
(`nx image damage`): the second boot must say `damage found (… exact=1 sb=primary)` and `damage healed
(gen=`, and still hold the seeded value. In every other lane a damage line, `store not written`, and
"not mounted" after the disk came are red.

With `REQUIRE_STATEFS_COLD_BOOT=1` a `seeded` verdict on boot 2 fails the run.

## Proof

- Host: `cargo test -p statefs` (`userspace/statefs/tests/damage`: every block of a 256-block store damaged three
  ways, 768 mounts), `cargo test -p statefsd`, `cargo test -p fsck-statefs`,
  `cargo test -p nx --test image_damage_cli`.
- QEMU: `statefsd: journal v2 mounted (2PC)`, `statefsd: compaction done (gen=`, the statefs
  markers in `source/apps/selftest-client/proof-manifest/markers/bringup.toml`; guards in
  `scripts/qemu-test.sh`.
