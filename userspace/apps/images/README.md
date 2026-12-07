# images — DSL app

The picture viewer, built on the window kit and the design artifacts' Images window: a picture of
the home fitted into the window or zoomed, a floating zoom bar, the picture's facts in the
properties pane, and an open dialog over the home's pictures. The app links no decoder: the
picture is an `Image { file }` node — read by the file service, decoded in a compute-broker worker
of this app's own beside the frame, in tiles when zoomed in (RFC-0123).

## Routes

One page, one route: `/` → `ImagesPage` (`ui/pages/ImagesPage.nx`).

## Stores and events

One `Event` binds to one `Store`; a change that crosses domains is an `@effect` that dispatches the
other domain's event.

| Store (`ui/composables/`) | State | Events | Crosses via effect |
|---|---|---|---|
| `WindowStore` (window-kit's composable, compiled in with the chrome) | open menu, pane flags | the kit's `Win*` events | — |
| `LibraryStore` (`library.store.nx`) | the home's pictures, loading, error | `LoadLibrary` (root), `Reload`, `PicturesLoaded`, `PicturesFailed` | — |
| `PictureStore` (`picture.store.nx`) | the shown file (path, name, size text), the picture's own size, refused | `Show`, `Loaded`, `Refused` | `Show` → `DialogClose`, `ZoomFit`; `Loaded` → `ZoomRefit` |
| `ZoomStore` (`zoom.store.nx`) | the slider's position, the exact zoom and where it rests the slider, 1:1 in force, the picture's 1:1 | `ZoomIn`, `ZoomOut`, `ZoomFit`, `ZoomActual`, `ZoomRefit`, `ZoomRest` | every zoom → `WinMenu("")`, `ZoomRest` |
| `DialogStore` (`dialogs.store.nx`) | the open dialog (`"open"` at start, `"about"`, `""`) | `OpenPicker`, `OpenAbout`, `DialogClose`, `ModalClose` | `OpenPicker` → `WinMenu("")`, `Reload` |

A zoom is a percent of the fitted size (100 = fitted; the picture's 1:1 is `device.pictureActual`,
read in `ZoomRefit`). The slider is a two-way bind — it writes `zoomPos` and no reducer hears of it —
while the buttons name exact values a slider position cannot hold (125 %, a 1:1 of 833 %). So the
zoom in force is `exact` while the slider rests where a button put it (`zoomPos == exactPos`), else
the slider's own `25 + zoomPos * 375 / 100`; `StageScope` and `ZoomBarScope` evaluate that rule and
hand the number down. 1:1 follows the window: the image's `on Change` re-reads the picture's 1:1.

The image node's triggers feed the stores: `on Load -> Loaded` (the picture's size), `on Change ->
ZoomRefit`, `on Error -> Refused`.

## Services

`svc.files.list("pictures:", …)` — the file service's picture aggregate (the home's root, its
folders and the folders inside those; PNG and JPEG by name; each entry's `picture` is its path).
The `FILES` capability is ceiling-gated to the `filemanager` bundle type, which is why the manifest
declares it. Reading and decoding a picture is the platform's (`Image { file }`), not a call here.

## Window

`Window { style: plain, mode: freeform, resizable: true, width: 900, height: 580, minWidth: 420,
minHeight: 360 }` — the design's floating glass window; this page draws its own chrome
(`WinTopBar`).

## Structure

```
ui/pages/ImagesPage.nx          top bar + the kit's window body + the dialogs
ui/components/viewer/           ViewerPane, ViewerTitle, ViewerActions, StageScope, PictureStage, StageNote
ui/components/zoom/             ZoomBarScope, ZoomBar, ZoomStepFace
ui/components/info/             InfoPane, InfoFacts
ui/components/menu/             ImagesMenu, FileMenu, ViewMenu
ui/components/dialogs/          OpenDialog, OpenTile, OpenTileBody, OpenNote, AboutDialog
ui/composables/*.store.nx       the four stores above
i18n/de.json, en.json (+ ja, ko, zh)
assets/icon.svg (+ micro, symbolic)
```

## Tests

In `tests/dsl_apps_conformance/tests/`: `images.rs` (the picker as the start, a tile's tap showing
its picture, the facts `Load` brings, exact zoom steps, 1:1 following a resize, the slider beside the
buttons, a refused file) and `apps_compile.rs` (compiles and mounts). The manifest's caps are pinned
in `tools/nxb-pack/tests/repo_bundles.rs`. Run them with
`cargo test -p dsl_apps_conformance --test images`.

## Known limits

Against the design: a double click on the picture does not toggle fit and 1:1 (the DSL has no
double-tap trigger), the wheel does not pan, and the fitted picture carries no rounded corners or
shadow of its own (the image's box is the stage, not the picture's rectangle). The picker lists at most 64 pictures from at most 16
folders, two levels deep. A picture opens from this app's picker only — no other app hands it a file
yet. The warning glyph of a refused file is the information glyph (the icon set has no warning sign).
