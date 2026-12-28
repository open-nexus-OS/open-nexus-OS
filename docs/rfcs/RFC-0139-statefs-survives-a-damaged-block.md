---
schema: 1
id: RFC-0139
title: "statefs survives a damaged block: a block costs at most what was written into it"
status: draft
owners: ["@runtime"]
created: 2026-12-27
subsystem: storage
tasks: [TASK-0134]
depends_on: [RFC-0018, RFC-0019]
links:
  - label: "Decision (architect, 2026-12-27)"
    target: build/agents/arch-statefs-damage-2026-12-27.md
  - label: Spec
    target: docs/storage/statefs.md
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# RFC-0139: statefs survives a damaged block

## Why

Replay stopped at the first record it could not read: one bad block inside the journal took every
record behind it, the single superblock in block 0 took the whole store, and a reader was told
"not found" for a key the disk had not been asked for or had lost. The device key and the saved
credentials live there.

## Scope

- **Owns:** the container (v3) around the record stream, the superblock pair, replay and repair
  behind damage, the transaction-id reservation, the migration of today's stores, the paged list
  op, the checkpoint op, the statuses `UNAVAILABLE` and `DAMAGED`, statefsd's lines.
- **Does not own:** the record framing (RFC-0018, unchanged byte for byte), the envelope and
  record encryption (`docs/storage/statefs.md`), named snapshots and read-only mounts (rest of
  TASK-0134), bad-block avoidance, a mirror of the appended tail, a loss record that outlives the
  boot.

## Contract (normative)

### Container v3

A device of `n` blocks of `bs` bytes (`64 <= bs <= 32768`, `n >= 4`). `R = (n - 2) / 2`.

| blocks | holds |
|---|---|
| `0` | superblock, near copy |
| `1 .. 1+R` | region A |
| `1+R .. 1+2R` | region B |
| `n-1` | superblock, far copy |

Every region block starts with a 20-byte header; the other `bs - 20` bytes are payload. The record
stream of a region is the concatenation of its block payloads; the records are RFC-0018 records.

```
"NXJ3" (4) | generation u32 LE | index u32 LE | first_rec u16 LE | reserved = 0 (2) | crc32c of the 16 bytes before (4)
```

- `index` = the block's position in its region. `first_rec` = the payload offset where the first
  record **starts** in this block, `0xFFFF` if none starts in it.
- One rule writes `first_rec` (`frame::first_rec_for`); a header is written only when the stream
  enters a block at payload offset 0. A write into the middle of a block reads the block, requires
  a valid header of the current generation, and keeps header and earlier payload.
- A block reads as **Live** (valid header, this generation, this index), **Foreign** (valid
  header, another generation or index), **Blank** (all zero) or **Bad** (anything else, or a read
  that fails twice while the device still answers a probe). A device that answers nothing is
  `IoError`, never damage.

### Superblock

`NXS2` version 2, 48 bytes at the start of block 0 and of block `n-1`:

```
"NXS2" (4) | ver = 2 (1) | active 0=A/1=B (1) | reserved = 0 (2) | generation u32 | entries u32 |
snapshot_bytes u32 | snapshot_crc u32 | txn_floor u64 | txn_limit u64 | sb_seq u32 | crc32c (4)
```

- The pair is written in one order, always: far copy, sync, near copy, sync. Compaction writes and
  syncs the whole snapshot first. The mount takes the valid copy with the higher
  `(generation, sb_seq)`; a copy whose region does not open with a block of its generation is not
  believed.
- `snapshot_bytes` / `entries` = the stream length and the key count of `CHECKPOINT` plus the
  snapshot's Puts (ascending key order). `snapshot_crc` = crc32c over those stream bytes **without
  each record's trailing 4 CRC bytes**: a CRC over whole records depends on their lengths only.

### Replay

One walker (`scan::RegionScanner`) serves replay, repair, fsck and `locate()`.

1. A record is applied only if every block it touches is Live and it starts where a block header
   says a record starts, or directly behind an applied record in the same block. A record crossing
   blocks must agree with every header it crosses. Nothing found by searching bytes is applied.
2. Zero bytes at a named start in a Live block = the end of the journal.
3. Behind a bad record or a non-Live block the walker reads headers only, forward to the next Live
   block that names a start: one **gap**. A Foreign block ends the journal at once. More than 16
   non-Live blocks in a row end it too (damage only if one of them was Bad). A Live block that
   names a start holding zeros ends the journal there, behind a gap.
4. A record cut at the head with nothing valid behind it is a **torn tail**: crash residue, not
   damage.
5. A gap in the snapshot (`pos < snapshot_bytes`) lost exactly the keys between its neighbours
   `(lo, hi)`. They are restored from the other region (generation `G-1`) only with proof: that
   region scans clean, and `CHECKPOINT{G, entries}` plus kept and restored keys, serialized by the
   function compaction uses, has the superblock's `snapshot_bytes`, `entries` and `snapshot_crc`.
   Otherwise nothing is inserted and `(lo, hi)` is a **lost interval** (at most 16; above that the
   whole key space counts as lost).
6. A gap among the appended records costs the records in it: an older value is given, a deleted
   key may be back. No interval can be named.

Refused (`Corrupted`, zero writes): both superblock copies invalid; the checkpoint contradicts the
superblock; a legacy v2 store whose superblock does not parse. Damage inside a region never
refuses a mount.

### Writing

- No append while the active region is damaged (`bad_blocks`, `gaps` or tail damage) or the layout
  is not v3: the first mutation rotates into the other region (one compaction). A torn tail alone
  does not rotate. Before the first append of a mount, and one block further each time the stream
  enters a block, the 17 blocks behind the head are kept free of Live blocks of this generation
  (zeroed and synced), so a later resync cannot reach stale records.
- Compaction targets the inactive region, generation `G+1`; the previous region stays intact and
  is the repair source until the next cycle. A failed cycle is retried after the journal grew by
  another `min_journal_bytes`.

### Transaction ids

Every id handed out is below `txn_limit`, which both superblock copies carry before the id is
used (`txn_reserve`, default 65536 ids per reservation). One allocator serves `TXN_BEGIN` and
sealed puts. Mount: clean or exactly repaired, and no torn tail → `max(txn_floor, highest id in
any scanned record + 1)`; otherwise `txn_limit`.

### Migration

A blank device is formatted (generation 1). A legacy store (v1: records from block 0; v2: one
20-byte superblock, two regions from block 1) is read by the old loop, read-only, and written as
container v3 at the first mount on a writable device: snapshot into the free region, far
superblock, sync, near superblock, sync. Nothing is written into the legacy extent before the far
copy is durable. A legacy store that does not fit stays read-only.

### Wire

| op | code | request | response |
|---|---|---|---|
| `LIST` | 4 | unchanged | list layout ++ `more u8` |
| `LIST_FROM` | 13 | `prefix_len u16 \| limit u16 \| after_len u16 \| prefix \| after` (exact length) | as op 4 |
| `CHECKPOINT` | 14 | empty | status |

- A list answer is at most `MAX_LIST_RESPONSE_BYTES = 4096` (the receive buffer of every client);
  `more = 1` when the bound or the limit cut it. `StatefsClient::list` pages with op 13.
- `CHECKPOINT` (needs `statefs.keystore` or `statefs.boot`) compacts now and answers `OK` after
  the readback: every key then lies in both regions. `BUSY` while a transaction is open.
- Ops 13 and 14 are decoded apart from the six ordinary ops (`LocalRequest`); the remote gateway
  does not offer them.

| status | code | meaning |
|---|---|---|
| `UNAVAILABLE` | 13 | the disk's store has not answered; absence cannot be said |
| `DAMAGED` | 14 | the key may be among what a damaged block lost |

A present value is always served. For a missing key:

| backing | enrolled prefix (`/state/keystore/`, `/state/boot/`, `/state/selftest/secure/`) | other keys |
|---|---|---|
| waiting for the disk | 13 (hits and `LIST` too) | 13 |
| memory for good | 13 | `NOT_FOUND` |
| disk | `NOT_FOUND`, or 14 inside a lost interval | `NOT_FOUND` |

The backing is read from the engine's device at every request. Lost intervals are kept for the
boot, across reopen and heal.

### Lines

Once per event, counts only, never a key:

- `statefsd: damage found (bad=<n> gaps=<n> lost=<bytes> repaired=<keys> exact=<0|1> sb=<ok|primary|secondary>)`
- `statefsd: damage healed (gen=<g>, entries=<m>)` · `statefsd: damage healed (superblock)` ·
  `statefsd: damage not healed (writes refused)`
- `statefsd: store migrated (v<1|2> -> v3, gen=<g>)` · `statefsd: store formatted (v3)` ·
  `statefsd: store not written (writes refused)`
- `statefsd: absence refused (not mounted)` · `statefsd: absence refused (damaged)` (once per boot)
- audit: `event=statefs.damage.v1 bad= gaps= lost= repaired= exact= sb= healed=`

## Invariants

| invariant | proof |
|---|---|
| only named record starts are applied | `tests/damage` (768 single-block cases: no value a key never had) |
| one valid superblock copy at every instant | `crash_injection.rs` (every write prefix of put, compaction, migration) |
| no append behind damage | `damage/journal.rs`, `test_reject_torn_tail_in_reused_region_is_not_damage` |
| no id twice | `damage/journal.rs` (tests 20, 35), unit tests of `append.rs` |
| restored keys are proven | `repair::tests::test_reject_restored_entries_without_matching_checksum` |
| absence is never guessed | `statefsd/tests/read_gate_contract.rs` (`test_reject_*`) |
| every size from the medium is bounded | the matrix runs with 0 panics; `frame`, `superblock`, `scan` unit tests |

## Failure model

- One damaged block: superblock copy → rewritten; snapshot → restored with proof or named as a
  lost interval; appended records → the records in it; inactive or unused → nothing.
- Both superblock copies invalid → `Corrupted`. Both unreadable → `IoError` (not told apart from a
  silent device).
- A heal that cannot write: reads are served, writes are refused, the line says so.
- A block that is both the snapshot's last and the head block cannot be proven: `exact=0`.

## Security

Whoever can write a block can roll one key back to an older value of the appended tail; that is
inside what the envelope section already names as not covered. A forged block is applied only if
it carries a valid header of the current generation at the right index, which the same attacker
can write: the container protects against damage, not against a writer of the medium. No line and
no audit record carries a key.

## Proof

```bash
cargo test -p statefs              # tests/damage: 768 of 768, 0 panics
cargo test -p statefsd             # read gate, lines, ops 13/14
cargo test -p fsck-statefs
cargo test -p nx --test image_damage_cli
```

QEMU lane `ci-os-statefs-damage`: boot, `nx image damage --statefs sb0 --statefs snapshot`, boot:
`statefsd: damage found (` with `exact=1` and `sb=primary`, `statefsd: damage healed (gen=`, the
cold-boot persist marker.

## Alternatives considered

- Skipping by record length and searching for the magic: applies record-shaped bytes inside values.
- A CRC over the whole block: one flipped byte takes every record of the block.
- A generation mixed into the record CRC: a silent fork of a frozen format.
- Near superblock copy first: a torn block 0 during a migration leaves neither layout.
- Restored keys without the snapshot checksum: unproven values under keys that hold credentials.
- 14 for every enrolled miss after any tail gap: one bad block locks out every reader for the boot
  with no knowledge behind it.
- A loss record that outlives the boot: turns one unrepaired block into a device reset.
- A list bound raised without a cursor: the cut stays silent.
