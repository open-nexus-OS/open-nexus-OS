<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# App icons, the folder and symbolic icons — the asset contract

What an app ships as icon artwork, how its layers are named, how the system draws it in the
four icon styles, and how the build proves it. The copy source for every icon is the design
artifacts' icon set; this page is the contract the repo enforces (`userspace/ui/app-icons`,
`userspace/ui/mime-icons`, RFC-0056 amendment 2026-12-20). The symbols of the UI (buttons,
menus, rows) are a different set: `icons.md`.

## 1. Three files per app

Every app bundle ships all three in `assets/`; the manifest names the first
(`icon_svg = "assets/icon.svg"`) and the other two are found beside it. A missing one fails the
build.

| File | Grid | Drawn where |
|---|---|---|
| `icon.svg` (master) | `viewBox="0 0 1024 1024"` | 34–88 px: launcher 88, workspace 56, dock 48, taskbar and notification card 40, the Settings preview 34 |
| `icon.micro.svg` | `viewBox="0 0 24 24"` | 24 px and below: the window chip (top left of a window) at 22 |
| `icon.symbolic.svg` | `viewBox="0 0 24 24"` | the notification top bar, where an app with a notification shows up (checked now, drawn once notifications land) |

## 2. Layer names

- `<g data-layer="background">` — optional. The tile: a `rect` at full size, `rx="230"` on the
  master and `rx="5.4"` on the micro, filled by a two-stop vertical gradient; on the master only,
  the rim — a `rect` inset 1.5 with `fill="none"`, stroked in ink at `.12`, width 3.
- `<g data-layer="symbol">` — required, exactly one: everything that is not the tile.
- No other `data-layer` value exists. `data-customizable="folder-color"` may stand on a
  free-standing symbol as metadata; the system does not recolour app icons by it.
- The root `viewBox` is exactly the grid above, origin `0 0` (the renderer ignores an origin).

## 3. Families

The family is read from the file, never declared.

- **Rams** — the tile runs `#DCD8CE → #C9C4B8`, the rim is `#1C1B19` at `.12`, and the symbol paints
  with three colours only: ink `#1C1B19`, accent `#0E7C7B` and ground `#DCD8CE`, each at any
  opacity, flat (no gradients in the symbol). A cut-out is a shape in the ground colour, never a
  mask or a clip path. Every style recolours these roles.
- **Free-standing** — no background layer: the symbol stands on the surface and looks the same in
  every style (the file manager's folder icon).
- **Any other background** (a gradient tile family) is refused by the build until its first app
  arrives; that app brings its style rules with it.

## 4. The four icon styles

The user picks the style in Settings › Personalisierung › Erscheinungsbild (`ui.icon.style`);
every app icon in the system takes it, tinted with the live accent `t`. `mix(c p%, d)` is the
CSS `color-mix` in sRGB, `oklab(...)` the same in Oklab.

| Style | Tile | Rim | Ink | Accent | Ground |
|---|---|---|---|---|---|
| Standard (`default`) | `#DCD8CE → #C9C4B8` | `#1C1B19` at `.12` | `#1C1B19` | `#0E7C7B` | `#DCD8CE` |
| Getönt (`tinted`) | `mix(t 84%, white) → t` | `mix(t 12%, black)` at `.12` | `mix(t 12%, black)` | `mix(t 12%, white)` | `t` |
| Glas (`clear`) | white `.38 → .06` under the tinted tile at `.46` | white at `.65` | `mix(t 12%, black)` | `mix(t 12%, white)` | a hole |
| Dunkel (`dark`) | `mix(t 13%, #2E3040) → mix(t 8%, #121319)` | white at `.14` | `oklab(t 6%, #F4F1EA)` | `oklab(t 78%, white)` | a hole |

The micro has no rim. A Rams icon's colours change per style; a free-standing one does not.

## 5. The folder

One artwork for every folder — the file manager's rows and tiles and the Settings "Ordnerfarbe"
tiles: `resources/mimetypes/inode-directory.svg`, `viewBox="0 0 920 700"`, two paths: the back
plate with its tab (`#7AF8D8`) and the front plate (`#14B8A6`). No other paint is allowed.

The user picks the colour in Settings (`ui.folder.color`); every folder in the system takes it.

| Key | Name | Back | Front |
|---|---|---|---|
| `teal` | Teal (the default) | `#7AF8D8` | `#14B8A6` |
| `accent` | Akzent | the live accent at half alpha | the live accent |
| `violet` | Violett | `#C4B0FD` | `#8B5CF6` |
| `amber` | Amber | `#FCD68A` | `#F59E0B` |
| `rose` | Rosé | `#F9A8D0` | `#EC4899` |
| `graphite` | Graphit | `#A8B3C4` | `#64748B` |

The table lives in `nexus-theme-tokens::FOLDER_COLORS` (append-only: a position is a wire index).
The one recolour path is `nexus-mime-icons::folder_look`; every view draws a folder as
`Image { source: "mime:inode-directory" }` (`folder:` names one colour for a preview).

## 6. Generation and the gate

The build bakes every app at every drawn size (master 88, 56, 48, 40, 34; micro 22) and the folder
at its boxes (48 × 48 and 28 × 28 for the file manager, 44 × 34 for Settings, fitted by aspect and
centred). A Rams icon is baked as **planes**, one coverage plane per colour role: the tile and the
rim each as their own coverage, the symbol's ink, accent and ground as their visible weights in
one render (each role painted in its own basis colour). The folder is two planes, back and front.
A free-standing icon is a plain sprite. At paint time a style gives each plane a colour and the
painter lays the composed pixel over the canvas once (`ShapeKind::Planes`); no style is stored.

The build (`userspace/ui/app-icons/build/gate.rs`, `userspace/ui/mime-icons/build/bake.rs`) fails,
naming the file and the rule, on:

- a missing variant;
- a `viewBox` other than the grid of its file, an origin included;
- a missing or second symbol layer, an unknown `data-layer`, a second background layer;
- a background that is not the Rams tile and rim (a micro with a rim, a master without one);
- a Rams symbol paint outside ink, accent and ground, a gradient in the symbol;
- a folder paint outside its back and front pair;
- a symbolic file with a layer, a fixed colour, or without `currentColor`;
- the **self-check**: the Standard look composed from the planes must match the renderer's direct
  output within 2 levels per channel at every pixel inside the tile (within 10 on the tile's
  anti-aliased edge, where the rim and the tile each cover part of a pixel), for every icon and
  size and for the folder at every box.

To add an app icon: copy the three files from the design artifacts' icon set into the bundle's
`assets/`, set `icon_svg = "assets/icon.svg"` in the manifest and build; the build names whatever
does not hold.

## 7. Symbolic icons

24 × 24 grid, strokes 1.5 wide, painted only with `currentColor` (the system colours it), no
layers, no fixed colour.
