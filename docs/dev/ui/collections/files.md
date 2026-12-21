<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# Files

Files UI is built on:

- `content://` URIs (stream handles),
- scoped grants (cross-subject access),
- background file operations with progress,
- trash/restore semantics.

## Query posture

Files is a canonical QuerySpec consumer for data-heavy app shells.

Recommended posture:

- folder listings, provider listings, search text, tags, sort/group modes, and curated views are represented as pure query
  state,
- Files builds QuerySpec in stores/composables,
- execution happens via `contentd.query(...)` or another owning service from effects only,
- command flows such as open, rename, delete, restore, share, and grant issuance remain explicit domain actions.

This split keeps the list/grid shell deterministic while avoiding “generic query API” creep into mutation flows.

This document also defines the “Finder-like” **display + preferences contract** for the Files app.

See also:

- The folder icon and its colours: `docs/dev/ui/foundations/visual/icon-guidelines.md` (§5)
- Icon sizes/strokes: `docs/dev/ui/foundations/visual/icons.md`

## View modes (Finder-like)

The Files app should support a small set of canonical view modes:

- **List view**: dense rows, optional thumbnail column, best for sorting/filtering.
- **Grid view**: larger thumbnails/icons, best for media and touch.
- **Columns view** (optional, later): hierarchical browsing with preview pane.

Constraints:

- Views must be **deterministic** for goldens/tests: stable ordering, stable column defaults, stable truncation rules.
- Touch targets must remain reasonable across phone/tablet/desktop (see `docs/dev/ui/foundations/layout/profiles.md`).

## Sorting, grouping, and display toggles

Expose Finder-like controls, but keep the underlying model deterministic:

- **Sort by**: name, kind (MIME), size, modified
- **Order**: ascending/descending
- **Grouping** (optional): kind/date
- **Show** toggles:
  - show hidden files
  - show file extensions
  - show preview pane / info pane
  - show path / breadcrumbs

Rules:

- Sorting must be stable (tie-break by deterministic key, e.g. URI/docId).
- “Kind” is derived from MIME/type resolution (no path-based heuristics).
- sort/group/filter presets may be app-specific, but should compile to the shared query contract rather than a parallel list
  implementation

## Tags / labels (Finder-style)

We want a Finder-like tagging system:

- **Color tags** (chips/badges) that are:
  - visible in list/grid,
  - filterable in the UI (facets),
  - and searchable (e.g. `tag:work`).

Tag colors must be chosen from the curated palette (no arbitrary RGB by default): `docs/dev/ui/foundations/visual/colors.md`.

Design constraints:

- Treat tags as **user metadata** (can be sensitive). Do not expose tags to arbitrary apps by default.
- Prefer a **metadata index** model that works across providers (not all providers support xattrs).

Recommended model (v1):

- Store tags in a per-user metadata store keyed by stable doc identity (URI/docId), with deterministic ordering.
- Optionally mirror to provider xattrs only when supported and policy allows (do not require xattrs).
- tag/facet filtering should remain query-shaped so large tagged collections can page and virtualize predictably.

## Preferences and per-folder settings

We should integrate “Finder settings” into Files:

- **Global defaults** (apply to new folders/views):
  - default view mode (list/grid)
  - default sort key/order
  - default visible columns (list view)
  - show extensions / show hidden
- **Per-folder overrides** (optional, later):
  - last used view mode for this folder
  - last used sort/group
  - per-folder column configuration

Persistence guidance:

- Treat view preferences as **small durable UI state**:
  - persist via `settingsd` and/or a small `.nxs` snapshot (see the project’s data-format rubric).
- Keep it bounded:
  - cap the number of per-folder overrides retained (LRU eviction).

## File-type icons (implemented — TASK-0294)

Per-type icons are live. The pipeline (contract: RFC-0073, SSOT: `resources/mimetypes/`):

- **SSOT** — `resources/mimetypes/mimetypes.toml` maps `extension → mime → icon stem` with a
  normative fallback chain (exact → derived-from-mime → `<class>-x-generic` → `application-octet-stream`;
  directories always `inode-directory`). Each stem is one SVG in `resources/mimetypes/<stem>.svg`.
- **Bake** — `userspace/ui/mime-icons` (`nexus-mime-icons`) rasterizes every stem through `nexus-svg`
  at file-row sizes into straight-alpha RGBA sprites and folds the full resolution chain in at build
  time, so the runtime is a pure lookup that always lands on a real stem. It shares the SSOT with the
  files service — one table, two consumers.
- **Resolve** — the app-host resolves each listing entry's name/kind to a stem (`entry_icon_stem`)
  and emits `icon = "mime:<stem>"` on the `FileEntry` record.
- **Render** — the DSL `Image { source: "mime:<token>", size }` primitive turns a `"mime:"` source
  into the baked sprite (`sprite_for_source`); the token may be a resolved stem, a mime type, or a
  bare extension. stash's `FileRow` binds the entry's `icon` field directly.

Proof marker: `stash: mime icons resolved (n=<count>)` (non-fallback icons in a real listing).

## Picture thumbnails (implemented — TASK-0369, RFC-0123)

A listing entry whose name is a PNG or JPEG file carries its own path in `picture` (`""` for every
other entry). stash's rows and tiles bind both fields to one node —
`Image { source: f.icon, file: f.picture, fit: "cover", size: 48 }` — so a picture shows its
thumbnail and every other file its type icon. The thumbnail is read by the file service, decoded
in the app's compute-broker worker at the lowest class and kept in the app's picture table while a
layout names it; the row is there at once and repaints when its pixels arrive.

The pseudo-path `"pictures:"` (beside `"recent:"`) lists the home's pictures alone — its root, its
folders and the folders inside those, the bin left out; at most 16 folders are read and 64 pictures
answered, each entry's `name` its file name and `picture` its path. The Images app's picker is
that listing.

## Icon customization for folders

Every folder is drawn in the folder colour the user picks in Settings (`ui.folder.color`: teal,
the live accent, violet, amber, rosé, graphite) — one artwork, two coloured planes, recoloured
live. Per-folder colours and emblems are not drawn yet. The contract:
`docs/dev/ui/foundations/visual/icon-guidelines.md` (§5).
