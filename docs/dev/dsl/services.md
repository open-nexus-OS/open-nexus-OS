<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# Services & Effects

Service calls are performed from **effects**, not reducers.

## Rule: reducers are pure

- no IO
- no `svc.*`
- no query execution (`match SomeQuery(…)`)
- no DB/files

The checker enforces this (`NX0405 ReducerImpure`).

## The service surface (generated, never hand-maintained)

The set of services and methods the DSL may call is defined in **one** schema:
`tools/nexus-idl/schemas/dsl_services.capnp` (`const dslSurface`). It is part
of the platform IDL directory every service speaks from. From this single file:

- the **frontend signature table** is generated at build time
  (`nexus-dsl-core`'s `build.rs` → `registry::SVC_SURFACE`), so the checker is
  structurally unable to disagree with the platform surface;
- the app-host routes `svc.*` calls against the same list (TASK-0080D).

Signature diagnostics (stable codes):

| Code | Meaning |
| --- | --- |
| `NX0207` | `svc.<service>` is not a platform service |
| `NX0208` | the service exists but has no such method |
| `NX0302` | wrong argument count |
| `NX0412` | `timeoutMs:` passed on a service call — retired, see below (NX0409 was its inverse and is retired with it) |
| `NX0407` | a call result is not handled on BOTH paths — error, see below |

### Both paths, always (`NX0407`)

A service call must be the **scrutinee of a `match` that declares both `Ok` and
`Err`**. That is the only place a call may appear:

```nx
Store UsersStore {
    users: List<Str> = [],
    loading: Bool = true,
    error: Int = 0,
}

Event UsersEvent {
    LoadUsers,
    UsersLoaded(List<Str>),
    LoadFailed(Int),
}

reduce UsersEvent {
    LoadUsers => state.loading = true,
    UsersLoaded(users) => {
        state.users = users;
        state.loading = false;
    },
    LoadFailed(code) => {
        state.error = code;
        state.loading = false;
    },
}

@effect on LoadUsers {
    match svc.users.list() {
        Ok(users) => dispatch(UsersLoaded(users)),
        Err(e)    => dispatch(LoadFailed(e)),
    }
}

Page UsersPage {
    Text("Users")
}
```

`principles.md` §4 states it as a contract — *"Effects must handle both `Ok` and
`Err` of every service call"* — and §4 also says a violated contract is an error,
not a lint suggestion. The reason is mechanical, not stylistic: an effect plan
runs its steps in order and **stops at the first unhandled failure**. A call with
no `Err` arm therefore strands the app — the `Loaded` event never dispatches, a
`loading` flag set before the call is never cleared, and nothing tells the user.

The error is a stable CODE, never a formatted string. Chaining does not need a
`let`: a match arm holds exactly one `dispatch`, so a sequence of calls is a
sequence of effects joined by events — which is also what gives you latest-wins
cancellation for free.

### A service call never blocks the window

A call does not hold the app while the service works (TASK-0367 P5). The host sends the
request and the window goes on drawing and taking input; the reply continues the plan at the
step after the call, with the same `Ok` / `Err` arms ([ir.md](ir.md), effect semantics). Two
things follow for the page author, and nothing in the source changes:

- the steps after a call read the stores as they are when the reply arrives — show a
  `loading` state before the call and clear it in both arms, as the pattern above does;
- triggering the same event case again while a call is out cancels the older plan: its late
  reply runs no arm. The newest request wins.

On the device app-host sends each call on the app's one reply inbox and keeps one call in
flight per service; a reply is accepted only from the service it asked, by the kernel's
sender id. `apphost: ui wait (longest_us= site= blocking= pending_max=)` counts what the
window still waited for itself.

### No client timeout on a service call

A service call carries no `timeoutMs:`. The exchange ends with the reply or with
the service's death, and with nothing else (RFC-0093 §7, RFC-0096) — the
app-host stopped reading the number in TASK-0054C, and the language stopped
asking for it in TASK-0077B. Passing one is `NX0412`.

The argument was never a bound on anything: it looked like one, which is worse
than no number at all. If a call can hang, that is the service's contract to
fix, not the caller's to paper over.

## Calling a service

```nx
Store LibraryStore {
    rows: List<Str> = [],
    error: Int = 0,
}

Event LibraryEvent {
    LoadRequested,
    Loaded(List<Str>),
    LoadFailed(Int),
}

reduce LibraryEvent {
    LoadRequested => state.error = 0,
    Loaded(rows) => state.rows = rows,
    LoadFailed(code) => state.error = code,
}

@effect on LoadRequested {
    match svc.library.list() {
        Ok(rows) => dispatch(Loaded(rows)),
        Err(e) => dispatch(LoadFailed(e)),
    }
}

Page LibraryPage {
    Text("Library")
}
```

Semantics (docs/dev/dsl/ir.md): a call binds its result on Ok and continues;
on Err it dispatches the `Err` arm (if present) and **stops the plan**. Error
codes are stable integers — never strings.

## Transcript testing (record/replay)

Host-side, effects run against **transcripts**: checked-in text fixtures of
request→response exchanges (`nexus-dsl-runtime`'s `svc::TranscriptHost`).

```text
# nx-transcript v1
call library.list() -> Ok(List[Str("Alpha"),Str("Beta")])
call db.put(Str("k"),Str("v")) -> Err(3)
query library(order=name,desc=false,limit=20,token="",eq=,low=,high=) -> Ok(next="",rows=List[])
```

The contract:

- replay matches invocations **in order and byte-exactly** (canonical value
  text codec, `svc::value_to_text`/`parse_value`);
- a divergence is a **replay miss**: the call returns the distinguished
  `ERR_TRANSCRIPT_MISS` code, the miss is recorded on the host, and
  `is_clean()` is false — a miss can never masquerade as a success;
- a malformed transcript fails at parse time (line number), not at replay;
- recording is explicit: `svc::Recorder` wraps a live host and emits the same
  format (recordings become checked-in fixtures via a dev flow, never
  silently).

`nx-dsl run <app> --transcript t.txt --dispatch LoadRequested` replays a
transcript headlessly and fails (exit 1) on any miss.

## The `query` effect step

Query-shaped data loading does not go through `svc.*` — it uses the dedicated
query step (the ONLY execution site for a declared `Query`, see
[db-queries.md](db-queries.md) for the declaration syntax and the engine):

```nx
Store LibraryStore {
    items: List<Str> = [],
    nextToken: Str = "",
    lastError: Int = 0,
}

Event LibraryEvent {
    Refresh,
    Loaded(List<Str>, Str),
    LoadFailed(Int),
}

reduce LibraryEvent {
    Refresh => state.lastError = 0,
    Loaded(rows, next) => {
        state.items = rows;
        state.nextToken = next;
    },
    LoadFailed(code) => state.lastError = code,
}

Query LibraryItems on library {
    orderBy name,
    limit 20,
}

@effect on Refresh {
    match LibraryItems(token: state.nextToken) {
        Ok(rows, next) => dispatch(Loaded(rows, next)),
        Err(e) => dispatch(LoadFailed(e)),
    }
}

Page LibraryPage {
    Text("Library")
}
```

- `Ok(rows, next)` binds the page rows and the opaque continuation token
  (`""` = exhausted) — store the token in state and re-dispatch to page;
- `Err(e)` binds a stable error code and stops the plan;
- the runtime resolves the declared spec + call-site params into a flattened
  `QueryCall` and hands it to the host (`EffectHost::query`): fixtures back it
  with the real `nexus-query` engine, the app-host speaks the queryd wire
  contract (`queryspec.capnp`), gated by `nexus.permission.QUERY`.

## Query posture

For query-shaped data loading, use this split:

- build the `Query` declaration as a pure top-level value,
- execute it only via the query step in effects,
- keep limits/order/page tokens explicit in state,
- and return stable error codes rather than stringly failures.

Good fit: picker/files/content-provider queries, history/bookmark/search-like
local indexes, feed/timeline cache views, connector-backed tables.

Bad fit: command actions, mutations/settings writes, send/launch/open side
effects, protocol/session control flows — those remain domain-specific
service calls even if they internally consult queryable storage.

## App-native services + app exports (planned, TASK-0081)

Two service classes extend the surface beyond the platform set — both keep
the exact `svc.*` mechanics above:

- **Companion services** (`native/` in the app folder): a normal Rust crate
  the tooling turns into the app's OWN process with its OWN manifest caps.
  The developer declares the surface once; the build generates the Rust
  server skeleton, the `svc.<app>.<method>()` checker signatures, and the
  manifest segment. Native-code convenience with a process-hard capability boundary.
  Companion crates may link only the curated SDK crate set (audio/video/gfx/
  text processing); device actuation stays behind platform services + caps.
- **App exports** (manifest v2.2 `exports`): an app exposes abilities under
  its OWN permission namespace (`app.<bundle>.<CAP>`); consumers declare the
  permission in `caps`. abilitymgr checks both sides fail-closed, launches
  the target if needed, mints the channel — then the apps talk DIRECTLY
  (no broker in the data path). The consumer sees generated
  `svc.app_<bundle>.<method>()` signatures.

## The clipboard (`svc.clipboard`, RFC-0094)

`list(query)` → `List<ClipEntry>` (`seq: Int`, `text: Str` preview), newest first, filtered
at the service; `read(seq)` → `Str` (full text, `0` = newest); `write(text)`,
`restore(seq)`, `clear()` → `Bool`. The manifest permission is `nexus.permission.CLIPBOARD`;
clipboardd decides by the kernel sender id: any holder may write, the focused window, the
shell and the keyboard may read, only the shell and the keyboard may list, restore and clear
(a refusal is `ERR_SVC_DENIED`). The keyboard inserts a card with `svc.ime.insert(text)` (the
OSK endpoint's `OP_INSERT`, RFC-0075 amendment; app-host cuts long text into commit-sized
pieces). Text fields copy, cut and paste with Ctrl+C/X/V without any page code (the host
calls `write`/`read(0)` over the app's own route) and then fire the host trigger
`ClipboardChanged`, so a page that shows the history re-lists with `on ClipboardChanged`.

`svc.screencap.*` (RFC-0095, `SCREENCAP` — the `shell` and `settings` bundle types only):
`begin()` freezes the screen and answers `CaptureFrame { w, h, front, windows }` (the windows
on screen, back to front; `front` the front-most), `shoot(kind, x, y, w, h, pointer, stem)`
saves the frozen frame's selection (`"area"`), screen or window (`x` = its id) to the Pictures
folder's Screenshots and thaws, answering the file name; `cancel()` thaws; `shot(kind,
pointer, stem)` saves the screen or the focused window without a UI. The stem is the localized
words only — the host appends the local time. A refusal (the greeter, a capture already
running) is `ERR_SVC_DENIED`.

`svc.settings.set(key, value)` of a key with a write capability (RFC-0078: `net.ethernet` needs
`net.configure`, held by Settings and the shell) answers `Err(4)` (`ERR_SVC_DENIED`) to an app without it and
changes nothing. The network itself has no `svc.*` namespace: its state arrives as the host
event `NetEvent` ([runtime.md](runtime.md)).

## WiFi (`svc.wlan`, RFC-0136)

The radio's state and the networks in reach arrive as the host event `WlanEvent`
([runtime.md](runtime.md)); `svc.wlan` carries what the user wants. A network is named by the `id`
of its row, never by its text: two networks may look the same. The manifest permissions are
`SETTINGS` and `NETWORK`; settingsd asks the policy service for `net.configure`.

| Method | What it does |
|---|---|
| `save(id, passphrase)` | keeps the network and wants it; `""` = an open network. The passphrase goes to the vault and comes back to no page |
| `join(id)` | wants a known network |
| `auto(id, on)` | whether it is joined by itself |
| `forget(id)` | drops it and its passphrase |
| `scan()` | looks around; a second look within seconds is the first one |

All answer `Bool`: for the wishes, whether the change outlives a restart (`false` = the vault
could not keep it: it holds until the next start, and a page says so). `Err`: 1 no radio or no
service, 4 the app may not, 5 no passphrase has this form, 6 as many networks are known as may be,
7 the store did not answer and nothing changed, 8 a kind of security we do not join. That a join
FAILED is no error of the call: it is the radio's next record (`status`, `error`).

## The vault (`svc.vault`, RFC-0138)

What the device keeps for its user, behind the login password. The permission is
`nexus.permission.VAULT` (bundle types `greeter` and `settings` only); keystored decides each
call again by the kernel sender id. A password goes from the field to the vault, and to nobody else.

| Call | Answer |
| --- | --- |
| `state(user)` | `VaultState { set: Bool, wait: Int, damaged: Bool }`; `""` = the user the app runs for |
| `list()` | `List<VaultItem>`: `id: Int`, `kind: Str` (`"wlan"`, `""` = one this version does not know), `label: Str`, `canShow: Bool`, `hasSecret: Bool` |
| `reveal(id, password)` | `Str`, the secret — drop it on `VaultEvent::ShownExpired` and when the page is left |
| `copy(id, password)` | `Bool`; the secret goes to the clipboard for a minute, outside its history, and never into a store |
| `remove(id, kind)` | `Bool`; the item's owner removes it (a network is forgotten) |
| `setPassword(old, new)` | `Bool`; `old` `""` = the first password, `new` `""` = remove it, else 6 to 128 bytes |

`canShow` is false for an item kept while nobody was logged in. `wait` is the number of seconds
until the next attempt is taken: show it once, `VaultEvent::WaitOver` ([runtime.md](runtime.md))
says when to ask `state` again. `Err`: 1 wrong password, 2 wait first, 3 no password is set,
4 the password's record is damaged, 5 the vault does not answer, 6 denied, 7 a length that is
none. `svc.session.login(user, secret)` answers with the same codes; `secret` `""` = a user
without a password.

A store field that holds a password is bound by a `secure` text field
([widgets.md](widgets.md)), is never `@persist`, and is set to `""` in every arm.

## Files (`svc.files`, RFC-0073 / RFC-0123 / RFC-0133)

vfsd over the nxfs home; the manifest permission is `nexus.permission.FILES`, ceiling-gated to
the `filemanager` role (Stash) — the Images app reads `pictures:` with it too.

| Method | Answers | What it does |
|---|---|---|
| `list(path, cursor, sort, query, showHidden, kind, descending)` | `List<FileEntry>` | one page of a folder, folders first, then by `sort`: `"name"` (any other value too), `"date"`, `"kind"`, `"size"`; `descending` turns the order within folders and within files around |
| `count(path, query, showHidden, kind)` | `Int` | the same filter's entry count — the counter never disagrees with the rows |
| `stat(path)` | `FileEntry` | one entry |
| `summary(paths)` | `FileSummary` | the properties of a selection (reads only) |
| `mkdir(path)` · `remove(path)` · `rename(from, to)` · `copy(from, to)` | `Bool` | one entry |
| `trash(paths)` · `restore(paths)` · `purge(paths)` | `FileBatch` | many entries into, out of, or from `/Papierkorb` |
| `copyInto(paths, dir)` · `moveInto(paths, dir)` | `FileBatch` | many entries into a folder |

- **The filter.** `query` is a case-insensitive substring of the name (`""` = none);
  `showHidden` admits dot-files and system entries; `kind` is `""` (all), `"dir"`, or a class of
  the mime SSOT — `"image"`, `"video"`, `"audio"`, `"doc"` (PDF, text, office) — which admits
  files only; an unknown kind admits nothing. The pseudo-paths `recent:` and `pictures:` list
  across the home's folders.
- **`FileEntry`** — `id` and `name` (the name), `kind` (`"file"` or `"dir"`), `size` (bytes) and
  `sizeText`, `date`, `icon`, `path` (the full path: the identity a selection keeps, so it
  survives a sort and spans `recent:`) and `picture` (the path again for a PNG or JPEG file, `""`
  otherwise — `Image { file: }` shows it).
- **`FileSummary`** — `count` (the entries found), `name` (the one entry's, `""` for several),
  `kind` (the kind all share, `""` when mixed), `sizeText` (the files' total), `date` / `oldest`
  (the newest / oldest date). An empty list answers zeros without a request.
- **`FileBatch`** — `done`, `failed`, `paths` (where the done entries are now). A batch takes at
  most 64 paths; the rest count as failed. An entry that fails — refused, missing, a move into
  itself or below, a folder given to `copyInto` (copy is file-only) — counts in `failed` and the
  batch goes on: the call is `Ok` whenever the service answered. A name already taken in the
  destination gets ` Kopie` before the extension (` Kopie 2` … after eight tries the entry
  fails); nothing is ever overwritten. Moving an entry into the folder it is in is done and
  changes nothing.
- **The trash remembers.** `trash` writes where each entry came from next to it
  (`/Papierkorb/.origin/`), then moves it; `restore` puts it back there — or in the home root when
  the record is missing or refused (the record is checked like any untrusted input: absolute,
  bounded, no `..`, not inside the trash). `purge` removes the entry and its record.
- **Effects and records.** An app that wants every reducer arm driven by the smoke test's
  neutral payloads takes a record apart in the effect — `Ok(b) => dispatch(Trashed(b.done,
  b.failed, b.paths))` — so the event carries plain values.
- **Markers** carry numbers only: one per batch, `apphost: dsl svc files.<method> ok (done=N
  failed=M)`. File names, paths and queries are the user's data and never reach a log line.

## The shortcut registry (`svc.shortcuts`, RFC-0113 §7)

`list(category, locale)` → `List<ShortcutRow>` (`id: Str`, `keys: Str`, `alt: Str`,
`active: Bool`): the category's entries of the shortcut registry (`userspace/shortcuts`) in
table order — `keys` names the primary chord, `alt` the alternates (` · ` between them, `""`
for none), both for `locale` (German key caps for `de*`, the Latin names otherwise); `active`
false = matched but nothing acts on it yet. Categories: `windows`, `screenshots`, `text`,
`input`, `system` (the desktop's own: Super+Space, the search); an unknown one is an empty list.
An in-process app-host verb with no permission and no service round trip: the registry is
compiled into every component that needs it — inputd matches the window chords and the shell's
keys (capture, search) from it, the keymap the field commands. A page names a
row from its language files by `id` (`sc.<id>`; `@t` takes literal keys, so one arm per id —
the settings app's `ScName`). Rebinding is a later phase.

## Changelog

- **2026-12-27 (TASK-0107/0108)** — `svc.vault.{state,list,reveal,copy,remove,setPassword}` and
  the host event `VaultEvent`; `svc.session.login` proves its secret to the vault.
- **2026-12-20 (RFC-0095 amendment)** — Super+Space: the host triggers `SearchKey` on the
  desktop surface; `svc.shortcuts.list` lists the category `system`.

- **2026-12-20 (RFC-0133)** — `svc.files`: `list`/`count` take the `kind` filter, `list` sorts
  by `"size"` too and takes `descending` (7th), `FileEntry` carries `path`; `summary`, and the many-files methods `trash`, `restore`, `purge`, `copyInto`,
  `moveInto` answering `FileBatch`.

- **2026-10-30 (TASK-0346 P3)** — `svc.shortcuts.list(category, locale)`: the shortcut
  registry's rows for the settings page's Keyboard shortcuts.

- **2026-10-09 (TASK-0068)** — `svc.screencap.{begin,shoot,cancel,shot}`; the host triggers
  `CaptureOpen`/`CaptureScreen`/`CaptureWindow`; the drag gesture.

- **2026-10-07 (TASK-0067/0067B)** — `svc.clipboard.{list,read,write,restore,clear}`,
  `svc.ime.insert`; text-field copy/cut/paste and the `ClipboardChanged` trigger; the
  registry's `enumerate(query)` filters by id and label.

- **v0.2b (2026-07-06, TASK-0078/0078B)** — generated signature table from
  `dsl_services.capnp` (NX0207/NX0208/NX0302), TranscriptHost record/replay +
  miss contract, the `query` effect step, queryd wire contract pointer.
