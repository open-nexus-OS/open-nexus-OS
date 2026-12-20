---
schema: 1
id: RFC-0133
title: "Many files at once: the file manager's batch operations, a trash that remembers where things came from, a press held selects"
status: draft
owners: ["@ui", "@runtime"]
created: 2026-12-20
subsystem: app-platform
tasks: []
depends_on: [RFC-0073, RFC-0084, RFC-0095]
links:
  - label: "Decision (architect, 2026-12-20)"
    target: build/agents/arch-stash-settings-search-2026-12-20.md
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# RFC-0133: Many files at once — batch operations, a trash that remembers, a press held selects

## Why

The design artifacts draw the file manager (Stash) with a multi-selection, an action bar that
acts on all of it, a paste bar that carries a move or a copy across folders, a delete that goes
to the trash with "Rückgängig", and a restore that puts an entry back where it came from. Today
the DSL `files` service takes one path per call, a DSL effect cannot loop, the DSL has no list
membership, `LongPress` is a registered trigger nothing fires, and a restore always lands in the
home root. The search fields of Stash and Settings filter the list that is open (a list-filter
mode; a global search is not part of this contract). This RFC is the contract those need.

## Scope

- **Owns:** the DSL list operations `contains`, `without`, `mru`, `matches`; the trigger
  `LongPress` and the device field `pressCtrl`; the `files` methods `trash`, `restore`, `purge`,
  `copyInto`, `moveInto`, `summary`, the trailing `kind` argument of `files.list`/`files.count`,
  the records `FileBatch` and `FileSummary`, the field `FileEntry.path`; the trash's origin
  record and the one vfsd op that reads it back, `OP_READ_TEXT`; their bounds, markers and
  reject set.
- **Does not own:** the rest of the vfsd/nxfsd wire (unchanged — every method is a loop over the
  existing `OP_STAT`, `OP_RENAME`, `OP_COPY`, `OP_REMOVE`, `OP_MKDIR`, `OP_CREATE`,
  `OP_WRITE_TEXT` in app-host; the handle ops `OP_OPEN`/`OP_READ` serve packages only, which is
  why the record needs `OP_READ_TEXT`); a global or recursive search; rename, compress, favourites, share, recursive folder
  copy (drawn disabled in the app, or failing as an item); a range selection with Shift.

## Contract (normative)

### DSL list operations

Expression position, two operands, no lambdas (`ui_ir.capnp` `ListOpKind`):

| Op | Ordinal | Result |
|---|---|---|
| `contains(list, x)` | 8 (declared) | `Bool`: an element equals `x` |
| `without(list, x)` | 12 | the list without every element equal to `x` |
| `mru(list, text)` | 13 | `text` trimmed and cut to 48 characters first, then the list without the entries equal to it (ASCII case and surrounding blanks ignored); a blank `text` returns the list unchanged |
| `matches(text, query)` | 14 | `Bool`: `query` (trimmed) is a substring of `text`, ASCII case folded; an empty query matches |

`matches` is the platform's one fold: app-host's file-name filter calls the same function.
Operands of the wrong type degrade the way `take`/`skip` do for lists and are `TypeMismatch`
otherwise.

### A press held: `LongPress` and `pressCtrl`

- A press whose point resolves a `LongPress` handler holds its `Tap` and arms a deadline of
  480 ms. The press ends as **exactly one** of: `LongPress` on that box when the deadline fires
  with the button down and the pointer within the slop (the release then fires nothing); `Tap`
  at the release, dispatched at the press point, when the release comes first within the slop;
  a drag (`DragStart`, RFC-0095) once the pointer passes the slop; nothing on a leave.
- A node with no `LongPress` in its chain keeps its `Tap` at the press, unchanged.
- `device.pressCtrl` (Int 0|1) is 1 for the dispatch of the `Tap` or `LongPress` of a press
  whose pointer facts carry the Ctrl modifier, 0 otherwise.

### Batch file operations

All methods take the full paths of the entries (`FileEntry.path`, the entry's directory joined
with its name) and answer:

```
FileBatch   { done: Int, failed: Int, paths: List<Str> }   // paths: where the done ones are now
FileSummary { count: Int, name: Str, kind: Str, sizeText: Str, date: Str, oldest: Str }
```

| Method | Effect |
|---|---|
| `files.trash(paths)` | each entry renamed into `/Papierkorb` under the name rule, its origin record written first |
| `files.restore(paths)` | each trashed entry renamed back to its origin under the name rule, its record removed; a missing or refused record restores to the home root and counts as done |
| `files.purge(paths)` | each trashed entry and its record removed |
| `files.copyInto(paths, dir)` | each file copied into `dir` under the name rule; a directory fails as an item |
| `files.moveInto(paths, dir)` | each entry renamed into `dir` under the name rule; into itself or a descendant fails as an item |
| `files.summary(paths)` | reads only: `count` (entries found; a miss is skipped), `name` (the one entry's, `""` for several), `kind` (the kind all share, `""` when mixed), `sizeText` (the files' total), `date` / `oldest` (newest / oldest); an empty list answers zeros without a request; no marker (it runs on every selection change) |
| `files.list(…, kind)`, `files.count(…, kind)` | trailing class filter: `""` (all) · `dir` · `image` · `video` · `doc` · `audio` (the mime SSOT's `FileClass`); a class admits files only; an unknown kind admits nothing |

- **Bounds:** at most `BATCH_MAX = 64` paths (const-asserted equal to the listing's page size);
  above it the first 64 are processed and the rest count as failed. A path over the file
  surface's path bound fails as an item.
- **Failure model:** an item that is denied, missing or cannot be named counts in `failed` and
  the batch goes on; the method answers `Ok(FileBatch)`. `Err` means only an unreachable service
  or malformed arguments.
- **Name rule:** a taken name gets " Kopie" before the extension, then a number ("a.txt" →
  "a Kopie.txt" → "a Kopie 2.txt" …; a folder or a dot-file takes it at the end), at most 8
  rounds; then the item fails. A candidate is free only when a reply of the same run says so
  (a stat answering not-found) — nothing is ever overwritten. Moving an entry into the folder it
  is in is a no-op counted done.
- **Replay:** an effect is re-run against its recorded replies; the k-th request of a run is a
  function of the arguments and the replies 0..k only, so no request is issued twice.
- **Completions in the app:** an app takes the record apart in its effect
  (`Ok(b) => dispatch(Trashed(b.done, b.failed, b.paths))`), so its events carry plain values and
  the app smoke test drives every reducer arm with neutral payloads.

### The trash's origin record

`/Papierkorb/.origin/<name in the trash>`: line 1 the origin directory, line 2 the original
name, each newline-terminated; a reader takes two lines and ignores a tail. A trash batch makes
`/Papierkorb` and `.origin` when the home lacks them (nxfsd's first run seeds the trash; a home
the image builder formatted, or one whose trash the user removed, has none). It is written with
`OP_WRITE_TEXT` and read back with the one vfsd op this RFC adds:

- **`OP_READ_TEXT` (17)** — a small home file whole: payload the path (≤ `MAX_PATH_LEN`), answer
  `CODE_OK` (u16 LE) followed by at most `MAX_INLINE_TEXT` bytes from offset 0, or a status
  reply. vfsd forwards it as nxfs `OP_READ` with the path. Always answered: a malformed or `pkg:`
  path gets `Invalid` (the handle-shaped `OP_READ` of packages could not carry a home path, and an
  unknown op is not answered at all). No new authority — a sender that reaches vfsd's home can
  already read a home file whole (`OP_LOAD`); this reads a small one without a memory object.
  Codec `nexus_vfs_types::fileops::decode_read_text_reply` (`test_reject_read_text_reply_malformed`). A record read back is
**untrusted**: it is bounded first (the path bound), then accepted only when absolute, without a
`..` segment or a control byte, and not inside the trash — otherwise the entry restores to the
home root. vfsd remains the authority on what the caller may rename.

### Markers

`apphost: dsl svc files.<method> ok (done=N failed=M)` once per batch — numbers only, never a
name or a path.

## Security

- The record is the only new data read back from disk; its reject set is
  `test_reject_origin_relative`, `test_reject_origin_dotdot`, `test_reject_origin_oversize`,
  `test_reject_origin_control_byte`, `test_reject_origin_inside_trash`.
- `test_reject_move_into_self_or_descendant`, `test_reject_batch_over_max_counts_the_rest_failed`.
- No new authority: every request is one vfsd already answers for this sender
  (`sender_service_id`, RFC-0073's FILES permission and filemanager role); `OP_READ_TEXT` reads
  what `OP_LOAD` already reads, home only. A record read back through the batch is refused, not
  followed, when tampered with (`test_reject_a_tampered_record_restores_to_the_home_root`).
- Search text and recent searches are user data: the app's own statefs record only, never a log
  line. The kit's search state is `FindStore` (`findOpen`, `findQuery`, `findRecent @persist`) —
  `find`, not `search`, because store fields and events are program-wide and the desktop shell
  has its own `SearchStore`.

## Proof

Host: the DSL builtins in `nexus-dsl-runtime`/`nexus-dsl-core`, the name rule, the record codec,
the reject set and the press end as a pure function in `app-host`, a batch of three asking each
request once across re-runs. QEMU: the batch markers in the visible lanes. Board: long press,
Ctrl+click, delete with undo, restore to the origin.
