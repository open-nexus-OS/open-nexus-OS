---
schema: 1
id: TASK-0134
title: "A damaged block of the disk costs at most what was written into it"
status: done
owner: ["@runtime"]
created: 2025-12-25
updated: 2026-12-28
subsystem: storage
kind: service
novelty: variant
estimate: 2
started: 2026-12-27
done: 2026-12-28
active_days: 2
dates_source: recorded
variance_note: "2 active days as estimated: the design was decided before the first line, the damage lane found no surprise"
goal:
  metric: "what one damaged block of /state costs"
  baseline: "every record behind it; a damaged first block = an empty store (read in the code, 2026-12-27)"
  target: "the records inside that block, 0 of the snapshot"
  instrument: "the 768-case host test, the damage lane"
  result: "768 of 768 damaged mounts keep every record outside the block, 0 of the snapshot lost; the damage lane heals without a loss; board: four starts, 0 damage found"
consumer: TASK-0107
links:
  - label: Vision
    target: docs/architecture/vision.md
  - label: Playbook
    target: CLAUDE.md
  - label: "StateFS v1 (KV substrate)"
    target: tasks/TASK-0009-persistence-v1-virtio-blk-statefs.md
  - label: "StateFS v2a (2PC+compaction+fsck)"
    target: tasks/TASK-0026-statefs-v2a-2pc-compaction-fsck.md
  - label: "Write-path hardening"
    target: tasks/TASK-0025-statefs-write-path-hardening-integrity-atomic-budgets-audit.md
  - label: "Storage error contract"
    target: tasks/TASK-0132-storage-errors-vfs-semantic-contract.md
  - label: "User-data snapshots (authoritative)"
    target: docs/rfcs/RFC-0071-nxfs-user-data-filesystem-contract.md
phases:
  - id: P1
    story: "my device loses one block of its disk: after the next start my settings, keys and saved networks are there, and the system says once what it found (RFC-0139)"
    state: done
    gate: "host: 256 blocks x 3 kinds of damage = 768 mounts, 0 panics, 0 values a key never had, the full state wherever the block is a superblock, in the snapshot or unused; QEMU: a lane that damages the disk between two starts; board: the store migrates once, the saved network joins without typing, the second start finds nothing"
    started: 2026-12-27
    done: 2026-12-28
    evidence: build/logs/board--2026-12-28T21-50-13
    note: "board: four starts, the saved network joined without typing, nothing found; no migration seen there, because writing an image makes the store new (host-tested)"
---

Recut 2026-12-27 (operator): the store that holds the settings, the keys and the saved networks
must survive a damaged block before a login password lives in it.

## What is decided

- The journal's blocks carry their generation and where a record starts, so a replay goes on behind
  a damaged block and never takes bytes inside a value for a record.
- The superblock exists twice; the snapshot is repaired from the previous generation with proof; no
  transaction id is used twice.
- A store that has not answered, or may have lost a key, says so. "Not found" is the disk's word.
- Today's stores migrate at their first start.

The contract is RFC-0139, the format is `docs/storage/statefs.md`.

## Not doing here

- Named snapshots and read-only mounts of `/state` (this task's old scope): nobody asks for them;
  user data has them from nxfs (RFC-0071).
- Mirroring what was written since the last compaction, avoiding a block that fails for good.
