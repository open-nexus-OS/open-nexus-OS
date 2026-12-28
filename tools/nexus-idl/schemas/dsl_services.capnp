@0xd4a7c1e89b3f5620;
# Copyright 2026 Open Nexus OS Contributors
# SPDX-License-Identifier: Apache-2.0

# Nexus UI DSL — the platform service surface (`svc.*`)
#
# SSOT for every service method the DSL may call. The frontend's signature
# table (`nexus-dsl-core`, unknown-service/method/arity diagnostics) is
# GENERATED from this file at build time, and the app-host routes `svc.*`
# calls against the same list — the DSL service surface IS the platform IDL,
# never a hand-maintained parallel definition (docs/dev/dsl/services.md).
#
# STYLE CONTRACT (the generator parses this file):
#   - one `(service = "…", method = "…", args = […], result = "…")` per entry
#   - `args`/`result` use DSL type names: Bool, Int, Fx, Str, List<Str>, …
#   - entries are sorted by (service, method); append in order.

struct DslMethod {
  service @0 :Text;
  method  @1 :Text;
  args    @2 :List(Text);   # DSL argument types, positional
  result  @3 :Text;         # DSL result type (the Ok payload)
}

const dslSurface :List(DslMethod) = [
  # -- launch authority (abilitymgr, RFC-0065; TASK-0080B shell surface)
  (service = "ability", method = "launch", args = ["Str"], result = "Bool"),
  # -- app state (statefsd-backed contract)
  (service = "appState", method = "get", args = ["Str"], result = "Str"),
  (service = "appState", method = "put", args = ["Str", "Str"], result = "Bool"),
  # -- app registry (bundlemgrd ENUMERATE; filter = "" lists all)
  (service = "bundlemgr", method = "enumerate", args = ["Str"], result = "List<AppEntry>"),
  # -- demo/test surface (conformance corpus + example apps)
  (service = "catalog", method = "list", args = [], result = "List<Str>"),
  # -- clipboard authority (clipboardd, RFC-0094; CLIPBOARD permission). Text v1.
  #    `write` = every route holder; `read` = the focused window, the shell and
  #    the keyboard; `list`/`restore`/`clear` (the history) = the shell and the
  #    keyboard only — the gate is clipboardd's, by kernel sender id. `list`
  #    filters AT the service (`query` = case-insensitive substring, "" = all),
  #    newest first; `read(0)` = the newest item (the paste).
  (service = "clipboard", method = "clear", args = [], result = "Bool"),
  (service = "clipboard", method = "list", args = ["Str"], result = "List<ClipEntry>"),
  (service = "clipboard", method = "read", args = ["Int"], result = "Str"),
  (service = "clipboard", method = "restore", args = ["Int"], result = "Bool"),
  (service = "clipboard", method = "write", args = ["Str"], result = "Bool"),
  (service = "db", method = "put", args = ["Str", "Str"], result = "Bool"),
  # -- file surface (vfsd via RFC-0073; FILES permission, filemanager role)
  # `list`/`count` take the SAME filter so the object counter can never disagree with the rows on
  # screen: `query` = case-insensitive substring on the name ("" = no filter), `showHidden` =
  # include dot-files and system entries, `kind` = "" (all) | "dir" | "image" | "video" | "doc" |
  # "audio" (the mime SSOT's class, RFC-0133; an unknown kind admits nothing). `list` sorts folders
  # first, then by `sort` = "name" (any other value too) | "date" | "kind" | "size", and its last
  # argument `descending` turns the order within folders and within files around.
  # An entry carries its full `path` (the selection's identity, RFC-0133); one whose name is a PNG
  # or JPEG file carries its path in `picture` too ("" otherwise); the pseudo-paths "recent:" and
  # "pictures:" list across the home's folders (RFC-0123 §5).
  # Many files at once (RFC-0133): `trash`/`restore`/`purge`/`copyInto`/`moveInto` take at most 64
  # paths (the rest count as failed) and answer `FileBatch { done, failed, paths }` — `paths` =
  # where the done ones are now; an item that fails never ends the batch. A clash gets " Kopie"
  # before the extension. `trash` keeps where an entry came from, so `restore` puts it back.
  # `summary` = the properties of a selection: `FileSummary { count, name, kind, sizeText, date,
  # oldest }`.
  (service = "files", method = "copy", args = ["Str", "Str"], result = "Bool"),
  (service = "files", method = "copyInto", args = ["List<Str>", "Str"], result = "FileBatch"),
  (service = "files", method = "count", args = ["Str", "Str", "Bool", "Str"], result = "Int"),
  (service = "files", method = "list", args = ["Str", "Int", "Str", "Str", "Bool", "Str", "Bool"], result = "List<FileEntry>"),
  (service = "files", method = "mkdir", args = ["Str"], result = "Bool"),
  (service = "files", method = "moveInto", args = ["List<Str>", "Str"], result = "FileBatch"),
  (service = "files", method = "purge", args = ["List<Str>"], result = "FileBatch"),
  (service = "files", method = "remove", args = ["Str"], result = "Bool"),
  (service = "files", method = "rename", args = ["Str", "Str"], result = "Bool"),
  (service = "files", method = "restore", args = ["List<Str>"], result = "FileBatch"),
  (service = "files", method = "stat", args = ["Str"], result = "FileEntry"),
  (service = "files", method = "summary", args = ["List<Str>"], result = "FileSummary"),
  (service = "files", method = "trash", args = ["List<Str>"], result = "FileBatch"),
  (service = "library", method = "get", args = ["Str"], result = "Str"),
  (service = "library", method = "list", args = [], result = "List<Str>"),
  # -- screen capture (screencapd, RFC-0095; SCREENCAP permission — shell and settings only).
  #    `begin` freezes the screen: its size and the on-screen windows, front to back
  #    (`CaptureFrame { w, h, windows: List<CaptureWindow { id, x, y, w, h }> }`). `shoot`
  #    saves `kind` ("area" = x/y/w/h, "screen", "window" = x carries the window's id) with or
  #    without the pointer under the localized `stem`, thaws, and answers the file name in the
  #    Pictures folder's Screenshots; `cancel` thaws; `shot` saves the screen or the focused
  #    window without a UI (Shift+Print / Alt+Print).
  (service = "screencap", method = "begin", args = [], result = "CaptureFrame"),
  (service = "screencap", method = "cancel", args = [], result = "Bool"),
  (service = "screencap", method = "shoot", args = ["Str", "Int", "Int", "Int", "Int", "Bool", "Str"], result = "Str"),
  (service = "screencap", method = "shot", args = ["Str", "Bool", "Str"], result = "Str"),
  (service = "search", method = "query", args = ["Str"], result = "List<Str>"),
  # -- system settings (settingsd typed registry; presentation keys
  #    `ui.theme.mode`/`ui.shell.mode` route through windowd — the single
  #    presentation authority — and come back as theme/profile pushes)
  (service = "settings", method = "get", args = ["Str"], result = "Str"),
  (service = "settings", method = "set", args = ["Str", "Str"], result = "Bool"),
  # -- session authority (sessiond, TASK-0065B contract; the DSL greeter
  #    renders and dispatches — sessiond DECIDES (authority stays there))
  (service = "session", method = "active", args = [], result = "Str"),
  # `login(user, secret)`: the host proves the secret to the vault and hands sessiond the proof,
  # never the secret; "" = a user without a password. Errors as `vault`'s.
  (service = "session", method = "login", args = ["Str", "Str"], result = "Bool"),
  # RECORD rows {id, label}: `login` needs the user ID, the UI shows the
  # display name. Returning bare ids made every greeter render the id; the
  # record row is what bundlemgr's AppEntry already does.
  (service = "session", method = "users", args = [], result = "List<SessionUser>"),
  # -- shell window activation (RFC-0086): bring the app's window forward —
  #    restore-or-raise via windowd when it is RUNNING, else a normal launch.
  #    The app-host decides which; the store only says "activate".
  (service = "shell", method = "activate", args = ["Str"], result = "Bool"),
  # -- shell pager: in-process app-host verb, no service round trip — glides
  #    the page's `.scroll(paged)` viewport to page i on a dot tap. The track
  #    tells the store through the `PageChange` trigger (device.pageIndex /
  #    pageCount); this is the reverse direction, store → pager.
  (service = "shell", method = "scrollToPage", args = ["Int"], result = "Bool"),
  # -- keyboard shortcuts (the shortcut registry, RFC-0113 §7): in-process app-host verb, no
  #    service round trip — the registry is compiled into every component that needs it.
  #    `list(category, locale)` = the category's entries in table order as
  #    `ShortcutRow { id, keys, alt, active }`: `keys` names the primary chord and `alt` the
  #    alternates (" · " between them, "" = none), both for `locale`; `active` false = matched
  #    but nothing acts on it yet. Categories: windows | screenshots | text | input; an unknown
  #    one is an empty list. The page names a row from its language files by `id` (`sc.<id>`).
  (service = "shortcuts", method = "list", args = ["Str", "Str"], result = "List<ShortcutRow>"),
  # -- OSK key injection (imed's dedicated osk endpoint, RFC-0075 Phase 2;
  #    ime-type bundles only). `key` commits ONE character; `action` sends a
  #    control action ("backspace" | "enter").
  (service = "ime", method = "key", args = ["Str"], result = "Bool"),
  (service = "ime", method = "action", args = ["Str"], result = "Bool"),
  (service = "ime", method = "select", args = ["Int"], result = "Bool"),
  (service = "ime", method = "layout", args = ["Str"], result = "Bool"),
  (service = "ime", method = "insert", args = ["Str"], result = "Bool"),
  # OSK row DATA (RFC-0075 Phase 8b): rows come from the keymaps SSOT —
  # adding a language is adding data, never an if-arm in an app.
  (service = "ime", method = "rows", args = ["Str", "Int"], result = "List<OskKey>"),
  # Cycles to the platform's NEXT layout after `current` (order = keymaps
  # SSOT) and switches it system-wide (imed persists input.keymap).
  (service = "ime", method = "cycle", args = ["Str"], result = "Bool"),
  (service = "stats", method = "count", args = ["Str"], result = "Int"),
  (service = "todos", method = "list", args = [], result = "List<Str>"),
  # -- OTA surfaces (RFC-0089 §8/§9, TASK-0140): thin verbs over `updated` —
  # no update logic in the DSL layer. Reads are open; stage/switch/rollback
  # are policy-gated (`updates.manage`) inside updated, deny-by-default —
  # the page shows the honest DENIED state instead of pretending.
  # `status` returns ONE UpdateStat record in a list (empty = unavailable):
  # slot/pending/tries/committed/synced/floor/staged, all Str.
  (service = "updates", method = "check", args = [], result = "Int"),
  (service = "updates", method = "feed", args = [], result = "List<Str>"),
  (service = "updates", method = "rollback", args = [], result = "Bool"),
  (service = "updates", method = "stage", args = ["Str"], result = "Bool"),
  (service = "updates", method = "status", args = [], result = "List<UpdateStat>"),
  (service = "updates", method = "switch", args = [], result = "Bool"),
  (service = "users", method = "list", args = [], result = "List<User>"),
  # -- the vault (keystored, RFC-0138 part 2; VAULT permission — greeter and settings only).
  #    A password goes from the field to the vault and to nobody else; the host proves it, and
  #    what a right one gives never becomes a value here. `state(user)` ("" = the user this app
  #    runs for) = `VaultState { set, wait, damaged }`: `wait` = seconds until the next attempt is
  #    taken, `VaultEvent::WaitOver` says when they are over. `list` = what is kept, as
  #    `VaultItem { id, kind ("wlan", "" = one this version does not know), label, canShow,
  #    hasSecret }` — `canShow` false: kept while nobody was logged in. `reveal` gives the secret
  #    as text (`VaultEvent::ShownExpired` 30 s later: drop it); `copy` puts it on the clipboard
  #    for one paste within a minute and outside the history. `remove` asks the item's owner.
  #    `setPassword(old, new)`: old "" = the first one, new "" = remove it. Errors: 1 wrong,
  #    2 wait, 3 no password, 4 damaged, 5 unavailable, 6 denied, 7 a length that is none.
  (service = "vault", method = "copy", args = ["Int", "Str"], result = "Bool"),
  (service = "vault", method = "list", args = [], result = "List<VaultItem>"),
  (service = "vault", method = "remove", args = ["Int", "Str"], result = "Bool"),
  (service = "vault", method = "reveal", args = ["Int", "Str"], result = "Str"),
  (service = "vault", method = "setPassword", args = ["Str", "Str"], result = "Bool"),
  (service = "vault", method = "state", args = ["Str"], result = "VaultState"),
  # -- the machine's WiFi (RFC-0136, TASK-0378). A network is named by the `id` of its `WlanNet`
  #    row (`WlanEvent::RadioChanged`). `save` keeps a network with its passphrase ("" = an open one)
  #    and wants it, `join` wants a known one, `auto` = join it by itself, `forget` drops it with
  #    its passphrase; each answers whether the change outlives a restart and needs
  #    `net.configure`. `scan` looks around. What came of any of it is the next event.
  (service = "wlan", method = "auto", args = ["Str", "Bool"], result = "Bool"),
  (service = "wlan", method = "forget", args = ["Str"], result = "Bool"),
  (service = "wlan", method = "join", args = ["Str"], result = "Bool"),
  (service = "wlan", method = "save", args = ["Str", "Str"], result = "Bool"),
  (service = "wlan", method = "scan", args = [], result = "Bool"),
];
