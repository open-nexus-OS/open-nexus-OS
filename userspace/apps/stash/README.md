# stash — DSL app

The platform file manager, built on the window kit and the design artifacts' Stash window: a places
sidebar, a breadcrumb over the real folder listing (list or tiles, sort, live search), a properties
pane, a floating action bar whose items follow the selection, and a settings mode that replaces the
content. Every read and write is a real `svc.files.*` call against the nxfs home; a listing that
cannot load says so instead of showing fake rows.

## Routes

One page, one route: `/` → `StashPage` (`ui/pages/StashPage.nx`, `ui/pages/Routes.nx`).

## Stores and events

One `Event` binds to one `Store`, so the state is split by domain; a change that crosses domains is an
`@effect` that dispatches the other domain's event. The kit's events belong to the kit's store, so a
kit event this app must branch on (`WinMenuPick`, `WinNav`, `WinTool`) is handed to the store that
owns every field the branches write as its own event (`NavPick`, `NavStep`, `ToolPick`).

| Store (`ui/composables/`) | State | Events | Crosses via effect |
|---|---|---|---|
| `WindowStore` (window-kit's composable, compiled in with the chrome) | open menu, pane flags, window-control error | the kit's `Win*` events | `WinAct` → `svc.settings.set("window.control", …)`; `WinMenuPick` → `NavPick`, `WinNav` → `NavStep`, `WinTool` → `FindTool` + `ToolPick` (effects into this app's stores) |
| `FindStore` (window-kit's composable, compiled in with `WinSearchBar`) | search field open, query, the last five searches (`@persist`) | the kit's `Find*` events | `FindChanged`/`FindPickRecent` → `Reload`, `FindCancel` → `KindPick("")` |
| `NavStore` (`nav.store.nx`) | lit place, path, folder label, one-level back history | `NavPick`, `NavStep`, `OpenDir` | → `ClearSelection`, `Reload` |
| `ListingStore` (`listing.store.nx`) | entries, loading, error, entry count | `LoadFiles` (root), `Reload`, `Relist`, `FilesLoaded`, `FilesFailed`, `CountLoaded` | `FilesLoaded` → `svc.files.count` |
| `SelectionStore` (`selection.store.nx`) | the selected paths, selection mode, the purge question, the summary (`focus*`) | `Pick`, `LongHold`, `Toggle`, `ClearSelection`, `ConfirmPurge`, `SummaryLoaded`/`SummaryFailed` | `Pick`/`LongHold`/`Toggle` → `svc.files.summary` |
| `ToolbarStore` (`toolbar.store.nx`) | pressed tool, view mode, the search's kind filter | `ToolPick`, `KindPick` | → `Relist`/`Reload` |
| `ViewStore` (`view.store.nx`) | sort key and direction, hidden files, settings mode | `CycleSort`, `SortDir`, `SortBy`, `ToggleHidden`, `SettingsOpen`, `SettingsClose` | → `WinMenu("")`, `Reload` |
| `OpsStore` (`fileops.store.nx`) | the paste bar's held entries, the busy guard, the toast, the undo paths | `NewFolder`, `ClipStart`, `ClipCancel`, `PasteMove`/`PasteCopy`, `TrashSel`, `RestoreSel`, `PurgeSel`, `ShowProps`, `ToastAction`/`ToastDismiss` and their completions | → `WinMenu("")`, `ClearSelection`, `Reload`, `WinRight` |

`Reload` marks the list loading and lists; `Relist` lists the same folder without the loading flash.
Both run the one `svc.files.list` effect, which reads the path, sort key, query, hidden switch and kind
from their own stores. The selection is a list of full paths (RFC-0133): a tap selects one entry, with
Ctrl or in selection mode it toggles, a press held 480 ms enters selection mode, the circles toggle.
The one selected folder's next tap dispatches `OpenDir` instead of `Pick`: the row decides (its `opens`
prop), because the choice cannot be made in an effect.

## Services

`svc.files.list`, `count`, `summary`, `mkdir`, and the many-files methods `trash`, `restore`, `purge`,
`copyInto`, `moveInto` (RFC-0133: at most 64 paths, a clash gets " Kopie", the trash keeps each entry's
origin) — vfsd over the nxfs home (`FILES` capability, ceiling-gated to the `filemanager` role);
`svc.settings.set` for the window controls (through the kit).

A picture file (PNG, JPEG) shows its thumbnail in the row and the tile: the entry's `picture` field
bound to `Image { source: f.icon, file: f.picture, fit: "cover" }` — read, decoded and kept by the
runtime (RFC-0123); every other entry shows its type icon through the same node.

## Window

`Window { style: plain, mode: freeform, resizable: true }`. Freeform on purpose: a fullscreen window
paints an opaque base and loses the wallpaper behind the glass the design draws.

## Structure

```
ui/pages/StashPage.nx               top bar + the kit's three-zone window + the selection menu and the toast
ui/components/sidebar/              StashSidebar (places, account footer)
ui/components/browser/              ContentPane, BrowserBody, ColumnHeader, FileList/FileRow(+Body),
                                    FileGrid/FileTile(+Body), SelCircle, ListingState (loading, error, empty)
ui/components/header/               Crumbs, ListingCount, SortButtons/SortButton, SearchPanel (+KindChip)
ui/components/properties/           PropsPane
ui/components/actionbar/            StashActionBar, SelectionBarItems, TrashBarItems, PasteBarItems, BarFace,
                                    StashToast
ui/components/menus/                MoreMenu, FileMenu, ViewMenu, CheckRow, SelectionMenu
ui/components/settings/             SettingsTitle, SettingsBack, SettingsView
ui/composables/*.store.nx           the seven stores above
i18n/de.json, en.json (+ ja, ko, zh)  the copy; the count is two keys (`stash.countOne`, `stash.countMany`)
```

## Tests

`tests/dsl_apps_conformance/tests/stash.rs`: panes and materials, the properties pane and the action
bar following the selection, settings mode replacing the content, the search field (opens, clears,
claims text focus across the whole strip, never opens at mount), the list/grid switch. The window
menu, arena and frame-budget tests cover it too. Run with `cargo test -p dsl_apps_conformance --test stash`.

## Known limits

Sorting is by column; the direction button flips a view-only flag. The forward button is drawn disabled (one
level of history, no forward stack). The special-folder artwork, the properties of the open folder, multi-selection and
the settings rows for file extensions, folders-first and the default view need state the file service
does not provide yet. New window, Open, Compress, Folders first and Help are shown disabled; the chord hints in the menus
(Ctrl+N, Ctrl+O, Del, Ctrl+H, Ctrl+,) are labels only until the window routes the chords. The breadcrumb is three
levels deep (This PC › previous › current), not the full path. The window kit has no segmented view
switch and no adaptive grid. A picture's thumbnail is kept while the app runs, not
on disk; opening a picture from here in Images is not wired (no open-with between apps yet).
