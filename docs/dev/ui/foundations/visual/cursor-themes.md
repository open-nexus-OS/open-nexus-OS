<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# Cursor Themes

Cursor themes are part of visual foundations, not input-routing authority.
`windowd` keeps hit-test/focus/click authority; cursor theme policy only controls
visual pointer assets, variant mapping, and size selection.

## Goals

- deterministic cursor theme resolution across profiles and modes,
- high-visibility defaults for accessibility and high-contrast operation,
- HiDPI-safe sizing with bounded fallback behavior.

## Upstream candidate: Mocu

Current cursor theme (via git submodule):

- upstream: [sevmeyer/mocu-xcursor](https://github.com/sevmeyer/mocu-xcursor)
- variants: White, Black
- sizes: 24, 36, 48, 60, 72, 96
- HiDPI: ✅ (native multi-size SVG source)
- license: [CC0](https://creativecommons.org/publicdomain/zero/1.0) (Public Domain)

Notes:

- SVG sources with placeholder colours (`$0a0b0c/shadow`, `$1a1b1c/stroke`, `$fafbfc/fill`)
- Hotspot specified via `<circle id="hot">` in each SVG
- inspired by DMZ and cz-Viator cursor themes
- CC0 = Apache-2.0 compatible, no attribution required, commercial use unrestricted

## Mode Mapping Policy

Recommended default mapping:

- `light` mode -> `Mocu-Black`
- `dark` mode -> `Mocu-White`
- `black` mode (high-contrast) -> `Mocu-Black` (required default)

Rationale:

- preserve cursor edge contrast against both light and dark surfaces,
- keep one deterministic high-contrast default for accessibility mode.

Implemented (TASK-0353 P8): `windowd` renders every shape it uses — the arrow, the text beam,
the four resize arrows, the closed hand and the wait ring — once per variant at build time
(`source/services/windowd/build_support/cursors.rs`), with the fill, stroke and shadow colours
read from the theme's own `src/themes.txt` (`Mocu-White-Right`, `Mocu-Black-Right`). Every shape —
the arrow included — is drawn from its upstream path the way the theme's SVGs draw it: the
shadow (the outline moved one unit down-right at a tenth of its opacity), the outline (stroke 2,
round joins) and the body, the 24-unit canvas at the 32 px `normal` size; the arrow's hotspot is
upstream's `hot` point, the tip. The active
set follows the theme (`src/cursor_assets.rs`: light → black, dark → white); a theme switch pushes
the set into gpud's shape cache again and selects the current shape anew
(`windowd: cursor theme (mode= set=)`). Screenshots carry the same sprite.

Which shape shows is the compositor's decision. Over a window's body the app says what it means
(`OP_SURFACE_CURSOR_HINT`, semantic ids, unknown ones rejected): `text` over a text field —
a field that takes typed text, never any other control with a change handler — and `grabbing`
while it moves something under the held press (a picture inside its box, a slider's thumb).
The closed hand holds wherever the pointer goes for as long as that press is held and gives way
to the shape under the pointer at the release; everything else is the arrow.

## HiDPI Size Policy

Use deterministic logical tiers:

- `dpiClass=low` -> `24`
- `dpiClass=normal` -> `32`
- `dpiClass=high` -> `48`

If exact size is unavailable:

- choose nearest available size,
- prefer larger on ties,
- do not silently switch theme family.

## Runtime Resolution Contract

Resolution order (highest wins):

1. product/deployment override
2. profile override
3. global theme default

App-level overrides are disallowed by default and require explicit policy.

## Example Theme Snippet (Illustrative)

```toml
[cursor]
theme_family = "mocu"

[cursor.mode]
light = "Mocu-Black"
dark = "Mocu-White"
black = "Mocu-Black"

[cursor.size_by_dpi]
low = 24
normal = 32
high = 48

[cursor.fallback]
strategy = "nearest-available"
prefer_larger = true
```

## Accessibility Requirements

- `black` mode must always route through the high-contrast cursor mapping.
- Cursor visibility must stay legible over:
  - bright surfaces,
  - dark surfaces,
  - translucent/material overlays.
- HiDPI sizes must remain crisp at 2.0x+ display scaling.

## Validation Checklist

- verify all mode mappings resolve deterministically (`light`, `dark`, `black`),
- verify visibility on mixed-contrast UI surfaces,
- verify cursor crispness at low/normal/high dpi classes,
- verify fallback path with a missing exact size,
- verify no marker-only claims: visual checks must match routed pointer behavior evidence.
