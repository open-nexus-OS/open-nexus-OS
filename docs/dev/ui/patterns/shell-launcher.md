<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# Shell / Launcher layout contract (design artifacts: launcher)

SSOT for how the shell home + launcher select their layout. The visual ground
truth is the design artifacts (launcher) (tokens = the literal numeric
contract; `OpenNexusLauncher.html` = the living reference).

## The one driving concept: mode ⟂ width

Two INDEPENDENT axes decide the whole layout:

1. **Desktop mode** — an explicit user toggle (Control Center → Tablet/
   Desktop), NOT width-derived. Wire: app-host `svc.settings.set
   ("ui.shell.mode")` → `OP_SURFACE_CONTROL(CONTROL_SHELL_PROFILE)` → windowd
   (presentation authority) applies + persists + pushes `OP_SURFACE_PROFILE`
   → the shell app-host REMOUNTS; `device.profile == "desktop"` selects the
   `ui/platform/desktop/` page overrides (taskbar shell, windowed launcher).
2. **Width** — only when NOT desktop, picks between the touch layouts via
   `device.sizeClass` (mobile-first): **compact** = phone (`w < 640`),
   **regular** = tablet portrait (`< 1024`), **wide** = landscape (`≥ 1024`).
   The app-host derives the class from the REAL surface width
   (`size_class_for`, app-host `main.rs`) and re-emits the scene when a
   resize crosses a breakpoint (`reemit_for_size_class` — a re-emit, never a
   remount: stores survive). Pages branch with `if device.sizeClass == …`.

## The four layouts (`userspace/apps/desktop-shell/ui/`)

- **Desktop** (`platform/desktop/pages/ShellPage.nx`): 56px full-width
  taskbar — bare launcher glyph left · app icons xs DIRECTLY on the bar +
  divider + mini player centre · bare nav right; top bar = time pill + bell +
  FOUR separate status pills; top-left icon field. Launcher = WINDOWED
  720×520 panel (`components/launcher/LauncherWindow.nx`) with "All apps" +
  search + grid + identity footer.
- **Wide touch** (`pages/ShellPage.nx`, wide arm): three floating glass
  elements — round launcher button left · dock pill (44px tiles + divider +
  mini player) centre · nav pill right.
- **Regular touch**: launcher button + dock pill centred side by side, bare
  nav row below.
- **Compact touch**: full-width dock row (apps spread evenly), bare nav row
  below (back · launcher glyph · home · overview); merged time+bell pill.

Launcher (touch) = fullscreen panel-glass overlay: greeting + date, search,
the paged grid filled from the top left (`components/launcher/LauncherPager.nx`); phone keeps
the single-column list override.

## App tiles

Tiles are UNIFORM glass (`.material(card)`) — apps differ only by their icon
glyph, never tile color. The glyph comes from the app manifest
(`icon = "<symbol>"`, a theme icon-set name from `resources/themes
[icons.symbols]`), flows bundlemgrd `OP_LIST_APPS`
(`id,label,icon` length-prefixed triples) → `svc.bundlemgr.enumerate`
records → `AppTile { label: app.label, icon: app.icon }`. Registry-driven —
never a hardcoded app list.

## Verification

Host: `layout_viewport.rs` probes pin all four families (wide dock bottom,
compact/regular mount+dock, desktop taskbar heights). On-device: tablet wide
+ desktop toggle + both launchers are boot-proven (2026-07-13); the compact
family is boot-proven at 600×800 (2026-07-14) via the display-info chain
below.

## Device display mode (how the shell learns its real resolution)

The guest follows the device's reported mode instead of assuming 1280×800:

1. **gpud probe** sends virtio-gpu `GET_DISPLAY_INFO`; `pmodes[0]` carries
   the device's preferred mode (QEMU `xres=`/`yres=`). Clamped to the fixed
   1280×800 resource budget → `backend.display_w/h`; scanout, present rects
   and damage clamps follow it.
2. **windowd** asks gpud `OP_GET_DISPLAY_MODE` (one bounded round-trip on
   the init-wired persistent windowd↔gpud slot pair, BEFORE the runtime is
   built) and constructs `DisplayServerRuntime::new_with_mode(w, h)`.
3. **Resource ⟂ visible**: the shared VMO layout (stride 5120, plane
   offsets, atlas) stays at the fixed 1280×800 maximum; only the VISIBLE
   sub-rect (scanout, viewport, dock/window sizes, damage clamps) follows
   the mode. `VisibleBootstrapMode::for_visible` welds the stride to the
   fixed pitch, so every VMO-addressing site is untouched.
4. The desktop surface then reports the real width to the DSL shell →
   `device.sizeClass` picks the dock family (mode ⟂ width, above).
5. **inputd** re-bases its pointer DISPLAY space on the same mode: it asks
   windowd `OP_GET_VISIBLE_MODE` (input-live-protocol op 5) from its server
   loop's idle arm (rate-limited retry until windowd serves), then
   `InputdService::set_display_space(w, h)` rebuilds the transform — so
   absolute (tablet/touch) coordinates land in the exact space windowd
   hit-tests in. Marker: `inputd: display mode WxH` (fold-immune).
6. The **wallpaper** maps aspect-correct via `build_cover_luts` (uniform
   cover scale + center-crop; at native aspect byte-identical to the plain
   scale LUT) — no stretching on narrow modes.

Wire traps this chain survived (documented for the next data-carrying op):
the virtio response DESCRIPTOR must advertise the full reply length (a
header-sized window silently truncates `pmodes` to zeros); an early
`new_for("gpud")` mint in windowd crossed slots — the fresh recv slot
received inputd's `OP_UPDATE_VISIBLE_STATE` pushes ("IN…" frames) meant for
windowd's SERVER, and gpud never saw the request — use the init-wired
persistent slot pair for early queries; boot markers on this path must be
fold-immune (`debug_write`) or the outcome is invisible in armed boots.

## Drop-down panels (v3, design artifacts: panels)

Six panels — **Control Center · Mitteilungen · Kalender · WLAN · Ton ·
Batterie** — opened exclusively by the top bar's pills. Both sides live in one
component each: `components/topbar/TopBar.nx` is the 36px bar (it used to be
written out inline in BOTH `ShellPage`s, which is how a trigger matrix drifts),
and `components/panels/PanelHost.nx` is the `.overlay()` layer plus the six-way
selection (it used to be a four-level nested `if/else`, also twice).

**Which panels exist is two independent axes**, exactly as the design states:
`device.profile == desktop` is the explicit Ansichtsmodus flag, and
`device.sizeClass` only matters when it is false. Desktop gets four separate
right-hand pills (WLAN · Ton · Batterie · Control Center); touch modes get ONE
combined status pill, because **there are no WLAN/Ton/Batterie panels there** —
their contents fold into the Control Center. `PanelHost` guards those three ids
on `device.profile`, so a panel id can never render something no pill can
reach.

Geometry (design §2): bar 36, pills 28 with `.hitSlop(8)` so the BAR is the
touch target; panels anchored `top: 44` via a leading `Stack{}.height(8)` and
`left/right: 12` via `.paddingX(12)` around a `Spacer` — `.overlay()` has no
anchor API, so anchoring is flex. Widths 328 · 330 · 288 · 300/300/300, radii
30 · 26 · 24 · 30. Entrance: Control Center `slideUp`, the other five
`slideDown` (a drop-down falls out of the bar; it does not rise into it).

One `PanelStore.panel: Str` selects the open panel and `SetPanel(p)` TOGGLES,
so only one is ever open; the layer's own handler is the outside-click closer
and every panel body consumes with `PanelNoop`.

**What is real and what is drawn.** Two controls reach a service: the
Ansichtsmodus tile writes `ui.shell.mode` and the Erscheinungsbild button
writes `ui.theme.mode`, both through `ControlStore`. Both read their current
value from `device.*` (`device.profile` / `device.theme`) and never mirror it
in a store — a re-mount resets stores, so a mirror would be wrong exactly when
it mattered. Two panels are fed by the host: the calendar's months (the month
before, today's and the month after, with today marked — `CalendarEvent`) and
the wired network (`NetEvent`), both host-raised events
([runtime.md](../../dsl/runtime.md)). Everything else (radios, devices, energy
profile, wireless networks, notifications, the calendar's appointments) is demo
state in `composables/{connectivity,sound,power,calendar,notifications}.store.nx`:
it changes visibly, calls no `svc.*`, and sets no marker.

Shared parts live in `components/panels/parts/` — `ToggleTile` (with
`TileSurface`, `TileCircle`, `TileSub`), `RadioRow`, `ConnRow`,
`ConnGroupLabel`, `ConnEmpty`, `PanelLink`, `Meter`, `CountBadge`,
`AppearanceButton`, `MuteButton`, `SectionTitle`, `SectionRow`, `GroupLabel`,
`HeaderIconButton`. The WLAN and Bluetooth lists
(`components/panels/connections/`) serve both the network panel and the
Control Center, whose WLAN and Bluetooth tiles are split: the circle switches
the radio, the body opens the list in the same panel (`CcDetail`). Every
panel's settings link opens Settings on its start page
(`svc.shell.activate("settings")`).

**Glass over surface content (the glass-reset contract).** On the virgl
buildup backend every glass region already gets destination-so-far GPU blur
(gpud's glass blur, `backend/glass_blur.rs` — the desktop's own base layer composites first in
the same present). What used to ghost through panels was SURFACE-side: the
CPU painter src-over'ed the translucent panel fill over the tiles baked in
the same band. Two painter rules fix it: (1) GLASS boxes RESET their rect to
the pure premultiplied tint (`fill_round_rect_row_replace`,
`nexus-scene-raster`) — content beneath glass belongs to the compositor's
backdrop blur, never to the surface pixels; (2) the GLYPH pass drops text
runs whose box lies under a LATER glass box (text paints after all fills and
would otherwise print over the reset). Panels ride the plain `panel`
material.

## Launcher, workspace and docks (design artifacts: launcher, TASK-0313)

The launcher is an **overlay, not a route** (`components/launcher/`): it rides
the same `PanelStore.panel` exclusivity as the drop-downs, so opening it
closes any panel and the desktop stays visible (and SHARP — the windowed menu
has no scrim; the invisible overlay backdrop is the outside-tap closer).
Two states, selected by `panel`:

- `"launcher"` — desktop: the **windowed** menu (720×520, r24, search +
  expand button, "ALLE APPS", vertically scrolling 4-column md grid, identity
  footer); touch: fullscreen.
- `"launcher-big"` — **fullscreen** (desktop expand + the touch default):
  scrim + panel glass, centred greeting/date, search, the paged xl grid.

**Paged grid (§11).** The fullscreen launcher's grid is ONE `List($state.apps)` with
`.cells(144, 154).rowGap(20).gap(12).scroll(paged)` (phone: `.cells(84, 112).rowGap(16)`): the
layout engine measures the box it is given and fits `max(2, ⌊W / 144⌋)` columns ×
`max(1, ⌊H / 154⌋)` rows a page — the board's 1920×1080 desktop is 8 × 3, 24 a page — and lays
the apps out page by page, the pages side by side, each page filled from its top-left corner
(five apps are one row at the top left; operator 2026-12-19, not centred). There are exactly as many pages as the apps fill, at
least one, never an empty one. The HOST runs the track (`probe/scroll/paged.rs` + the pure
`pager_math`: 1:1 drag, rubber band, 16 % / flick turn, wheel with cooldown, 500 ms glide), its
extent in whole pages, and fires `PageChange` whenever the pair (page, page count) changes —
a turn at once, a count a re-layout changed (the search filtered the list) on the loop's timer;
the store's `Paged` reads `device.pageIndex` / `pageCount`. `PagerRow` always shows the dots,
one per page, also for a single page. A dot tap goes the other way — `SetPage(k)` →
`svc.shell.scrollToPage` glides there, and the track is not told again (the store knows).

**The fullscreen sheet (§11, touch + desktop expand).** `LauncherFullscreen` is an
`.overlay(page)` layer: it fills the whole surface from the top of the screen to its bottom
wherever it is declared, BEHIND the top bar and the dock — they come later in box order (the
shell page holds a 36 px row for the bar and declares `TopBar` as its column's LAST child, lifted
with `.overlay()`, so the bar paints over the sheet in the surface too), and windowd draws the
bar strip after the shell's lifted regions — or, when the sheet lies in the base because its own
layer found no room, lets the sheet's region carry the bar — so the bar's pills stay over the
sheet and take presses. The on-screen keyboard is composed above all of it and takes the points
it covers: a field in the touch sheet types into the keys over it. Inside it a column: a bar
spacer (36) · the body (greeting, search, the
grid, the dots) padded per device (desktop 12·24·16, tablet 40·24·20, phone 32·20·16) · a dock
spacer the dock's own height (desktop 56, tablet regular/wide 122, phone 114). The touch dock's
bare nav row is `.lift(dock)`: its pixels are composed above the windows with the dock's glass,
so it stays over the sheet like the pill does.

**Reduce transparency.** The solid theme declares the same regions at the same levels as the
glass, with the plain material (`MATERIAL_PLAIN`) where glass is: windowd stacks them exactly
like glass — panels, dock and launcher over the windows — and composes them from their pixels
without a backdrop. Nothing about the order differs between the two themes.

**Grids are real now.** `.columns(n)` (and the `Grid` widget) lower to the
engine's `LayoutNode::Grid`: workspace touch = 6 columns, windowed launcher =
4, the fullscreen pager is measured (`.cells`, above). `.wrap(true)` was a silent no-op — the
engine never read `flex_wrap`, so every "grid" was one overflowing row.

**Tiles** are one family by named size (§2): `AppTile` md 56 (workspace,
windowed menu) · `DockTile` sm 48 · `TaskbarTile` xs 40 · `LauncherTile` xl 88
(fullscreen). Running state (§7) rides `app.running` from the RFC-0086 window
feed: a 4×4 dot under dock/workspace tiles, a 20×2 underline under taskbar
tiles ("the taskbar is a window list"). The marker slot keeps its height in
both states so a flip never shifts the label.

**Docks** are one component per family (`dock/Taskbar` desktop 56 · `DockWide`
landscape three floating elements · `DockRegular` · `DockCompact`), and pages
are thin compositions of them.

Known deltas vs the design (deliberate): island bars are static and the
island does not expand on hover (media service pending; a hover-driven size
change is not an expressible motion token), desktop icon field is a single
top-left column (column-WRAP pending engine support; today's registry fits),
and the pager shows at most six dots (`PagerRow`'s slots; the 4-and-more apps a
page holds make a seventh page rare).

Panel-specific deltas, all platform limits rather than choices: **no exit
animation** (`.transition` is enter-only), **sliders render but do not drag**
(the `Change` trigger carries no payload, so a drag has no value to deliver —
mute still moves the volume fill, because that goes through a `Tap`), and
padding/gap sit on the 4px spacing grid where the design uses 9/10/11/13/15
(fixed sizes and radii ARE exact; `.rounded` takes raw px for that reason).
