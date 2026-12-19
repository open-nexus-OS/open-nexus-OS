<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# Icons

This document defines the **default icon contract** for Open Nexus OS UI,
including the **symbol registry** — the list of names developers can use
today (see [Symbol names](#symbol-names)).

See also: `docs/dev/ui/foundations/visual/icon-guidelines.md`.

## Default icon set

- **Lucide** (ISC License)
  - Style: outline/line icons
  - Constraint: keep the set visually consistent by using a **small number of canonical sizes and stroke widths**.

## Canonical sizes & stroke widths

Treat these as **tokens** (do not pick random per-icon values):

- **Icon size**: 16 / 20 / 24 (default) / 32
- **Stroke width**:
  - 16 → 1.5
  - 20 → 1.75
  - 24 → 2.0 (default)
  - 32 → 2.0

Rationale: this keeps icons “line-sharp” but **not too thin**, and avoids visual drift across the UI.

## Rendering rules (determinism + crispness)

- Use the canonical **24×24 viewBox** for source assets where possible.
- Prefer rendering at **integer pixel sizes** and snapping translation/placement to whole pixels.
- Do not mix outline and filled variants in the same surface unless explicitly designed (filled icons should be a deliberate, separate style choice).
- If an icon needs optical adjustment, fix it at the asset/token level (not as one-off per usage).

## How icons are wired (theme-linked import)

The maintained vendor SVGs live in **`resources/icons/lucide/icons/`** (our
own curated repo — licence-clean, updated deliberately). They are linked into
the build through the **theme**, not hard-coded:

- `resources/themes/base.nxtheme.toml` `[icons] path = "resources/icons/lucide/icons"`
  points at the SVG directory.
- `[icons.symbols]` maps **our SwiftUI-style symbol vocabulary** to file
  stems, e.g. `"magnifyingglass" = "search"`.
- `userspace/ui/widgets/icon/build.rs` reads the theme, imports **exactly the
  mapped symbols** (path flattening → polylines, plus the set's own stroke
  width), and generates the `LucideSymbol` enum, `LUCIDE_*` constants and
  `lucide_symbol_named(name)`.
- The painter strokes them as they were drawn: round caps, round joins, the
  set's stroke width scaled to the icon size, anti-aliased (`ShapeKind::Stroke`,
  `nexus-scene-raster` `shapes.rs` — the distance to the nearest segment, so a
  join is painted once). The former import cut every segment into its own
  filled quad and the fill sampled one point per pixel: at 17 px the 1.4 px
  stroke turned into stair steps with gaps (TASK-0251 P2a step 3).
- A `<rect rx/ry>` keeps its rounded corners (quarter arcs), so `square`,
  `sidebar.left/right` and the window's maximise glyph match the design.
- The design artifacts set a few strokes per icon (the window controls 2.5, a
  chevron 2.2 or 2.4, a chip's × 3): `Icon::lucide(sym).stroke_tenths(25)` —
  tenths of the 24-unit viewbox; the set's own width is `20`.
- The design's raw-path glyphs that have no file (a list row's check, the
  reorder handle) are `Icon::polylines(&[…])` — polylines in the normalized
  `0..1000` viewbox (`c * 1000 / 24`), stroked like the set.
- `with_ink(node, color)` is `currentColor`: a container re-inks the glyph (or
  text) it holds — a destructive row's leading icon turns `danger`, a selected
  sidebar item's icon `onAccent`, a resting tab's icon the label at 62 %.

Only names in `[icons.symbols]` exist at runtime — the other ~3400 Lucide
files are not baked (binary size stays flat).

## Using icons

In the `.nx` DSL, pass the symbol name to `Icon`:

```nx
Icon { symbol: "magnifyingglass" }
Icon { symbol: "chevron.left" }
```

In Rust widget code, use the generated constants / lookup:

```rust
use nexus_widget_icon::{LUCIDE_HOUSE, lucide_symbol_named};

let home = LUCIDE_HOUSE;                       // compile-time
let dyn_ = lucide_symbol_named("gearshape");   // runtime by name (Option)
```

## Symbol names

The registry as authored in `[icons.symbols]` (SSOT:
`resources/themes/base.nxtheme.toml` — regenerate this table when adding):

| Symbol name | Lucide file | Typical use |
|---|---|---|
| `airplane` | `plane` | flight mode toggle |
| `archivebox` | `archive` | compress / archive |
| `arrow.clockwise` | `refresh-cw` | refresh / reload |
| `arrow.counterclockwise` | `rotate-ccw` | undo / revert |
| `arrow.down` | `arrow-down` | sort / move down |
| `arrow.down.circle` | `download` | downloads |
| `arrow.left` | `arrow-left` | back navigation |
| `arrow.right` | `arrow-right` | forward navigation |
| `arrow.up` | `arrow-up` | sort / move up |
| `arrow.up.arrow.down` | `arrow-up-down` | sort direction |
| `arrow.uturn.backward` | `undo-2` | restore from trash |
| `backward.end` | `skip-back` | media: previous |
| `battery.0` | `battery` | battery, outline |
| `battery.75` | `battery-full` | status battery |
| `bell` | `bell` | notifications |
| `bell.and.waves.left.and.right` | `bell-ring` | an urgent notification |
| `bluetooth` | `bluetooth` | BT toggle |
| `calculator` | `calculator` | calculator app |
| `calendar` | `calendar` | dates (created / modified) |
| `capslock` | `arrow-big-up-dash` | the keyboard's caps lock |
| `car` | `car` | a car audio device |
| `cast` | `cast` | screen casting |
| `checkmark` | `check` | confirmation, checkbox |
| `chevron.down` | `chevron-down` | expanders, dropdowns |
| `chevron.left` | `chevron-left` | back / previous |
| `chevron.left.forwardslash.chevron.right` | `code` | a build / code job |
| `chevron.right` | `chevron-right` | disclosure, next |
| `chevron.up` | `chevron-up` | collapse |
| `columns.2` | `columns-2` | split window mode |
| `delete.left` | `delete` | the keyboard's backspace |
| `desktopcomputer` | `monitor` | desktop shell mode |
| `doc` | `file` | generic file |
| `doc.on.doc` | `copy` | copy |
| `doc.text` | `file-text` | documents folder |
| `ellipsis` | `ellipsis` | overflow menu (action bar) |
| `ellipsis.vertical` | `ellipsis-vertical` | overflow menu (window toolbar) |
| `eye` | `eye` | view / visibility menu |
| `film` | `video` | videos folder |
| `flashlight` | `flashlight` | flashlight toggle |
| `folder` | `folder` | folders, file type |
| `folder.badge.plus` | `folder-plus` | new folder |
| `forward.end` | `skip-forward` | media: next |
| `gearshape` | `settings` | settings |
| `headphones` | `headphones` | headphones, a headset |
| `hifispeaker` | `speaker` | a speaker device |
| `house` | `house` | home (nav pill) |
| `icloud.and.arrow.up` | `cloud-upload` | an upload / backup job |
| `info.circle` | `info` | help / about |
| `internaldrive` | `hard-drive` | storage device |
| `ipad` | `tablet` | tablet shell mode |
| `laptopcomputer` | `laptop` | the desktop view mode |
| `lifepreserver` | `life-buoy` | help and support |
| `list.bullet` | `list` | list view mode |
| `lock` | `lock` | lock / privacy / id |
| `magnifyingglass` | `search` | search |
| `maximize` | `maximize` | fullscreen window mode |
| `megaphone` | `megaphone` | channels, announcements |
| `menu` | `menu` | overflow / hamburger |
| `message` | `message-circle` | chat |
| `minimize` | `minimize` | minimise window |
| `minus` | `minus` | decrement / minimise |
| `moon` | `moon` | dark mode |
| `move` | `move` | move file |
| `music.note` | `music` | audio folder |
| `paintpalette` | `palette` | theme / accent |
| `paperclip` | `paperclip` | attach a file |
| `paperplane` | `send` | send message |
| `pause` | `pause` | pause media |
| `pencil` | `pencil` | edit |
| `person` | `user` | account / avatar fallback |
| `phone` | `phone` | call activity |
| `phone.down` | `phone-off` | end / decline a call |
| `photo` | `image` | pictures folder |
| `pin` | `pin` | pin a clip, keep on top |
| `play` | `play` | play media |
| `plus` | `plus` | increment / add / new |
| `power` | `power` | power / shutdown |
| `return` | `corner-down-left` | the keyboard's return (compact) |
| `shift` | `arrow-big-up` | the keyboard's shift |
| `shippingbox` | `box` | size (bytes) |
| `sidebar.left` | `panel-left` | toggle left sidebar |
| `sidebar.right` | `panel-right` | toggle right sidebar |
| `speaker` | `volume` | volume slider (no waves) |
| `speaker.wave` | `volume-2` | sound |
| `square` | `square` | freeform window mode / zoom |
| `square.and.arrow.up` | `share-2` | share |
| `square.grid` | `layout-grid` | launcher / app grid |
| `square.grid.2x2` | `grid-2x2` | tile view mode |
| `square.grid.3x3` | `grid-3x3` | grid view mode |
| `square.pencil` | `square-pen` | modified / rename |
| `star` | `star` | favourite / recent |
| `sun.max` | `sun` | light mode / brightness |
| `sun.min` | `sun-dim` | the dim end of a brightness slider |
| `trash` | `trash` | delete (destructive) |
| `wallet` | `wallet` | payments, the wallet |
| `watch` | `watch` | a watch (Bluetooth device) |
| `wifi` | `wifi` | Wi-Fi toggle |
| `wifi.1` | `wifi-low` | a weak network |
| `wifi.2` | `wifi-high` | a network of medium strength |
| `xmark` | `x` | close / clear |


## Adding a new symbol

1. Check the SVG exists in `resources/icons/lucide/icons/<stem>.svg`.
2. Add one line to `[icons.symbols]` in `resources/themes/base.nxtheme.toml`:
   `"<our.name>" = "<lucide-stem>"` — pick the SwiftUI-style name if one
   exists (developer familiarity), otherwise a short semantic name.
3. Rebuild — the icon build regenerates the enum/constants; the name is
   immediately usable from `Icon { symbol: … }` and `lucide_symbol_named`.
4. Add the row to the table above.

**Why a missing entry is not obvious.** A symbol name travels as a `Str` prop,
so nothing in the compiler ever sees it: an unmapped name type-checks, lowers,
mounts, lays out, and then paints the honest grey placeholder box
(`dsl/runtime/src/registry/widgets.rs`). Four symbols shipped that way before
`tests/dsl_apps_conformance/tests/icon_symbols.rs` closed the hole — that test
scans every shipped `.nx` file and names the file, line and symbol. If you add a
component prop that forwards a symbol, add it to that test's `SYMBOL_PROPS`.
