# Changelog

All notable changes to Open Nexus OS will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## Unreleased

### Added - 2026-12-29 (WiFi stays usable while it searches)

- **A search for networks no longer stops the connection** (RFC-0136): the radio goes back to its own
  network behind every other channel. It is away for one channel, not for the whole search; the stack's
  packets wait and none is lost. A key, a goodbye or a change of the network ends the search first.
- **During a search the station is heard at home**: the chip's firmware ends the control of the transmit
  power at every change of the channel, and the station was 25 dB too quiet; packets piled up until the
  chip stopped. The driver now keeps the settled power, and counts the chip's places exactly.
- **A tap on a network that was not heard yet looks for it first**: a phone's hotspot just switched on was
  given up for the network at home at once. The connection stays meanwhile, the row says "Looking for
  it…", and if it is not there the page says so.
- **A router that vanishes is noticed by the chip**: the command that asks for it went out with the wrong
  number, so the driver was never told.
- **The chip keeps back what is meant for routers only**: other stations' requests no longer wake the
  driver. `wifid: idle (` says what a network nobody uses costs.
- **Lane step**: `wlan-sim` searches while joined and holds the longest wait of an echo to 250 ms.
- **The WiFi drivers number their frames as the stack does**: a frame given back without a link counts too.
  The check of the way to an address compared other frames, and called one lost that had been sent.

### Changed - 2026-12-29 (a program's connections share a budget)

- **A program with hundreds of connections cannot fill the network service** (RFC-0105): the sockets of a
  session hold at most 64 MiB together. A socket that would take more than its share gets smaller
  buffers; none is refused. What it got is in its own object, and `netstackd: stats` counts them
  (`smaller=`).

### Fixed - 2026-12-29 (a copied file lost its end)

- **A copy of a file is whole or not there** (RFC-0072): of a file above 4 MiB only the first 4 MiB were
  copied, and the answer was "done". Name and content are one entry of the disk's journal now.

### Added - 2026-12-28 (memory grows with its use; the network at the login; the disk's speed)

- **An app's memory is no fixed 64 MiB any more** (ADR-0118): the heap starts with 1 MiB, grows by
  doubling and gives large blocks back at once. An app may use a quarter of the machine, at least
  64 MiB; more when its manifest declares `memory_mib` and the policy grants it.
- **The kernel accounts for what a process creates** and refuses past the limit by name
  (`KINIT: mm limit (`). An app without a limit is not started.
- **A window follows the pointer while it is resized** (ADR-0119): the app answers each new size, the
  latest wins, and nothing is stretched.
- **The kernel's timers, waitsets and fences are no 64 for the whole system any more** (ADR-0093):
  their tables grow with the programs. On the board the 33rd app got none, and its clock stood.
- **The vault takes its working memory for one password check and gives it back**: the fourth check
  after a start found none left, so a saved password could not be copied.
- **The login screen shows the network** from a right that reads the state and nothing else.
- **The disk's speed is a number**: `nx disk perf` reads it from any run's log and names what bounds it.
- **A connection is no longer held back by its buffer** (RFC-0105): 256 KiB each way instead of 64. On the
  board 64 KiB carried about a quarter of what the cable gives.
- **The stack holds back when a path loses packets**: without it a slow line was flooded. It keeps 32
  instead of 4 holes in a window before it throws a packet away.
- **The WiFi driver has room for a whole burst**: 92 of 26,951 packets found none on the board, now 0. Its
  log says how many never came and how long the chip's bus was busy.
- **WiFi carries 86 Mbit/s down and 58 up on the board** (about 50 and 39 before): 88 % and 167 % of the
  stock system's, at less than half its CPU time per megabyte down. The cable went from about 180 to 450.
- **`socd` reaches the log service again**: its own wait set lay in the slot of that route since
  2026-12-09. A route that misses its slot now fails a lane.

### Added - 2026-12-28 (a window's page changes while it is resized)

- **A new width costs arithmetic**: a text is measured once and broken into lines for any width
  (RFC-0057's split of prepare and layout, connected).
- **Every app's page crosses the size classes during the drag** and keeps selection, scroll position
  and typed text. A side pane remembers wide and narrow windows apart; a pick in a sidebar over the
  content closes it.
- **Scenario action `resize`**: a lane drags a window's edge and expects the size on the screen.

### Added - 2026-12-28 (WiFi finished: WPA3, the way back; the login password; a store that survives damage)

- **WPA3**: the station proves the password with SAE (hash-to-element, group 19) and joins each access
  point the strongest way it offers. The driver holds a point made from the password, never the
  password (`docs/network/wifi-wpa3.md`).
- **The way back**: after a loss the station listens every 3 s for 10 minutes, only on the channels its
  network stood on, and joins what it just heard.
- **A login password** (RFC-0138 part 2): set, changed and removed in Settings, asked at the greeter,
  kept as one memory-hard credential in the vault. Five attempts are free, then each one waits; a
  restart does not shorten the wait. sessiond sees a one-use grant, never a password.
- **Settings' passwords page**: what the vault keeps, shown, copied or deleted. Showing and copying ask
  for the login password; a shown secret goes after 30 s, a copied one leaves the clipboard after 60 s
  and never enters its history. The eye on a WiFi network's page works.
- **A damaged block of the store costs at most what was written into it** (RFC-0139): two superblocks,
  two copies of what matters, a scan that says what it found and heals it. A store that cannot be
  written says so instead of pretending the file was never there.
- **Lanes**: `ci-os-statefs-damage`; `ci-os-wlan-sim` also silences the access points, sets a password
  and logs in with it at the second boot.

### Fixed - 2026-12-28

- **A DSL handler written after a component is an error** (NX0411). It used to be dropped in silence:
  the control did nothing, and an effect on its event ran by itself at the start.
- **Enter signs in at the greeter**, as its hint says, and the password field has the keyboard at once.
- **A field that returns with a service's answer takes the keyboard**: after a refused password the next
  try is typed at once. app-host presented answers on a second path that skipped `.autofocus`; there is
  one path now. A press into a text field is traced like every other press.
- **The desktop no longer stops when a network driver dies**: an app that asked for the radio's driver
  just after its death never got an answer and waited for good (three of four board starts). The network
  service answers every call now, also when what it was to hand over is gone (RFC-0105 §2).
- **A round control has a round hover**, also inside a larger touch target (the greeter's arrow).

### Added - 2026-12-27 (WiFi: joining a network, and its page in Settings)

- **The WiFi chip joins a WPA2 network**: `wifid` carries out what the station decides, in the order
  recorded from the stock system: the network's address, the keys in the chip, frames both ways, new
  keys while it runs, gathered frames. On the board: joined 0.1–0.2 s after the wish, by itself
  after a reboot (`docs/network/wifi-packets.md`).
- **Two network devices in one stack** (RFC-0137): cable and radio each have their own lease, a socket
  lives on one of them, and the cable leads while it is plugged in.
- **One place for secrets** (RFC-0138): the vault in `keystored` holds a network's passphrase and key,
  sealed; settingsd holds the known networks without them. Using an item and showing it to a person
  are two rights. The seal's root is software for now, and nothing shows a saved passphrase yet.
- **WiFi in Settings, the top bar and the Control Center**: networks in reach with signal and
  security, join with a passphrase, forget, one switch. All three read one state from the driver's
  events; none asks repeatedly. What cannot be done yet is greyed out.
- **A simulated radio on QEMU** (`wlansimd`, lanes `wlan-sim` and `wlan-sim-again`): the join from
  Settings, the default way's move both ways, a killed driver's return and the join after a reboot,
  with no name or passphrase in the log.

### Fixed - 2026-12-27 (what the real chip showed)

- **A burst no longer ends the WiFi driver**: more than 64 KiB waiting is read in parts, and a packet
  cut by a read's end goes on in the next one.
- **A goodbye that ends an old connection is not taken for a refusal**: the station stays with the
  strongest access point instead of trying weaker ones.

### Added - 2026-12-26 (the WiFi radio runs and lists the networks in reach)

- **The board looks for networks by itself**: after the chip's start `wifid` listens on every channel
  its country allows, 120 ms each, and says how many networks and access points it heard, on radar
  channels too (`wifid: scan done (…)`). It sends nothing. While no network is joined it looks again
  after 5 s, then after longer gaps up to 80 s. On the board: 38 channels in 4.9 s, the strongest
  access points within 6 dB of the stock system's values. Joining is the next step.
- **The radio's code is held to its reference**: channels, calibration, transmit limits and the scan
  commands write exactly what the openly licensed driver writes, compared on made-up registers in
  12 cases (`chip/oracle/`). Its tables lie as numbers with their provenance in `chip/tables/`.
- **A firmware that stops is named**: `wifid` asks the chip before it ends, so its last line says
  `Halted` with the firmware's number instead of the part that no longer answered. The first board
  run needed it: one bit of the bus interface made the chip refuse every command above one block.
- **`nexus-wlan` can be told that a radio only listens** (`station::Radio::asks`): every stop is then
  long enough for a beacon.

### Fixed - 2026-12-25 (the board cycles of the WiFi driver)

- **A boot could stand still without a desktop.** statefsd's first refused write asked init for the
  way to metricsd while init waited for statefsd. Services init waits for no longer ask it for a
  route: policyd, statefsd, ingressd, updated, logd, rngd and metricsd use declared legs, refusals
  are counted by one message without an answer, and a host test walks the chain
  (`wait_chain_tests.rs`, RFC-0093 §4). policyd's and statefsd's refusals reach metricsd at all now.
- **A service init gave up is said to be gone.** Asks for its route were held for good, and the
  asker with them; they are answered `STATUS_STALE` (RFC-0093 §1).
- **The WiFi chip survives the change to 1.8 V**: the SD host stops its clock for it, and the chip's
  reset takes its supply away (RFC-0106). Before, the chip held the bus and answered nothing.
- **The WiFi chip starts at the first try**: what the card says about the command *before* no longer
  ends its start (it is counted: `missed=`), and after that change the clock runs for the
  specified 1 ms. One start of nine failed there and was repaired by the next open.
- **The exit storm no longer counts other people's threads**: an app opened during it is told from
  something left behind by running the storm again, which the log says.

### Added - 2026-12-23 (the network's speed is a number)

- **`nx net perf <uart.log>`**: one TCP connection's rate each way, the answer time, the CPU cost per
  megabyte and the idle wakes, in one line and beside the stock system's values on the same path
  (`docs/board/measurements/net-reference.toml`). The harness reads it against `nx lab bulk`, which
  now streams either way, in the lane `net-kill` and on a board image that names the desk;
  `nx ledger series add` keeps the values per board cycle.

### Added - 2026-12-23 (WiFi: the bus to the chip)

- **The SD controller core speaks to an SDIO function** (`storage_sdhci::sdio`): from CMD5 to an
  enabled function in the fastest mode that needs no tuning, one register or one buffer per command,
  the card's interrupt. A host test replays the stock system's recorded start command for command.
- **A driver reaches a function in another process through a shared ring** (RFC-0135,
  `nexus_driverkit::sdio`): operations go in sequences, not one message each; the host side checks
  every one against the function's window before the card sees it.
- **The board's WiFi chip has a driver process** (`wifid`) behind the owner of both SD hosts
  (`sdhostd`, ADR-0114): init grants the page the hosts share to that one service from the tree
  (`init: sdio plane from tree (`), socd powers and resets the chip as part of the host's bring-up
  (RFC-0106), the firmware runs and answers a command. Either process may die: init brings it back
  (`scripts/check-wlan.sh`). It carries no traffic yet.
- **Memory a driver named to its device dies with its last holder** (`DmaVmo::drop` closes instead of
  destroying): a client that still maps the shared object keeps it.
- **Network drivers share one service loop** (`nexus_driverkit::netring::shell`,
  `nexus_ipc::netdev`); emacd and virtionetd keep only what is their device's.
- **The public WiFi firmware runs on the board's chip** (measured on the stock system: scan, join,
  traffic; `docs/board/measurements/2026-12-23-wifi-public-firmware/`), so it is the one we ship.
- **The chip's host side** (`wlan-chip`, host-tested): power-on and preparation as the stock driver
  wrote them on the bus, the firmware's download, commands and events. An image is loaded only when
  its digest is listed for the chip's cut (ADR-0116; `docs/network/wifi-chip.md`).
- **An 802.11 station for any chip** (`nexus-wlan`, ADR-0115, host-tested): scan, choice of the
  network, join, the WPA2 key handshake and its renewals, protected management frames, a channel
  switch, the country's rules from the public database, the order of received frames, and the state
  record the surfaces will read (RFC-0136). Proven against a model access point in an air that loses,
  repeats and delays, and against a handshake recorded from an independent implementation.

### Added - 2026-12-22 (a dead driver's device writes into nobody's memory; the network driver comes back)

- **A driver claims its device before it names memory to it** (syscall 79 `device_claim`, RFC-0134,
  ADR-0109): only after its own reset was read back, and only the claiming process gets bus
  addresses. Memory a dead driver had named stays out of the pool until the next claim frees it
  (`KINIT: device orphaned (`, `KINIT: device claim (… freed=)`, `KSELFTEST: device tenure ok (`).
  Before, it went back at the reap while the device kept running. Every driver of the fleet claims;
  a `Tenure` value the claim returns is what the address calls take, so naming first does not compile.
- **init restarts a network driver that died** (`virtionetd`, `emacd`): the stack keeps its address and
  sockets, confirms the lease and goes on. `just ci-os-net-kill` ends the driver under an 8 MiB
  stream with its device running; the stream arrives whole (`scripts/check-net-restart.sh`,
  `nx lab bulk`).
- **emacd releases a held reset before its first register read**: a read of the MAC while its soft
  reset is set stalls the bus and hangs the board. The reset keeps the ring bases, so emacd clears
  a dead driver's bases itself before it claims.
- **emacd resets the MAC again at the first link up** and programs it only then: a MAC reset before its
  PHY gives the clock receives and never sends. A restarted driver hit this every time; a cold start
  had the same order and passed on timing.

### Changed - 2026-12-22 (WiFi measured)

- **The board's WiFi chip is a softmac** (measured on the stock system: bus, firmware, one join). One
  service will own the page its host shares with the microSD host (ADR-0114).

### Added - 2026-12-20 (Erscheinungsbild: icon styles, folder colour, one theme truth)

- **App icons take the style picked in Settings** (Standard, Dunkel, Glas, Getönt), tinted with
  the live accent: a Rams icon is baked as per-role planes (tile, rim, ink, accent, ground) and
  coloured per style at paint time with one source-over per pixel (`ShapeKind::Planes`, 1.85×
  a sprite of the same icon). Below 24 px an app's micro icon is drawn (the window chip, 22).
  Every app ships `icon.svg`, `icon.micro.svg` and `icon.symbolic.svg`; the build gates them and
  proves every bake against the direct render (`icon-guidelines.md`, RFC-0056 amendment).
- **Folders take the folder colour picked in Settings**: one design folder for Stash's rows and
  tiles and the Settings tiles, fitted by aspect, two coloured planes; "Akzent" follows the live
  accent. The old catalog `resources/app-icons/` is gone.
- **Settings shows what the system is set to**: the mode, the accent, the icon style, the folder
  colour and the material are read from the device env — the Control Center switches the mode
  and Settings follows, and back; no second truth in the app's store. "Automatisch" is drawn
  disabled. A tenth accent, Karmin `#d4183d`, sits beside Rot.

### Fixed - 2026-12-20 (accents)

- **Teal, amber, graphite and every newer accent paint their own colour**: app-host's accent
  token tables held five entries while the palette has nine — any later accent fell back to blue.
  The tables are sized by the palette now (a test walks every accent in both modes and solid).
- **Teal is the default accent** (settingsd, windowd at boot, theme tokens); the built-in blue
  stays a choice and is written as `"blue"`.

### Added - 2026-12-20 (Super+Space opens the search)

- **Super+Space opens the shell's search and closes it again**: a new registry entry
  (`shell.search`, category `system`) rides the path the capture keys take — inputd sends it on
  the key channel, windowd's key gate passes it, the desktop surface hears `SearchKey` (RFC-0095
  amendment). The shell binds it in its view, one handler at a time. Settings lists it under
  Tastaturkurzbefehle › System.

### Fixed - 2026-12-20 (Settings: key caps, a small window's sidebar, Ethernet off)

- **The shortcut window shows every key cap**: the arrows and the ` · ` between the alternates
  were not in the baked glyph atlas — every tiling chord read `Super+Strg+?`. They are baked
  into every Latin face now; a test walks every label of the registry in both languages.
- **A small window's sidebar scrolls**: a wheel notch went to the FIRST scroll layer under the
  pointer — in a quarter window that was the content pane the sidebar overlay covers, which
  takes no notch. It goes to the topmost uncovered layer now (`band_math::wheel_layer`).
- **Ethernet switched off shows no address**: the stack holds the last lease's address while the
  interface is off or without its link (to confirm it at the next up); the page showed it as if
  in use. The record carries no address, gateway, servers, lease or speed then — only the
  hardware address stays.
- **Settings names the OS version of the last release, 0.0.3** (device info and the properties
  pane); the device info's other rows stay placeholders until a system-info query exists.

### Fixed - 2026-12-20 (Stash's bars, its sorting, the tile preview)

- **Stash's bar items stand side by side**: a view branch with several children is a column
  (the runtime wraps them), so the `if` holding Verschieben and Kopieren — and in the trash
  Wiederherstellen and "Endgültig löschen" — stood them one over the other. One item per branch
  now; a host test lays the bars out and asks for one row.
- **Stash's sort buttons sort**: `svc.files.list` sorts by `"size"` too (it fell back to the
  name) and takes `descending` as its last argument (the direction never reached the service);
  folders lead in either direction (`file_filter::listing_order`, host-tested). The direction
  button is lit while descending; a sort button pressed again returns to the name.
- **The tile preview lies over the windows**: the desktop shell painted the zone a release would
  take on its base, under every window — a large window hid it. Each zone's pane is lifted
  above the windows (`.lift(dock)`); the rest of the band lifts nothing.

### Fixed - 2026-12-20 (the control center kept its switches)

- **A wait on the reply inbox no longer takes another call's answer**: an app's service calls go
  out without waiting and share one reply inbox; the few exchanges that still wait (the clock's
  minute, the app record, the clipboard's chord, the network page's lease end, the screenshot's
  name) took the FIRST message there. When the clock's minute fell on the control center's mode
  switch, the clock took settingsd's answer, the switch's call never ended and every later
  settings call of the shell waited behind it: the control center could neither switch back nor
  change light/dark (board, 2026-12-20). A waiting exchange now starts only while no call is in
  flight; otherwise its work is owed and runs on the reply that leaves the table idle — never on
  a timer — and the close writes the app record waiting for the state service alone. The
  `apphost: ui wait` line counts the deferrals (`deferred=`).
- **A window tiled to a narrower zone at the same height no longer freezes**: a re-create at the
  height the surface was made kept the store it held, width included — the full screen's
  1648-wide store went with the right half's 960-wide create, windowd refused it as malformed
  and the refusal, its nonce unread, never reached the app (Stash froze without a surface on the
  board). The ask is clamped to the surface's width (`test_reject_*`), and windowd now says a
  malformed create (`WINDOWD: surface create FAIL (malformed)`).

### Added - 2026-12-20 (search in Stash and Settings, Stash's selection, delete with undo, paste)

- **Search as a list filter** (RFC-0133; the design artifacts' search): the window kit's
  `WinSearchBar` with "Abbrechen" and a scope track, `WinEmptyState`, `WinAppToast` (an action
  such as "Rückgängig"), and `FindStore` — the field, the query and the last five searches,
  remembered across launches (`@persist`; named `find*` because store names are program-wide and
  the shell has its own `SearchStore`). Stash filters the open folder by name and by kind (Alle,
  Ordner, Bilder, Videos, Dokumente, Audio — the mime table's classes), with recent searches as
  chips; Settings gets a search mode that filters its twelve areas, with recent searches,
  "Häufig gesucht" and the hit count. "Überall" / "In diesem Bereich suchen" are drawn disabled:
  no global search yet.
- **Stash selects many files**: a tap selects, Ctrl+click or selection mode toggles, a press held
  480 ms enters selection mode (the new trigger `LongPress`; a node that declares it hears its
  `Tap` at the release), circles toggle; the selection is a list of full paths
  (`FileEntry.path`). The action bar appears with something to act on: the selection bar (count ·
  Verschieben · Kopieren · Teilen · Löschen · Mehr — the actions as icons alone, each named for
  assistive input; the kit's items are now one line, 36 px tall, so the bar fits a half-width
  window with both side panes open), inside the trash Wiederherstellen
  and "Endgültig löschen", which asks once; the paste bar holds what Verschieben/Kopieren took
  while the user browses. Properties show one file's facts or the selection's count, total size
  and oldest date; the counter says "N von M ausgewählt".
- **Many files at once** (`svc.files.trash`, `restore`, `purge`, `copyInto`, `moveInto`,
  `summary`): app-host loops over vfsd's operations under the effect replay rule (at most 64
  paths, an item that fails never ends the batch, a clash gets " Kopie" before the extension and
  nothing is overwritten). The trash writes where each entry came from (`/Papierkorb/.origin/`),
  so "Rückgängig" and Wiederherstellen put it back (a home without the trash folder gets one);
  the record is untrusted when read back (`test_reject_*`). vfsd reads a small home file whole with a new op, `OP_READ_TEXT` (17) —
  the record's read path; no new authority. One marker per batch, numbers only
  (`files-batch` group).
- DSL: the list operations `contains`, `without`, `mru`, `matches`; `device.pressCtrl`.
- Stash's move dialog, the idle action bar and the old search strip are gone. Three DSL doc
  examples that no longer compiled compile again.

### Fixed - 2026-12-19 (the launcher's hits at once, its grid from the top left; the taskbar under a fullscreen window)

- **A search shows its hits with the key that asked**: a service's reply arrives on a wake that is
  no event, and that wake presented the base alone; what only the loop's tail draws — a motion
  layer's rows, a band, the motion — waited for the next event. The compact launcher (always a
  motion layer) and the touch sheet showed each key's hits one key late, an emptied field the
  last hits. The wake now asks the compositor's frame pulse for a change only the tail shows
  (`tail_owed`: a motion layer's changed rows, a band to fill, the motion — never a debt that
  stays, such as a motion layer without a place), and the pulse runs the tail. A change inside a
  motion layer also redraws the bands' rows there: the compact launcher's grid is a scroll layer
  in its motion layer, and a tile the search removed stayed while the rows kept their count.
- **The paged grid fills each page from its top-left corner**: the rows start at the top, the
  cells of a row at the first column — five apps are one row at the top left, not centred
  (operator decision 2026-12-19, desktop full launcher and tablet).
- **A fullscreen window keeps the desktop base beneath it**: the window order dropped the base
  with the covered floating windows, and on the desktop a fullscreen window ends above the
  taskbar, so the taskbar's rows went black. The base stays in the order (and in the hit order,
  so the taskbar takes presses) and draws only its rows outside a fullscreen window at rest
  (`body_ink::outside_rows`, `scene/base.rs`) — under the window it showed through the glass; the
  scene leaves it out when the windows cover the whole display (`occlusion::cull`) — a fullscreen
  window on a tablet, which reaches the bottom.

### Changed - 2026-12-19 (the launcher: search, pages, the whole screen; reduce transparency keeps the order)

- **The launcher's search field takes focus**: a tap shows the cursor and typing filters the
  apps. An inline `on Change` beside a field's bind won the press; the checker now refuses it
  (NX0417), the handler sits on the wrapper. The search filters the launcher alone: the store
  keeps the apps (dock, taskbar, desktop icons) and the launcher's hits (`found`) apart — one
  shared list made each key re-filter the taskbar and the desktop, and its loading flag emptied
  the icons under the compact launcher's glass, which blurred again on every key. Still open
  (board, 2026-12-19): the full desktop launcher filters right, the compact one does not, and the
  touch launcher keeps the last hits when its field is emptied.
- **The full launcher pages a measured grid** (design artifacts: launcher §11): one list with
  `.cells(144, 154)` — the layout engine fits the columns and rows a page into the box it gets
  (8 × 3 on the 1920×1080 desktop), rows centred, exactly as many pages as the apps fill, at
  least one, the dots also for one page. The track tells the store its page and page count
  through the new `PageChange` trigger (`device.pageIndex` / `pageCount`), which replaces
  `PageNext` / `PagePrev`; its extent is whole pages.
- **The full launcher covers the screen** from top to bottom, behind the top bar and the dock
  (`.overlay(page)`): the bar's pills stay above it and take presses, the touch dock's nav row
  stays above it (`.lift(dock)`); the touch sheet reaches the bottom edge. The shell paints its
  top bar last (the column's last child, lifted), so the bar lies over the sheet in the surface
  too; windowd composes its bar strip again only where no lifted region of the base holds the bar
  already (`bar_in_a_lifted_region`) — a sheet that found no room for its own layer drew an
  empty, doubly tinted band where the bar should be.
- **The on-screen keyboard stays above the shell**: windowd composes it after the shell's passes
  (its lifted regions, the bar, its front layers — scene pass 2d) and the shell owns no point the
  keyboard covers (`shell_band::keyboard_takes_point`): the touch launcher's sheet, which now
  reaches the bottom edge, hid the keys.
- **Reduce transparency keeps the stacking**: the solid theme declares the glass regions with the
  new plain material (`MATERIAL_PLAIN`) at the same levels, so panels, the dock and the launcher
  stay over the windows as under glass — only the blur is gone.

### Changed - 2026-12-18 (the top bar's panels as the design artifacts draw them)

- **The network panel**: "Kabel" over the Ethernet row — in use it says "Verbunden · speed ·
  address" from the stack's lease event, otherwise whether the cable is in — then the WLAN switch
  and the WLAN list ("Verbunden", "Verfügbare Netzwerke"); with WLAN off a card says so and the
  list takes no taps. The redundant "Nur Kabel" tile and its state are gone.
- **The Control Center's WLAN and Bluetooth tiles are split**: the circle switches the radio, the
  rest of the tile opens the connection list in the same panel (back, switch, list), which slides
  in from the trailing side — the new motion token `slideInline` (14 px, glide, `quick`), the side
  entrance for pages pushed inside a surface; back shows the tiles at once; the
  Bluetooth list shows the user's devices and the ones in reach (demo data). Tiles stay neutral,
  only their circle takes the tint.
- **The sound panel** (292 wide): output and input devices as connection rows ("Aktiv · …"), the
  volume card with the mute button.
- **The battery's "Kein Standby"** is a text row with a switch; the energy profile keeps its radio
  rows.
- **Settings links** at the panels' foot ("Netzwerk-Einstellungen …", "Ton-Einstellungen …",
  "WLAN-/Bluetooth-Einstellungen …") close the panel and open Settings on its start page
  (`svc.shell.activate("settings")`); a deep link to a page is RFC-0132 (draft, TASK-0122B).

### Fixed - 2026-12-18 (the top bar's calendar shows today, the mail group as drawn)

- **The calendar opens on today's month with today marked**: app-host's clock raises
  `CalendarEvent::Month` for the month before, today's month and the month after — the grid in
  Monday-first weeks with the neighbouring months' days, the title in the locale's calendar — once
  the time is known and again when the date or the locale changes. The shell lays the cells out in
  seven columns (`CalMonth`); the three authored months and their i18n titles are gone. The
  appointments are still demo data.
- **The stacked mail notification shows a second card behind it**: a whole card, 8 px narrower on
  each side and 8 px lower, whose rounded lower edge shows below the front card — no longer a band
  under it.

### Fixed - 2026-12-18 (the lock screen as the design artifacts draw it, RFC-0109 amendment)

- **No dark band over the greeter**: windowd composites the desktop's top strip over the windows
  only while a session's shell owns the desktop; the greeter's strip was drawn twice (its tint
  doubled).
- **The keyboard covers the login**: the greeter lifts nothing above the windows (`Lift::Nothing`,
  one rule for the paint and the pointer); its field and power buttons no longer sit over the
  keyboard band.
- **The clock and the login enter on screen**: the new transition tokens `dropIn` (the clock, from
  10 px above on the glide curve) and `riseIn` (the login, from 14 px below and 0.985 on the
  spring); the desktop's motions start with the first frame after the reveal ack
  (`STATUS_REVEALED`), never behind the boot splash.
- **The clock sits where the artifact puts it** (64 px from the top on a 1080-row screen), under a
  status bar that is a mockup without function: the bell, the cable, the speaker, the battery —
  the status-only right behind it is TASK-0139 P3.

### Added - 2026-12-18 (the bus on a real link — TASK-0331 P1, ADR-0107/RFC-0128/RFC-0105 amendments)

- **`nx lab peer`** (`just lab-peer pin|init|env|run|judge`): a second bus device as a process on
  the desk — the bus's own core over LAN sockets with a random lab key under `build/`. It runs
  the ladder against the board (discovery by the group, the session, 262144 bytes each way, a
  traced resolve, a refused right), plays a stranger, and writes a summary; `judge` requires that
  the board's trace and the summary describe the same boot and prints no id or address.
- **The shipped policy names no remote principal.** Rows reach an image only through the
  build-time overlay `NEXUS_REMOTE_OVERLAY` (remote tables only, a private `cidr` required, no id
  the policy names; a bad file fails policyd's build). The 2-VM lane's two rows moved to
  `policies/overlays/os2vm-remotes.toml`.
- **The board's MAC passes every group frame** (its hash words all ones, read back as
  `emacd: rx filter (`); the stack drops a datagram to a group no socket joined.
- **The selftest's board step**: with a lab peer built in, the 256 KiB transfer and the ping over
  Ethernet; without, `SELFTEST: bus real link skipped (no lab peer)`. `scripts/board-test.sh`
  section 3e judges it. The diag sink moved to `dsoftbus-core`.

### Added - 2026-12-18 (TLS on the device — TASK-0194 P2, ADR-0112, RFC-0129 amendment)

- **fetchd** (ADR-0112): the process that owns outbound HTTPS for a caller without a connection
  of its own. One GET per request, answered in one frame (status, HTTP status, connect /
  handshake / total ms, a body of at most 8168 bytes). The caller is the kernel's sender and
  needs `net.fetch`; frame, capability, URL, trust set, pin entry and trusted time are checked
  in that order before any stack operation; one fetch runs, four wait, the next is `BUSY`; an
  accepted request gets exactly one answer within 20 s.
- **The device's seams** for `nexus-tls`: `nexus_net::client::SessionIo` (the stack's TCP socket
  as a stream), `nexus-tls-os` (entropy from rngd, never partial; time from timed, unset is no
  trusted time; the trust set from `pkg:/trust/tls/`).
- **The trust set is an image input**: `build/trust/tls/{roots,pins}.bin`, packed as the `trust`
  bundle (two empty bundles when absent — such an image reaches no host). The repository holds no
  root and no private key. `nx trust tls bundle|check|lab-init` and `nx lab tls` (a lab PKI with
  three hosts that verify and four that must be refused, served by an independent TLS
  implementation that counts handshakes and requests).
- **Proof**: `just ci-os-dhcp` — `SELFTEST: tls fetch ecdsa|ed25519|rsa ok`,
  `SELFTEST: tls reject bad_chain|name_mismatch|expired|unpinned ok`, the lab server's count of
  exactly three requests, no host, address or URL in a `fetchd:` line; the board ladder judges
  the same markers over Ethernet (`skipped` for an image without a lab endpoint).

### Fixed - 2026-12-18 (the dependency gate saw no nested crate — RFC-0009 amendment)

- `just dep-gate` and `make dep-gate` matched a forbidden crate only at the root of a service's
  tree: the pattern lacked the tree's `─`. Corrected, read over normal and build edges, and an
  unresolvable graph fails; a rescan of every listed service found no forbidden crate.
  `os_bound_libs` is gone (fetchd links the TLS libraries).
- **A frame keeps the driver's number across a switched-off interface**: the stack's device
  numbered received frames without those it gave back unread while the switch was off, so the
  net-lease chain paired every later DHCP frame with another one's driver line (the board check
  went red after a switch off and on with foreign DHCP broadcasts in between). Pinned by
  `test_reject_frames_while_admin_down`.

### Added - 2026-12-17 (the network on screen and its switch — TASK-0139, ADR-0111, RFC-0105/RFC-0078 amendments)

- **An app hears the network through its own stack session** (ADR-0111): the routing table's
  `events` column names an endpoint pair execd mints for an app granted `nexus.permission.NETWORK`
  (bundle types `settings` and `shell`); app-host holds the session and raises
  `NetEvent::Changed(List<NetIface>)` at mount and after every link or lease edge that changed
  the record. No `svc.net.*`, no poll.
- **Settings › Connections › Ethernet** shows state, address, router, name servers, addressing
  and lease end, speed and hardware address from that event; **the shell's connection dropdown**
  says "cable connected" from the same event.
- **The interface's switch is a settings key with a write capability**: `net.ethernet`
  (`on|off`), set only by a sender policyd allows `net.configure` for (`STATUS_DENIED` otherwise;
  the app sees `Err(4)`). The stack follows the key by a watch — held until its first value —
  and enforces off itself: one park of the DHCP unit, the address kept, no frame in or out.
- **The stack's level**: `IF_INFO` v2, the `LINK` event, and one `net: state …` line per level
  it can tell apart (classes and counts, no address); **`nx net status [<uart.log>]`** decodes
  them with the stack's own codec, and the lanes and the board check run it.
- **Proof**: `SELFTEST: net config denied ok` in the ladders; the board ladder requires
  `net: admin up`, the shell's event pair and `apphost: net applied`.

### Added - 2026-12-17 (network time and the board's RTC — TASK-0299 P1/P2, TASK-0330 P11, RFC-0131, ADR-0110)

- **`time-syncd` owns every time source, `timed` holds no hardware** (ADR-0110): the RTC read once
  at boot (QEMU's MMIO RTC, the board's power-chip RTC over i2cd), then SNTP through netstackd's
  socket contract. Server order: the `time.server` setting, the lease's time servers (option 42),
  then `pool.ntp.org`; the retry is a declared protocol deadline. The RTC is written once after
  the first network time, at the next whole second, and read back.
- **One door into the clock** (RFC-0131): `timed`'s `OP_SET_WALLTIME` behind policyd's `time.set`,
  bounded step and slew, a floor that rejects an RTC's reset value; `OP_CLOCK_STATE`, and
  `OP_AWAIT_WALLTIME` so a reader waits for the anchor instead of polling.
- **`i2cd` drives every enabled controller** on one notify endpoint (the kernel's frame names the
  line), and a chip's function child (the power chip's RTC) is admitted only inside its register
  windows under its own class (`i2c.rtc`). `pmic-rtc` is the pure codec of the power chip's RTC.
- **Lanes**: `nx lab sntp` answers the QEMU lanes' SNTP (`SELFTEST: walltime net ok`); the board
  requires the RTC read or its reported reset value, network time and the RTC write.
- **Lock sites** (TASK-0330 P11): a lock held or waited on past its class's budget names where it
  was taken (`at=<file>:<line>`).

### Fixed - 2026-12-17 (the sites the board named — TASK-0330 P11, RFC-0102/0106)

- **A wake takes one run-queue lock, not one per hart**: `Scheduler::purge` follows the task
  record's owner word to the hart that holds the task; a steal reports its move inside the locks
  of the move, so the word is true where it is read. Board: thread hold 153 → 18–69 us, the timer
  table's hold 259 → 33–115 us, the wake's enqueue 5.3 → 0.8 us mean.
- **The kernel's lock takes in arrival order**: `RankedLock` is a ticket lock (one atomic add, a
  wait that only reads); `try_lock` and the bounded take never join the line. Board: a waiter for
  an address space was passed for 275 us while the longest hold was 47 us; now 21–25 us.
- **socd and a register that reads zero**: the power chip's I2C bus word reads as zero whatever
  it holds, so its bring-up failed its own read-back. The table lists such a word as write-only;
  every other register keeps its read-back.
- **A selftest that depended on the schedule**: the reply-inbox probe compared two threads'
  channels although one could end, and free its slots, before the other began; both now hold
  theirs at once.
- The board's allow-list no longer carries `SELFTEST: walltime rtc FAIL`.

### Added - 2026-12-14 (the board's Ethernet and entropy — TASK-0138 P1/P2, TASK-0194 P1, RFC-0105/0130, ADR-0108)

- **`emacd`**: the board's Ethernet MAC as a driver process beside virtionetd: MMIO, IRQ, DMA rings,
  the PHY over MDIO, the link word with a generation, the interrupt completed only after a drained
  pass; the MAC address from the tree or the identity EEPROM (ONIE TLV, `nvmem`), never printed.
  Init grants the net plane to the driver whose device the tree names; one net driver per boot.
- **`i2cd`**: one owner of the SoC's I2C buses (RFC-0130): a bounded queue, one deadline, NAK and
  stuck-bus answers, every transfer checked against policyd by the asker's kernel id.
- **netstackd's configuration role**: link edges park and resume the DHCP unit (no cable, no stack
  wake), a held address survives a flap and leaves only by expiry, NAK or another lease; `ADDR`
  carries its cause; `RESOLVE` answers A records through the lease's name servers.
- **rngd as a pipeline** (ADR-0108): the SoC's TRNG on the board, virtio-rng on QEMU, health tests
  with a discarded startup window, a SHA-256 conditioner and a fast-key-erasure generator;
  `rngd: ready` only once seeded. Init grants device planes before it resumes their owners.
- **Board gates**: the network and entropy lines are required on the board, the entropy entries are
  gone from its allow-list, and the selftest's board net step resolves a name.
- **The net-lease chain** (`tools/nx/chains/net-lease.txt`, `scripts/check-net-lease-chain.sh`):
  every link up's lease hop by hop with times — stack and driver hops numbered alike, each answer
  paired with its request by transaction id, the stack's and the driver's sum of each frame
  compared, the pass that saw a frame named — checked in the QEMU lanes and by `board-test`.

### Fixed - 2026-12-16 (TASK-0138 P2)

- **Shared-buffer cache maintenance by range**: `MappedMem::clean`/`flush` admitted only ranges
  whose offset was a multiple of their length (the word predicate), so on the board most packet
  buffers were never written back or dropped and the MAC and the CPU read different bytes (old
  transaction ids, repeated frames, lost answers). `nexus_abi::within` admits any range inside the
  mapping; emacd names a refused range as `emacd: FAIL (step=cache-range)`, a red on the board.
  Measured by the MAC's own counters against the driver's classes
  (`docs/board/measurements/2026-12-14-ethernet-entropy-clock/`).
- **Receive interrupt on the board MAC**: emacd wrote 0 (no mitigation) to the receive mitigation
  register, a word that holds receive done set so no acknowledge clears it; the driver masked the
  bit and every answer waited 3 s for the silence read. emacd writes the stock word (64 frames,
  120 us), and acknowledges only status bits that read set; answers are read by their interrupt
  within a millisecond, the net-lease chain shows 0 WARN.

### Added - 2026-12-14 (TLS on the host — TASK-0193 P1, RFC-0129)

- **`nexus-tls`**: a TLS 1.3 client library for the process that owns the connection (no TLS
  service). rustls without default features over our own pure-Rust provider, with entropy and time
  injected. The verifier (bounds → parse → path at the injected time → name → SPKI pins on the
  validated path), the trust store and pins from bounded bundles, one stable label per refusal.
  `TlsStream` drives rustls's sans-IO client over `nexus_net::TcpStream` with bounded buffers.
- **`fetch`**: an HTTPS GET step machine without a clock (redirects returned, not followed) and a
  bounded HTTP/1.1 response parser.
- **Dependency hygiene** (RFC-0009 amendment): `ring` and `aws-lc` are forbidden in the OS graph;
  `just dep-gate` and `just diag` check both libraries against the OS target.
- **Measured**: the board's Ethernet MAC, the SoC's TRNG and RTC under the stock system
  (`docs/board/measurements/2026-12-14-ethernet-entropy-clock/`).

### Changed - 2026-12-11 (the device bus on two machines — TASK-0331 P0, TASK-0024/0030/0038/0040 P1)

- **One session path** (RFC-0128): dsoftbusd waits in one service loop (server, socket events, one
  timer for three declared deadline sources); QUIC-v2 over UDP is the bus's only OS transport — the
  TCP session path, the single-VM self-talk path, the proof-boot HOLD and the IP-based roles are
  deleted. The sans-IO transport core in `dsoftbus-core`: Noise XK with explicit packet nonces
  (`nexus_noise_xk::PacketCipher`; the handshake steps are transactional, so a forged MSG2/MSG3 is
  dropped instead of aborting), RFC 9002 recovery, NewReno, pacing, 10 s handshake give-up, 30 s idle,
  no keepalive.
- **Discovery that refuses before it trusts**: multicast through the new socket op `UDP_JOIN`
  (RFC-0105 §2); self-certifying device ids; announce schedule, peer TTL and connect backoff as
  deadlines; token buckets refilled on arrival; admission by policyd before any session state —
  remote devices are policyd principals (`[remote."<id>"]`, `OP_REMOTE_EVAL`, ADR-0107).
- **Across two nodes**: the mux carries bytes and an OPEN trace context (one trace id on both
  nodes); `obs/logs` and `obs/metrics` (metricsd `OP_SNAPSHOT`) are paged bus services under the
  principal's rights and a per-principal bucket; `bus/diag` measures transfers.
- **The 2-VM lane runs the one image** (`scripts/build.sh` + `scripts/qemu-launcher.sh` per node)
  over the host relay `nx lab link`, lossy by default (every 13th bus-session frame dropped per
  direction); `just test-os <profile>` runs the profile's declared runner; `quic-required` and
  `ci-os-quic` are folded into `os2vm`; `ci-network` (dhcp + os2vm) joins `test-all`. Green with
  every phase: 256 KiB at 7.7 % loss (19–21 retransmits), the remote ladder, a cross-node trace,
  logs and metrics read under ACL and refused the other way, an intruder refused (acl, rate, msg1).
- **Fixed on the way**: bundlemgrd's delegated `bundle.query` checks were always denied (it lacked
  `policy.delegate`); a mux OPEN-ACK after the opener's FIN was refused (every request/answer stream
  reset); a mux credit leak (64 calls); the selftest could open a net session only once per boot.

### Changed - 2026-12-10 (network without polling — TASK-0375 P0–P3, TASK-0370 P1)

- **The network driver is a process** (`virtionetd`, RFC-0105 §1, ADR-0106): it owns the
  virtio-net device's MMIO, interrupt and DMA, holds a time right of its own, and hands the stack
  a device ring over one shared memory object (the new shared ring, RFC-0125, in the driver kit);
  the stack never holds a device capability. smoltcp reads and writes the device buffers in place.
- **Sockets are shared objects** (socket contract v2, RFC-0105 §2): control through `exchange`,
  readiness as one event ring per client session, TCP bytes read and written in place where
  smoltcp keeps them (an in-place RX window and a TX lease — one copy per direction, the library's;
  property-tested over 10 000 steps), UDP as record rings, loopback as a second interface.
  netstackd runs one service loop on frames, requests and smoltcp's own deadline — no 5 ms timer,
  no yield, no DHCP fallback by deadline (a declared address table for the 2-VM nodes).
  `nexus_net::client` is the one client library; ingressd, the selftest probes and dsoftbusd wait
  on socket events (dsoftbusd re-announces on a declared deadline while unconnected).
- **Measured** (QEMU): idle wakeups of netstackd ≈ 400/s → 0 and of ingressd ≈ 730/s → 0;
  client-visible TCP throughput 17.6 → 22.3 Mbit/s in 480-byte blocks and 84 Mbit/s with the
  window (headless). A new kernel line `KINIT: wake top` names the most-woken tasks per window.
- **Policy**: ping is `net.connect` to the port token `"echo"`; a port-0 UDP bind is a client
  socket that hears only admitted remotes; netstackd's seam refuses subjects without a profile
  (they had network authority); `ingressd` and `dsoftbusd` are the NIC-facing subjects (ADR-0061
  amendment), dsoftbusd has a full profile.
- **Fixed** on the way: a timer re-armed after a late-drained fire was refused on SMP
  (`NotifyTimer::arm_at` now always cancels first); the device ring's attach checks the ring
  layout so no ring can alias lent buffers.

### Changed - 2026-12-09 (every service waits on events: one service loop, no yield — TASK-0370 P0)

- **One service loop** (`nexus_ipc::service_loop`): a service declares its request endpoint,
  notify endpoints and deadline sources (kind, slack, `next`); one waitset and one one-shot
  timer at the earliest deadline, a fire runs everything due. A client's error never ends a
  service; a disconnected or defective endpoint ends it with a line and `exit`. 16 services run
  on it (samgrd, clipboardd, socd, packagefsd, rngd, sessiond, screencapd, timed, vfsd,
  bootctld, keystored, statefsd, updated, bundlemgrd, metricsd; abilitymgr with its freeze
  deadline). `IpcError::Timeout` is gone (`Stale` names a dead route target), `nexus_ipc::budget`
  is `route` + `exchange::send_blocking`.
- **Nothing yields any more outside the network stack, the bus and the selftest observers**: a
  halt parks on a word nobody wakes (`futex::park_forever`); gpud binds its completion
  interrupt before the first command and refuses to run without it; init owes a route reply in
  a bounded outbox and sends it when the client's queue is writable; timed answers
  `OP_SLEEP_UNTIL` from a deadline; vfsd answers a splice read after the fill (the client arms
  its VMO and waits, nobody polls a header); metricsd's retention writes are best-effort or
  blocking by class, the retry counts are gone; retry loops in the announce, policy eval,
  crash report and statefs busy paths are single waits.
- **Wait gate rules 5–8**: yields and hand-bound timers are held at
  `config/wait-not-poll-ratchet.txt` (may shrink, never grow); `IpcError::Timeout` and
  `nexus_ipc::budget` are retired symbols. blkd's trace timer is a re-armed one-shot.

### Changed - 2026-12-09 (the crates the old pin held back are current — TASK-0374 P2)

- **One generation of the crypto crates**: sha2 0.11, ed25519-dalek 3, curve25519-dalek 5.1,
  chacha20poly1305 0.11, hmac and hkdf 0.13, blake2 0.11 and snow 0.10.3 (the fix of its handshake
  rollback advisory). The kernel's page seal, statefs encryption and the Noise XK handshake use the
  in-out AEAD API. A known-answer vector signed with ed25519-dalek 2 is re-made byte-identical and
  verified under 3 — an image signed before boots after (`bootfmt`). The SBOM's serial number is a
  SHA-256 name-based UUID (version 8); sha1 left the graph.
- **The network stack is upstream smoltcp 0.14** (heapless 0.9): the vendored 0.10 copy and its
  patch are deleted; the stack speaks `core::net::Ipv4Addr`.
- **`config/deny.toml` without the pin's debt**: 6 advisory exceptions left (from 17), all host-only;
  no duplicate exception that matches nothing.
- **One toolchain without exception**: cargo-deny and the other installed tools build on the pin;
  the floating stable is gone from the install scripts, the container image and the dsoftbus test
  recipes.

### Changed - 2026-12-09 (the toolchain moves to the 1.101 line — TASK-0374 P0, P1)

- **One pinned nightly, `nightly-2026-11-07`** (rustc 1.101.0-nightly, the last of its line) in every
  place that names it: the web engine's compiler (1.99.1, edition 2024) and the held-back network
  crates are now within reach. The kernel lint builds `core` with the immediate-abort panic strategy
  (no longer a build-std feature); the `lint` recipe declares the `nexus_env` cfg it sets.
- **Every dependency sits where it is used**: cargo's new `unused dependency` warning is met by
  scoping, not allowing — device-only crates under `[target.'cfg(nexus_env = "os")'.dependencies]`,
  host-only under `"host"`, test-only as dev-dependencies, unused ones removed
  (`docs/standards/BUILD_STANDARDS.md`).
- Found by the new compiler and fixed: the loader's `boot::run` frame (~29 KiB) overran its 16 KiB
  stack and silenced its console mid-boot — the stack is 64 KiB with a guard on its floor checked
  before the jump; the kernel's `.data` starts 64-byte aligned; LLVM emits no small data, so the
  image tool passes `gp = 0` and the kernel applies its convention (one rule for boot payload and
  system bundles); windowd's title-bar rejection test sat in an OS-only `impl` and never ran — it
  runs now. About 160 lint sites fixed (`is_multiple_of`, `as_chunks`, `checked_div`, function-item
  casts, `try_update`); the guards that kept old forms for the previous pin are gone.

### Added - 2026-12-08 (the runtime uses every hart: locks that sleep, a heap with a magazine per thread, the compute pool on two words — TASK-0366 P1–P3; RFC-0124)

- **Locks and threads for every service** (`nexus-sync`): `Mutex`, `Condvar`, `Once`,
  `thread::spawn` → `JoinHandle`. A lock without contention is one atomic operation and no
  syscall; a contended one sleeps on its word and names its holder, which then runs with the
  waiter's time right. One algorithm on the device and on the host. Every thread has a control
  block named by `tp` (`nexus_abi::thread::Tcb`): its id, a reply channel, its heap words.
  Retired: `nexus_sync::SpinLock` — no userspace lock spins.
- **A reply inbox per thread**: the declared `@reply` inbox is the first thread's; any other
  thread that calls a service gets a reply channel of its own, minted at its first exchange and
  closed at its end. An exchange that names the shared inbox from another thread is refused, and
  so is a thread whose process may not mint. Route asks are serialised per process.
- **The service heap scales with the harts**: per size class a magazine in the thread's control
  block — an allocation pops, a free pushes, no lock; the central lists under the heap's `Mutex`
  are the exchange, a thread's end gives everything back. One atomic bit per block refuses a
  double free whichever threads are involved. A frame-arena scope belongs to the thread that
  opened it: another thread's allocations go to the base heap.
- **The compute pool on two words** (`nexus-workpool`): workers sleep on a job word, the caller
  on a done word; the pool holds no kernel object and runs the same code on the host. Removed:
  its two fences, `PoolError::{AbiFence, Abi}` (`AbiSpawn` is `Spawn`), the fence probes.
- Proof: `SELFTEST: thread lib ok`, `thread reply inbox ok`, `heap steady ok`, `workpool
  determinism ok`; bench lines `alloc scale`, `workpool scale` (read on the board); host:
  `nexus-sync`, `nexus-service-entry` (also under miri), `nexus-workpool` on real pools of 1–16
  workers. Reference: `docs/services/runtime.md`.
- Board (8 harts, a 64-window stress): every marker above green, no hang, no refused free, no
  poisoned pool; the pool runs a compute job 7.7 times as fast as one thread, the allocator
  serves 8 threads 3.5 times as fast as one.

### Added - 2026-12-08 (threads of a process: one capability table, a guarded stack and join, the wait on a word — TASK-0364 P2–P4; an exhausted budget is an event — TASK-0365 P4; RFC-0124, RFC-0120, ADR-0105)

- **A process owns its capabilities, its children and its identity; a thread is not a
  principal** (ADR-0105): the threads of a process use its one capability table under its one
  service id, a capability is transferred to a process and never into a thread, and a thread of
  a dying process reaches no table.
- **`thread_spawn` (75) and `thread_exit` (76)**: the kernel makes a thread's stack — a guard
  page below it, pages committed where they are touched, 16 KiB to 8 MiB, a size outside is
  refused — and takes it back at the join (`wait`). A thread starts with `tp = 0` and keeps its
  own. `exit` and a fault of any thread end the process. Library: `nexus_abi::thread::spawn(entry,
  arg, stack_bytes)` / `thread::exit(status)`. Retired: syscalls 7, 29 and 49, caller-made
  stacks and their canary.
- **`futex_wait` (77) and `futex_wake` (78)**: a thread waits while a 32-bit word of its
  process's memory holds a value, until a wake through that word or a deadline; a wake takes
  the waiters with a time right first. The kernel reads the word with no lock held, never
  writes it, and names it by the caller's address space — no wake crosses spaces. With the
  owner flag the word names the lock's holder, which runs with its waiter's time right until it
  lets go (RFC-0124 §3, RFC-0120's loan); an owner that is no other live thread of the process
  is refused. Library: `nexus_abi::futex::{wait, wait_for_owner, wake}`.
- **An exhausted budget is an event for the supervisor** (RFC-0120 `Watch`, op 6): the holder
  of a time right binds an endpoint to it and is sent one frame per episode when a reservation
  below it runs out; init holds a supervision right of its own, watches the root and names each
  task once per boot.
- Proof: `SELFTEST: thread caps shared ok`, `thread tls ok`, `thread join ok`, `thread stack
  bounds ok`, `thread stack guard ok`, `thread exit ends process ok`, `futex ok`, `futex
  refusals ok`, `futex owner ok`; `KSELFTEST: futex pi ok`, `budget exhausted event ok`; the
  kernel's host tests (the wake order, no lost wake over every interleaving of a waiter and a
  waker).

### Changed - 2026-12-07 (a DSL service call never blocks the window — TASK-0367 P5; lane L's contracts — RFC-0124, ADR-0105)

- **A DSL effect's service call is sent without waiting**: a `call` step may answer later; the
  runtime keeps the waiting plan and the answer continues it at the next step with the same
  `Ok`/`Err` arms (`Answer`, `Ticket`, `View::resume`, `userspace/dsl/runtime/src/effects/`). A
  newer trigger of the same event case cancels an older waiting plan. On the device app-host
  sends the request on the app's reply inbox, keeps one call in flight per service and accepts
  a reply only from the service it asked, by the kernel's sender id (`svc_calls.rs`); an effect
  that makes several calls runs again with the replies it has (`effect_replay.rs`). The line
  `apphost: ui wait (longest_us= site= blocking= pending_max=)` counts what the window still
  waits for itself (the app record at a close, the wall clock). DSL sources do not change.
- RFC-0124 (threads of a process: one capability table, waiting on a word, an owner that
  borrows, a guarded stack, join) and ADR-0105 (a process owns its capabilities, its children and
  its identity) seeded; RFC-0120 amended (`Watch`: an exhausted budget is an event for the
  supervisor; a lock's owner borrows its waiter's time right).
- Planning: time and frame targets are best effort from 2026-12-07 — a phase whose architecture
  is final closes with its measured value; TASK-0351, 0354, 0355, 0335, 0336, 0373 closed, their
  polish phases dropped; `nx ledger plan <task> -` takes a task out of a sprint.

### Added - 2026-12-07 (pictures: own decoders, decoded beside the frame, the Images app — TASK-0369, TASK-0368, RFC-0123, RFC-0122, ADR-0074)

- **The compute broker, second version** (`pinched`): sessions by the kernel's sender identity,
  64 queued jobs in three classes (visible, near, background), cancel within one chunk,
  completion as an event on the client's own endpoint, sealed sources, and a worker process per
  client for untrusted input — made from the sealed image `pinched-worker`, holding one endpoint
  (the broker's done endpoint), frozen when idle. The broker's heap is steady over 10 000 jobs.
  Markers: `SELFTEST: pinched queue ok`, `cancel ok`, `isolation ok`, `heap steady ok`; lines
  `pinched: jobs …`, `pinched: worker start (slot= us=)`.
- **Own decoders** (`userspace/picture-decode`): PNG (all colour types, interlaced) and JPEG
  (baseline and progressive), row by row, to the size asked for, every length bounded before it
  is used. Linked by the worker image only. Markers: `SELFTEST: picture decode ok` (two pinned
  pictures decoded in a worker process to the host's digests), `picture reject ok`.
- **`Image { file }`** (DSL): a picture from a file — the node is there at once with its ground,
  the file is read by vfsd (`OP_LOAD`: the file in a memory object), decoded in the app's own
  worker to the size shown and repainted when the pixels arrive; `fit: "cover"`, `zoom` in
  percent of the fitted size, tiles of 512 px beyond 3 MP, a drag pans. Triggers `Load`,
  `Change`, `Error`; `device.pictureWidth`, `pictureHeight`, `pictureActual`. An empty `file`
  beside a `source` shows the baked icon. Every app process holds the broker's route and a jobs
  endpoint (`app_child::PINCHED`, `JOBS`).
- **The file service's listing**: an entry's `picture` (its path when it is a PNG or JPEG) and
  the aggregate `svc.files.list("pictures:")`. Stash's rows and tiles show thumbnails.
- **Images** (`userspace/apps/images/`): the design artifacts' picture viewer — fitted or zoomed
  (slider, steps, fit, 1:1 following the window), the picture's facts, an open dialog over the
  home's pictures; five languages.
- **A home's example pictures**: three landscapes (up to 24 MP) and a PNG with a transparent
  ground replace the four-byte JPEG stand-ins; a home made before them receives them once
  (`nxfsd: home pictures (n=)`).
- Lines (counts, times, sizes only): `images: open (…)`, `images: pieces (…)`,
  `images: purge (…)`.
- **A second instance of an app is its own**: two processes of one app carry one kernel
  identity. A window control now names its window (`OP_SURFACE_CONTROL` carries the surface id;
  windowd takes the window that id names among the sender's own, RFC-0086) — before, the second
  instance's dialog made the first window modal and its own took no press. The modal gate goes
  by process (owner id and event channel, ADR-0068): one instance's open dialog no longer
  gates the other's window. The compute broker keeps a session per process (every request
  names its session's number, RFC-0122 §2; four per identity, the longest idle gives way) —
  before, the second instance's `OPEN` ended the first's session and worker. The visible lane
  launches Images twice and opens a picture in each (`pinched: worker start (slot=1 `,
  `windowd: press app1 zone=body`, `images: open (ms=` twice); `windowd: press refused (modal
  id=` is forbidden there.
- app-host's layout and tap traces print a text run's length, never its content (a run may be
  a file's name).
- **A slider is dragged**: while the press on a `Slider` is held its value follows the pointer
  by the rule a tap applies (`View::drag_track`; past either end the end holds). It takes no
  hover or press layer, and the `thumb` variant's thumb grows to 125 % while held — the design
  system's slider.
- **The closed hand**: cursor hint `CURSOR_HINT_GRABBING = 2` and the compositor's seventh
  pointer shape, baked from the cursor theme's `grabbing` drawing — shown while a picture is
  panned or a slider dragged, for as long as the press is held. The text beam shows over text
  fields only (it showed over every control with a change handler).

### Changed - 2026-12-05 (the kernel has no kernel lock — TASK-0330 P10, RFC-0102, ADR-0104)

- A task is its record: its state lives in its scheduling record, the task table is a stateless
  facade, and a trap reaches the task its hart runs through that record. A pid names one task
  for the life of the kernel. A process is claimed for its exit once, under its own process
  lock, before anything of it is torn down; nothing is given to it after the claim. An order
  (kill, freeze) is one atomic bit, run by the task's hart at its next entry into the kernel.
  `wait` and the park on a swapped page block in two steps.
- One syscall entry serves every user `ecall` on the ranked locks of the objects it touches —
  a body of its own, or the syscall table's handler — and ends by returning, by leaving for the
  scheduling loop, or by leaving the caller to execute its call again. `KERNEL_LOCK`,
  `KernelGuard`, CPU 0's right of way, the phased trampoline and `SpinIrqLock` are deleted.
- Markers: `KSELFTEST: bkl budget ok` and `KSELFTEST: console off lock ok` are deleted with the
  lock; `KSELFTEST: lock budgets` is the kernel's one lock verdict (the multi-hart QEMU lanes
  owe the line, the one-hart lanes and the board judge it — green on one hart, space 74 µs of
  100). The `KINIT: bkl …` lines are gone;
  `KINIT: mm faults (served= longest_us=)`, `KINIT: long call` now covers every syscall.
  `KSELFTEST: process ctl ok` carries `for_dead=1`. `nexus_abi::sched::lock_budget_report` and
  `lock_budget_reset` replace the `bkl_budget_*` names.
- No hold of an address space is as long as what its caller names: a mapping is recorded
  unsettled and written 128 leaves a hold (`vm_map`, an image's segments; a failure between
  steps takes the region down as an unmap would, shootdown included), a squeeze copies a page
  out under the space and encodes it with nothing held, a swap export holds the space to find
  and copy a record, never across the cipher or the write to the pager. `VaRegion::going` is
  `unsettled` (an unmap's region, or a map's, between two holds).
- No lock is held across a wait for another hart any more: an exhausted ASID pool was recycled
  behind a flush of every hart inside the registry of names. The parked names are now read
  under the lock, the flush runs with nothing held, and exactly those names are released if no
  other recycle came between (`mm/asid_pool.rs`, host-tested).
- Board cycle B (`board--2026-12-06T17-25-15`, 8 harts) found what one hart never showed: at
  every exit the growth report held each live space across the count of its objects' pages
  (space 168 µs of 100 at the boot fence, 231 under 60 windows). A usage read now copies 16
  regions out of a hold and counts with the space free (`usage::each_region`), a thread's space
  is measured once at its leader, the cache-right trap prints after its hold, and a freeze or
  thaw marks the receive endpoints without allocating inside the process lock.
- The boot-only cycle after it (`board--2026-12-06T18-14-32`): space 31 µs at the boot fence.
  Two holds were left, both now cut: a bring-up console line (`KINIT: enqueue cpu`) printed
  inside the enqueue — inside a thread's and, at a resume, a process's lock (74 µs of 50) — is
  gone; and the timer delivery, which held the timer table across every send of a tick (210 to
  290 µs of 200 in normal use), pops and sends one timer a hold (`deadline_rule::pop_due`,
  host-tested). The third boot (`board--2026-12-06T19-01-34`) prints `KSELFTEST: lock budgets
  ok (harts=8 …)`: process 24, space 90, ipc 75, thread 27 µs.
- The retired-name gate knows `KERNEL_LOCK`, `KernelGuard`, `SpinIrqLock`, `phased_syscall`
  and the `bkl_budget_*` calls.
- Fixed on the way: an endpoint made for a child is refused when the child died meanwhile and
  leaves nothing behind; a squeeze and a swap export ask in every hold whether the space under
  their handle is still the process they were called for; five raw copies from and to user
  memory go through the checked copy.
- `just test-all` runs the eight-hart rank-check lane (`ci-os-smp8`).

### Changed - 2026-12-01 (every kernel lock has a class; the lock classes' verdict; the trace keeps a long run's end — TASK-0330 P10, RFC-0102, RFC-0107)

- The memory-object table, the frame pool, the device table, the time rights, the pressure and
  swap bookkeeping and the console are ranked locks, checked and counted; a new class Console
  stands above the leaf. The trap runtime is read without a lock. The squeeze's scratch and the
  swap's key have no class yet.
- Nothing but a leaf is taken under a registry any more. The IPC router no longer walks every
  endpoint under its registry lock at each creation and each exit: an owner's live endpoints are
  counted. The fence and waitset tables have no table lock. A new address space asks a bitmap for
  its slot, not every slot's lock.
- `KSELFTEST: lock budgets ok|FAIL` judges every class's longest hold and wait from the first user
  dispatch on, beside the kernel lock's verdict; its FAIL is tolerated with named causes until the
  kernel lock is deleted. `KINIT: deadline run late` names a task a deadline woke in time that
  waited 2 ms for a hart.
- Shorter holds: a squeeze holds the space for one page, an unmap for 256 leaves, a fault and a
  syscall's buffer check to look and to install only, a crash report to read the stack words; a
  device-reach frame is found through the bank's summary. A `compare_exchange` beside a word
  others write all the time starves on the board's core (0 of 39168 attempts in 50 ms): measured.
- The boot trace keeps its first 384 KiB and the newest rest instead of stopping when it is full.

### Fixed - 2026-11-30 (a due deadline is never armed past — TASK-0330 P10, ADR-0052)

- The arm inside a syscall and the re-arm after a delivery are decided by pure rules
  (`task/deadline_rule.rs`: `wakeup_arm`, `rearm`) over the hart's own floor, like the sleep's
  and the dispatch's. Before, a re-arm with the floor already due armed the tick, and an arm that
  read an elapsed shadow wrote past the floor: a timeout could run late by up to a tick. Found by
  reading; not seen on a lane.

### Changed - 2026-11-30 (every ranked lock's cost is counted per hart; a stalled wait names its holder — TASK-0330 P10)

- Each hart counts its lock takes, waits and holds on its own cache lines, without read-modify-
  writes; `sync/lock_budget.rs` holds the hold and wait budget of every class. A hold above its
  budget is recorded with its CPU and cause (`KINIT: lock long hold class= us= cpu= by=`).
- A hart that waits 50 ms for a ranked lock prints `KINIT: lock stall` with the holder, like the
  kernel lock's waiters do today.
- An `ipc_call` registers for its reply and reads the endpoint in one hold (eight before), a
  blocking receive in one (three before); the hart's identity is read without a division. One
  call on the instruction-counted lane: 67 -> 69 us with the counting, 99 with its first form.

### Fixed - 2026-11-30 (the board no longer hangs when a process with threads exits — TASK-0330 P4, RFC-0102)

- A deadline walk begins with one atomic instruction instead of a compare-and-swap loop. On the
  board such a loop, inside the timer table's hold, starved while the kernel lock's waiters took
  its cache line; the exit holding the kernel lock waited for the table, and the board hung
  (cycle 5: `bkl budget FAIL max_hold=149ms nr=11`, then a hang at a window's close).
- Every spin lock's waiter reads the word and tries the take only when it reads free; the kernel
  lock's words and each walk sequence own a 64-byte line (`sync::CacheLine`).
- A hold of the timer table names itself in the hart's activity tag (`c` in `KINIT: bkl stall`),
  and `KINIT: timer table at 0x…` names the address a spin on it shows.

### Changed - 2026-11-27 (the call budget on one QEMU hart is 72 us — TASK-0330 P9, RFC-0096)

- `KSELFTEST: ipc call budget` judges the fastest one-hart round trip against 72 us (was 64)
  and prints the clock read it subtracts (`clock_ns=`, one bare syscall). The SMP lane raised
  the round trip on QEMU from 47 to 66 us; no single cause is named (the lane counts instructions:
  about 33 000 a round). The
  board meets 64 us (47-62) and is judged by P2's per-hart gate. A two-trap exchange (192 us)
  still fails the budget 2.7 times over.

### Changed - 2026-11-27 (interrupts, the deadline walk and the idle loops leave the kernel lock — TASK-0330 P4, ADR-0102)

- The deadline walk runs on any hart, one at a time, without the kernel lock and without the
  task table: it visits only the records a block with a deadline marked (`syscall/api/
  deadline_walk.rs`); a hart that meets a running walk leaves the expiries to it. The steady walk
  on one hart: 23 us -> 3 us at most.
- A timer, device or resched interrupt from user mode delivers (the walk, the fired timer caps,
  the device lines) and preempts without the lock, through the syscall exit's path
  (`trap/deliver.rs`, `trap/leave.rs`); the tick keeps its task only if the queue's own pick
  would. A device line wakes its driver through the record; the line table is a leaf lock.
- Every idle hart delivers what is due itself, without the lock, and looks again only if that
  delivered something (its due gates are global; a look that found another hart's cap sleeps);
  the lock is left for orders, pressure, a stall's dump, the witness and a pick the record
  cannot start. On QEMU the timer interrupt, device interrupts and the idle deliveries
  left the lock's three largest holders.
- Telemetry: `KINIT: idle delivery (n= dry= walk_us= caps_us= lines_us= bkl_dispatch=
  bkl_rest=)` replaces `KINIT: bkl idle split`; `KINIT: sweep` counts `looked=` (the timed
  waiters a walk visited, formerly `tasks=`) and `busy=` (walks left to another's).

### Changed - 2026-11-26 (console writes and interrupt acknowledgements leave the kernel lock — TASK-0330 P2/P4)

- `debug_write` and `irq_complete` enter before the kernel lock (`ipc_ctx::body`): the caller's
  bytes read whole through its own tables (a page not ready asks for the lock before one byte is
  written), the line table and the interrupt table under their own locks. On the board they were
  the largest and the fourth-largest holder of the lock (58-150 ms and 17-32 ms per 10 s).
- The kernel times every `ipc_call` on the hart it was made on: `KINIT: ipc call rt by hart
  (fastest_us=[..] mean_us=[..] n=[..] trivial_fastest_us=[..] trivial_n=[..])` at the boot's
  end — P2's call budget on every hart, from the calls the system makes (no probe pinned to a
  hart); a trivial call is one its server answered within 16 us (every receive stamps its time
  in the receiver's record), so a hart whose callers only reach busy servers is not misread.

### Fixed - 2026-11-26 (a busy hart takes its timer interrupt — TASK-0330 P2/P4, ADR-0100)

- Every task started from the scheduler loop rewrote the 10 ms preemption tick, and the arm
  left a deadline that was already due out. Since IPC blocks off the kernel lock every switch
  goes through the loop, so one hart switching between two tasks faster than the tick never took
  its timer interrupt: no timer cap and no deadline for up to 6 s (headless: `SELFTEST: ingress
  rate FAIL`, `ingress allow FAIL`; several harts hid it, an idle one delivers).
- The dispatch arm is never later than the hart's own next deadline and arms "now" for one that
  is due, with interrupts masked until the user code runs (`trap::dispatch_tick_arm`,
  `deadline_rule::dispatch_arm`). A periodic timer delivered late skips the periods that passed
  and reports them (`missed`) instead of trailing its deadline.
- Headless: the rate proof's refusal 3 s (timeout) -> 43 ms; ready latency max 20 ms -> 5.2 ms,
  waits over 10 ms about 200 -> 0.

### Fixed - 2026-11-25 (a hart that gives a task up off the kernel lock leaves its space — TASK-0330 P2, ADR-0102)

- The leave read the kernel's own space from PID 0's scheduling record, and the boot selftest
  `address space held by hart` attached its probe space to PID 0 and detached it: the record
  named no space afterwards and every such leave did nothing. A task that moved between harts
  and exited could then be reaped while an idle hart was still on its space — the free was
  refused (`KSELFTEST: address space free FAIL`, about one 8-hart QEMU run in 15), never done.
- The kernel's space is named once at boot (`HartSpaces::name_kernel`); a hart that cannot
  leave prints `KSELFTEST: hart leave FAIL`; the selftest's probe owner is a pid without a
  record, and its verdict now includes the off-lock leave and PID 0's record.
- The refusal names its path: `KINIT: space held by hart (entered= left=)` (`smp/trail.rs`).

### Changed - 2026-11-25 (a capability's close takes no kernel lock — TASK-0330 P4, ADR-0102)

- `cap_close` is one body for every kind before the kernel lock: an endpoint's EOF verdicts,
  its death and what forgets it run on their own locks. The closer keeps the dropped
  capability's header until the judgement ends (`cap::Dropped`); a child-exit binding holds its
  endpoint, so an endpoint's death no longer walks every task.
- A locked bind through an endpoint capability (timer create, interrupt bind, pressure bind,
  waitset add) pins the endpoint and checks it still lives after the store; a dead one is
  refused (timer: `NoSuchEndpoint`) or dropped, where it used to leave an id the dead slot's
  next tenant would receive. Interrupt lines and the pressure sink serialize bind and forget.
- New: `KSELFTEST: stale endpoint binds refused ok (…)`; host test
  `test_reject_reuse_of_a_dead_slot_while_its_drop_is_judged`.

### Changed - 2026-11-25 (a due timer is delivered without the kernel lock — TASK-0330 P4, ADR-0100)

- The timer table is behind its own lock (`timer.rs`, class `ipc`, the first of the IPC
  objects). A secondary hart with nothing to run and only timer caps due delivers them itself
  and looks at its queue again; a delivery is one hold of the table, so a timer's events keep
  their order and an endpoint's death comes after every fire popped for it. The delivery
  moved to `trap/timer_events.rs` and wakes through the thread's record, not the task table.
- QEMU, per window: the idle harts' kernel-lock time 0.76 s -> 0.07 s on four harts and
  1.8-2.2 s -> 0.12-0.14 s on eight (takes 8 600-11 000 -> about 1 000).
- A timer's set and cancel and a task's console byte enter before the kernel lock too
  (`ipc_ctx::body`); on eight harts the lock's `misc` time fell from about 230 ms to about
  100 ms per window.

### Fixed - 2026-11-25 (a timeout set beside the deadline walk is in a bound — TASK-0330 P2, ADR-0102)

- A thread that blocked with a deadline while another hart walked the deadlines could end up
  in neither the walk's gate nor its hart's floor (the walk stored its result over what the
  thread had lowered, under no common lock since the IPC syscalls left the kernel lock): its
  timeout came with the next walk. The bounds are two words now (`sync::noted_bound`: noted by
  waiters, walked by the walk, read as their minimum beside no walk), proven over every
  interleaving on the host; the gate moved from `trap::budgets` to `trap::own_deadlines`.
- `KINIT: deadline late (pid= late_us= by= blocked_on=)` names a deadline delivered 2 ms or
  more after its time (the first eight of a boot). QEMU, nine runs: none.

### Changed - 2026-11-25 (`yield` and a capability's clone take no kernel lock — TASK-0330 P4)

- `yield` runs before the kernel lock: the caller is queued behind what waits on its hart under
  the queue lock alone, or returns at once; a due deadline sends it to the locked path. QEMU:
  the scheduling syscalls held the lock 1.8 s a window, now 0.07-0.11 s (four and eight harts).
- A capability's clone, and the close of a memory object's capability or of a kind with no
  object, run under the process's lock alone (capability takes 8 565 -> 3 989 a window). The
  close of an endpoint, timer, waitset or fence capability stays under the kernel lock — and is
  nearly all of what is left (3 900 closes, 0.24-0.29 s a window).
- `KSELFTEST: sched time right` reports `outside_us=`: the longest the hart spent between two
  holds of its drive, which `stalled=` does not see (QEMU: 0.33-0.36 ms, once 2.6 ms).

### Changed - 2026-11-25 (the steal takes no kernel lock; a hart leaves the space of a thread it gives up — TASK-0330 P4, ADR-0100, ADR-0102)

- An idle hart steals under the run-queue locks alone: it holds its own queues, tries its
  victim's, and the task arrives as its running task in the hold that takes it from its queue
  (`Scheduler::steal_here`). QEMU, eight harts: the secondaries' idle holds of the kernel lock
  4.12 s in 26 272 takes -> 1.4-2.0 s in 9 100-11 000 a window; what is left is their due timer
  deliveries (`KINIT: bkl idle split (… due= …)`, formerly `steal=`).
- Fixed: a hart whose thread blocked or was requeued in a syscall that entered before the kernel
  lock stayed on that thread's address space; its reap on another hart then kept the space
  (`KSELFTEST: address space free FAIL`, 2 of 4 eight-hart runs). The hart now enters the
  kernel's own space in the hold that gives the thread up; the line names what the holding hart
  runs and the reaping hart. Six lanes clean after (four harts with the rank check, eight harts
  five times).
- `irq::rehome` reads the task's home in the hold that moves its lines.

### Changed - 2026-11-25 (a memory object is born held; a copy through it takes no kernel lock — TASK-0330 P4, ADR-0103)

- **Born held.** `vmo::create` and the adoptions answer the id together with the object's
  first capability (`vmo::Born`); `vmo::mint` and `vmo::mint_read_only` by id are deleted.
  Creators keep the capability until a slot or a region names the object; the kernel keeps
  the boot image's for its whole life (its objects are never reclaimed).
- **Held for a call.** Every syscall that names a memory object by a slot holds a second
  capability for the call (`syscall/api/pinned.rs`: map, runs, read, write, seal, purge, clean,
  exec); its drop judges the object. The judge's detour through the kernel lock
  (`Ipc::judge_object`) and the "being created" mark (`mm/vmo/creating.rs`) are deleted.
- **`vmo_write` and `vmo_read` run before the kernel lock** (`syscall/api/vmo_copy.rs`, one
  body for both entries). The copy is counted at the object like a mapping, so a seal, an
  unlock for purging and a destroy are refused under a copy in flight; the caller's buffer is
  translated, a page of it not ready filled as its fault would. The debug build's preview of
  written bytes is gone (it read the caller's memory by pointer, and logged content).
- **Fixed on the way:** a device's runs asked before the kernel lock answered `EAGAIN` for a
  swapped page instead of parking the caller; the lock's path takes it now.
- Measured (QEMU, rank check on): the memory syscalls' takes of the kernel lock per window
  1046 → 109 on two harts, 696 → 121 on eight; no write call above 10 ms on eight harts,
  where a 4 MiB fill had held the lock 10–13 ms eight times a boot.
  Proof: `KSELFTEST: vmo copy ok (reject=seal,unlock,destroy,sealed,unlocked)`.

### Changed - 2026-11-24 (a page fault and a mapping take no kernel lock — TASK-0330 P3, ADR-0103)

- **Every address space behind its own lock.** `AddressSpaceManager` is a table of slots at
  fixed addresses, each a ranked lock (RFC-0102, rank 3); `get` answers a guard and every
  method takes `&self`. A space is never held together with a second one.
- **A user page fault is filled with the thread's own space held and nothing else**
  (`core/trap/fault_entry.rs`, `mm/populate.rs`): look at the region, take and zero the frame
  with no lock held, install if the region is still what the look saw. Single frames come from
  a magazine per hart (`mm/frames/magazine.rs`). Of about 9 100 faults at boot 15 still take
  the kernel lock (`KINIT: mm faults`).
- **`vm_map`, `vm_unmap` and `vmo_runs` run before the kernel lock** — zero takes at boot
  (`KINIT: bkl mm calls`). A mapping holds the object's capability for its call; a device is
  told the runs only of an object claimed for it in one hold of the object table.
- **A memory object counts the address spaces that map it** (`cap/held.rs`: `Mapped`;
  `cap/space_maps.rs`; `mm/space_regions.rs`; `mm/vmo/mapping.rs`): the reclaim, the destroy,
  the seal, the purge unlock and the squeeze read two counts at the object instead of walking
  every address space, and a mapping takes its count in the hold of the object table that
  checks the object's state — a seal and a writable mapping, an unlock and a mapping, can no
  longer each miss the other now that a mapping runs without the kernel lock.
- **An unmap reaches the harts that may hold the space** (`smp::tlb::shootdown_of`): a set of
  CPUs per space, entered by a hart before its `satp` names the space, left by its own flush
  on another space. On eight harts 28 unmaps reach 21 harts instead of 196.
- **Fixed on the way:** two threads unmapping one region could forget a third thread's fresh
  mapping at that address, leaving its page table entries behind (`VaSpace::begin_unmap` marks
  the region as going; a second unmap is refused); a fault between an unmap's clear and its
  forget could refill a page of the region. The squeeze and the kernel's own unmap waited for
  the other harts' acknowledgement with the space held (105 ms in one boot window when a hart
  answered a round late; 6–9 ms since); the soft-interrupt handler reads the shootdown
  mailbox again after clearing its doorbell.
- **Proof:** `KSELFTEST: tlb shootdown targeted ok (harts= ran= reached= left= spared=)` on
  every lane with two or more harts; `just ci-os-smp8` and the two-hart lane with the rank
  check; `SELFTEST: fault scale (threads=…)` prints the fault path's scaling (1.6× with two
  threads under QEMU — the board's number against ≥ 6× with eight decides the shared hold and
  the lock per object); 421 kernel host tests (the counts against the regions of several
  spaces, `test_reject_a_mapping_of_an_endpoint`,
  `test_reject_a_mapper_or_a_writer_the_object_refuses`,
  `test_reject_a_mapping_while_the_pool_refuses`); `KSELFTEST: exec image reject ok` now has
  the seal itself refuse a writable mapper and a sealed object refuse a writer. Board cycle
  open.

### Changed - 2026-11-24 (an IPC between two harts waits for no third — TASK-0330 P2, ADR-0102)

- **The IPC syscalls run without the kernel lock.** Send, receive, call, reply-and-receive, a
  waitset's wait and a fence's wait and signal are one body each over the caller's scheduling
  record, the router and the two tables — every endpoint, waitset, fence, capability table and
  thread behind its own ranked lock (RFC-0102). The trap runs the body before the kernel lock
  (`core/trap/ipc_entry.rs`); the syscall table runs the same body under it, and a body falls
  back to it whole when a page of the caller's is not ready or an order waits for its thread.
  On two harts under QEMU the kernel lock was held for IPC 12.2 s in 172 453 takes before, and
  0.05 s in about 1 000 takes after (`KINIT: bkl held us`, `bkl takes`).
- **A thread blocks in two steps and a waker never waits** (`sync/wait_word.rs`): prepare,
  register on the object, look again, commit — a wake in between is kept, a wake after enqueues
  in one hold of the thread's lock. User memory is copied without a lock, on the acknowledgement
  an unmap already waits for (`mm/user_copy.rs`).
- **What a syscall works on stays what its capability named.** An endpoint's id is reused only
  when nobody holds its header; a syscall pins it for its length, a waiting `ipc_call` its reply
  endpoint. A kill or a freeze of a thread that sleeps is decided under the thread's own lock
  (`TaskTable::park`), since a wake no longer takes the kernel lock.
- **A call lends the caller's time right** (`sched/loan.rs`, RFC-0120): a server woken by a
  call of a reservation's holder runs on that reservation — placed on its hart, with its
  deadline and budget, charged to it — until the lender runs again or the server waits for
  something else. `KINIT: time rights (… lent=)` counts them.
- **Proof:** `just ci-os-smp8` — a new lane: the whole ladder on eight harts with the kernel
  built to check the lock order (`lock_rank_check`): a lock taken against its rank, or held past
  an IPC syscall, is a panic. Markers `KSELFTEST: time right loan ok`,
  `KSELFTEST: test_reject_time_right_loan ok`; 406 kernel host tests.

### Changed - 2026-11-24 (a kernel that faults says where, and the words survive — TASK-0330 P7)

- **One hart speaks a dying kernel's last words.** A kernel fault and a panic begin with the
  same act (`core/trap/fatal.rs`): the hart claims the console, leaves the space of the task it
  ran for the kernel's own, and sends what the serial line still owed; every other hart falls
  silent at its next console byte. The fault line then names the hart before the panic text —
  `KPGF hart= sepc= stval= scause= … satp= pid=` (`KEXC` for another exception, `KILL` for an
  illegal instruction in S-mode) — the panic names it again and ends with `PANIC: end`. At the
  2026-11-11 fault the line was missing and the panic's message was four unreadable bytes: the
  hart had read its own text through a page table freed under it.
- **Proof:** `just ci-os-kfault` — two boots in one log on two harts. A kernel built with the
  fixture `selftest_kernel_fault` (in no shipped kernel; armed on a trace's first boot only)
  raises a real kernel page fault in a user task's timer interrupt on the secondary hart; the
  harness resets the machine at `PANIC: end`, and the next boot's loader keeps the dead boot's
  console ring (`nxboot: rescue ok (seq=1 …)`).

### Changed - 2026-11-23 (the loaded desktop: glass at the blur's resolution, vector kernels, runs, the taskbar above the windows — TASK-0343 done, TASK-0351 P5/P13 done, package C)

- **A glass costs its band, at the blur's resolution.** A glass back drawn at an integer scale
  is cut to the pass area on its texel grid with a bilinear apron (a 1-px hover drew the whole
  2 Mpx back: gate scene hover 2831 → 437 µs); the scene below a written glass is drawn at the
  blur's resolution so the horizontal pass pairs its taps (radius 40: 21 → 11 fetches) and a
  frame's writes share a horizontal pass per wave; the unused merge is gone. Glass-writing frames
  on the board 37.6 → 19-22 ms.
- **Frame pacing closed (TASK-0343):** late flips 13.5 % → 1.4 %.
- **Vector kernels for cover, over and the alpha conversion** beside the existing fill and blend,
  byte-equal to their scalar references at every vector width (first frame alpha 22.2 → 8.7 ms).
- **Runs** (RFC-0109): a below run and a group run in retained targets of gpud's own, a glass
  back cut only around its own window's layers so a run is byte-equal to the frame without it.
  On the board the run planes live, but the group run did not yet form on the launcher.
- **The taskbar and the dock stay above the windows** (one rule for paint and pointer) while no
  window is fullscreen.

### Changed - 2026-11-22 (a panel answers in 31-45 ms: the app paints on every hart and only what changed, the desktop's base where it has pixels — TASK-0367 P2, TASK-0355 P2, TASK-0354 P4, TASK-0351 P19, TASK-0336 P4 dropped)

- **The app paints on every hart.** A safe scoped band entry in `nexus-workpool`
  (`paint_bands`: bands taken by load, the caller painting too, joined before return) paints the
  base, the bands and the motion layers byte-equal for 1..8 painters; ns per painted pixel on the
  board 17 → 3 (fullscreen launcher), 29 → 5 (782x582), 67-113 → 12-18 (small panels).
- **A panel that comes back paints only what changed**: its store is a cache of its rest image,
  compared against a snapshot of what its own pass paints (a scroll band's content excluded); a
  dropped panel parks its store for the next open.
- **RFC-0121: a surface says where its base holds pixels.** The shell declares at most eight ink
  rectangles; windowd draws the desktop body only there (2.07 Mpx → ~0.16-0.19 Mpx). A press or a
  fade no longer counts as a moving base box.
- **A held glass owes only what changed within its reach** (P19-e): whole rest writes from the owe
  165 → 0, rest misses written as a band 5 → 120 of 202.
- Board, two cycles: every panel tap 31-45 ms (46-57 before), the fullscreen launcher 50 ms (88).
  The drag on a display plane was dropped: the GPU-transform drag already holds the frame (0 of
  32 dropped, ~6 ms).

### Changed - 2026-11-20 (a tap answers sooner: the credit at drawn, the desktop never raised, a motion layer drawn once — TASK-0355 P2, TASK-0354 P4, TASK-0343 P8, TASK-0351 P19)

- **An app's credit leaves when gpud has drawn.** gpud reports a present `STATUS_DRAWN` once its
  reads of client slots are done (`nexus-display-proto`, never an ack); windowd releases a
  client's slots at that read floor instead of at the landing (RFC-0114 §5, RFC-0101 §8,
  ADR-0092). On the board the app's wait for its credit on tap frames fell from 30.6 ms to 0.
- **A press on the desktop raises nothing**, and a window's raise names no rectangle where the
  GPU composes: every desktop press with windows open had re-blurred every glass (74-89 ms).
- **A motion layer is drawn once**: its own pixels as up to four pieces around the region it
  claims, inset by its corners, while the surface's share covers its demand (RFC-0109); the
  launcher's single pass fell from 10.3 to 9.65 Mpx, 41 to 35 ms.
- **A glass held through a motion writes at rest the band of what changed below it** (C-c and
  C-r as one rule), proven by a new pixel test against a fresh blur after every hold.
- Instruments: readable pass traces (`gap_us=`, `px=`, bounded), glass write causes `zero=`/
  `stray=`, `gpud: glass rest misses`, `windowd: damage zero`. Ledger rule 8: a started task may
  pause with its rest in the backlog (RFC-0115). Board, two cycles: panel taps 61-83 → 46-57 ms,
  drops 9.0 → 6.5 %, late flips 3.5 → 2.4 %.

### Changed - 2026-11-20 (one frame's timeline, one present in flight, a key miss is a band — TASK-0373 P1, TASK-0343 P7, TASK-0351 P6)

- **One frame's timeline.** app-host, windowd and gpud record every frame into a ring of 32
  (`nexus_ux_budgets::timeline`): stamps, waits, yields, bytes copied; a slow frame prints its
  record once when the process is idle (`<svc>: hops one/hist/cost`), and `nx hops <uart.log>`
  stitches them into one timeline per frame across the processes (RFC-0108 §hops amended). On the
  board 290 of 290 joined frames had at least 95 % of their time named; a record costs 4-7 us.
- **One present in flight.** The trace showed a drawn frame waiting a period behind the latched
  one (`behind` 4528 of 4992 flips, drawn→shown 32.6 ms for a 9.9 ms draw). windowd now keeps one
  present in flight, one bound for its flush and its send, tied to gpud's ring by a const-assert
  (RFC-0101 §8, RFC-0110 amended): drawn→shown 13.4 ms, no scene built and thrown away.
- **A glass key miss is a band.** A glass whose blur key changed because layers below it changed
  blurs the band those changes explain, not the whole glass (`nexus-gfx` frame planner, the blur
  oracle and a mutation test): slow frames with a whole glass write 122 → 51 on the board. A
  single-pass frame waiting past 20 ms traces the next frame's pass (`gpu pass trace (of=single`).

### Changed - 2026-11-19 (a change is damage where its layer draws it — TASK-0351 P6/P15, TASK-0343 P7, TASK-0355 P1, TASK-0335 P5)

- **Damage carries its origin.** Each rectangle windowd sends to gpud names the topmost layer
  that draws the change (`windowd/src/damage_origin.rs`; the wire's existing
  `Command::Damage { rect, origin }`, RFC-0101 §8 amended) instead of an origin guessed from
  geometry; the pending list joins rectangles of one key only (six at most, `degraded=` when two
  keys must join), and opening, closing, raising, minimizing, resizing and moving a window name
  no rectangle on the GPU path — the planner damages the layers that came, went, moved or were
  reordered. The planner attributes a change to that layer, stops it at an opaque layer that
  covers it, hands a written glass on to the layers above and counts the writes by origin
  (`frame/reach.rs`, `gpud: glass writes by (…)`, `windowd: damage wide (…)`).
- **On the board** (`board--2026-11-19T15-50-37`, 179 windows of 32 frames): tap to the first
  frame of an open p50 48.5 ms (was 57.7); gpud's frame hop p50 5.4 ms (24.9); the worst frame
  per window p50 15.6 ms (23.9); 11.1 % of frames dropped (14.8 %); an open of a panel or the
  Control Center damages 360k-463k px (was 1.3-2.1 Mpx). Still open: transitions show 8-9 of 17
  frames — each dropped frame is one glass write, mostly a moving panel's own glass (its cache is
  addressed by its drawn size on both executors) and changes still without a key.
- **Frame pacing names its misses.** windowd splits early landings into `early0` (nothing in
  flight) and `early1` (behind another present): 115 against 333 on the board, so the misses are
  landings judged against the wrong prediction, not the idle floor. gpud counts a landing late
  only when its present arrived in time for its slot; an idle display's first frame is a
  `restart` (late 4.0 % of flips, was 13.5 % with the restarts counted in).

### Changed - 2026-11-19 (the shell moves like the design — TASK-0354 P10/P12/P13)

- **The launcher's pages are a track.** A drag follows the pointer 1:1 once it locked to the
  track (6 px, more along than across); past either end — also with a single page — it follows
  at 35 % and glides back on release; a release past 16 % of the width or a flick (more than
  24 px within 250 ms) turns a page; the wheel turns past one detent and cools for 420 ms; every
  turn and return is a 500 ms glide on the glide curve. All of it moves the band's offset on the
  compositor — windowd intersects an offset outside the band with its valid range, no wire
  change (`pager_math.rs`, `probe/scroll/paged.rs`). Inside a paged viewport a `Tap` fires on
  the release, never after a drag (`probe/drag/paged_press.rs`): a swipe across an icon no
  longer opens it.
- **State motion has one model: the scene is the rest.** `.animate`'s absent state is the node's
  own opacity 0 in the scene; the host plays the enter and the exit and holds nothing at rest
  (the 32-slot table no longer keeps absent nodes alive). New: `.motion(duration, curve)` — a
  node travels to changes of its own place, size, rotation and opacity (FLIP keyed by its place
  in the tree, `bound_math.rs`, 128 tracked a surface); `.rotate(deg)` — a glyph's rest rotation,
  drawn by the painter (NX0416 off an `Icon`); `.press(kind)` — the press dip by role (tile
  96 %, key 94 % held); tokens `pop` and `swapInline`. Modifier ids 63–65, appended.
- **The kit's parts move.** The toggle's on colour fades as a layer over the track and its thumb
  travels on the soft spring from any change; the checkbox's tint fades and its mark pops; the
  select's chevron turns (one glyph); the slider's and progress bar's fills follow their value
  (`registry::motion_parts`, proven to land on the part by `tests/motion_parts.rs`). The
  indeterminate pip and the shimmer band cross their track from outside, cut by its rounded ends;
  the new `LevelBars` (the island's bars) rise and fall staggered by 80 ms.
- **The shell uses it.** The page dots stretch and shift, the window chip's chevron turns, the
  Control Center tiles dip as tiles, the keyboard's keys as keys, the calendar's month slides in
  from the side it comes from. The DSL reference (`docs/dev/dsl/`) documents every new modifier,
  token, widget motion and where each runs, every example compiled by the docs gate.
- **A band is as tall as its content; a transform covers its subtree.** A horizontal scroll band
  stores only the rows its content reaches (`ScrollLayer::band_rows`): the launcher's pages now
  start at the top of a strip as tall as the area — a drag grabs the track anywhere — and the
  launcher still finds room in the store for its compositor layer (a viewport-tall band had sent
  it to the app's paint, behind the windows: six `motion in app (why=store)`). An app-side
  transform covers its node's pre-order subtree (`NodeAnim::span_end`,
  `nexus_scene_raster::covering_index`) instead of one copied entry per contained box, which
  stopped at 48 — the calendar's lower rows changed at once.
- **On the board** (`board--2026-11-19T13-14-36`, dev-b37c2aa7): 20 page glides, every one
  `rastered=0`; the rubber band pulled 184 and 262 px past the end and glided home; tap to open
  p50 58 ms (n=49). Frames still drop on opens and closes (36 of 117 `ux frame` windows FAIL):
  the GPU's glass and blur passes (TASK-0351 P6), not the motion.

### Changed - 2026-11-19 (a shell transition costs what moves, opening and closing — TASK-0354 P8/P9, TASK-0367 P3, TASK-0351 P15)

- **Damage is rectangles, not a row span.** app-host keeps its pending damage as at most four
  rectangles (the present's bound; a fifth merges the pair whose union adds the least area) and
  the layout diff aligns the two layouts box by box (`layout_diff/align.rs`, bounded look-ahead
  and budget): a bar button changing at the top and a block appearing far below are two
  rectangles. The 80 % rule that turned a big diff into a full redraw is gone. On QEMU
  (`usb-visible--2026-11-18T23-25-19`) the shell's opens paint 1 056, 2 656 and 33 504 px
  where they painted the whole base (800 rows, 75–88 ms). A repaint of the named rectangles
  into the old frame is byte-equal to the full new frame over 200 seeded edits
  (`pass_plan_diff_tests.rs`), which also found two column-pick errors (a large stroke's reach,
  an ellipsis past a narrow box).
- **The painter walks only the scissor's columns.** The shadow, sprite, shape and border loops
  of the shared painter are cut to the columns `blend`/`set` let through
  (`RowCanvas::visible`), byte-equal under a sweep of scissors and shifts (`span_identity`).
- **The desktop's surface is made once.** The store's items keep their places while others
  come and go (`store_alloc.rs`, a stable first fit), a re-create follows the latest plan (never
  a transient one), never asks for less than it holds, and a clear-base surface reserves its
  full height (a `QUOTA` answer falls back to its plan). `apphost: surface re-made` says why,
  the plan, what was held and the time. QEMU: no store re-create of the desktop.
- **windowd damages a scroll layer's viewport** when it comes, goes or is re-placed (the
  launcher's grid band was a full-surface change).
- **A transition leaves the way it came** (ADR-0097 amended, RFC-0109 `MOTION_EXIT`). A layer
  whose node leaves stays as a ghost — its id, its store place, its regions and scroll slices —
  and windowd plays its token back toward where it came from (`1 − e(p)`), fading out; a
  re-open mid-close turns where it is with its velocity (a closed-form spring); the pointer is
  free at once. app-host drops the ghost on its own timer; nothing paints for a close. QEMU
  (`usb-visible--2026-11-19T08-52-49`): six closes, 30–32 frames each, no app raster;
  `many-apps--2026-11-19T08-57-50` green with no refused layer.
- **A window's damage lands where its pixels are** (TASK-0351 P18). windowd put a present's
  rectangles at the window's shadow halo (the frame plus 75 px) while the scene drew the surface
  at the frame's corner: every change landed up to 75 px up and left of itself — a calculator
  digit's damage missed the digit whole and the display's planes showed it only by accident
  (the digit appeared with the next operator, the numbers "wiggled"; Settings' bottom
  flickered). One place now serves the scene and the damage (`surface_place.rs`, host-tested),
  and the plane ring is pinned against a full redraw over 1000 random frames.
- **Fading layers fade whole**: a glass's frost and a layer's drop shadow carry the layer's
  opacity on both GPU paths (a closed panel left its frost, then its shadow, standing); glass a
  shell overlay claims (the fullscreen launcher's thick glass) is drawn — and takes the
  pointer — above the windows like a panel's; a band's visible window is filled in one frame
  (the fullscreen launcher's grid came in as scanlines); a leaving layer gives way in a full
  store (the big launcher fell back to the app's paint beside the small one's exit).
- **Instruments**: `windowd: motion layer (… exit= tap_us=)` (from the last press routed to
  the surface to the transition's first frame) and `windowd: motion done (… frames= of=
  late_max_us= damage_px_max=)`; `apphost: motion exit (…)`, `apphost: exit cut (why=)`; the
  tap trace names `base=rects(n= px=)`.

### Changed - 2026-11-18 (a display without a vertical blank keeps a frame clock — TASK-0351 P17)

- **QEMU's virtio GPU completes a present in microseconds**, and acked at once every
  completion started the compositor's next frame: through a window's open transition windowd
  looped at 417–2086 Hz with as many presents (`usb-visible--2026-11-18T14-18-19`), on the
  cores the opening app needed. gpud now holds a present that completed before its frame
  boundary — one refresh period after the frame before it — and acks it there, woken by the
  loop's one-shot timer (`backend/scan_clock.rs`, host-tested; `Display::present_ack_deferred`,
  `vblank_wake`, `next_landing_ns` on the virtio display — the deferred ack the board's
  display gives at its flip). A present after a rest is acked at once as before; the board
  is unchanged (RFC-0110 amended).
- **A frame on the glass is pulsed once per client.** With the presents at the display's
  rate the loop still ran at up to 3002 Hz: windowd answered every frame request at once, so
  a client whose tick drew nothing asked again — 2977 requests a second, 435–3305 ticks an
  animation of eight frames. A request for the frame already pulsed now stays armed until the
  predicted shown time moved on (`windowd` `frame_clock::owes_pulse`, host-tested); a client
  slower than the display is pulsed at once as before, a faster one runs as far ahead as
  windowd keeps presents in flight. Measured (`usb-visible--2026-11-18T15-30-19`): at most 59
  presents and 56 frame requests a second, 5–32 ticks an animation, every loop pass drains a
  message (208 at most), the lane's app launches 190–282 ms (two were 590 and 601 ms).
  On the board (`board--2026-11-18T16-23-19`): 1.09 app ticks a sent frame over 179 motion
  episodes (582 in the run before, `board--2026-11-18T14-59-11`), 82 frame requests a second
  at most, 44 of 79 frame windows ok.
- **The loop line names what woke it**: `woke(gpud= req= frame_req= timer=)` at the end of
  `windowd: loop hz=…` — a rate above their sum is a waitset member nobody drains.

### Changed - 2026-11-18 (a dismissal paints nothing again — TASK-0354 P8, first cut)

- **A layer closed by its timeout, by Escape or by a tap beside it costs no raster.** The
  dismissal ran the unbounded relayout and painted every row of the surface (800 rows, 75 ms
  on QEMU); it is bounded like a tap's now (`probe/overlay.rs`), and a clock tick and a
  timeout in one pass paint the rows of both.
- **The layout diff compares the base's boxes and the motion layers' apart**
  (`layout_diff::part_rows`): one window over both reached from a bar button to its panel at
  the end of the list and named everything between. Its tests moved to
  `layout_diff/tests.rs`.
- **Open**: a tap that changes the base at its top and far below (a bar button and the dock,
  an open) still names every row — the damage is one row span. The tap's trace says it
  (`apphost: tap (…) base=<rows|whole(old/new/prefix/suffix)>`; 28 of 49 layout taps on the
  board), and a re-made surface says what it carried and paints
  (`apphost: surface re-made (…)`).

### Changed - 2026-11-18 (a frame follows its windows: no table of 64, no cache of four — TASK-0351 P6)

Measured first, on the board with the launcher starting an instance per press
(`board--2026-11-18T10-51-11`, `…T11-44-54`): 12 windows 84 ms a frame, 17–20 windows
0.3–0.8 s, the launcher's icons gone at 20 and the launcher at 21. No hart above 1.5 % busy and
3.4 of 4 GiB of RAM free: the limits were tables. A frame held 64 layers (one IPC frame's
worth), a pass 640 draws (606 reached), the glass cache 1024 rows — four windows' glass, every
further window drawn without its blur and damaged whole every frame (`glass_off=81` of 32
frames). And 19 of 20 windows were stated `visible`: none was ever frozen.

- **The glass cache grows** (`nexus-gfx frame/glass.rs`, gpud `backend/gpu/desktop_cache.rs`):
  a glass keeps its rows while it keeps its height (rows are no longer packed in walk order),
  the cache is planes of one row space, and a plan short of rows gets a plane in the same
  frame (`GlassCache::short`, `Frame::place_short`; `gpud: glass cache (planes= rows=
  short_rows=)`). Up to 17 planes, 68 windows' glass.
- **The planner follows the scene** (`frame/layers.rs`, `plan.rs`, `glass.rs`, `board.rs`): the
  retained set, the plan's steps and the cache's slots are tables taken from the heap when a
  scene first needs them and kept, up to what a present can name (`MAX_LAYERS` =
  `MAX_COMMANDS`, 2048: a frame at the compositor's budget, every layer a glass with its
  recipe). The board keeps no table: it finds a write in the plan and works its
  re-blur geometry out where a pass asks.
- **A present in parts** (RFC-0101 §8e, `nexus-display-proto` `OP_PRESENT_PART` = 6 and its
  sender `present_parts.rs`, gpud `present_parts.rs`): a body longer than one IPC frame travels as
  ordered parts of one sender and one seq, at most 64 KiB, and is served once, whole; a run
  that is not one is acked malformed (`test_reject_a_part_out_of_order_or_of_another_present`,
  `test_reject_a_part_of_another_sender`, `test_reject_a_body_past_its_bound_and_a_part_without_a_header`).
  The compositor sends the parts from where the body lies on its heap (no copy, nothing on
  its stack); gpud's request queue is 32 frames deep (was 8: a present of nine parts could not
  have lain in it).
- **One bound a quantity, tied where it is used** (the third board run froze at the 21st
  window: the serializer's own 8000 bytes, a fourth copy of "64 layers" —
  `board--2026-11-18T13-29-53`, 5641 lines `windowd: flush rows fail`). The frame's layer
  budget is the wire crate's (`nexus_display_proto::FRAME_LAYERS` = 256, shared max-min fair;
  `ORDER_MAX` = the 64 windows a capture names); a present's body is the serializer's bound
  (`PRESENT_BODY_MAX` = `MAX_SERIALIZED` = 64 KiB, a constant assert in the compositor and
  in the driver). A pass of the board's executor emits up to 1536 draws — what its pass
  memory's four rings hold, computed with the rings themselves (gpud `frame_limits.rs`: the
  PDS heap's 1807 lines bound a frame, not the three rings that had been grown).
- **Past a bound a frame is degraded, never refused**: a pass asked for more draws leaves its
  lowest out (`gpud: gpu pass draws FAIL (kept= left_out=)`); a failed flush is named with its
  count at the 1st, 2nd, 4th, … time. Both lines and `windowd: layers over the frame bound (`
  are forbidden in the lanes that draw a desktop.
- **Proved along the real path, on the host**: sixty-four cascaded windows through the
  scene's encoder, the serializer, the sender's parts, the driver's gathering, the decoder,
  the planner and the board's passes (gpud `a_frame_of_sixty_four_windows_goes_the_whole_way`);
  a frame at the budget with every layer a glass serialized and decoded (windowd
  `a_frame_at_its_budget_is_a_present_the_display_driver_takes`); and the forty-window lane
  (`ci-os-many-apps`), which had shown the refused frames since 2026-11-13 and stayed green.
- **Cost follows what is seen** (`nexus-gfx frame/plan.rs`, `glass.rs`): a glass whose
  backdrop changed where the layers above hide it is not blurred again — its rows owe the
  change and the frame that uncovers it pays (`GlassCache::put_off`, `owed`;
  `gpud: glass writes (… hidden=)`). Twenty cascaded windows: one glass written for a change
  under them, where every window in reach was (`frame_hidden_glass`; the board blurred three
  or four glasses a frame, three passes each).
- **A window covered whole is hidden** (ADR-0083 amended, `windowd seen.rs`): the windows a
  frame leaves out as covered are stated `Hidden` to the lifecycle authority, which freezes
  their apps after the grace and thaws them when a pixel shows again.
- **Two faults of this package's own first images, found on the board and fixed at the
  cause**: the display driver's frame function held four boards of 14.7 KiB in 63 KiB of stack
  and overflowed its 128 KiB at the first present (now 11 KiB; the board is under 1 KiB,
  `the_board_is_small_enough_for_its_executors_stack`); and the cache's new planes were placed
  at the address the app buffers' window starts at (the context's address map is one
  host-tested file now, `gpud surface_va.rs`: `no_two_ranges_of_the_context_overlap`).
- **Insight**: `gpud: glass writes (… band_base=)` — of the band writes, those a change of the
  desktop's own surface reached; `gpud: gpu glass written (` is named again each time the
  scene grew by eight layers.
- Open, named: a damage rectangle's origin is the topmost window it lies within, not the
  surface that changed (a hover in a panel over a window is counted as that window's); a
  frame shows at most 64 windows.

### Changed - 2026-11-18 (no program names a CPU or a count of them — TASK-0365 P2)

- **The workpool sizes itself**: a worker per CPU its process may run on — the set its role
  was given, among the online ones (`nexus_workpool::workers_for`; `init()` takes no number
  and returns the count, `workers()` reads it). A worker pins itself nowhere: it inherits its
  process's set and the kernel places it inside. The fixed ceiling of four and the worker's
  self-pin to "the i-th online CPU" are gone (retired-name gate: `MAX_WORKERS`,
  `PINCHED_WORKERS`, `selftest_pinned`, `pin_worker`, `WORKER_STACKS`).
- **The workers' stacks are one lazy mapping**, sized by the worker count: one region of the
  address space, a page committed when a stack reaches it (was: four static 64 KiB arrays).
- **pinched reports the pool's own count** (`pinched: workpool ready (workers=)`: 1 on one
  hart, 7 on eight — the background role); its interaction-net counters are "the first chunk's
  worker" and "the others", on any worker count.
- **Fixed: a restarted service is placed like at boot.** init's restart path resumed pinched
  without its placement, class and time — found by the new line (a restarted pinched named 8
  workers, not 7). `scripts/qemu-test.sh` now fails a run whose pinched instances name
  different worker counts.
- Markers: `SELFTEST: workpool sized ok` replaces `SELFTEST: workpool affinity ok` (the
  self-pin round trip it proved no longer exists); `SELFTEST: workpool bounded ok` no longer
  claims a zero-worker reject (no caller names a number).
- Board (`board--2026-11-18T10-33-10`, 8 harts): pinched 7 workers at each of its four starts,
  the selftest's pool 8 of 8 alive and woken, the broker's raster and net results unchanged.
  Holders' wakes 99.16 % of 158 767 within 200 us, none above 10 ms, 5 periods missed (0, 4
  and 23 in the three runs before); no kernel-lock hold above 1 ms.
- **Open, named: the IPC round trip on the board is 57 us** (budget 64) — 56 in the run before,
  28–49 in the ten before that. It repeats within a build (48 and 49 on one image) and moves
  between builds; the one-hart lane reads 62 us on every one of them, so the path's cost did
  not change. Not measured: which CPUs the two partners of the bench sit on — the round trip
  per CPU is the first measurement of the placement phase (TASK-0365 P3).

### Changed - 2026-11-18 (who holds which time: rights handed down — TASK-0365 P1)

- **A time right is handed down as a capability.** A parent derives a right for its child and
  pins it at the fleet's `TIME_RIGHT_SLOT`; the transfer carries a time right's `MANAGE` into a
  direct child (`cap_rules::manage_travels` — never an endpoint's, never in a message). The
  child takes from it what it holds; the parent keeps its capability and revokes it in one step.
- **A right has a grain** (RFC-0120, `nexus_sched::TimeRights::derive(parent, share, grain)`,
  the syscall's third argument): the smallest part ever taken from it or below it, inherited
  and only made coarser. A right fills at most `total / grain` of the kernel's 64 slots — found
  while planning the apps' rights: an app holding a tenth of a CPU could have filled the table
  with thousandths.
- **init divides the root**: the chain's right and one right per chain service that holds time
  (handed down, then bound before the wake), and the apps' right for execd — a quarter of what
  the chain leaves, in grains of a twentieth of a CPU, sized from the machine's root. The
  chain's class and its time are one table (`affinity.rs` `CHAIN`).
- **execd hands every app a tenth of a CPU** of the apps' right between spawn and resume and
  revokes it at the reap (`app_time.rs`, a column of the sched recipe); the app names what it
  holds at start. Nothing binds an app's right yet: its first consumer is the painter's bands
  (TASK-0367 P2).
- Markers: `KSELFTEST: test_reject_an_app_claims_more_than_app_host_holds ok`,
  `execd: app time right ok (`, `apphost: time right (held_ppm=`; host:
  `test_reject_a_part_finer_than_the_rights_grain`, `test_reject_manage_of_an_endpoint_in_a_transfer`.
- Board (`board--2026-11-18T09-41-28`, 8 harts): root 6 400 000 ppm, 2 000 000 delegated (the
  chain 550 000, the apps 1 450 000), four rights handed down, three bound, none refused; seven
  app starts each held 100 000 ppm. Holders' wakes: 99.17 % of 171 190 within 200 us, none
  above 10 ms, no period missed; no kernel-lock hold above 1 ms; IPC round trip 56 us (budget
  64; 35–49 us in the seven runs before, nothing on its path changed). The share returning at
  the reap and the compositor's right after a restart are proven on the one-hart lane
  (`many-windows--2026-11-18T09-31-09`: one grain, handed to the next app after the first
  ended; five restarts, none refused).

### Changed - 2026-11-17 (a class is a weight, a guarantee is a time right — TASK-0363 P3)

- **The order of a hart** (`sched/run_queue_order.rs`, ADR-0101, host-tested): a reservation with
  budget left runs first, earliest deadline first; everything else is fair by weight — the
  earliest eligible virtual deadline. `Idle`, `Normal`, `Interactive`, `PerfBurst` are weights
  (16, 1024, 4096, 8192, times the shares), no longer priorities: nothing starves. A task's lag
  crosses a block and a steal, bounded by one slice. The rotation of shares as extra ticks is
  deleted; every timer interrupt of a user task asks the order.
- **Time rights in the kernel** (RFC-0120, `sched/reserve.rs`): the contract's table behind its
  own lock, 64 rights and 64 reservations, a hart reserved to 80 % at most. A budget is enforced
  to the clock (the timer is capped at its end), a wake applies the constant-bandwidth rule, a
  holder runs on the hart that admitted it. Capability kind `TimeRight`; sched syscall
  operation 8 (claim the root — init, once — held, derive, bind, unbind, revoke;
  `nexus_abi::time_right`).
- **The meter** (`sched/meter.rs`, the rule `HartQueues::charge`): every operation that changes
  the task a hart runs charges the running task — its record, its virtual time, its budget, the
  table's books. RFC-0120's gate G2.
- **init holds the root** and binds the display chain its time before its wake: the renderer
  30 % every 10 ms, the compositor 20 % every frame at 120 Hz, the input router 5 % every 4 ms
  (`affinity.rs` `DISPLAY_TIME`; `init: time rights`).
- Markers: `KSELFTEST: sched runtime metered ok`, `sched fair ok`, `sched time right ok`, and the
  syscall's refusals `test_reject_time_right_claim_by_stranger`, `_forged_slot`, `_beyond_held`,
  `_bind_other_task`, `_after_revoke`. Lines: `KINIT: ready latency class=reserved` (the holders'
  waits, `le200us`), `KINIT: time rights (… overruns= misses=)`, `metered=` in `hart busy pm`.
  No marker states a guarantee before the kernel lock is gone (G1).
- `docs/kernel/scheduler.md`: the scheduler's own page (queues, order, time rights, placement,
  steal, meter, lines).
- **The boot stack is checked.** A hart's queues grew to 20 KiB and were built in `kmain`'s
  frame, which never returns: 61 of the boot stack's 64 KiB, and the first trap of the idle loop
  wrote into the kernel's statics (a page fault before init ran). `HartTable::size` builds an
  entry in a frame of its own, the queues are a compile-time value, and the boot hart ends its
  boot with the number when less than 32 KiB are left at its first idle turn
  (`KINIT: boot stack (used= left= of=)`).
- **A stall of the kernel lock names itself while it lasts.** A hart that has waited 50 ms for
  the lock prints `KINIT: bkl stall <ms>ms holder=cpuN by=<id> idle=0x<mask> act=[…]`: the holder
  and one tag per hart — the spin lock it waits for (by address), a shootdown's acknowledgement,
  the kernel lock, or the stage it stands in (idle loop, unmap, timer arm). Decoding in
  `docs/testing/run-logs.md`.
- Board (`board--2026-11-18T08-25-01`, 8 harts, the desktop in use): 99.26 % of 163 507 wakes of
  a holder run within 200 us, none later than 10 ms (max 4.8 ms); no hold of the kernel lock above
  10 ms; an IPC round trip 36 us (49 us before, budget 64). Interactive waits above 10 ms 12
  (166 before), the longest 18.4 ms (11.9 ms before — one tick then, a holder's budget ahead now).
- **Open, named:** the cycle before (`board--2026-11-17T21-09-19`, the same scheduler without the
  stall line) held the kernel lock four times for 144–369 ms, each right after a large surface
  was allocated; one holder's wake waited 199 ms. The eight cycles before it show none, this one
  neither, and reading the code did not find it. The stall line stays in to name the next one.

### Changed - 2026-11-17 (a woken thread runs where it runs soonest — TASK-0363 P5)

- **Placement at the wake** (`sched/placement.rs`, host-tested): a woken task stays home when home
  takes it at once (asleep, the waker itself, or running a lower class) and nothing waits there;
  else it goes to a free hart in its affinity, home's cluster first, and that hart becomes its
  home. A hart a wake chose a moment ago is not free until it looks (its wake hint), so a burst
  of wakes spreads. The idle thief kick is gone; steals remain for work queued before a hart fell
  asleep. `KSELFTEST: sched spread ok (harts=8 placed=8)`: eight wakes occupy eight harts.
- `KINIT: hart busy pm` per window: each hart's busy share (from its time asleep) and the wakes
  placed away from home. Board (`board--2026-11-17T14-48-03`): interactive waits over 10 ms
  1.4/s (1.7/s at P8), behind a peer 4.8/s (5.6/s), max one slice (11.8 ms); bkl max_wait
  624 us. The busiest hart is cpu0 in every window — the display chain pinned there by its fixed
  masks, which TASK-0365 deletes.

### Changed - 2026-11-17 (each hart wakes for its own deadlines only — TASK-0363 P8)

- **A deadline belongs to the hart it was armed on** (`trap/own_deadlines.rs`): a floor per hart
  for its blocked tasks and its timer caps, exact after every walk and timer pop or cancel. A hart
  sleeps until its own floor or the net (`deadline_rule::sleep_arm`, host-tested), re-arms to its
  own floor after a delivery, and the boot hart is no backstop for the others — two harts no
  longer wake for one deadline. A cancelled timer cap makes the gates exact at once.
- **An arm never pushes a running task's preemption tick out** (ADR-0052): the timer is the
  earlier of the deadline and the 10 ms tick. A same-class wait ends at the slice: board max
  11.5 ms a window (25 ms before this fix, up to 161 ms at P4).
- `core/idle.rs` holds the idle hart (from `cpu_main` and the trap handler; the module-size gate
  P4's commit broke is green again); `KINIT: idle timer wakes` gains `dry=` (idle walks that woke
  nothing, counted as empty). Board (`board--2026-11-17T12-09-56`): max 15-20 empty wakes a hart
  in 10 s under use (17-29 before), stale 0-11 over all harts, dry 0; deadline 5.03 ms.

### Changed - 2026-11-17 (an idle hart has no tick — TASK-0363 P4)

- **No periodic tick in the idle loop**: a hart without a task sleeps until a deadline of its own,
  a wake on its queue, a device line, or a 500 ms safety net (`trap::idle_arm`); the preemption
  tick of the last task no longer fires into the idle loop, a shadow deadline nobody waits for is
  dropped. The boot hart sleeps too: memory pressure and swap notices wake it as events
  (`pressure_endpoint::kick`), its heartbeat is the 500 ms net.
- **Work is stolen on an event, not by polling**: a wake that queues a task behind a busy home
  hart kicks an idle hart its affinity allows (`task::wake::kick_idle_thief`).
- New line `KINIT: idle timer wakes (… empty= net= stale= max_empty= max_stray= steals=)`. Board
  (`board--2026-11-17T11-06-45`): idle system 20 wakes per hart in 10 s, all the net; under use
  98-113 empty wakes over 8 harts in 10 s (332-487 before), no slipped tick; wake latency, inputs
  and launches unchanged (`late_idle=0`, deadline 5.03 ms).

### Fixed - 2026-11-16 (a kernel deadline fires at its time, not at the next tick — TASK-0363 P7)

- **The preemption tick keeps an earlier deadline** (ADR-0052): `timer_arm` — the tick at every
  user dispatch and the idle hart's S-mode re-arm — wrote the per-hart compare register past a
  pending earlier deadline while the earliest-wins shadow still read "armed", so re-arming that
  deadline was a no-op. Every kernel deadline (fence and IPC timeouts, timer caps: pacing,
  watchdogs) fired up to 10 ms late — a 5 ms fence timeout at 10.4 ms, a 5 ms timer cap at
  5.6-12.5 ms. Board: 5.03 ms for both.
- **The deadline walk's decision is host-tested** (`task/deadline_rule.rs`: expired at the
  deadline, pending before, untimed for 0 or a clockless kind, the gate = the earliest pending);
  the deadline per kind is read by one exhaustive match (`BlockReason::deadline_ns`).
- New marker `SELFTEST: wait deadline ok`: a waitset over a 5 ms kernel timer and a fence with a
  5 ms deadline end their wait within 10 ms.

### Changed - 2026-11-16 (a window's frosted popover moves on the compositor — TASK-0354 P7)

- **The window kit's menus are motion layers** on a window's frost: a blur root
  (`.material(overlay)`) composes apart (`motion_math::composes_apart`) — the layer claims its
  glass region, and windowd blurs what lies below it in the window under the moving layer. Only a
  faded opaque pane still resets its rectangle and stays the app's.
- Board (`board--2026-11-16T15-53-32`): no `why=resets` (4 per cycle before), no app-painted
  `menuIn` episode; the menu is painted once (11.6 ms) and windowd grows it from its corner over
  280 ms.

### Changed - 2026-11-16 (one deadline walk, an idle hart takes the kernel lock only when something is due, the boot hart sleeps — TASK-0363 P6, P4)

- **One deadline walk** (`syscall::api::expire_deadlines`): receive, send, waitset and fence
  deadlines, gated by `NEXT_DEADLINE_NS`, for the scheduling syscalls, the timer interrupt and
  the idle harts. Before: three copies (the timer's and the idle hart's knew only IPC — a waitset
  or fence timeout waited for someone's syscall), and the timer re-arm walked every task a fourth
  time; it reads the gate now.
- **An idle hart takes the kernel lock only when something is due**, read without it: a deadline,
  a timer cap (`timer::next_cap_ns`, a new lower bound), a stashed line, its steal gate (decided
  before the lock), and on the boot hart memory pressure and a 10 ms heartbeat. Every idle hart
  delivers a due deadline or timer cap itself (the timer that woke it was armed there).
- **The boot hart sleeps** (WFI) instead of spinning: its timer armed for the earliest deadline,
  timer cap or heartbeat through the earliest-deadline arming (ADR-0052).
- QEMU: the idle group's takes per window 211 088 -> 946 (one hart), its time 1.85 s -> 10 ms;
  8 harts, usb-visible (all 28 fast keys) and visible green; no breach of the owner rule.
- **After a delivery the boot hart looks again** before it sleeps: a driver homed on it that the
  delivery woke gets no IPI (the first board cycle ran such a wake at the next heartbeat: 1-10 ms
  waits 4x as often, `late_idle` 859).
- Board (`board--2026-11-16T15-13-23`): the idle group's takes 15 798 a window (about 540 000
  before), its lock time 91 ms (3 974); the interactive wake as before (98.37 % within 100 us,
  `late_idle` 2); `ipc call budget` 28 us, the lock's longest wait 505 us.

### Changed - 2026-11-16 (a hart starts a task from its own queue without the kernel lock — TASK-0363 P2, step 3 of 3)

- **The idle loop picks from its own queue and starts the task without the kernel lock**
  (`neuron`: `core/dispatch.rs`, ADR-0100): the task's frame, its floating-point states and its
  address space (`satp`, cache-maintenance right) come from its scheduling record, which this
  hart holds from the pick on; the current task per hart moved out of the task table
  (`sched::runs_here`), the table of which hart is on which space is atomic, and one switch
  (`enter_space`) serves the locked and the unlocked path. A task the record cannot start goes to
  the locked path already picked; the steal and the idle hart's deliveries keep the lock.
- **A kill and a freeze withdraw** (`Scheduler::withdraw`): under the queue lock of the hart that
  holds the task they take it off its queue or find it running there and leave a pending order —
  one decision, so a hart never starts a task another hart is reaping (before: two lock takes).
- **The floating-point states moved into the record**, held like the frame; the address-space
  manager keeps the record's view of a task's space where it records the task as an owner.
- QEMU 1, 2 and 8 harts and the usb-visible desktop (32/32 steps): no breach of the owner rule.
- **The idle loop's lock time is split** (`KINIT: bkl idle split`: the dispatch's fallback, the
  secondaries' steal, the boot hart's delivery with its events and its deadline walk). Board
  (`board--2026-11-16T12-40-08`): the dispatch holds the lock 0 us; the idle group's 3.4-4.7 s a
  window are the boot hart's delivery (events 1.6-2.2 s, the walk over every task 1.4-2.0 s),
  next for TASK-0363 P6 and P4. The lock's longest wait: 399 us (5-6 ms before step 2).

### Changed - 2026-11-16 (a queued task's frame is the hart's that takes it — TASK-0363 P2, step 2 of 3)

- **A task's saved frame lives in its scheduling record** (`neuron`: `sched/record.rs`): at a
  fixed address for the life of the kernel (a static block for pids 0-63, then blocks of 64 that
  are never moved or freed), outside the task table that moves when it grows — so the hart that
  takes a task off its queue reaches its frame without the table or the kernel lock (step 3).
  `Task::frame()`/`frame_mut()` keep their signatures.
- **Who holds the record is stated** (`run_queue::Owner`: free, queued on a hart, running on a
  hart), handed on by the scheduler under the queue lock at every enqueue, pick, steal, block and
  exit. A frame may be touched by its running hart or, while the task is free, by the kernel lock's
  holder — never while it is queued. Every access checks it and names the call site that breaks it
  (`KINIT: FAIL frame owner`).
- **Two breaches it found, fixed**: the timer preemption saved the interrupted task's registers
  after requeueing it, and `yield` requeued its caller before the trap exit wrote its return value
  and pc — both harmless under the kernel lock, both a stale frame for a thief once the lock goes.
  The preemption saves first; `yield` asks (`Context::yield_after`) and the trap exit requeues the
  caller once its frame is complete. QEMU 1, 2 and 8 harts and the usb-visible desktop: no breach.
  The checks cost about 3 us of a call's round trip in QEMU (54 -> 56-57 us). Board
  (`board--2026-11-16T11-07-28`): no breach, 8 harts, the kernel lock's longest wait 557 us; the
  `ipc call budget` was red (68 us against 64) as on one boot of five before this step — the
  round trip is bimodal per boot, followed up in TASK-0363 P5.

### Changed - 2026-11-16 (a pass planned once, painted by bands; a row costs its damaged columns — TASK-0367 P1, P3)

- **A paint pass is planned once** (`app-host`: `pass_plan.rs`, TASK-0367 P1): the boxes, their
  animation slots and text runs a pass picks, its animation snapshot, caret and scroll views
  form an immutable `PassPlan` that the row painter only reads. Any band of a pass's rows is
  painted from it by any thread, byte-equal to painting the rows in order (host: 1 to 8 bands on
  threads, bands in reverse over garbage, every row alone; glass, capsule keys, a stroked icon,
  an animated box, a scroll view, text with halo, clip, ellipsis and a selection). The bands go
  to every hart once the runtime's workpool can carry them (TASK-0366, behind TASK-0364's
  threads).
- **A row costs its damaged columns** (TASK-0367 P3): a frame whose damage names columns
  (TASK-0351 P15) paints only those — the pass picks the boxes whose pixels, shadow, text halo or
  a stroke's round cap may reach them (`pass_plan::meets_cols`), the ground and the straight-alpha
  conversion touch only them. Host: 56 column windows swept across the scene, every one equal to
  the whole row there, nothing written outside (a mutation that drops the overhang margin fails
  at the icon's cap). A motion layer that goes widens its frame to full rows. Board
  (`board--2026-11-16T09-14-28` against `T12-29-26` of 2026-11-14): a 17-row damage of about 300
  px paints in 93-194 us a frame (913-986 before), 42 rows of about 1 800 px in 0.9-1.3 ms (3.8),
  a menu's enter in 3.6-9.3 ms (13.1). A tall narrow damage still costs its rows (3 541 px over
  187 rows: 5.7 ms) — the per-row cost of the boxes that cross it is the next cut.

### Fixed - 2026-11-13 (a modal that enters as a motion layer is modal at once; test-all green)

- **The modal edge on every present** (`app-host`: `probe/band.rs::present_frame`): the app told
  windowd a modal opened (`modal.on`, `apphost: modal open`) only when base rows painted. A modal
  that enters as a motion layer (the shell's power alert since the motion layers, TASK-0354 P2)
  changes no base row, so windowd held the window non-modal until the next paint — the clock's
  minute, 40 s on the usb-visible lane, which went red on it. Now it is modal with the first
  present after the tap. Board (`board--2026-11-14T12-29-26`): four alerts, each `win modal on`
  right after its tap; a backdrop press closed the alert alone.
- **A backdrop press is acknowledged by its dismiss** (`tools/qmp_scenario.py`): the harness took a
  press on a modal's backdrop (no handler, `hit=None`) for a miss and pressed again — the second
  press closed the panel under the modal. `apphost: modal dismiss (reason=backdrop)` now ends it.
- **The kernel lint** (`clippy::collapsible_if` in `trap/budgets.rs`) that kept CI's kernel job red
  since the S1 push is fixed (`b4cab405`). `just test-all`: every host gate and the 17 QEMU lanes
  green (smp1 … ota-backstops); the board lane is the operator's.

### Changed - 2026-11-13 (each hart's run queues behind that hart's own lock — TASK-0363 P2, step 1 of 3)

- **The run queues left the kernel lock's aggregate** (`neuron`: `sched/run_queue.rs`,
  `sched/mod.rs`): one bounded queue per class and the running task, per hart, in fixed storage
  (a queue operation no longer allocates) behind that hart's own lock in a table the machine
  sizes. The lock is a leaf: held for one queue operation, and a second hart's queues are
  reached only by try-lock. `Scheduler` keeps its API and its callers, who still hold the kernel
  lock — what this step changes is where the queues live, not who waits for whom; the dispatch
  off the kernel lock is steps 2 and 3, and the phase's board gate is theirs.
- **A thief judges a task under its hart's queue lock**: a task it may not run leaves that queue
  only for a place that took it — the front of its home hart's queue — and stays where it is
  when that queue is full or held. Before, it was popped first and pushed back after.
- **The scheduler's rules run on the host** (`sched/run_queue_tests.rs`, 22 tests: class order,
  round-robin, the bounds and every `test_reject_*`, the ring past its wrap, set-qos, purge, the
  steal by class and affinity, the park, 20 000 random steps without a task lost or doubled).
  The tests they replace (`sched/tests.rs`) sat in a module only the kernel target compiles and
  ran nowhere. QEMU with 1, 2 and 8 harts: `KSELFTEST: work stealing ok`, `steal park ok`.
  Board (`board--2026-11-13T14-35-33`): ladder 118, 8 harts, the same selftests and the same
  red kinds as the cycle before; an interactive wake waits 17 us in the mean, 1.6 ms at most.

### Changed - 2026-11-13 (an arc costs the pixels it crosses, a menu's enter repaints the menu — TASK-0367 P4, TASK-0354 P7)

- **A corner asks only the columns its arc crosses** (`nexus-scene-raster`: `shapes::arc_band`,
  TASK-0367 P4): a rounded fill, a glass reset, a border ring, the top shine and a drop shadow
  computed a distance field for every pixel of a corner's columns — and a capsule's every row is
  a corner row. Now the columns clear of the arc are skipped or joined to the row's span, and a
  shadow no longer walks the element it is knocked out of. Byte-equal to the pixel paths (600
  random capsules, circles and wide radii, 60 000 rows; the widest radii keep the whole corner).
  Host, a keypad of 20 capsule keys with border, shadow and shine: 21.5 → 8.0 us a row. Board
  (`board--2026-11-13T13-50-14` against `T13-12-28`): the calculator's 340×600 first frame
  spends 22.1 ms in its boxes, before 57.9; the other windows 24.3-26.5 ms, before 26.6-30.6.
- **An enter the app paints damages what moves** (`app-host`: `motion_math::moved_extent`,
  TASK-0354 P7): the damage of an animated node was its own rectangle — for a window menu the
  window-wide layer that holds the popover, 600-700 rows a frame. It is now the boxes that move
  with it and paint, with their shadows' reach. Board: a menu's enter repaints 136-259 rows at
  8-15 ms a frame (median), before 604-698 rows at 37-42 ms.
- **A refused motion layer says why** (`apphost: motion in app (token= why=)`, once per enter):
  the board cycle before had to read the reason from the code. Board: the window kit's menus
  and a window's fades say `why=resets` — a blur root on the window's frost.

### Changed - 2026-11-13 (a window's frost may carry a motion layer, a stroked icon costs its segments, a tint is divided once — TASK-0354 P7, TASK-0367)

- **A window's frosted base may carry a motion layer** (TASK-0354 P7, RFC-0109 amended): a
  `.transition` enter in an app window is rastered once and moved by windowd like the shell's
  panels, when every box of its subtree lies over the base (`motion_math::composes_apart`: none
  resets its rectangle to a translucent tint). A layer's rows are painted on a clear ground (on
  the page base a window's frost was in the layer twice — the reason windows were refused).
  **Not yet the window kit's menus** (board `board--2026-11-13T13-12-28`: no window layer, three
  `menuIn` episodes still in app-host's path at 37-42 ms a frame, before 49-58): their popover
  is a blur root of its own and resets its rectangle. P7 stays open.
- **A stroked symbol costs its segments, not its pixels times its segments**
  (`nexus-scene-raster/src/strokes.rs`, TASK-0367): the segments of a row are walked once and
  each visits the pixels its own extent reaches; byte-equal to asking every segment at every
  pixel (400 random cases against the first form). Host: eight 24-px icons 68.7 → 9.6 us a row,
  four 64-px icons 84.9 → 9.0 — the board's raster split had named the boxes as a first frame's
  largest stage. Board (`board--2026-11-13T13-12-28` against `T12-18-30`, the same first
  frames): boxes 32.4 → 26.6, 35.2 → 27.3, 42.9 → 30.6 ms — and 58.4 → 57.9 ms on the 340×600
  surface of 97 boxes, whose cost is not its strokes.
- **A tint is divided out once** (`app-host/src/straight_alpha.rs`): four partial pixels equal
  to the four last converted take their result — a glass tint over a whole surface cost the board
  30 ns a pixel (62 of a first frame's 92 ms). The four are held and compared as one 128-bit
  word: a slice compare of 16 bytes is a call on the OS target and ate the gain. Board: the
  greeter's 1920×1080 surface 61.6 → 22.6 ms (30 → 11 ns a pixel), windows 10.7 → 5.3 and
  11.8 → 6.1 ms.
- **`wiggle` is the design's shake** (`animation::shake_px`, TASK-0354 P13): eleven stops over
  500 ms (0, −1, 3, −6, 6, −6, 6, −6, 3, −1, 0 px), eased between stops on the design's curve —
  it was a sine of a fixed amplitude over the fast duration.

### Added - 2026-11-13 (a menu opens from its corner, loops keep the design's time, a row's time is split, time as a right is modelled — TASK-0354 P11, TASK-0367 P0, TASK-0363 P1)

- **`menuIn`** (motion token 10, design artifacts: menu entrance): a menu fades in while it
  grows from 0.92 on the spring in the quick step, out of the corner it hangs on — on each
  axis the edge of what it paints (its shadows' reach aside) nearer the edge of the node
  carrying the `.transition`. No origin crosses the wire: app-host adds the offset that turns
  the compositor's scale about the centre into a scale about that corner
  (`motion_math::anchor_shift`); the corner rests within a pixel through the whole motion. An
  enter app-host paints itself (a menu in a window — the board ran this path) scales about the
  same corner (`motion_math::anchor_point`, the node's anchor and its damage). The window kit's
  two menus and Stash's selection menu use it (they dropped in on `slideDown`).
- **Loops on a time grid** (`app-host/src/loop_math.rs`): the indeterminate progress pip crosses
  its track in 1.1 s on the smooth curve, a skeleton's shimmer band its block in 1.4 s
  ease-in-out (`LOOP_SHIMMER`, new) — a position is a function of the clock, no spring
  re-fires, every loop of a kind is in phase. Both shared one overdamped spring (~1 s).
- **`apphost: raster split (…)`** (TASK-0367 P0): once per app-host process, its first full
  surface is painted with a clock read between a row's stages — ground, boxes, text runs,
  straight-alpha conversion — and the sums are printed with the clock reads' cost stated and
  taken off. Numbers, no rung.
- **RFC-0120 (seed) and `nexus_sched::time_right`**: time as a right, decided on a host model
  before kernel code — a share of the harts' time derived only as a subset, a reservation (a
  budget per period, earliest deadline first) admitted against its hart's capacity, a revoke in
  one step by generation, and a steal or migration that moves a reservation whole, is admitted
  on the target, keeps the source reserved until the migrant's deadline and never lets the
  migrant arrive denser than its share. 13 host tests, among them conservation over 10 000
  random steps; answers gate G3 of `TRACK-TIME-AS-RESOURCE`. No kernel code yet.

### Added - 2026-11-13 (the frames are painted with the vector unit — TASK-0362 P4, ADR-0099 rule 4)

- **`nexus-paint-kernels`** (`userspace/ui/paint-kernels`): the two loops a frame spends its
  flat pixels in — a span set to one pixel (`fill`) and one colour laid over a span, source
  over (`blend`) — each as a scalar reference and as a vector form in assembly that leaves the
  same bytes. The vector form takes its step from `vsetvli`, so it names no register width
  (16 bytes on the emulator, 32 on the board), and moves bytes, so a row needs no alignment.
  No program is built with the vector extension.
- **Used where the frames are painted:** the row painter's spans (`nexus-scene-raster`
  `blend_span`, `set_span`) and app-host's row grounds call the kernels — apps, motion layers
  and animations without a source change. app-host chooses once at start from the kernel's
  answer: `apphost: paint kernels (vector= width=)`. A span below sixteen pixels stays scalar,
  so a thread that paints nothing longer never gets vector registers kept for it.
- **Proof:** one run for every machine (`proof::run`, 8 192 spans of any length, byte offset
  and alpha against the reference, digest pinned from the reference on the host):
  `SELFTEST: paint kernels ok (vector= width= spans= digest=)` on every lane and the board;
  the measurement program under the user-mode emulator at 16, 32, 64 and 128-byte registers
  prints the same digest, and the painter's seven scene digests are unchanged. A run in which
  the kernel offered the unit and a program paints scalar fails (`scripts/qemu-test.sh`).
- **Measured on the board** (`docs/board/measurements/2026-11-13-paint-kernels/`): on the stock
  system the fill scene 3.2 → 0.6 ns per pixel and the translucent scene 53.5 → 15.5 (the
  compiler's own vectorisation of the whole program reached 0.5 and 21.3), a 1920-pixel blend
  35.8 → 1.1 ns per pixel. On our system (`board--2026-11-13T10-38-20`) the same motion layers
  cost 7–23 % less (343×122: 3 760 → 3 060 µs; 391×548: 45 992 → 38 054) and three of six
  launches are inside the 300 ms budget (two before): a real layer's row is mostly per-pixel
  work the kernels do not touch yet (TASK-0367).
- **Docs:** `docs/graphics-ui/paint-kernels.md` (what a kernel is, how a program chooses, what
  proves a vector form, how the next one is added).

### Changed - 2026-11-12 (every userspace program is built for one hard-float target — TASK-0362 P3, ADR-0099)

- **Build:** userspace is `riscv64gc-unknown-none-elf` (F and D, arguments in the float
  registers); the kernel and the first-stage loader stay `riscv64imac-unknown-none-elf`.
  There is no second userspace target: `.cargo/config.toml` carries one flags block per
  target, the justfile `os_target` / `kernel_target`, the scripts `TARGET` / `KERNEL_TARGET`;
  the boot payload lies beside the kernel. Container, CI and the host checks install both.
- **Gate:** `scripts/check-image-budgets.sh` reads every service image's float ABI from its
  ELF header and fails on a soft-float one — `float ABI 36 hard float, 0 soft float`.
- **What the image needs is checked, not assumed:** a hart whose node does not state F and D
  is no logical CPU (`nexus_fdt::Topology::read(…, requires)`, by either binding of the tree;
  `rv64gc` counts), and a boot hart without them ends the boot with one line that names what
  is missing (`topology::PROGRAMS_NEED`, `Source::BootHartUnfit`). Tests on a synthetic tree
  with an integer-only hart: `a_hart_that_cannot_run_the_systems_programs_is_no_cpu`,
  `test_reject_a_boot_hart_without_what_the_systems_programs_need`,
  `test_reject_a_boot_hart_that_cannot_run_the_images_programs`.
- **Determinism held:** the SVG golden digest (`SELFTEST: svg local determinism ok`,
  `SELFTEST: pinched svg ok`) is unchanged under hardware floats; no flag relaxes float math.
- **Detector:** the float soak takes the registers a caller keeps across a call aside and
  gives them back, since the program's own code may now hold values there.
- **Measured on the board** (same apps, `board--2026-11-12T15-31-27` soft float →
  `board--2026-11-13T09-35-00` hard float): motion layer 402×240 123 662 → 18 506 µs,
  391×548 310 679 → 45 992 µs, 343×122 23 6xx → 3 76x µs (6.3× to 6.8×); a 41-row motion
  pass 74.3 → 9.1 ms; app launch `render_ms` 362–1142 → 99–442 (two of six launches inside
  the 300 ms budget, none before; no `ux launch FAIL`, one before). The SVG icon raster has
  no line of its own in the board log — its share is inside `render_ms`.

### Added - 2026-11-12 (a thread's vector registers are its own, and a program asks what every CPU offers — TASK-0362 P2, RFC-0119)

- **Kernel:** the vector unit follows the float unit's rule with its own switch and its own
  state (4 control words and 32 registers of the machine's width, allocated at a thread's
  first vector instruction; zeros, no type set). The rules are one, applied per unit
  (`fp_rule::Kind`); the instruction decode that picks the unit is its own pure module
  (`fp_inst.rs`), every register routine sits in `fp_regs.rs`. Vector registers are kept
  across syscalls. The width is read from each hart's own register; the unit is offered only
  when every hart states V and reads the same width (16 to 256 bytes) — a hart that differs
  withdraws the offer before any thread runs.
- **The kernel runs under one vector configuration** (length, type and start as after reset,
  from every trap entry of a vector thread; the thread's own come back at its return). Found
  by measurement: the emulator translates code per vector configuration, so with a thread's
  setting left on the hart the lock budget on eight harts was red in 2 of 2 runs (waits up to
  96.7 ms, one `spawn` holding 95 ms); with the rule, green in 3 of 3 (waits 5.7–10.1 ms).
- **ABI — what the machine offers:** topology query `OFFERS` (5) of the sched syscall, one
  word (`nexus_sched::Offers`, `nexus_abi::sched::offers()`): floats, vectors, Zba, Zbb, Zbs,
  Zfh, Zvfh, and the vector register width in bytes. A bit is set only when every CPU carries
  the extension and, for a unit, the kernel keeps its state; a reader refuses a word that
  contradicts itself (`test_reject_a_word_that_contradicts_itself`,
  `test_reject_a_width_no_register_has`).
- **Standing detectors:** one soak harness (`unitsoak`) for both register sets, run for the
  units the answer names. `vsoak` compares every byte of `v0`–`v31`, the length, the type and
  the control register of two threads with different settings after each of 10 000
  hand-overs. Markers: `SELFTEST: vsoak ok`, `SELFTEST: hw probe ok (` (only after the soaks
  the answer started passed and the thread's own registers have the stated width),
  `KSELFTEST: vector state lazy ok (`, and with more than one hart
  `KSELFTEST: vector state moved ok (`; the FAIL forms are errors in every profile. QEMU green
  with 1, 2 and 8 harts (16-byte registers); the board with 8 harts in two clusters
  (32-byte registers: `hw probe ok (float=1 vector=1 vector_bytes=32 own_bytes=32
  word=0x200000001f)`, ladder 116 rungs).

### Added - 2026-11-12 (a thread's floating-point registers are its own, kept from first use — TASK-0362 P1, RFC-0119)

- **Kernel:** a thread has no floating-point state until its first floating-point instruction
  (an illegal-instruction trap gives it a state of zeros and runs the instruction again). The
  registers are written to the state at a trap entry only when the hardware says they changed,
  and loaded before the thread runs unless the hart still holds exactly that state (a token
  per write, a token per hart). A thread without a state runs with the unit off — whatever
  its frame says — and costs two tests per trap. The rules are a pure module
  (`core/trap/fp_rule.rs`, 12 host tests, random schedules over 4 harts and 9 threads); the
  hooks sit at the two places every path passes (`trap.S`, the idle loop's staged resume).
- **The unit is off while the kernel runs** (hart bring-up, every trap entry; checked at every
  return to user mode). Found by measurement: under the trapped thread's unit state one timer
  tick held the kernel lock 12–18 ms on eight emulated harts and the lock budget was red in
  5 of 5 runs; with the unit off, 0 waits above 10 ms in 4 of 4.
- **Standing detector `fpsoak`:** two threads hold their own patterns in `f0`–`f31` and the
  control register, hand the hart over 10 000 times by fence (every round a wake, so a pin
  moves them: 100 hops over the CPUs of the set), then compute at once for several ticks.
  Markers: `SELFTEST: fpsoak ok`, `KSELFTEST: fp state lazy ok (…)`, and with more than one
  hart `KSELFTEST: fp state moved ok (…)`; `KSELFTEST: fp state FAIL (` is an error in every
  profile. QEMU green with 1, 2 and 8 harts.
- **Telemetry:** the first twelve long lock waits and holds are named per measurement window
  (the bring-up burst used up the lines before; a red window now names its own).
- **Recorded for the scheduler (TASK-0363 P5):** a pin places a thread only at its next wake —
  a thread that only yields keeps running outside its new set.

### Decided - 2026-11-12 (one hard-float userspace target, vectors asked for at run time — TASK-0362 P0, ADR-0099)

- **Measured before the kernel work:** the row painter and the SVG raster, unchanged, built
  soft-float, hard-float and hard-float with the compiler's vectorisation, timed on the board's
  stock system (`docs/board/measurements/2026-11-12-float-and-vectors/`, instrument
  `rasterbench/`). Soft float costs 3.7× to 12.3× on every path that computes a coverage
  (a page: 2 264 → 226 ns per pixel; the SVG logo: 313 → 54); the vectorisation moves only the
  integer spans (a flat fill 3.2 → 0.5 ns, translucent cards 47 → 21); eleven digests are equal
  across the three builds, on the board and under the emulator.
- **Decided (ADR-0099):** every userspace program is built for one hard-float target and the
  soft-float target leaves the build; the kernel stays integer-only and keeps a thread's
  registers only from first use; a hart without F and D is not started; the vector extension
  is no build flag — a vector kernel has a scalar reference, is chosen at run time and reads
  the registers' width (32 bytes on the board, 16 on the emulator).
- **Recorded for the painter's task (TASK-0367):** hard float is necessary and not enough for
  a frame (a full window at the page's cost is 469 ms); a drop shadow is the most expensive
  thing a row paints; an SVG app icon costs 40 times the logo per pixel, all of it in the
  raster stage.

### Changed - 2026-11-12 (a device interrupt is taken on the hart its driver runs on — TASK-0330 P8, RFC-0118)

- **A bound line is enabled in one PLIC context: its binder's home CPU's.** Until now every
  binding went to CPU 0's context and only CPU 0 unmasked the external interrupt, so a driver
  on another hart was woken across harts. The line follows the binder when it is pinned
  elsewhere or migrates (off in the old context, then on in the new); a home without a context
  sends it to the lowest online CPU that has one, and with none the bind is refused (`EINVAL`).
- **A claim is completed where it was made, while the line is enabled there.** A move under
  an outstanding claim waits for the completion; a line without a driver is completed, then
  disabled (the order was the other way round — a controller that follows the specification
  ignores that completion and the line never fires again); a line whose driver died is
  released the same way, so the driver's successor binds a line that can fire.
- **Every hart unmasks the external interrupt** when it joins the scheduler and delivers what
  it claimed — from user mode at once, from its idle loop otherwise; a hart that stashed a
  line does not sleep on it.
- The rules are pure and host-tested against a controller as specified (`core/irq_route.rs`,
  10 tests, 10 000 random events); the routes and every enable write sit under one leaf lock,
  not the kernel lock. Proof on a multi-hart lane: `KSELFTEST: irq off boot hart ok (cpu=1
  irq=5)` — the block device's line, delivered where its driver runs; on the board (build
  `dev-0f0ef702`) `(cpu=6 irq=101)`, the storage host. The board ladder requires the line, with
  `per-hart state ok` and `smp online ok` (109 rungs).

### Changed - 2026-11-11 (every hart the device tree names runs — TASK-0330 P1, RFC-0118)

- **No constant counts harts.** The kernel builds one topology from the tree's `/cpus`
  (enabled harts, `cpu-map` clusters, the interrupt controller's `interrupts-extended`):
  logical CPUs dense from 0, CPU 0 the boot hart whatever its hart id, `hart_of`/`cpu_of` the
  only translation, hart ids 64 bits wide and never an index. `MAX_CPUS`, `ALL_CPUS_MASK` and
  the PLIC context table are deleted and retired by name (`scripts/check-retired-names.sh`).
  A CPU the controller has no context for takes no external interrupts and is named — the old
  fallback number wrote registers beyond the controller's window.
- **Per-hart state is sized at boot.** `HartTable<T>` (`sync/hart_table.rs`, host-tested)
  holds the boot hart's entry in the image and the others on the heap, sized once before a
  secondary starts; a failure is `KPANIC: smp slab`. New boot proof on every lane:
  `KSELFTEST: per-hart state ok (harts= unsized=0)`. `KSELFTEST: smp online ok` now carries
  `harts= clusters=`.
- **A hart is started at its physical address, every time,** with the physical address of its
  CPU's entry record: the stub takes stack and logical CPU from the record, never from the hart
  id (the old stub indexed a four-entry table with it). Secondary stacks come from the frame
  pool with an unmapped guard frame. A start the firmware refuses is named and the next hart is
  still tried; the gate judges every CPU of the machine.
- **A CPU set is 64 bits in the kernel and the ABI** (`nexus_sched::CpuSet`); an empty set, a
  set naming a CPU the kernel does not run, or one naming no online CPU is refused (`EINVAL`),
  never clamped. **A program asks for the machine** (operation 7 of the sched syscall,
  `nexus_abi::sched::topology` / `online` / `hart_of`) and places by role
  (`nexus_sched::Placement`): init, execd's sched recipes, the workpool and the selftest derive
  their sets from the online set the kernel reports — no mask is written anywhere.
- **Proof.** One hart and two harts green (`just ci-os-smp1`, `just ci-os-smp` — the two-hart
  lane's first green since 2026-10-20); eight harts: 10 of 10 boots with all eight online, none
  lost, no panic (`docs/board/measurements/2026-11-11-n-harts/README.md`; before: four of
  eight started). A multi-hart QEMU lane runs on the host's wall clock, so two timing verdicts
  (`ipc call budget`, `console off lock`) are rungs there (`config/fail-marker-allow-mttcg.txt`)
  and stay verdicts on the one-hart lanes and the board. Reference: `docs/kernel/topology.md`.
- **The lock says who made a hart wait.** Three bounded diagnostics (first twelve lines each,
  above 10 ms): `KINIT: bkl long wait … for= deferred= passed_over=`, `KINIT: bkl long hold …
  by=` (any holder, not only syscalls) and `KINIT: fault long step=`. They found the multi-hart
  lane's red `bkl budget` (waits of 44–155 ms): not the lock — the host's page fault on the
  guest's first touch of a 2 MiB region, taken while a fault zeroes a frame under the lock. QEMU
  now preallocates the machine's memory (`-mem-prealloc`, `QEMU_MEM_PREALLOC=0` to turn off):
  six of six two-hart boots green after it (`max_wait` 2.3–10.1 ms), and the wait budget stays a
  verdict on that lane.
- **On the board** (build `dev-c22532d5`): `KSELFTEST: smp online ok harts=8 clusters=2` (was
  four of eight), `per-hart state ok (harts=8 unsized=0)`, 31 placements applied against
  `online=0xff`, `bkl budget ok (max_wait=2476us max_hold=1ms)`, `ipc call budget ok (rt=32us)`,
  no long wait or hold in the session. Open in the phase: an interrupt follows its home CPU.

### Fixed - 2026-11-11 (a page table is never freed under a hart — TASK-0330 P6)

- **A hart without a task runs on the kernel's own address space.** A task killed by its fault
  or ended by an order with nothing else runnable left its hart on the dead task's page table;
  the parent's reap on another hart freed it, and the idle hart's next translation miss walked
  freed frames (four of five board boots froze; on four emulated harts a kernel page fault in
  one boot of four). Both trap paths now leave through `trap::pending::park_hart`, a task
  released from its own exit leaves before the release.
- **The free asks who runs there.** The kernel records which space each hart's `satp` names
  (`mm/hart_spaces.rs`, host-tested); `AddressSpaceManager::destroy` refuses while any hart is
  on the space (`HeldByHart`, `EBUSY`) — a refused free keeps the page table and prints
  `KSELFTEST: address space free FAIL`. New boot proof on every lane:
  `KSELFTEST: address space held by hart ok`. Reference: `docs/kernel/hart-spaces.md`.

### Changed - 2026-11-11 (a service runs only where its device exists — TASK-0363 P0)

- **The device tree decides, no service probes.** The service topology declares which
  services stand on a device plane a machine may lack (`PLANE_NEEDS`: the network owner, the
  ingress service, the distributed bus). init's resume set is the boot target's graph on this
  machine (`boot_graph::ResumeSet`): a service whose plane the tree lacks stays suspended and is
  named (`init: withheld svc=<n> (no net plane)`). Host tests refuse a plane need in the core
  graph or behind a stage barrier.
- **The network owner reads its window once.** Its 20-second `yield` retry of the device
  bring-up and the endless `yield` loop it called a halt are deleted — on the board, which has
  no such device, the probe's mappings were 18 % and its yields about a quarter of the kernel
  lock's held time in the fence window. A bring-up failure on a machine that has the
  plane names itself and exits; the supervisor decides what follows.
- **The restart proof waits on events.** The harness's supervised-restart storm asked the
  route again by `yield` and read its ping's answer with a receive nothing could end; a ping
  that reached a dying instance hung the ladder's tail (the board, under a login). Crash order
  and ping are now exchanges that end by the answer or the peer's death, the comeback is the
  parked route ask — no yield, no 30-second deadline.
- **The heap proof measures its own cost.** `SELFTEST: heap 32m` read the pool's free count,
  which is everybody's number: an app exiting during the touch failed it on the board. It reads
  the harness's own resident bytes.
- **The split order is decided (ADR-0098).** Ten 10 s windows with the desktop in use: the idle
  loop holds the kernel lock 39 % of the wall time, IPC is 79 % of the work's lock time, memory
  16 % with the only holds above 1 ms (`vmo_runs`); 98 % of the interactive class's waits above
  1 ms are placement on one hart. Order: the idle loop and the run queues, IPC, memory.
- **The baseline in windows.** The kernel's lock-share, ready-latency and yield lines are
  printed again in 10 s windows from `SELFTEST: input window open` on (telemetry op 6), so the
  interactive class is measured while the desktop is in use.

### Changed - 2026-11-11 (a held capability is counted at its object — TASK-0330 P5)

- **A receive and a close cost what they touch**: an endpoint and a memory object count the
  capabilities held to them — in tables and in messages — where one is made and dropped
  (`cap/held.rs`, RFC-0102). Last-sender EOF, `PeerClosed`, an endpoint's death, a memory
  object's reclaim and `vmo_destroy`'s sole-owner check read those counts; the walks over every
  task's capability table under the kernel lock are deleted (the receive's alone was 58 % of
  the lock's time on the board), and so is the census an endpoint create ran per dead endpoint.
- **A capability cannot be turned into another**: a held capability's kind and rights are
  fixed when it comes into being and it moves through a message as itself — the receive path
  no longer rewrites which endpoint a moved capability names. One to an endpoint or a memory
  object is made only at the live object or from a held one with a subset of its rights; a
  read-only alias has no way back to the writable kind (`test_reject_*` on the host for every
  door).
- **No capability outlives its object's id**: a memory object is not destroyed while a
  capability is held to it, and a dead endpoint's id is reused only when none is. A capability
  travelling in a message now counts for the memory object's lifetime too (the old walk saw
  tables only).
- The capability table and its tests compile and run on the host (`just test-kernel`); the
  old property test never ran.
- **A late dispatch says what it waited behind** (TASK-0363 P0): `KINIT: ready latency` counts
  the waits above one millisecond by what the task's hart ran when it became runnable
  (`late_idle`, `late_lower`, `late_peer`), and `KINIT: yield top` names the three tasks that
  yield most — the measurement the scheduler's rebuild starts from.

### Added - 2026-11-10 (the SMP lane opens — TASK-0330 P0)

- **The kernel lock says where its time goes**: every take names its holder (a syscall number,
  the timer, an IPI, an external interrupt, a fault, the scheduling loop) and the boot-end
  fence prints the steady window's time per subsystem (`KINIT: bkl held us`, `bkl takes`,
  `bkl top sum`); a runnable task's wait for a hart is counted per QoS class
  (`KINIT: ready latency class=`); each hart states its speed as the time of one fixed loop
  (`KINIT: cpuN speed`) and the boot states what the tree says the harts offer
  (`KINIT: isa from hart=`). First finding: a blocking receive and a capability close walk
  every capability table under the lock — TASK-0330 P5.
- **The board's baseline (2026-11-11)**: four of eight harts hold the lock 96 % of the steady
  window; the receive's walk alone is 58 % of that time (145 µs per take), a device asking for
  a lazy object's runs commits under the lock (1.46 ms per take), and an interactive task
  waits 1.5 ms on average for a hart. The harts run at the stock system's clock and all eight
  state F, D and V (`docs/board/measurements/2026-11-10-smp-baseline/`).
- **The lane is planned as data**: TASK-0330 P0–P5 and TASK-0362–0369 (hard float and vectors,
  the scheduler with time rights, threads and a futex, placement by load, the runtime, app-host
  on several harts, the compute broker's second version, pictures and the Images app), the
  milestone's steps L7, L8.3, L9.1 and L9.2; RFC-0102 (lock classes, ranks, budgets) and
  RFC-0118 (n harts from the device tree) seeded. `nx ledger step … --after <KEY>` places a new
  step in the order.

### Fixed - 2026-11-09/10 (the design on the board — TASK-0353)

- **The design package closes on what today's vocabulary can express**: of the design artifacts'
  1107 deltas 942 are built; the 165 that need a capability the system lacks moved, each with its
  id, to TASK-0354 (motion), TASK-0359 (drawing and layout), TASK-0360 (DSL controls, anchored
  surfaces and triggers, RFC first) and TASK-0361 (live data); of the 81 transitions 41 run on a
  token, every token's curve pinned at named times (`motion_samples.golden`). A hover is
  measured on the board (`apphost: hops hover (n= rastered=0)`).

- **Translucent pixels reach the screen at their own colour**: app-host handed the compositor its
  base and motion-layer rows premultiplied while the compositor reads a client surface as straight
  alpha (RFC-0109) — every translucent pixel was multiplied by its alpha twice, so the light glass
  tint (`#ffffff80`) showed as a quarter-white and the light taskbar went grey. Every row is now
  converted once before it leaves (`straight_alpha.rs`), as the scroll bands already were.
- **A shadow reaches past its box**: the painter cut a control's shadow flat at the box's top and
  bottom rows; it now paints the rows the shadow reaches, and app-host's damage covers them.
- **The caret stays** after another surface declared one (one declaration per surface); **an
  overlay sidebar covers what is under it** in a small window, without dimming.
- **The pointer is the design's** (outline, body and shadow for the arrow too, hot spot at the
  tip); **the launcher glyph** is the project's own icon; **the screenshot panel is glass**; a
  menu's check carries the design's weight (`Icon { stroke: 2.6 }`, a new `stroke` prop).
- **Floating surfaces are frosted again**: menus, popovers, alerts, modals, toasts and the
  floating action bar take the new `glassOverlay` role over the regular blur as a stack's root
  (the design system's glass overlay), opaque where nested and under reduce transparency.
- **Scrolling and the launcher's icons come back**: a scroll layer counted as covered by any bare
  overlay's box — an invisible full-window host covered every list and the launcher's grid, which
  then scrolled and drew nowhere; now only what an overlay paints covers a layer.
- **A second Print keeps the screenshot session**: a refused second freeze closed the open
  overlay and left the screen frozen with no way out.
- **Hover where the design has it**: the window's buttons keep theirs, a container behind
  controls (the chrome's grab strip) takes none, and a selected round button washes round.
- **The lock screen avatar shows its initial at 30 px**: the 64 px style has only digits baked,
  and a letter in it fell back to the 14 px face.
- **Light mode draws translucent text and icons dark**: app-host cleared each row to its base
  colour's bytes at alpha 0 (the desktop's `glassWindow`), and every translucent pixel the
  painter blended over them took that white in — the light top bar's secondary icons came out
  near-white and glyph edges white-fringed. The base is premultiplied now (transparent black),
  with a `test_reject_` for a base whose colour outshines its alpha.
- **`just start-vnc` boots past the growing kernel heap**: the interactive launcher took the
  heap's `KHEAP: grew` line for a canary marker and stopped QEMU; it matches the canary lines
  only.
- **A label on the wallpaper has the design's soft halo**: `.shadow(halo)` drew one sharp copy
  of the text 1 px lower, which doubled the desktop's labels; the glyph painter now blurs a text
  shadow as CSS reads its radius (`nexus_text_baked::draw_text_blur_row`), and the halo is the
  artifacts' two glows (`TextShadow::halo`), painted and damaged as far as they reach.
- **A placeholder reads as a placeholder in light mode**: the painter dimmed it by darkening the
  text colour's RGB, which leaves near-black text near-black — every empty field's hint looked
  typed. The field builders now hand the theme's `labelTertiary` (`labelSecondary` on the lock
  screen's capsule) to the painter on the input node (`TextInputNode::placeholder_color`, no
  bigger node); without one the painter fades the alpha.
- **The image budget gate measures what a spawn allocates**: since the one service heap
  (ADR-0093) every service image carried 64 MiB of lazily committed `.bss` and read about 30×
  over its budget; the gate subtracts that heap (its size read from `nexus-service-entry`) and
  keeps counting every other `.bss`, so a growing frame arena or table still trips it.
- **The lock screen's field is the design's capsule** (headline 15, the placeholder in
  `labelSecondary`, two shadows, a `danger` outline after a failed login); Stash's menus show their
  shortcuts, its forward arrow is disabled and its account carries the presence dot; Chat's toolbar
  draws its four tools (the unbacked three disabled); the launcher's account shows the dot too.
- **A tool whose function does not exist yet stays visible, dimmed**: the window kit's toolbar takes
  `tool1Disabled`…`tool4Disabled` and a fourth tool slot; Settings draws its search that way, the
  apps their unbacked tools. Settings' remaining design rows are built (full sidebar
  descriptions, the account block with its presence dot, stacked slider rows, the view options,
  the ⋮ menu with its jump flyout, the appearance tiles with their selection rings).
- **The caret takes the field's tint** (the design's caret, `accent` unless tinted) instead of the
  text colour — the builder hands it to the compositor's caret on the input node
  (`TextInputNode::caret_color`).
- **The activity ring turns once a second** with the design's `(i+1)/12` spoke fade (it ran at
  80 ms a spoke and faded to a quarter only).
- **The calculator's ⋮ menu**: "clear all" and "copy result" (the operator granted the calculator
  `nexus.permission.CLIPBOARD`; writing only — a read stays focus-gated in clipboardd; the caps
  are pinned in nxb-pack's bundle tests), and the decimal key follows the region (`,` under
  `de-DE`, `.` elsewhere).
- **The shell search is the design's floating surface**: the field, its three buttons and the
  results panel are the frosted overlay material (radius 24 for the panel), the magnifier is
  18 px, the field lg, the chosen category a fill layer with an accent glyph, the section titles
  overline in `labelSecondary`.
- **`nx dsl fmt` no longer deletes comments**: its output carries none, so rewriting a file
  dropped every comment, licence header included. A file with comments is now reported and left
  as it is (exit 1); the lexer counts what it skips (`lex_counting_comments`).

### Changed - 2026-11-09 (every DSL app built like a template — TASK-0357)

- **`userspace/apps` holds only what ships**: the Rust TASK-0055 launcher client is gone (its
  click and first-frame fixture lives with the `ui_v2a_host` proofs that use it), `demo-exit0` —
  the probe ELFs init's supervision check, execd's image table and the exec selftest run — moved
  to `source/apps/`, and the window widget's unused `chrome` builders were deleted (the window
  UI is window-kit's since TASK-0337).
- **Every tap target has an accessible name**: a container with `on Tap` needs `.label(…)` or a
  text inside it (NX0415, an error); the ten unnamed targets in the apps carry one now, and the
  kit's modal takes its close glyph's name as `closeLabel`.
- **The window store lives once, in the window kit** (RFC-0084 amendment): a library may ship the
  state its components show (`ui/composables/`), and the compiler adds it to an app that reads
  its store; Calculator, Chat, Settings and Stash lost their copies and react to the kit's events
  with effects of their own (`NavPick`, `NavStep`, `ToolPick`).
- **A slot forwards into another component** (RFC-0084 amendment): `Slot x` inside a slot body
  places the enclosing component's own slot, the runtime's slot frames chain, and a body that
  only forwards copies no locals. `WinPane` and `WinAppWindow` compose zone components this
  way and drop off the structure gate's baseline.
- **Layout: a stretched child keeps its own size, a paged scroller's child is one page**: a
  `.width`/`.maxWidth` (or height) holds under a stretching parent, and a `.scroll(paged)`
  child without a width is one viewport wide — the launcher's grid centres on wide screens and
  the window menu's tiling glyphs draw where they belong.

- **Every app is modular and explains itself**: thin route pages that compose feature
  components (`ui/components/<feature>/`), stores split by domain, a README per app with the
  template's sections (routes, stores and events, services, window, structure, tests, known
  limits), and a gate that keeps it so (`app_structure.rs`: page ≤ 100, component ≤ 150, store
  ≤ 200 logical lines, README sections, i18n, a test per app, no byte copies) with a baseline
  that only shrinks — 23 entries → 3 (the window store each app still copies, and two kit
  components that render slots). The keyboard, the shell, the window kit, Chat, the greeter,
  Settings and Stash were split with before/after dumps of their laid-out scenes: identical.
- **A smoke run per app**: every route mounts and every event case reduces and runs its effects
  with neutral payloads while every service refuses, on a phone and on the desktop — 502 cases
  (`app_smoke.rs`, `Runtime::case_probes`/`route_probes`). New `ime_keys.rs`: the keyboard's
  keys with real rows.
- **An `Int` modifier argument may be an expression** (`.columns($props.cols)`,
  `.grow($state.share)`): `.columns`, `.grow`, `.shrink`, `.basis`, `.opacity`, `.truncate`
  and `.dismissAfter` read it like the size arguments, as a layout dependency — before, the
  runtime read it as 0 without a word.
- **The layout measures a node once per constraint per pass** (a per-pass measurement cache):
  Settings' 49 texts were measured 1,361 times per pass, now 586; every app's layout bytes
  dropped (chat 469 → 459 kB, Settings 415 → 396 kB).
- **The launcher's page dots sit centred and in a row**: one slot per page carrying its own
  spacing — before, an absent page left a gap (4 px off centre), three or more pages stacked
  their dots in a column, and an overfull launcher squeezed them to nothing.

### Changed - 2026-11-09 (one token set: the design artifacts' vocabulary — TASK-0353 P2)

- **The themes and the typed tokens carry the design artifacts' set and nothing else**
  (RFC-0116): 35 colour roles (the artifacts' 31 plus `wallpaperTint`, `labelShadow`,
  `transparent`), 13 text styles (`clock`, the lock screen's time at 128 px, among them), the
  spacing names, radii, control heights, shadows and four backdrops, in light, dark and high
  contrast. The old keys are gone; the typed tokens' build
  fails on a role a theme leaves to inherit. windowd reads its colours from the same typed
  tokens — its baked theme snapshot is gone.
- **The DSL names only the set.** Colour roles by name or from data (`.bg($props.tint)`);
  `.textStyle` (id 58) with `.fontWeight` as its one override; spacing in px on the 4-pt grid or
  `gapInline`/`gapGroup`/`gapSection`/`marginLayout` (it was 4 px steps; off-grid does not
  compile); radii `sm 8 · md 12 · lg 16 · xl 24 · full`; new `.tint`, `.borderTint` and
  `.corners`; `.shadow(a, b?)` with `halo`, `.border(hairline | ring)`, eight materials.
  `textSize`, `leading` and `textShadow` are retired, every retired name is a compile error
  naming its replacement, and a blur inside a blur is NX0414. All 171 `.nx` sources migrated,
  goldens re-blessed.
- **The atlas holds the styles' faces**: 22 exact (size, weight) faces up to the 128 px
  digits-only `clock` face (the greeter's clock on regular and wide screens, `display` on
  compact), an in-between size on the largest face not above it; letter-spacing in measurement
  and drawing; a style's line box is authoritative and `.textFit` scales it.
- **The compositor's glass levels are the backdrops**: `GLASS_THIN` and `GLASS_ULTRA_THIN` (the
  former card and subtle buckets), `GLASS_DOCK` new (thick); `GLASS_OVERLAY` (4) is retired — a
  pane or an overlay is an opaque occluder, a card is painted. windowd reads the blur radii from
  the theme; a floating window's base is `glassWindow`, the hover patch `fillHover`.

### Changed - 2026-11-05 (the pointer follows the theme — TASK-0353 P8)

- **The dark pointer in light mode, the white one in dark mode** (the Mocu cursor theme's two
  variants): windowd renders the arrow, the text beam, the four resize arrows and the wait ring
  once per variant at build time (`build_support/cursors.rs`), the colours read from the cursor
  theme's own `themes.txt`; the active set follows `ui.theme.mode` (`src/cursor_assets.rs`) and a
  theme switch pushes it into gpud's shape cache again and selects the current shape anew
  (`windowd: cursor theme (mode= set=)`). A screenshot carries the same sprite. The single-set
  cursor constants left `assets.rs`.

### Fixed - 2026-11-05 (a launch's wait ring no longer spins the compositor — TASK-0351 P16)

- **The wait ring steps on windowd's one-shot wake, never on a present's completion.** It advanced
  on every display-ring completion and re-presented the pointer rect to get the next one. Since a
  pass costs its pixels (TASK-0351 P13/P14) that present returns in about 150 µs on QEMU, which has
  no vertical blank: windowd looped at 668 Hz while an app launched and, with the soft-realtime
  chain above the apps (ADR-0096), the launching app never ran (`usb-visible`: `launch settings`
  failed twice). The ring now steps every 90 ms on the loop's one timer, shared with the caret
  (`windowd/src/wake_clock.rs`, host-tested); between steps nothing is presented, and a pointer
  layer of the display's own takes the new sprite without a present. On the board a launch no
  longer costs a pointer present per vertical blank.
- **The visible lanes wait for a launch's one surface.** Their launch steps waited for
  `apphost: resized` — the app re-creating its surface at the same size after its first frame,
  which TASK-0354 P2 removed (the store is planned before the surface is made). `usb-visible`,
  `lowmem`, `many-apps` and `many-windows` now end a launch on its first frame (app-host's launch
  line); a tile and its return still wait for the resize they cause.

### Changed - 2026-11-05 (two decisions accepted on the board)

- **ADR-0096 (a wake preempts) and ADR-0097 (windowd moves the declared layers) are Accepted**,
  and RFC-0109 is complete: board cycle 2026-11-05T13-12-18 woke slices 0 µs late, and painted the
  panels', the launcher's and the top-bar panels' enters once with no app raster per frame.

### Removed - 2026-11-05 (the design handoffs: the design artifacts are the SSOT — TASK-0353 P0)

- **The repository's design handoff copies are gone** — `docs/dev/` and the apps' `docs/` (the
  design system, launcher, panels, login, settings window, files window and calculator packages:
  191 files of HTML, CSS, screenshots and READMEs). They no longer applied; the operator's design
  artifacts are the one design contract (RFC-0070 amendment). Every comment, doc and test that
  cited a handoff section now names the artifact package holding it (`design artifacts: panels §2`);
  four tests renamed (`…_matches_the_design…`). Nothing read the folders at build or test time.

### Changed - 2026-11-05 (the motion is the design artifacts' motion, on the compositor — TASK-0354 P3)

- **Every motion token follows its design curve exactly** (`animation::Easing::Curve`, a
  `cubic-bezier` solver): the theme's curves were declared and then approximated by a quadratic
  ease-out, which covered 90% of a panel's travel at 68% of its time — the design's entrance
  covers it at 33%. App and compositor evaluate one function. Values from the design artifacts:
  panels and launcher enter in 280 ms on `(0.16, 1, 0.3, 1)` growing from 0.97/0.96; dialogs rise
  10 px from 0.94 on the spring (`fadeScale`) over a scrim that fades in quicker; the system toast
  enters from the left edge (`pushInline`, new token); a fade is smooth.
- **The compositor scales a layer about its centre**: `Command::LayerTransform` carries a scale in
  1/10000 (no 1% jumps) and an origin every layer of the group scales about — a window's body,
  regions and slices no longer drift apart while it opens or closes (RFC-0101 amendment). Motion
  layers state their starting scale and their backdrop's fade (`from_scale`, `backdrop_ms`; the
  entry grew to 32 bytes, RFC-0109): a growing entrance stays on the compositor instead of the CPU.
- **A different node at the same place enters on its own**: a `.transition` intent carries the
  node's identity (a hash of its place in the tree), so a toast opening as an alert closes — the
  two land on one pre-order number — starts its own motion instead of continuing the alert's.

### Changed - 2026-11-04 (windowd moves a declared layer: a `.transition` enter is stated once — TASK-0354 P2)

- **A `.transition` enter on the desktop is a motion layer the compositor moves** (RFC-0109
  amendment §motion layers, RFC-0110, ADR-0097). app-host paints the node's subtree once, at
  rest, into its store — the base is painted without it, so what lies under a panel shows while
  it fades in — and states the motion once with the structure: the curated token (the curve), the
  duration, the offset and opacity it starts from, and the regions, scroll layers and washes that
  are part of it. windowd evaluates the motion for each frame's predicted shown time and carries
  it as a `Command::LayerTransform` — the window transitions' path: gpud redraws where the layer
  was and is and keeps a moving glass's last blur. The app is not woken and paints nothing per
  frame; a close paints nothing (the base never held the panel); the layer stays while its node
  is mounted (a change inside it paints its store rows). Where painting apart composes to the
  same pixels (a transparent page base: the shell, the greeter) and the token moves and fades;
  a scaling token, a reduced-motion theme, a full store and window surfaces keep the app's path.
- **The wire** (`nexus-display-proto::motion_layer`, `surface_layers_motion`): the structure's
  fourth count byte carries up to four motion layers of 28 bytes; a wash rides a motion layer
  (`parent = 0x80 | m`). Bounds checked whole: rest in the base, pixels in the store sharing none,
  ≤ 1000 ms, travel within the surface, claims inside the layer and claimed once; windowd refuses
  an unknown token (host tests incl. `test_reject_a_motion_target_outside_the_layer_s_range`,
  `test_reject_an_unknown_motion_token`, `test_reject_a_claim_outside_a_motion_layer_or_claimed_twice`).
- **A region or a motion layer that comes or goes damages its rectangle** (its shadow with it),
  no longer the whole surface: a panel opening is not a full-screen frame (`layer_geometry`).
- **Modals and toasts are always in front** (RFC-0109 amendment 2026-11-05, ADR-0097): an
  `.overlay(modal|transient)` root is a motion layer windowd draws after the windows, the top bar
  and the panels — and presses there are the shell's; the board had the power alert and the toast
  behind the windows. Layers may overlap (drawn in the app's paint order — the alert beside an open
  Control Center no longer falls back to the CPU path). A root that is one flat fill over the
  surface (the alert's scrim) is the layer's backdrop: one patch texel windowd spreads and fades,
  the store holds only the sheet — the alert no longer paints a full screen for its scrim. The
  wire's two reserved bytes and one flag bit carry it (`MOTION_FRONT`, `backdrop`,
  `backdrop_opacity`; `test_reject_a_backdrop_naming_a_missing_patch`). The system toast sits
  below the 36 px top bar: in front, it never covers the bar.
- **What a motion layer holds never damages the base** (TASK-0354 P5, `layout_diff::changed_rows`):
  a layout change splits into the base's rows and the layers' — a modal opening or closing over
  its scrim repaints no base row, a change inside an open panel paints the panel's store rows only
  (`what_a_motion_layer_holds_never_damages_the_base`).
- **A store that outgrows the surface's rows keeps what it drew**: the re-create at the same size
  copies the rows (`SurfaceMem::carry_from`) instead of painting the surface again — the
  launcher's first open re-created and painted the whole desktop (a tap answered after 977 ms on
  the board).
- **Measured before (board 2026-11-04T18-14-55):** a panel's or the launcher's enter was a CPU
  raster of 160–725 ms per frame (`apphost: hops motion paint_us=`), the greeter's two enters one
  frame of 678 ms; a painter row costs on the host 160 ns for a glass fill, 6.8 µs with an `xxl`
  shadow and 8–20 µs per stroked line icon (`scene_raster/tests/row_cost_bench.rs`) — the reason
  the motion leaves the CPU instead of the painter growing caches.
- **A clock tick repaints the clock's rows, not the surface** (`probe/clock.rs`, `overlay.rs`):
  every minute the shell's bar clock and the greeter's clock re-laid the page out and repainted
  all of it — most of a second of CPU on the board, once a minute; the tick now takes the layout
  diff's rows (`relayout_bounded`), a modal's timeout still repaints everything.
- **A surface is made once at start**: every app re-created its surface on its first loop turn
  (a replan flag that started set and was never cleared by the create) and painted it twice; the
  create now clears it — the plan the surface was made for fits.
- `windowd` modules split by responsibility (module-size ratchet): `layer_quota` (the frame's
  layer bound), `layer_geometry_tests`; app-host `probe/store.rs` (the store plan, out of
  `band.rs`).

### Changed - 2026-11-04 (a transition's damage is the moved rectangle — TASK-0351 P15)

- **A transition frame names the animated nodes' rectangle, not full-width rows**
  (`app-host::band_math::Cols`, `probe/anim/damage.rs`). The row painter still repaints the
  rows an animated node crosses whole, but the present's damage claims only the columns the
  node moved in: a 330-wide panel sliding under the bar damages 330 columns of its rows, not
  1920. windowd cuts the rect at the screen and invalidates only the glass over it; the
  planner redraws, and re-blurs, that much. The claim is opt-in: the animation tick claims
  columns, and every row-only contributor — a tap's layout diff, a drag, a text edit, a widget
  loop, a node without a box — widens the frame to full width (host tests, `test_reject_*`).
  The board's last cycle located the cost: with a panel or the launcher open, the slot pass
  blended 1.1–1.7 Mpx a frame of `body` (the desktop surface over the wallpaper) and drew
  2.5–4.5 Mpx in all — the full-width rows under the sliding panel.
- **windowd: a structure whose regions only moved damages those regions** (`layer_geometry`,
  `TreeChange { whole, regions, bands }`): a sliding glass panel is a region that app-host
  re-declares every frame, and windowd took every re-declared structure as the whole surface —
  the real reason a panel's frames drew 2.5–4.5 Mpx (the app-side column claim alone changed
  nothing on the board, cycle 17-02-18). Now a region that moved or changed its look damages
  its old and new rectangle united; a region that appears or goes, a viewport, a band's shape
  or a patch stays a whole-surface change (host test, the bound past the last region).
- **`apphost: hops motion (… paint_us= rows= px= tokens=)`**: the motion episode's line says
  what each frame cost on the app side — the CPU raster per frame (mean/max) and its rows, the
  damage each present declared, and which motion tokens ran (`nexus_ux_budgets::chains::Episode`).
  The 17-02-18 cycle's episodes took 65–443 ms from a pulse to the frame's send: the line now
  splits that into raster and the rest.
- **`gpud: gpu blend kinds (…)`** beside `gpu work`: the slot pass's blended pixels per frame
  by layer kind (body, region, slice, wash, solid, bar, caret) — which layers the blend is.
  **`apphost: scroll bands (n= grounded=)`** says how many bands have an opaque ground (P14).
- **Measured 2026-11-04T16-47-39 (P13, P14 on the board):** the sweep's quads are their damage
  (`q16=16x16`, `area16=16x16`, was 1920×1080); `q16_us` 1339 (was 5857), `area16_us` 684
  (was 6015), hover 3150 (was 12700). The bands are grounded (`grounded=2`), the slice kind
  blends 0 in every window; the blend that remains is the desktop body under the panels — P15.

### Changed - 2026-11-04 (a window's content costs its pixels once — TASK-0351 P14)

- **A scroll band on an opaque pane is opaque** (`app-host::band_ground`, RFC-0109 §
  `BAND_OPAQUE` — set for the first time): when a scroll container's viewport lies on one flat
  opaque box (the design's `surface-pane`, or the container's own fill) with nothing painted in
  between, inside that box's straight cross and clear of its border, the band's rows start from
  that box's pixel instead of transparent and the layer is declared `BAND_OPAQUE`. windowd
  composes the slice without a blend and the planner cuts the pane, the window body, the glass
  back and the wallpaper under it. A rounded corner under the viewport, a border, a gradient, a
  translucent fill or a box painted between keeps the band transparent (host tests
  `test_reject_*`). A band whose ground changed is painted again.
- **The window pane is the design's opaque `surface-pane`** (the design artifacts, taken into
  `glassWindowPane` of the base and dark themes): flat `#fcfdff` / `#2c313d` at full alpha, no
  blur, no shine — "opaque so the window blur under it is occluded and never computed". The
  board's last cycle drew as many blended pixels as opaque ones per frame (`gpu work
  straight_px` ≈ `opaque_px`): every app's list, page and field slice was blended over a pane
  that was drawn under it for nothing, at 4.9 ns a blended pixel against 1.2 opaque.
- **Host gate** (`nexus-gfx tests/frame_window_cost.rs`): an opaque slice over the pane adds no
  blended pixel and replaces the pane's pixels under it; a transparent slice blends its whole
  area; a spread body (a live resize's frame) is one rounded draw no pane cuts (named, not cut).

### Changed - 2026-11-04 (the gate and the sweep measure area-limited passes — TASK-0351 P13)

- **The gate's warm frames and the sweep's cases draw their damage, not the screen**: the
  gate scene and the stock sweep ran every frame against the desktop's first target, whose slot
  the CPU had drawn (`slot_stale`) — so every warm frame, every `q16` and `area16` case redrew
  the slot whole (`Area::Full`), and the "fixed cost of a pass whatever its area" (5.9 ms) was
  the wallpaper's two megapixels; cycle 39's "fragment job started 11.7 ms after the geometry"
  was the fragment stage shading a full-screen glass pass. After the cold frame the gate uses a
  target whose slot is the GPU's own and whose base is clean (`desktop_gate.rs`), as the
  desktop's frames do. The sweep's `q16_us`/`area16_us` and the gate's `hover_us` of earlier
  cycles measured full-screen passes and are not comparable with the next cycle's; ADR-0096's
  measured paragraph says so.

### Added - 2026-11-04 (the pass by the firmware's clock — TASK-0351 P12)

- **`gpud: gpu pass fw (of=… wait_us= exec=+ irqs=+ util_idle=+ util_active=+ util_blocked=+
  state=a>b)`** on every traced pass: the commands the firmware executed and the interrupts it
  took between the kick and the fragment's end, and its utilisation block's counters — the time
  it spent idle, active and blocked by its own clock (`Loaded::view`). The trace and fw lines
  name what they are of: the gate's hover pass, the sweep's `q16` and `area16`.
- **`gpud: gpu pass sweep drawn (base=WxH+X+Y/passes …)`**: the area and the passes each sweep
  case's last frame actually drew — a 16x16 case drawn whole measures the base, not the quad.
  The board's cycle of 2026-11-04 left the sweep unchanged after the kernel's wake switch (a
  pass of 5.9 ms whatever its area, the hover pass 12.7 ms in one pass, the rung's area pass 0.5
  ms through the same firmware): the next cycle reads where the time goes before the next cut.

### Added - 2026-11-04 (a spring solved in closed form — TASK-0354 P0)

- **`animation::Spring`**: a spring's position and velocity at any time since it was stated,
  solved in closed form (underdamped, critical, overdamped) — no step, no accumulated error, the
  same answer for the same time on every core (`libm`). A retarget restarts the solution from the
  state at its time, so the velocity is continuous; the stepped RK4 twin (`SpringSim`) restarted
  at a retarget forgot it. Within half a pixel of RK4 at 60 Hz for the compositor's dampings,
  within a twentieth of a pixel of RK4 at 1 kHz for every damping (`spring_closed_form_tests`).
  The compositor's per-shown-time motion (TASK-0354 P2) reads it.

### Changed - 2026-11-04 (the emit walks the plan once — TASK-0351 P10)

- **A pass's draws are walked once per frame** (`Board::walk`, `nexus-gfx/src/frame/walk.rs`):
  the wallpaper's pieces, then each layer's draws from a `LayerDraws` built when the walk reaches
  the layer. gpud keeps the walked draws, cut to the pass's area, with their descriptors
  (`desktop_pass::Kept`) and the emitter indexes them. Before, the executor asked the plan per
  draw — twice — and each ask walked the layers from the start: the board's cycle of 2026-11-04
  read 49 to 94 µs of CPU a draw, growing with the windows (203 draws: 19 ms before the submit).
  On the host the walk over twelve windows costs a sixteenth of asking per draw
  (`frame_board_walk`); `work_by_program` walks too.
- **The kernel's wake switch has its own modules**: the class question in `sched/class.rs`
  (`ready_above_current`, `set_current_qos`), the device interrupt's delivery and the syscall
  exit's staged pick in `trap/pending.rs` (`deliver_external`, `stage_wake`) — the trap handler
  and the scheduler back inside their module-size baseline.

### Changed - 2026-11-04 (a wake preempts — TASK-0351 P5, ADR-0096)

- **The kernel switches to a woken task of a higher class at the trap exit** — after a device
  interrupt's delivery, after the timers' and IPC deadlines' delivery on the tick, and at the end of
  a syscall that woke one (`Scheduler::ready_above_current`). Before, a wake only enqueued: a
  driver ran when the running task blocked or the 10 ms rotation reached it, which the board's
  cycle of 2026-11-04 read as a desktop pass of 5.8–13 ms whatever its area while the same
  firmware drew gpud's bring-up passes in under a millisecond on an idle CPU.
- **init raises the soft-realtime chain to `Interactive`** before its wake and on a respawn —
  gpud, windowd, inputd, hidrawd, xhcid, touchd, imed, the one list ADR-0049's placement reads
  (`service_topology::soft_realtime`); `init: qos interactive (n= fail=)` counts it. touchd no
  longer lowers itself to `Normal`. Apps and background services stay `Normal`.
- **gpud's pass trace carries `late_us=`**: the most a timer-ended wait slice woke after its
  deadline — the kernel's wake-to-run latency, the number the next board cycle reads beside the
  sweep.

### Added - 2026-11-04 (the board cycles' gate values are a series — TASK-0351 P8, ADR-0094)

- **`nx ledger series`**: `add <uart.log>` records one board cycle's gate lines (the gate scene's
  cold, pipelined and hover frame, the median GPU time per pixel, the dropped frames and the
  slowest one, the sweep's 16x16 frame and the full quad under a 16x16 damage) in
  `docs/board/measurements/series.toml`; `nx ledger lint --fix` renders the table
  (`series.md`) and gpud's `series.rs` from it, and `lint` fails while either is stale.
- **gpud prints `last=`** on `gpu gate scene`, `gpu work`, `ux frame` and `gpu pass sweep` —
  the last recorded cycle's value with its id — and the gate scene is `FAIL … slower than last:`
  naming the cycle when a value is worse than the last by more than 10 %. The board's cycle of
  2026-11-04 printed them and cut the gate line at the console's 256 bytes — the line is shorter
  now (the bars and the wait's iterations live in the marker doc and the trace line).

### Added - 2026-11-04 (one kernel, three executors — TASK-0351 P7, ADR-0094 Accepted)

- **The blur's mathematics lives once**, in `nexus_gfx::frame::kernels`: the library radii,
  each radius's scale, its gaussian's taps and weights. `nxgpu` emits the shaders' taps and
  weights from it as overrides (`blur = R` in the pipeline manifests, the archives rebuilt), the
  raster's gaussian reads the same table, and a kernel literal in a shader or under gpud is
  refused by a test.
- **One oracle** (`frame::oracle`) judges every executor's blur: the board's `gpu blur radii`
  rung, the raster on the host and — new — the virtual GPU at every library radius,
  `gpud: gpu blur golden ok (`, required by the visible lanes.
- **Direct scanout and an app's own GPU context are contracts** (TASK-0351 P3/P4): RFC-0101 §8
  names the frame the planner scans out directly (`frame::scanout::direct`, host-tested; the
  contiguous surface and the flip follow on the board), §1 and ADR-0095 the context an app opens
  at normal priority, charged to its footprint — the renderer is a task of its own.

### Removed - 2026-11-04 (the dead CPU executors — TASK-0351 P7)

- `userspace/ui/{renderer,shape,image,cursor,effects,msdf}`, `tests/ui_v4_host` and
  `tests/ui_host_snap`: CPU renderers no product path has used since the GPU path landed. The
  dual Kawase chain of nexus-effects was compared on paper against the kernel table's reduced
  gaussian and not ported (ADR-0094 records why); `tests/ui_v10_goldens` keeps the golden
  helpers it needed.

### Changed - 2026-11-04 (a pass draws what its area holds — TASK-0351 P5, ADR-0094)

- **gpud cuts every draw of a pass to the pass's area** before it is emitted
  (`nexus_gfx::frame::clip_draw`): the hardware shaded the full quads a pass kept regardless of
  its 16x16 damage (the sweep's `area16_us` at the full quad's cost, H1 of 2026-11-03). A shadow
  or layer draw becomes its part inside the area with its texture shifted on the pixel grid; a
  blur draw is already cut by its chain. The board's cycle of 2026-11-04 read the sweep after the
  cut: a pass costs its fixed 5.7–5.9 ms whatever its area (the 16x16 quad, the full quad and
  the full quad under a 16x16 damage alike), while the bringup rung's area pass in gpud's own
  context costs 0.83 ms — the cut moves no number; the difference between the two pass emitters
  is P5's next hypothesis.

### Added - 2026-11-04 (the stock sweep through our frame path — TASK-0351 P5, ADR-0094)

- **gpud runs the stock stack's sweep at boot**, after the gate scene: the base alone, an opaque
  quad of 16x16 to 960x540 with the pass limited to it, the opaque and the blended full-screen
  quad, and the full quad unchanged under a 16x16 damage — medians of five frames each, one
  line `gpud: gpu pass sweep (…)` read against the stock's 2026-10-10 numbers (a 16x16 frame
  0.64 ms). The board's 2026-11-03 frames spent 6–9 ms a pass regardless of area and the hover
  frame 12.7–13.5 ms: the frame's fixed cost, not its pixels, is what P5 cuts.

### Fixed - 2026-11-04 (a minimized window stays in the dock when its app re-creates its surface)

- **windowd** showed a window again whenever its app re-created the surface — a resize answered
  after the user had minimized the window (the many-windows lane's return chord, then the
  minimize chord) took it out of the dock and kept its app from freezing. A re-create of a
  minimized window now registers the surface and leaves the window where the user put it.

### Changed - 2026-11-04 (an occluded window costs the frame nothing — TASK-0351 P1)

- **windowd leaves a covered window out of the frame.** Before the scene is encoded the windows
  are walked front to back; one whose body and shadow lie wholly under the union of the opaque
  bodies above it (RFC-0101 §8's rule: the cross of a solid body or of a glass body whose back
  the GPU draws, at full opacity and identity) sends no layer, spends no layer of the budget and
  has its surface not read. The coverage test is exact (`nexus_gfx::frame::occlude::covered`,
  `cross`). Lines: `windowd: windows occluded (n=` per new high, `windows(drawn= occluded=)` on
  the loop line. The many-windows lane fills the work area with the twelfth window and returns
  it (the CPU path blends glass and culls nothing; the line is the GPU path's); the host model
  pins the cascade under a filled window at its middle row left out (the top and bottom rows'
  shadows reach into the bars).
- **A board GPU context binds as many surfaces as the windows need** (TASK-0351 P2, ADR-0093's
  rule): the driverkit's `VmSpace` keeps its bindings in a table that grows from the heap — the
  reserve is the old constant, 128, a freed entry is reused, `Full` means the heap refused — and
  the app surfaces' addresses run from the private GiB's tail up to the layout's GiB instead of
  ending at 768 MiB. `gpud: bindings (… of=)` names the tables' room, which grows with them.

### Added - 2026-11-03 (the hops the measurement cycle reads — TASK-0351 P0, TASK-0354 P1, TASK-0355 P0)

- **Three hop lines, no verdicts (RFC-0108 §hops amended).** `windowd: hops input
  (staged>applied=)` times an input batch from its first staged sample to the frame that applied
  and routed it; `apphost: hops motion (pulse>sent= ticks=)` says, once per Tier-2 motion
  episode, what a frame pulse cost the app and how often it woke; `gpud: gpu work` gains
  `layers=` per frame and `gpud: bindings (in_use= of= contexts=)` says what the board's GPU
  contexts hold. Times and counts only — the lines the shared board cycle of the three tasks
  reads before any cut. The first cycle's reading:
  `docs/board/measurements/2026-11-03-motion-input-frame-baseline/` (a Tier-2 transition frame
  costs the app 77 ms and ten wake-ups; a tap's time is the display's frame, not the staging).

### Added - 2026-11-03 (the memory model used: no table bounded by a constant — TASK-0352)

- **The kernel's tables grow (ADR-0093).** The kernel heap is arenas: the image's 8 MiB first,
  then blocks from the frame pool in doubling sizes (`KHEAP: grew (arena= bytes= size=)`,
  `KINIT: kheap (size= used= free= reserve= arenas=)`); a lazy object's page map is sparse — a
  chunk of 1024 words appears on the first touch inside it and goes when empty, so reserving
  512 MiB costs 2 KiB of heap instead of 512 KiB (`KSELFTEST: lazy sparse ok (`); the region
  table of an address space, a task's capability table, the VMO object table and the IPC endpoint
  table grow with their use under `kheap::admits` (`KSELFTEST: tables grow ok (regions=65
  caps=257 … endpoints=385)`) — a growth the pool refuses answers `ENOMEM`/`ENOSPC`, never a
  panic. A process's mapping window is the whole Sv39 user half (`KSELFTEST: vm window ok (`);
  RFC-0085 amended.
- **The services' tables grow with the apps.** abilitymgr's instance table and memd's band and
  GPU-charge tables have no constant (32, 32, 8 before); the 33rd app launches, the ninth app's
  surfaces are charged. The many-apps lane opens forty settings windows, each drawn
  (`abilitymgr: launch (app=settings` × 40, no `init: FAIL mint-pair create` — the kernel's
  384-endpoint table was the first to bite, at the 29th app).
- **An owner's footprint includes its surfaces.** The band push names each process's owner
  (memd wire v2: `[pid, band, owner]`), so memd joins gpud's surface charge to the app's
  instances: `memd: gpu charge (client= bytes= total= processes=)`.
- **Limits per app, refused by name.** 64 instances per app (`abilitymgr: launch refused (app=
  instances= limit=)`, the other apps launch on) and, in gpud, one owner's surface objects
  within the GPU's ceiling less the compositor's eighth (`gpud: FAIL surface alloc (owner= past
  its budget (held= want= budget=))`).
- **One heap, one payload bound.** Every service's heap is 64 MiB of `.bss` the kernel maps
  lazily; the `heap-*` cargo features are gone (`SELFTEST: heap 32m ok (bytes= committed_pages=)`
  from a client that declared no size). An app's payload object is a 16 MiB lazy VMO
  (`nexus_wire::payload_vmo::{MAX_LEN, VMO_LEN}`, one SSOT for execd and app-host) — a bundle
  costs its own pages, not a 512 KiB cap.

### Added - 2026-11-03 (the screen survives the compositor's restart — TASK-0348 P9–P17)

- **Ghosts (RFC-0112 Phase 3).** gpud keeps every app surface across a compositor restart as an
  orphan with the place the last frame drew its body (`note_places` at present intake, by the
  layer key's body kind), forgets only the layer set. The new windowd asks `OP_SURFACE_ADOPT`
  (paged, `nexus_display_proto::surface_adopt`) before its first frame; each placed object comes
  back bound in its GPU context and becomes a ghost window — the app's own last pixels where they
  were, in the old stacking (`windowd: restarted (ghosts=N)`); objects no frame showed are
  released (`gpud: surfaces adopted (n= released=)`: a minimized window has no ghost). An app's
  rejoin takes over its own ghost by the kernel id captured at its create (`windowd: ghost taken
  over (slot=`), never another owner's; execd names the apps it told (`OP_APPS_ALIVE` = 41,
  `execd: apps alive told (n=`) and the ghosts of every other owner close
  (`windowd: ghosts swept (closed=`) — never on a clock. Layer keys are one definition now
  (`nexus_gfx::command::layer_wire::layer_key`).
- **A requested restart is no crash (P11).** windowd ends with `EXIT_RESTART_REQUESTED` (75);
  init's supervision respawns at once and counts it toward no crash window — the chord may be
  pressed as often as the desktop is wanted back (the lane: five in a row, no
  `init: crash-loop blocked`).
- **The wait ring ends on the kept answer (P12).** `windowd: wait ring ended (by=kept)` within a
  frame of `abilitymgr: launch kept`; a refused launch ends it too; `by=failsafe` is named and
  forbidden after a restart.
- **A frozen app comes back (P13).** The lane hides an app, lets it freeze
  (`abilitymgr: suspend (inst=`) and restarts: `abilitymgr: compositor up (thawed=1)`.
- **Surface ids past 65535 (P14).** Every display-proto frame round-trips a wide id (host);
  after the fifth restart a field takes focus (`windowd: caret layer on`).
- **A kept role that dies unseen is launched again (P15).** `abilitymgr: relaunch (app=` — the
  broker owes a launch when a kept singleton dies before its window was sighted.
- **Chords and capture keys are events (P17, RFC-0113 §3).** `KEY_INPUT_CHORD` / `KEY_INPUT_CAPTURE`
  ride the key channel in order; `VisibleState` v5 has no `wm_chord`/`capture` fields (samples
  coalesce, edges never — the root cause of the board's lost chords).
- **The module-size ratchet** holds the files this package shrank at their new size (P16).
- **A kept instance runs.** abilitymgr answered a repeated singleton launch with the instance's
  recorded state, and the shell's stayed `Created` (its desktop surface is no window the sightings
  move) — so windowd read the kept reply as a fresh launch and ran the wait ring to its failsafe.
  `note_kept` moves a `Created` instance to `Started` (its process has a pid); the reply's state
  byte is tested.
- **Tab and Shift+Tab are registry shortcuts.** The focus moves between fields
  (`text.focusNext`, `text.focusPrevious`, `Action::FocusNext/FocusPrevious`) are rows of the one
  shortcut table, so the settings page lists them with the text commands in five languages; the
  keymap tables carry no Tab row any more (the registry is consulted first), and Alt+Tab is free.

### Added - 2026-11-03 (the chord chain K1–K4 — TASK-0348 P7)

- **A keyboard chord has a chain.** `hidrawd: chain K1 keyboard events normalized`,
  `inputd: chain K2 chord recognized`, `inputd: chain K3 chord pushed to windowd`,
  `windowd: chain K4 chord recv` — once per boot each, the `input-chord` group of
  `tools/nx/chains/markers.txt`, required on the `usb-visible` lane. Per chord
  `inputd: hops chord (code= report>push=…us)` times the fact from the device's report to the
  push. Per second with keyboard traffic: `hidrawd: keyboard (reports= refused= mods=0x..)` and
  `inputd: keys (mods=0x.. chords=)` — a modifier mask and counts, never a key (RFC-0113 §6). The
  board's cycle 80 saw no chord reach windowd; cycle 81 named the hop: K1–K3 present, K4 absent.
- **windowd applies a chord before its no-change short-circuit** (TASK-0348 P7). The chord fact
  lives only in the staged frame, like the wheel and the capture key, and ran after
  `self.state == old_state` returned — a chord pressed with the pointer still and no key
  dispatched before it changed nothing in the mirrored state and was dropped (the board's cycles
  73–81; QEMU's injector had typed first). Measurement:
  `docs/board/measurements/2026-11-03-keyboard-chord-chain/`. P17 moves chords and capture keys
  to the key channel as discrete events.
- **imed composes under a window focus without a field** (TASK-0348 P8). A `FIELD_KIND_NONE`
  focus still delivers only Escape and learns nothing, but the step now runs the engine and
  echoes its commit as it does without any focus — the osk probe's `nn` + Enter reads ん whatever
  window the pointer woke before it ran (board cycle 80: `SELFTEST: ime v2 cjk jp FAIL` after an
  early mouse move). Test: `surface_focus_without_a_field_still_composes_and_echoes`.

### Changed - 2026-11-02 (docs as data — TASK-0349)

- **One folder per subsystem.** `docs/` outside rfcs/adr/board/dev is now `architecture/` (map,
  vision, concurrency), `kernel/`, `boot-init/`, `services/`, `security/`, `storage/`,
  `packaging/`, `updates/`, `network/`, `reliability/`, `graphics-ui/`, `testing/`,
  `standards/`; `distributed/`, `observability/`, `supplychain/` are folded in. 105k → 49k words.
- **Pages say what the code does.** Frozen status trackers, advocacy and the never-built API pages
  are gone (git keeps them); the NexusInfer and NexusGfx design notes moved into their tracks.
  Rewritten against the code: the process model (exec_vmo, own-space spawn, init supervision),
  signing and trust anchors, storage (nxfs is the home store inside vfsd), bundle types, testing.
  New: the UI/compositor stack (`docs/graphics-ui/README.md`).
- **Docs are a ledger kind.** Each page carries `role`, `subsystem`, `sources`, `contracts`,
  `verified`; `nx ledger lint` rejects dead paths and links, missing sources, task status in prose
  and a page over its word budget, and every dead `docs/…md` named from a code comment.
  Generated blocks render the syscall table, the capability grants, the marker phases and the
  docs index from their sources. `nx ledger stale` (counted in `just brief`) lists pages whose
  sources changed after `verified`; `nx ledger relink` follows a moved page everywhere.

### Changed - 2026-11-02 (planning as data — RFC-0115)

- **Planning state is data.** Every task, track and RFC (557 documents) carries canonical
  frontmatter (schema 1): status as an enum, a one-line status note, owners, dates, subsystem,
  typed relations. Long status histories moved into the body unchanged; the bodies are kept byte
  for byte. Finished tasks got `started`/`done`/`active_days` reconstructed from commit subjects
  (`dates_source: git-reconstructed`), so estimates can be calibrated from our own history.
- **Milestones and weekly sprints.** `tasks/milestones/` holds the three fast lanes as ordered
  steps — `ui-fast-lane` and `sub-80` (done), `hardware-network` (active) — and
  `tasks/sprints/<week>.md` the week's stories (a task's phases). `tasks/IMPLEMENTATION-ORDER.md`
  and `tasks/STATUS-BOARD.md` are gone: the order is the milestones, counts and boards are
  derived, the subsystem list with its gate tiers is `tasks/SUBSYSTEMS.md`.
- **Phases are user stories with a number at the gate.** A task names its goal (metric, baseline,
  target, instrument), its consumer and an estimate; from 2026-11-03 the gate refuses to start
  work without them.
- **`nx ledger`** — the one writer of planning state: `brief`, `show`, `list`, `table` to read in a
  few hundred tokens; `set`, `goal`, `result`, `phase`, `step`, `plan`, `review`, `new` to write
  (dates stamped, body untouched, an edit the gate would reject — single-document and
  cross-document rules alike — is not written); `lint` as `just ledger-gate` in `just check`.
- **The loops that close the work (rules 8–12).** A task in progress keeps a phase open while one
  waits; the consumer is a task, a phase or a milestone step, never prose; `done` carries
  `goal.result`, the measured value, and is refused while the consumer has not started; a
  milestone step agrees with its tasks, and starting a task activates its steps. `nx ledger
  review` counts a sprint's `completed`/`slipped` from the phases. Fatal for new work, notes for
  the grandfathered ledgers.
- **Protection zones moved.** `docs/rfcs/**` is working material and left the approval zones;
  `tasks/**` entered them — a ledger's body needs approval to edit by hand, its frontmatter is
  written through `nx ledger` without a prompt. A SessionStart hook puts `nx ledger brief` into every new agent session; the
  `plan-package` skill is the planning ritual. New task and RFC templates; the RFC index is
  derived (`nx ledger list --kind rfc`).

### Changed - 2026-11-02 (windows by reference, a compositor without fixed tables, and its restart — TASK-0348, RFC-0114, RFC-0112, ADR-0092)

- **An app draws where the GPU reads.** gpud allocates every app surface for its app — made for
  the device that samples it, charged to the app — and the app paints straight into it; windowd
  composes by naming the buffer and the slot of its newest frame. The copy of every damaged app
  row into windowd's atlas (two syscalls per row, up to 138 ms per pass on the board) is gone, and
  a slot is written again only once no frame in flight still reads it.
- **No fixed number of windows.** windowd's window slots, event channels, client outboxes and the
  shell's window feed grow with the windows; every window gets its own key, and a new one takes
  its place in a cascade computed from the room its frame leaves. A new QEMU lane,
  `many-windows` (`just ci-os-many-windows`, part of `test-all`), opens twelve settings windows
  from the launcher and waits for one frame that draws all twelve from their own buffers — before,
  the fifth window was refused.
- **The desktop restarts without a reboot.** Ctrl+Super+Shift+Backspace (in the shortcut
  registry) ends the compositor; init brings it back and re-pins every route into it over the
  dead ones (a new kernel transfer mode, REPLACE_DEAD; transfers now go into the caller's own
  child only), execd tells every app, and each app re-attaches its window and draws it again —
  the twelve windows of the many-windows lane come back. A window closed on purpose is told so
  first and saves its state; a frozen app is thawed to rejoin; the shell, the greeter and the IME
  are never started twice.
- **Fixes found on the way.** settingsd answered the last request of a batch only with the next
  one (a settings window waited forever for its second read); a key pressed while the compositor
  is gone is dropped and named once instead of being held for a window it may not belong to; a
  restart chord is never replayed to the next compositor; a settings watch channel holds a whole
  registration burst; gpud acks a restarted compositor's reveal only after its own request and
  lets go of the old compositor's surfaces.

### Security - 2026-10-31 (no ambient authority over address spaces, no kernel panic from a caller's size — TASK-0347, ADR-0091)

- **No process can reach into another's memory or start supervisor code.** `as_create` and
  `as_map` (syscalls 9 and 10), which mapped into any address space named by a raw number, are
  retired; `spawn` starts a thread only in the caller's own space and never a supervisor task.
- **A size cannot stop the kernel.** A lazy object larger than the memory that could back it is
  refused; the kernel heap keeps a reserve that caller-sized bookkeeping may not touch; an
  empty frame pool at a page table is an out-of-memory error, not a panic. `vmo_create` now says
  why it refused (EINVAL / ENOMEM / ENOSPC).
- Proven at every boot (`KSELFTEST: ambient authority reject ok (`); the legacy ELF loader that
  still called the retired syscalls (never built for the OS) is gone.

### Changed - 2026-10-30 (instant input: keys never lost, the caret at once, shortcuts in one place — TASK-0346, RFC-0113, ADR-0090)

- **No typed letter is lost.** The input source decides the route: a layout source (de, us) is
  translated in inputd and travels one ordered key channel to windowd and the focused field; a
  composition source (jp, kr, zh) reaches imed behind windowd's focus. Every hop waits for room
  instead of dropping, a client that is behind gets its commits joined, and a loss that still
  happens is a FAIL line naming its hop — the board's lost letters came from two hops that dropped.
- **Every input event is counted.** hidrawd numbers each device stream and keeps the event's
  time; every later hop checks the sequence, and a field session ends with one aggregate line
  (`apphost: input session …`, never a line per key, never for a password field).
- **The field is instant.** A click shows the blinking caret where it landed — the caret is a
  compositor layer that windowd blinks without waking the app; drag, double and triple click and
  Shift+click select; Ctrl+arrows move by words, Shift and Ctrl+Shift select, Ctrl+Backspace and
  Ctrl+Delete delete words, Ctrl+Z / Ctrl+Shift+Z / Ctrl+Y undo and redo; a long value scrolls
  to keep the caret in view; Enter submits, Tab and Shift+Tab walk the fields.
- **One shortcut registry.** Every key chord the system acts on lives in `userspace/shortcuts`,
  matched there with exactly its modifiers (Super+Ctrl+Shift+F is no longer a Fill) and listed in
  a new window, Settings › Allgemeine Verwaltung › Tastaturkurzbefehle — categories left, the
  shortcuts right, rebinding drawn but not yet possible. The hand-written chord list in the
  language files (one of its lines wrong) points at the page now.
- **Pointer frames carry their history.** A MOVE or DRAG brings every sample since the last one
  (position, time, sequence; 16 per frame, the oldest folding), so a later drawing or game class
  adds a delivery mode, not a format; that `stream` class (every sample at the device's rate) is
  declared and refused until its phase. Rate lines count pointer traffic only — a push or batch a
  key caused no longer reaches a per-second line.
- **An app's stack grows as its page needs.** execd reserves every app's stack lazily (8 MiB of
  address space; a page costs memory only when reached, the memory authority decides the rest):
  a fixed 64 KiB budget had the settings app overflow on a deeper page. The caret's layer is set
  aside in its window's share of the frame — it was the one layer a full share dropped.

### Changed - 2026-10-29 (real memory pressure kills a frozen app, the kill is recorded, the app comes back — TASK-0333 6f-3, RFC-0100 §5)

- **A real level, end to end.** A new QEMU lane, `lowmem` (`just ci-os-lowmem`, part of
  `test-all`), replaces the pressure drill with the kernel's own level: the desktop launches
  settings and hides it, the harness takes memory until the pool is genuinely `critical`, and the
  memory authority squeezes the frozen app, swaps it out and kills it (`reason=oom`). The harness
  gives its memory back, the level recovers, and settings launched again restores the state it
  saved when it was hidden. The drill is forbidden on this lane, so every step is the kernel's.
- **memd keeps a kill journal.** Every kill the authority ordered and saw carried out is
  recorded in the state store (`/state/memd/journal`, the newest sixteen): the victim, its band,
  why (`oom` or `drill`), how tight memory was and when — counts and process identities only. It
  is written and read back at each kill and survives the boot; a kill the store could not take
  at that moment is written with the next.
- **The visible lanes are deterministic by construction (ADR-0089).** The injector's choreography
  is now data — `proof-manifest/scenarios/*.toml`, checked on the host (every marker it waits for
  is declared, every action is acknowledged) and run by one runner that stops at the first step
  whose acknowledgement does not come, naming it. The guest says when input may start (`SELFTEST:
  input window open`, after its timing gates), so the injector can no longer disturb a benchmark;
  the click targets and the typed word live in one file the shell's layout tests read too.
- **Console lines are whole.** The kernel gathers each task's console bytes until its newline, so
  a service switched out mid-line can no longer have another service's line appended to its half
  (a torn marker failed a lane); `nexus_abi::DebugLine` writes a line in one syscall.
- **The IPC budget judges the path, not the load.** It now checks the fastest of 64 timed calls
  (a regression slows every call; other work on the hart only some) and prints the mean beside it.
  On the board the old check had been a tolerated failure (the mean includes waking another
  core); it now passes and is no longer tolerated.
- **A boot no longer fails the flash read-back.** The disk layout names the partitions a running
  system writes (the boot selector, the state store, the data volume, the boot trace); the flash
  plan carries their first contents but its read-back treats them as the system's, so checking a
  board after it booted passes — while any change to the boot or system volumes still fails it.
- **A proof lane no longer waits for the host's disk.** Proof sessions attach their per-run disk
  image with `cache=unsafe`: a guest flush used to become a host sync of the whole image, which on
  a busy disk stalled block requests for seconds and failed an app launch.
- **The block driver waits for its device, not for a clock.** virtio-blk binds its interrupt
  before its first request and then waits for the device's interrupt alone — no watchdog, no
  polling. A stalled device only delays a request; before, a 2 s timeout gave requests up and kept
  their slots, so four stalls left a disk that refused everything for the rest of the boot. A
  device that fails says so itself (`DEVICE_NEEDS_RESET`) and its requests end in an error.
- **The test harness only watches once its checks are done.** After its last check the selftest
  client used to spin on the processor for the rest of the run; it now sleeps until its next
  scheduled look and not at all once none is due, and host input starts only after its own work
  is finished — so the system under test runs without the harness competing with it.
- **Fixed on the way:** execd's child table could forget a running app once more than sixteen
  children had started, so every freeze, thaw or kill for it was refused — it now holds 32 and
  only ever drops a child that has exited. abilitymgr no longer thaws an app it just had killed
  when the app's window closes before the death report — proven over every order the events can
  arrive in.

### Changed - 2026-10-28 (a frozen app's memory can leave RAM and come back — TASK-0333 6f-2, ADR-0088, RFC-0100 §5)

- **Swap after the squeeze, before the kill.** At `critical` the memory authority, after squeezing
  a frozen app, moves its compressed pages to a new `swap` partition (64 MiB, appended after
  `trace`; the smallest disk is now 448 MiB) before it ends anyone. memd is the pager: it takes
  the records from the kernel in bounded batches, writes each to a 4 KiB slot through blkd (which
  grants the partition to memd alone) and only then lets the kernel release it. When the app is
  shown again memd pages it back before it asks; a page touched first is served on request.
- **The pager and the disk only ever see ciphertext.** Every record leaves the kernel sealed with
  ChaCha20-Poly1305 under a key that exists for one boot — seeded by the RNG service when the
  pager first needs it — with the page's identity bound in: a record opens only as the page and
  the export it was sealed for, a replayed or changed one is refused and never mapped. No entropy,
  no key, no swap (the board, today).
- **A touch waits instead of failing.** A thread that touches a swapped page is parked and its
  instruction or syscall re-runs once the page is back; the kernel asks the pager once per page
  however many threads wait. A page whose record does not open kills only the threads waiting for
  it. `mm_stats` v6 counts the swapped pages, the page-ins, the parked threads and whether the
  boot has its key.
- **Fixed on the way:** a frozen task blocked in an IPC call could have had its reply written into
  a page the squeeze took (a kernel fault); the reply buffer is made writable again first. The
  board's flash plan leaves the volatile `swap` partition out.

### Changed - 2026-10-28 (a frozen app is squeezed before it is killed — TASK-0333 6f-1, ADR-0087, RFC-0100 §5)

- **A step between dropping caches and ending an app.** At `critical` the memory authority now
  asks for a frozen app's private memory to be squeezed before it asks for any kill: the
  lifecycle authority orders the app's parent, the parent orders the kernel in bounded batches
  (`task_squeeze`, syscall 69 — the parent alone, a fully parked child alone). Pages of zeroes
  are dropped, the rest recorded compressed with the object they belong to; an app the user
  comes back to finds every page where it was, one inflate per first touch.
- **No path can read a squeezed page as zeroes.** A lazy object's page word is absent, a frame
  or a tagged record; every path that commits or reads a page — the fault, the kernel's checked
  range, `vmo_read`/`vmo_write`, a device's runs — brings a record back first, and a record that
  does not decode to exactly one page fails the access instead of mapping wrong bytes.
- **Only the child's own memory, and never a stale translation.** An object is taken only when
  the frozen child alone maps and names it — the shared image, a surface another process maps
  and a device's buffer stay untouched; a batch clears the PTEs it changed and runs one TLB
  shootdown before any frame goes back to the pool. `mm_stats` v5 counts what the stores hold
  and what came back.

### Changed - 2026-10-28 (what a page costs to compress on RV64 — TASK-0333 6f-0, RFC-0100 §5)

- **One page codec for the backing stages.** `nexus-compress` is the LZ4 block format the
  kernel's compressed pool and memd's swap pager will share: `no_std`, zero dependencies, no
  unsafe code, allocation-free (the encoder's one 4 KiB table is the caller's), and a decoder
  that checks every length and offset — a blob read back from a partition or handed over by a
  service is untrusted bytes; a malformed one is a typed error, never a read past the blob or a
  write past the page.
- **Measured before anything is built on it.** The kernel compresses and inflates a stride sample
  of its own image's content pages in the boot's selftest phase and reports the ratio, the pages
  that came out smaller than a page and the cost per page both ways (`KSELFTEST: mem compress ok
  (`), on every lane and on the board; the pool and the swap stage are cut by those numbers.

### Changed - 2026-10-27 (the kernel says how tight memory is, one authority listens, a restorable app comes back where it was — TASK-0333 6e-0…6e-4, ADR-0085, ADR-0086)

- **GPU memory has a client.** Every byte the GPU driver holds, it holds for someone: the
  framebuffer it lends the compositor, a client's context buffers on the board. The driver keeps
  the figure per client and tells the memory authority each change as one absolute number, taken
  from the driver's kernel identity alone, so the authority's picture of a process includes what
  the GPU holds for it.

- **A cache's owner can hand its pages to the kernel.** A lazy object nobody maps and no device
  was told of can be unlocked (syscall 68); unlocked, it refuses every access, and when the level
  reaches warn the kernel frees its frames before it tells anyone. Locking it again answers
  whether the pages were purged, so the owner rebuilds instead of trusting stale memory. A bound,
  eager or mapped object is refused.
- **The level reaches everyone who can act on it.** memd tells gpud and the compositor, without
  waiting on either; the compositor tells every live app window on its own event channel, and
  app-host raises it into the program as the host event `MemoryPressure` (normal, warn, critical,
  emergency). A program that declares no case does no work.

- **The kernel states the pressure, once per change.** Free frames per bank against watermarks
  derived from the boot-time free total (warn / critical / emergency, with hysteresis on the way
  up); one frame into one bound endpoint per level change, so a listener is woken, never polled.
  The memory statistics gained the committed, reserved and purgeable figures per space.
- **memd is the one memory authority.** A new platform service binds the kernel's sink, learns
  from the lifecycle authority what each app process is to the user (foreground, visible,
  declared background, hidden, frozen) as a diff after every change, and at critical pressure
  asks the lifecycle authority to end the lowest-ranked process — never the foreground, never a
  service, one at a time, proven by the victim's death, never by the order. The order is taken
  from memd's kernel sender id alone and refused for an app the user is looking at.
- **A restorable app comes back where it was.** `restorable = true` in the manifest derives one
  grant and one route to the state store; the app's `@persist` fields are written when the
  compositor says the window is hidden and when it closes (never per change, never on a clock),
  and read once at mount before the root effects. Super+Ctrl+W closes the focused app window.
- **The proof harness drills the kill on QEMU lanes only**: a simulated level over the real
  bands, so the victim, the order, the kill and the reap are the live path; never on a board.

### Changed - 2026-10-27 (one permission authority: policyd holds every app grant — TASK-0333 6d-3, ADR-0084)

- **An app's permissions have one home.** abilitymgr and execd each compiled every manifest's
  `caps` into their own binary; a grant was whatever a build had seen. Now the bundle manager
  publishes each installed app's manifest grants to policyd once per boot, from the verified
  system volume, and the launch authority and the service launcher ask policyd at every launch
  and spawn. Both build-time tables and the boot-time `caps ok` self-check are gone.
- **Who publishes and who reads is policy.** `app.grants.publish` and `app.grants.read` in the
  policy table, checked against the kernel sender id; a publish from anyone else is refused and
  stores nothing (proven live every boot).
- **A bad manifest rejects the app, by name, once.** An unrecognized permission refuses the
  whole publish and removes any earlier entry; an app the authority holds nothing for does not
  launch, and the refusal is a marker — never a launch with a smaller set.
- **`background = [...]` in the manifest** (bounded at pack time) becomes the one grant
  `nexus.permission.BACKGROUND`: such an app is never frozen for being hidden. No shipped app
  declares it; its refusal is proven on the host, its live set read back on the headless lane.

### Changed - 2026-10-27 (a hidden app is frozen after a grace and thawed when seen again — TASK-0333 6d-0…6d-2, ADR-0082, ADR-0083)

- **A process is its address space, and its parent orders it whole.** `task_suspend`,
  `task_resume` and `task_kill` of a child (parentage checked in the kernel; `killable` set by
  the spawner at exec, never by the task); a leader's exit takes its threads and the reap frees
  the space; a frozen task is never dispatched; a send that would park on a frozen receiver is
  refused (`Frozen`) while what fits the queue is delivered on the thaw.
- **The compositor states, the lifecycle authority decides, the parent orders.** windowd tells
  abilitymgr what is seen per app window; abilitymgr runs one grace clock (5 s hidden →
  frozen; seen again → thawed; window gone → thawed so it can exit); execd issues the kernel
  orders. Super+Ctrl+M hides the focused app window and brings the first hidden one back.

### Changed - 2026-10-26 (the boot image is one container: kernel + bootfs — TASK-0333 6c-2, ADR-0081)

- **No program embeds another.** The kernel's image used to hold init, init's image every core
  service, and the service launcher's image the app runtime — every core program's bytes in
  memory three to four times, and copied again at boot. The signed slot image is now a container
  of the kernel and a bootfs: init, every core service, the app runtime and the probe as files
  on the page grid, packed by the host tool from the build's manifest.
- **One digest covers the kernel and every program that starts before the volume is verified.**
  The loader checks the whole container under the unchanged descriptor and signature, places
  the bootfs past the kernel's memory footprint and tells the kernel where. A tampered bootfs
  byte is a tampered image.
- **The kernel adopts the bootfs and never writes it.** Its range leaves the frame pool; every
  file becomes a sealed object no writer can reach; init starts from the first file through the
  one loader every process goes through, and finds every other file as a capability in a fixed
  slot. The kernel's private copier of init is gone.
- **There is no boot without the loader.** The loader-less development boot is retired; a
  kernel started on its own has no bootfs and stops at its boot gate instead of guessing.

### Changed - 2026-10-26 (a program runs from a sealed image, its code shared — TASK-0333 6c-1b, ADR-0080)

- **Programs of the same image share their code.** Every process used to get a private copy
  of its whole program; now its code and constant data are the image's own memory, mapped into
  every process of it, and only its data is copied. The second window of an app costs its
  data page, stack and heap, not another copy of the program.
- **An image is sealed before it runs.** A sealed object can never be written again — not by
  a program, not through a device. The system volume's services are read into a scratch object
  the block device may write, copied into the image, sealed, and only then checked against
  their digest: the bytes that verified are the bytes that run.
- **One way to start a program.** The old loaders (syscalls 13 and 17) are gone; every service
  and app starts from a sealed image, and every program's segments are built on the page grid.
- **The kernel refuses to register a syscall it could never dispatch.** The dispatch window
  held 64 numbers; the seal is number 64 and was dropped without a word, so the first service
  start failed with "invalid syscall". The window is 128 wide and a number outside it stops the
  boot instead of passing silently.

### Changed - 2026-10-24 (cache maintenance is a driver's right; a bad instruction ends the app, not the system — TASK-0333 6c-1a, ADR-0079)

- **Only drivers of devices that do not snoop the caches may flush cache lines.** Every program
  could, on every core: a program could flush a line of memory it shares with another and time
  its reload, learning what the other touches. The kernel now grants it per program, at the
  first use, to one holding such a device's capability; future drivers get it with their
  device, nothing to configure.
- **An unknown instruction in a program ends that program.** It used to stop the whole system.

### Fixed - 2026-10-23 (the OS image is built with its own flags — TASK-0333 6c-0)

- **The configured flags reach the shipped image.** `.cargo/config.toml` names the OS target's
  flags (bit-manipulation instructions, shared generics), but every build and lint recipe set
  `RUSTFLAGS`, which replaces that list: the image never had them, while a plain kernel build
  did. The config file is now the one source; recipes add lint flags on top instead of
  replacing it. Both targets support the instructions (the board's CPU and QEMU's `-cpu max`).
- **tokio 1.51.6** (host-only crates) for an advisory published today.

### Fixed - 2026-10-23 (a task could resume at a kernel address)

- **The switch into a task no longer leaves a window for an interrupt.** The kernel set a task's
  return address with interrupts on; an interrupt in the few instructions before the return
  replaced it, and the task jumped into kernel code and was killed (seen once in QEMU, netstackd).
  Interrupts are now masked through the switch and come back with the task's own state.

### Changed - 2026-10-23 (every service's heap frees — TASK-0333 6b-3)

- **No service heap is a bump that never frees any more.** The size-class free lists and the
  large-block list, until now an opt-in of three services, are every service's: a freed block
  comes back for the next request of its size, so a service's memory follows its working set
  instead of growing with every request over a session. The opt-in feature is retired.
- **A double free is refused.** A block already on a list is not linked a second time (that
  would hand it to two owners later); the refusal is counted and named once per service.
- **logd keeps logging.** Its journal kept a lifetime budget for the bump heap and, once 256 KiB
  of records had passed through it, refused every new one; it is bounded by what it holds now.
- **An object freed while mapped comes back at its unmap.** A VMO whose last capability closed
  while a space still mapped it is freed when that mapping goes, not kept for the life of the
  system (`KSELFTEST: vm unmap reclaim ok (…)` on every boot).
- **The kernel names who grew.** At each reap, a process whose committed memory reached a new
  high by 256 KiB is named (`KINIT: mm grew (…)`); gpud's frame line shows what entering a new
  window's pages for the GPU cost (`enter=`).

### Changed - 2026-10-23 (GPU memory comes from the one pool, its share a fraction of RAM — TASK-0333 6b-2b, ADR-0078)

- **No memory is set aside for the GPU.** The board's display kept a 107.8 MB block for its whole
  life; now only the three planes the display scans are made up front (24.9 MB). The wallpaper,
  the retained plane and the window surfaces are one object made for the GPU whose pages are
  committed when they are drawn or first read by the GPU.
- **The GPU's share follows the machine.** gpud reads the RAM at boot: the GPU may hold up to two
  thirds of it, and the window surfaces may reserve an eighth — 64 display planes on the 4 GiB
  board instead of a fixed 13, so far more windows fit, at no cost until they are drawn.
- **A device is told only committed pages.** A lazy object can be made for a device (its pages
  come from inside the device's reach), and naming a range of it to the device commits that range
  first, at most 64 pages a call (`KSELFTEST: vmo lazy device ok (…)` on every boot).
- windowd's atlas grows to the object it is granted; the grant refuses a length that is not whole
  display planes.

### Changed - 2026-10-23 (the app arena holds the largest frame, the board's splash comes back — TASK-0333 6b-2a)

- **An app's frame arena fits its largest frame.** The arena is reserved at 4 MiB (halves of
  1 MiB) and costs only the pages a frame touches; the chat's frame (500 KB of layout) no longer
  spills onto the heap, and a spill is a failure on the board again instead of a tolerated line.
  The recorded frame costs are checked against the arena's half when the tests build.
- **The board gives the boot splash's memory back.** The 8.3 MB plane the display scanned before
  the desktop is freed at the first display flip after the reveal (`gpud: splash released (…)`).
- **windowd counts the atlas rows it uses** (`windowd: atlas rows (peak= used= of=)`): the
  number the next step sizes a lazily committed atlas from.

### Changed - 2026-10-23 (memory is committed on first touch — TASK-0333 6b-1, ADR-0077, RFC-0100 §2)

- **A page costs memory when it is first touched.** Every program's static heap, the app frame
  arena and every stack were allocated and zeroed in full at start; they are now reserved and a
  page takes a frame the first time it is touched (the page fault fills it). On the board an app
  process drops from 12.0 to 7.0 MB resident and the system has 61 MiB more free after boot.
- **A bad pointer in a syscall is an error, not a kernel crash.** The kernel touches user memory
  only after checking that every page is mapped with the access's right (committing a lazy page
  first); an unmapped or read-only buffer returns `EFAULT`.
- **A contiguous object keeps exactly its frames.** The rest of the power-of-two block it is cut
  from goes back to the pool at once (25 MiB of the display's layout block).
- `vmo_create` takes a lazy flag; the memory record (`mm_stats`, v3) counts committed and reserved
  bytes; `KSELFTEST: userptr unmapped ok` and `SELFTEST: vm commit on touch ok (…)` on every boot.

### Fixed - 2026-10-22 (apps stopped answering taps and typing after a while, the chat crashed or ran out of memory — TASK-0344)

- **An app reads its program with a fresh budget per operation.** The DSL runtime read an app's
  compiled program through one reader for the app's whole life, and that reader's traversal
  budget only counts down: settings stopped answering after 28 menu toggles, a text field after
  482 keystrokes (`Malformed`). Every emit, dispatch step and lookup now reads through its own
  reader; one operation that reads past its budget is still refused.
- **A frame that fails leaves the frame on screen intact.** A failed emit used to keep its
  arena generation, so the next frame reset the scene still shown and the next tap read the
  poison — the chat's crash while typing. A failed frame is now discarded and the next frame
  reuses its memory (ADR-0065 amended); a failed layout keeps its boxes on screen.
  `apphost: frame arena (… abandoned=)` counts the frames discarded.
- **Typing in the chat no longer runs the app out of memory.** Each keystroke re-lays out the
  chat page, whose boxes spill out of the frame arena as blocks above the largest size class —
  and those never came back: ~155 KB a keystroke until the 4 MiB heap was full after ~20. The
  base heap now returns such blocks to a bounded list (first fit, neighbours merged, a double
  free refused); a spilling session's heap is flat after two layouts.

### Changed - 2026-10-22 (frame pacing and a scroll frame without corners — TASK-0343, RFC-0110, TASK-0335 P4)

- **A scroll frame draws only what scrolls.** A glass's back runs the opaque program over its
  cross and the rounded program only in its four corner squares; a shadow is drawn as its ring;
  nothing is drawn under a glass's back; a pass emits only the draws that touch its area. Each
  draw keeps its pixels (checked pixel by pixel against the shaders' formulas). On the board a
  scroll frame waits 6.5–8.1 ms on the GPU instead of 16.4–17.1. `gpud: gpu work` counts the
  pixels by program.
- **Frames are paced** (RFC-0110). gpud's present ack names when a frame reached the glass (the
  frame boundary from the scan line counter) and the cadence gpud holds — a frame drawn early
  for its slot waits for the boundary before it, so slow phases run at a steady 30 instead of
  alternating. windowd predicts when its next present is shown and names that time in the frame
  pulse; an app's scroll and animations advance to it.
- **Typing sends no frame without pixels**: a key press no longer starts a spring on a proof card
  nothing draws.
- **Underflows are timed**: `gpud: dc underflow (n= at_ms= line= taken= flips=)` for the first 16.

### Changed - 2026-10-22 (the frame chain: flips through the display's latch, hop markers — TASK-0342)

- **The board's display flips through its latch.** A drawn frame's plane is written with the
  controller's configuration latch at once, at any line; the controller takes it at its next frame
  boundary, so a flip no longer waits for gpud to catch the 0.67 ms blank behind its GPU wait.
  A flip lands when the latch reads clear, and only then is its present acked.
- **No more interrupt storm.** The display's interrupt words are used as the vendor's register
  header names them: an enable word (a set bit turns a source on), a write-1-to-clear status and a
  read-only raw word. Before, the enable word was read as a mask and the clears went to the raw
  word, so the line never fell and gpud served thousands of wakes per flip (board cycles 59–60).
  Now only the latch-taken and vsync sources are on, and only while a flip is latched.
- **Hop markers along the input and the frame chains** (RFC-0108 §hops): `gpud: hops frame`,
  `windowd: hops frame`, `apphost: hops input` — each stage's mean, worst and count, so a slow
  frame or input names the stage that held it.
- **A typed character re-renders its field, not the page**: a text commit or an editing action
  re-lays out and repaints only the rows it changed, as a tap already did.

### Changed - 2026-10-21 (a scroll step and a hover cost the app no raster — TASK-0341, RFC-0109, ADR-0076)

- **Every `.scroll(...)` container is a scroll layer the compositor moves.** Its content is
  painted once into a virtual band (a ring of strips below the surface's base, the visible window
  plus a margin each side, filled in time slices); a wheel notch, a fling or a page step is a
  motion frame with the new offset — no app raster, no row copy. Several per page, vertical,
  horizontal and paged, beside statics, on the desktop surface too; content of any length.
- **A hover is a wash layer.** The app draws one patch of the theme's hover colour once; a hover
  is the wash's rectangle and opacity in a motion frame, composed by windowd (materials rule 3).
- **One scroll physics, the app's.** windowd's full-width three-slice band, its scroll physics and
  the position push to the app (`INPUT_KIND_SCROLL_POS`) are deleted, with the band negotiation
  and the paint-time hover wash; windowd routes the wheel and composes the declared layers. The
  retired names are gated (`scripts/check-retired-names.sh`).
- **The frame planner keys layers by identity** (RFC-0101 §8 amended): a layer inserted mid-list
  leaves the others clean, a slice moving elsewhere blurs no glass again; the frame's 64 layers
  are shared max-min fair between surfaces.
- **Window controls act on the sender's own window** (RFC-0086 amended): windowd resolves the
  window from the kernel sender id; a surface id packed into 4 bits of the control's value broke
  moving, minimizing, closing, zooming and tiling once surface ids passed 15.
- **The store is placed on its own.** windowd places a surface's base and its store as two atlas
  regions (the store as wide as its bands), so the desktop's store can grow when the launcher
  opens with windows on screen; where the GPU composes, a window holds no CPU blur band; with no
  room for a store the surface is created without it and the app scrolls flat, named.
- **Layout**: a scroll container's content keeps only its own clips (the viewport clips in the
  compositor), measures along its scroll axis, and never shrinks along it; `.overflow(hidden)`
  clips its content while the container's own padding stays its own (`content_clip`); a nested
  `.scroll` clips. Settings' section list and the file manager's listing scroll.

### Changed - 2026-10-21 (windowd rewrites no retained plane where the GPU composes — TASK-0340)

- **An app's frame no longer costs windowd 100–200 ms of CPU.** For every content rectangle
  windowd rewrote the wallpaper into the retained plane, row by row (120 µs a row on the board,
  10 s of its CPU in one session, cycle 55) — a plane the GPU executors read only as a frozen
  capture's frame, which gpud copies there itself. Where windowd's GPU context opened, the rewrite
  is skipped; QEMU's 2D executor, which blits the plane, keeps it.
- The desktop surface's copy is counted on windowd's loop line (`work(copy_rows=`).

### Changed - 2026-10-21 (the compositor never waits on a client — TASK-0339, ADR-0075)

- **windowd no longer stops while an app is busy.** Every ack, tap, key, text commit and settings
  push — and the scroll position — went to the app's 8-deep event queue as a parking send: hover
  moves filled the queue while a launching app rendered its first frame, and the next ack parked
  the compositor for the rest of that render (no frame, no pointer, no other window; cycle 54's
  0.3–1.5 s input waits sat at the launches). Now every frame goes out non-blocking; what does not
  fit waits in the client's bounded outbox (ordered for acks and intent, the newest state per kind
  for the pointer, a drag, the scroll position, frame pulses, presentation snapshots) and leaves
  in order as the client drains.
- **The kernel says when a full queue has room** (RFC-0033 amendment): a SEND-only capability
  added to a waitset is a writable member, armed once, reported once; the router's send-waiter
  wake wakes it. Boot proof `KSELFTEST: waitset writable ok`.
- **windowd's own work per frame is on its loop line** — `clients(behind= queued_max= dropped=)`
  and `work(flush_us_max= copy_rows= copy_us= base_rows= base_us=)`: the input's wait split into
  windowd working and windowd waiting.
- **`apphost: ux launch` is printed whole** (it was cut before its `budget_ms=`).

### Changed - 2026-10-21 (cycle 53's overflow fixed — one frame producer, TASK-0338)

- **The display shows only frames windowd sent.** gpud drew a frame of its own for every
  transition tick, drag step and scroll step (`OP_SET_LAYER_TRANSFORM`, `OP_SET_LAYER_SCROLL`)
  into the three-plane ring that windowd's two in-flight presents already fill; windowd's next
  present found no plane, was refused, and windowd answered with a full-screen recompose — on
  the board 1–7 presents a second and inputs waiting up to 5.7 s (cycle 53). Now a tick, a drag
  step and a scroll step owe a frame and the next present carries the latest state, inside the
  budget and coalesced to the display's blank; the present names no damage
  (`TileRect::NONE`) and the planner redraws only what moved. The two ops (wire 6 and 10) and the
  layer's `scroll_id` are retired; a full ring is refused by name.
- **A transition tick no longer damages a legacy panel**: every tick queued an 826×260 px desktop
  rectangle under the windows' glass.
- **The frame clock's keep-alive owes a frame instead of re-drawing the pointer's region**, and
  windowd's loop line counts frames owed for motion alone (`frames(… moved= …)`).

### Changed - 2026-10-21 (cycle 52's numbers acted on — the first frame's raster, the shell's full repaints, the input clock)

- **A big window's first frame rasters 4–10× faster on the CPU.** Every box interior went
  pixel by pixel through `blend`, and every material box's 1-px border ran two rounded-rect
  distance fields on every pixel of every row; settings, stash and chat spent 3–4 s of their
  launch there on the board. Interiors are one span a row (`blend_span`, `set_span`), the ring
  is computed only where it is not zero, the straight top and bottom edges of a ring or a shine
  are one coverage a row — byte-identical (`span_identity.rs` against the pixel path; the design
  goldens unchanged). Host: settings 27 → 4.9 ms, stash 17 → 3.8, chat 14 → 1.4.
- **The shell no longer repaints the desktop on every window open, close or focus.** The window
  feed re-renders the rows its layout diff names, like a tap (25 full-screen frames in cycle 52).
- **`windowd: ux input` times frames windowd owes, not idleness**: the clock starts at the
  first queued damage after a submit; a pointer move the pointer plane shows starts nothing.
  `apphost: ux launch` also names `vmo_ms`.
- **An incomplete system volume cannot be flashed**: `scripts/board-image.sh` refuses it (cycle
  52a packed bundles a stopped QEMU lane was rewriting — no signal on the board at all).

### Changed - 2026-10-21 (a window as one surface, one window path, the materials — TASK-0336, TASK-0337, TASK-0335 P2)

- **A window opens as one surface and becomes the app in one frame.** At the launch's geometry
  handshake windowd shows the window's starting surface — one opaque patch of the window colour
  spread over the frame (`LAYER_SOLID`) — and runs the enter spring on it; the spawn, the mount
  and the first frame (0.5–6.9 s on the board) happen behind a window that is already there,
  and the app's surface takes over in one present with its regions already declared. The close
  button swaps the window to the same surface at once and the exit spring moves that, never the
  app's layers with their glass. Every window asks its geometry now (`mode: auto` gets the WM's
  320×270 utility frame).
- **Glass blurs at rest.** A glass of a window in motion — a transition, a drag — keeps its last
  blur and is blurred once when the window rests; a drag rides as the window's layer transform
  (no present per pointer move), every present carries the windows' transforms
  (`Command::LayerTransform`), and a moved frame and its transform always land together. gpud
  names why each glass was written (`gpud: glass writes (band= backdrop= moved= new= full=)`),
  `windowd: loop` reports every window with a present, `apphost: ux launch` its stages.
- **One window path.** windowd composes no title bar for any style any more (the title-bar
  raster, its overlay and its hovers deleted); calculator and chat draw window-kit's chrome like
  settings and stash.
- **The materials rules in the pixels.** The content pane is opaque (`LAYER_OPAQUE`), the board
  draws nothing under it — the wallpaper, the layers, their shadows and a cached glass cut to
  the pieces around it (`frame::occlude`) — and opaque straight parts run the opaque program.
  **Reduce transparency** (`ui.material`, Settings → Erscheinungsbild) makes every material its
  tint at full opacity, blurs nothing and turns every material region into an occluder.
- The stock tree has eight display planes, two in use; the dragged window on a plane waits for
  the overlay plane's measured register sequence (TASK-0336 P4).

### Changed - 2026-10-21 (the frame cost: the vendor's numbers, the passes shared — TASK-0335 P2/P3)

- **The vendor stack priced the open questions** (`docs/board/measurements/2026-10-21-gpu-vendor-per-pixel/`):
  a pixel costs it 1.85 ns opaque, 3.18 blended, 3.72 rounded (ours 1.21 / 4.89 / 8.85 — the
  shader is 1.5–2.4× of it, not the 10–30 ns a pixel cycle 50 read in frames), a linear
  texture costs nothing extra (the atlas's layout stays), and **a render costs 0.52 ms fixed**
  (eight renders 4.1 ms, eight draws into one 0.9 ms). A 60 Hz frame on this GPU is two
  full-screen blended layers or a few renders, never both — so the passes come first.
- **The glasses written in a frame share passes.** A frame with three re-blurred glasses ran
  ten passes (one scene below each, two blurs each, the slot); now, when the writes may share a
  scene — no layer between the lowest write and the top that is not itself a write, and no
  other write's rectangle, in any write's reach (`frame::merge`, host-tested) — and their
  horizontal results fit the half scratch packed one after another, the frame runs four: the
  scene below the lowest write over every reach, one horizontal pass of every write's quad cut
  to its band (`frame::chain::clip_blur`, exact), one vertical, the slot. Otherwise the chains
  one by one as before. The executor is untouched.
- **What windowd's damage joins, counted — and a fifth rect no longer dropped.** The planner
  cuts a frame to the damage windowd sends, so the damage's size is the frame's cost: windowd's
  present collects its rects into a list of four, each rect joining the first it touches (a
  bounding box), and `windowd: loop … damage(rects= queued_px= flushed_px=)` now says how many
  rects were queued, their pixels, and the pixels the present sent — the ratio names the
  bounding-box growth. Reading the list found that a fifth rect touching none of the four was
  dropped on the floor (a stale pixel on the screen); it now joins the rect whose union grows
  the least. The rect model moved from the OS-only compositor into `windowd::damage_rects`,
  where its unit tests run on the host (they never had — the compositor does not compile
  there): the union, the pre-merge, `test_reject_dropping_a_fifth_disjoint_damage_rect`.
- **The selftest's loop lines name their markers** (the architecture gate's rule 3): the
  memory and RSS loop rungs emit `crate::markers::M_*` constants, no literals.
- **The materials rules and the next two packages, written down** (cycle 51's reading):
  `docs/dev/ui/foundations/visual/materials.md` (glass only on the functional layer, one glass
  per window, controls tinted, blur at rest, reduce-transparency); TASK-0336 (a window opens,
  closes and moves as one surface: the starting layer at the tap, the snapshot, the dragged
  window on a composer plane of the controller — the stock tree shows eight, two in use —
  glass blurred at rest); TASK-0337 (one window path: every app on window-kit, windowd's
  title bar deleted, the content pane opaque, state as a wash layer's opacity). The order in
  `tasks/IMPLEMENTATION-ORDER.md` ("Recut 2026-10-21").
- **gpud's stack is 128 KiB** (the manifest's `stack_pages = 32`): cycle 51a faulted at the
  first present 6 KiB below the 64 KiB declared in cycle 36 — the board's frame path now
  carries every write's re-blur chain (7.4 KiB) beside the pass list and the plan, and the
  old size had no margin. Cycle 51's reading (the pixels rule, 3.4× overdraw, P3 holding
  where writes share) is in the vendor measurement folder.

### Added - 2026-10-20 (the frame cost, the count — TASK-0335 P0)

- **The textured pixels a frame draws, counted.** Cycle 49's windows read ~6.5 ms of GPU wait per
  pass across 0.8–1.6 Mpx and 4–13 passes; the boot trace a full-screen pass at 12 ms, the raw
  fill at 1 ns a pixel: the board's GPU is memory-bound at a few nanoseconds per textured pixel,
  so a frame's cost follows the pixels its passes draw (5–10 Mpx a frame today; 16.7 ms buys
  ~3). `Board::work_px` (host-tested) counts a pass's draws clipped to its area;
  `gpud: gpu work (slot_px= scene_px= blur_px= ns_per_px=)` per 32-frame window names the
  count by pass kind and the GPU's wait per pixel — the model every cut of the package is
  judged by (the glass in its changed band, occluded surfaces not drawn, the scene under glass
  drawn once).
- **The glass re-blurred in its changed band (TASK-0335 P1).** A pointer move over a window
  under the shell's glass re-blurred the whole glass — its scene below over its whole reach,
  two blur passes over all of it — for a change of a few hundred pixels; the Control Center's
  full-screen glass re-blurred the screen for any change. The planner now carries the damage
  that touched a glass as a band: a write whose cache rows already hold this backdrop blurs the
  band alone (the scene below over the band's reach, the horizontal pass over its half-resolution
  columns and the rows the vertical taps read, the vertical pass over its cache rows; the rest
  of the rows keep), and the frame's damage is the band's reach within the glass. A new or
  reshuffled backdrop or a full present blurs the whole glass as before. Pure planner change,
  host-tested (the three areas, the banded damage); the executor draws only inside a pass's
  area and the targets persist outside it, as the slot's damage and the cache's rows already
  rely on.

### Added - 2026-10-20 (the UX latency contract — RFC-0108, TASK-0334)

- **"Instant" and "smooth" as numbers every lane judges.** Cycle 47 on the desk board was green
  on every gate and felt like a slideshow, then froze — the numbers existed, no line judged
  them. One SSOT of budgets (`nexus-ux-budgets`: a frame 16.7 ms with one dropped per 32 as
  warn and four as FAIL, an input's wait 50 / 100 ms, a launch's first frame 300 ms / 1 s, a
  tap's feedback 100 ms) and one verdict rule (`judge`, host truth table); one line shape
  (`<svc>: ux <name> ok|warn|FAIL (…)`). Three lines: `gpud: ux frame` per 32-frame window,
  `windowd: ux input` per 16 inputs (the first staged input to the submit of the frame that
  carries it), `apphost: ux launch` per app (first instruction to first frame's ack). The
  prefixes are rungs on the ladders; a `FAIL` is red unless the lane's allow-list names it
  with its tracking reference (QEMU: TCG timing is not the contract; the board: the frame with
  glass, the input's wait, the launch of the large apps — each named with its package).
  `docs/testing/os-markers.md` carries the standard.

### Changed - 2026-10-19 (Block 4, layer 6a: what dies is freed — TASK-0333, RFC-0100 §1)

- **A VMO dies with its last capability.** A reaped task's objects — the ones its capability
  table named at exit and the ones its address space mapped — are freed when no other table
  names them and no space maps them; the last `cap_close` of a VMO capability does the same.
  Before, an exiting task's objects stayed in the kernel's table with their frames: measured on
  the stock tree as exactly one object and 1 MiB per child (`docs/board/measurements/2026-10-20-
  memory-lifecycle-baseline/`). `sys_vmo_destroy` keeps its sole-owner rule as the owner's fast
  path. The rule is a pure predicate with its reject matrix on the host
  (`mm/vmo_lifetime.rs`); `KSELFTEST: vm reclaim (vmos= bytes=)` counts what came back.
- **Every kernel object dies with its last capability, and a death is an event (ADR-0073,
  2026-10-20).** The board showed a window closed with its button never ends its process: the
  kernel decided EOF only in `recv`'s blocking branch, and a waitset receiver (non-blocking after
  its wake) parked forever on a peer already gone. Now the verdict never depends on the wait
  mode (`ipc_eof` truth tables); the one exit funnel frees the timers, waitsets, fences and
  endpoints a task owned like a `cap_close` of each, on every exit path; an endpoint nothing
  names is destroyed and forgotten by every waitset, timer, interrupt line and exit binding, its
  slot reused once nothing names its id (two endpoints leaked per app launch before, ids never
  reused — a launch counter); a send into an endpoint no RECV capability names returns
  `PeerClosed`; `child_exit_bind` (syscall 62) makes a child's death one `OP_CHILD_EXITED` frame
  into the parent's endpoint, the shape of a timer's fire. execd (the reaper of record) waits on
  its declared child-death pair beside its server endpoint, reaps on the wake and reports an app
  child's death to abilitymgr (`OP_INSTANCE_EXITED`, taken from execd's kernel sender id alone);
  abilitymgr moves the instance to `Stopped` and removes it (`abilitymgr: stop (inst= app= pid=
  code= live=)`); windowd closes a dead client's window by name (`windowd: app died (slot=`).
  `MmStats` v2 counts endpoints, timers, waitsets and fences; the loop's verdict is
  `SELFTEST: rss loop ok (cycles=10 leaked=0 kobjects=0)`; four kernel selftests prove the rule
  every boot (`KSELFTEST: ipc eof nonblocking ok`, `ipc peer closed send ok`,
  `task exit releases ok (…)`, `child exit notify ok (…)`).
- **execd closes its payload capability after the grant (cycle 46).** The reap lines showed
  one 129-page VMO more after every app open/close: execd created the payload VMO, copied
  the capability into the child (`cap_transfer_to_slot` copies) and never closed its own, so
  the object outlived the child and execd's table was one more launch counter. Closed once
  bundlemgrd's answer is in; cycle 47: `free`/`vmos` flat across four closes.
- **One census per dropped endpoint capability.** The three verdicts a close or exit needs
  (last-sender EOF, sender-side `PeerClosed`, reclaim) were three passes over the capability
  tables and the queues — 8 % on an IPC call (`ipc call budget rt=` 43–44 → 47 µs on the
  headless lane). `eof_scan::census` counts senders, receivers and names in one pass
  (`CapTable::endpoint_census`, `Router::in_flight_census`); `judge_dropped` applies the
  three rules from it.
- **The boot hart's idle spin acks shootdowns.** The smp lane showed `KPANIC: tlb shootdown
  ack timeout hart=0 … activity=class4` right after the MMIO-deny fixture's kill (2 of 5 runs
  on the new tree, 0 of 11 before): the boot hart is a shootdown target while it spins idle
  (it never marks itself idle), and it polled the mailbox only on a lock miss or an IPI trap —
  a doorbell consumed by another wake left the ack to a lock miss that never comes while the
  requester runs with the lock dropped. The spin now polls each turn (`cpu_main.rs`); 0 of 3
  runs after. The lane's remaining reds (`ipc call budget`, `console off lock`,
  `virtio-blk: timeout`) predate this tree (the 2026-10-19 runs show them).
- **The measurement instrument of layer 6**: a VMO-holding payload (`demo.vmo-holder`) the
  selftest spawns ten times, reading the kernel's record between the reaps
  (`SELFTEST: mm loop (`, the verdict `SELFTEST: rss loop ok (cycles=10 leaked=0)`, REQUIRED on
  the QEMU lanes and the board); execd's reap line carries the record; the launch's stages
  (`windowd: launch request`, `apphost: start`, `WINDOWD: surface presented`) carry one clock.
- **Block 4 recut**: memory and the app lifecycle come before SMP (layer 6, TASK-0333 6a–6f:
  unified memory with the GPU committed on touch, shared code, freeze/kill like a phone,
  restore, pressure, compression before swap); RFC-0100 seeded; the memory and lifecycle
  ledgers retitled under it.

### Changed - 2026-10-19 (Block 4, layer 5d: the CPU composite deleted on the board — TASK-0215; layer 5 complete)

- **The board's display has one drawing path.** A present is drawn by the GPU in windowd's
  context into the ring's slot, or refused by name (`gpud: FAIL dc present (`, said once, the
  present's status an error, the slot given back) — the CPU composite of the board's display
  (the retained plane copied into the slot, the commands run by the CPU executor, the slot
  cleaned) is deleted; no present-time line is tolerated. The CPU executor and its raster family
  are the virtio 2D path's alone (cfg-gated to it); the pointer's shape cache is its own module,
  read by the controller's layer and the 2D path.
- **The hover frame measured against its bar**: the gate scene line carries the best warm frame
  (`hover_us=`, bar 8 300 µs) and is `ok` only when the scene and the hover frame are both
  below their bars — 12.3 ms on the board for the cause 5c-4 named (a pass's fragment job
  starts 12 ms after its geometry job in windowd's context).
- **Layer 5 complete; its open bars carried to Block 4 layer 8** with their measured cause
  (`tasks/IMPLEMENTATION-ORDER.md`): the hover and gate-scene bars, the passes a frame runs,
  the shell's damage rectangles, what moves alone on a controller plane, windowd's CPU scene on
  the board, the v1 trait's retirement. RFC-0101 Phase 4 ✅.
- Board cycle 43 (nothing refused through the boot, the operator's desktop confirmed);
  `just test-all` before the deletion (one network-family flake, `SELFTEST: ingress allow FAIL`
  in the reset lane, green on its rerun) and after.

### Changed - 2026-10-19 (Block 4, layer 5c-3 P6: the glass at quarter resolution, the pass measured — TASK-0215; 5c-3 complete)

- **The glass blurs at quarter resolution** from radius 20 on, on the board and on QEMU (the
  stock stack's `glass-quarter`, RFC-0101 §8d): a quarter of the pixels and of the taps, within
  ten levels of the full-resolution gaussian on the host and the board; the glass cache holds
  four times the glasses. The pipeline library is rebuilt and pinned.
- **The pass's cost named on the board**: a one-pixel pass waits 12 ms for its fragment job,
  which the firmware starts that long after the pass's geometry job in windowd's context; two
  passes in flight (the most the context's render-target data allow) hide none of it. The gate
  scene of 5c-4 — our frame of the stock's picture — is drawn at windowd's first frame and
  measured against the stock's 23.3 ms; it is above it (33 ms) for that reason, and the bar is
  carried with its three levers: the fragment job's start, the passes a frame runs, the shell's
  damage rectangles.
- **The frame planner** blurs a glass again only for a change below it that is not the
  layer's own (the desktop's regions, a window's slices); the firmware's reset is held against
  the context it names or numbers; gpud's frame executor lives on the heap and gpud's stack is
  64 KiB (the executor overflowed 32).
- Board cycles 36–42, the QEMU display lanes green.

### Changed - 2026-10-19 (Block 4, layer 5c-3 P5: the frame draws what changed — TASK-0215, RFC-0101 §8)

- **The present names its damage.** windowd sends each screen rectangle its scene changed, with
  its origin (the window whose content changed, or the desktop), as `Command::Damage`. The frame
  planner adds every layer drawn otherwise than before and every glass blurred again, keeps the
  last frames' damage, and the board's executor redraws into a ring slot only what that slot
  lacks — nothing at all when it lacks nothing. A glass is blurred again only when something
  below it changed within its reach, never for its own content, a window above it or the pointer.
- **Scrolling and transforms on the board's GPU**: a wheel step or a transform override is
  recorded in the GPU's retained set and drawn as one frame of the layers that moved; the app
  re-rendered on every step before.
- **A flip the controller takes later stays queued.** One flip in seven on the board leaves the
  controller's latch set after the write; the ring counted it landed and freed the plane still
  on screen — the tear while scrolling. Such a flip now lands at the next blank
  (`gpud: dc flips (…)` witnesses it).
- **Measured**: the frame's time is its passes' pixels (97 % waiting for the GPU); the blur
  programs' cost a pixel is the next lever. A layer's source rows are cleaned for the device
  whenever they move (a scroll showed rows never cleaned). Board cycles 33–35; QEMU visible,
  headless, display-gpu and visible-2d green.

### Changed - 2026-10-19 (Block 4, layer 5c-3 P4b: the desktop on the board's GPU — TASK-0215, RFC-0101 §8d)

- **windowd's desktop is drawn on the board's GPU**, in windowd's own context: the frame plan
  the QEMU path draws, lowered into the board's passes (`nexus_gfx::frame::board`) — per glass to
  blur, the scene below it into a scratch and the two blur passes into its cache rows; then the
  ring slot's pass: the wallpaper, each glass drawn back with its corners cut, the shadows, the
  content. gpud's executor (`backend/gpu/desktop.rs`) is made at windowd's first present after
  its context opened and gives its buffers back with the context. A present the plan does not
  cover is composed on the CPU as before; a refusal is said once and leaves the CPU composing.
- **The caches around the GPU's frame**: a slot the CPU wrote is dropped from the caches before
  the GPU draws it, the front slot before a readback reads what the GPU drew; the base plane and
  the atlas's new content cleaned before a frame reads them. A screenshot's freeze makes the
  retained plane the base until the thaw.
- **The glass at every level windowd asks**: the library gains the blur at radius 8, 30 and 40;
  the shader compiler places a constant block whole or not at all, and the block holds 128
  values. A context's GPU page tables hold 256 MiB (they held 128 and refused the shared layout).
- **On the board**: a desktop frame 13–18 ms with its glass from the cache, 24–88 ms while glass
  is written — the CPU path took 101–231 ms; the windows' corners and their blur right. New board
  rungs: the blur at the other radii, a texture named at any texel.


- **The frame planner** (`nexus_gfx::frame`): the retained layer set of windowd's presents with
  its scroll and transform overrides, walked back to front into the frame's steps — every layer
  as drawn, a glass layer's blurred backdrop read from its cache or written into it (the
  destination-so-far key), the atlas uploaded once per content generation. Allocation-free and
  host-tested. The QEMU path's virgl backend draws this plan; its own walk, overrides and glass
  cache are gone. The board's GPU executor (P4b) draws the same plan.
- **The cost of a pass of mixed draws, named on the board** (`gpud: gpu passes (…)`, board ladder
  67 rungs): the submit, the geometry and the fragment stage apart for one draw, three draws,
  three pipelines, a texture in the display's memory and a pass after an idle GPU. A pass costs
  its pixels at its programs' rates and a fixed half millisecond, whatever it draws; the
  milliseconds a mixed pass spent before its geometry word in earlier cycles have been gone since
  the GPU-fault package. Board cycle 28 (`[PASS] board-visible`); QEMU visible, headless and
  display-gpu green.

### Fixed - 2026-10-18 (kernel: no console write waits for the serial line — TASK-0330 S2b, RFC-0107)

- **The serial line reads the console ring.** Once the runtime runs, a console write records its
  byte in RFC-0107's ring and kicks the line, which sends the ring's bytes in order from a cursor
  of its own (`console_tx::Cursor`, host-tested); the 8 KiB transmit queue is gone. Every board
  bring-up had filled that queue, and a write into it waited for the 115 200-baud line with its
  hart's interrupts off: the console syscalls held the kernel lock for up to 20 ms, a crash
  report held its hart for about 134 ms. On the board now: no kernel-lock hold above a
  millisecond in the bring-up (41 above 10 ms before), the longest wait for the lock 1.5 ms
  (28.9 before), a crash report 3 ms, and the line falls up to 22 KB behind and catches up
  without losing a byte.
- A line the writers lap — more than the ring behind — skips to the oldest byte kept and says
  so in one line; a panic sends what the line owes before its last words. New boot-end lines
  `KINIT: console tx (irq_bursts= kicks= behind_max= lapped= lock_fallback=)` and
  `KINIT: user fault reports (n= max_us= total_us=)`. Board cycle 27 (`[PASS] board-visible`,
  two boots with the same numbers); QEMU's trace contract byte-equal on the headless, visible
  and two-hart lanes.

### Added - 2026-10-17 (Block 4, layer 5c-3 P3: windowd's GPU context — TASK-0215, RFC-0101 §7b)

- **windowd opens its own GPU context and supplies its pipeline library.** Two display-protocol
  ops (`nexus_display_proto::gpu_context`): op 16 answers the GPU's code target, its feature bits
  and the context bound; op 17 opens the sender's context at the priority it asks, its library
  moved in as a VMO, and answers the context and the entries taken and refused. gpud serves
  windowd alone by the kernel's sender id (`test_reject_open_from_another_service`), checks the
  VMO's kind and length before it maps it read-only, closes it whatever the answer, and replaces
  a context windowd already holds whole, so a restarted windowd gets a fresh one.
- **gpud holds no GPU code of its own.** windowd carries one library per code target and moves
  the one the device names (the board's GPU, QEMU's virtual GPU); `GfxDevice::take_library`
  places it on every device, the mock as the oracle. The library compiled into gpud for the QEMU
  path is deleted: its pipelines and its draw, gradient and composite readbacks now come from
  windowd's library, before windowd's attach starts the GL scanout. A host test fails on a
  library embedded in gpud (the board rungs' fixture excepted).
- Lines `gpud: gpu library ok (client=windowd …)` (board ladder, 66 rungs), `windowd: gpu
  context ok (…)` and `gpud: virgl library ok (client=windowd …)` (QEMU's GL lanes); the rungs'
  fixture line now names `client=gpud`. Board cycle 26 (`[PASS] board-visible`); QEMU visible,
  headless and display-gpu green.

### Added - 2026-10-17 (Block 4, layer 5c-3 P2c: a fault stays in its context — TASK-0215, RFC-0101 §6)

- **A GPU fault loses only the context it is held against.** The firmware's context-reset report
  is held against the context whose page catalogue it names after a page fault (the board reported
  such faults with an innocent reason as well as a guilty one), otherwise against the context it
  numbers unless the reason calls it innocent (`fwif::ContextReset::blame`). That context is lost:
  its points count as reached, its submits, binds, resets and setups are refused `ContextLost`
  (`test_reject_submit_on_a_lost_context`), its memory stays its client's until the client
  destroys it.
- **The firmware runs on after a fault.** Its free-list reconstruction request is answered as the
  open kernel driver answers it — each list rebuilt as made, the render-target data on it put in
  the recovery's state, the ids sent back; a growth request is answered with no pages. gpud serves
  the firmware's messages wherever the device waits, between busy answers to a cleanup and on the
  GPU's interrupt; each event line is formatted on the stack, so a client faulting again and again
  costs gpud's heap nothing. Free-list ids are unique on the device.
- The board rung `gpud: gpu containment ok (…)` (board ladder 65 rungs) and the line
  `gpud: gpu context lost (…)`: a context made to fault (its region headers unbound) is lost alone,
  another context's passes beside and after the fault land right, a fresh context draws in its
  slot, every page back; the fault with the firmware's recovery added 0.75 ms to the pass beside
  it. Board cycle 25 (`[PASS] board-visible`).

### Added - 2026-10-16 (Block 4, layer 5c-3 P2a/P2b: memory for many contexts, several contexts — TASK-0215, RFC-0101 §1/§3)

- **Several GPU contexts on the board**, each its own GPU address space (a page catalogue and the
  firmware memory context naming it), its transfer queue on first use and its render objects,
  numbered by slot and generation; points carry their context. A context goes in the open kernel
  driver's order by the firmware's cleanup (`KCCB CLEANUP`: common contexts, render-target data,
  free lists; busy asked again after the next interrupt) before any of its memory is reused; when
  the firmware will not let go, the slot is quarantined and nothing is freed.
- **Buffers bound in ranges** (`Mapping { bo, offset, len, va, access }`, driverkit
  `Binding.offset`), destroyed by their client once nothing binds them (`destroy_bo`), and
  `GpuPrivate` buffers that are the GPU's alone — no region of gpud's address space. The scene
  loader packs a bundle by flag class: the render bundle costs three regions instead of 36.
- **Everything a context held comes back**: the firmware heap is a page bitmap (no range table to
  run out of), its backing pool and the GPU page tables return pages (recycled pages zeroed), the
  tables' slot storage is kept per context slot — gpud's heap does not grow per context.
- The board rung `gpud: gpu contexts ok (…)` (board ladder 64 rungs): two clients' contexts drawing
  side by side through the same addresses into their own memory, each refused the other's
  buffers, contexts and addresses, both torn down with every page back, twice; `gpu mmu ok` and
  `gpu fence ok` now give their spaces back (`freed=`, `cleanup_us=`); `gpu mixed ok` splits its
  passes' stages. Board cycles 23 (red on a kernel defect, below) and 24 (`[PASS] board-visible`).

### Fixed - 2026-10-16 (kernel: page tables an unmap empties)

- An unmap left the page table it emptied linked under its level-1 entry, and every later
  superpage over that 2 MiB span was refused (`VM-MAP-FAIL reason=pte … Overlap`) — on the board,
  once gpud gave buffers back, every frame readback (the screenshot) and the contexts rung's
  target. The unmap's clear now unlinks each emptied table and retires it with its region; the
  unmap's last phase frees it after the TLB shootdown; a superpage that still meets a table is
  mapped as 4 KiB leaves into it (`mm/page_table/reclaim.rs`; `KSELFTEST: vm unmap ok` proves
  both).

### Added - 2026-10-16 (Block 4, layer 5c-3 P1: the mixed pass — TASK-0215, RFC-0101 §8d)

- **A pass of mixed draws** (`nexus_gfx::backend::gpu::quads::emit_draws`, `Draw`): each draw its
  own pipeline — setup programs and pass type, the ISP words re-stated where the type changes —
  and its own texture descriptor; a frame's wallpaper opaque and its layers translucent in one
  pass. The emitter moved into `quads/emit.rs`.
- **A target per pass** (`backend::gpu::eot`): the end-of-tile program carries the target's
  address in its two back-end state words; gpud places a copy per target once and names it in
  the fragment jobs' pixel event.
- **The pass memory as rings** (`quads::Rings`): a pass's lines stay taken until the timeline
  reached it; an emptied ring starts again at its first line. On the board 49 passes rewrote the
  lines the pass before had read and every draw read right — the GPU keeps no data line of a
  finished pass.
- **The present mix** (`gpud: dc present mix (…)`): what the desktop's presents ask for by kind —
  3–9 layers covering about one screen, 1–7 glass layers of 70–300 K pixels, their copies and
  blurs.
- The board rung `gpud: gpu mixed ok (…)` (board ladder 63 rungs); board cycles 21 (red on the
  rung's own FAIL form, the ring's head fixed on the host) and 22 (`[PASS] board-visible`).

### Changed - 2026-10-16 (Block 4, layer 5c-2 P6: the QEMU path draws our own programs — TASK-0215, ADR-0072)

- **The virtual GPU's backend** (`nexus_gfx::shader::tgsi`): our IR compiled into the shader text
  the QEMU path's host renderer parses — a value a register's components, a lane or swizzle a
  swizzle, constants immediates, push constants the constant buffer; blending is the pipeline's
  state there, a tile read refused. The frontend lowers vertex entry points (`quad.wgsl`: the
  quad's corner and its 0..1 place as `uv`).
- **The QEMU path's pipeline library** (`resources/gpu/pipelines/compositor-virgl.toml` →
  `compositor-virgl.nxgp`, code target `TGSI` v1, 15 entries): the same WGSL sources as the
  board's — the layer's variants (`layer.wgsl` gains an `atlas` override and a fourth push vec4
  naming a rectangle of the texture; the board's library is rebuilt for the 64-byte block, its
  programs unchanged), the shadow, the blur passes at windowd's radii, `gradient.wgsl`.
- **gpud's virgl path on the library** (`virgl_pipelines.rs`, `backend/glass_blur.rs`): every
  draw binds a library pipeline — wallpaper, splash, client surfaces, icon, pointer, shadow, the
  pointer's fallback, the glass blur at half resolution with its cache; long programs reach the
  device in chunks of the renderer's long-shader protocol; one bilinear sampler. The probe's
  readback proofs draw library programs (`gpud: virgl gradient ok` now also proves the
  orientation; its failure marker is `gpud: virgl gradient wrong (flat or upside down)`). The
  hand-written shader text, the dead VMO executors and blur, the build-up's debug stages and the
  display texture of the retired present (4 MB) are gone; so is the shader-handle collision that
  left rounded glass unblurred on QEMU — rounded glass is frosted now.
- Verified: the QEMU lanes visible, visible-fhd, visible-2d and usb-visible; `just check`, `diag`,
  `dep-gate`, `test-host`; board cycle 20 (`[PASS] board-visible`, 62 rungs — every read and cost
  as in cycle 19).

### Changed - 2026-10-16 (Block 4, layer 5c-2: the device allocates nothing per pass — TASK-0215)

- **A pass takes nothing of gpud's heap, a library only what its table keeps** (gpud's heap never
  frees, and the frame will emit passes for gpud's whole life). An instruction group holds its
  instructions in place (`rogue::Instrs`), so the table counts a client program's groups as it
  checks them (`count_groups`) instead of decoding every program whole; the emitter makes each
  block in place and hands it to a `Sink` (gpud writes it into the bound buffer, the goldens
  record it); a draw's state-load data and the command streams are fixed buffers
  (`StateData`, `StreamBytes`). On the host a counting allocator proves zero allocations while
  emitting a pass, counting a program and writing its streams; on the board (cycle 19)
  `gpud: gpu library ok (… table_bytes=7039 …)` where the load took 108 KB and
  `gpud: gpu heap (used=64666 of=393216 pass_bytes=0)` where cycle 18 left 191 KB used — every
  picture and cost as before.

### Added - 2026-10-16 (third-party notices)

- **`THIRD_PARTY_NOTICES`**: the MIT notices of the two open GPU drivers the GPU stack derives
  from — the kernel driver (dual-licensed, used under its MIT option: the firmware loading, start
  sequence, interface structures, command buffers and MMU in `nexus_gfx::backend::gpu` and gpud's
  device) and the userspace driver with its shader compiler (the instruction encoding, constant
  registers, setup programs and state words in `nexus_gfx::shader::rogue` and
  `backend::gpu`, the captured programs and scenes) — each with its copyright lines and
  permission text as the licence requires, the source revisions read, and an index of the assets
  that carry licence files of their own. The README and the modules' headers point to it;
  `nexus-gfx/tests/notices.rs` keeps both texts whole and every directory it names in the tree.

### Added - 2026-10-15 (Block 4, layer 5c-2: our own GPU programs — TASK-0215, ADR-0072, RFC-0101 §7b)

- **The GPU program architecture (ADR-0072)**: programs are written in WGSL, lowered into our own
  IR (the center every frontend feeds and every backend compiles from) and compiled by our
  backends per code target into a pipeline library the client supplies and gpud validates
  (RFC-0101 §7b, the library's contract and rejects); RFC-0059's open question closed.
- **The board GPU's instruction encoding** (`nexus_gfx::shader::rogue`): the shader core's
  instruction groups — header, phases, the source, select and destination parts in all their
  forms, the main-ALU, backend, bitwise and control words of the compositor's subset — and the
  setup programs (PDS) with their constants. The four captured fragment programs re-encode byte
  for byte at the open compiler's group offsets; the render bundle's five setup programs word for
  word. `examples/rogue_dump.rs` prints a program's groups.
- **Our IR** (`nexus_gfx::shader::ir`): a declared interface, SSA ops, the validator, the
  epilogs (blending is program code on this GPU: replace, straight-alpha over, premultiplied
  over) and the reference interpreter; the textured layer equals the CPU rasterizer's formulas.
- **The WGSL frontend** (`tools/nxgpu`, host only): naga 28 parses and validates, the lowering
  builds our IR; `resources/gpu/shaders/layer.wgsl` is the compositor's first source. naga's WGSL
  parser brings `hexf-parse` (CC0-1.0): a per-crate exception in `config/deny.toml`, nothing of it
  in the OS graph.
- **The assembler and the reference programs** (`rogue::{asm, reference}`): groups built with the
  compiler's form choice (eleven of its groups rebuilt byte for byte), five hand-assembled
  textured-layer programs gpud assembles and measures on the board (cycle 14, every sample
  right): **the opaque layer at 1.3 ns a pixel** (three groups through iterate-and-sample — a word
  no capture ever used) against the stock stack's 1.8 ns and the compiler's 10.9 ns; three opaque
  layers on each other cost one (the opaque pass type: hidden pixels dropped before shading);
  **the premultiplied blend at 4.5 ns** against the compiler's 14.2 ns.
- **The backend and the compositor's first pipelines** (`rogue::codegen`, `nxgpu build`,
  `resources/gpu/pipelines`): the IR's textured layer compiles to the hand-assembled references
  byte for byte (iterate-and-sample where a sample reads an input, registers reused at a value's
  last use, the pack that ends the program, the pass type from the tile read). WGSL overrides fix
  a pipeline's variant when it is built — a `select` on one folds, so the opaque layer at full
  opacity carries no tint multiply (a third of a tinted opaque pixel). The compiled pipelines run
  from their files as the new REQUIRED rung **`gpud: gpu pipeline ok (opaque_ns_px=1.30
  premultiplied_ns_px=4.04 samples=2/2 bar=1.80)`** (cycle 15): the opaque layer below the stock
  stack's 1.8 ns, the blended layer 0.45 ns below its unfused reference. gpud's program probes
  retire; the references are the backend's goldens.
- **The pipeline library** (`nexus_gfx::shader::library`, `rogue::setup`,
  `backend::gpu::pipelines`, `nxgpu library`, RFC-0101 §7b): the archive format v1 (`NXGP`; every
  size bounded and checked before a byte is copied, an entry refused alone for its digest or
  features, a library for another device or version refused whole); our own setup programs — the
  kick, the varying iteration, a state load of the two loads our programs read — generated with
  the render bundle's programs as goldens; `compositor.toml` building `compositor.nxgp` with every
  budget held; the device's table placing each entry (its program decoded within its budget, its
  setup checked against the forms the generator writes) and finding a draw's pipeline by id
  (`test_reject_draw_unknown_pipeline`). On the board the new REQUIRED rung **`gpud: gpu library
  ok (bytes=624 entries=2 refused=0 …)`** (cycle 16); 5b, the area gate and the pipeline gate draw
  with the library — the pipelines at 1.29 and 4.03 ns a pixel, 5b's three blended quads in 5.0 ms
  where the open compiler's program took 12.9 ms. The emitter's captured fragment blocks
  (descriptor, constant, program copies per pass) are gone; the client's supply over IPC arrives
  with windowd's own context (5c-3).
- **The compositor's operations as our own programs** (TASK-0215 5c-2 P5a–c): the backend's new
  arithmetic — the single-source unit (reciprocal, inverse square root, exp2, log2), min and max
  as the open compiler's one group of test and conditional move, negation, absolute value, floor
  and saturation as modifiers, constants from the hardware's constant registers, vector
  construction — each form rebuilt byte for byte from the compiler's own code
  (`resources/gpu/programs/frag-ops.usc`); `dot`, `length` and the saturating `clamp` in the
  frontend. The library grows to five pipelines: the straight-alpha layer (a client's surface at
  its opacity), the rounded layer (the exact rounded-rectangle distance, a one-pixel band) and the
  window's drop shadow (blurred, knocked out under the window) — the QEMU path's pictures, proven
  against its formulas on the host. On the board (cycle 17) every picture right on the first
  cycle: the straight layer at 4.87 ns a pixel, the rounded one at 8.85 ns (the frame will draw
  only a layer's corner squares with it), the shadow at 10.81 ns.

### Added - 2026-10-16 (Block 4, layer 5c-2 P5d: the glass blur as our own programs — TASK-0215, ADR-0072)

- **The frontend evaluates what a pipeline fixes** (`tools/nxgpu`, `lower/{fold,flow,expr}`):
  arithmetic on literals, constants and overrides folds into a constant that becomes an
  instruction only where it meets a computed value, once a program; function variables hold what
  was last stored; an `if` on a fixed condition is taken; a loop on a fixed counter runs while
  lowering (at most 1024 iterations) — a blur's taps over an override radius are straight-line code
  with constant weights. The exponentials, logarithms and powers fold through `libm`, so the
  library builds bit for bit alike on every host; a branch on a computed value, a switch and arrays
  are refused by name. The five earlier pipelines are unchanged byte for byte.
- **A pipeline's constant block** (`rogue::{codegen, setup}`, `backend::gpu::pipelines`): every
  value no constant register holds gets one register of the block after the push constants (a
  constant is never an instruction now); the block rides in the library entry's state, the state
  load DMAs it as its third load, the device decodes both strictly and places the block once beside
  the setup programs. A constant broadcast in an add, multiply or multiply-add is a run of the block
  (the value once a lane), so the group repeats over it where a broadcast takes a group a lane.
- **Our own texture descriptors** (`backend::gpu::texstate`): a stride texture's image and sampler
  words from the open driver's state description, the render bundle's checker descriptor the
  golden; a rectangle of a plane is a texture of its own (blue-green-red-alpha by the swizzle).
- **The glass blur** (`resources/gpu/shaders/blur.wgsl`, library entries `blur-horizontal-20` and
  `blur-vertical-20`): the virgl path's separable gaussian (σ = R/2, taps out to ±R) at half
  resolution — the horizontal pass downsampling the full-resolution backdrop with one bilinear
  fetch at the corner of four texels a tap, the vertical pass two taps a fetch with the saturation
  lifted; the glass layer samples the result back with its corners cut. On the host the chain is
  within three levels of the full-resolution blur with the CPU path's saturation
  (`tools/nxgpu/tests/blur.rs`). On the board (cycle 18) the pipeline gate runs the chain over a
  backdrop the CPU wrote, every texture through our own descriptor: **within two levels of the
  formula on the first cycle** (`gpud: gpu pipeline ok (… blur_h_ns_px=38.92 blur_v_ns_px=23.19
  blur_layer_ns_px=8.66 blur_dev=2 samples=12/12 …)`). The passes cost their fetches, about 2 ns
  each — 17.6 ns a glass pixel, the whole 1080p plane in about 33 ms where the stock stack takes
  42.8 ms for one of its two passes — so the frame will blur only where a glass's backdrop changed
  and keep the result.

### Added - 2026-10-14 (Block 4, layer 5c-1: the cost of a pass — TASK-0215, RFC-0101 Phase 4c)

- **What a pass costs, taken apart on the board** (`docs/board/measurements/2026-10-13-gpu-render-queue/`,
  "5c-1", cycles 11–13). The GPU-cache policy is 2–4 % of a pass and nothing per pixel; pixel
  merging shifts a pass by 0.3 ms and leaves the slope; the background on every tile of the plane
  was 2.1 ms of a 2.5 ms pass; what is left per pixel is the fragment program — **0.15 ns +
  0.206 ns per instruction group**, four programs of the open compiler on one line (55–116
  groups, 10.9–24.0 ns a pixel against the stock's 1.8 ns opaque fill); the ISP feedback costs its
  one group, nothing more.
- **The device maps every buffer by the open driver's creation flags** (`Device::page_flags`):
  only the dataset, the free lists and the context state bypass the GPU's system-level cache, the
  parameter manager's and firmware's pages are protected; the render bundle carries the flags per
  buffer (repacked, `buffer_flags`). Layer 3's "every page out of the cache" is gone, with the
  policy switch and `PageTables::rewrite` that measured it.
- **A pass limited to its damage** — the pixel back end's clip, the region clip, no background on
  empty tiles (`csb::{pbe, isp}`, `GeomCmd/FragCmd::to_stream`): the new REQUIRED rung
  **`gpud: gpu area ok (us=410 full_us=2538 … inside=ok near=kept far=kept)`** — two CPU
  sentinels outside the limited pass's rectangle (one a pixel above the quad in its own tile)
  survive, the quad's sample is right, the pass costs a sixth of the whole-plane one.
- **The program probes** (`resources/gpu/programs`, provenance and digests; the rung writes a
  program into the bundle's code arena and names it through a copy of the fragment kick word, its
  pass type through a copy of the draw's state block): the base program, the same with 48 more
  ALU groups, without the helper-lane feedback (early fragment tests), opaque.
- **gpud's resources after the rungs**: a buffer's pages are walked while the page tables are
  written (a list per binding ran the 384 KiB heap dry and hung the boot), the buffer table is
  allocated whole, the rungs draw in the bundle's buffers' tails and create no buffer of their own
  (four more filled gpud's 64 address-space regions and the cursor layer found none);
  `gpud: gpu heap (used=87418 of=393216)`.

### Added - 2026-10-14 (Block 4, layer 5b: dynamic geometry — TASK-0215, RFC-0101 Phase 4b)

- **The device writes every per-draw word of a render pass itself.** gpud
  (`source/drivers/gpud/src/backend/gpu/render_quads.rs`): three textured, tinted quads at
  positions and tints the device chose, drawn with the captured pass's programs — the geometry
  control stream's records, the PPP blocks, the fragment PDS uniform data, the vertex PDS data and
  the vertices emitted per pass, the geometry job's `vdm_ctrl_stream_base` patched to the pass's
  stream; a sample inside each quad read back against texel × tint over the clear. Board, six
  cycles (`docs/board/measurements/2026-10-13-gpu-render-queue/`, "5b"): four reds each named by a
  line, then **`gpud: gpu quads ok (n=3 us=13096 samples=3/3 irqs=4)`**, with probes for one quad,
  one again, two, three and two with the fragment programs shared.
- **Two rules of a pass, learned on the board** (RFC-0101 §8d): the dataset's two render-target
  data alternate pass by pass (the open driver's two-frame capture: data 0, then data 1); a pass
  lands in memory the GPU has not read (a pass that rewrote the control stream the previous pass
  had read lost its draws).
- **The host half** (`nexus_gfx::backend::gpu::{csb, quads}`): the geometry-stream, PPP and PDS
  words the device writes, packed as the open driver's word-layout data files describe them and
  checked against the captured bytes; the emitter for N quads with a placer — one quad at the
  capture's offsets is the one-quad capture byte for byte, a second quad the two-quad capture's
  growth and blocks (`tests/gpu_quads_model.rs`). Five more host captures with the open driver's
  decoded control stream (shifted, tinted, two and three quads, two frames) and their byte diff.
- Measured for 5c: a pass costs about 3.5 ms per 512² blended quad (6.1 / 9.6 / 13.1 ms for one,
  two, three) — far above the stock stack's 1.8 ms per further blended full-screen layer.

### Added - 2026-10-14 (Block 4, layer 5a: the render queue on the board — TASK-0215, RFC-0101 Phase 4a)

- **The GPU's render queue runs on the board with the kernel side built by us.** gpud
  (`source/drivers/gpud/src/backend/gpu/render.rs`): one render context — the geometry's and the
  fragment's common contexts in one firmware object with the captured context-switch state, two
  client command buffers, the geometry's call-stack pointer — two free lists of parameter memory
  (the device's DMA pages, their numbers written into the client's list buffers, the firmware
  structs initialised as the open kernel driver does), the render-target dataset (the common block
  from the attachment's geometry by the open kernel driver's formulas, two render-target data),
  and the kick of a pass in the kernel's sequence (geometry with the partial-render fence and its
  update; the fragment queue's fence on the geometry, the partial-render fragment, the fragment,
  their updates; every kick naming the data's cleanup control). `Stream::Render` on
  `QueueKind::Render` through `GfxDevice`; points carry their queue. Board, four cycles
  (`docs/board/measurements/2026-10-13-gpu-render-queue/`): three reds each named by a line (the
  firmware heap map's range table; memory the tile accelerator writes bound read-only), then
  **`gpud: gpu render ok (us=6133 samples=4/4 irqs=3 geom=1 frag=2)`** — the clear and one
  blended textured quad through geometry and fragment jobs into a linear plane of the ring,
  pixel-exact at four samples; `[PASS] board-visible` 58 rungs.
- **The host half** (`nexus_gfx::backend::gpu::fwif::{render, hwrt, freelist}`): the geometry
  (112 B) and fragment (480 B) commands with their feature-gated stream decoders, the static
  render-context state, the dataset's arguments and common block, the render-target data, the
  free list's checks and init — 13 tests and the render bundle's goldens; the scene bundle's
  version 2 (render jobs, the render trailer); `resources/gpu/scenes/render-quad.scene` from the
  host capture of the open driver's render pass (linear attachment and texture accepted; the
  1-vs-3-quad diff names the four buffers 5b will write).
- Decided from the capture and the cycles: the partial-render fragment job runs (three
  interrupts a pass); a pass with a full-plane clear costs 6.1 ms (5c's frame avoids the clear);
  GPU-written buffers need read-write bindings; small firmware objects should be packed.

### Added - 2026-10-13 (Block 4, layer 4: the GPU draws — TASK-0169B, RFC-0101 Phase 3)

- **The board's GPU drew its first picture into a plane of the ring.** `GfxDevice` on hardware
  (`source/drivers/gpud/src/backend/gpu/device_v2.rs`): one context over layer 3's address space,
  buffers as DMA VMOs with their cache mode or a plane adopted by its bus address, binding through
  the G1 page tables with the waited MMU-cache flush, a submit that is one transfer command plus
  the timeline `UPDATE` — one kick, one interrupt, one point; refusals by name (queue kind, the
  command vocabulary, a cache mode, a malformed stream, an unbound reference). The first quad
  (`quad.rs`): the bundle's 29 buffers bound at their captured addresses, the clear timed —
  **`gpu fill ok (ns_per_px=0.8 at or below the stock 1.8)`** — the filtered, scaled textured
  blit, four sample pixels read back after the cache flush — **`gpu quad ok (samples=4/4)`** —
  and the plane shown as the splash's reveal. Board, one cycle: `[PASS] board-visible` 57 rungs
  (`docs/board/measurements/2026-10-13-gpu-first-quad/`).
- **GPU code as client data, captured on the host** (RFC-0101 §7/§8c): the open userspace driver
  for this core (its device table knows BVNC 36.29.52.182) run on the host over its kernel-stand-in
  shim with a capture hook; the two transfer jobs' streams and every bound buffer became the scene
  bundle `resources/gpu/scenes/first-quad.scene` (35 KB, provenance and digest in its README;
  packer `examples/scene_pack.rs`). `nexus_gfx::backend::gpu::fwif::TransferCmd` is the open kernel
  driver's 192-byte command with the feature-gated stream decoder; `gpu::scene` the bundle format
  with its reject matrix and the texture formula; `tests/gpu_scene_goldens.rs` pins the digest and
  the measured registers. v2 gained `Stream::Transfer` and four named refusals.
- The display lends a plane to the GPU (`Display::gpu_canvas*`, `dc/gpu_canvas.rs`): a free slot of
  the ring, its bytes for the cache maintenance and the readback, the way to the glass.
- Decided from the open driver's code: its transfer path has no source-over, blending is fragment-
  program work of the render path — the **blended** quad moved to layer 5 (Phase 4), as did the
  retirement of the v1 trait (honest once windowd stands on v2).

### Added - 2026-10-13 (Block 4, layer 3: the GPU online — TASK-0329 G1, RFC-0101 Phase 2)

- **The board's GPU is online through our chain.** gpud's `gpu` backend (`source/drivers/gpud/
  src/backend/gpu/`): the node up through socd, the register window and the core id, the
  published firmware (`resources/firmware/gpu/`, unmodified, with its licence and a provenance
  gate in `just check`) placed by its documented layout into one page-backed DMA VMO and started
  by the open sequence, the interrupt on gpud's own notify endpoint, a health-check round trip,
  one GPU address space (a page catalogue the firmware memory context names) with a page bound,
  flushed, unbound, and a null job — the interface's `NULL` task plus a timeline `UPDATE` —
  whose completion is bridged to the kernel timeline fence. Board, five cycles
  (`docs/board/measurements/2026-10-13-gpu-online/`): `gpu glue ok`, `gpu core ok
  (bvnc=36.29.52.182)`, `gpu fw ok (boot_us=10862 health_us=82)`, `gpu mmu ok (map_us=57
  unmap_us=50)`, **`gpu fence ok (rt_us=131 … below the stock 640us)`** — the null job's round
  trip 4.9× below the stock stack's fixed cost of a frame.
- **The host half** (`nexus_gfx::backend::gpu`): the firmware image's trailer, layout and
  device-info parser (the wrong id, a closed build or a bad trailer refused before a byte is
  placed), the MIPS boot words and page table, the start/stop sequences over a recorder (goldens:
  the stock system's live registers), the interface structs as byte encoders at pinned offsets,
  the three command buffers as rings, the three-level page-table encoder — 34 unit tests and 8
  goldens over the published blob.
- **SoC glue**: the GPU's power domain is software-sequenced (`DomainOn::Software`: sleep1,
  sleep2, isolation released, with the vendor's settles; `Pause::pause_us`), the GPU node's clock
  runs before its reset is released (`nexus,clock-before-reset`, the open driver's manual
  sequence), its rate is the stock 614.4 MHz. **RFC-0106's per-class floor**: a consumer may
  bring up only the node classes policyd allows it — `soc.glue.storage|display|gpu|usb`
  (`nexus_soc::class` from the compatible; `policies/base.toml`); a node whose plan touches no
  register is `NotNeeded` for anyone, a node of no class is denied.
- init grants the tree's GPU node (`img,rgx`) into the GPU's slot (`init: gpu plane from tree`);
  gpud gets a declared interrupt-notify endpoint (`gpud::GPU_IRQ`); `MmioWindow::{read64,
  write64}` for the GPU's 64-bit reset and remap words (never two halves).
- Handed on: firmware-shared memory needs an uncached user mapping once several commands are
  in flight (memory lane, TASK-0290); the firmware's boot time varies tenfold between boots
  (layer 4's first cycle); the QEMU `visible` lane caught a stack overflow of gpud with the GPU
  state in the service loop's static frame — the state is on the heap now.
- Dependency hygiene: RUSTSEC-2026-0344 (`ruzstd`, host symbolizer tooling only) tracked in
  `config/deny.toml` until `object` moves past 0.36.

### Changed - 2026-10-12 (Block 4, layer 2: the console off the kernel lock — TASK-0330 S2a)

- **A console write no longer holds the kernel lock for its serial time.** A byte goes to the
  trace ring (RFC-0107) and then to a bounded transmit queue; the UART's own transmitter-empty
  interrupt (the console node's `interrupts` line, enabled at the PLIC once the runtime runs)
  sends a FIFO burst per interrupt and turns itself off with the last byte. A full queue (a
  bring-up burst) sends its oldest bytes polled first — never a drop, never a reorder (the
  trace contract stays byte-equal); a panic turns the queue off and drains it before its words;
  a tree without a line drains at the timer tick. `irq_bind` refuses the console's line.
  Measured cause (layer 0): the steady state's longest lock holders on the board were the two
  console syscalls (10.5 ms, 5.0 ms), the bring-up's 16–19 ms holds console writes.
- **Gate**: `KSELFTEST: console off lock ok (max_us= budget_us=1000)` — the longest hold of
  either console syscall in the steady window — REQUIRED on every QEMU lane and in the board's
  headless ladder (QEMU: 43–82 µs; board 2026-10-13: 273 µs against 16 444 before).
- **The board's UART, from its trace** (`docs/board/measurements/2026-10-12-console-off-lock/`):
  the console is a PXA-style 16550 — its IER carries a DMA-requests bit that turns the empty
  transmitter into a DMA request instead of the interrupt (the vendor console transmits by DMA;
  its interrupt line had never fired on this board), and its MCR OUT2 gates the interrupt
  output. At enable the kernel clears the DMA and receive-timeout bits, sets OUT2, and reads
  the registers back into the boot line (`KINIT: console tx queue (… ier= mcr= iir=
  plic_enabled=)`). A pusher that finds the transmitter idle fills it itself (no wait; counted
  as `kicks=`) and the interrupt's drain waits briefly for the queue's lock, so the queue does
  not depend on the line's trigger mode (the stock tree lists it as edge).
- **The kernel-lock budget is green on the board for the first time** (`bkl budget ok
  (max_wait=3050us max_hold=0ms)`, steady-window hold histogram `le10ms=0 gt10ms=0`); its line
  leaves `config/fail-marker-allow-board.txt`. Handed on with a tracked line there:
  `KSELFTEST: ipc call budget FAIL (rt=97us budget=64)` — the mean of 64 round trips to samgrd,
  doubled on the board once the boot no longer waits for the console and the hart placement
  shifted (QEMU unchanged at 43 µs) — S3's number (placement, IPI cost).
- **Dependency hygiene**: `quinn-proto` 0.11.18 (RUSTSEC-2026-0338/-0339/-0340/-0342, the
  host-only QUIC transport of the distributed bus); it moved to rand 0.10, so the rand/rand_core/
  chacha20/cpufeatures/r-efi pairs are tracked duplicates in `config/deny.toml` until the host
  graph's other rand users follow.
- **windowd never drops user intent**: frames to a client (a text commit, a key, a tap's ack, the
  screenshot's shutter) take the parking delivery (`Delivery::Critical`) instead of a one-shot
  non-blocking send that dropped on a full queue (`WINDOWD: FAIL app event send`) — a bug the
  console's stall after every line had throttled out of sight; the `usb-visible` lane's
  clipboard and screenshot steps went red the moment the stall was gone, and are green with the
  parking delivery.

### Changed - 2026-10-12 (Block 4, layer 2: the scanout contract on the board — RFC-0101 Phase 1)

- **No present is drawn in view any more** (board cycle `board--2026-10-12T13-06-02`: `[PASS] board-visible` 49 rungs, 7 operator markers — the first full pass since 2026-10-06; `front=0` in every present window, first flip at line 1080, `late=0`; the operator: no tearing, no flicker, the pointer whole at the right border). The board's display runs a ring of three planes
  (the layout's slots A, B and the new slot C — `nexus-display-proto` grows by one plane): a
  present draws into a free plane, its flip is written inside the vertical blank by the
  controller's own interrupt (bound to gpud's control endpoint, enabled only while a flip
  waits — an idle display wakes nobody), and the present is acked when it is on screen — the
  compositor's frame clock is the display's. The splash's reveal stays the one immediate
  switch. Markers `gpud: dc vblank armed (` / `dc vblank ok (min_period_us= line= late= n=)` /
  `dc flip ok (slot= line=)`; the FAIL forms `gpud: FAIL dc vblank (` and `gpud: FAIL dc present
  front (` (the tear gate) are forbidden on the board lanes.
- **Measured first** (`docs/board/measurements/2026-10-12-scanout-vblank/`): the stock system's
  vertical blank (16 667 µs), its interrupt (two a frame: the vsync at line 1080, two line-1
  sources), the mask and the write-to-clear raw word, the readable line counter.
- **The pointer plane is independent of presents**: windowd's first cursor upload waits for its
  own answer (bounded; every other reply that arrives first is handled as what it is — the cap
  of four that produced `windowd: cursor upload failed` is gone; past the bound the drain
  handles the answer), a shape change or a wait-ring step queues no frame while the hardware
  pointer is on, and the channel's bounding box ends at the sprite's visible part — the strip
  at the right border is gone by construction (host-tested against the contract's
  `PointerPlane`).
- **Every board present starts from its base**: the retained plane (windowd's cursor-free
  scene) is copied whole into the ring's slot before the scene is composited — a layer blended
  over a plane three frames old would ghost, and over the last frame it darkened (the shadows
  of 2026-10-10). The composite and the copy go with G4.
- gpud's `service.rs` split (`present_chain.rs`) under the size ratchet; windowd's dead
  slot-B/`current_display_slot` remnants deleted.

### Added - 2026-10-12 (Block 4, layer 1: the base — the GPU and scanout contracts, host-tested)

- **RFC-0101 seeded** (Phase 0 ✅): the GPU driver split and the scanout contract — a context
  per client with its own GPU address space, queue kinds declared and refused by name, buffers
  bound with a cache mode by type, one batch per kernel crossing, the kernel's timeline fence
  as the one sync primitive, GPU code as client data; a ring of planes flipped at the vertical
  blank, the vertical blank as the frame clock, damage per plane, the pointer plane whole at
  every border.
- **The contracts as types with tests**: `nexus_driverkit::gpu` (queue kinds, priorities, cache
  modes, `VmSpace`, capabilities, the batch bound), `nexus_gfx::sync::timeline` (the one fence,
  modelled), `nexus_gfx::backend::v2` (`GfxDevice`, `PlaneRing`, `FrameClock`, `PointerPlane`,
  `CpuMockDevice`) — the 18-test reject matrix of RFC-0101 §9. No OS code; TASK-0280 recut
  to this and Done. Block 4 recut into eight layers with the contracts first and the GPU lane
  straight to the desktop (`tasks/IMPLEMENTATION-ORDER.md`, "Block 4 in layers").

### Added - 2026-10-10 (Block 4, layer 0: the baseline for memory, GPU and SMP)

- **The lanes see what the kernel prints**: the FAIL gate of the QEMU and the board lane reads
  markers behind the kernel's logger prefix. `KSELFTEST: bkl budget FAIL` had been in every
  board trace and judged by none; it is a tracked board red until the board has its own budget.
- **The kernel lock's accounting is its own host-tested module** (`core/trap/lock_stats.rs`): a
  sample counts for the window it began in (the telemetry call's own console output read as
  the steady state's longest hold), the buckets are microseconds on every timebase, and the
  boot-end record gains a hold histogram with the three longest holders, the IPC sends by hart
  and the twelve largest address spaces.
- **A present's cost by command kind** on the controller path (`gpud: dc present us (…)`, with
  `front`: presents drawn into the scanned plane) and **why windowd sent a frame**
  (`windowd: loop hz=… frames(…)`).
- **Measured** (`docs/board/measurements/2026-10-10-mgs-baseline/`,
  `…-gpu-stock-baseline/`): a present costs 150 ms on the board and is drawn in view; the same
  scene costs 60 ms through the stock GPU driver, 23 ms with one quarter-size blur — the
  hardware's fill rate, not a driver's; the steady state's worst lock holder is a console
  write. `tasks/IMPLEMENTATION-ORDER.md` orders Block 4 in eight layers from these numbers,
  the scanout contract first.

### Changed - 2026-10-10 (Block 1 closed: the first picture on the board)

- **Block 1 of the hardware fast track is closed**: the desk's RISC-V board boots our chain from
  its eMMC (boot ROM → vendor SPL → OpenSBI → nxboot → the kernel), brings its devices up through
  one SoC-glue owner and shows the desktop at 1920x1080@60 on HDMI, driven by a USB keyboard and
  mouse. TASK-0245B, 0246, 0246B, 0251, 0260, 0327 and 0327B are Done; RFC-0098 (the board
  contract) is Done, ADR-0067 (one block owner) Accepted; RFC-0106 (SoC glue) keeps its GPU set
  and the per-class floor for G1. The gate boot ran the `board-visible` ladder 46/46 with six of
  seven operator rungs — the clipboard rung's card view was not shown on that boot and was accepted
  by the operator from its 2026-10-08 confirmation, without an after-the-fact ack (TASK-0251
  Closure); `just test-all` EXIT=0 (71 PASS).
- **The 1080p size sweep** (TASK-0251 step 3b, pulled forward): the windowd-era greeter
  appearance config (pixel values at 1280x800, no reader) deleted and its names retired by gate;
  the display-SSOT gate's `1280, 800` rule covers app-host; the pixel proof takes a third,
  settled snapshot and judges it like the desktop's (the greeter's flat band is gone at 1080p on
  the GL and the CPU path); `frame_arena_budget.rs` records what one frame of each real app
  costs per arena region at the board's and the lanes' window sizes.
- **The platform-literal gate covers the SoC glue**: the six syscon windows (APBC, MPMU, PLL,
  APMU, APBC2, pinctrl) are matched in every crate but socd's own.
- **Docs**: the SoC glue paragraph in `docs/architecture/06-boot-and-bringup.md`, the one block
  owner on the storage page, the board's mode and pointer layer in the display chain, README's
  "real hardware: yes" without the old QEMU-only sentence.
- **Moved, each with its owner**: EDID over DDC, the CPU layer composite, tearing, typing
  flicker, the pointer over a hover field and the entry animation's first second → the GPU lane
  (TASK-0216 "Input from Block 1"; RFC-0098 C7 amended — the scanout line says `cea` until
  then); the GPU power set and socd's per-class floor → G1 (TASK-0329); the chat frame's layout
  cost → TASK-0145B (pretext completion), the frame arena's end form → M2/M5 (TASK-0290); the
  board's TRNG → N3, its RTC → N4; the eMMC throughput line → TASK-0269B; tooling residuals →
  TRACK-REPO-HYGIENE-FOLLOWUPS §12–§15. Not touched: the SMP start hang (TASK-0330, recorded
  YELLOW — SMP is rebuilt in S).

### Fixed - 2026-10-10 (found while closing Block 1)

- **windowd lost a click held shorter than one busy pass**: input samples are staged per frame
  and the newest won — a press and its release drained in the same IPC batch folded into the
  release, so windowd never saw the press (and motion queued behind a press moved it). A button
  edge now ends the batch (`input_stage`, RFC-0055's semantic-edge integrity: motion coalesces,
  a click stays individually observable). Measured on `usb-visible`: 15 lost first clicks in 10
  runs before, 0 of 12 after; host — `tests/input_staging.rs` (7 tests; 4 fail against the old
  staging).

### Added - 2026-10-09 (TASK-0068: screenshots — one readback, a frozen frame, the shell's tool)

- **The screenshot tool** (RFC-0095, ADR-0071): Print freezes the screen and the shell opens
  the reference desktop's capture tool over the frozen frame — a selection drawn, moved and
  resized by dragging (a scrim outside it, no blur), the whole screen, or a window outlined in
  place; a glass panel with the X, the three modes, photo/film (film greyed out and disabled until TASK-0105),
  the shutter and the pointer toggle. The PNG lands in Pictures → Screenshots
  (`<Screenshot from> <date> <time>.png`) and the system toast names it. Shift+Print and
  Alt+Print save the screen / the focused window at once.
- **gpud `OP_READBACK`** — the ONE pixel readback (GL front target via a backed copy; the
  display plane on virtio 2D and the board's controller); `READBACK_FREEZE` makes the frame the
  base layer. A negative pointer position is "no pointer in this frame".
- **windowd's capture verb** (`capture_gate`, `runtime/capture.rs`): screencapd's identity only,
  no freeze at the greeter, the pointer out of the frame for one present, the freeze from the
  moment the readback is queued, bounded (60 s / 2 s). `frozen` replaces the dormant
  `USE_DESKTOP_SHELL` switch.
- **screencapd** (`ServiceId 34`, `svc.screencap` for shell/settings — `SCREENCAP`), the
  `png-encode` crate (bounded state, rows pulled from a VMO), **vfsd `OP_ARM_VMO` +
  `OP_WRITE_VMO`** (a file's content from a VMO in one nxfs transaction, RFC-0072 amendment).
- **Print keys** (RFC-0053 amendment: the visible state's `capture` byte; HID `0x46`, evdev 99)
  and **the DSL drag gesture** (`DragStart`/`DragMove`/`DragEnd`, `device.drag*`,
  `View::fire_on_box`; windowd's `INPUT_KIND_DRAG`/`RELEASE` to the surface that took the press —
  every applied sample goes out, a refused one is retried on the next pass, the release is parked
  on like a tap and carries the drag's last position). Lazy: app-host computes only the newest
  position, once per presented frame, and repaints the rows the change touched — the layout
  diff is now tight for geometry-only changes (a dragged selection repaints the hole's rows,
  not the frame).
- Proof: host — `capture_gate`, `shell_capture`, `drag_gesture`, `dynamic_size`, `key_facts`,
  png-encode, screencapd contract, nxfs `write_from`; QEMU — `SELFTEST: ui v7 screencap ok` on
  every visible lane, `SELFTEST: ui v7 screenshot ok` on `usb-visible` (Print → drag → shutter);
  board — `board-visual: screenshot`.

### Fixed - 2026-10-09 (found while building TASK-0068)

- **nxfs leaked 64 KiB per write in vfsd** (a fresh working buffer per call on a heap that
  never frees): one reused buffer per mount; vfsd recycles its small allocations.
- **`.width/.height($state.x)` was a silent no-op**: the checker accepted an Int expression,
  the emitter dropped it; it is now a layout dependency.
- **windowd lost a one-shot fact** (a tiling chord) when a pointer move arrived in the same
  frame; staged samples carry one-shot facts forward.
- **windowd wrote a line per routed tap** (`input routed`) — on the on-screen keyboard that is
  keystroke timing; said once per boot now.
- **init could not provision a declared client leg to windowd** (`request_ep` had no windowd
  arm); screencapd's capture leg is the first such leg.
- **app-host missed a modal that replaced another before one paint** (ESC on the search, then
  Print opening the screenshot tool): its sync compared depths only, so `apphost: modal open`
  never came; it now compares the top modal's identity too (`modal_edge`, host-tested) —
  windowd, modal throughout, still hears no verb.

### Fixed - 2026-10-08 (privacy: no keystroke reaches a log — not its text, not its rhythm)

- **The visible state carries no typed text** (input-live-protocol v2, RFC-0053 amendment):
  inputd appended every typed character to the state it pushes to windowd — for a text-filter
  proof panel deleted long ago — so keystrokes crossed into windowd and the observer state it
  serves, and windowd wrote two lines per keystroke (`windowd: text input on` / `filter list
  ok`). The field, inputd's copy, windowd's filter remnants (`compositor/filter.rs`, the counters,
  a dead-code field) and six unregistered markers are gone; the frame is 25 bytes shorter and
  version 2; `check-retired-names.sh` keeps the identifiers out.
- **No log line per keystroke** (`docs/standards/SECURITY_STANDARDS.md` §1): app-host's proof
  lines that typing triggers fire once per process (`app-host/src/proof_line.rs`: the live
  search's `bundlemgr.enumerate ok`, the interactive present, text commit/copy/paste), the
  scroll-window count logs on a new high, the glass-layer counts (app-host and windowd) on a
  change, windowd's surface-present line on a surface's first frame, metricsd's counter and
  histogram snapshots on reaching or crossing a power of two (`metricsd::snapshot_due`). Tap
  traces stay bounded and are silent in the keyboard overlay, where a tap is a keystroke.
- **The live injector** waits on `apphost: tap settled` (a traced pointer tap's frame is on
  screen) instead of a per-present line.
- **Archived board logs** (`docs/board/measurements/2026-10-05-usb-cycle1/`): the 228
  per-keystroke lines were removed from ten logs (README note); the git history still holds them.
- Proof: `input-live-protocol` `test_reject_v1_frames_and_text_in_the_visible_state`, app-host
  `proof_line` tests, metricsd `test_reject_a_snapshot_line_per_increment`; the lanes' markers are
  unchanged.

### Changed - 2026-10-08 (docs: status sweep — finished tasks and RFCs marked Done and listed)

- **Tasks**: the status board's Done list gained the 26 ledgers that were Done but missing from
  it (Blocks 1–3 and the OTA/security/IPC work since 2026-08-25, incl. 0066, 0067, 0067B, 0074,
  0253B, 0328); the per-group `Done / Total` counters were recounted from the ledger headers;
  the order file marks Done ledgers ✅ (its legend) and closes the Block 3 rows for 0066, 0067
  and 0067B.
- **RFCs**: nine finished RFCs whose header still said Draft or In Progress are Done on the
  evidence of their own phase lists and their tasks (0076, 0077, 0078, 0080, 0081, 0091, 0092,
  0099, and 0094 after its board cycle); "Implemented" became "Done" (0023, 0069, 0085, 0088,
  0090, 0093, 0096, 0097); the RFC index and the status board's RFC Done list (51 added) follow.
  RFCs with open phases keep their status (0033, 0062, 0066, 0068, 0070, 0071–0073, 0082, 0084,
  0086, 0089, 0098, 0106, 0107).

### Added - 2026-10-07 (TASK-0067 + 0067B: the clipboard — one authority, the shell search, the keyboard's cards; RFC-0094, ADR-0070)

- **clipboardd** — the ONE clipboard authority (replaces the placeholder service and the
  host-only `userspace/clipboard`, ADR-0008 superseded): a newest-first text history in fixed
  storage (16 items, dedupe-to-top, `seq` never reused, writer sid + origin device per item for
  the later sync), writes held by the route (`nexus.permission.CLIPBOARD`), reads gated by the
  kernel sender id against the owners windowd pushes — the focused window pastes, the shell
  and the keyboard also browse and copy back; markers carry numbers, never contents. Wire
  `nexus_wire::clipboardd` (`'C','B'` v1); topology id 33, a system-volume bundle (the volume
  cap 16 → 24 with a test instead of a silent cut), policy, supervision, init's pre-mint
  helper (four duplicated blocks folded into one).
- **windowd**: the focus truth (`OP_FOCUS`: focused / desktop / IME owners) on the frame
  pass, deduped with an owed retry; presses, hover and wheel inside the shell's panel glass —
  which the scene already drew above app windows — and anywhere during a shell modal now reach
  the shell (`shell_band`), so the Control Center and the search work above open windows.
- **The shell search** (top-bar magnifier, desktop profile): one field in the greeter's style
  with round Apps / Files (inert for now) / Clipboard buttons, a shell modal (ESC or an
  outside press closes); Apps lists the registry's matches, Clipboard shows the history as
  cards — a press copies the item back; one keystroke re-asks both services.
- **The keyboard's clipboard** (`ime-ui`): a toolbar above the keys (emoji, clipboard, voice,
  settings, more — clipboard live, the rest dimmed) while nothing composes; the clipboard swaps
  the keys for cards of the newest six items, a press reads the full text and inserts it
  through imed's new `OP_INSERT` (RFC-0075 amendment; long text in commit-sized pieces).
- **DSL**: `.autofocus(true)` (the field takes the keyboard while no field holds it, inside the
  topmost modal); grid cells that `.grow(1)` fill their track (layout grid code moved to
  `grid.rs`); `svc.clipboard.{list,read,write,restore,clear}`, `svc.ime.insert`.
- **Prefill**: the selftest-client's clipboard probe leaves six example texts in the history,
  so both surfaces show cards on every boot.
- **Fixed**: `svc.updates` sat on the glyph atlas's child slot (19) and was never granted
  (`execd: FAIL app route grant svc=updates`) — moved to 22; the collision test now covers
  every fixed app-child slot.
- **Fixed (kernel bound)**: a waitset held at most 32 members and init added its respawn timer
  last with the error ignored — the 33rd service pushed the timer out, so a crashed service was
  never restarted (smp1: pinched). The bound is 64, mirrored in `nexus_abi::WAITSET_MEMBERS_MAX`
  and held equal by `check-ipc-bounds.sh`; init adds the timer first and names every refused
  member; a host test checks the service set against the bound.
- **Text editing with the keyboard** (board round 1 — "Ctrl+C puts nothing in the clipboard"):
  arrows, Home/End, Delete, Shift-selection and Ctrl+A/C/X/V in every DSL text field. The
  keymap resolves them (Ctrl shortcuts by the layout's letter, other Ctrl combinations refused),
  inputd forwards them, imed passes them to the focused field (RFC-0075 amendment: actions
  4..=16; a running composition commits first; copy/cut refused in a password field), and the
  DSL runtime keeps a caret and a selection on the new `nexus-textedit` engine (TASK-0095's
  keyboard core) — typing replaces the selection, app-host paints caret and highlight. Copy/cut
  write the selection to clipboardd over the app's own route, paste reads the newest item; a
  selection over the item bound is stored cut short and a cut keeps it. The copying app fires
  the new host trigger `ClipboardChanged`, so the open search shows the copy at once.
- **Fixed (DSL runtime)**: the emitter's dependency walk skipped list operations — a site that
  read a list only through `len(...)` / `take(...)` / `skip(...)` never re-emitted when only that
  list changed (the search's clipboard panel after a copy; the launcher pager and the keyboard's
  cards read lists the same way). `emit/deps.rs` covers list operations and record literals.
- **Fixed (focus)**: an `.autofocus(true)` field keeps the keyboard when a control beside it is
  pressed; before, the press cleared the focus and autofocus restored it one present later, and a
  key typed in between was lost.
- **Fixed (board round 1)**: the search's Apps filter ignored the query (app-host's
  `bundlemgr.enumerate` now filters by id and label); a clipboard filter that matches nothing
  says so instead of "empty".
- **Privacy**: clipboardd's `write ok` line carries the seq only (no item length); app-host's
  `text copy ok` / `text paste ok` fire once per process.
- Proof: clipboardd contract (10 tests incl. six `test_reject_*`), wire + imed tests, the
  search and keyboard conformance suites (incl. the injector's targets and the lane's copy step
  at the layout), the shell-host typing test, goldens `shell_search_buttons_{light,dark}`, the
  layout grid rule, the editing core (`nexus-textedit`, runtime `text_editing` /
  `autofocus_hold` / `list_op_deps`, keymaps contract, inputd); QEMU: `SELFTEST: clipboard gate
  ok` + `SELFTEST: ime insert ok` in every lane, the `usb-visible` clipboard phase — type, Ctrl+A,
  Ctrl+C, Ctrl+V, press the copied card (`apphost: text copy ok`, `apphost: text paste ok`,
  `SELFTEST: ui v7 clipboard ok`, chain group `clipboard`; budget 780 s); board rung
  `board-visual: clipboard` confirmed on the second board cycle (2026-10-08, build dev-caf749a2).

### Added - 2026-10-06 (TASK-0066: window tiling — the desktop default model; ADR-0069)

- **windowd WM**: `zones.rs` (halves, quarters, Fill, Return, arrangements; frames as a pure
  function of mode, work area and margin) + `runtime/tiling.rs` — drag release at an edge/corner
  tiles (top edge FILLS; the fullscreen gesture is retired), a tiled window dragged off its tile
  Returns to its pre-tile frame under the pointer, ONE verb `CONTROL_WIN_ZONE` carries zones,
  Return and arrangements (Left&Right, Top&Bottom, Quarters over the z-order), reflow on a
  work-area change, deny by named reason. `snap.rs` deleted; the legacy "split" mode is the
  left-half tile. Feed bits 2..=5 carry the zone (RFC-0086 amendment). Markers `windowd: wm
  tile/return/arrange/chord/tile deny`, `SELFTEST: ui v7 tile ok`.
- **Keyboard chords** (inputd → windowd): Super+Ctrl + ←/→ halves, ↑/F Fill, ↓/R Return, +Shift
  ←/→ top quarters, +Alt ←/→ bottom quarters — recognized by inputd on the press, carried as a
  one-shot `VisibleState.wm_chord` fact (RFC-0053 amendment), applied by windowd to the focused
  window; the chord's key never reaches imed or an app.
- **window-kit**: `WinAppMenu` (the app-chip dropdown: two `WinTileGlyph` rows — move & resize,
  fill & arrange — without text headers, Vollbild, the inert "Auf anderes Gerät bewegen",
  Minimieren, Schließen) is mounted by `WinAppWindow` for EVERY window-kit app (labels as props);
  the per-app menu panels in settings and the file manager are gone.
- **Drag preview** (board cycle 1 feedback): while a title bar is dragged, windowd pushes the
  candidate zone to the desktop surface (`OP_SURFACE_TILE_PREVIEW` = 29, one push per change);
  app-host exposes it as `device.tilePreview`; the desktop shell's `TilePreview` overlay paints
  the zone as a translucent pane. windowd draws nothing. Corners: a release within 64 px of both
  edges is the quarter (the 4-px edge was never hit at 1080p).
- **Settings → Personalisierung → Fenster**: `ui.tile.edges`, `ui.tile.margin` (0/8/16),
  `ui.tile.chords` — settingsd keys windowd applies live.
- **Fixed (ADR-0065 amendment)**: app-host reconciled the animation driver inside the layout
  arena generation; a running fade's keyframe track and the driver's list could be recycled
  under it — the user page fault in `AnimationDriver::tick_emit` seen on the board (TASK-0074
  cycle 3) and reproduced on the `usb-visible` lane (toast timeout → alert). `anim_sync` now
  runs after the generation closes.
- Proof: windowd `tests/tile_zones.rs`, inputd `tests/tiling_chords.rs`, kit menu goldens
  light/dark, settings menu conformance (every tile → `window.control` zone verb), the global
  menu in settings AND stash (`window_menu_global.rs`), the shell's preview pane per zone,
  lane-target SSOT tests; the `usb-visible` injector launches the settings app and tiles it with
  chords (`wm-tile` chain group).

### Added - 2026-10-06 (TASK-0074: modal semantics in the DSL runtime — ADR-0068; the shell's first modal)

- **`.overlay(modal|transient)` + `.dismissAfter(ms)` + `on Dismiss`** (no IR bump): the runtime
  derives a bounded overlay stack from the emitted scene (`View::overlays()`, max 4 modals),
  confines hit-testing, hover and text focus to the topmost modal in the ONE hit-test, and fires
  the layer's `on Dismiss` for ESC (`dismiss_top`), a backdrop tap and a transient's timeout —
  never hiding a layer itself. Lint NX0413 refuses a kinded overlay without `on Dismiss`.
- **app-host**: mirrors the modal depth to windowd on the 0↔n edge (`apphost: modal open
  (depth=…)`), names every dismissal (`apphost: modal dismiss (reason=escape|backdrop|timeout)`),
  merges the transient's lifetime into its one one-shot timer; ESC = `dismiss_top`.
- **windowd**: ONE verb `CONTROL_WIN_MODAL` (own-window gated) — while set, press/hover/wheel
  on the owner's other windows are refused (`modal_gate`, pure + host-tested); `windowd: win
  modal on/off (id=…)`, `SELFTEST: ui v10 dialog ok` / `live modal ok`. Nothing drawn.
- **imed/windowd**: `FIELD_KIND_NONE` — windowd relays WINDOW focus to imed; imed delivers
  Escape to a surface without a text field and nothing else (one key path).
- **window-kit** gains the design handoff's overlay elements as DSL compositions: `WinAlert`,
  `WinModal` (slots body/footer), `WinToast` (left edge, 4 s). The compiler now pulls only the
  library components an app references (transitive closure) — a kit can grow without every
  consumer declaring every kit event.
- **desktop-shell**: the Control Center's power button opens the shutdown alert; ESC/Cancel
  close it; Confirm answers with the honest system toast ("no power service yet"). Live proof
  on the `usb-visible` lane (injector: pill → power → background press → ESC) and the operator
  rung `board-visual: modal` on the board.
- Goldens `kit_{alert,modal,toast}_{light,dark}`; conformance `overlays.rs`,
  `shell_power_alert.rs` (also the injector targets' SSOT); windowd `tests/modal_routing.rs`.
- **Harness**: the `usb-visible` injector logs in (greeter Submit from app-host's handler
  dump), positions the relative mouse closed-loop on app-host's tap trace (QEMU merges HID
  reports while a one-hart TCG guest polls slowly), and the launcher's early stop waits for
  `QEMU_LADDER_ALSO_WAIT` (the live-modal rung); `ci-os-usb-visible` budget 240 → 360 s. windowd
  routes imed's Escape to the window-focus holder when no text field is focused.
- **One project loader** (`nexus_dsl_core::load_project`): the build, `nx-dsl build/run <app>`
  and the bootstrap-shell host tests share it (the tests' own walker is gone).

### Added - 2026-10-05 (TASK-0328 U3: USB on the board — the host node and the on-board hub through socd, the DWC3 in host mode; RFC-0106 amended)

- **socd drives a node's supply lines** (RFC-0106 amendment): the GPIO block is a provider kind
  (`spacemit,k1-gpio`, granted like the syscons), and a node binding `hub-gpios` / `vbus-gpios` /
  `vbus-delay-ms` (the stock on-board-hub shape) gets its pads on the GPIO function, each line
  made an output and driven through the bank's masked set/clear registers (never another
  writer's lines — the loader and the kernel pulse the LED on the same bank), read back, and
  the start-up delay spent on socd's new declared one-shot (`Settle`, never a spin). A node may
  also name whole glue words (`nexus,glue-words = <&provider offset value>`, written after the
  clocks, read back). Refused before any bus access: a bank or line off the block, a delay over
  1 s, a settle without a pause, glue words from a provider without cells (`test_reject_*`;
  nexus-soc 29 tests, the stock board writing nothing, a cold board every line in order).
- **The board tree**: the USB host's glue word (`0xd4282bc8 = 0x0b008000` as measured), the USB
  2.0 PHY node, the hub node `/usb-hub` (GPIO 97 VBUS, 123, 124; 200 ms) and its pad group.
- **xhcid on the board**: reads its tree slot and has socd bring the host node and the hub up
  before it maps the controller (a refusal leaves the window untouched); puts the DWC3 around
  the xHCI in host mode (`dwc3.rs`: PRTCAPDIR, the PHY suspend bits the stock tree disables by
  quirk — exactly the measured words, read back; a window that is no DWC3 refused); compares
  the USB 2.0 PHY's tuning words with the stock system's twelve (`phy.rs`, nothing written — the
  first cycle's measurement decides whether a PHY step exists). init grants the host node and
  the PHY window from the tree (`init: usb host from tree (…)`).
- **The board ladder** (`board-headless`): the glue, the DWC3, the PHY line, the xHCI as measured
  (1.10, two ports, 64-byte contexts, one scratchpad, line 125), the high-speed hub with TT, the
  desk's keyboard and receiver with their boot interfaces, hidrawd's two devices;
  `board-visible` adds inputd's own `inputd: live pointer route on` / `… keyboard route on` (a
  real event reached its live routes) and the operator's `board-visual: typed` — Block 2's gate.
  (A selftest-client probe that polled windowd's visible state for the same was retired in board
  cycle 16: the topology declares no selftest-client → windowd route, so it observed nothing.) Proven on QEMU (`xhcid: soc glue not needed`); the board cycle is next.
- **xhcid's stack is a budget**: its state (~22 KiB, no heap) is measured by a test against
  `stack_pages`; 8 pages overflowed once the glue's frames grew (a user page fault below the
  stack, found by the `usb` lane) — 16 now hold two copies of the state and every frame.
- **The SuperSpeed PHY is brought up, not measured** (board cycles 4–9: the xHCI's reset never
  completed with the PHY block reading zeros — held in PCIe port A's global reset, APMU `0x3cc`
  bit 8, the one APMU reset whose bit SET asserts; found by reading the vendor PHY/reset drivers
  as a reference against the stock dumps). The K1 table knows that reset's polarity and PCIe
  port A's application clocks/resets; the combo PHY node names the reset and its two real glue
  words (the hold-PHY-reset bit cleared, the lane select), the four guessed words go; xhcid runs
  the PHY's USB-mode PLL sequence (`ss_phy.rs`: test word, timer, 24 MHz reference, init-done,
  the lock polled ≤ 500 ms on its one-shot, calibration measured; `xhcid: ss phy pll ready (…)`)
  and sets the USB 2.0 PHY's words in the vendor init's order (the PLL divider first, the lock
  waited for; the dump's remaining words compared, never written). The glue summary names
  every node socd did not bring up. Host tests: nexus-soc 30, xhcid's PHY modules 7
  (`test_reject_*`: a PLL that never locks, a word that does not read back). **Board cycle 10:
  USB works** — the PHY released, its PLL locked in 5 ms (calibrated), `controller ok`, the
  hub, the keyboard and the receiver enumerated, the operator moved the mouse and typed
  (`docs/board/measurements/2026-10-05-usb-cycle1/`, cycles 1–10 with their gates).
- **Planning: Block 3 (Sub-80 remainder) fenced** (2026-10-06, no code): each task ships exactly
  its ledger's DoD, findings are noted not built, proof = QEMU lanes with one board smoke as
  the block's gate, no services beyond clipboardd/screencapd; stale items fixed at P0 (0074's
  IR version, 0067/0068 service ids, 0068 builds the readback primitive — none exists today);
  after the block one measurement package decides the M/G/S order (`tasks/IMPLEMENTATION-ORDER.md`).
- **Planning: the SMP lane recut to the end state** (2026-10-06, no code): not `MAX_CPUS` 4 → 8
  but n harts from the FDT with boot-sized per-hart state, a 64-bit `CpuSet` ABI as the one
  ceiling, the cluster topology exported, the HSM retry bug named, the lock decomposition in a
  measured order; no distributed kernel — the distribution seam is pinched's job backend and an
  ADR; the first parallel consumer (the band-parallel CPU present) rides on the display track.
  The order among M, G and S is decided after Block 3 (`tasks/IMPLEMENTATION-ORDER.md`,
  `tasks/TASK-0330-*`).
- **Block 2's gate passed** (2026-10-06, board cycle 20 of 20): `[PASS] board-visible` — 46 rungs,
  the operator's `desktop` / `typed` / `pointer` acks, no FAIL marker — and `[PASS] board-headless`
  (38 rungs). TASK-0328 and TASK-0253B are Done; RFC-0099 Phase 3 ✅; the hardware fast track
  moves to Block 3 (`0074 → 0066 → 0067 → 0067B → 0068`).
- **`just deadcode` scans the tree now** (2026-10-06): `tools/deadcode-scan.sh` ran `rg` without a
  path, so with a non-terminal stdin ripgrep read stdin instead of the tree — the gate was inert
  in CI and hung for good under a never-closing stdin (a `test-all` run from a harness). Both
  invocations take `.` and exclude the vendored `tools/qemu-src/`; the scan is clean.
- **A USB 3 root port that trains before the run phase is left alone** (board cycle 18): the
  ports' USB revisions are read at `start` (the capability is static), not first in `run` — a
  SuperSpeed hub whose link came up early had been enumerated as a USB 2 device and STALLed the
  hub-descriptor request; the leave-alone is said once per link; modelled.
- **The enumeration markers lead with the device** (`xhcid: device enumerated (vid= pid= class=
  speed= slot= route=)`, `xhcid: hid boot interface (vid= pid= role= if= ep= mps= interval=
  slot=)`): the slot and route depend on the order the hub's ports answer in (cycle 10
  enumerated the receiver first and the exact rungs failed a green boot), so the board ladder's
  rungs now stop before them. The QEMU lane's literals follow the same shape.
- **xhcid's one-second counters** (RFC-0099 Phase 3, `xhcid: irq hz= events hz= reports hz=
  per_irq_max= dry= dropped= refused=`): printed under traffic; `dry` counts drains in which an
  interrupt pipe's every queued TRB had completed — the device went unpolled until the requeue.
  Cycle 10 measured ≤ 325 reports/s at hidrawd against the stock capture's ~1000/s for the same
  mouse with nothing dropping between hidrawd and windowd; the counters say where the reports go
  (modelled: one report per drain, a dry ring of four).
- **Cycle 11 measured the loss**: `xhcid: irq hz=162 events hz=401 reports hz=401 per_irq_max=4
  dry=44` under movement — the driver wakes every ~6 ms with events pending and the four queued
  TRBs run dry 44 times a second (reports lost at the device; nothing between xhcid and windowd
  drops). Cycle 12: eight TRBs per pipe (RFC-0099 §Bounded resources; xhcid's `stack_pages`
  16 → 24, the budget test now encodes the rule), `IMODI = 0`, and the drain's own cost in the
  line (`drain_us avg= max=`) — the interrupt rate against the report rate decides whether the
  moderation or the kernel's wake path sets the interval.
- **The pointer is the display controller's layer on the board** (TASK-0251 P2a step 3c, pulled
  into the USB lane: "no parallel implementations, no dead paths"). Measured on the stock system
  (`docs/board/measurements/2026-10-05-cursor-layer/`: DRM plane-1 ARGB8888 64×64 pitch 256 =
  RDMA channel 2 → composer layer 6, blend mode 5, alpha factor 10; a move is the layer's
  rectangle). `nexus_gfx::backend::dc`: `cursor_layer_on` / `cursor_move` / `cursor_layer_off` /
  `cursor_rect` (the sprite's hotspot at the pointer, clipped to the mode, cropped at the left/top
  edge) / `lay_cursor` (a sprite into the 64×64 block) — goldens against the measured words.
  gpud's controller path: a 16 KiB block for the controller (`dc/cursor.rs`), `OP_UPLOAD_CURSOR`
  arms the layer and answers `CURSOR_REPLY_HW` (`gpud: dc cursor layer ok (…readback N/N)`),
  `OP_MOVE_CURSOR` writes the rectangle and config-ready (no present), a shape select re-lays
  the block; the path's software pointer is deleted — a `BlendCursor` in a present is refused
  (`gpud: dc refused BlendCursor`, forbidden on the board). The board ladder requires the layer
  and `windowd: hw cursor on`; the operator acks `board-visual: pointer` (the arrow follows at
  once). Board cycle 12: the two word groups the stock dump holds beyond the desktop channel's
  set are channel state (they took only once the channel ran) — not written any more; the
  arming latches like the proven plane switch; a `BlendCursor` is skipped and counted, never
  fails the present; a pointer census after the arming (`gpud: dc census pointer+…`) is the
  witness when the eye sees nothing. inputd's rate line carries the relative travel per second
  (`travel dx= dy= rel=`, aggregates only). Cycle 13: the channel's composer row (`+0x04`,
  the vendor header's `compsr_y_offset`, read as a name) written per move; the layer armed and
  running — and under the desktop: first light had put the desktop on the loader's composer
  layer 0, and a lower index composites above. **The desktop now runs on the stock kernel's
  layer 7** (`0x4d18 = 0x3`, blend mode 1, `0x4d34 = 0x00ff0037`; the goldens follow), layer 0
  switched off at the bring-up, the pointer on layer 6 above it. USB in the same cycle: ~1 kHz
  reaches xhcid (`irq hz=915 reports hz=953 dry=1`), inputd's travel shows the device's whole
  counts (~1.8 per report) — the pointer's speed is now a scaling question, not a loss.

### Added - 2026-10-05 (TASK-0328 U2 / TASK-0253B: USB HID input — xhcid serves the HID boot class, hidrawd is one loop over its sources; the `usb-visible` lane)

- **The desktop driven over USB alone** (RFC-0099 Phase 2): the new `usb-visible` lane (`just
  ci-os-usb-visible`, in `test-all`) runs the visible desktop without a single virtio input device;
  the injector's QMP input reaches QEMU's USB keyboard and mouse behind a hub, xhcid pushes their
  boot reports to hidrawd, and the input chain runs to the click and the key (`SELFTEST: ui v2
  input ok`, `inputd: live keyboard route on`) — chain contract incl. `input-live` 15/15, pixel
  proof ok.
- **xhcid serves the HID boot class** (RFC-0099 §5, amended): a server endpoint in its one
  waitset and `@ready` at once (`xhcid: serving (class=hid-boot)` — a DisplayReady server on every
  lane, controller or not). A client SUBSCRIBEs once, moving its push channel's SEND half; policyd
  must grant the kernel-attributed sender `usb.hid` (hidrawd alone). The pure class server
  (`hid_class.rs`, 10 tests over the real core): attaches, detaches and the answer owed in order
  (a full channel retried after 4 ms), reports fire-and-forget per drain, a new subscriber told
  every interface attached so far, device names never reused while the client could hold them.
- **hidrawd is one loop over its sources** (TASK-0253B): `HidSource` — the virtio-input devices
  (opened once; their lines on a declared notify endpoint) and the USB HID interfaces xhcid serves
  — on one waitset, into one batch path to inputd. No timer remains (the device-less lane's 20 Hz
  re-probe is gone); the old loop's names are retired. `HidrawdService` is the one table of every
  device's boot parser; a detach releases what the device held (nothing stays pressed); frames are
  taken from xhcid's identity only, a refused frame counted whole, a refused report never half-
  parsed (9 host tests incl. the `test_reject_*`).
- **`nexus_wire::usb`**: the class-client wire (golden bytes, reject matrices, a checked report-list
  iterator and an allocation-free builder). **`userspace/hid`**: `parse_report_into` (a reused
  buffer, a refusal leaves it untouched) and `release_all_into`.
- **init**: push channels are declared wait pairs (`UsbHidRecv/UsbHidSend`, the pairs carry their
  queue depth); xhcid's server pair is minted; hidrawd's arm provisions its declared legs.
- **Findings recorded** (TASK-0253B): inputd accepts HID batches from any sender holding its
  request endpoint; the QMP injector's greeter step never runs (marker drift); its relative-mouse
  dead reckoning is unverified.

### Added - 2026-10-05 (TASK-0328 U1: xhcid — the USB host controller service, reactive, on QEMU; nexus-usb; the `usb` lane)

- **`xhcid` drives an xHCI controller by its interrupt alone** (RFC-0099 Phase 1): one waitset
  (the controller's line, a one-shot for the bounded waits), the event ring drained per
  interrupt, four interrupt TRBs queued per HID endpoint and requeued per report — an idle bus
  costs not one register access (a host test counts them). It brings the controller up,
  enumerates through hubs (one port reset and addressing at a time; hub-port resets re-read every
  10 ms because the board's hub reports changes only every 256 ms), configures HID boot
  interfaces (SET_PROTOCOL, best-effort SET_IDLE with halted-EP0 recovery), keeps a detached
  device's memory until Disable Slot completes. The core is pure and host-tested against
  `xhcid-model` (a behavioural xHCI, a hub and HID devices in non-coherent DMA memory that refuses
  what hardware refuses: an unpublished DCBAA entry, a wrong TT field or interval exponent, a data
  stage at the wrong EP0 max packet, a full event ring); 14 tests incl. the board's measured
  devices with TT, 14 of 16 mutants killed — two real bugs found on the way (a port queued twice
  that only the attach debounce hid; a short configuration parsed with stale buffer bytes).
- **`nexus-usb`**: the USB protocol vocabulary — descriptors bounded before use, setup packets,
  the hub class, route strings; 19 tests with the desk's devices and QEMU's hub as goldens.
- **`nexus-driverkit::DmaShared`** (rings and contexts maintained per entry) and **`dma-model`**
  (the non-coherent DRAM model extracted from the SDHCI model — one copy for every driver model).
- **init**: QEMU's PCI xHCI becomes `device.mmio.usb` for xhcid (bus mastering after the grant;
  policy: xhcid the only holder, test-pinned); declared wait endpoints (timers and the interrupt
  notify endpoint) pinned from the spec for every service — blkd's bespoke mint deleted; the
  device grants split out of the orchestrator (`bootstrap/device_planes.rs`). The board's tree
  node stays ungranted until U3 brings its clocks and power up through socd (a read of a gated
  block can stall the bus): the board says `usb plane none`.
- **The `usb` lane** (`just ci-os-usb`, in `test-all`): `qemu-xhci`, a full-speed hub, a boot
  keyboard and mouse; the ladder pins the values the lane measured (xHCI 1.00, the hub on root
  port 5 — `qemu-xhci` numbers its USB 3 ports first —, QEMU's 10-byte hub descriptor, which the
  first run refused and nexus-usb now takes). Every other full-ladder lane requires the honest
  `usb plane none`; a `xhcid: FAIL` line fails any lane.

### Added - 2026-10-04 (TASK-0328 U0: the USB host contract, measured — RFC-0099; the HID boot parsers take the desk's real reports)

- **Measured before designing** (`docs/board/measurements/2026-10-04-usb-boot-protocol/`, read-only
  on the stock system): the HID endpoints (1 ms; EP0 max packet 32 on the mouse's receiver), the
  on-board hub (5 ports, TT think time 32 FS bit times, 350 ms power-good, single/multi TT), the
  report descriptors, and over usbfs what the devices send in the **boot protocol** our stack will
  use: the mouse sends **4-byte** reports (wheel in byte 3, thumb buttons on bits 3–4) at ~1000/s,
  STALLs SET_IDLE, and its first frame after the switch is still in the report format (9 bytes);
  the keyboard sends 8 bytes and drops keys past six. What the operator typed is not archived.
- **RFC-0099 (Draft, Phase 0 ✅)**: `xhcid` is the one owner of a USB host controller, class
  services are its IPC clients (ADR-0039 amended: USB as a bus service); a reactive driver — one
  waitset (IRQ, clients, a one-shot timer), the event ring drained per interrupt, interrupt-IN TRBs
  pre-queued so the controller schedules the bus and the CPU sleeps, interrupt moderation bounding
  the rate; a shared DMA region with explicit publish/observe for rings and contexts on the
  non-coherent board; enumeration through hubs with the transaction-translator fields; the HID v1
  class contract and its markers. TASK-0328 at end state, TASK-0253B seeded.
- **The HID boot parsers take the measured reports** (`userspace/hid`): mouse reports of 3..=8
  bytes with the wheel and eight buttons (side/extra), a longer frame refused (the stale
  report-format frame); the keyboard's reserved byte ignored, the error usages hold the keys. The
  old parser (exactly three bytes, bits 3–7 rejected) would have refused every report of the desk's
  mouse. 5 new contract tests with the measured reports as goldens, 7 mutations each killed.

### Changed - 2026-10-04 (the boot LED behind a deprecated flag; the flash plan dodges the vehicle's gzip sniff)

- **The kernel reaches its runtime 21.7 s sooner on the board.** The LED milestone ladder — the
  no-UART desk's wait signal, ~22 s of busy waits per boot — is a deprecated diagnostic behind
  `/chosen/nexus,boot-led-ladder` (`nexus_fdt::Chosen::boot_led_ladder()`, golden-tested); the
  eMMC boot trace observes every boot instead. By default the LED is lit while the boot comes up
  and dark once the runtime starts (lit for good = stopped early; a panic still flickers it).
  Measured: milestone 11 at 1 716 ms (was 23 412), `[PASS] board-visible`
  (`docs/board/measurements/2026-10-04-boot-led-flag/`).
- **The flash plan avoids the vendor vehicle's gzip sniff.** The vehicle takes any download
  whose byte 2 is 8 (a gzip header's deflate method; it never checks the magic) for gzip and
  refuses it — a data-partition chunk starting `44 e4 08 00` failed `unzip gzip data fail`.
  `nx image flash-plan` starts no region on such a sector (a chunk boundary moves back, the
  backup GPT's region grows back, a sniffed sector 0 is refused); host tests incl. a
  `test_reject_*`, proven on the desk board.
- **The USB topology measurement** gains the operator's keyboard and mouse (both full speed,
  boot protocol, one hub deep behind the on-board multi-TT hub) and loses the device strings.

### Changed - 2026-10-04 (TASK-0251 P2a step 3a: the picture at 1080p — an anti-aliased painter, line icons as strokes, the damage grid at the layout, a Lanczos wallpaper bake, the `visible-2d` lane)

- **Measured first** (`docs/board/measurements/2026-10-04-picture-1080p/`): the operator's notes
  after step 2 against the 1:1 capture of QEMU's 2D scanout at 1920x1080 — the CPU executor the
  board's controller shows — and the GL path's capture.
- **The damage grid covers the layout.** windowd's tile grid was still the 1280x800 one
  (20×13 tiles): rows past 832 never counted as dirty and the base pass never painted them. It
  now derives from `nexus_display_proto::LAYOUT_MAX` (30×17 at 1080p) with a compile-time
  proof (the compositor module is OS-only — its unit tests never ran, a finding of its own).
- **Every shape edge anti-aliased** (`nexus-scene-raster` `shapes.rs`): rounded rects and the
  glass reset (corner coverage from the signed distance; straight edges on whole pixels stay
  hard), rings, ellipses, polygons (four sub-scanlines with exact span overlap).
- **Line icons are strokes** (`ShapeKind::Stroke`): the import keeps the icon set's polylines
  and its stroke width; the painter strokes them with round caps and joins as the anti-aliased
  union of capsules. The old import cut every segment into a loose quad that the one-sample fill
  turned into stair steps with gaps — the "chopped" icons the operator saw.
- **The inset highlight follows the shape** — the top-facing edge band of the element's own
  outline: an arc on a round button instead of the bar that overhung it.
- **The wallpaper bake resamples with Lanczos-3** (widened when it shrinks): the box filter fell
  back to nearest-neighbour above 1:1 (the 1536-wide source is upscaled 1.25× for 1080p).
- **The pixel proof sees an unpainted band** (≥ 64 consecutive rows one flat colour —
  calibrated: 181 on the old 2D capture, 0 on every GL capture) and a new `visible-2d` lane
  (`just ci-os-visible-2d`, in `test-all`) judges the CPU path's picture at 1080p.
- **Proof.** Host tests (painter, icons, goldens regenerated and reviewed side by side,
  systemui's bake checksum measured twice), `visible-2d`, `visible` (GL pixel statistics
  unchanged but for the edges), `just check`, `just test-all`; the board: `[PASS]
  board-visible`, the operator: "icons and circles look good now". **Open, noted for their
  topics** (TASK-0251 P2a step 3): the settled greeter still covers the wallpaper's bottom with
  a flat band (a second 1280x800-era size in the desktop-surface path, or a bar built for the
  smaller mode), the other hard-coded 1280x800 sizes, tearing at the splash and the reveal (no
  flip at vertical blank), the long black before the splash (the kernel's LED pulses).

### Changed - 2026-10-04 (TASK-0251 P2a step 2: windowd's desktop on the display controller, proven on the board — one request loop over two displays, one CPU executor, the splash held until the reveal)

- **One request loop, two displays.** gpud's request loop (`service.rs`) keeps the wire — every
  decode, the command validation, the damage, the chain trace (G1–G4), the present statistics,
  the reveal latch, every answer — and drives ONE display behind `backend::display::Display`:
  the virtio GPU on QEMU (`backend/virtio_display.rs`, the 2D scanout or the virgl GL scanout;
  its hardware cursor, its GL cursor, its frame-clock phases moved there unchanged) or the
  board's display controller (`backend/dc/`). The controller's own loop with its named refusal
  is gone.
- **One CPU executor.** `backend/cpu_frame.rs` executes a present's commands on every display
  that composites on the CPU — the 2D scanout, the virgl path's per-command fallbacks (its GPU
  passes are tried first), the controller — together with the state they read: windowd's
  fragment uniforms and the software cursor (sprite, hotspot, shape cache; host-tested,
  `test_reject_*` for sizes and slots).
- **The desktop path on the controller.** windowd's framebuffer is ONE contiguous block for the
  controller (the whole shared layout); a present runs through the CPU executor and its damage
  is cleaned out of the caches (`nexus_gfx::backend::dc::damage_spans`: one run for a full-width
  damage, one per row otherwise, clipped to the plane; `test_reject_a_damage_outside_the_plane`).
  The boot splash lives in a plane of its own and holds the glass until the first present after
  windowd's reveal (RFC-0093 §5, `splash_hold`, host-tested): that present cleans the whole
  display plane and switches the controller to it (`nexus_gfx::backend::dc::flip`: address,
  stride, latch), reads the words back and records whether the controller cleared config-ready
  (`gpud: dc reveal flip ok (…)`); a switch that does not read back keeps the splash and acks no
  reveal. The cursor is windowd's software sprite (`CURSOR_REPLY_SW`). The first present's cost
  on the board's harts prints once (`gpud: dc first present (…)`).
- **Deleted:** the save-under cursor gpud never armed (`cursor_take_ownership`,
  `cursor_saveunder`, the before/after-present hooks), the unused fallback overlay cursor,
  `present_committed` (the loop validates, the display executes), the model's
  `set_plane_address` (→ `flip`) — all retired names now. `backend/present.rs` fell under the
  module-size limit; `service.rs` shrank 1018 → 692 lines.
- **The contiguous block is made at bring-up**, right after the splash: one run of the whole
  layout (99.5 MB at 1080p) is found most surely before the fleet takes memory; the grant hands
  it to windowd at its first request (RFC-0093 §5 amended).
- **Proof.** QEMU: the 2D scanout at the board's mode (`smp1` at 1920x1080 — the executor the
  controller runs) before and after, `visible` (virgl; the pixel statistics equal every run since
  2026-09-30), `just check`, `just test-all` EXIT=0. **The board, first cycle:** `[PASS]
  board-visible: 24 rungs, 1 operator marker(s)` — `gpud: framebuffer granted (1920x1080)`,
  `gpud: dc first present (exec_us=14044 clean_us=824 …)`, `gpud: dc reveal flip ok
  (bus=0x8fd2000 stride=7680 readback 3/3 …)`, `windowd: desktop revealed (seq=4)`, the greeter
  on the monitor (`board-visual: desktop`); the hypotheses and gates were written before the
  cycle (`docs/board/measurements/2026-10-04-desktop-path/`). What the operator saw beyond the
  gate — a long black before the splash, chopped vector graphics, soft text — is the next step's
  input: the 2D scanout captured at 1:1 shows the CPU layer composite without the GPU path's
  rounded mask and content scaling, and the monitor scales the 1080p signal to its 2560x1440.

### Changed - 2026-10-03 (TASK-0251 P2a step 1: first light on the board — gpud's splash through the display controller and the HDMI encoder; one register bus; pads)

- **One register bus.** `nexus_abi::MmioWindow` is the one mapped, bounds-checked register
  window (a block inside its page is a `window` at the tree's offset);
  `nexus_driverkit::{Mmio, MmioSet}` put `nexus_hal::Bus` on top. The six per-driver volatile
  copies are gone (sdhci, virtio-blk, socd, virtio-input, nexus-net-os, the harness's probe
  bus); sdhci and socd forbid `unsafe` now; `MmioBus` is a retired name.
- **The display plane.** init finds the tree's display controller and HDMI encoder and grants
  both windows to gpud as `device.mmio.display` (policy: gpud), or names `init: display plane
  none (…)`. gpud got its declared legs: a reply inbox and the route to socd.
- **First light, proven on the board.** On a granted display plane gpud has socd bring both
  nodes up, checks the controller's version, programs the encoder from its measured sequence
  (`nexus_gfx::backend::dc::encoder`, goldens against the 2026-09-29 dump; an unmeasured pixel
  clock is refused) and waits for its PLL, makes the framebuffer as ONE contiguous block for the
  controller, draws the boot splash into the display plane, cleans it out of the caches,
  programs the pipeline and reports `gpud: dc scanout ok (…)` only once the scan shows — the
  monitor showed the splash (`board-visual: splash`, `[PASS] board-headless` with 20 rungs;
  `docs/board/measurements/2026-10-03-first-light/`). windowd's framebuffer request is refused
  by name until the desktop path lands (step 2).
- **The cycle that failed, and the gates it produced.** The first cycle scanned nothing: the
  model wrote the boot loader's composer layer word (RDMA3) while feeding RDMA1 — the word is now
  computed from the channel, and a host test rejects a layer reading an idle channel. The gates
  for the second cycle came from measurements: the encoder's pads (socd's new pad step, the
  stock system's live words as the target — the encoder then saw the hot-plug), the scan by
  either witness (the post-processing line counter does not count on this path; the raw vsync
  does), every written controller word read back (it found the boot loader's background word
  outside its 12-bit field; the model no longer writes it), the vendor boot loader's console in
  every flash session (`fastboot oem log`).
- **Pads in the SoC glue** (TASK-0245B P3): `pinctrl-0` → every pin of every group, placed by
  the K1 pad map measured against the stock system (`gpio-ranges` + live pad words); the fields
  the stock words confirm are set, drive strength stays as found until measured. The tree's
  status-LED pad was wrong (pinctrl-single's pin index 96, not GPIO 96) and is corrected.
- **A measurement corrected.** D0 read the controller's `dma-ranges` as "bus = CPU −
  0x8000_0000"; the stock tree says bank 0 is identical on the controller's bus and bank 1 sits
  at bus 0x8000_0000 (the record, the ledgers and the bring-up skill carry the dated correction).
- Gates: `SELFTEST: soc glue display ok`, `gpud: dc encoder ok (hpd=1`, `gpud: dc scanout ok (`
  are `board-headless` rungs; `board-visual: splash` the operator's ack; the policy manifest
  names the new class (`test_reject_a_second_holder_of_the_display`).

### Changed - 2026-09-30 (TASK-0245B P3 display half: power domain 7 and hmclk's rate from the tree; socd shows every register it touched)

- **Power domain 7 comes up through the SoC glue.** Its protocol was read from the stock
  system's own tree (the power controller in the pinned vendor archive's boot partition) and
  checked against the live APMU words (`docs/board/measurements/2026-09-30-power-domains/`):
  hardware-sequenced, control `0x3f4` (mode bit 4, request bit 0), status `0x0f0` bit 15.
  `nexus-soc` carries it as a table entry; the executor checks the status first (a domain
  already on is left alone), else sets the mode with the request low, raises the request and
  polls the status with a bound — a domain that never reports on is `Fault::DomainStuck` with
  the status word. The GPU and VPU domains are software-sequenced and stay refused.
- **A node's demanded rate is met exactly or refused.** The planner reads the standard
  `assigned-clocks` / `assigned-clock-rates`, picks the parent and divider that make the rate
  exactly (`PlanError::RateUnreachable` otherwise) and sets it after the gates; a clock
  already there takes no frequency change.
- **The display node names what the pipeline uses.** `hmclk` + `hdmi_reset` + domain 7, as
  the stock tree does — the five DSI clocks and three DSI resets left the tree and the tables;
  both display nodes demand `hmclk` at 491.52 MHz (the rate measured running). Golden
  regenerated.
- **socd's marker is the instrument.** `ok (domains= resets= clocks= rates= writes=)` or
  `FAIL (step= reg=<window>+0x… val=0x…)` (RFC-0106), then every register the bring-up touched
  with its word before and after — one board cycle decides the domain's sequence, the status
  word, the rate and the unnamed bits of `0x1b8` (TASK-0251 P2).
- **Proven on the board the same day** (one cycle, build dev-42cf): the selftest client asks
  socd for every display node the tree names; the words show our chain finds domain 7 off,
  `0x3f4 0x0>0x11`, `0x0f0 0x8>0x8008` (bit 15 alone), `0x1b8 0x1040304>0x1040321` (reset's
  136.5 MHz to 491.52 MHz, the stock word exactly), the encoder after it `writes=0`, then
  `SELFTEST: soc glue display ok` — a new rung of `board-headless`, red on the previous trace,
  `[PASS]` here (`docs/board/measurements/2026-09-30-power-domains/`).
- The bring-up skill gained the recipe (the stock tree from the pinned archive, no board
  cycle).

### Changed - 2026-09-30 (TASK-0251 P1, TASK-0250 P1/P2: the display mode and the framebuffer are gpud's; the board display controller's host half)

- **gpud is the display-mode authority (RFC-0098 C7).** It reads the lane's request
  (`/chosen/nexus,display-mode`) from its own read-only tree slot, takes the device's
  capability and applies the one policy (`resolve_display_mode_sourced`), naming the candidate
  it took (`gpud: display mode WxH (request|device|maximum)`). The kernel's relay of the request
  (syscall 50) and its `nexus_abi` wrapper are deleted — the kernel holds no display policy.
- **gpud owns the framebuffer.** It makes the shared resource at the first grant FOR its device
  and grants mode + a clone in ONE answer (`OP_FRAMEBUFFER_REQUEST` → `FramebufferGrant`,
  RFC-0093 §5 v3). windowd asks once before its compositor exists, builds at the granted mode,
  and attaches without a cap (an attach carrying one is refused); windowd allocates no
  framebuffer any more, and the dead cap-moving legacy handoff is deleted. A stack without gpud
  is named — `windowd: display none (…)` — and runs display-less at the layout maximum (the
  board until its display controller's driver).
- **inputd asks windowd once** for the space windowd hit-tests in (`OP_GET_DISPLAY_SPACE`, a
  new declared reply inbox `slots::inputd::REPLY` — windowd's shared response endpoint has
  several readers); no retry, no default.
- Gates: the relay's names in `check-retired-names.sh`; `check-display-ssot.sh` rule 7 (windowd
  allocates no VMO); `qemu-test.sh` REQUIRES the chain (`gpud: display mode … (request)`, `gpud:
  framebuffer granted`, `windowd: display mode from gpud`, `inputd: display space from
  windowd`) with the lane's mode in every display lane.
- **The board display controller's host half** (`nexus_gfx::backend::dc`): a bounded EDID 1.4 +
  CEA-861 parser and `pick_mode` (the largest progressive mode within the SoC's maximum at the
  monitor's aspect — the reference monitor gives 1920x1080@60 from its own detailed timing, never
  a stretched mode), the controller's register map as measured on 2026-09-29, and the
  bring-up/plane/flush model over a register writer whose 1080p60 sequence reproduces the live
  dump's words exactly (`tests/dc_goldens.rs`). The scanout-policy arm for the controller moves
  to TASK-0251 P2, where its consumer lands (an unconstructed variant would break the warning
  gate).

### Changed - 2026-09-30 (M-L: the display layout at the board's mode, 1920x1080, from ONE source)

- **`nexus_display_proto::layout`** is the one home of the shared framebuffer resource's layout:
  `LAYOUT_MAX = (1920, 1080)` (the SoC's HDMI maximum, measured 2026-09-29) and every plane row,
  byte offset, atlas extent and stride derived from it. windowd (`atlas`, `compositor`,
  `resource_pool`, `client_surface`, `smoke`, `server`), gpud (`service`, `transport`,
  `virgl_composite`, `virgl_vector`, `virgl3d`, `raster`) and systemui (the shells' first frame,
  the baked wallpaper) read these constants; their twelve local twins and the "MUST match"
  comments between the crates are gone. The blur half of `virgl3d.rs` is its own module
  (`virgl3d_blur.rs`, module-size ratchet).
- QEMU lanes keep 1280x800 as their visible mode (clamped against the maximum); the new
  **`visible-fhd` lane** (`just ci-os-visible-fhd`, in `test-all`) runs the same proof at
  1920x1080 on virgl — greeter and desktop surface at full HD, pixel proof complete. The
  harness's ready/mode literals follow `QEMU_GPU_XRES/YRES`.
- The `visible` manifest profile now extends `headless` (its ladder IS the headless ladder plus
  the display-truth gates), so `verify-uart` judges the `visible` and `visible-fhd` transcripts
  for surprise and forbidden markers — before, `visible` was skipped in the harness and its
  transcript never met the manifest.
- Measured: the shared VMO grows from 49 MB to 100 MB (`vmo_bytes` 59 → 111 MB after boot; 157 MB
  free at 320 MB, 358 MB free at the lane's 512 MB); present latency unchanged at 1280x800 and
  22–25 µs at 1920x1080. Follow-ups: a wallpaper asset at or above 1920x1080 (the 1536x1024 source
  is upscaled), the launcher's layout at full HD.

### Fixed - 2026-09-29 (TASK-0327B P4 H0d: the kernel console tears across harts)

- **On the four-hart board, console lines from two harts interleaved byte by byte** — init's
  `init: up <svc>` ladder and `stage: platform` came out woven into a user-fault dump another
  hart printed (`0i0n0i0t0:0 0u0p0 …`), unreadable to every grep the proof lanes are, and the
  board lane's first "real red" (`stage: platform` missing) was this. The kernel's
  trap/fault/panic printers are lock-free by design; QEMU's serialised emulation hid the
  tearing. Each hart now GATHERS its console line and sends it at `\n` as one unit — ring and
  UART bytes, in order — through a gate held only while pure console bytes go out, so nothing
  waits for a hart doing anything else and no kernel lock can couple with the console (a
  first cut with a waiting line owner did couple, measured on QEMU and replaced). Same-hart
  re-entry writes through; a gate held past 30 ms is abandoned and taken over; the panic path
  flushes its hart's partial line first (`hal/console_line.rs`; pure `console_line.rs`,
  host-tested).
- **`[PASS] board-headless` on the desk board** (image dev-755d5e41): 17 rungs, manifest clean,
  8 tracked reds tolerated — no entropy source (7) and, whole for the first time, no RTC driver
  (`SELFTEST: walltime rtc FAIL`, `rtc@d4010000` `spacemit,k1-rtc`), both in
  `config/fail-marker-allow-board.txt` with their references.
- The selftest-client's board ladder (H0b) fired on QEMU's `smp1` lane: "neither knob in
  `/chosen`" is a valid proof boot there (RFC-0098 C2), not a board. The machine decides now —
  the tree's root `compatible` (`riscv-virtio` = QEMU virt, anything else that reads = board).
- init's responder names a control frame it cannot decode and a control channel the kernel
  refuses (`init: ctrl frame unknown svc=… len=… head=…`, `init: ctrl recv err svc=… err=…`)
  instead of skipping silently — the witnesses that ruled IPC loss out.

### Added - 2026-09-29 (TASK-0327B P4 H0: the board cycle as one command; the board's proof lane finds its first real red)

- **`scripts/board-test.sh` + `just board-test PROFILE=board-headless|board-visible`:** the desk
  board judged the way a QEMU lane is judged — the manifest's surprise/forbidden check
  (`verify-uart --profile=board-*`), the FAIL gate (`config/fail-marker-allow.txt` plus the
  board's own tracked reds in `config/fail-marker-allow-board.txt`), and a REQUIRED ladder kept
  in the harness, judged by presence as `qemu-test.sh` does. The live path builds the image,
  flashes the plan, prompts the operator with the LED ladder as the wait signal, waits for the
  stock system on adb and pulls the boot trace; `--log=` judges an archived capture without a
  board. Never green by timeout: no loader banner is a FAIL, a missing rung names itself, an
  operator-acked marker (`board-visual: desktop|typed`, `scripts/board-ack.sh`) is asked for.
  `just board-lane` runs in `test-all` only under `NEXUS_BOARD=1`. Profiles `board-headless`
  (extends `smp`) and `board-visible`, vocabulary `markers/board.toml`.
- **The selftest-client on a board:** a tree that names neither `nexus,boot-profile` nor
  `nexus,boot-mode` resolves to `Profile::Board` — every phase but OTA, Net and Remote; the two
  device-capability probes report `skipped (no device granted)` instead of `FAIL` when init
  granted no device.
- **The loader's disk verdict carries its evidence:** `nxboot: disk sdhci mode=<m> bus=<w>` after
  the card opens, and a structural reject reads `verify FAIL (slot=<s> nxbd-<why> head=<16 hex>
  reread=<same|differs>)` — instrumented for the loop after the stock kernel
  (`docs/board/measurements/2026-09-29-emmc-after-linux/`, not reproduced in two cycles).
- **Found by the lane (H0d):** the board's `stage: platform` rung was missing — the console
  tearing fixed above (`docs/board/measurements/2026-09-29-platform-stage/`).
- `tasks/IMPLEMENTATION-ORDER.md` re-sorted (user priority 2026-09-29): a visible picture on the
  board's HDMI and USB keyboard/mouse (Block 1 B1.7 D0–D5, Block 2 U0–U3) before Block 3; rule 6
  is the end-state UX quality gate, phrased generically.

### Fixed - 2026-09-28 (TASK-0260B P3: the board kernel's silent stop — one timer arming path; the IRQ bound and device windows from the tree)

- **The kernel stopped ~16–20 ms after init's spawn on the board, in silence, whatever the
  configuration.** With the console ring written back per byte, six cycles narrowed it to a
  pending supervisor timer (`sip=0x20`) whose trap stormed the hart: the tick was armed through
  `stimecmp` (the tree lists Sstc) but re-armed in the trap handler and the bring-up park through
  `sbi::set_timer`, and the board's firmware does not fold `set_timer` onto `stimecmp` — the
  compare stayed in the past. QEMU's bundled firmware folds it, which hid the mix. The handler
  and the park now arm through the one path, `hal::platform::arm_timer_ticks`. First result: the
  board boots init — `init: ready`, `policyd: ready`, `abi-profile: ready`, the device-tree and
  console-ring grants.
- `hal::plic::MAX_IRQ` was the literal 95 (QEMU virt's source count) and rejected the board's
  storage host (source 101 of 159) at `device_cap_create` — init-lite died on it. The bound is
  the tree's `plic_ndev()`; the per-source tables are sized to the PLIC's ceiling (1023).
- init refused a device block whose registers start inside a page (`base % PAGE != 0`), so socd
  never received the APMU syscon (0xd4282800). A device window is now the pages the registers
  occupy; socd applies the in-page offset it reads from the same tree node.
- The kernel fences the TLB after a PTE change (`vm_ops::fence_asid`: `sfence.vma x0, asid`
  after `map_runs` and `set_leaf_flags`): RISC-V lets the walker cache a miss, and blkd's first
  store into a DMA table it had just mapped page-faulted on the board — QEMU never caches a
  miss and had hidden the missing fence.
- init declares an absent device plane instead of dying on it (`init: net|rng|gpu plane none (no
  device in the tree)`): the board has no virtio-net, virtio-rng or virtio-gpu, and init-lite had
  been fatal on the first of them after the whole fleet was up.
- `KINIT: milestone k at N ms (uart stalls=S)` stamps every LED milestone with the boot's own
  clock; the console's wait for the UART transmitter is bounded (2 ms) and counted, never a
  place for the kernel to hang.

### Added - 2026-09-28 (TASK-0260B P3: the boot LED ladder — the kernel's earliest milestones on the board's user LED)

- The board's reset scrubs DRAM and its first OS-trace boots kept no OS text, so the kernel's
  earliest phase had no witness without a serial adapter. The user LED (`sys-led`, GPIO bank 3
  line 0, measured on the stock system with its pad's mux register and value) is now named in
  the board tree (`/chosen/nexus,boot-led`, `nexus,boot-led-pad`), which gains the GPIO block;
  the K1 table learns the block's two APBC gates (mainline v6.16 `ccu-k1`).
- nxboot brings the block up through the SoC glue, muxes the pad, sets the direction and pulses
  the LED twice — the loader is alive, the channel works (`nxboot: boot led ok (gpio=… bank=3
  line=0)` / `boot led none (<why>)`).
- The kernel pulses the LED at eleven milestones (`hal/boot_led.rs`; a long pulse counts
  five, a short one counts one): the platform from the tree, the high half, `kmain`, the trap
  runtime, the secondary harts gated, the selftests, a child task's user-mode round trip,
  init's address space, its segments copied, init spawned, the runtime. A panic flickers the
  LED until reset (`boot_led::fatal` from the panic handler). Busy waits on `time`, ~25 s on
  the board, a no-op on QEMU (its tree names no LED). How to read it: `docs/board/bpi-f3.md`.
- The kernel reviewed against the board rather than QEMU, and four literals that meant
  "10 MHz" replaced by the tree's timebase (`hal::platform::ns_to_ticks`/`ticks_to_ns`): the
  SMP bring-up wait budget (`budget_ns / 100` gave the board 208 ms of a 500 ms budget) and
  its poll, the TLB shootdown ack budget, the BKL contention threshold, the console's
  timestamps. Every wait on the board had run at 42 % of its budget.
- The tree decides the harts: `nexus-fdt` `Cpus::harts()` skips a cpu node with
  `status = "disabled"` (fixture `tests/goldens/cpus-disabled.dts`), the kernel keeps the
  tree's hart mask (`hal::platform::hart_enabled`) and never starts a disabled hart
  (`KINIT: hart{n} disabled by the tree — not started`). A single-hart boot is a tree edit.
- The LED's GPIO block is a kernel device window like the console's (`hal::boot_led::window()`
  mapped by `mm::kernel_layout`): the boot table's gigabyte leaves had covered it by accident,
  so the first pulse after the switch to the runtime table faulted — every board kernel had
  "died" at its next milestone, wherever that milestone stood.
- `nexus-fdt`: `Chosen::boot_led()` and `boot_led_pad()`, golden-tested for both trees.
- Proof: the board's LED ladder read by a person and the trace read back by `just board-log`
  (`docs/board/measurements/2026-09-28-dram-retention/`, 2026-09-28/29): every milestone group, the
  ring rescued and, since the ring is written back per byte, cut at the kernel's last byte.

### Added - 2026-09-28 (TASK-0327B P3, RFC-0107 Phase 3: a boot's console ring rescued from RAM by the next loader)

- The ring is written back on a real cache: every completed cache block, every line end and the
  header go to memory with Zicbom `cbo.flush` (`hal/console_ring.rs`, the block size from the
  tree). Measured on the board with the LED window mapped: two complete rescued rings (`lost=0`)
  cut at the same byte while the LED showed the kernel further on — a reset drops dirty lines,
  so a rescue had read the kernel's last eviction, not its last line.
- The first eMMC boot with the OS trace kept the loader's six lines and no OS text: the kernel
  started and nothing reached the block owner's writer. The stock system's kernel forbids RAM
  reads, so the only reader that runs before the next kernel is the loader — the rescue is the
  DRAM measurement.
- The kernel stamps its console ring with the boot's trace sequence number
  (`/chosen/nexus,trace`; `nexus-console-ring` header offset 24). Before nxboot loads its image
  over the kernel window, it scans the window's page starts for the previous boot's ring
  (`find`), opens that boot's slot and appends what the ring holds past the OS text already
  kept (`OsTrace::rescue`, flag `OS_RESCUED`): `nxboot: rescue ok (seq=<n> bytes=<b> lost=<l>)`,
  or `rescue none (first boot | no ring of seq=<n> in ram | slot of seq=<n> not its record)`.
  The reset lane requires both rescues; `nx image trace --json` shows `os_rescued` and
  `just board-log` says so.
- `nx image flash-plan` records the trace partition and `board-flash.sh --verify` reads it as
  zero: every boot writes it, and a verify after a boot wrongly failed `nxdisk1`.
- Proof, host: `nexus-console-ring` 6 tests (`find_ring`/`find`, `Reader::from`, a lapped ring's gap, another boot's, an unstamped and a missing ring); `storage` trace 11 (the rescue of the tail the owner never wrote, a flagged gap, no previous boot on the first); `nx` image_flash_cli 3 (the plan's trace entry) + image_trace_cli 4; nxboot cross-build and `build-os-workspace` with 0 warnings.
- Proof, mutations: 7 host mutations each killed — `find` ignoring the stamp, accepting seq 0 (found survivable, a test added), scanning every byte, `Reader::from` at 0, a rescue that does not mark, `previous()` naming the wrong slot.
- Proof, QEMU: `ci-os-reset`: boot 2 `nxboot: rescue ok (seq=1 bytes=643 lost=0)`, boot 3 `rescue ok (seq=2 bytes=245 lost=0)`, the OS contract byte-equal with the rescued tails (116 828 bytes of 3 boots); `ci-os-smp1`: `rescue none (first boot)`. `just test-all`: EXIT=0 in 54 min — 12 QEMU runs, every loader and OS trace contract green, 21 boots, 929 531 bytes of kernel console text byte-equal to the UART, 9 rescues across the reset and OTA lanes (the reset lane's 643 and 245 bytes the same as in the single run; ota-fallback's two early-dead trial kernels rescued whole, 5944 bytes each, and their text byte-equal too); 3617 host tests; 0 errors..
- Proof, board: three flash cycles on the desk board, each read back exact — with `--verify` reading the trace partition as zero after boots (the fix proven) — and read with `just board-log` without a serial adapter: the first cycle's loader could not tell a scrubbed DRAM from an early-dead kernel (`no ring of seq=N in ram`), the second reported `no ring in ram` for stamped and unstamped rings alike, and the third, with the loader's own probe page, `dram probe lost` on every reset — the board's reset path scrubs DRAM (`docs/board/measurements/2026-09-28-dram-retention/`). Every board boot's loader ran to the verified jump; none kept OS text.

### Added - 2026-09-28 (TASK-0327B P2, RFC-0107 Phase 2: the kernel console in the boot trace)

- The kernel keeps every byte it sends to the console in a fixed static ring of whole pages
  (`hal/console_ring.rs`; the layout in the new `nexus-console-ring` lib): the one hook every
  console path passes records the byte and emits it under one lock, so the ring holds what the
  UART receives, in its order, bytes before the console is known included. No heap, no syscall:
  the kernel exposes the pages read-only to init (slot 3, `INIT_CONSOLE_RING_SLOT`), like the
  tree; init pins them to the block owner alone (`NamedSlot::ConsoleRing`, a `test_reject_*`
  holds it the one reader). ADR-0040 amended.
- The block owner keeps the OS region of this boot's trace slot (`storage::trace::OsTrace`,
  `blkd/src/trace_os.rs`): paced by a periodic kernel timer on its declared notify pair
  (RFC-0093 §7), appending text first and the header last, never taking a slot over — the slot
  the loader handed over in `/chosen/nexus,trace` must already be that boot's record at the
  place the ring rule gives its number. The `trace` partition has no selector: no client can name
  it. `blkd: trace os ok (slot=<n> seq=<m>)` on the first write.
- `nx image trace --seq <n>` and `--os`; every lane's trace contract now also compares each
  boot's OS text with the UART log byte for byte (`tools/trace_os_contract.py`); a boot that
  stopped before the block owner ran keeps none, allowed for every boot but the run's last,
  whose text must reach `stage: platform`.
- Proof, host: `nexus-console-ring` 4 tests (every byte once across the wrap; bytes lost before a read counted; a prefix overwritten during the copy dropped; another ring's header refused); `storage` trace 10 (the loader's 6, the OS writer's 4: sectors + a reopen, other boots' slots and a stray record, text past the region and text the ring lost, a torn append); `nexus-service-topology` 12 (blkd the one ring reader); `nx` image_trace_cli 4 (`--seq`, `--os`). Kernel cross-build and `build-os-workspace` with 0 warnings.
- Proof, mutations: 8 host mutations each killed — the reader's lost count, its during-copy skip, its version check; the writer's LBA check, its seq/slot check, its overflow flag, its region bound; a second ring reader. The harness OS contract against the smp1 lane's disk and log: PASS; a flipped byte → refused at byte 100 with both texts; an emptied OS region → "keeps no OS text"; a region cut before `stage: platform` → refused.
- Proof, QEMU: `ci-os-smp1`: `init: console ring grant ok svc=blkd`, `blkd: trace os ok (slot=0 seq=1)`, `[PASS] trace contract (os): 64485 bytes … byte-equal to the UART` (through `stage: platform` to the UI selftests). `just test-all`: EXIT=0 in 52 min — 12 QEMU runs, every loader AND OS trace contract green, 21 boots kept, 912 240 bytes of kernel console text byte-equal to the UART (the reset lane's 3 boots, ota-fallback's 4 with its two trial boots that stop before the block owner and keep none); 3614 host tests; 0 errors..

### Added - 2026-09-27 (TASK-0260B P0–P2: nxboot is the board's FIT payload; the first boot from the eMMC reaches the verified kernel jump)

- The FIT the SPL loads from `uboot`: `config/board/bpi-f3/nexus.its`, built by
  `scripts/build-fit.sh` and always put into the board image by `just board-image`.
  - It has the vendor FIT's measured shape: nxboot is the `os = "U-Boot"` standalone payload at
    `0x0020_0000` that OpenSBI jumps to; our tree sits in the one configuration, which carries
    the board's name `k1-x_deb1` and is the default.
  - OpenSBI stays in its own partition.
- The payload covers nxboot's whole footprint, `.bss` and stack included (416 KiB). The SPL puts
  the tree right after the payload's bytes and grows it in place (U-Boot v2022.10), and OpenSBI
  grows it again (v1.3). An unpadded payload would have the tree inside nxboot's `.bss`, zeroed
  by nxboot's first instructions: a silent reset before any console or trace.
- The build checks the FIT's shape and that the payload covers the footprint; it records no
  build time, and two builds give the same bytes.
- nxboot's first line: `nxboot: platform=<root compatible> tree=0x<a1> size=<bytes>`, as soon as
  it has a console. It says which tree reached `a1` and where it lies (on the board: where the
  SPL put it). It is registered in the proof manifest, required in every profile, and the first
  line of every boot trace. RFC-0098 C8 is amended: the slot is on `nxboot: jump`.
- ADR-0066 is amended: our FIT is nxboot + our tree, and the payload covers the footprint.
- **P2 — the first boot from the eMMC** (`docs/board/measurements/2026-09-27-first-emmc-boot/`),
  read with `just board-log` and no serial adapter:
  - Attempt A kept no boot, with USB silent throughout. The SPL hands **our** tree to the pinned
    OpenSBI, and our CLINT did not name the harts it serves. OpenSBI v1.3's timer then serves no
    hart and stops silently before the next stage ("timer init failed", `sbi_hart_hang`).
  - The CLINT now names every hart's MSIP (3) and MTIP (7). The UART also carries
    `spacemit,pxa-uart`, the name the firmware's console matches.
  - Attempt B: the board boots its eMMC through the vendor SPL and OpenSBI into nxboot. nxboot
    finds the eMMC, verifies slot A and jumps to the kernel at `0x400000`. The tree reached
    `a1` at `0x268000`, right after the padded payload, as predicted.
- The board golden (`nexus-fdt` `tests/goldens/bpi-f3.dtb`) is regenerated.
  - A host test holds what the firmware reads from the board tree; both mutations are killed.
  - `just board-goldens` (new, in `just check`) keeps each board tree's golden byte-equal to
    its `board.dts`; it had never been checked.
  - `dtc` moves to the core dependencies (`install-deps`, doctor, CI).
- Proof:
  - `just check` and `ci-os-smp1` green;
  - `just test-all` EXIT=0 on the FIT and the platform line (12 QEMU runs, every trace
    contract green);
  - two FIT builds byte-identical;
  - five build mutations refused;
  - the board boot above.

### Added - 2026-09-27 (TASK-0327B P0/P1, RFC-0107: the boot trace — the loader's console kept on the boot disk)

- No USB-UART adapter is at the desk, and the board's first boots are the ones that stop early.
  So the console text of each boot is kept on the boot disk and read back afterwards (RFC-0107,
  seeded at P0; TASK-0327B recut).
- The layout gains a `trace` partition: `NEXUS-TRACE-v1`, 8 MiB, after `data`, eight 1 MiB
  slots, one per boot.
- `storage::trace` is the one codec. A header counts only in its own slot, and only with its
  magic, version, CRC and in-bounds lengths. The next boot takes the highest valid seq + 1,
  round the ring. Taking a slot over clears the old header first; after that, text is written
  first and the header last.
- nxboot captures every byte it prints and keeps it in its slot. It writes when the disk is
  found, before the jump and on every terminal failure, and says which slot it took:
  `nxboot: trace slot=<n> seq=<m>`. It hands the slot to the OS in `/chosen/nexus,trace`
  (RFC-0098 C2). A trace it cannot write never stops a boot.
- `nx image trace` reads a disk image or a dump of the partition:
  - the latest boot, `--all`, `--since <seq>`, `--loader`;
  - `--out` for the bytes exactly, `--json` for each boot's seq, slot, lengths and flags.
- `just board-log` (`scripts/board-log.sh`) reads the board's trace over adb from its stock
  system. It finds the partition by its GPT name and checks its size, then pulls it binary-safe.
  The latest boot lands in `build/logs/board--<ts>/uart.log`.
- Every QEMU lane checks the trace contract. The run's boots on the disk — from its first
  `nxboot: trace … seq=N` on — must hold exactly the UART's `nxboot:` lines
  (`trace-loader.txt` in the log directory). A direct-kernel boot skips it and says so.
- Proof, host:
  - `storage` trace: 6 tests; two use a fault-injecting disk (a torn takeover shows no mixed
    record; a milestone torn in its text keeps the last complete one).
  - `nx` `image_trace_cli`: 4 tests.
  - 10 mutations each fail their test.
  - The harness contract, run standalone against a lane's log: PASS; FAIL on a missing jump line
    and on a missing trace line; PASS on a kept disk from seq 2, where the plain `--all`
    comparison FAILs; SKIP for a direct kernel.
- Proof, QEMU: `just test-all` EXIT=0 — 12 QEMU runs, each `[PASS] trace contract`, 21 boots
  kept (the reset lane's 3 boots in one run, ota-fallback's 4 with the fallback decision); the
  sdhci lane wrote its trace through the SDHCI core in PIO.
- Proof, board: `just board-log` reaches the stock system and lists our nine partitions by name.
  The disk flashed at TASK-0260 P2 predates the partition, so it exits 4 and names the fix.
  Against a stand-in `adb` serving a lane's disk: `uart.log` and `trace-all.log` byte-equal to
  the disk's boots; exit 5 on a zeroed trace, exit 3 without a stock system.

### Added - 2026-09-26 (TASK-0260 P2: our disk on the board's eMMC — written raw, read back exactly)

- The vendor's U-Boot source changed P1's head. The eMMC boots from its boot0 hardware partition,
  with the boot-ROM header at 0 and the SPL at `0x200`. The SPL loads `opensbi` and `uboot` by
  name. The layout's head is therefore `opensbi` + `uboot` (partitions 1–2), and sector 0 holds
  the protective MBR alone. `nx image build --target bpi-f3` writes boot0 beside the disk
  (`<image>.boot0`): the eMMC header, checked as the boot ROM checks it and required to be the
  eMMC's, and the SPL at the offset the header names. The profile gains `[boot0]`.
- `nx image flash-plan`: a board image becomes raw regions with digests — the user area in
  chunks of one download, the backup GPT in the last 33 sectors, boot0 on hardware partition 1.
  Deterministic.
- `scripts/board-flash.sh --plan DIR` declares each region in the vehicle as a raw partition
  (`oem env:set fastboot_raw_partition_*`, 64-bit block addresses; the vehicle's JSON regions
  compute offsets in 32 bits), checks its size and writes it. `--verify DIR` reads every region
  back from the stock system over adb. The vendor boot-vehicle write is gone.
- `just board-image` (`scripts/board-image.sh`) builds the disk, boot0 and the plan from the last
  OS build.
- The measurement gains the vendor-source facts, the fastboot probes and the first write with
  its read-back (`docs/board/measurements/2026-09-26-boot-medium/`).
- Proof: on the desk board, with the user's go, the plan was written (the user area 256 + 117
  MiB, the backup GPT, boot0) and read back from the stock system; every region's SHA-256
  matches. The stock kernel reads our nine partitions without a GPT warning. Host: `nx` 119 tests
  pass (`image_flash_cli` 3 new, `image_board_cli` on the eMMC model), and six mutations each
  fail their test. `just check` green; `build-os-workspace` 0 warnings; `just test-all` green
  (EXIT=0, 12 QEMU lanes on the nine-partition layout; `blkd: gpt ok (parts=7)` in all 19 boots
  that reach init).

### Changed - 2026-09-26 (TASK-0260 P1: every image is a complete GPT disk; a board's image is its disk)

- `storage::gpt::write_gpt` writes a complete GPT for the disk it writes: the protective MBR in
  sector 0, the primary header and entries, the backup entries and header in the last sectors,
  and distinct unique partition GUIDs. It refuses partitions outside the usable range,
  overlapping or badly named. `parse_gpt` refuses a header that is not the primary and
  partitions outside the usable range.
- `storage::layout` starts with the board's boot-ROM head as GPT partitions 1–4 (`fsbl`, `env`,
  `opensbi`, `uboot` at 128 KiB, 384 KiB, 1 MiB, 2 MiB, typed `NEXUS-FW-v1`). Our volumes move
  from 1 MiB to 4 MiB. On QEMU the head stays zero.
- `nx image build --target qemu|bpi-f3`: QEMU's image at 384 MiB or `--disk-bytes` (the launcher
  passes `QEMU_BLK_IMG_BYTES` instead of growing the file afterwards). A board's image comes
  from `config/board/<board>/image.toml`: exactly the disk's size (sparse), the boot-ROM header
  in sector 0 checked like the boot ROM checks it, the pinned SPL and OpenSBI, `--fit` for
  `uboot`.
- `blkd` serves its volumes by layout name AND type (`blkd::parts`); the head has no selector.
  The marker stays `blkd: gpt ok (parts=7)`.
- Proof: host tests (`storage`; `blkd` `tests/parts.rs` 3 new; `nx` 116 with 4 new, three old
  tests reading the layout instead of fixed offsets); six mutations each fail their test.
  `sgdisk -v` finds no problem in the QEMU image or the board image; the board image's sector 0
  matches the stock medium's in bytes 0–79. `just check` green; `build-os-workspace` 0
  warnings; `just test-all` green (EXIT=0, 12 QEMU lanes). `blkd: gpt ok (parts=7)` appears in
  all 19 boots that reach init; smp1 shows 430 and the SDHCI lane 429 ok lines, as before.

### Docs - 2026-09-26 (TASK-0260 P0: the boot medium measured)

- `docs/board/measurements/2026-09-26-boot-medium/`: the stock microSD read over adb (nothing
  written). Its sector 0 carries the boot-ROM header in bytes 0–79 and a protective MBR in the
  same sector. Its GPT holds the head as partitions 1–4 (`fsbl`, `env`, `opensbi`, `uboot` at
  128 KiB, 384 KiB, 1 MiB, 2 MiB), every one typed basic data, with the backup at the disk's
  end. The eMMC is empty (30 535 680 sectors).
- The vendor flash vehicle's evidence: its `flash gpt` builds a GPT from JSON (`gpt write`),
  upstream's raw path is absent, and raw writes and read-back exist beside it. U-Boot's GPT
  driver sees no GPT without a protective MBR (upstream `part_test_efi`).
- TASK-0260 recut to the end state. Every image carries a protective MBR, the head is GPT
  partitions 1–4, the GPT is built for its device, the flash path writes our bytes, and `swap`
  is not reserved. RFC-0089 §2 is amended and its 2026-08-25 "GPT-only" amendment withdrawn;
  RFC-0098 C6 and ADR-0066 are amended.

### Added - 2026-09-26 (TASK-0246B P2: the loader's board path)

- The board tree marks what each SD host may carry, as the stock system's live tree does
  (measured over adb, `docs/board/measurements/2026-09-24-emmc-sdhci/live-tree-sdh.txt`): the
  microSD slot `no-mmc` + `no-sdio`, the SDIO WiFi host `no-mmc` + `no-sd`, the eMMC host
  `no-sd` + `no-sdio` + `mmc-hs400-1_8v` + `mmc-hs400-enhanced-strobe`. The golden `bpi-f3.dtb`
  is rebuilt from it.
- A K1 host marked `no-mmc` is no disk kind (`storage::boot_disk::Kind::of_node`): no stage
  records, resolves or grants it. On the board the eMMC host is the only SD candidate.
- `nexus-soc` owns the two node operations: `bring_up` (plan, then execute; an empty plan is
  `NotNeeded`) and `clock_rate` (a named clock's rate, read back). `socd` answers with them; its
  own clock-rate walk is deleted.
- nxboot's `disk::node`: the tree's SD hosts that may hold the boot disk, lowest address first,
  and a host's configuration once its glue is up and its `io` clock read. It runs for the one
  candidate the loader is about to open, over the provider windows at their physical
  addresses. A glue fault skips the disk by name, with the register and the value it read.
- RFC-0106 records the loader clause; RFC-0098 C5 defines "may hold an eMMC".
- Proof: host tests (`nexus-soc` 16 with 4 new, nxboot `loader_flow` 19 with 7 new, `storage`
  with the `no-mmc` refusal, socd's contract 7 unchanged); five mutations each fail their test;
  `just check` green; `build-os-workspace` 0 warnings; `just test-all` green (EXIT=0, 12 QEMU
  lanes). QEMU behaves as before: 21 loader boots (20 virtio, 1 SD host), no skip, `blkd:
  backend ok` in all 19 boots that reach init, smp1 430 and the SDHCI lane 429 ok lines as
  before. The board proves the path in TASK-0246 P6 / TASK-0260B.

### Added - 2026-09-26 (TASK-0246 P5: the SDHCI lane in `test-all`)

- `just ci-os-sdhci` (`[profile.sdhci]`, extends smp1) boots QEMU with `sdhci-pci` (spec 3.00, the
  8-bit capability) + `emmc` holding the system image and no virtio disk. The loader reads the
  boot disk by PIO, init grants the recorded function with bus mastering, `blkd` serves it by
  ADMA2 on an 8-bit bus at HS52, and the whole ladder runs over it. It is part of `test-all`.
- The launcher grows the freshly built image past 2 GiB (`QEMU_BLK_IMG_BYTES`, sparse,
  grow-only): QEMU's `emmc` addresses bytes at or below 2 GiB, the core drives sector-addressed
  cards only.
- The block plane's backend markers are one list per profile (`BLK_BACKEND_MARKERS` in
  `scripts/qemu-test.sh`).
- `make doctor` (`scripts/check-deps.sh`) checks that QEMU has the `sdhci-pci` and `emmc` device
  models, which `test-all` now needs; a QEMU without them is reported as the cause instead of
  failing the lane with missing markers. Like smp1, the lane runs in `test-all`, not in CI.
- Measured: QEMU's `emmc` runs the 8-bit bus (the TASK-0246 P0 YELLOW is GREEN).
- Proof: `just check` green; `ci-os-sdhci` green three times (twice alone, once in
  `test-all`). The key lines carry identical text in all three runs. Two runs match to the line;
  the third differs only in line positions from `nxfsd: mounted home` on, asynchronous output
  that smp1 shows too. Each run shows 429 ok lines and the same two allowlisted dsoftbus FAIL
  lines. `just test-all` green (EXIT=0, 12 QEMU lanes). `blkd: backend ok` appears in all 19
  boots that reach init (18 virtio-blk, 1 sdhci-pci `mode=hs52 bus=8`). nxboot skips no
  candidate in its 21 boots. `make doctor` fails a QEMU without `emmc` with exactly that line.

### Added - 2026-09-25 (TASK-0246B P1: nxboot reads the boot disk through the SDHCI core too)

- The SDHCI core writes by PIO (`Card::write_pio`), for the loader: the A/B trial writes the BSB
  before it loads. A PIO transfer the controller ends early is now a named short transfer; it
  used to wait for a block that never comes (a latent bug the new tests found). The behavioural
  machine drives PIO writes and lets time pass under a pending interrupt, so a driver waiting
  for the wrong bit meets its deadline instead of hanging a test.
- nxboot finds the boot disk by one rule: candidates in a fixed order (virtio block transports,
  SD hosts in the tree that may hold an eMMC, SD hosts behind each ECAM host — planned with the
  planner init runs), the first that opens and carries a valid BSB wins, every skipped one is
  named. It reads and writes that disk through `nxboot::disk::sdhci` (PIO, HS52, the card
  initialised from power-up) or the virtio reader, and records it
  (`/soc/pci@30000000/mmc@1,0` on QEMU). `flow::read_boot_state` is the one BSB read.
- A QEMU boot with only `sdhci-pci` + `emmc` reaches the whole storage stack: nxboot reads over
  PIO, init grants the recorded function with bus mastering, `blkd` runs the SDHCI backend
  (ADMA2, IRQ; `mode=hs52 bus=4`), the system volume, packagefs, statefs and nxfs mount.
- Proof: host tests (`storage-sdhci` 54, nxboot 12 — the new ones fail under
  three mutations of the write path); `just check` green; smp1 green; `just test-all` green
  (EXIT=0, 11 lanes; nxboot records a virtio disk in all 21 of its boots, skips nothing);
  manual boots from `sdhci-pci` + `emmc` alone mount every store, with no FAIL beyond the known
  dsoftbus pair on a fresh image.

### Changed - 2026-09-25 (TASK-0246 P4c: socd before the disk; the block owner brings its node up)

- socd runs in the core plane before the disk is granted (wave 0: policyd, socd, then blkd and
  bundlemgrd), on declared slots only: its server pair, its policyd route and its reply inbox
  are pinned before it runs, so it serves while init's responder does not answer yet.
- `blkd` has socd bring the recorded disk's node up before it touches the controller and, on
  the K1, name the `io` clock's rate (the SDHCI base clock). `blkd: backend ok (kind=… soc=…
  record=…)` carries the verdict; the block-plane ladders require `soc=not-needed` on QEMU.
- `nexus_ipc::socd` is the one socd client (`bring_up`, `clock_rate`); the harness uses it.
- init's `wire_declared_legs` takes a small endpoint lookup and is idempotent, so the core plane
  pins socd's and blkd's legs early and the generic run adds only what was missing.
- Proof: host tests (`blkd` 8, topology 11, `nexus-init` 53); `just check`
  green; smp1 and visible green; `just test-all` green (EXIT=0, 11 lanes; socd ready before the
  disk grant and `soc=not-needed` in all 18 boots that reach init).

### Added - 2026-09-25 (TASK-0246 P4b: the boot disk from the loader's record)

- nxboot records the medium the boot came from in `/chosen/nexus,boot-disk`: a node path, or
  `<ECAM host path>/mmc@<dev>,<func>` for an SD host behind PCI (the Open Firmware child
  notation; the generic name is the kind). `nxboot: fdt ok (…)` names it.
- `storage::boot_disk` is the one codec: three kinds (`virtio,mmio`, the K1's
  `spacemit,k1-sdhci`, `mmc` behind PCI), their grant classes (`device.mmio.blk`,
  `device.mmio.mmc`), every malformed record refused by name. `nexus-fdt` gained
  `Node::path_into`.
- init grants `blkd` exactly the recorded disk, asked for its kind's class, with the read-only
  tree in `blkd`'s new `NamedSlot::DeviceTree`; a function behind PCI gets bus mastering after
  its grant, read back. Wave 0 is split so the grant is made while only policyd runs: `blkd`
  starts with its disk in place, and its 5 s poll for the grant is gone. `init: boot disk ok (…)`
  is required in every profile.
- `blkd` reads the same record, refuses a grant that is not the recorded disk's window, and runs
  the backend the kind needs — the virtio-blk driver, or the SDHCI core through
  `storage::sdhci` (its `BlockDevice` face and the host configuration from the node) over the
  new `storage_sdhci::os` glue (the window from the capability, the line on the owner's
  endpoint, every wait a kernel one-shot, DMA memory made for the device). `blkd: backend ok (…)`
  names kind and record. A direct-kernel dev boot grants the lowest virtio disk and says
  `record=none`.
- The behavioural SDHCI machine is its own crate, `storage-sdhci-model`.
- Least privilege: `statefsd` and `vfsd` no longer hold `device.mmio.blk`; `blkd` alone holds
  both disk classes. The stale `policies/manifest.json` (three edits behind) is regenerated
  and a host test fails on the next stale edit.
- Proof: host tests (`storage` 12, `blkd` 8, nexus-fdt goldens 20,
  `storage-sdhci` 47 on the extracted machine, policy 2), each with mutations that fail them;
  `just check` green; smp1 and visible green; `just test-all` green twice with identical numbers
  (EXIT=0, 11 lanes, both markers in all 18 boots that reach init); manual boots with an extra
  SD host (found, not granted) and direct-kernel (`record=none`).

### Changed - 2026-09-25 (TASK-0246 P4a: the block owner is `blkd`)

- ADR-0067 makes one block owner whose backend is chosen by the device it is granted, so the
  name that tied it to one transport is gone. The crate, the service id, the topology slots
  and specs, init's planes and supervision, the policy row, the markers
  (`blkd: gpt ok (parts=7)`, `blkd: irq endpoint bound`), the selftest routes, the scripts and
  the living docs say `blkd`. ADRs, RFCs, ledgers and this changelog keep the old name: they
  are dated records.
- `scripts/check-retired-names.sh` (in `just check`) fails on a retired name in any spelling
  it was written in, in any tracked or new file outside those records. Its fixture self-test
  catches four weakenings of the scanner.
- The partition gate is `blkd::gate`, a pure module on the kernel-attributed sender id.
  `tests/gate.rs` checks the whole sender × partition × op matrix against the grants of
  ADR-0044 and RFC-0089 §12.5, plus `test_reject_*` cases; four mutations of the gate each fail
  it. `blkd` joined `config/os-services.txt`, so diag-os and the dependency gate cover it.
- The virtio-blk driver takes its watchdog pair from its owner instead of naming the owner's
  slots, and every lane now requires `blk: watchdog on` (emitted before, never required).
- Stale texts corrected: the block client's "2 s deadline" (a request has no clock), a
  coverage line naming a marker nothing printed, the owner's reply inbox, the launcher's
  half-sentence about a second disk.
- Proof: blkd host tests 3/3; `just check` green; `ci-os-smp1` and `ci-os-visible` green;
  `just test-all` green (EXIT=0; 11 QEMU lanes; `blkd: gpt ok` and `blk: watchdog on` in all
  18 boots that reach init, the old name in none).

### Added - 2026-09-25 (TASK-0246 P3: the PCI ECAM device source)

- `source/libs/nexus-pci` reads a `pci-host-ecam-generic` node from the tree. It covers the ECAM
  window, the windows in CPU addresses, the INTx routes, and the coherence and DMA reach its
  functions inherit.
- Its planner walks the root bus and places every memory BAR largest first, each on at least
  one page of its own. It turns memory decoding on and routes each pin. It never enables bus
  mastering; that is left to the grant.
- nexus-fdt gains `Node::cpu_address` and `Node::child_dma_reach` (the reach of a device below a
  bus that has no node of its own).
- init plans each host's root bus and prints `init: devices from pci ok (…)`, required in every
  profile. With QEMU's `sdhci-pci` attached it reads the SD host's capability register through
  the placed BAR (`caps=0x057834b4`, QEMU's own value).
- RFC-0098 C3 is Implemented and tightened: BARs on pages of their own, bus mastering only at
  the grant.
- Proof: nexus-pci 19 tests (the host from QEMU's golden tree, eight malformed hosts refused by
  name, the planner over a synthetic configuration space) and nexus-fdt goldens 18; `just check`
  green; `just test-all` green (EXIT=0, 11 QEMU lanes; the marker in every boot that reaches
  init); a manual boot with `sdhci-pci` + `emmc` found the SD host at `00:01.0`, line 33.

### Added - 2026-09-25 (TASK-0246 P2: the SDHCI + eMMC driver core, host-proven)

- `source/drivers/storage/sdhci` (`storage-sdhci`) is the standard SDHCI core plus the K1
  layer. It speaks `nexus_hal::Bus` in aligned 32-bit words, waits on the interrupt with a
  named deadline per stage, and polls only states that raise no interrupt.
- An eMMC goes from power-up to HS400 enhanced strobe (the K1, with a card that has the
  strobe) or HS52 on the widest bus, chosen by rule and without tuning. The final bus is
  verified by reading the EXT_CSD again, and a failed HS400ES falls back to HS52 with its
  reason reported.
- `Disk` moves sectors with CMD23 + CMD18/25 and ADMA2 through two `DmaBuffer`s.
  `Card::read_pio` reads without DMA for the boot loader. After a data error the card is
  stopped and brought back to the transfer state.
- `nexus_driverkit::CacheOps::flush` takes the CPU view `&mut`: after an invalidating flush
  the CPU reads what memory holds.
- Proof: 16 unit tests and 31 tests against a behavioural controller + eMMC model with an
  exact non-coherent cache (goldens for the command and K1 register sequences, HS52 on 4 and
  8 bits, HS400ES at 187.5 MHz, the `test_reject_*` matrix). Two cache mutations each fail 8
  tests. `just check` green; `just test-all` green (EXIT=0, 11 QEMU lanes; `dma buffer ok` in
  all 6 boots that run it, on the changed flush path).

### Changed - 2026-09-24 (TASK-0246 P1: a device's DMA reach is kernel truth; `vmo_runs` answers in bus addresses)

- The board tree carries the measured buses: `storage-bus` (the SD hosts, the DWC3, an EHCI host
  and the USB device controller) reaches only `[0, 2 GiB)`; `network-bus` and `multimedia-bus`
  add a window that translates the upper bank. A storage buffer was in reach only because the
  pool happened to fill bank 0 first.
- `nexus_fdt::Node::dma_reach` composes the `dma-ranges` of every bus above a node, and
  `Node::reg` translates through every level instead of one.
- `device_cap_create` (30) takes one versioned 128-byte descriptor (`nexus_abi::DeviceDesc`):
  the register window, the line, the coherence and the reach. The kernel decodes it
  deny-by-default and keeps one immutable record per register window (`mm/devices.rs`). An
  identical description names the same record, a different one is refused.
- `vmo_create` (5) takes the device slot the object is for, and its frames then come from
  inside that device's reach (`frames::alloc_within`, proptest-backed). A contiguous object
  without a device is refused, so the path gate `dma-contiguous` is deleted.
- `vmo_runs` (60) takes the device and answers in its bus addresses. A byte outside the reach
  refuses the whole answer, and only the holder of that device's capability may ask.
  `nexus_abi::DmaRun::pa` is renamed `bus`.
- Every driver makes its DMA memory for its own device: virtio-blk, -net, -rng and -input,
  and gpud's queues and the backings the GPU reads. `FrameAllocator::alloc_below` is deleted,
  since `alloc_within` supersedes it.
- New marker `KSELFTEST: vmo reach ok (…)`; `KSELFTEST: vmo runs ok (runs=… deny=4)` is now
  device-scoped. RFC-0098 C4 is Implemented for the reach.
- Proof: kernel host tests 107/107 and every touched crate's host tests green; `just check`
  green; smp1 twice with byte-identical DMA markers, backing runs and memory record; visible
  green; `just test-all` green (EXIT=0, 11 QEMU lanes incl. seven OTA profiles and 2 pixel
  proofs; `vmo runs ok (runs=2 deny=4)` and `vmo reach ok (…)` in all 20 boots).

### Changed - 2026-09-24 (TASK-0286 M1 P5: memory accounting as a read of its owners; exhaustion is an event — M1 done)

- The frame allocator gains `alloc_at_most`: an anonymous object's fallback to smaller blocks is
  served, not exhausted. Before, `alloc_bytes` stepped down through the logging `alloc`, so a
  fragmented pool would have printed `MM: frames exhausted` for successful allocations. The pool
  now logs a real exhaustion as `… event=exhaust.v1 resource=frames action=refused` on the 1st,
  2nd, 4th, 8th … event (RFC-0087), and the counter holds all of them.
- Kernel: `mm/usage.rs` reads the pool, the page-table frames, the VMO table and every address
  space's region table. `mm/accounting.rs` is the versioned wire form, host-tested.
  `mm_stats` (syscall 61) answers the pool, the objects and the caller's own residency.
  `KSELFTEST: mm frames (…)` prints it at the late fence with `spaces`, `rss_sum` and `rss_max`.
- `nexus_abi::{MmStats, mm_stats}`; metricsd holds five live `mm.*` gauges from readiness
  (`metricsd: mm snapshot ok (…)`); `docs/architecture/01-neuron-kernel.md` gains *Physical
  Memory*. RFC-0098 C4 amended, Phase 2 ✅; the board's serial proof moves to TASK-0327B.
- The metrics retention proof is deterministic: metricsd announces each writer's first
  verified WAL record with the writer's id (`retention wal verified sender=0x…`; the sink
  moved to `os_lite/retention.rs`), and the harness looks for its own line from before its
  first metric. The old once-per-service line passed only while the harness happened to be
  the first writer (execd, timed and dsoftbusd write too).
- Proof: kernel host tests 90/90; `just check` 14/14; smp1 green at 320M and 1G with
  byte-identical usage; `ci-os-smp1` twice with identical records; visible green;
  `just test-all` green (EXIT=0, 11 QEMU lanes incl. seven OTA profiles and 2 pixel proofs; `KSELFTEST: mm frames` in 11 boots, all `exhausted=0`; `metricsd: mm snapshot ok` in 17; `metrics retention ok` in all 6 boots that run the metrics phase).

### Changed - 2026-09-24 (TASK-0286 M1 P4b: DMA coherence travels with the device; user-mode Zicbom; `DmaBuffer` — closes TASK-0284)

- RFC-0098 C4's coherence rule corrected (it was backwards): coherent is the RISC-V default,
  `dma-noncoherent` on a node or its bus marks the exception. `nexus_fdt::Node::dma_coherent`;
  `config/board/bpi-f3/board.dts` marks the `soc` bus like the mainline K1 tree.
- The coherence rides in the device capability: init mints it (`device_cap_create` arg 4 bit 0,
  unknown bits refused), `cap_query` reports `flags` and `cache_block` (32 bytes; `CapQuery`
  gains `Default`, every literal construction uses it).
- Kernel: user-mode Zicbom on every hart the tree lists it for (`senvcfg.CBCFE = 1`,
  `CBIE = 01` — `cbo.inval` runs as a flush); `KINIT: user cache maintenance zicbom block=64`.
- `nexus_abi`: `DmaCoherence`, `device_dma_coherence`, `cache_clean` / `cache_flush`, `DmaVmo`.
- `nexus_driverkit::DmaBuffer`: CPU-owned ↔ device-owned by value, cache maintenance exactly at
  the transitions; touching or re-submitting a buffer in flight does not compile.
- Harness: `SELFTEST: dma buffer ok (device=coherent block=64 runs=1)` runs the instructions in
  user mode through a real `DmaBuffer` (required).
- Proof: kernel host tests 88/88; nexus-fdt, nexus-abi, nexus-driverkit (26 + 3 doctests)
  green; `just check` 14/14; smp1 and visible green; `just test-all` green (EXIT=0, 11 QEMU lanes incl. seven OTA profiles and 2 pixel proofs; `dma buffer ok` in all 6 boots that run the mmio phase, `vmo runs ok` in all 20).

### Changed - 2026-09-24 (TASK-0286 M1 P4a: one door for a physical address; gpud attaches backings scatter-gather)

- Kernel: `vmo_runs` (syscall 60) is the only way a physical address leaves the kernel — the
  `(pa, len)` runs behind a byte range of a writable VMO, adjacent runs merged, at most 256 per
  call, all or nothing, only to a task that holds a device capability and never for a
  read-only alias (`mm/dma_runs.rs`, pure and host-tested: 13 tests, the `test_reject_*`
  matrix). `cap_query` no longer reports a base for a VMO. `KSELFTEST: vmo runs ok (runs=…
  deny=3)` is required in every profile. RFC-0098 C4 amended.
- `nexus_abi`: `DmaRun`, `vmo_runs`, `vmo_dma_base` (the one-run case). virtio-blk, -rng,
  -input, -net and gpud's queues take their bases through it.
- gpud: every resource backing and every alias (atlas rows, display planes) is attached from
  the object's runs (`backend/backing.rs`, one ATTACH_BACKING of up to 254 entries);
  gpud's own backings and its blur scratch, windowd's 49 MiB framebuffer (a 64 MiB block
  before) and app-host's surfaces are anonymous objects. `ResourceRecord` moved to
  `backend/resources.rs` and names the VMO instead of a physical base.
- `just check` gains `dma-contiguous` (`scripts/check-dma-contiguous.sh`): only drivers, the
  virtio-net crate, the proof harness and the ABI create contiguous VMOs.
- `SELFTEST: cap query vmo ok` now proves that a contiguous VMO queries with NO base.
- Proof: kernel host tests 86/86; `just check` 14/14 gates; smp1 green (422 ok, 70 KSELFTEST,
  9/9 chain markers, `total_ms=1256`); visible green (`PIXEL PROOF ok`, diff vs splash 31.77;
  backings of 4–32 MiB attach with 1–7 runs); `just test-all` green (EXIT=0, 11 QEMU lanes: smp1, visible ×2 pixel proofs, input-flood, seven OTA profiles; `vmo runs ok` in all 20 boots).

### Changed - 2026-09-23 (TASK-0286 M1 P3b: no fixed physical window is left; the machine memory is a lane knob)

- The init loader's pages, the non-exec spawn stack (one block on the task's `ImageAllocs`) and
  the bootstrap identity VMO moved to the frame pool; `KERNEL_PAGE_POOL_*`, `STACK_POOL_*`,
  `BOOTSTRAP_IDENTITY_WINDOW` and the stack-pool cursor are deleted, and the pool excludes only
  the image and the tree. `kmain`'s layout tripwire (`KERNEL: layout ok`, `NEURON_LAYOUT_PAD`)
  and the `contract-image-layout` lane are deleted with the windows they guarded.
- `scripts/qemu-launcher.sh`: `-m` is `QEMU_MEM` (default 320M); 256M and 1G smp1 boots pass.
- `just check` gains `fixed-windows` (`scripts/check-no-fixed-windows.sh`): the retired names
  and any virt-bank RAM literal in the kernel, self-tested on fixtures.

### Changed - 2026-09-23 (TASK-0286 M1 P3a: the VMO is a page-backed object; `VmoPool` and the fixed arena are gone)

- `mm/vmo.rs`: a VMO is a list of physically contiguous blocks from the frame pool — `Anon`
  (largest blocks first), `Contiguous` (one block; `vmo_create` arg 2 bit 0,
  `nexus_abi::vmo_create_contiguous`, the DMA masters' kind — `cap_query` reports its physical
  base, an anonymous object reports 0) or `Fixed` (frames outside the pool). Capabilities are
  `Vmo { id, len }` / `VmoRo { id, len }`; `vm_map` maps the runs back to back with superpage
  promotion per run; `vmo_read/write` copy run by run; destroy is guarded by the object's
  reference count and by every address space's region table.
- `exec` builds process images from pool blocks (`exec_image.rs`), teardown returns them; the
  idle zero-frontier is gone (objects are zeroed at create, off the BKL). Deleted: `vmo_pool.rs`,
  `USER_VMO_ARENA_*`, the arena layout assert. The frame ceiling is 128 MiB blocks
  (`MAX_ORDER = 15`); windowd's 49 MiB scanout+atlas resource takes a 64 MiB block until P4
  attaches its runs. DMA users (virtio-blk/rng/input/net, gpud, windowd's framebuffer, app-host
  surfaces) create contiguous objects.

### Changed - 2026-09-23 (TASK-0286 M1 P2b: the frame pool is live at boot, page tables are frames, the kernel half is shared)

- `mm/frame_pool.rs`: the one frame allocator, built from the tree after the heap and before
  the first page table; the tree's reserved ranges, the image, the tree and the windows the old
  owners still hold (until P3) are carved out. `KINIT: mm frames (banks=… total=… free=…
  reserved=… excluded=…)` and, once the kernel address space exists, `KINIT: mm frames in use
  (free=… allocs=… frees=… pt_live=…)`; exhaustion and refused frees are console events.
- Page tables are frames (`PageTable::alloc_page`/`Drop` through the direct map); the
  `bringup_identity` static page-table pool and `pt_static_root` are deleted from the kernel and
  the boot crate. The kernel half is built once and adopted by every later root (entries
  256..512), so an address space costs its root plus its own user tables — the kernel space
  costs 6 frames on virt. `PageTableAllocationStats` fields are `live/total/peak`.

### Changed - 2026-09-23 (TASK-0286 M1 P2: the kernel runs in the Sv39 high half; the identity map is gone)

- **RFC-0098 C4 implemented.** `neuron::phys` (host-tested) is the one seam between a physical
  address and the kernel's pointer to it: `KVA = PHYS_OFFSET + PA` (`0xffff_ffc0_0000_0000`),
  `PAGING_ON` tells the pre-switch phase apart. The static PIE is fixed up twice: `_start`
  applies the fixups at the load address, `early_boot_init` builds a boot table of 1 GiB leaves
  (every `/memory` bank, the console and PLIC windows, the tree, the identity gigabyte of the
  switch), `_start` writes `satp`, jumps to the high alias and applies the fixups again with the
  high base; `high_boot_init` then installs traps, timer and heap. Secondary harts switch in their
  stub off the published boot `satp`. `KINIT: kernel high half (base=… load=… len=…)` on every boot.
- `mm/kernel_layout.rs` maps the image at its alias with segment permissions and the stack guard,
  every bank through the direct map minus the image, the two device windows and the tree when it
  lies outside a bank; the pool/arena/stack-pool identity windows and `AddressWindow` are deleted.
  Every physical dereference (page-table walk and PPNs, VMO read/write/zero, exec image copies,
  the stack pool, the trap-time page walk, the console and the PLIC) goes through the seam;
  "user address" is `!is_kernel_va(sepc)`. `hal/platform` records the memory banks.

### Added - 2026-09-22 (TASK-0286 M1 P1: the page-frame allocator, host-proven over both golden trees)

- `neuron::frames` (`mm/frames/{mod,bank}.rs`): a buddy per `/memory` bank — a bitmap per
  order with a one-bit-per-word summary, indices from the bank base rounded down to 2 MiB so
  order-9 blocks are superpage-aligned on any bank base; first-fit in bank order, so a tree
  and a call sequence always yield the same frames. `init_from_fdt` carves the tree's reserved
  ranges and the kernel's exclusions (whole frames), `alloc_below` serves 32-bit DMA masters,
  `free` refuses foreign, misaligned, hole-touching and double frees, exhaustion is an error
  and a counter. 12 host tests over the virt and board goldens plus a proptest; the kernel
  wires it with the direct map (P2).

### Changed - 2026-09-22 (TASK-0286 M1 P0: the kernel will live in the high half; two UART constants the literal gate missed)

- **Decision (RFC-0098 C4 amended):** the kernel moves to a direct map `KVA = PHYS_OFFSET + PA` in
  the Sv39 high half — measured: the identity map puts kernel-owned memory inside the user range
  on a board whose RAM starts at physical 0. TASK-0286 recut with the measured map (22 pool sites,
  35 window sites, the physical casts classified) and the order frames → direct map → page-backed
  VMO → contiguous-DMA → telemetry.
- **Literal gate:** `scripts/check-no-platform-literals.sh` now matches both spellings of an
  address (`0x1000_0000` and `0x10000000`); the two UART constants it had missed in the kernel's
  trap handler write through the platform console now.

### Added - 2026-09-22 (TASK-0245B P1–P2: `nexus-soc` — the SoC glue model, the board tree binds its consumers, `socd` owns the windows)

- **`source/libs/nexus-soc`** (RFC-0106): the K1 clock/reset tables (23 clocks, 18 resets, every
  entry with register, fields, polarity, stock value and provenance; ids = the dual-licensed binding
  header used under BSD-2-Clause), a planner (node + providers → ordered steps: domain, resets
  released, gates on) and an executor over `nexus_hal::Bus` (read-modify-write with read-back,
  mux/div with the self-clearing frequency-change bit polled under a bound, rates from the parent
  table). Host tests replay the board's measured APMU window: the eMMC/USB/EMAC plans write nothing
  against the stock state, the cold plan writes exactly the documented bits, rates match the clock
  tree, faults name register and value.
- **`nexus-fdt`**: phandle-specifier lists (`clocks`, `resets`, `power-domains`, `pinctrl-0`)
  resolve to `(provider, cells)` through the provider's `#…-cells`; dangling phandles and short
  tails end the list (`test_reject_*`).
- **`config/board/bpi-f3/board.dts`** binds every consumer the standard way; the binding headers
  live in `config/board/include/dt-bindings`; `scripts/build-board-dtb.sh` (cpp + `dtc -p 512`) is
  the one way the tree is compiled; the golden DTB is rebuilt from it.
- **`socd`** (P2, RFC-0106): the ONE writer of the syscon/pinctrl windows — a driver-kit service in
  the recovery core; consumers send `BRING_UP <node path>` over `nexus_wire::soc` and get a verdict
  (`OK` with counts, `NOT_NEEDED` on a tree without providers, `DENIED` without `soc.glue`,
  `UNSUPPORTED` for an unmeasured power domain, `FAILED` with register and value). Init pins the
  tree alias and grants every provider window by compatible into `SYSCON_MMIO_SLOTS`; policy class
  `device.mmio.syscon` for socd, `soc.glue` for its callers. QEMU virt proves the honest path:
  `socd: ready (no soc glue in this tree)` and `SELFTEST: soc glue not needed ok`, required in
  every profile.

### Changed - 2026-09-22 (TASK-0245 Done: the kernel's platform comes from the device tree; kernel and nxboot are position-independent; the kernel reads no fw_cfg; init discovers devices from the tree)

- **`hal/platform.rs` replaces `hal/virt.rs`** (P1): console base/`reg-shift`/`reg-io-width` from
  `/chosen/stdout-path`, PLIC base + S-mode contexts from `interrupts-extended`, the timer through
  `stimecmp` when the ISA lists Sstc (SBI `set_timer` otherwise; the CLINT MMIO writer is gone),
  tick constants derived from `timebase-frequency` — every profile prints
  `KSELFTEST: platform from fdt ok (…)` and `KINIT: timer sstc`.
- **Static PIEs** (P2, RFC-0098 C6): kernel and nxboot are linked at 0 and fix themselves up
  (`R_RISCV_RELATIVE`, applied in `_start`) wherever the previous stage puts them. nxboot no
  longer copies itself to a fixed home; it reads the tree first (console, memory map, `virtio,mmio`
  transports, `qemu,fw-cfg-mmio`) and places the kernel in the lowest free 2 MiB-aligned window of
  the first bank (`0x8040_0000` on virt: `nxboot: jump slot=a base=0x…`,
  `KSELFTEST: kernel image ok (base=… relocs=…)`); a direct `-kernel` boot runs the same image at
  `0x8020_0000`. NXBD `load_addr` is `LOAD_ADDR_RELOCATABLE`, the only value the loader boots.
- **The measured handoff record travels in `/chosen/nexus,boot-record`** (60 bytes, ADR-0059 v1
  layout); the fixed page at `0x9300_0000` and its constants are deleted on both sides.
  ADR-0059 amended; RFC-0089 §5/§7 and RFC-0098 C2 updated.
- **Syscalls 45/50 read `/chosen`** (P3): nxboot re-expresses the lane's `selftest-mode` as
  `nexus,boot-mode` next to `nexus,display-mode`; the kernel resolves marker folding and the display
  request from the tree, and its fw_cfg reader + fw_cfg identity window are deleted.
- **Init discovers devices from the tree** (P4, RFC-0098 C3): the kernel injects a read-only alias
  of the tree into init's slot 2; init walks `virtio,mmio` nodes and the RTC by compatible, and every
  device capability it mints carries the node's `reg` AND `interrupts` — `cap_query` now reports the
  PLIC line, and virtio-blk, gpud and hidrawd take their interrupt from the capability instead of
  slot arithmetic. The harness reads its boot mode/profile from `/chosen` through the same alias
  (`NamedSlot::DeviceTree`); the fw_cfg module in `nexus-abi`, the dead kernel sink in `nexus-log`
  and the last UART constants (kernel fault dumper, init's early writer) are gone.
  `scripts/check-no-platform-literals.sh` in `just check` keeps them gone;
  `init: devices from fdt ok (…)` is required in every profile (on QEMU virt the lines it prints
  equal the ones the drivers used to compute — the tree confirms the arithmetic it replaces).
  The `input-flood` lane now floods only after the run's `SELFTEST: ipc bench (` and without the
  ladder's early stop, so the icount-calibrated IPC budget is measured undisturbed and the flood
  can no longer be cut short by the VM stopping (TASK-0054C's prescription).
- **IRQ authority is the device capability** (DoD sweep): `irq_bind`/`irq_complete` refuse a PLIC
  line the caller's device capability does not carry (`SELFTEST: irq bind deny ok`, required in
  every profile). `docs/architecture/01-neuron-kernel.md` describes the platform-from-the-tree
  boot flow; RFC-0098 Phase 1 is complete for TASK-0245 (0245B open).

### Added - 2026-09-22 (TASK-0244 Done: the device tree is the one hardware truth — `nexus-fdt`, nxboot owns `/chosen`, the kernel reads the tree)

- **`source/libs/nexus-fdt`**: a `no_std`, allocation-free, bounded reader of the flattened device
  tree (memory banks, reserved ranges, harts/clusters/ISA/timebase, PLIC base/ndev/S-mode contexts,
  `reg` with parent cells + `ranges`, `interrupts` via `#interrupt-cells`, compatibles, phandles,
  paths and aliases, `/chosen`) plus the one writer the boot chain needs: `/chosen/nexus,*` in place,
  inside `dtc -p` headroom. 10 golden tests over QEMU virt's dumped tree and the reference board's,
  8 `test_reject_*` for malformed trees (RFC-0098 Phase 0).
- **`config/board/bpi-f3/board.dts`**: the board's tree as OUR file — derived from the mainline SoC
  description (GPL-2.0 OR MIT, used under MIT) and the 2026-09-22 measurement; only the nodes we
  consume (8 harts + `cpu-map`, two RAM banks at 0 and 4 GiB, PLIC `0xe000_0000`, UART `0xd401_7000`
  at a 4-byte stride, three SDHCI hosts, DPU + HDMI, DWC3/EHCI/UDC, two GMACs, the GPU, the syscons).
- **nxboot owns `/chosen`** (RFC-0098 C2, ADR-0066): the firmware's tree is copied into a headroomed
  buffer, `nexus,boot-slot` / `nexus,boot-record` written, and — read ONLY there now — the lane's
  fw_cfg knobs re-expressed as `nexus,boot-profile` / `nexus,display-mode`; the copy is what the
  kernel receives in `a1` (`nxboot: fdt ok (harts=… tb=…Hz slot=…)`; a refusal resets loudly).
- **The kernel reads the tree**: `start_rust(hartid, dtb)` keeps the firmware registers,
  `boot_fdt` records the header before paging, `map_kernel_segments` maps exactly the tree's pages
  read-only, and after the address space is active the kernel prints what it read —
  `KSELFTEST: platform from fdt ok (uart=0x10000000 plic=0xc000000 tb=10000000Hz harts=1 banks=1
  boot_hart=0 chosen.slot=a chosen.profile=- chosen.display=1280x800)` — the `chosen.*` values being
  the proof that the loader's copy, not the firmware's original, is what arrived. Required in every
  QEMU profile; the `FAIL` twin names the parser's reason. The literals this replaces die with
  TASK-0245.

### Added - 2026-09-21 (TASK-0327 T0–T2: the reference board is reachable from a fresh box with one command)

- **Block 0 of the hardware fast track** (`tasks/IMPLEMENTATION-ORDER.md`, rewritten the same day). `make initial-setup`
  now installs the board tools on Ubuntu/Debian, Fedora and Arch (`fastboot`/`adb`, a serial terminal, `mkimage`,
  `dtc`, `sgdisk`, `lsusb`; `BOARD=0` skips), installs the udev rule `config/udev/71-nexus-board.rules` for the
  SoC's USB vendor id `361c` and puts the user into the distro's serial group (`scripts/install-board-access.sh`,
  idempotent), and `make doctor` grew a "Board tools" section that checks capabilities and says whether a board or
  a USB-UART adapter is connected. `check-deps.sh` judges the checkout against the invoking user's home and refuses
  to set up rustup/cargo/podman state as root (`sudo make initial-setup` used to propose chowning the checkout).
- **`just board-devices / board-inputs / board-serial / board-flash / board-ack`** over `scripts/board-*.sh` with
  exit-code contracts. `board-flash` follows the vendor flasher's own recipe (`fastboot.yaml`): `getvar
  version-brom` decides whether to stage, `stage FSBL.bin` → `continue` → `stage u-boot.itb` → `continue`, then
  partitions by the vendor json; `--stage-only` writes nothing. The write path flashes the vendor boot vehicle only
  (GPT + bootinfo/fsbl/env/opensbi/uboot) and names the chain it flashed; our volumes join it with Block 1
  (TASK-0260B). `board-serial` records the debug UART like a QEMU run (`build/logs/board--<ts>/uart.log`).
- **Pinned vendor boot pieces** (`scripts/fetch-board-inputs.sh`, `just board-inputs`, opt-in
  `fetch-inputs.sh --board`): the vendor release archive by SHA-256 and each of the eight pieces by its own pin,
  extracted with python's `zipfile`, cached, gitignored; `resources/board/bpi-f3/PROVENANCE.md` records versions,
  hashes and licenses. `docs/board/bpi-f3.md` is the board page.
- **Measured on the desk board (2026-09-21):** boot ROM `version-brom: 1.0`; SPL staged in 28 ms, DDR trained and
  re-enumerated within a second, U-Boot (1.9 MB) staged in 51 ms; the vendor U-Boot answers `product k1-x`,
  `version-bootloader U-Boot 2022.10spacemit-gdcdcab9e9-dirty`, `blk-size universal` (→ `partition_universal.json`),
  `max-download-size 0x10000000`, `mtd-size NULL`, `current-slot a`; neither stage implements `getvar all`, the
  never-flashed eMMC answers "invalid partition" to every partition query, and `getvar version-brom` is
  answered by BOTH stages — staging into a running U-Boot boots the board away, so the two modes are told apart
  by the USB product string (`board-devices --mode`: `download` vs `fastboot`). The vendor partition table uses
  `bootinfo_sd.bin` for eMMC too. OpenSBI loads at `0x0`, U-Boot at `0x0020_0000` (RAM is 0-based on the board).

### Fixed - 2026-09-21 (TASK-0077C Done: the app-host's memory is flat over a session — ADR-0065)

- **The ceiling was arithmetic.** Every structural interaction rebuilt a frame — 226 KiB per layout, ~100 KiB per emit — onto a service heap that never frees, so 16 MiB bought 50–85 interactions and the heap history (4 → 8 → 16 MiB) was a series of raises each buying a few dozen more. Measured, not quoted: live drift over 100 dispatches is 0 B — all of it is garbage.
- **Frame output lives in a generation arena in the service allocator** (`nexus-service-entry`, opt-in `frame-arena`): two regions (emit / layout), two generations each, reset wholesale. The DSL runtime's `View::emit` holds a `FrameScope` set once after mount; everything it retains is a FRESH value per frame, and everything durable (the live-instance sweep, the focus record) runs after the guard drops.
- **Emission purity is enforced, twice.** `tests/dsl_apps_conformance/tests/arena_invariant.rs` replaces the global allocator with a two-generation arena that poisons reset generations and freed blocks, and drives the real apps for 64 frames each; the first attempt at scoping emission aborted in `drop_in_place<HandlerEntry>` with a poisoned `Vec` capacity — `self.handlers.clear()` reusing a buffer across generations, not a store write as the backed-out attempt had guessed. On the OS, `frame-arena-poison` fills a reset generation's used bytes with `0xDE`.
- **Durable state frees by size class** (`small-object-free-list`, app-host only): eight classes 16–2048 B, LIFO reuse, O(1), no coalescing; `dealloc` parks a small block only after the arena check. `freelist.rs` proves the rule on the host — a freed block comes back for its class at the same address.
- **Boot-proven:** `apphost: heap steady` prints (declared for every shell-spawning profile, REQUIRED by the visible lane next to the mounted-hash contract in `scripts/qemu-test.sh` — an `emit_when` only suppresses surprise, and a visible-only clause made the line "unexpected" in `ota-flip`), base heap 105 880 → 105 880 B across samples, arena peak flat at 76 733 B, `spill=0`, `alloc-fail` 0, on a **4 MiB** floor (`heap-16m` deleted with the 50/75/90 % watermark markers; image budget 24 → 14 MB, measured 50 %). Per layout: 75 018 B → 28 129 → 432 → ~0 after warm-up, and the warm-up is attributed (5 carves, 28.8 KB, constant across five boots) by a carve diagnostic that now rides in the probe line.
- Named, not faked: an OS lane with hundreds of scripted structural interactions needs an injector that does not hold QEMU's single QMP client to the end of the lane; `tools/qmp_click_storm.py` is the driver, the profile is TASK-0145B's. Found on the way: `settings` returns `Malformed` after 34 `WinMenu` frames on a plain heap.
- Proof: `just check` 11/11, `just test-host` green, `just test-all` 27 PASS / 0 FAIL.

### Added - 2026-09-20 (TASK-0077B P4: the async recipes, written down and proven — TASK-0077B Done)

- **`docs/dev/dsl/state.md` §"Async recipes"** — the four states an async flow has and the store shape that keeps them apart. `busy` and `failed` are separate fields on purpose: an EMPTY result is not a FAILURE, and collapsing the two is how an app shows an error for a folder that is simply empty. Retry is re-dispatching the trigger, and the trigger clears `failed` on the way in so a stale error cannot sit over fresh results.
- **The limit is named, not worked around.** An automatic bounded retry cannot be written: an effect body lowers to a bounded LINEAR plan, so `if` inside an effect is `NX0501` and there is no way to consult an attempt counter before re-dispatching. An unconditional `Err(e) => dispatch(Load)` is not a policy — it runs until `MAX_DISPATCH_CASCADE` (64) trips the dispatch budget. The chapter says so, and `test_reject_a_conditional_effect_step` pins the claim so the day a conditional effect step lands, the doc is forced to change with it.
- **The chapter went to `state.md`, not `patterns.md`.** `patterns.md` is about composition — how to reuse a piece of UI; `state.md` already carries the canonical store example, effect cancellation and the lint posture, which is the same subject these recipes are made of. `patterns.md` now points there.
- **The ledger's "one proof home" became a FILE, not a fifth test crate.** Measured: three of the four subjects it named are already proven in the crate whose KIND matches (keyed state, the binds, env variants), so a new crate would start life as a home for leftovers — its own guard said as much. The version-crate axis is already the wrong one and the repo shows it: `dsl_v0_1a_host` holds `slots.rs`, the complete acceptance suite for RFC-0084 slots, which has nothing to do with v0.1a. What is worth keeping from it is the file: one subject, one acceptance file. `tests/dsl_conformance/tests/async_recipes.rs` also gets the `Harness`/`Script` service scripting these proofs need, which `dsl_v0_1a_host` does not have — and no root `Cargo.toml` change, so no protection zone and no fifth crate in every lane's build.
- **`docs/dev/dsl/testing.md` gains the map** the "one proof home" was really asking for: which crate owns which kind of proof, and guarantee-by-guarantee which test proves it.
- **A doc that names proofs must be checkable, so it is.** `doc_proof_map.rs` reads `testing.md` and fails when a named test no longer exists. This repo has the rot on record — DSL fixtures that drifted from the code they mirrored and only confessed under `--no-fail-fast` — and a map claiming coverage that is gone is worse than no map, because it stops the next reader from looking.
- **The first version of that gate was fake-green and the falsifiability check caught it:** it decided "is this a reference?" from the character class of each segment, so a renamed test containing a single capital read as prose and was skipped — exactly the malformed reference it exists to catch. It tests the shape of the whole reference now.
- **The `input-flood` SIGPIPE flake is fixed, and the cause recorded after P2 was wrong.** It aborted this package's `test-all` with exit 141, taking the six lanes behind it. The note said "the flood writes to the QMP socket as QEMU exits"; the log says otherwise — `FLOOD done: 16770 pointer moves over 45s` is there, the boot completed, and the script died before printing its next line: the `UART=$(ls -dt … | head -1)` assignment. `head -1` closes the pipe, `ls` takes SIGPIPE, `pipefail` hands 141 to the assignment, `set -e` kills the script silently after the proof has already passed. Demonstrated under bash with a listing large enough to block `ls` on write (141, no output — the lane's exact signature); with the lane's own 142 entries it is a race that needs the load of a 45-second flood plus a QEMU teardown, and the odds grow with `build/logs/`. Both `pipefail` users are fixed — `scripts/input-flood-lane.sh` and `scripts/contract-image-layout.sh`, the bigger exposure at 594 `manual--*` directories and latent until now.
- Proof: `just check` 11/11, `just test-host` green, `just test-all` 27 PASS / 0 FAIL. **TASK-0077B is Done** (P0 `timeoutMs` retired / IR v1.6 · P1 keyed `$state` / v1.7 · P2 + P2b the bind rule and its value derivation / v1.8 · P3 §4's both-paths contract · P4 the recipes).

### Fixed - 2026-09-20 (TASK-0077B P3: an effect cannot compile with an unhandled service failure)

- **The docs stated the contract and demonstrated its violation two lines apart.** `docs/dev/dsl/syntax.md` printed `let users = svc.users.list(); dispatch(UsersLoaded(users));` and immediately below it *"Effects … must handle both `Ok` and `Err` of every service call"*. `overview.md`, the `todo` example, the proof fixture and the compiler's own canonical example all taught the same broken shape.
- **It is not a style question.** `lower/effects.rs` states the runtime semantics: a call step *"binds its result on Ok and continues, dispatches `onErr` and stops on Err"*. With no `Err` arm the plan stops silently — `Refresh` sets `loading = true`, the call fails, `Loaded` never dispatches, and the page sits on its spinner with nothing to tell the user. The corpus test `a_failing_call_stops_the_plan` asserted exactly that stranding as expected behaviour, and a golden test's comment recorded it as *"the effect fails under NoIo, so the loading state stays visible"*.
- **The task ledger asked for the wrong fix, and measuring said so.** D4 was "promote NX0407 to Error". Measured against the corpus — 62 service calls across every app and example — there are **zero** bare call statements, the only shape NX0407 could see. The promotion alone would have hardened a rule nothing violates while `let r = svc.f();`, a one-armed `match`, and a call hidden in another call's arguments stayed legal, leaving §4 looking enforced when it was not.
- **The rule is now §4's sentence.** In an effect a service or query call must be the scrutinee of a `match` declaring BOTH `Ok` and `Err`; every other position is `NX0407`, an error. That is the form 60 of the 62 real call sites already use, so the rule ratifies the corpus instead of reshaping it — and the `let`-bound call, the one alternate that silently drops the error, is gone from the language, the examples, the fixtures and the docs in the same change. Chaining does not need it: a match arm holds exactly one `dispatch`, so a sequence of calls is a sequence of effects joined by events, which is what gives latest-wins cancellation for free.
- **NX0407 was WIDENED, not repurposed.** It has always meant "the service result is unhandled" and now sees every shape of that instead of one, so no program's diagnosis changes meaning. (Contrast NX0409, retired in P0 because its meaning would have inverted.) `NX0406` stays the one warning: a missing profile branch falls back to a rendered default — a judgement call, not a broken contract.
- **A P0 hole closed in the same walk:** the retired-`timeoutMs:` rule was applied to `let` values and bare statements only — never to a match scrutinee, i.e. never to the form 60 of 62 call sites use. `timeoutMs: 5` on a normal call was silently accepted and dropped, which is exactly the "number that looks like a bound but is not one" P0 set out to abolish. Both rules now run over every expression position in an effect, once.
- Also fixed where they were found: `find_svc_call` (a narrower duplicate of `find_io_call` that never knew about queries) is deleted; `lints.rs` stopped pointing at a `state.md` anchor that had been dangling since the section was consolidated; and `lowering_ignores_declaration_order` swapped its two blocks by copying their literal text, so it silently stopped swapping when the fixture gained a field — its own `assert_ne!` guard caught that, and the swap is structural now.
- Proof: `just check` 11/11, `just test-host` green, `just test-all` 27 PASS / 0 FAIL. New negative case `test_reject_a_service_result_whose_paths_are_not_both_handled` covers all five rejected shapes plus the one accepted form; the todo golden asserts the observable recovery (spinner cleared, failure recorded as a stable code) because the pixel golden cannot tell the two labels apart. IR golden regenerated for the fixed fixture.

### Fixed - 2026-09-20 (TASK-0077B P2b: a two-way bind says HOW its value is produced — the Control Center's sliders come alive, IR v1.8)

- **The Control Center's brightness and volume sliders had never responded to a touch.** Four `.nx` call sites bind a `Slider` to `$state`, and all four were readouts: a bind carried only a WRITE TARGET, so the runtime guessed the derivation from the value's type — a `Bool` was flipped and everything else quietly did nothing. A number had no rule to reach, so the honest thing was to synthesize no handler rather than a dead one, which is exactly what P2's catalog did. `CcBrightnessCard.nx` had the reason written in a comment, together with a prediction: *"neither of those has to touch this file when it lands"*. It held — the markup is unchanged.
- **The rule now travels with the handler.** `WidgetSpec.bind_trigger` becomes `bind: Option<BindRule>` — trigger AND derivation, inseparable — and lowering writes both into the IR (v1.8: `Handler.bind` carries `BindWrite { target, value }`; the `@4` ordinal is retired as `retiredBind`). The runtime executes the rule and never sees a widget kind. One table, in the compiler, because the compiler already decides it; and a compiled `.nxir` keeps its meaning when the runtime changes instead of quietly acquiring a new one.
- **One state model for "the interaction supplies the value."** The Bool flip, the text write and the new fraction are the same pure rule (`bind::next_value`) over different data, not three arms in the pointer path. Text FOCUS follows it too: only a bind that takes text is a text field, so the IME cannot open over a control that has no string to accept.
- **`Slider` is the only widget that was missing.** `Select` shows a value but its tap opens an app-owned option panel and produces none; `Stepper` is not a widget of this DSL (the kit crate is reachable only from Rust, and by its own design its −/+ glyphs carry their own handlers). The ledger's "Slider/Stepper/Select" and its "all seven value controls" were both corrected to what the catalog actually holds: five bound controls, one rule each.
- **Found by this package, shipped in P2:** `SearchBar`'s bind handler could never fire. P2 moved LOWERING onto the catalog and left the symbol COLLECTOR on its own list of names, so `SearchBar`'s trigger was never interned and `Ctx::sym` fell back deterministically to 0 — a well-formed handler answering to a symbol no interaction sends. P2's test only counted handlers. Both passes ask `registry::bind_rule` now, and the corpus proves trigger resolution for every bindable control in the catalog (verified falsifiable: breaking the collector fails it with *"Slider: `Tap` never reached the symbol table"*).
- **Two defects in the derivation itself, found by its own tests.** A rect is half-open, so measuring the fraction over `width` put 100 on a pixel outside the track and capped every reachable tap at 99 — a slider that could not be turned up all the way; it is measured over the TRAVEL (first pixel to last). And flooring biased the whole scale down a step, so the visual centre of a 400px track read 49; it rounds to the nearest percent.
- **The app's `muted` Bool is gone — muted IS `volume == 0`.** A bind writes the FIELD, not a reducer, so the `SetVolume` coupling that kept `muted` in step would have stopped running the moment the slider went live, and the mute button and the top bar could have contradicted the slider. Deriving it makes the app's own rule ("the slider and the button can never contradict") structural instead of maintained.
- Delivered: tap-to-set, the interaction the surface delivers. A DRAG needs a pointer-down-held fact the surface protocol does not carry; it rides the same `trackFraction` rule when it lands and is recorded as a follow-up, not faked.
- `view.rs` crossed the module ratchet, so its interaction ROUTING split to `view/route.rs` (where an interaction goes, next to `interact.rs`'s what it landed on); `view.rs` keeps mounting, emission, dispatch and navigation.
- Proof: `just test-host` green, `just check` 11/11, new host cases in `bind` (8, incl. `test_reject_*` for a track without travel and for a mismatched interaction), `dsl_conformance` (the catalog's rule pairs, trigger resolution for every bindable control) and `dsl_goldens` (a bound slider writes the fraction), plus `dsl_apps_conformance` tapping the REAL compiled Control Center's volume slider. IR golden regenerated for schema v1.8.

### Fixed - 2026-09-19 (TASK-0077B P2: the two-way bind follows its own written rule, instead of a list of names beside it)

- **The rule was already documented and the code did not follow it.** `docs/dev/dsl/ir.md` v1.2 states the bind as *"auto-synthesized at lowering when an interactive kind's PRIMARY prop is `$state`-bound"* — in terms of the widget registry's own fields. Lowering carried a hand-kept list of four widget NAMES instead. It is read off the SSOT now, through a `WidgetSpec.bind_trigger` declared beside `primary_prop`, so a control binds by declaring itself rather than by someone remembering to extend a table.
- **`SearchBar` binds now.** It was missing from the list and from the task ledger, and it is the one control that needed no new machinery: its `value` is edited by exactly the `text_input` path `TextField` uses.
- **`TextArea` is gone from the rule.** The old list bound a widget this DSL does not have.
- **A label is not a value.** `Button`, `Chip`, `Toast`, `Banner` and `ListItem` are interactive but their primary prop is a label the app supplies — `bind_trigger: None`, because there is nothing to write back.
- **`Slider`, `Select` and `Stepper` are NOT missing table rows, and were not added.** The runtime has no value-carrying interaction for them: `pointer` delivers a trigger at (x, y), `text_input` delivers text, and nothing delivers "the new value". A `Change` bind on a Slider would synthesize a handler that nothing can ever fire. `Select` cannot bind by tapping its trigger at all — its open option panel is an app-owned overlay by its own design. The missing piece is an interaction surface, not a table row, and it is recorded as its own package with the instruction to read the input and compositor contracts first rather than invent a second value-delta channel beside the one the stack already has.
- The widget catalog moved to `registry/widgets.rs` under the structure ratchet. `docs/dev/dsl/state.md` lost the restriction text P1 had already deleted from the compiler.
- Proof: `just test-host` green, `just check` 11/11, `just test-all` 27 PASS / 0 FAIL, with two new conformance cases — one asserting the rule's shape against the registry (a bind implies interactive + a primary prop; labels do not bind; the phantom is absent) and one proving a `SearchBar` reaches the IR with its bind handler.


### Added - 2026-09-19 (TASK-0077B P1: a stateful component works anywhere — per-instance `$state`, IR v1.7)

- **A component with a `state:` block could be instantiated exactly ONCE**, or lowering refused the program. The restriction was not the design; it was a guard rail in front of one: the implicit store was per COMPONENT, so two instances would have SHARED their fields — `docs/dev/dsl/principles.md` §1 says *"components own their state completely; there is no global mutable state"*, and a compile error was holding that up, not the data model.
- **The identity was already there, and the IR already promised this.** `ViewNode.nodeId` is persisted and lowering sets it; `nexus_dsl_ir::node_id` documents the scheme as an IR contract including the runtime half (`keyed_item_id(nodeId, key)`); and `docs/dev/dsl/ir.md` lists among its consequences **"keyed items keep their local state across reorders"**. Both helpers had no caller outside their own tests. So no new identity field was added — IR v1.7 adds `Store.keyed` and nothing else, and the runtime half finally has its caller.
- **One store model, one mutation path.** A keyed store holds one `StoreState` per live instance; a write still goes through `set_path`, compares before writing and marks the same change bitmap. What changed is which set of fields it lands in. The instance travels through the eval/reduce/effect/emit contexts, `HandlerEntry` and the focused-field record, so a tap or a keystroke inside a row reduces into THAT row. `dispatch_in` and `write_binding(store, instance, …)` are the explicit forms; `dispatch` remains the root-instance one.
- **Storage tracks the live set.** Instances an emit did not produce are dropped, so a row that leaves a collection takes its fields with it instead of leaking them for the life of the program.
- The corpus case that asserted the restriction is replaced by `keyed_instances_keep_their_own_state_across_a_reorder` — §6's acceptance criterion (*"the runtime can diff, reorder and virtualize WITHOUT user code"*): two rows keep separate state, and reversing the list carries each row's state with its key rather than its position.
- Fixed in passing, because this lane caught it: `SELFTEST: pkgimg vmo ok (bytes=…)` from TASK-0033 P2 was emitted in three writes, so another service's line could split it — observed as `SELFTEST: pkgimg vmo packagefsd: read vmo forwarded (…)`, which evidence assembly correctly rejected as a marker that never existed. It is one write now.
- Proof: `just test-host` green, `just check` 11/11, `just test-all` 27 PASS / 0 FAIL.


### Removed - 2026-09-19 (TASK-0077B P0: the DSL stops demanding a number nothing reads — `timeoutMs:` retired, IR v1.6)

- **A service call carries no client timeout.** `timeoutMs:` was mandatory-by-lint on every `svc.*` call while the app-host had already stopped reading it (TASK-0054C P2-a left `let _ = timeout_ms;`). The language was nagging authors — NX0409 fired when the argument was MISSING — to keep writing a number that was discarded. `docs/dev/dsl/principles.md` names both failures: §5 (*"convenience-only features are rejected"*) and §1 (*"apps cannot observe HOW a service is implemented, only its contract"*) — a client-side timeout is the app second-guessing the service.
- **The rule inverted rather than relaxed.** NX0409 is RETIRED and **NX0412** takes its place: passing `timeoutMs:` is now an error. A diagnostic code whose meaning flips is worse than one that ends, so the number is not reused. The exchange ends with the reply or with the service's death, and with nothing else (RFC-0093 §7, RFC-0096).
- **IR v1.6 is the first SUBTRACTIVE minor.** `CallStep.timeoutMs` is gone; the capnp ordinal `@3` stays occupied by `retiredTimeoutMs` because capnp ordinals must be sequential, and is burned for ever. Safe only because everything in-tree builds together and readers gate on the MAJOR alone — recorded in `docs/dev/dsl/ir.md#changelog`.
- `EffectHost::call` loses the parameter through every implementation: runtime, transcript host, app-host and ~20 test hosts. 61 call sites across 10 `.nx` files, the `todo` example, the CLI explainer and four doc pages follow.
- Proof: `just test-host` green (including a new `test_reject_timeout_ms_on_a_service_call` that asserts both halves — the argument is rejected AND the same program without it checks clean), `just check` 11/11, `just test-all` 27 PASS / 0 FAIL.


### Fixed - 2026-09-19 (TASK-0326: gpud's GL capability is decided when GL is first NEEDED, not at a point in start-up)

- **`just start` showed no picture roughly one run in four, and the boot did not wedge — gpud EXITED.** `gpud: FAIL gl draw unavailable on gl device` → `init: service exit name=gpud`. The policy that kills it is right and stays (TASK-0324 P0: a GL device gets the GL render target or nothing, because the 2D plane-row scanout is black on every GL backend). What was wrong is the PROVENANCE of one of its inputs: `virgl_draw_ok` was read as a property of the device, but it is the outcome of a self-test run in `probe()` — before QEMU's GTK window is realized, when virglrenderer has no context yet. RFC-0074 already refuses to trust that moment for the display MODE; the DRAW capability was the other half of the same race, and the half whose answer is fatal.
- **The rule is now pure and tested**: `draw_verdict(gl_device, draw_ok, needed_now)` sits beside `scanout_path` — unproven at start-up defers, unproven when GL is needed is fatal. "Not proven yet" is not "cannot".
- **The proof is the real work, not a second self-test.** The first cut re-ran the capability cascade at the attach seam; a forced-condition experiment showed it cannot work — the cascade's test objects sit on fixed virgl ids, so the second pass collides with the render target the first one created (`virgl rt clear fail`). So the deferred case simply attempts `gl_scanout_init()`, whose existing error path already names the failing class and exits loudly. The fatal half needed no new code; it was already one layer below where the decision sat.
- **The cascade used to say nothing when a step failed.** `submit3d`, `rt clear` and `shader` each skipped their OK marker in silence, so the fatal marker fired with no breadcrumb naming the step. They name themselves now — which is the only reason the experiment above was readable.
- **`virgl_capable` is no longer cleared by a failed probe.** It records what the device offered and we acked during feature negotiation — a fact — and overwriting it with one probe's outcome is the same conflation this task removes; it would also have made any later proof impossible. Every consumer gates on `virgl_draw_ok` or the context id as well, so nothing else changes.
- Proof: 8 `scanout_policy` host tests; with the capability forcibly unproven at probe the visible lane runs green end to end (`gl draw unproven at probe` → `gl scanout ok` → `gl draw proven at first scanout`); `just test-all` 27 PASS / 0 FAIL; 34 `just start`-shaped gtk runs with zero gpud exits. Stated limit: the natural failure did not recur in those 34 runs, so the fix is proven against the forced condition, not against a spontaneous one.


### Fixed - 2026-09-18 (TASK-0033: `pkg:/` was not slow, it was broken above 8 KiB — the VMO pass-through, and ONE payload-VMO header)

- **`pkg:/` could serve 93 of the system volume's 115 entries, and asking for one of the other 22 ended packagefsd.** Entry bytes rode inline in packagefsd's resolve reply, so they were bounded by `IPC_PAYLOAD_MAX` minus an 11-byte header — 8181 bytes. Above that the reply send failed with `E2BIG`, the service loop mapped it to a transport error and returned; for the two largest entries the service died one step earlier, in `alloc_error`, materializing bytes it was never supposed to hold. A `stat` was enough, because one op carried both metadata and content. The 22 were every app and service payload: `windowd/payload.elf` (7 247 776 B), `gpud/payload.elf` (493 608), `settings/payload.nxir` (259 424), down to `greeter/payload.nxir` (16 600).
- **Every proof was green because the only `pkg:/` file any lane read was `pkg:/system/build.prop` — 19 bytes.** Four markers stood on those 19 bytes and all four were true. The lesson is in the new proof: `SELFTEST: pkgimg vmo ok (bytes=0x3f560)` refuses to be emitted for an entry at or below 8181 bytes, so it cannot quietly fall back to proving what `build.prop` proved.
- **Reads are a pass-through now** (RFC-0097 §2): the caller's VMO is cap-moved vfsd → packagefsd → bundlemgrd, and bundlemgrd — the hop that verified the entry against the volume index — is the only one that writes bytes or a success header. vfsd's `FileHandle` holds the path instead of a copy of the file, and packagefsd's reusable VMO shrinks from "the largest entry on the volume" (7.25 MiB) to the inline tier.
- **ONE payload-VMO header and ONE status table** (RFC-0097 §1). `NXVR` and `NXPL` were the same 16 bytes under two magics; `NXPL`'s private `u8` status space collided with bundlemgrd's generic reply statuses in the same module — `STATUS_MALFORMED` and `PAYLOAD_STATUS_OK` were both `1`, so **a malformed request wrote a header that decoded as SUCCESS** and execd's only check could never fire. One table with `0 = OK` makes that unrepresentable. The VMO op's done-reply carries the same table (`PAYLOAD_DONE_RSP_LEN` 9 → 10).
- **The size bound got an owner.** It used to be discovered while writing, so the code a caller saw depended on which layer tripped first (`Io` from the block read, `TooBig` from the hash read-back). packagefsd refuses before forwarding now — it knows the entry's size from the verified index and the VMO's length from the capability. The boot proof found this, not review.
- **packagefsd's response endpoint had three declared readers** (vfsd, dsoftbusd, the harness) on one queue, where any could take another's answer — the 0049B class, and unusable for an answer that names a capability. All three legs are `RouteKind::ReplyInbox` now and packagefsd answers exactly the senders that moved a reply cap.
- `just payload-vmo` (in `just check`) counts the declarations — one magic, one status table, no retired magic or private status space, no copying `pkg:/` path — with a self-test, and the copying-path rule was verified by injecting the regression and watching it fail.
- Incidental, found by the lane: `SELFTEST: ui v2 input ok` was emitted by windowd but declared in no marker manifest, and evidence assembly is deny-by-default on an unknown `SELFTEST:` line — so every run that actually drove input failed to assemble its bundle and every run that did not passed.
- Proof: `just check` 11/11 gates, `just diag-os` 0 warnings, `just test-all` 27 PASS / 0 FAIL; `packagefsd: read vmo forwarded (bytes=259424 n=2)` → `vfsd: vmo splice forwarded ok (bytes=259424)` → `SELFTEST: pkgimg vmo ok (bytes=0x3f560)`, plus `SELFTEST: pkgimg vmo oversize deny ok`.


### Changed - 2026-09-18 (TASK-0054C P6: closure — the round trip is asserted, and the contracts say what was actually built)

- **The number is a gate now, not a log line.** `KSELFTEST: ipc call budget ok (rt=<n>us budget=64)` asserts the request/reply round trip every boot. Measured **41–43 µs across smp1, visible, reset and the OTA lanes** — a 5 % band — against **192 µs** for the two-trap path it replaced, so a regression that puts a kernel entry back into an exchange fails the boot instead of waiting to be noticed. The budget lives with the probe that measures it rather than in `core/trap/budgets.rs` as RFC-0096 planned: nothing in the kernel can see this round trip, so a constant there would be a mirror with no way to check itself. The budget the kernel DOES own — zero allocations for a short message — is asserted by the counting allocator in `just test-kernel`.
- **RFC-0096 is Implemented**, and its phase rows say what was built rather than what was sketched. The Phase 5 markers the plan named (`ipc fastpath ping/reply/bulk-vmo`) were not built under those names; what replaced them proves more — `SELFTEST: ipc call ok` and `ipc reply_recv ok` each check an echoed nonce rather than that something came back, and the two benches sit side by side so they compare. The bulk-VMO path needed no new marker: this RFC never changed it.
- **RFC-0005's "copy-in/out now, zero/low-copy later" deferral is discharged by its own criteria.** That paragraph's caution was about guessing at a tier before measuring, and that is exactly how it was settled: the payload distribution was measured over 13 windows before `IPC_SHORT_MAX` was chosen (32, not the 64 the new RFC had guessed), and the scheduler change the new RFC proposed was measured and withdrawn. Its `MAX_FRAME_BYTES` "initially 512" is amended to `nexus_abi::IPC_PAYLOAD_MAX` with `E2BIG`. RFC-0026 is noted as extended: its control/data-plane split is a kernel constant with an errno now, and it has the numbers it asked for.
- `docs/testing/README.md` carries the two lanes this task added: `just input-flood` (the load proof, with the note that both its assertions were checked against the pre-fix log) and the fastpath budget.
- **The task as a whole:** an exchange cost **208 µs and five kernel entries** and costs **41–43 µs and two**. A message costs one kernel heap allocation instead of two, and none at all when it fits inline. None of it needed a scheduler change — the one the contract proposed was measured at 0.41 % of an exchange and withdrawn.

### Changed - 2026-09-18 (TASK-0054C P5c: nine server loops, one shape — reply and next request in a single trap)

- **The shape samgrd proved in P5b-2 is now every request/reply server's shape:** abilitymgr, bundlemgrd, metricsd, rngd, samgrd, sessiond, settingsd, statefsd and timed answer the PREVIOUS request together with the wait for the next one. A served request cost three kernel entries — `send_on_cap`, `cap_close`, the next receive — and costs one.
- **And it lives in one place.** The first cut spelled the loop head out in every service; eight identical copies of a shape is a shape with one home, so `KernelServer::serve_next` and `PendingReply` own it. A service now says `PendingReply::new()` once and `pending.park(reply, &rsp)` where it used to reply — two lines, not twelve. The structure gate is what forced this: bundlemgrd was over its ratchet by twelve lines with the copied form and by one with the shared one.
- **P2-c's rule survives the merge without being restated.** Nothing parked means the last requester moved no capability, so `serve_next` does an ordinary receive — a cap-less sender is still served and not answered, exactly as logd, metricsd and statefsd were taught in P2-c/e/f.
- The parked buffer is hoisted like every other buffer in these loops (one allocation at startup, sized by the transport cap), so an answer that outlives its iteration still costs nothing per request.
- Proof: `just check` EXIT=0; `just test-os smp1` EXIT=0 with `SELFTEST: ipc cap move reply ok`, `ipc sender pid ok` and the exchange at **41–43 µs**; `just test-all` EXIT=0.
- Still on the old shape and named rather than forgotten: inputd (its hot path is cap-LESS HID batches, so `reply_recv` buys it nothing), vfsd and pinched (no cap-moving reply site), keystored, updated, imed, virtioblkd, bootctld, and windowd — whose replies already ride dedicated per-client channels and whose shared fallback P2-g measured at zero.

### Changed - 2026-09-18 (TASK-0054C P5b-2: samgrd's loop is one trap per request — and an exchange costs 43 µs instead of 192)

- **A served request used to cost THREE kernel entries:** `send_on_cap` for the reply, `cap_close` for the one-shot capability, and the next receive. `ipc_reply_recv` does all three. samgrd now parks its answer and hands it out with the wait for the next request (`KernelServer::reply_and_recv_with_header_into`). Deferring costs the client nothing — every arm `continue`s straight to the loop top — and a cap-less request parks nothing, which keeps P2-c's rule intact: only senders that moved a capability are answered.
- **Measured, and it is the largest win in this task by a wide margin:** `SELFTEST: ipc bench` **192 µs → 43 µs**, `ipc call bench` **192 µs → 42 µs**. A round trip was five kernel entries (client send, client receive, server receive, server reply, server cap-close) and is now two: the client traps once and completes in registers, the server traps once. It also explains why P4c-1's client-side flip looked so modest at 5–7 % — the server's three traps were the cost, and P4c-2 was right to withdraw the handoff, because the win was never in the runqueue hop.
- **Two bugs found by the boot, both mine, both worth naming.** First: `nexus_abi::ipc_reply_recv` built its receive descriptor with `slot: 0` — the endpoint to wait on is NOT implied by the reply capability, so samgrd answered correctly and then listened on the bootstrap endpoint instead of its own. The boot wedged immediately after `samgrd: capmove seen`. **P4b's probe had passed for the wrong reason**: it plays both roles against the bootstrap endpoint, which is exactly the slot the bug hardcoded. A real server was the first thing that could tell the difference. The receive slot is now an explicit argument.
- Second, found while hunting the first: the reply half was BLOCKING, where the `send_on_cap` it replaces is non-blocking and best-effort. A server that waits out a client's full reply queue is the 0049B wedge this task spent five packages removing — and in a server it stops everyone, not just that client. Now non-blocking, with the reason at the call site. (It was not the wedge, which is why the fix was kept and the search continued rather than declared done.)
- Proof: `just check` EXIT=0; `just test-kernel` 56 passed; `just test-os smp1` EXIT=0 with `SELFTEST: ipc cap move reply ok`, `ipc sender pid ok`, `ipc reply_recv ok` and the numbers above; `just test-all` EXIT=0.

### Fixed - 2026-09-18 (TASK-0054C P5b: the two core services my own P2-g gate missed — and the allocating receive is gone from the API)

- **The gate had a hole and it cost two core services.** P2-g's rule ("an os-lite server loop allocates nothing per request") was written as a LIST of receive names, and the list missed `recv_with_header_meta`. So **samgrd** — which answers every route ask at boot — and **execd** — which serves every app launch — kept allocating a `Vec` per request on a heap that never frees. Exactly the countdown inputd died of, just at a lower rate. The rule now matches by SHAPE: any `.recv*(` that is not an `_into` form returns a buffer and is caught, whatever it is called.
- **Both services converted, and the header they needed came with them.** samgrd echoes the kernel-attested sender PID (`OP_SENDER_PID`, the thing `SELFTEST: ipc sender pid ok` proves), which lives in the message header — and the allocation-free receive did not hand the header back. Rather than leave samgrd on the leaking form or lose the attestation, `KernelServer::recv_request_with_header_into` is the allocation-free counterpart of what was deleted. The boot confirms the attestation survived the swap.
- **The allocating receive family is deleted, not deprecated:** `recv_with_header`, `recv_with_header_meta`, `recv_request` and `recv_request_with_meta` are gone from `KernelServer`. With no callers left, deleting them makes the gate's rule structural — the API a service could misuse no longer exists.
- Measured: `SELFTEST: ipc bench` **196 → 192 µs** and `ipc call bench` **195 → 192 µs**, now identical, samgrd's loop no longer paying an allocation per request inside the timed exchange.
- Proof: `just check` EXIT=0 (the widened `ipc-bounds` rule finds the two sites, then passes once they are converted); `just test-os smp1` EXIT=0 with `SELFTEST: ipc sender pid ok` intact; `just test-all` EXIT=0.

### Changed - 2026-09-17 (TASK-0054C P5a: the whole fleet's exchanges are one trap now — and the gap that flip would have shipped)

- **`exchange::call_into` is `ipc_call`.** P2 spent five packages reducing the fleet's request/reply surface to a single function, and this is what that was for: the flip touches ONE body and every caller moves with it, without a single call site changing. `call_matching` comes along for free — it already asked `call_into` for the first frame and only loops when its predicate rejects one, so the common case is one trap and a mismatch costs exactly what it cost before. The two-trap shape below it (`send_call` + `recv_reply`) stays for the exchange whose answer is collected later.
- **Measured on the boot, not argued:** `SELFTEST: ipc bench` — which goes through `call_matching` — falls from **205 µs to 196 µs**, landing within a microsecond of the direct `SELFTEST: ipc call bench` (195 µs), because the two are now the same path. `calls_in_regs` goes from **65 to 2230** per boot: the whole fleet's exchanges complete in the caller's registers, not just the two probes. And the full marker ladder passes with every service on the new trap, which is the risk this package actually carried.
- **The gap the survey found, fixed before the flip shipped it.** RFC-0096 says exactly two things end a call: the reply, or the death of the last peer (`EPIPE`). P4a woke on both — an `ipc_call` waiter is a recv-waiter, so the EOF scan drains it — but the re-executed syscall found an empty queue and returned `QueueEmpty`, i.e. **`EAGAIN` instead of `EPIPE`**. Two probes and no dying peer meant nothing noticed; flipping the fleet would have put it in front of every service whose server restarts. The call path now consults the SAME host-tested predicate the receive path uses (`ipc_eof::should_disconnect`) rather than carrying a second EOF rule that could drift. A wake with neither a frame nor an EOF is spurious — another reader took the frame — so the call stays committed and waits again, which is what "a call never ends on a clock" has to mean.
- Proof: `just check` EXIT=0; `just test-kernel` 56 passed; `just test-os smp1` EXIT=0 with the numbers above; `just test-all` EXIT=0.

### Changed - 2026-09-17 (TASK-0054C P4c-2: the direct handoff is withdrawn, measured — and a fake telemetry field is gone)

- **D3, the direct handoff, will not be built.** The rule assumed the runqueue hop is a meaningful part of an exchange. It is not, and now there is a number: `KSELFTEST: ipc stats` carries `wake_enq_ticks=<mean>/<max>`, the runqueue half of a receiver wake — **0.40 µs mean, 0.9 µs peak**, so an exchange's two wakes cost **0.80 µs, or 0.41 %** of the 195 µs a call takes. P4c-1 had already banked **11–15 µs (5.6–7.7 %)** by merging two traps into one. The handoff is **19× smaller than the saving already in hand.**
- **And it is not free.** This scheduler is a per-CPU, per-QoS ring — `enqueue`, `schedule_next`, `yield_current`, `purge` — with no "run this task next" primitive. Adding one means either bypassing the QoS rings, which D3's own last sentence forbids ("never a priority change"), or paying the queue cycle it was meant to remove. So RFC-0096's handoff rule is withdrawn with the numbers beside it and ADR-0064 is Accepted without it. The scheduler is left alone.
- **`handoff_hit=0` is gone from the stats line rather than kept.** It has been a hardcoded zero since P1 — honest only while no handoff exists, and a field that cannot be non-zero is decoration, not telemetry. `wake_enq_ticks` takes its place, so the premise stays measurable if the cost profile ever changes (more harts, a different scheduler, cross-hart traffic where `wake_ipis` is not 0). Should that happen, the decision is a re-measurement, not a rewrite from memory.
- Ticks, not microseconds, on purpose: one enqueue is far below a microsecond, and rounding it to `0 µs` would hide exactly the number the field exists to show.
- The structure gate asked for a split and got a real one: waking a task is its own concern, so `TaskTable::wake` and its neighbours moved to `task/wake.rs` — `task/mod.rs` **1270 → 1206 LOC**.
- Proof: `just check` EXIT=0; `just test-kernel` 56 passed; `just test-os smp1` EXIT=0 with `wake_enq_ticks=4/9` reproduced across boots, `SELFTEST: ipc call bench (rt=195us)`, `calls_in_regs=65`; `just test-all` EXIT=0.

### Added - 2026-09-17 (TASK-0054C P4c-1: what a call actually costs, measured against the two-trap path)

- **`SELFTEST: ipc call bench (rt=<n>us n=<N>)`** times 64 `ipc_call`s against samgrd's ping — the SAME server, the SAME 12-byte request and reply, and the SAME round count as the existing two-trap `SELFTEST: ipc bench`, so the two lines compare rather than merely coexist. samgrd answers with an ordinary send, which is precisely what completes a call in the caller's registers, so this times the fastpath as a service actually drives it. The probe checks the nonce echo every round: it times a real answer, never a lie.
- **The numbers (smp1 + icount, over two boots): two traps 208 µs then 204 µs, one trap 193 µs both times — 5.4 % to 7.2 % cheaper per exchange, and the steadier of the two**, with `calls_in_regs=65` (64 bench rounds plus the correctness probe) confirming that every single round completed in registers and not one fell back to the queued tier.
- **The modest size of that win is itself the finding.** The trap is not what an exchange costs — the scheduling round trip is. That is exactly what the direct handoff (D3) targets, and it now has a measured baseline to beat instead of an assumption. Printed, never asserted: `core/trap/budgets.rs` will take its values from this pair when P4c-2 asserts them, which is the rule P1 set for this whole task.
- P4c is split for that reason: a scheduler policy change is the one place where "measure before claiming" is not a style rule but the difference between an optimisation and a regression. `handoff_hit` has been a hardcoded 0 in the stats line since P1 — honest only while no handoff exists, and the first thing P4c-2 has to fix.
- Proof: `just check` EXIT=0; `just test-os smp1` EXIT=0 with both bench lines, `SELFTEST: ipc call ok`, `SELFTEST: ipc reply_recv ok`; `just test-all` EXIT=0.

### Added - 2026-09-17 (TASK-0054C P4b: `ipc_reply_recv` — reply and the next request in ONE trap)

- **Syscall 59, `ipc_reply_recv(reply_slot, hdr, payload, recv_desc)`.** The server half of the fastpath, and it turned out to be composition rather than new machinery: a reply is already an ordinary send on the moved capability's slot (that is exactly what `reply_and_close` does) and the next request is already `ipc_recv_v2`'s descriptor. So this is those two with P4a's commit rule between them — and because its first half IS the send path, **P4a's completion hook fires from it unchanged**: a client blocked in `ipc_call` gets its answer in registers while this server is still inside its own single trap. Client one trap, server one trap, no third mechanism.
- **The commit state collapsed to one field, which is a simplification of P4a.** A syscall that returns `Reschedule` re-executes the same instruction with the same registers, so the re-run can re-read every argument it was given; `CallState` never needed to carry `out_ptr`/`out_max`. What it must carry is the one thing the arguments cannot say — "the outbound half already happened". One state, two users, told apart by the block reason: an `ipc_call` waiter blocks in `IpcCall` and is completed in its frame by the peer, a `reply_recv` waiter blocks in `IpcRecv` and finishes its own receive on re-execution.
- **Proven without changing a single service.** `SELFTEST: ipc reply_recv ok`: the harness plays both roles against its own endpoint — it queues TWO requests to itself, the first moving a reply capability, takes the first, and then `ipc_reply_recv` must answer request one AND hand back request two out of the same trap. It then reads the answer off its own reply inbox, so a reply that went nowhere fails the probe instead of passing quietly. Deterministic, single-threaded, and it needs no server rewritten — that is P5's job, not a prerequisite for proving the trap.
- Proof: `just check` EXIT=0; `just test-os smp1` EXIT=0 with `SELFTEST: ipc call ok`, `SELFTEST: ipc reply_recv ok` and `calls_in_regs=1`; `just test-all` EXIT=0.

### Added - 2026-09-17 (TASK-0054C P4a: `ipc_call` — request and reply in ONE trap, the reply in registers)

- **Syscall 58, `ipc_call(send_slot, hdr, payload, out)`.** It sends the request and waits for the answer on the endpoint of the reply capability the header moves — the capability IS the wait target, and a call that moves none is refused, because there would be nowhere for an answer to go. No deadline argument, by ABI (RFC-0093 §7): exactly two things end a call, the reply or the death of the last peer.
- **The reply comes home in REGISTERS, which removes the riskiest part of the design.** RFC-0096 planned a copy-out hook in "the `handler.rs` epilogue"; the tree has **five** resume points (`handler.rs:174,250,716`, `fault.rs:434,454`), and a missed one would silently truncate a reply. But syscall arguments arrive in a0–a5 and the result leaves in a0, so a1–a5 are free on return — **40 bytes, more than `IPC_SHORT_MAX`**. A short reply therefore rides home in the caller's own saved frame, which is address-space independent: no SATP of the caller, no cross-address-space primitive (the non-goal stays a non-goal), no hook anywhere. P3a already measured that this tier covers **72.3 % to 93.1 %** of all messages, so the inline tier and the fastpath are now one decision instead of two.
- **The commit point is the send, and it is the only new concept.** Every other blocking syscall here is re-entrant — it blocks and the same instruction re-executes — but a call whose request is already enqueued must never send it twice. So the task records a `CallState` at that moment (`task/completion.rs`) and the peer finishes the syscall in its saved frame, the way `core/trap/phased.rs` already completes `vm_map`. Phase 1 stays fully re-entrant: a full target queue blocks in `IpcSend` with nothing committed, exactly as `ipc_send_v1` does — and phase 1 IS `sys_ipc_send_v1`, called directly, so validation, CAP_MOVE, the payload tier, the byte budgets and the receiver wake cannot drift between the two paths.
- **A reply too large for the registers is not a special case.** It stays queued, the caller is woken as an ordinary recv-waiter, and its surviving `CallState` makes the re-executed syscall skip the send and copy out in its own context. One mechanism, two tiers, and the same `Error::Reschedule` machinery the kernel already had.
- **Proven by a counter that knows nothing about the test.** `KSELFTEST: ipc stats` gains `calls_in_regs=`, because "the fastpath exists" and "the fastpath is taken" are different claims and only the second one is worth anything. A boot with one `ipc_call` probe reads `calls_in_regs=1`. The probe itself (`SELFTEST: ipc call ok`) checks the PONG's nonce echo, not merely that something came back — a register-packing bug would show up as a wrong nonce, not as a hang.
- The register packing is host-tested before any kernel wiring (`crate::ipc_payload`, four new tests over every edge length: 0, 1, 7, 8, 9, 31, 32, and the refusal above the tier), and the kernel's `unpack` counterpart is `#[cfg(test)]` — the kernel packs, userspace unpacks.
- Proof: `just check` EXIT=0; `just test-kernel` 56 passed; `just test-os smp1` EXIT=0 with `SELFTEST: ipc call ok` and `calls_in_regs=1`; `just test-all` EXIT=0.

### Fixed - 2026-09-17 (TASK-0054C P2-g: the server hot path allocates nothing; the input chain survives a real drag)

- **Reported as "no handoff after the greeter".** The greeter comes up fine — the pixel proof of the same build shows wallpaper, avatar, password field and the three session buttons. What was missing came before the login: at 14.8 s hidrawd reported `inputd send fail backpressure`, and from 19.5 s on ran at `rx hz=351 ev hz=1088 tx hz=0` — HID events arriving, none forwarded. Input was dead, so the login button could never be pressed and the boot sat on the greeter forever.
- **Two plausible causes were measured and killed before a line of fix was written.** First: windowd answers cap-less senders with a blocking send on its OWN shared response endpoint in five branches — the 0049B pattern P2-c/e/f removed from logd, metricsd and statefsd, and one that would stop the compositor. (Finding it also corrects P2-f's claim that "the invariant has no exception left": **28 files** fleet-wide still answer that way.) So the five branches were collapsed into ONE counted function that announces the fallback at every power of two — the endpoint depth is 8, so `n=8` IS the wedge. It reads `shared=0` in a normal boot and under load; the fallback is stone cold. Second: inputd's ack frames are 70 B and hidrawd drains with a 64-byte buffer, which looked like a permanent head-of-line block — but `recv_into` passes `IPC_SYS_TRUNCATE`, so the frame is consumed, not requeued. Both stories dead, both by evidence.
- **The actual cause, reproduced without a human hand.** The harness already drives QMP for its visible-input proof, so the mouse drag is scriptable: 900 pointer moves a second for 45 s against a live greeter. That reproduces the report exactly, and the log says why — `heap-watermark svc=inputd` climbing **50 % → 75 % → 90 %**, then `alloc-fail svc=inputd size=0x36` and `alloc_error`. **inputd dies of heap exhaustion.** `KernelServer::recv_request_with_meta` returns a fresh `Vec` per request and the os-lite heap never frees; at ~400 HID batches a second, 54 bytes a request walks the 384 KiB bump heap to death in under twenty seconds. A dead inputd stops consuming, hidrawd's sends back up, and input is gone fleet-wide.
- **The fix is the API the tree already documents as preferred**, and the counter-proof is the same flood: inputd owns ONE receive buffer for the loop. Under an identical 45 s flood there is now **no heap watermark at all, no `alloc-fail`**, and `tx hz` tracks `rx hz` to the end (3507/3507 where it had been `tx hz=0`). One transient backpressure still occurs and recovers — which is what backpressure is supposed to do.
- **The rule, not just the casualty.** A bump heap that never frees turns "slow leak" into "dies later", so all **14 os-lite receive loops** on the allocating form move to the `_into` API with one buffer hoisted out of the loop (abilitymgr, bundlemgrd, dsoftbusd's gateway, inputd, metricsd, packagefsd, pinched, rngd, sessiond, settingsd, statefsd, timed, vfsd, and updated's keystore retry loop). `scripts/check-ipc-bounds.sh` grows a rule that fails the build if the allocating receive returns to a service loop, and three more private copies of the 8 KiB frame cap (statefsd, keystored, vfsd) fold into `nexus_abi::IPC_PAYLOAD_MAX`.
- **`just input-flood` is a lane now**, in `test-all`: every other lane drives input politely, and that politeness is exactly what hid this. It asserts what must NOT happen — no `alloc-fail` from any service, and hidrawd still forwarding at the end.
- **The seam the user noticed is named at last.** Nothing in the proof manifest mentioned `apphost: dsl svc session.login ok`, `windowd: dsl login detected` or `windowd: session shell visible`, which is why the login → shell handoff could rot until a human tried it. All three are registered with what they prove. They are not yet REQUIRED: an automated lane has nobody to type a password, and the greeter's login is a Tap on a button, so requiring them needs the visible injector to drive a real login against a hit rect the greeter DECLARES — a screenshot-derived coordinate would rot the same way. Named so the next step is a step, not a rediscovery.
- Also recorded rather than changed blind: app-host's 512-byte `REPLY_BUF` sizes a STACK array at eight call sites, so folding it into the transport cap would put 8 KiB on the stack per effect call; the end state is one reusable heap buffer through the effect handlers.

### Changed - 2026-09-17 (TASK-0054C P3b: the payload tier, and ONE size bound with one owner)

- **A control message no longer touches the kernel heap.** `Message.payload` is a `Payload::{Inline{len, [u8; 32]}, Heap(Vec<u8>)}` instead of a `Vec<u8>`, and the send path's copy-in writes into the inline array directly rather than allocating first. Measured on the same profile, instrument first and tier second: `heap_allocs / sends` **1.000 → 0.276**, and `heap_allocs` is **1527** where the payload histogram's entire >32 B population is **1527** — not approximately, exactly. The final gate makes that an identity rather than a coincidence: across **all 12 of its windows**, in both workload families, `heap_allocs` equals the >32 B bucket sum EXACTLY, from two counters that know nothing about each other. A message allocates if and only if it does not fit inline, and the boot log says so. In that window 3996 allocate/free pairs disappeared, precisely the ≤ 32 B message count. The `visible` lane says it better still: 13 507 sends, `heap_allocs=1538` — **kernel allocations no longer scale with the boot at all** (0.114 per message there), they are pinned to its fixed work. Across the gate's lanes the figure lands between 0.114 and 0.465, the high end being the OTA bundle lanes and their ~1 KiB band.
- **What it costs, also measured.** `Message` grew by the inline array, and a `Message` is moved on every send, push, pop and error return, so the `KSELFTEST: ipc stats` line gained `kheap_used=` — the kernel heap bytes in use at the same fence, which until now only the OOM handler ever read. The price is **+10 592 bytes (+0.54 %)** of steady kernel heap: 2.65 bytes of standing memory per allocate/free pair removed. That number is in the boot log, not in an argument.
- **32 is the measured size, and RFC-0096's 64 is amended, not kept** (see the P3a entry: 13 windows, two workload families).
- **`E2BIG`: ADR-0054 applied to the size bound.** An oversize payload used to fail as `EINVAL` — userspace could not tell "your message is too big" from "you passed a bad pointer", the exact failure class ADR-0054 was written for. It is now `IpcError::TooBig` → `E2BIG` on the send-side trap, with the decode arm in `nexus-abi` and the four exhaustive `IpcError` matches it breaks (execd, statefsd, init, the selftest harness) extended. The receive-side check stays `EINVAL` (an out-buffer larger than any possible message is a caller bug, not an oversize message) and the endpoint byte budget keeps returning `NoSpace`. Boot-proven: `SELFTEST: ipc oversize rejected ok` sends `IPC_PAYLOAD_MAX + 1` real bytes and accepts only `TooBig` — success would fail the probe too.
- **One bound, one owner, checked mechanically.** `8 * 1024` was written four times as a private literal (`ipc_msg.rs`, `ipc_recv_v2.rs`, `ipc/endpoint.rs`, `selftest/mod.rs`) and was invisible to userspace. It is now `IPC_SHORT_MAX` / `IPC_PAYLOAD_MAX`, public in `nexus-abi` and enforced in the kernel. The kernel deliberately does not depend on `nexus-abi`, so the mirror is not left to memory: `scripts/check-ipc-bounds.sh` (in `just check`, with its own self-test) fails the build if the two values ever differ or if a private frame cap reappears.
- **Two IPC backends that compiled nowhere are deleted** — 557 LOC exporting the same public names as the live one, and the home of the last 512-byte frame ceiling RFC-0096 calls out. Proven dead before deleting: a `compile_error!` at the top of `os.rs` and `os_lite.rs` still built `just build-os-workspace`, `just diag` (host + os + kernel cfgs), `just build-kernel` and `cargo build -p init-lite` — the shipped init ELF, the one crate whose manifest suggested it might select the lite backend.
- **45 kernel host tests ran in no gate at all.** `just test-host` is `cargo test --workspace --exclude neuron`, and nothing else invoked `cargo test -p neuron`; run by hand it passed 45 tests nobody was watching. The plan for this package was "declare the payload module at the crate root so its host test runs" — it would have been fake-green by construction. `just test-kernel` now runs them, in the `test-all` chain and in CI's kernel job, and the count is **52**: the new ones include a counting `#[global_allocator]` proving the tier costs **0 allocations at `IPC_SHORT_MAX` and exactly 1 one byte above**. The proof was checked against a negative control — with the tier disabled, the test fails.
- `Message` moved out of `ipc/mod.rs` into `ipc/message.rs`; the module was at its structure-gate ceiling and a message is its own thing. LOC baseline 718 → 695.
- Proof: `just test-all` EXIT=0 over 10 lanes; `just check` EXIT=0 (with the new `ipc-bounds` gate); `just test-os smp1` EXIT=0; `just test-os visible` EXIT=0.

### Changed - 2026-09-16 (TASK-0054C P3a: the payload distribution, measured — and the copy that was already redundant)

- P3 was "build the inline tier at `IPC_SHORT_MAX = 64`". That number went into RFC-0096 before anything in the tree had measured what fraction of messages it would cover, so P3 splits: P3a measures, P3b builds against the result. Same method P1 established for the budget constants — numbers before assertions — applied to a constant that was about to be asserted.
- **The instrument.** `ipc/stats.rs` gains an eight-bucket payload-size histogram, recorded once per payload the kernel copies in, printed beside the existing stats line at the same telemetry op over the same window: `KSELFTEST: ipc payload hist (zero= le32= le64= le128= le256= le512= le1k= gt1k=)`. An average could not have answered the question, and the measurement shows why: the mean payload runs from 30 to 88 bytes across the windows — it tracks how much idle traffic a window spans, not what a message looks like.
- **The distribution is structural, and it is not a percentage.** Read over 13 windows from two workload families — the standard boot (smp1, headless, visible, reset, ota-downgrade, ota-tamper; 5505 to 22 285 payloads) and the OTA bundle lanes (flip, bundle, resume, delta, fallback; 7554 to 29 880) — one window would have been misleading and 13 are not. In the standard boot every bucket ABOVE 32 bytes is constant to a rounding error: `le64` is **exactly 160 in all eight windows**, the whole >32 B population is 1529 ± 5. That is the boot's fixed work; everything that scales with the window is ≤ 32 B (3978 → 20 755, i.e. **72.3 % to 93.1 %** of all messages). The OTA bundle lanes shift the fixed part without changing the shape: `le64` becomes 526–531 and the 513–1024 B band grows to ~1750 messages of bundle streaming, so ≤ 32 B is 53.5–63.6 % there.
- **So `IPC_SHORT_MAX` is 32, and RFC-0096 is amended with the numbers.** A 32-byte tier covers every message that scales, in both families. Raising it to 64 does not buy a percentage — it buys a fixed 160 messages per standard boot (0.7 to 2.9 points) or ~530 per OTA bundle boot (1.8 to 7.0 points), for twice the inline footprint in every `Message`, a value moved on every send, push, pop and error return and held in `VecDeque`s across 384 endpoints. The 513–1024 B band that dominates the OTA lanes is the argument for the VMO bulk path, not for a bigger inline tier.
- **The redundant copy is deleted, and it needed no constant at all.** `sys_ipc_send_v1` built its `Message` from `payload.clone()` "in case the attempt fails". The attempt cannot need it: the retry loop has no `continue`, and `Router::send_returning_message` already hands the whole `Message` back as `Err((IpcError, Message))`. The payload moves in now, and the instrument proves the result exactly: the histogram total equals `heap_allocs` in all 13 windows, which is what "one kernel heap allocation per payload" means — it was 2.000 per message in every run from P1 until this package. `copies / sends` falls by ~1.0 per message (3.12–3.38 → 2.05–2.64), precisely the copy removed. Unlike absolute totals (see the P2-c correction), those per-message ratios hold in every window.
- A by-product of the same pair of counters, recorded for P3b and P4: `heap_allocs` (and the histogram total) exceed `sends` by exactly 11 in each of the five OTA bundle lanes and by 0 everywhere else. Those 11 are messages the kernel copied in and then failed to enqueue — the failed-send count, for free, with no new counter.
- Proof: `just test-all` EXIT=0 over 10 lanes; `just check` EXIT=0; `just test-os smp1` EXIT=0 with the marker set diffed against the last P2-f boot — 264 → 265 distinct markers, the ONE addition being `KSELFTEST: ipc payload hist`, nothing lost, 213 `ok` markers in both, FAILs only the allow-listed dsoftbus pair; `just test-os visible` EXIT=0, pixel proof 31.76. The new marker is registered in the proof manifest (`markers/end.toml`), in the harness' expected sequence and in `docs/testing/os-markers.md`, where it carries the reason it exists and no verdict.

### Changed - 2026-09-16 (TASK-0054C P2-f: statefsd takes the rule too — the invariant has no exception left)

- statefsd answers exactly the senders that moved a reply capability, as logd has since P2-c and metricsd since P2-e. Its shared response queue now has no writer and no reader.
- The three blockers the P2-e seed named were smaller than feared. The selftest statefs ladder is ONE helper (`statefs_send_recv_deadline`), not fifty edit sites — its ~30 callers keep their signatures. dsoftbusd's remote-statefs proxy is one function. And the `demo.minidump` payload, the one that looked like it needed hand-written RISC-V, needs no new instruction at all: its `MsgHeader` is built at COMPILE time, so the moved slot number and the `CAP_MOVE` flag are constants in the generated image; execd grants it a private endpoint the same way it mints the app event and timer channels.
- Two more cap-less statefs clients turned up that the survey had missed, and the boot found both: the harness' bootctl persist probe was a second hand-rolled copy of the statefs exchange (it now calls the one helper), and init's supervision persist sent cap-less and read statefsd's shared queue (it now uses the ask inbox P2-d gave it).
- Both statefsd route declarations flip `SharedResponse` → `ReplyInbox`. The request endpoint is unchanged — init's `request_ep` falls through to the server pair — only the RECV moves to the caller's own inbox.
- **P2-c's metricsd exception is closed.** The retention writes move no capability, so no ack exists and nothing can rot. "A reply inbox sees only awaited replies" now holds with no exception.
- Proof: `just test-all` EXIT=0 over 10 lanes; `just check` EXIT=0; `just test-os smp1` EXIT=0 with the marker set IDENTICAL to P2-c, P2-d and P2-e (209 `ok`, 65 KSELFTEST, total_ms 1256, FAILs only the allow-listed dsoftbus pair); `just test-os visible` EXIT=0, pixel proof 31.76. The boot is the witness for the whole chain in one log: `execd: minidump statefs route granted`, `child: minidump start`, `execd: minidump written` — the hand-assembled payload's PUT with a moved cap — and both `drop reply (no cap moved)` lines. Two cap-less clients the survey had missed were found BY the boot (the harness' bootctl persist probe and init's supervision persist) and fixed before this run.

### Fixed - 2026-09-16 (TASK-0054C P2-e: a server answers exactly the senders that moved a reply cap — two armed wedges)

- This package was seeded as "a one-way statefs write op". The survey that was supposed to confirm the design found something better and two live defects instead. The idea behind a one-way write is "do not make a client await what it does not need", and its best realization is not a new wire op but the rule logd adopted in P2-c.
- **metricsd adopts the rule, and that closes an armed wedge.** bundlemgrd's fire-and-forget counters were the only cap-less senders to metricsd; metricsd answered them on its OWN response endpoint with a `Wait::Blocking` send; and nothing in the tree reads that endpoint. Every one of those acks piled up in an 8-deep queue, and the next one would have blocked the metrics sink for good. metricsd now records the update and drops the response (`metricsd: drop reply (no cap moved)`, once).
- **statefsd's cap-less reply was doing the exact opposite of what its own comment says.** The comment reads "Drop IMMEDIATELY on a full queue — a timeout here multiplies into seconds of store deafness"; the code was `Wait::Blocking`. The clock sweep (TASK-0324 P7-d, `e70091b2`) flipped it from `Wait::NonBlocking` and left the comment standing. That is the 0049B wedge armed in the store every service depends on, and it is not a clock — a non-blocking send there drops a reply nobody waits for, which is the whole point. Restored.
- **The metricsd exception's cause, measured.** P2-c recorded that awaiting statefsd from metricsd deadlocks, because statefsd's quota gate waits on metricsd from inside its PUT handler. The chain is real but cannot close today for ONE reason: no `statefsd → metricsd` route is declared, so the deny counter's route ask fails and it latches itself off after one attempt. That was an accident of the topology, so it is now a rule — `test_reject_route_that_would_close_the_metrics_wait_cycle` fails the build for the three services that flush a `DenyCounter` from inside a request handler (statefsd, policyd, ingressd).
- The dead `Option<reply inbox>` is deleted from `StatefsClient` and `MetricsClient`: `None` is unreachable in every OS build, and an unresolvable `@reply` is now a construction failure, so the shared-endpoint fallback cannot come back.
- The selftest `updated` reply pump is ONE waited exchange on its dedicated pair. Its 256-frame non-blocking pre-drain of the harness' SHARED `@reply` inbox — which consumed and discarded other probes' awaited replies — is gone, with the `VecDeque` stash, a second pre-drain, and ~170 threaded parameter positions across the OTA probe chain.
- Still open, seeded as P2-f: statefsd cannot adopt the rule yet. Three live cap-less clients read its shared response endpoint — the selftest statefs ladder (~50 call sites, ~15 required markers), dsoftbusd's remote-statefs proxy, and the `demo.minidump` child, whose IPC is hand-assembled RISC-V in a `build.rs` with a zeroed message header.
- Proof: `just test-all` EXIT=0 over 10 lanes — including all four OTA lanes, which is where the rebuilt reply pump had to hold; `just check` EXIT=0; `just test-os smp1` EXIT=0 with the marker set IDENTICAL to P2-c and P2-d (209 `ok`, 65 KSELFTEST, total_ms 1255, FAILs only the allow-listed dsoftbus pair) and `metricsd: drop reply (no cap moved)` in the log — the boot's own witness that the cap-less path is real and no longer queues into the wedge; `just test-os visible` EXIT=0, pixel proof 31.76; `cargo test -p nexus-service-topology` 11 passed including the new wait-cycle guard.

### Changed - 2026-09-16 (TASK-0054C P2-d: one correlation model — `nexus_ipc::reqrep` deleted)

- `nexus_ipc::reqrep` is gone: `NonceGen`, `ReplyBuffer`, `FrameStash` and `recv_match` with it. Correlation on a shared inbox is one predicate handed to `exchange::call_matching`; on a private, sequential inbox it is `call_into` and no predicate at all. Every hand-rolled `cap_clone` + `MsgHeader CAP_MOVE` + `ipc_send_v1` + `ipc_recv_v1/v2` client pair is on `exchange` — 44 `ipc_hdr::CAP_MOVE` occurrences in 28 files are down to 9, and 8 of those are server-side flag reads (P5) plus the one documented metricsd exception.
- **init's outbound asks have their own inbox.** `pol_ctl_route_rsp` carried policyd's verdicts AND init's bootctld, bundlemgrd and updated answers. Its four CAP_MOVE readers stashed a frame they did not recognise; its two policyd readers failed CLOSED on one — a route ask returned "deny" and an MMIO capability check aborted the boot, both caused by an unrelated protocol. init mints a second endpoint from the factory it already holds, so each reader sees only its own protocol and the stash has nothing left to park.
- Two forms complete `exchange`'s send matrix, each for a case the inventory turned up rather than for symmetry: `send_call` starts an exchange whose answer is collected later (execd loads the ELF while bundlemgrd streams the payload into the armed VMO; settingsd keeps serving while statefsd commits a put) — it is `call_into` without the wait, so the ack is still read, just not on the next line. `send_with_cap_nonblocking` is a cap-moving registration the caller RETRIES rather than waits out: windowd registers its settings watches from the compositor loop, where waiting on settingsd's queue would stall the frame the user is looking at.
- Deleted with the model: rngd's `ReplyBuffer` threaded through four signatures for a call site that ignored it, keystored's through eight for one, execd's provably-always-empty one, keystored's `extract_shared_nonce_u32` (it existed only to key the stash), the selftest's `recv_large` wrapper, `updated`'s `send_waited`, the reset probe's second bootctld transport (a 2 s deadline around a non-blocking send that reused ONE reply-cap clone across every retry and never closed it), and four more spin budgets in the harness' logd probes.
- Two `cap_close` calls on the SUCCESS path of a CAP_MOVE went with the abilitymgr exchanges that carried them, and one in the harness' logd stats probe. `ingressd`'s `PeerClosed → NetErr::Timeout` mapping is now `NetErr::Closed`: the peer is gone, not slow, and the `Timeout` name had been a lie since the deadline left.
- Gate: `check-wait-not-poll.sh` rule 1 covers the correlation model too (`ReplyBuffer`, `FrameStash`, `NonceGen`, `recv_match`), with its own fixture. RFC-0019's contract stands and its mechanism is marked superseded by RFC-0096, with the three reasons the buffer went recorded there.
- Proof: `just test-all` EXIT=0 over 10 lanes; `just check` EXIT=0 (rule 1 with the new fixture; structure/slot/init-sync at zero); `just test-os smp1` EXIT=0 with the marker set IDENTICAL to P2-c (209 `ok` markers, 65 KSELFTEST, total_ms 1250, FAILs only the allow-listed dsoftbus pair) — init boots on its new ask inbox; `just test-os visible` EXIT=0, pixel proof diff vs splash 31.77. Stable measurement across four runs: exactly 2.000 kernel heap allocations per message, 3.12 payload copies per message.

### Changed - 2026-09-16 (TASK-0054C P2-c: one send primitive; only awaited replies on a reply inbox)

- `nexus_ipc::exchange` gains the two forms service code was hand-rolling around: `send_with_cap` (the moved cap is DATA — a VMO, a push channel — never a reply inbox, so nothing is awaited and nothing can rot) and `send_nonblocking` (a fire-and-forget frame that moves NO cap). `KernelClient::send_with_cap_move(_wait)` is deleted with all 23 of its callers; `SlotPair` is re-exported from `nexus-ipc`, so a caller of the ONE request/reply API needs only that crate.
- **The invariant: a reply inbox sees only awaited replies.** Four sends moved a reply cap whose ack nobody read, onto inboxes shared with real exchanges. `nexus-log`'s logd sink (bound by six processes) and statefsd's and policyd's audit appends now move no cap — logd journals the record before it decides where to reply and answers only a sender that moved one. `nexus-log`'s `drain_reply` (four frames of any kind, off an inbox whose exchanges it does not own), policyd's 8-frame pre-drain and the IPC soak probe's stray-reply drain go with them: nothing drains an inbox blind any more.
- The fourth site, metricsd's retention writes, is the ONE documented exception and stays as it is, because both fixes are closed today and the second one was measured: sending without a reply cap makes statefsd answer on its shared response queue with a BLOCKING send (the 0049B wedge, in the store everyone depends on), and AWAITING the status deadlocks — statefsd's quota gate runs inside its PUT handler, a deny flushes `quota_denies_total` through `nexus_metrics::DenyCounter`, and that flush waits for metricsd's answer. The fix is a one-way write op in the statefs protocol (a wire change) and is handed to P2-d; the reason is recorded at the call site.
- Two live defects fall out, not just a future risk: `updated` read a stale logd ack as its bundlemgrd answer (`reply-malformed`), and dsoftbusd's remote proxy took the FIRST frame off its shared inbox and shipped it to the remote peer as the service answer — its own `proxy samgr rsp head ns` diagnostic was the witness. Both legs now wait for the frame carrying their protocol's magic.
- dsoftbusd has ONE netstack RPC again. The two divergent `rpc_nonce` bodies (a 500 ms `nsec()` deadline in one, a 200 000-iteration spin in the other, plus a `Wait::NonBlocking` request send that turned a momentarily full netstackd queue into a silently lost RPC) are one `exchange::call_matching`; the `ReplyBuffer<16, 512>` that parked the replies those budgets abandoned is gone from all eight files that threaded it, because nothing abandons a reply any more.
- The harness answers six services into ONE inbox, so every selftest exchange on it is `call_matching`: the four netstackd probes (their 3 s deadlines and 5 000-spin budgets deleted with the poll), the QUIC transport probe, the keystored cap-move probe, the windowd visible-state fetch and the four samgrd exchanges that took whatever frame arrived. `local_addr` and the visible-state fetch were reading bytes out of whatever protocol was queued.
- One boot found the rule's last hole: the harness asked logd for its record count with a PLAIN send and read the answer on logd's own shared response endpoint — the one request in the tree that did — while being a byte-for-byte duplicate of `logd_stats_total`, which asks the same op over the CAP_MOVE reply inbox. The duplicate is deleted and its caller uses the real one, so logd's rule is uniform: it answers exactly the senders that moved a reply cap. (Symptom: the policy phase hung waiting for a reply that no longer existed — the marker ladder caught it.)
- Also deleted: `statefs::client`'s second, host-style `send_and_recv_raw` arm (unreachable — it could only be selected where the crate's own `compile_error!` already fails the build), dsoftbusd's `extract_netstack_reply_nonce`, the remote proxy's dead `_reply_send_slot`/`_reply_recv_slot` parameters, and three `cap_close` calls on the SUCCESS path of a cap CAP_MOVE had already consumed (a slot-reuse hazard; the error-path closes moved inside `exchange`, and two more live in the hand-rolled pairs P2-d takes).
- Gate: `check-wait-not-poll.sh` rule 1 covers every deleted IPC form, not only the spin helpers — `send_with_cap_move(_wait)` joins the list with its own fixture. LOC baseline shrunk in ten files, and gpud's `virtqueue.rs` leaves the baseline entirely.
- Proof: `just test-all` EXIT=0 over 10 lanes; `just check` EXIT=0 (wait-not-poll rule 1 with the new fixture; structure/slot/init-sync at zero); `just test-os smp1` EXIT=0 with the marker set IDENTICAL to the last P2-b green run (209 `ok` markers, 65 KSELFTEST, total_ms 1256, FAILs only the allow-listed dsoftbus pair); `just test-os visible` EXIT=0, pixel proof diff vs splash 31.76. Measured on P1's own instrument, same profile: `sends=5401 heap_allocs=10802 copies=17473 copy_bytes=1694581 wake_ipis=0 handoff_miss=5064` against P2-b's `5601 / 11202 / 18903` — **200 fewer messages, 400 fewer kernel heap allocations and 1430 fewer payload copies per boot**, which is exactly the unread acks and the blind drains this package deleted. Run-to-run variance is real (one P2-b run read 13249 sends), so this is a comparison of two like runs, not a budget. `SELFTEST: ipc bench (rt=242us n=64)`.
- **Correction (2026-09-16, P2-d):** the "200 fewer messages, 400 fewer allocations, 1430 fewer copies per boot" above does not hold. Four smp1 runs across P2-b, P2-c and P2-d read `sends=5601`, `13249`, `5401` and `13961` — bimodal, independent of the package, with byte-identical UART logs between the 5401 and 13961 runs. `KSELFTEST: ipc stats` counts a WINDOW (reset at `sched_telemetry` OP 5, printed at OP 4), so its absolute totals scale with how much idle background traffic the window happens to span, and a 200-message delta sits far inside that noise. What IS stable across all four runs is the per-message ratio: **exactly 2.000 kernel heap allocations per message** in every run, and 3.12–3.38 payload copies per message drifting with the traffic mix. P2-c's real result is the invariant and the two live defects it fixed, not a message count. P4's budget must be calibrated from the ratios, not from the totals — and the window needs a defined span before any total is asserted (noted for P4).

### Changed - 2026-09-15 (TASK-0054C P2-b: every pacing and watchdog wait is a kernel timer on a declared notify pair; rule 4 at zero)

- `nexus_ipc::timer` is the ONE way a service paces itself or bounds a device: `NotifyTimer` (a kernel one-shot or periodic timer bound to a declared notify endpoint — arm at a deadline, drain, wait for the fire) and `Waitset` (block on declared members, no deadline). The four inline copies of that code (inputd, settingsd, app-host's clock, gpud's frame clock) are on the helper; `app-host/src/probe/timer.rs` is gone.
- Topology: `NamedSlot::DeviceWatchdogRecv/Send` beside `TimerNotifyRecv/Send`; timer pairs declared for execd, hidrawd, ingressd, netstackd and the selftest harness, device-watchdog pairs for gpud and virtioblkd. init mints and pins every declared timer endpoint from the declaration (`pin_declared_timers`), owned by the service, init's cap closed at once — the three bespoke `*_timer_ep` fields, their mints and `timer_notify_ep()` are deleted. The harness's slot table moved to `slots/selftest_client.rs` (structure gate).
- The last raw `deadline_ns` sites are gone: policyd waits on ONE waitset over its server endpoint and init's two control channels (the 5 ms timed park that doubled as their polling clock is gone); ingressd and the netstackd facade run their service/poll cadence on a periodic timer beside the server endpoint; hidrawd's hot-plug re-probe sleeps on a one-shot; execd's recv-wake probe uses a one-shot on a waitset as its FAIL witness (four deadlines → one instrument, the death-wake step reads the kernel's EOF latch through the waitset); the selftest's settings-watch event witness and settle are timer waits; gpud's ring-buffer wait and virtio-blk's completion wait are bounded by a device watchdog on a waitset beside the IRQ endpoint (lost-IRQ recovery and `virtio-blk: timeout` fire from the watchdog's frame, never from a clock compare; the poll fallbacks are bounded by the same timer). ingressd's 10 s slot-presence poll is deleted (declared slots are pinned before resume).
- **KERNEL (approval used):** the waitset EOF latch (TASK-0324 P8) is consumed when a receiver OBSERVES an empty queue — no longer by dequeuing a frame. A peer that writes and dies leaves its frames and the latch; clearing on the frame's receive left a waitset blind to the death (execd's recv-wake probe: the child's last reply was received, the latch went with it, the death-wake step never saw the endpoint ready — only a blocking EOF-opted receive, which runs the live scan, did). Found by the probe's move onto the waitset; `SELFTEST: exec child blocking recv wake ok` and `SELFTEST: exec child eof on exit ok` are now REQUIRED by the harness (they were emitted but never gated — the −1 in P2-a's count went unnoticed).
- Gate: `check-wait-not-poll.sh` rule 4 — the `deadline_ns` argument of `ipc_send_v1`/`ipc_recv_v1`/`ipc_recv_v2`/`waitset_wait` is the literal `0` fleet-wide (fixture: a bounded recv is caught, waited forms are clean).
- Proof: `just check` EXIT=0 (`check-wait-not-poll.sh` at zero incl. rule 4 — zero raw IPC deadlines fleet-wide; structure gate with the LOC baseline shrunk: policyd 1119→1108, execd 1463→1289, gpud virtqueue 706→593, inputd, app-host, orchestrator smaller); `cargo test -p nexus-service-topology` 10 passed (incl. `test_reject_slot_in_reserved_range`), `cargo test -p neuron --lib` 45 passed, `cargo test -p nexus-ipc` 31 passed; `just test-os smp1` 213 ok / 41 KSELFTEST / total_ms 1258 — `blk: watchdog on`, `SELFTEST: exec child blocking recv wake ok` and `SELFTEST: exec child eof on exit ok` (both now required), no `init: timer-notify FAIL`, no `FAIL` outside the dsoftbus pair; `just test-os visible` EXIT=0, pixel proof diff vs splash 31.76, total_ms 1264; `just test-all` EXIT=0 over 10 lanes. The bench reads rt=239 µs (smp1) / 247 µs (visible); the stats line is unchanged in shape (5601 sends, 2.0 allocs and ~3.4 copies per message, 0.93 hops per message).

### Changed - 2026-09-15 (TASK-0054C P2-a: clocks out of request/reply; the clock-bound wait forms deleted)

- `nexus_ipc::Wait` has no `Timeout` variant any more — clocklessness by type (RFC-0093 §7). `budget.rs` is the route ask + the raw blocking send: `Clock`/`OsClock`/`HostClock`, `deadline_after`, `remaining`, `send_until`, `recv_until`, `recv_matching_until`, `send_budgeted`/`recv_budgeted` (module and `raw::`) and `raw::recv_blocking` are deleted; `connection.rs` (`Connection`/`Transport`, no consumer), `reqrep::recv_match_until` and the allocating `exchange::call` (+ `MAX_REPLY`) are deleted; `KernelClient`/`KernelServer` pass the literal `0` deadline on every syscall.
- app-host: `svc_call.rs` is `exchange::call_into` over the child's `@reply` inbox — the 8-frame stale-reply drain, `SVC_DEADLINE_NS`, the per-call `budget_ns` and the `send_fire_and_forget` deadline are gone (the drain only ever compensated for the deadline beside it). The DSL's `timeoutMs:` argument is ignored by the host and handed to TASK-0077B for removal from the language. imed's `set_setting` is one exchange. windowd's `Delivery::deadline_ns()` is `parks()`: a client-bound send parks until the client drains or dies (the 16 ms / 250 ms bounds only chose between two parks).
- selftest-client: `net_rpc`/`expose` are `exchange::call_matching`, the four `exchange::call` sites are `call_into`, the bootstrap round trip waits; `ipc_deadline_timeout_probe` and `SELFTEST: ipc deadline timeout ok/FAIL` are retired (no userspace wait carries a deadline; the kernel's deadline semantics stay covered by its own tests).
- Gate: `check-wait-not-poll.sh` rule 1 retires every deleted name (incl. `Wait::Timeout`), rule 3 is absolute (no transport file excluded). The remaining raw non-zero `deadline_ns` sites (ingressd/netstackd/policyd/hidrawd parks, gpud/virtio-blk device watchdogs, execd's probe witness, the selftest settle) are pacing and watchdog waits, listed for P2-b (timer-notify pairs + rule 4).
- Proof: `just check` EXIT=0 (`check-wait-not-poll.sh` absolute: no retired name, zero polls, zero clock-bound forms; structure/slot/init-sync gates at zero); `cargo test -p nexus-ipc` 31 passed (host); `just test-os smp1` 213 ok / 41 KSELFTEST / total_ms 1257 — the −1 is the retired `SELFTEST: ipc deadline timeout ok`; `just test-os visible` EXIT=0, pixel proof diff vs splash 31.76, total_ms 1275; no `apphost: svc reply desync` line in any lane; `just test-all` EXIT=0 over 10 lanes. Observed, not asserted: `SELFTEST: ipc bench` reads rt=238/248 µs in these runs vs 209 µs in P1 with the kernel and the exchange untouched (the instruction stream before the bench changed — the soak no longer runs the deadline probe); P4's budget is calibrated from a window, not one run.

### Added - 2026-09-15 (TASK-0054C P1: the IPC path as numbers before any budget is claimed)

- **KERNEL (approval used):** `ipc/stats.rs` (declared at the crate root as `ipc_stats`, host-unit-tested like `ipc_eof`) counts the request/reply path over the steady-state window — messages accepted, kernel heap allocations for payloads, payload copies and their bytes, receiver wakes that crossed a hart, and every receiver wake as a handoff miss (no direct handoff exists before P4). `sched_telemetry` OP 5 resets it with the BKL budgets; OP 4 prints `KSELFTEST: ipc stats (sends=… heap_allocs=… copies=… copy_bytes=… wake_ipis=… handoff_hit=0 handoff_miss=…)` next to the BKL budget line.
- selftest-client `ipc_kernel` phase: `SELFTEST: ipc bench (rt=<n>us n=64)` — 64 exchanges over the ONE exchange (`exchange::call_into`: two traps, moved reply cap, EOF-opted wait) against samgrd's ping, every reply checked; `nsec()` measures, no wait is bounded by it. Both markers are numbers, not verdicts: they calibrate the constants RFC-0096 asserts in P4. Registered in the proof manifest (`ipc_kernel.toml`, `end.toml`) and documented in `docs/testing/os-markers.md`.
- Zero-copy baseline (user direction 2026-09-15, RFC-0096 §"Copies" / ledger D7): today a non-empty message costs the kernel two allocations and three payload copies (user → heap, heap → heap clone, heap → user). Ground truth recorded in the ledger: Cap'n Proto is not the OS IPC control plane (ADR-0038/0051 measured and rejected it for tiny frames) but IS the zero-copy data-plane reader, boot-proven in `updated`'s OTA chain (`vm_map` RO + `read_message_from_flat_slice_no_alloc` over the mapped VMO); the fleet's VMO contract (consumer-allocated VMO as the moved cap, payload first / header last, consumer maps, oversize `E2BIG`) is the bulk rule RFC-0096 references instead of reinventing.
- Proof: `just check` EXIT=0; `just lint-kernel` clean; `cargo test -p neuron --lib ipc_stats` 1 passed; `just test-os smp1` 214 ok / 41 KSELFTEST / total_ms 1257 — `SELFTEST: ipc bench (rt=209us n=64)`, `KSELFTEST: ipc stats (sends=5700 heap_allocs=11400 copies=17665 copy_bytes=1690977 wake_ipis=0 handoff_hit=0 handoff_miss=5172)` (exactly 2 allocations per send, ~3 copies per send, 0.91 runqueue hops per send on one hart); `just test-os visible` EXIT=0 (pixel proof ok, diff vs splash 31.76, total_ms 1277) with the same numbers — `rt=209us`, `sends=5696 heap_allocs=11392 copies=17653 copy_bytes=1692801 wake_ipis=0 handoff_miss=5145`; `just test-all` EXIT=0 over 10 lanes; the two markers are required by the harness (`expected_sequence`) and re-proven by a `just test-os smp1` run after the list change.

### Changed - 2026-09-15 (TASK-0054C P0: IPC contract v2 seeded; ledger rewritten to the end state after review)

- Sub-80 Phase 2 starts with a new per-task process: the idea behind a task is checked against today's code, the ledger is rewritten to the end state, then the task is built, proven green and pushed before the next one is planned.
- TASK-0054C reviewed: the idea (bounded, allocation-free request/reply as one trap per side with direct handoff, bulk over VMO, budgets as numbers) stands. End-state rewrite 2026-09-15: `ipc_call` (58) + `ipc_reply_recv` (59) with a commit point, a completion state the peer fills, copy-out on the waiter's own return, a direct-handoff rule, no deadline argument, a 64-byte inline tier with zero kernel heap and an 8 KiB cap with `E2BIG`; userspace consolidated onto ONE client exchange and ONE server loop FIRST (P2) so the kernel seam flips in one file per side (P3–P5). RFC-0096 (Draft) extends RFC-0026 and amends RFC-0005's deferral paragraph; ADR-0064 (Proposed) records the one decision; the three-lens architecture-review verdict is in the ledger.

### Changed - 2026-09-15 (TASK-0324 P9: eight consecutive proof boots — TASK-0324 COMPLETE)

- Eight consecutive `just test-os visible` boots (the `just start` environment: virgl, a real
  display) each passed the marker ladder AND the pixel proof: 8/8 boots EXIT=0, pixel diff vs splash 31.76–32.74, boot total_ms 1274–1276. No `FAIL` outside the
  allow-listed dsoftbus pair (single-VM profile, no peer). `just test-all` EXIT=0 over 10 lanes
  on the same tree (P8).
- Closure: RFC-0093 → Implemented (Phases 0–9 ✅, the checklist closed); the task ledger's P5
  and P6 rows carry their delivered sub-packages (they were complete on 2026-09-12/14) and
  the task is Done. Final progress: P0 build truth + pixel lane · P1 contract · P2 `@ready` ·
  P3 routing v2 · P4a–f ONE topology crate (191 → 0 positional slots) · P5a–c stage fence ·
  P6a–d handoff v2 · P7a–d waits without clocks (gate at zero) · P8 init without clocks ·
  P9 8/8 boots — every package proven by `just test-all` in its own run.

### Changed - 2026-09-15 (TASK-0324 P8: init without clocks; closure docs, LOC baseline, gate over init)

- **init's exchanges are waited** (the answer or the peer's death, RFC-0079 EOF on init's own
  reply endpoint): the three policy checks (route / cap / exec), the MMIO grants (one policy
  exchange each — the 1 s retry loops with `yield_()` are gone; an unanswered authority is
  `mmio policy unavailable`, fail-closed), the RTC grant to timed, the bundlemgrd slot switch,
  updated's health/status, the bootctld boot-attempt handshake (20 × 500 ms → one exchange) and
  the supervision-persist statefs exchange.
- **The responder waits on ONE waitset without a safety net**: every control channel plus
  init's own timer-notify endpoint (`ResponderClock`: a self-minted endpoint, a kernel one-shot
  armed at the earliest scheduled respawn — `SupervisedChild::due_ns`,
  `Respawner::next_due_ns`, the fault probe's — and disarmed otherwise). A child's death
  reaches the waitset through the kernel's EOF latch on that child's control endpoint.
- **KERNEL (approval used):** the EOF latch is set whenever no foreign sender remains, whether
  or not a sender was ever seen — the receive that follows still decides EOF by the live rule;
  the latch only ends a waitset wait, so a supervisor learns of a child that died before it
  ever wrote.
- Gate: `check-wait-not-poll.sh` now scans `source/init` too (zero polls, zero clock-bound
  forms fleet-wide, init included). `config/loc-baseline.txt` ratcheted down to the real sizes
  (24 entries; `responder_clock.rs` split out under the 600-line limit).
- Docs closure: RFC-0069 → Implemented (the manifest is `nexus-service-topology`, §4's stages
  are the RFC-0093 §3 fence), RFC-0013 (readiness = `@ready`, RFC-0093 §2), ADR-0041 (decision
  stands, mechanism = the reveal handshake + `FrameClock`), ADR-0050 → Accepted/implemented
  (P6-a). CI parity RECORDED: CI runs `headless` + `ci-os-smp`; `just test-all` runs smp1,
  reset, visible and the seven OTA lanes — the `visible` lane needs a GL host, so CI cannot
  carry the pixel proof; the lane matrix difference stays documented, not hidden.
- Proof: `just check` green (structure gate after the split); `just test-all` EXIT=0 (10 lanes: smp1 visible reset ota-flip ota-bundle ota-bundle-resume ota-bundle-delta ota-tamper ota-downgrade ota-fallback); smp1 214 ok / 41 KSELFTEST, `SELFTEST: supervision restart ok`, `crash-loop cap ok`, `init: service restarted name=pinched` ×2, `mmio policy deny ok`, boot `total_ms=1257`; visible pixel proof diff 32.72; `check-wait-not-poll.sh` zero fleet-wide incl. init.

### Changed - 2026-09-14 (TASK-0324 P7-d: no clock decides any wait — timer-notify pairs pace, EOF reaches waitsets, the payload handshake answers, the login is in the first revealed frame; both ratchets at zero)

- **The reveal frame contains the login** (TASK-0065B, RFC-0093 §5 amended): windowd sends
  `OP_REVEAL` only when the desktop is complete AND the session's desktop surface (the
  greeter, or the shell of an active session) has presented its first frame
  (`present_acks::RevealGate`, host-tested: `test_reject_reveal_before_session_content`,
  `test_reject_reveal_before_display_complete`). The race P6 recorded is closed by
  construction: with P7-c's faster loop the bare wallpaper had won it every boot (pixel
  proof `diff vs splash 0.02`); now the greeter is in the revealed frame every boot
  (`diff 31.76`). The stage order of §3 is untouched — `DisplayReady` still precedes
  `SessionStart`; the REVEAL is a later, content-backed event.
- **Timer-notify pairs (kernel one-shot timers on a waitset) replace every recv timeout.**
  `NamedSlot::TimerNotifyRecv/Send`, declared per service (`slots::{inputd,settingsd,gpud}::
  TIMER_*`, app children `slots::app_child::TIMER_*` minted by execd), pre-minted and pinned by
  init like the watch channels. inputd (16 ms tick → one-shot at the wheel-indicator expiry /
  the throttled pointer push), settingsd (50 ms persist tick → one-shot at the PUT floor or
  backoff; a PUT in flight ends with statefsd's answer or its death — `REPLY_TIMEOUT_NS`
  deleted), gpud (the splash/build-up `SPIN_DEMO_PERIOD_NS` recv deadline → `FrameClock`, a
  synthetic vblank on a device without one, disarmed once revealed), the app-host (the 12 ms
  animation self-pace deleted — frame pulses are requested with WAITED sends and carry every
  animation; the minute clock is a one-shot timer on the app's own pair; `event_wait` gone).
- **KERNEL (approval used): peer death reaches waitset waiters.** The last-peer scan latches
  `eof_pending` on the endpoint when it decides EOF; `waitset_wait` counts a latched member as
  READY (the waiter's EOF-opted non-blocking receive then reports `PeerClosed`); a send to the
  endpoint or any receive from it clears the latch (the live scan stays the truth). Router
  host test `eof_latch_is_cleared_by_a_send_and_by_the_receiver`. Without it a closed window
  could never reach an app parked on a waitset.
- **The payload handshake is a reply, not a header poll.** `OP_ARM_VMO` (nexus-wire
  `bundlemgrd`, host-tested) moves the destination VMO first; `GET_PAYLOAD` /
  `GET_BUNDLE_ELF` / `GET_INDEX` / `GET_FILE_VMO` carry a reply cap and answer
  `[status, len]` AFTER the header write (`decode_payload_done_rsp`; a VMO op without an
  armed VMO answers `PAYLOAD_STATUS_NOT_ARMED`). bundlemgrd keeps one armed VMO per KERNEL
  sender identity (`armed_vmo::ArmedVmos`, bounded 8, `test_reject_take_by_another_sender`,
  `test_reject_arm_beyond_capacity`). init's spawner, execd (which now waits for the answer
  BEFORE resuming the child) and packagefsd (declared legs, no route ask) wait for it; the
  app-host reads the completed header ONCE — the 200 000-yield header polls and the 8 s
  payload budget are gone.
- **init pins before it resumes.** The cap-distribution pass (`wire_services`) runs BEFORE
  `resume_core`: every service holds its declared legs and its timer-notify pair the moment it
  first runs (`pin_timer_notify` runs for bespoke and generic arms alike). bootctld attaches
  its record ONCE at start-up (the 8 × 1 s retry cadence hid a leg pinned after the task ran).
- **logd renders its subject verdicts on an EVENT** — init appends `stage / shell-visible`
  through the ONE log sink when the fence reaches `shell-visible` — instead of a 1 s
  quiet-period timeout; evidence spill runs while work is owed (non-blocking look, blocking
  otherwise), never on a clock. metricsd/statefsd replies wait for queue space; their error
  arms no longer yield.
- **The last poll-shaped waits are waited exchanges**: abilitymgr (registry + session gate on
  declared legs; its own server pair no longer asked for), samgrd + dsoftbusd logd probes (ONE
  `call_matching`), imed (settings + statefs), ingressd (`rpc` without deadlines), updated
  (vfsd/bootctld legs declared, `send_waited`), execd's recv-wake probe (its deadline-bound
  receives stay: they are the proof instrument; the wiring wait and the ping send loop are
  gone), the recv-wake child, dsoftbusd's remote proxy (6 timeouts, 2 polls), and 14 harness
  probes (bootctl, bundlemgrd, execd, policyd, samgrd, updated health/reply pump, icmp ping,
  block-gate deny, reset). `resolve_pinched_budgeted` → `resolve_pinched` (a name, not a
  budget). The transitional forms `nexus_ipc::budget::send_budgeted/recv_budgeted/raw::*_budgeted`
  and `reqrep::recv_match_until` keep only their transport-internal callers; `raw::send_blocking/
  recv_blocking` and `reqrep::recv_match` are the clock-free forms.
- **The harness takes its declared routes.** `route_with_retry` returns the DECLARED slots
  (pinned before the harness runs, P4f-5); only the routing phase still asks init's responder
  and cross-checks the answer against the declaration (`route_checked`, the `SELFTEST: ipc
  routing <svc> ok` proof). ⭐ FOUND: every runtime ask made init run a policy exchange whose
  bounded wait reported `!route-deny … (policy unavailable)` under load (an `ota-bundle` lane
  lost `SELFTEST: ime v2 candidates ok` to it) — init's own clock-bound waits are the P8 item.
- **Gate at zero.** `check-wait-not-poll.sh` no longer ratchets: zero poll-against-clock
  functions (35 → 0) and zero clock-bound wait forms (132 → 0) fleet-wide; both baseline files
  are deleted. The nexus-ipc transport files that implement the wait forms are excluded by path.
- Dependency: `rustls` 0.23.38 → 0.23.45 (`cargo update -p rustls`; RUSTSEC-2026-0285 blocked
  `just check`).
- Proof: `just check` green; smp1 214 `SELFTEST: … ok` / 41 KSELFTEST / `bkl budget ok`, boot
  1256 ms (1262 before); visible pixel proof `diff vs splash 32.44`; `just test-all` EXIT=0
  (10 lanes, eof-on-exit + reveal handshake in all 18 boots). P7 COMPLETE.

### Changed - 2026-09-14 (TASK-0324 P7-c: windowd runs on one waitset; present completions are the frame clock; session state is pushed)

- windowd's compositor loop waits on ONE kernel waitset (RFC-0033) over every input it has:
  its server endpoint, gpud's replies, the settings push channel, the session push channel
  and abilitymgr's replies. Deleted: the 120 Hz pacer timer cap, the 500 ms near-idle tick,
  the monotonic self-paced fallback (`NonBlocking` + `yield_()`), the 250 ms session probe
  cadence (24 attempts, then "auto shell"), the 500 ms greeter login watch, the
  2000-round launch-reply poll and the pacer-slip histogram. Idle is zero wakes.
- Every gpud reply is a display-ring COMPLETION and clocks the next frame
  (`on_frame_completed`): springs integrate real elapsed time, scroll coasts advance, the
  pointer's wait ring steps, animating clients get their frame pulse — each producing the
  damage the loop presents next, whose completion clocks the frame after. The ring depth
  (`max_in_flight`) is the throttle (`flush_pending_damage_if_slot_free`); the time-based
  flush gate is gone. A source that animates without queued damage (a pulse client, a coast,
  a converging spring, the wait ring) keeps the clock running with a pointer-rect present
  (`keep_frame_clock_alive`) — pacing by completion, never by a clock.
- sessiond PUSHES session state: `OP_WATCH` (nexus-wire, host-tested goldens) moves a SEND
  cap of the subscriber's push channel; sessiond acknowledges, pushes a GET_STATE-shaped
  snapshot at once and one per transition, and drops a watcher whose push fails. windowd
  subscribes once at start-up on its declared push channel (`slots::windowd::SESSION_WATCH_*`,
  `NamedSlot::SessionWatch*`, pre-minted and pinned by init like the settings watch) and
  applies the pushes from its waitset: the session decision and the out-of-process login
  (`windowd: dsl login detected`) arrive as events. `GET_STATE` stays for other clients.
- abilitymgr's launch reply is an event too (`drain_launch_replies`): a refused launch ends
  the pointer's wait ring at once instead of running out a 4 s failsafe.
- Markers: `windowd: session watch subscribed` (+ two FAIL shapes), registered.

### Changed - 2026-09-14 (TASK-0324 P7-b: no timeout decides a request/reply — the reply or the peer's death ends every wait; routes are declared, never asked for at runtime)

- Kernel (RFC-0079 completed, TASK-0324 P7-b): **death wakes.** `exit_current_and_release` — the
  one funnel every exit path uses (`sys_exit`, fault kills, SATP kills) — now runs the
  last-peer scan for every endpoint the dying task held a SEND cap to, exactly as `cap_close`
  does, and wakes an EOF-opted receiver to return `PeerClosed`. It also wakes the parent
  parked in `wait` itself (each call site repeated that line). The scan lives once in
  `syscall::api::eof_scan` and has two new truths: the endpoint OWNER is never its own peer
  (it keeps the SEND base of its reply channel to clone one per exchange), and a SEND cap
  moved inside a still-queued message is a live peer (a client whose request is in flight
  must not EOF against itself — the first waited boot failed every statefsd policy check
  that way). Both are host-tested predicates (`ipc_eof`: `owner_is_never_its_own_peer`,
  `test_reject_unowned_endpoint_counts_every_sender`); the RFC-0079 router accessors moved
  to `ipc/eof.rs` (structure gate).
- Proof: `SELFTEST: exec child eof on exit ok` — execd's recv-wake probe child exits holding
  the moved reply SEND cap; execd's blocking EOF-opted recv on its own reply endpoint returns
  `PeerClosed` at once, no timeout involved.
- `nexus_ipc::exchange` is the ONE request/reply: a moved SEND clone of the caller's reply
  channel, then a blocking EOF-opted receive — the frame or `Disconnected`, no clock
  (`call`, `call_into`, `call_matching` for inboxes shared with fire-and-forget traffic,
  `send_request`/`recv_response` for `SharedResponse` routes, `mint_reply_channel` via
  `@mint-pair`). The route ask (`route_with_nonce`) is one WAITED ask without a budget: init
  answers, parks (target not ready) or rejects; `RouteRetryOutcome::Timeout` is gone.
- ⭐ Three deadlocks the timeouts had been hiding, each a runtime route ask made while init
  sat in a synchronous exchange with the asker: nine services asking for their OWN server
  route at start-up (virtioblkd, bundlemgrd, packagefsd, logd, gpud, windowd, execd, samgrd,
  vfsd, sessiond, settingsd, bootctld — the declared pair is pinned before resume since P4,
  the ask is gone), bundlemgrd asking for logd/@reply/metricsd inside its first request
  handler (declared legs now; metricsd is a declared route), and `nexus_log`'s sink asking
  for logd on the first line (declarative `configure_sink_logd_slots`, ask-free; bound in
  bundlemgrd, execd, updated, dsoftbusd). Before, a 250 ms budget silently broke each cycle
  on every boot.
- ⭐ windowd's SYNCHRONOUS session probe at handoff is deleted: under RFC-0093 §3 sessiond
  starts only after windowd reports `DisplayReady`, so the probe could never succeed by
  construction (the P6 pixel proof measured that) and with clock-free asks it deadlocked the
  boot. windowd's sessiond/settingsd/gpud/imed/abilitymgr legs are the declared slots; the
  20-round abilitymgr route loop is gone. The harness's dsoftbusd readiness gate (a target
  that never announces ready) is deleted.
- Converted to clock-free exchanges: the selftest's rngd/statefs/keystored/samgrd/security/
  soak/dsoftbus probes, `nexus_ipc::policyd`, updated (SET_ACTIVE_SLOT, keystore verify),
  bundlemgrd's logd ack, windowd's session client, the app-host's content rect / ack / boot
  push / sends (EOF: windowd's death ends them), abilitymgr's spawn reply, logd's replies.
- Gate rule 3 (`check-wait-not-poll.sh`): per-file counts of the clock-bound wait forms
  (`Wait::Timeout(`, `deadline_after(`, `*_budgeted(`, `recv_until(`, `send_until(`,
  `recv_matching_until(`) ratchet against `config/timeout-baseline.txt` — shrink only.
- Proof: `just check` green (kernel cross-lint, structure ratchet); `just test-all` EXIT=0 —
  10 lanes, `SELFTEST: exec child eof on exit ok` in every lane (17), 16 reveal handshakes,
  16 content rects on the first ask, pixel proof 14.67 % / luma 9.8; smp1 214 `SELFTEST: … ok`
  (+1), 41 KSELFTEST, `bkl budget ok`; nexus-ipc 42 + kernel `ipc_eof` 4 host tests.

### Changed - 2026-09-14 (TASK-0324 P7-a: a reply is WAITED for, never polled — one wait primitive, the request/response polls deleted, a shrink-only ratchet on the rest)

- `nexus_ipc::budget` is the ONE wait primitive (RFC-0093 §1 "parked, never polled"): `send_until`
  / `recv_until` / `recv_matching_until` / `raw::{send,recv}_budgeted` block in the kernel with
  the REMAINING budget of an absolute deadline — the arriving frame wakes the waiter, the deadline
  is a liveness bound. `retry_ipc_until` (NonBlocking + `yield_()` against a wall clock),
  `Clock::yield_now`, `recv_match_bounded` and `Connection::call(max_iters)` are deleted;
  `reqrep::recv_match_until` and `Connection::call(clock, deadline)` sit on the blocking wait.
  `RouteRetryOutcome::Rejected` now carries the responder's status. Host tests:
  `test_reject_recv_past_deadline`, `test_reject_wouldblock_transport_is_not_waited_on`,
  `test_reject_foreign_frame_is_not_a_reply` (42 green).
- ⭐ Four private `nexus_ipc::Client` adapters (execd's control inbox, keystored's and the
  selftest's reply inboxes, samgrd's v2 inbox) ignored the wait they were handed and always
  received NONBLOCK — behind the old spin helper that was invisible; behind a real wait every
  exchange through them failed instantly (`keystored: entropy request failed`, `abilitymgr:
  FAIL launch spawn (execd status)` in the first P7 boot). All four are replaced by
  `KernelClient::new_with_slots` over the declared slots — the ONE kernel client honours the wait.
- Polls deleted (each replaced by ONE waited exchange): the selftest's `routing_v1_get` copy of
  the route ask + the 64-round `route_with_retry` + the 128-round three-source
  `resolve_keystored_client` + the logd-query loop that grepped for `dsoftbusd: ready` every 32
  yields (now one PARKED route ask) + the statefs/keystored/plumbing/soak/bringup reply polls;
  updated's 10 s server-slot probe, `send_bounded_nonblock`, the SET_ACTIVE_SLOT reply poll and
  the keystore-verify filter; bundlemgrd's private route-status exchange (now the fleet helper)
  and its logd APPEND-ack poll; logd's two CAP_MOVE reply spins; inputd's 256-round server bind
  (declared slots, pinned before resume); windowd's `session_client` exchange mechanics; the
  app-host's `SEND_RETRIES=4000` spins, the 30 s ack poll, the 500 ms boot-push poll, the
  events-attach send spin and the payload-VMO slot poll (execd grants it before resume).
- The app-host asks for its content rect ONCE (`OP_SURFACE_INTENT` → one waited `OP_SURFACE_RECT`,
  8 s liveness bound). The "re-driven" second ask existed for a lost first one (the 2026-07-25
  aliased-endpoint drain, fixed since); a kernel-woken wait cannot lose the answer to its own
  iteration speed. `apphost: content rect re-driven` is gone.
- ⭐ dsoftbusd was WEDGED for the whole smp1 lane: its 10 000-yield `cap_clone` slot probe at
  Idle QoS never completed, so after init's wiring it printed nothing. With the probe deleted
  (slots are pinned before resume since P4) it runs its single-VM session path and reports that
  path's known red by value (`dsoftbusd: dual-node connect FAIL`, network family HOLD) —
  registered in the manifest and the FAIL allow list with the tracking reference. The
  `dsoftbusd: waiting for slots` marker is retired. ⭐ Unwedged, that bring-up is also
  timing-flaky (one boot in three `?`-exited after `rpc listen ok`, and an unsupervised error
  exit fails the ladder's death accounting): the daemon now HOLDS by declaration —
  `os::entry::hold_forever` blocks in the kernel on a fence nobody signals (zero CPU, no
  death) — at every one of the 18 failure sites that used to spin `yield_()` forever, and on a
  rejected bring-up (`dsoftbusd: single-vm bring-up rejected (held)`).
- ⭐ The selftest's bare app-host spawn probe (`IMG_APPHOST=4`) is deleted: since TASK-0080D an
  app-host without a bundle payload fails closed by design, so the probe only ever produced a
  child that polled 8 s for a VMO nobody granted. Waiting honestly made it fail fast — and its
  EXIT then held the kernel lock 14 ms (`KSELFTEST: bkl budget FAIL max_hold=14ms nr=11`,
  `sys_exit` → endpoint close + image release). RECORDED as a kernel finding (the same cost
  applies to every app close; the "~12 ms residual spike" of the soft-RT lane), not patched here.
- New gate `scripts/check-wait-not-poll.sh` (in `just check`): a function that combines a
  NonBlocking IPC attempt with `yield_()` and a clock/attempt bound is a poll against a clock;
  per-file counts ratchet against `config/wait-not-poll-baseline.txt` (60 → 39, only shrinks),
  the retired helpers stay retired, fixture self-test on every run. The 39 that remain are event
  loops and the reply polls of P7-b/P7-c.
- dsoftbusd in PROOF boots: the single-VM dual-node session is a dev-only exploration path
  (loopback against itself with bring-up test keys; its 62-line diagnostic vocabulary is not
  proof-manifest contract and one of them, `udp bind rpc timeout`, failed a test-all's evidence
  assembly). The daemon now HOLDS before that bring-up whenever the kernel's fw_cfg-derived
  boot mode says proof (`dsoftbusd: single-vm session held (proof boot, network family HOLD)`)
  — the declared form of the silence the old wedge produced by accident; interactive boots
  still run it.
- The selftest's dsoftbus transport probe waits its facade RPCs in the kernel and bounds each
  handshake wait by TIME (2 s) instead of 100 000 re-ask rounds — a live dsoftbusd session loop
  once held the ladder 47 s in it. It FAILS by value as before (allow-listed, network HOLD).
- Proof: `just check` green; `just test-all` EXIT=0 (10 lanes, 15 reveal handshakes, 15 content
  rects on the FIRST ask, pixel proof 14.77 % / luma 9.84, `KSELFTEST: bkl budget ok`); measured
  lane wall time smp1 226 s → 202 s, reset 211 s → 189 s; nexus-ipc 42 host tests.

### Changed - 2026-09-14 (TASK-0324 P6-d: display truth is read through a probe render target, never from the scanout; the reveal decision is gated time-free)

- gpud `gl_probe.rs` is the ONE readback authority (RFC-0093 §5): a host-side
  `RESOURCE_COPY_REGION` lifts the region of interest off the FRONT render target into a
  dedicated probe RT (resource `0xE9`, 256×64, guest-backed), and only the probe is ever
  transferred back to the guest. The scanout is now exclusively a copy SOURCE — a readback can
  neither disturb a flip nor observe a half-flipped frame. Screen capture (TASK-0068) is the
  same two steps with a bigger probe.
- The scanout RTs carry NO guest backing any more: they are never a transfer source or target,
  so the two 4 MB backings (one per swapchain RT) had no reader left. Deleted with their VA
  fields (`gl_scanout_backing_va`, `GlSwapState::b_backing_va`, `rt_front_backing_va`) —
  measured in the `visible` lane: flip, probe readback, handshake and pixel proof unchanged.
- `scanout_sample` (a `TRANSFER_FROM_HOST` of the live scanout RT) is deleted; the one-shot
  display-truth markers are `gpud: probe sample ok` → `SELFTEST: display nonblack ok` /
  `gpud: FAIL probe black` / `gpud: probe sample unavailable` (proof manifest, postflight tool,
  RFC-0093 §5 marker list and ADR-0032 updated together).
- `check-display-ssot.sh` gains two self-tested rules: the reveal decision
  (`let should_reveal = …;` in `gl_scanout.rs`) must carry no time term (`nsec(`/`elapsed`/`_NS`),
  and no `virgl_transfer_from_host(` call may exist outside `gl_probe.rs`.
- Proof: `visible` lane — `gpud: gl flip on` → `gpud: probe sample ok` →
  `SELFTEST: display nonblack ok` → `gpud: desktop reveal (handshake seq=2)` →
  `windowd: desktop revealed (seq=2)`, pixel proof 40.09 % non-black / luma 14.69.

### Changed - 2026-09-14 (TASK-0324 P6-b/c: present acks are sequence-tracked and reveal is a handshake; the lease, the stall recovery, the deadline, the pixel probe and both time caps are deleted)

- Wire v2 (`nexus-display-proto`, RFC-0093 §5): every present carries `[OP_PRESENT_DAMAGE, seq]`
  and is acked `[status, seq]`; the attach ack is 21 bytes and carries the mode gpud commands,
  which windowd cross-checks against the ONE mode source (`FAIL attach ack mode … vs …`). New
  `OP_REVEAL`/`STATUS_REVEALED`. The 5-byte `[status, handoff_id]` reply and the legacy trailing
  present id are gone.
- windowd credits a present ONLY against an outstanding seq (`present_acks::PresentWindow`,
  64-deep, host-tested: `test_reject_unknown_ack_seq`, `test_reject_duplicate_ack`,
  `test_reject_reveal_without_handshake`). An unknown or duplicate seq is
  `windowd: FAIL present ack seq=<n> unexpected`, never credited. ONE reply interpreter serves
  the drain and the blocking cursor-upload path.
- Deleted in windowd: `PRESENT_ACK_LEASE_NS`/`LAST_ACK_NS`/`LEASE_REPORTED` and
  `present_lease_expired` (a "credit without evidence" path that zeroed the in-flight count when
  acks went quiet), the STALL watchdog and its recovery, `FIRST_HANDOFF_DEADLINE_NS`. Each
  existed only because the protocol could not express the fact it guessed at.
- Reveal is a handshake (ADR-0041 never-black holds by construction): after wallpaper, cursor
  upload and first present windowd sends `OP_REVEAL` and presents once more; gpud reveals on
  that present and acks it `STATUS_REVEALED`. `display: first scanout ok`,
  `systemui: first frame visible`, the `ShellVisible` stage report and
  `windowd: present visible ok` print on THAT ack — a pixel-backed event. They used to print
  before the cursor was even uploaded.
- Deleted in gpud: the 3-pixel `plane0_has_content` probe, `REVEAL_FALLBACK_NS` (0.5 s),
  `REVEAL_HARD_CAP_NS` (1.2 s), `reveal_content_since_ns`, the three
  `gpud: desktop reveal (…)` variants (one marker now: `gpud: desktop reveal (handshake seq=<n>)`),
  and the "reveal kick" that re-presented on a cursor upload because the cursor was the old
  gate's signal. gpud's reply encoding moved to `reply.rs` under the module-size ratchet.
- `check-display-ssot.sh` gains a resurrection rule for every deleted heuristic (self-tested
  against a fixture).
- ⭐ Found by the pixel proof, not by a marker: two `visible` boots of the SAME code captured
  two different first frames at the same marker — the greeter dimming the wallpaper (~15 %
  non-black, luma ~10) and the bare wallpaper (~40 %, luma ~15). Measured cause: a race between
  the greeter mount and the reveal present (`sessiond: greeter` precedes the reveal in both
  logs; only the distance differs). Both are legitimate, non-black desktops; the judge's 30 %
  floor had been calibrated on the bare-wallpaper case alone and called the greeter frame
  "black". `pixel_proof_judge.py` now requires ≥ 5 % non-black AND mean luma ≥ 2 (a black
  scanout is ~0/~0 — the class this proof exists for), verified against the real greeter JSON
  (pass) and a synthetic black one (fail), and prints every metric on a verdict.
- Recorded, not fixed: the old heuristic revealed on a gpud self-tick BEFORE windowd's first
  present (uart 762 < 765) — a wallpaper-only reveal by construction. The handshake reveals on a
  windowd present, but does not guarantee the greeter in that frame either: TASK-0065B expects
  the greeter in the first revealed frame while RFC-0093 §3 orders `DisplayReady` BEFORE
  `SessionStart`. That contract tension needs an explicit decision (P8/P9).

### Changed - 2026-09-13 (TASK-0324 P6-a: the display mode has one source, one policy, and no query protocol)

- The VISIBLE display mode is read from `nexus_abi::boot_display_mode()` (the fw_cfg SSOT of
  RFC-0074/ADR-0050) and clamped by ONE shared policy,
  `nexus_display_proto::resolve_display_mode(.., LAYOUT_MAX)`. The policy used to live in gpud
  alone, which is why windowd and inputd had each grown a PROTOCOL to ask someone else for the
  answer.
- Retired: `OP_GET_DISPLAY_MODE` (windowd→gpud) and `OP_GET_VISIBLE_MODE` (inputd→windowd), with
  their encoders, decoders and handler arms. windowd's query fell back to 1280×800 on EVERY
  failure path (no slots, send fail, timeout, no reply), so a wrong mode could latch for a whole
  session; inputd polled windowd up to 100 times at 200 ms while a 1280×800 space stood, so early
  clicks could land in a different coordinate space than the one windowd hit-tests in. inputd now
  sets its pointer space once, at startup, from the same source.
- The layout maximum (1280×800) is the RESOURCE BUDGET, not a default mode, and it now has one
  home: `nexus_display_proto::LAYOUT_MAX`. It previously existed four times — windowd, gpud,
  inputd's fallback and systemui's `PRESET_LAYOUT_MAX`, the last of which clamps every shell
  preset against what the compositor can actually present.
- gpud names a device that disagrees with the configured mode
  (`gpud: FAIL display mode <cfg> vs device <cap>`) instead of silently overruling it; windowd
  names an unconfigured boot instead of silently defaulting.
- Deleted: `DisplayServerRuntime::new()` — a dead `#[allow(dead_code)]` entry point that kept one
  of the 1280×800 defaults alive.
- New gate `scripts/check-display-ssot.sh` (in `just check`): the retired protocols stay retired,
  no mode-retry machinery, no layout-maximum literal in production code. Its scanner is
  `#[cfg(test)]`-aware (the literal legitimately appears in test blocks inside production files)
  and self-tests against fixtures — which is how a real defect in the gate was caught before it
  shipped: the rule `\bDISPLAY_MODE_RETRY\b` could never have matched the actual constant
  `DISPLAY_MODE_RETRY_NS`.

### Changed - 2026-09-12 (TASK-0324 P5-c: services wait on the boot-stage fence; init's yield barriers and the hand-ordered driver resume are deleted)

- Every OS service now waits for its declared stage's prerequisite on the boot-stage fence before
  `entry()`, in `nexus_service_entry::os::bootstrap` — the one funnel `declare_entry!` routes
  every service through, so it is the only startup synchronization a service does. Processes the
  topology does not declare (spawned app children) hold no fence and wait for nothing.
- The fence decides the order; a 2 s liveness deadline decides only how long a broken boot may
  stay silent. On it the service prints `FAIL stage wait svc=… stage=…` once and keeps waiting —
  the barrier holds, but a stage that never opens can no longer hang the fleet without a name.
- Deleted: the four `yield_()` calls init used as barriers (one of them could not order anything
  at all — the services it meant to let run were suspended). The 18 remaining yields are backoff
  inside deadline- or attempt-bounded IPC loops and are untouched.
- Deleted: the hand-sorted display/input driver resume list. Dependencies are carried by parked
  routes and the fence, so the drivers resume in channel order — hidrawd first, the case the old
  comment warned would leave the screen black — and the display chain still comes up.
- `check-init-sync.sh` gains three rules: no `yield_()` in init's orchestration files, no yield
  following a resume, no hand-ordered driver list. Each was verified to FAIL against an injected
  violation, so the gate cannot pass vacuously.

### Added - 2026-09-12 (TASK-0324 P5-b: boot stages are declared, signalled from evidence, and proven in the ladder)

- Boot stages are a declaration: `Stage` (`Platform` 1 < `DisplayReady` 2 < `SessionStart` 3 <
  `ShellVisible` 4) and a mandatory `ServiceSpec.stage` on all 29 services, in
  `nexus-service-topology`.
- init creates ONE kernel timeline fence per boot and pins it into EVERY child at spawn time with
  `Rights::WAIT` alone — embedded, volume-spawned and respawned services alike, so a restart
  cannot silently drop the barrier the rest of the fleet stands on.
- New control verb `@stage <label>` (same one-way routing frame as `@ready`). Only windowd may
  report a stage; identity is the control channel the frame arrived on, never the payload. Any
  other sender is refused with `!stage-deny`, an unknown label with `!stage-unknown`.
- The stage markers move to the SIGNAL SITE: `stage: platform`, `stage: display-ready`,
  `stage: session-start` and `stage: shell-visible` are printed where init advances the fence, so
  a marker is evidence that a barrier was satisfied rather than that init reached a line of code.
  The two fixed-position prints in the orchestrator are deleted, and all four are registered in
  the proof manifest (none of them ever was).
- Barrier membership derives from declared truth: the service must run under the boot target,
  must expose a server, and must belong to the tier. Recovery therefore reaches every stage
  without a display instead of hanging on a compositor it never resumes.
- The proof-manifest drift guard is re-anchored: the `full` projection grew from ~780 to 784
  markers (the fence-rights proof plus the four stage markers), so `cli_smoke`'s band moves to
  700..=860 with the reason recorded in its history comment — the guard exists to catch
  accidental mass changes, and it did exactly that.

### Added - 2026-09-12 (TASK-0324 P5-a: the boot-stage fence gets its kernel floor and the silent stall gets a witness)

- Security fix: signalling a timeline fence now requires `Rights::MANAGE`. The check was on the
  capability KIND alone, so any holder of a fence could advance it — under the ADR-0062 stage
  design that means a single child could have released a boot stage for the whole fleet.
  `Rights::WAIT` (kernel + `nexus-abi` mirror) allows waiting WITHOUT advancing; `fence_create`
  mints `MANAGE | WAIT`, `fence_wait` accepts either. `nexus-workpool` transfers its fences with
  `MANAGE` and is unaffected.
- New ladder proof `KSELFTEST: fence transfer ok`: create a fence, derive a WAIT-only copy (what a
  child receives), wait successfully on it, and get the signal refused.
- New kernel liveness witness for a wedged fleet. The progress epoch behind `is_stalled` is bumped
  by every trap — a timer tick included — so it could not distinguish a wedge from a quiet system.
  `liveness::quiet_stall_witness` fires when no task has been dispatched for 2 s, every online hart
  is idle and at least one task is blocked: `KSELFTEST: liveness snapshot FAIL quiet-stall ...`
  plus a task snapshot, latched once per boot and FAIL-shaped so the harness fails the lane. This
  closes the open evidence item from P0 (one silent stall in 16 interactive boots, no witness).
- Structure (ratchet, no baseline bump): fence selftests split into `selftest/fence.rs`, the
  witness lives next to `dump_snapshot` in `diag/liveness.rs`.

### Changed - 2026-09-11 (TASK-0324 P4f-6: the slot SSOT is closed; init's clone leaks and statefsd's lost audit trail fixed)

- The slot-SSOT ratchet became an absolute gate: outside `nexus-service-topology` (service slots)
  and `nexus-abi` (kernel-installed slots) no Rust source may carry a capability slot as a number —
  `const`/`let` literals, literal `new_with_slots` arguments and literal `cap_transfer_to_slot`
  pins are rejected, and the scanner proves itself on fixtures on every run. The baseline file is
  gone (191 -> 0).
- `nexus-abi` names the kernel-installed slots (`BOOTSTRAP_CAP_SLOT`, `INIT_ENDPOINT_FACTORY_SLOT`);
  init, execd and the selftest use them.
- Route asks no longer take the control-channel slots: `route_with_nonce_budgeted(name, budget,
  mismatch)` reads them from the topology. 26 call sites and every local copy of slots 1/2
  (including `nexus-ipc` and `nexus-service-entry`) are gone.
- Fixed: statefsd sent every audit record to slot 8, which init never provisioned. Its logd route is
  declared (late-grant band) and provisioned; the selftest reports delivery
  (`SELFTEST: statefsd audit delivered ok`, not ladder-gated).
- Fixed: init took 19 capability clones before transferring although a transfer duplicates — each
  one a leaked slot in a table that runs near its ceiling by wiring time. The originals are pinned;
  `test_reject_clone_leak` rejects a clone that is neither moved in a message nor closed.
- Deleted: the "no minted pair -> fresh endpoint" fallbacks (a declared server without a minted pair
  now fails loudly), init's unused `slot_map.rs`, execd's slot-drift diagnostic, and the unscheduled
  VMO-share probe with its hand-built consumer ELF (they agreed on a fixed child slot by convention).
- `touchd` is declared; `test_reject_service_missing_from_specs` requires a spec for every service.

### Changed - 2026-09-11 (TASK-0324 P4f-5: the proof harness declared; its capabilities are pinned before it runs, its routing proofs check the declaration)

- selftest-client has a `ServiceSpec`: 23 routes, its reply inbox and the fw_cfg window are
  declared in `nexus-service-topology` (the numbers of the old order-based layout, so the move is
  behaviour-neutral). Init pins them right after the server-pair distribution, before wave 1
  resumes the harness — it used to be wired by transfer order while it was already running.
- init's selftest arm (279 lines), the post-wiring virtioblkd pass that existed only so one more
  leg would not shift hardcoded numbers, the ingress and on-screen-keyboard helpers for the
  harness, and the literal fw_cfg slot are deleted; `wiring.rs` shrinks from 835 to 426 lines.
  One provisioning function (`declared_routes.rs`) serves the generic arm and the harness.
- Least privilege: the harness no longer receives receive capabilities it never read (netstackd,
  ingressd, virtioblkd answer on its reply capability); the netstackd response endpoint minted for
  it is gone.
- The harness reads the declaration instead of hardcoded slots (the eight-service table in
  `route_with_retry`, the reply inbox in eight files, rngd, the logd sink, fw_cfg, a keystored
  fallback that tried one pair in both orders). `route_with_retry` checks init's routing answer
  against the declaration, so `SELFTEST: ipc routing <svc> ok` now proves that the responder serves
  the declared slots; a divergence prints `SELFTEST: route diverges from declaration FAIL svc=…`.
- New host test `test_reject_route_answer_diverging_from_declaration`.
- Slot-SSOT ratchet 27 -> 4 positional declarations, 14 -> 4 files.

### Changed - 2026-09-11 (TASK-0324 P4f-4: netstackd, dsoftbusd and metricsd declared; init has no order-based capability transfer left)

- netstackd, dsoftbusd and metricsd are provisioned by the generic wiring arm from their
  declarations; their three bespoke arms (243 lines of literal slot pins and transfer-order
  bookkeeping) are deleted. `wiring.rs` shrinks from 1180 to 835 lines.
- netstackd's facade server pair was granted twice (by transfer order at 3/4 and pinned at 5/6);
  it is granted once, at the fleet's server slots. dsoftbusd's netstackd leg no longer occupies
  those slots, and dsoftbusd serves its own pair from them instead of asking init for it in an
  unbounded retry loop.
- Removed an endpoint that never carried a message: netstackd answers every request on the
  caller's reply capability, so the response endpoint init minted for dsoftbusd's netstackd leg —
  and dsoftbusd's direct-receive fallback that waited on it — are gone. dsoftbusd's pre-minted
  reply inbox is gone too (the generic arm mints it).
- The generic arm resolves reply-inbox routes through the one minted-pair table instead of a
  hand-kept per-target match.
- Boot witness renamed: `init: netstackd policy slots 7/8/9` is now
  `init: netstackd route->policyd ok` (slot numbers live in the declaration, not in markers).
- The last order-based server-pair transfer in init is deleted; the topology test that rejects
  undeclared slots no longer exempts unmigrated services.
- Slot-SSOT ratchet 38 -> 27 positional declarations, 17 -> 14 files.

### Changed - 2026-09-11 (TASK-0324 P4f-3: updated and bundlemgrd declared; a band for late grants; two unused grants removed)

- updated and bundlemgrd are provisioned by the generic wiring arm; their bespoke arms and the two
  hand-built legs (`wire_updated_vfs_leg`, `updated_policyd_leg`) are deleted.
- `LATE_GRANT_BASE` (0xE0): capabilities granted to a service after it has started running live
  above anything it allocates itself. bundlemgrd — which serves the system volume before init's
  wiring phase — receives its reply inbox and logd leg there.
- Least privilege: the bundlemgrd↔execd endpoint pair (never served, never used) and updated's
  dedicated bundlemgrd response endpoint (never read) are no longer minted or granted.
- With every core-plane service declared, the core plane pins server pairs directly; its
  transitional helper is gone. updated's three copies of its control and reply-inbox slots read the
  declaration.
- Slot-SSOT ratchet 57 -> 38 positional declarations, 22 -> 17 files.

### Changed - 2026-09-11 (TASK-0324 P4f-2: policyd and keystored declared; execd's crash policy route exists for the first time)

- policyd and keystored are provisioned by the generic wiring arm from their declarations; both
  bespoke arms (254 lines) and `policyd_slots.rs` are deleted. policyd's server pair and init's
  route-check and exec-check channels are pinned in the core plane, before policyd runs.
- Fixed: init's minted-pair table had no entry for policyd, so execd's route to policyd for the
  crash attach-level gate (`crash.attach.*`) was never provisioned and every crash resolved to
  "no attachments" despite the policy granting `crash.attach.stack`.
- keystored's policy checks no longer depend on logd being in the image (its policyd leg used to
  shift onto rngd's slot without it).
- `SERVICE_SPECS` is a list of named per-service declarations split by plane.
- Slot-SSOT ratchet 72 -> 57 positional declarations, 27 -> 22 files.

### Changed - 2026-09-11 (TASK-0324 P4f-1b: route-private inboxes get a name; bootctld, imed and virtioblkd declared; the block plane has one home)

- New route kind `PrivateInbox`: a route whose replies return on an inbox of its own, used where
  two legs of one service must never share a reply queue. imed's settingsd and statefsd legs were
  hand-built with pinned literals and a `cap_clone` per leg that was never closed; they are now
  declared routes the generic arm provisions.
- bootctld's bespoke fixed-slot function is gone: its inbox and its statefsd/policyd legs are
  declared and pinned by the generic arm, in the same phase (before the boot-attempt handshake).
- The block plane's client slots (`BLK_PLANE_REQ_SLOT`, `BLK_PLANE_REPLY`) are declared once;
  `storage::blockproto` re-exports them instead of repeating 0xF0-0xF2. virtioblkd's IRQ notify
  endpoint moved from 0xF1 — the same number as every client's reply RECV — to its own 0xF3.
- virtioblkd no longer receives a reply inbox. It makes no outbound call and never read the inbox;
  declaring it exposed that the driver's own virtqueue VMOs already sit in those slots, because it
  runs before init wires it (recorded as an invariant for the early-running core services).
- The generic arm pins directly for every service it provisions; the transitional
  declaration-or-order helper survives only for the core plane's policyd and bundlemgrd.
- `nexus-service-topology` gains `routes.rs` (the route graph) under the module-size ratchet; the
  reserved-range test covers the block plane and private inbox halves.
- Slot-SSOT ratchet 93 -> 72 positional declarations, 33 -> 27 files.

### Changed - 2026-09-11 (TASK-0324 P4f-1a: the generic wiring arm pins; twelve services declared)

- Twelve services on init's generic arm are declared completely in `nexus-service-topology` —
  abilitymgr, ingressd, logd, packagefsd, pinched, rngd, samgrd, sessiond, settingsd, statefsd,
  timed, vfsd — with the numbers they effectively had, so the move is behaviour-neutral by
  construction. `SERVER_SLOTS` (RECV 3 / SEND 4) is one fleet convention instead of a
  `SlotPair::new(4, 3)` per module and a literal `new_with_slots(3, 4)` per service.
- The generic arm pins every leg of a declared service (server pair, reply inbox, both route
  kinds, fresh endpoints) and never retries a failed pin by transfer order; the order-based branch
  remains only for imed, bootctld and virtioblkd until P4f-1b.
- abilitymgr's execd route was declared `ReplyInbox` but provisioned as a shared-response route by
  a special block: the kind is corrected and the block deleted.
- pinched's respawn pins the declared server pair instead of transferring by order and checking
  for 3/4 afterwards; init's control-channel literals and a post-check that could never fire are gone.
- statefsd's policy check no longer passes the literal slots `(0x07, 0x06, 0x05)`; ingressd's slot
  module and every literal server fallback read the declaration.
- New host test `test_reject_slot_in_reserved_range`: no declaration may land on the control
  channel, the device MMIO slot or the input MMIO windows.
- Slot-SSOT ratchet 130 -> 93 positional declarations, 45 -> 33 files.

### Added - 2026-09-11 (TASK-0325: a proof lane declares its resource envelope and never dies silently)

- **A lane never dies silently.** `scripts/qemu-test.sh` traps `TERM`/`INT`/`HUP` and writes
  `qemu-test: <half> terminated externally (signal N)` plus a `hypothesis.json` record (signal,
  elapsed, phase, profile). Until now an external kill — an OOM watchdog, a CI supervisor, a
  Ctrl-C — left a run directory that simply stopped mid-stream, indistinguishable from a hang;
  four TASK-0324 proof runs died exactly that way in one evening.
- **A lane declares what it needs from the machine**, in its profile next to its topology and
  markers: `NEXUS_LANE_MEM_HIGH=4G`/`NEXUS_LANE_MEM_MAX=8G` on `[profile.full]` (inherited
  through `extends`; CPU/IO weights are supported but declared only with evidence). The harness re-executes the whole lane inside a
  transient user cgroup scope with exactly those limits; crossing `MemoryMax` is reported
  from the cgroup's own `memory.events` as `resource envelope EXCEEDED (… hit the wall Nx, M OOM
  kill(s))`. Where no user cgroup scope is available the harness says so and runs unenforced.
- Every enveloped run records its own `memory.peak`, so the declared numbers stay measured:
  751-1,099 MiB per lane (build + QEMU) in a cold `make clean` + `test-all` that passed in one
  run with zero envelope events — against a desktop session that peaked at 7 GB.
- `build/` carries a `CACHEDIR.TAG` (cargo already marks `target/`), so cache- and backup-aware
  tools skip derived output; the gate checks that `scripts/build.sh` keeps marking it, never
  whether a given machine happens to have the file.
- The selftest client's rngd exchange exists ONCE (`services/rngd.rs`) and WAITS for the
  reply. Its three hand-copied predecessors polled against a 500 ms wall clock while rngd was
  still asking policyd, which failed a cold `test-all` (`SELFTEST: statefs enc roundtrip FAIL`)
  — the defect class TASK-0324 P3 removed from the policy exchange. The remaining poll sites and
  the selftest client's routing table are recorded for TASK-0324 P7/P4f.
- ADR-0063: rule 3 — the full ladder's verdict belongs to CI, not to a workstation.
  `docs/testing/README.md` documents the policy and the developer-side indexer exclusion (a build
  script never changes a developer's desktop configuration).

### Changed - 2026-09-10 (TASK-0324 P4e-2: execd's own capability table has one home)

- execd is declared in `nexus-service-topology` — it had no spec at all, so every slot it
  owns came out of transfer ORDER in init's bespoke arm: server pair 3/4, reply inbox 5/6,
  logd 7, the delegated windowd route 8/9, bundlemgrd 10, the recv-wake probe endpoints
  11-14, and the twelve named routes it resolves for the app-hosts it spawns (15-24).
- The arm's order was its contract, written in comments — "keep this block FIRST: the probe
  slots are POSITIONAL", "ARM END on purpose: transfers here must never shift earlier
  positional slots" — plus a `probe_dump_cap_slots()` diagnostic in execd whose only job was
  to name a drift after it had already produced a dead handshake. init now PINS every one of
  them (`cap_transfer_to_slot`) and execd reads the same constants.
- The pre-grant distribution pass (`distribute_server_pair_for`) is declaration-driven for
  every migrated service, and never silently falls back to an order-based transfer: a failed
  pin leaves the service unwired WITH a witness rather than listening on an unknown slot.
- The recv-wake probe child's two slots are declared once (`slots::recv_wake_probe`) instead
  of once in execd and once in the probe binary, each commented as the other side's contract.
- `Execd → Logd`, `Execd → Timed`, `Execd → imed-osk` and `Execd → Windowd` were provisioned
  but never declared; they are in `REQUIRED_ROUTES` now, so the host cross-checks cover them.
- Fixed while migrating: 21 `init: … route->… ok` wire diagnostics printed a literal `\n`
  (`b"…ok\\n"`) instead of a newline, so verbose wiring logs ran together; and the doc
  comment plus `#[allow(clippy::too_many_arguments)]` for `provision_execd_named_routes` sat
  on `updated_policyd_leg` instead — both artifacts of earlier module splits.
- Structure: `nexus-service-topology`'s slot constants moved to `slots.rs`, execd's arm and
  named routes to `bootstrap/execd_wiring.rs`; `wiring.rs` 1784 → 1586 LOC.
- Slot-SSOT ratchet: 146 → 134 positional declarations, 49 → 46 files.

### Changed - 2026-09-10 (TASK-0324 P4e: the app-child capability table has one home)

- The capability table a spawned app child receives is declared once in
  `nexus_service_topology::slots::app_child`: windowd route 5/6, payload VMO 7, event channel
  RECV 8, shared reply inbox 9/10, service slots from 11, event SEND clone 14, glyph atlas
  VMO 19, and the exit42 minidump statefs pair that deliberately reuses 7/8.
- Those numbers lived in three places — execd's grant constants, the app-host's "fixed
  constants" (including three bare `const WINDOWD_SEND_SLOT: u32 = 5;` inside effect modules)
  and `nexus-sdk-routes` — and each side's comment described the other side's copy. All three
  now read the declaration.
- Slot-SSOT ratchet: 163 → 146 positional declarations, 54 → 49 files.

### Changed - 2026-09-10 (TASK-0324 P4d: hidrawd declared; the input-window block has one home)

- hidrawd is declared as what it is — a pure producer that pushes normalized HID events to
  inputd and exposes no endpoint of its own — and init pins that route.
- The three virtio-input MMIO windows are `INPUT_MMIO_SLOTS` in the topology. init held them
  as a base constant and hidrawd as the literal array `[50, 51, 52]`; the two had to agree by
  hand. hidrawd's `CTRL_SEND_SLOT`/`CTRL_RECV_SLOT` copies now read `CTRL_SLOTS`.
- touchd needed no migration: it holds no capability beyond the control channel. Recorded in
  the ledger rather than given an invented declaration.
- Slot-SSOT ratchet: 166 → 163 positional declarations, 56 → 54 files.

### Changed - 2026-09-10 (TASK-0324 P4c: gpud declared, one MMIO slot for the fleet, order-based transfer deleted)

- gpud is declared (a pure server: windowd calls it, it calls nobody) and init pins its
  server pair. gpud's `GPUD_RECV_SLOT`/`GPUD_SEND_SLOT` read that declaration, and
  `GPU_IRQ_NOTIFY_SLOT` now names `CTRL_SLOTS.recv` instead of repeating `2` — the deliberate
  reuse of the control-reply endpoint is stated instead of implied.
- `DEVICE_MMIO_SLOT` is one fleet-wide constant. The number 48 was written seven times (init,
  virtioblkd, rngd, timed, gpud and two selftest probes); every copy now reads the topology.
- **init's `try_transfer` is gone.** With gpud migrated it had no caller left: every
  capability init hands to a service lands in a slot the topology declares, not in "whatever
  slot the previous transfer left free". That order WAS the boot contract this lane set out
  to delete.
- Slot-SSOT ratchet: 176 → 166 positional declarations, 59 → 56 files.

### Changed - 2026-09-10 (TASK-0324 P4b: inputd joins the declared arm)

- inputd had no entry in `SERVICE_SPECS`/`REQUIRED_ROUTES` at all: init wired its server pair,
  its windowd leg, its imed leg and three settings/watch slots from a bespoke arm whose own
  comments called the numbers "a boot contract". It is declared now — routes to windowd and
  imed, server 3/4, windowd 5/6, imed 7/8, settings `0x20`, watch `0x21`/`0x22`.
- init pins every one of them through `declared_slots`; inputd reads the same constants, so its
  three `KernelClient::new_with_slots(5, 6)` copies, the `new_with_slots(3, 4)` literal and the
  three local `0x2x` constants are gone. init's `INPUTD_WATCH_RECV_SLOT`/`SEND_SLOT` became
  dead and were deleted with them.
- Slot-SSOT ratchet: 181 → 176 positional declarations, 60 → 59 files.

### Changed - 2026-09-10 (TASK-0324 P4a: windowd is wired from the declaration, not from transfer order)

- windowd's declaration was incomplete: init provisioned routes to gpud, abilitymgr and imed
  that `REQUIRED_ROUTES`/`SERVICE_SPECS` never mentioned. They are declared now, together with
  every slot windowd uses (`nexus_service_topology::slots::windowd`).
- init pins those slots with `cap_transfer_to_slot` through the new generic arm
  `bootstrap/declared_slots.rs` instead of relying on the order in which capabilities happen
  to be transferred. That order WAS the contract — provisioning the registry route one step
  early moved gpud from slots 5/6 to 8/9 and killed the present handoff with
  `kernel-permission-denied`, which is why the old arm carried comments begging the next
  reader not to reorder it. Those comments are deleted with the fragility they described.
- windowd reads the same constants: `GPUD_WIRED_SEND_SLOT`/`RECV_SLOT`, the literal
  `new_with_slots(3, 4)`, `WATCH_RECV_SLOT`/`WATCH_SEND_SLOT` and the two `CTRL_*` copies in
  `session_client`/`settings_client` now resolve through the topology crate — one definition,
  read by the side that provisions and the side that uses.
- Slot-SSOT ratchet: 191 → 181 positional declarations, 65 → 60 files.
- The policy exchange deadline becomes a LIVENESS bound (500 ms → 2 s): the wait is
  event-driven since P3, so the deadline only decides how long a silent policyd is presumed
  alive. 500 ms was a scheduling guess and it fired on a 1-hart icount boot while the UI
  chain held the CPU — the new witness (`statefsd: FAIL policy unreachable`) proved policyd
  was merely starved, printing its next line immediately after the timeout while every
  following statefs operation succeeded.

### Added - 2026-09-10 (TASK-0324 P4-base: `nexus-service-topology` — one home for capability slots)

- New crate `source/libs/nexus-service-topology`: the service ids, required route graph and
  per-service expectations move out of `nexus-init` and gain the capability slots that carry
  them (`SlotPair`, `NamedSlot`/`NamedSlotBinding`, `ServiceSpec::{server_slots, reply_slots,
  extra_slots}`, `Route::slots`, plus `route_slots()` / `extra_slot()`). init's
  `service_topology` module is now a re-export, so every existing path keeps resolving and the
  move is behaviour-neutral.
- Slots migrate ONE CONSUMER PER PACKAGE (P4a–P4f). Until a consumer is migrated its slots read
  `SlotPair::UNDECLARED`; `test_reject_partial_slot_declaration` fails a service that is half
  declared, so the atomicity rule is enforced mechanically instead of by review.
  `test_reject_slot_collision_per_service` rejects a slot claimed twice within one service.
- `nexus-sdk-routes` (the app-child view) is joined to the same truth:
  `test_reject_sdk_routes_diverge_from_topology` fails a `svc.*` row whose backing route is not
  a declared service, and `test_reject_child_slot_collision` guards the child slot space.
- New ratchet gate `scripts/check-slot-ssot.sh` (in `just check`, baseline
  `config/slot-ssot-baseline.txt`): 191 positional slot declarations in 65 files are
  grandfathered and may only SHRINK — a new file, or a file that grows, fails the build.

### Changed - 2026-09-10 (TASK-0324 P3: routing v2 — one correlated ask, parked replies, fail-closed policy)

- Routing v1 is gone: `query_route` (a nonce-less ROUTE_GET preceded by a 32-frame "drain
  stale replies" prologue) and `ROUTE_QUERY_TIMEOUT` are deleted; `KernelClient::new_for` and
  `KernelServer::new_for` resolve through `budget::route_with_nonce_budgeted` — ONE ask,
  nonce-correlated, bounded (`ROUTE_ASK_BUDGET`), never re-asked inside the library.
- init's responder: the nonce is MANDATORY (a nonce-less ask answers `STATUS_MALFORMED` with a
  `!route-malformed` witness); every reply goes through one helper module
  (`bootstrap/route_reply.rs`) that echoes the nonce, retries a bounded number of times against
  a transient full queue and is LOUD when a reply still cannot be delivered
  (`init: FAIL route reply drop svc=…`) — six duplicated reply blocks collapsed into it.
- Parked asks (`src/route_park.rs`, host-tested): an ask whose target is stale/restarting is
  held and answered exactly once when the route is re-provisioned (`init: route resumed`),
  instead of answering STALE and letting the client re-ask in a loop; a re-ask replaces the
  parked entry, an exiting requester loses its asks, and overflow is loud. The client-side
  STALE re-ask loop in `budget.rs` is deleted (STALE is terminal for an ask).
- Policy is fail-closed: an unreachable policyd used to mean "allow" (privilege by outage); it
  now denies and names the outage (`!route-deny: … (policy unavailable)`).
- windowd's route-alias guards are deleted — the bind guard that rejected an answer equal to
  its own inbox and the matching drain refusal existed only because a v1 answer could not be
  correlated; the mandatory nonce makes that answer impossible to accept.
- Gate `scripts/check-init-sync.sh` grew the routing-v2 rules: no `query_route` anywhere, no
  alias guards in windowd, and no route reply built outside `route_reply::send_route_rsp`.
- Policy decisions are never silent any more: `nexus_ipc::policyd::exchange_status_on` waits
  for the reply (deadline-bounded blocking recv) instead of polling NONBLOCK against a
  wall clock, and statefsd distinguishes "denied" from "authority unreachable"
  (`statefsd: FAIL policy unreachable cap=…`, still fail-closed). This is the root cause of
  the intermittent `SELFTEST: statefs persist FAIL` (~1 in 14 smp1 boots since 2026-09-07):
  a policyd that was alive but not scheduled inside 500 ms looked exactly like one that never
  answered, and the caller then denied without a witness.
- Proven 2026-09-10: `just test-all` green (exit=0) over smp1, visible, reset and the five
  OTA lanes — zero malformed asks, zero dropped replies, zero policy-unreachable events, and
  the park observed working in every lane (`init: route resumed svc=selftest-client -> pinched`
  exactly three times, one per restart cycle of the supervision probe).
- RFC-0093 §1 amended with implementation evidence: an ask parks on an UNRESOLVABLE target,
  never on the target's readiness — waiting for readiness inside a synchronous route ask is
  cyclic (`bundlemgrd` asks for `metricsd`, which boots from the volume `bundlemgrd` serves).
  Readiness ordering is the stage fence (P5).

### Changed - 2026-09-09 (TASK-0324 P2: `@ready` announce — `init: up` is the service's own readiness, not a resume)

- `nexus_service_entry::ready(marker)` is the ONE readiness point of a service: it prints
  `<svc>: ready` through the folding-aware `debug_println` and announces `@ready` (a nonce-less
  `ROUTE_GET` on the child's control slot, one-way — no reply frame may land in the child's
  control RSP queue). 29 ready sites migrated (every OS service and driver, incl. gpud/windowd/
  touchd); logd's duplicated ready print + yield removed; policyd's stub transport no longer
  claims `ready`.
- init: `src/ready_table.rs` (host-tested, bounded set keyed by pid; refuses unknown pids and
  double announces), responder arm `@ready` emits `init: up <svc>` (same RFC-0068 fold predicate)
  or `init: FAIL ready <reason> svc=…`; the supervision sweep clears the entry on exit so a
  respawned instance announces afresh. The spawn-time `init: up` prints in `orchestrator.rs`
  and `volume_spawn.rs` are DELETED (RFC-0013 A1 is now literally true).
- Gate `scripts/check-init-sync.sh` (in `just check`): a `: ready` marker printed through any
  funnel other than `nexus_service_entry::ready`, or an `init: up` written outside the responder
  arm, fails the build. Harness: `init: up <svc>` is presence-checked, no longer in the strict
  init-order loop (services reach readiness in scheduler order).
- Docs: `09-nexus-init.md`, `06-boot-and-bringup.md`, RFC-0013 A1/A4 amended, `os-markers.md`,
  RFC-0093 checklist.
- Lane findings folded into the package: logd's and virtioblkd's bespoke route probes (64
  re-sends of one ask, filling init's control queue so `@ready` found no room) replaced by
  ONE `route_with_nonce_budgeted` ask; the announce is a few non-blocking attempts (a waiting
  block driver deadlocks init's volume pass); `init: up dsoftbusd|hidrawd|touchd` were
  spawn-fakes with no readiness behind them in headless/smp1 — moved to where their `ready`
  is required (`REQUIRE_DSOFTBUS` block / `full` profile). Kernel finding for P5: a blocking
  IPC send arms its timer wakeup before the first attempt and does not disarm it on an
  immediate error.
- Proven 2026-09-09: `just test-all` green (exit=0) over smp1, visible, reset, ota, ota-bundle,
  ota-bundle-resume, ota-bundle-delta and ota-backstops — zero `FAIL ready announce` lines
  fleet-wide, `init: up <svc>` following `<svc>: ready` in every lane, and the TASK-0076B
  closure proven in the same run (`APPHOST: mounted hash=` present, pixel proof 40.1 %
  non-black, 26.0 diff vs splash).

### Added - 2026-09-09 (TASK-0324 P1: RFC-0093 display handoff & boot-stage contract + ADR-0062)

- `docs/rfcs/RFC-0093-display-handoff-and-boot-stage-contract.md` (Draft seed): routing v2
  (nonce mandatory in `ROUTE_GET`/`ROUTE_RSP`, replies parked in init until the target's
  `@ready`, `STATUS_STALE` only for dead supervised targets, fail-closed policy), readiness
  verbs `@ready`/`@stage` on the control channel, ONE kernel timeline stage fence
  (Platform=1 < DisplayReady=2 < SessionStart=3 < ShellVisible=4; WAIT-only capability at a
  declared child slot), ONE slot topology crate (`nexus-service-topology`) for init, services
  and app children, windowd↔gpud handoff v2 (attach ack with mode + content rect, `OP_REVEAL=13`
  / `STATUS_REVEALED=3`, present `seq` echoed by acks, `OP_GET_DISPLAY_MODE` retired in favour
  of `boot_display_mode()`), pixel proof as the display gate; byte-exact frame tables, deletion
  list + structure gates per phase, marker three-way SSOT changes.
- `docs/adr/0062-boot-stage-fence-and-readiness-barriers.md` (Accepted): init synchronizes
  boot ONLY through `@ready` and the stage fence — `yield_()`, resume order, time caps and
  marker presence are forbidden as barriers; fence capability WAIT-only (kernel rights mask in
  scope of P5 if needed).
- Indexes updated (RFC + ADR), TASK-0324 P1 delivered, IMPLEMENTATION-ORDER active row; the
  TASK-0068 end-state moves its gpud readback op to 14 (13 = `OP_REVEAL`).

### Changed - 2026-09-09 (Sub-80 reconciliation: 8 ledgers closed with their actual solution, 9 rewritten to end state, IMPLEMENTATION-ORDER condensed)

- Every non-Done task ledger < 0080 outside the network family was audited against the
  code (three ground-truth sweeps). Closed as Done with the delivered solution recorded in a
  "Closure 2026-09-09" section: TASK-0011B (RFC-0020 Complete), TASK-0037 (TASK-0289 `nxboot`
  + measured boot handoff), TASK-0041 (kernel lock budgets, ADR-0049), TASK-0054B (QoS/
  affinity ABI + init placement + `ui runtime floor` gates), TASK-0054D (RFC-0085 kernel-owned
  VA + shared RO atlas VMO), TASK-0076B (app-host mount path). Closed by decision: TASK-0050B
  (no recovery console in the end system) and TASK-0079 (the app-host interpreter is the one
  DSL execution tier — AOT retired).
- TASK-0076B closing package: `APPHOST: mounted hash=` (app-host's post-mount line) is now
  declared in `proof-manifest/markers/ui.toml` (`visible` profile) and required by the
  `visible` lane's display-truth block in `scripts/qemu-test.sh` — the DSL-shell mount was
  emitted but never gated.
- TASK-0079 dual structure removed: `docs/dev/dsl/codegen.md` + `incremental.md` deleted;
  AOT tier removed from `overview.md`, `runtime.md`, `cli.md`, `syntax.md`, `perf.md`,
  `testing.md`, `project-layout.md`, `ir.md`, `principles.md`, `TRACK-DSL-V1-DEVX.md`;
  TASK-0080 header note updated.
- Rewritten to their end state ("End-state rewrite 2026-09-09" sections, decisions incl. what
  gets deleted + the gate against its return, packages with blast radius, exact marker
  strings): TASK-0054C (IPC perf contract + `call` fastpath), TASK-0033 (reopened: `pkg:/` VMO
  pass-through + ONE payload-VMO header codec), TASK-0077B (keyed `$state`, complete binds,
  async recipes), TASK-0077C (recut to the runtime long-session/large-data contract —
  emit-generation arena + subtree re-emit; VirtualList/Table/Timeline/NativeWidget retired
  because paging is already QuerySpec + `tail()`; ledger file renamed; arena ownership moved
  from the TASK-0311 backlog), TASK-0074 (modal semantics in the DSL runtime), TASK-0066 (WM
  zones: thirds/occupancy/reflow/feed/policy), TASK-0067 (clipboardd single authority +
  `svc.clipboard` + DnD routing; absorbs 0087 + the 0122C clipboard bridge), TASK-0067B
  (clipboard history panel), TASK-0068 (screencapd over the ONE readback authority from
  TASK-0324 P6).
- `tasks/IMPLEMENTATION-ORDER.md` condensed 630 → ~205 lines: active lanes, Sub-80 tracking
  (Phase 1 one row per task, closed-by-reconciliation table, Phase 2 order
  `0054C → 0033 → 0077B → 0077C → 0074 → 0066 → 0067 → 0067B → 0068`, network HOLD), completed
  lanes as paragraphs, rules (visible-proof-surface + Orbital-level gate promoted to rules);
  the duplicate Done table is gone (STATUS-BOARD is the one Done list).
- `tasks/STATUS-BOARD.md`: rows/notes for the eight closures, the stale "Planned UI/DSL
  Insertions" table replaced by a status snapshot, group counters recomputed mechanically.

### Fixed - 2026-09-09 (TASK-0324 P0: build truth + display truth — `just start` was black with every marker green)

- Root cause of the black `just start` window since gpud moved onto the
  system volume (TASK-0321 P4b): `scripts/build.sh` wired the `virgl` cargo
  feature only into the embedded init-lite loop, which no longer contained
  gpud, and built every volume bundle with a literal `--features os-lite` —
  a 2D-only gpud on a `virtio-gpu-gl` device. Its 2D plane-row scanout
  (`SET_SCANOUT{y=1600}` into the tall VMO) is black on every GL display
  backend (they blit the scanout texture from row 0), while
  `gpud: display ready`, `display: first scanout ok` (windowd's send, not a
  pixel) and `chain G4 scanout ok` all stayed true; `gpud: cpu fallback` was
  folded into `WARN gpud 8/8`. The embedded and the bundle build also wrote
  the same `target/…/release/gpud` with different features (last one wins).
- Build truth: per-service cargo features live ONLY in
  `[package.metadata.nexus-service]` (`features`, `feature_profiles` keyed on
  env such as `GPU_MODE=virgl` → `virgl`, `QEMU_SESSION_MODE=proof` →
  netstackd `qemu-smoke`); `scripts/discover-services.sh` resolves them
  (`--cargo-features/--feature-key/--elf-path/--stack-pages`) for the
  embedded table, the system-volume bundles and the execd payloads
  (`kind = "payload"`) alike; ELFs are published under
  `build/services/<svc>/<feature-key>/payload.elf`; `meta/launch.json`
  carries `features`; `scripts/check-bundle-provenance.sh` (end of every
  build) greps the gpud bundle for its provenance line; `just check` gains
  `build-truth` (no `--features os-lite` literal, no `*_CARGO_FLAGS`, no
  `target/…/release/<svc>` path in build scripts). Deleted: the virgl
  special block, the `INIT_LITE_SERVICE_*_CARGO_FLAGS` override (also the
  harness-side netstackd one the bundle build silently ignored), the
  hidrawd/touchd/inputd stack-pages `case` (manifest data), the
  `INIT_LITE_SERVICE_METRICSD_STACK_PAGES` proof override. `dep-gate` and
  the os-slice diag scan the resolved feature sets (virgl code was never
  linted before).
- gpud: `gpud: features=…` is the first raw UART line (build provenance);
  `backend/scanout_policy.rs` (pure, host-tested) decides GL render target vs
  2D plane row from the device's VIRTIO_GPU_F_VIRGL offer (read in both
  builds) — a GL device without the virgl feature or without a passing draw
  self-test is FATAL (`gpud: FAIL virgl device needs virgl feature` /
  `… gl draw unavailable on gl device`), and `gl_scanout_init` failure on a
  GL device is `gpud: FAIL gl scanout init` + exit instead of the deleted 2D
  retry (`gpud: gl scanout fallback 2d` is gone). `gpud: FAIL …` lines fail
  every lane (FAIL-marker gate, not allow-listable).
- Display truth: new proof profile `visible` (`just ci-os-visible`, in
  `test-all`): virgl on egl-headless with a VNC listener
  (`QEMU_VNC_DISPLAY`, launcher), `tools/pixel_proof_on_marker.py` snapshots
  the host framebuffer at the splash (`gpud: completion wait …`, raw in every
  boot mode) and first-frame markers,
  `tools/pixel_proof_judge.py` requires the desktop to be non-black and to
  differ from the splash; `tools/rfb_grab.py` is the one RFB grab shared with
  `tools/visual-postflight.py` (`--diff-against`, `--min-nonblack-pct`).
  `just start-vnc` exposes the same VNC listener (127.0.0.1:5979) for
  judging an interactive boot (QEMU refuses VNC beside a windowed GL
  context, so `just start` itself stays VNC-less and the launcher rejects
  that combination loudly); under `GPU_MODE=virgl` the harness requires
  `gpud: features=os-lite,virgl` and rejects `gpud: cpu fallback`.
- Two facts the manifest SSOT surfaced (they were never in effect before):
  `stack_pages` in the manifests (gpud 2, imed 4, hidrawd/touchd/inputd 1)
  had never been in effect for volume services — every bundle silently got
  8 — and honouring them overflowed gpud's stack in the virgl attach
  (`[USER-PF] STORE` below the stack base) and killed touchd before its first
  line; all five now declare the proven 8. touchd demoted itself to Idle QoS
  (a boot-ladder service must not); it now runs at Normal QoS like
  hidrawd/inputd — its `touchd: os service payload ready` still never prints
  in proof boots (a resumed task that does not run for the whole boot; no lane
  has required the `full` display ladder since 2026-07), recorded as a
  TASK-0324 P5 determinism item. The `visible` lane uses the headless ladder
  plus the display-truth gates.

### Fixed - 2026-09-08 (live debugging: `just start`, hidden FAIL markers, UART folding)

- Kernel scheduler: a blocking syscall (`ipc_recv` v1/v2, `ipc_send`,
  `waitset_wait`, `fence_wait`, `wait`) that found nothing else runnable on
  its hart used to "self-wake": it re-enqueued the blocked task on its home
  queue and at the same time resumed it on the current hart to retry the
  ecall. Under SMP any idle hart could steal that queue entry and run the
  same task on the same user stack — two harts executing init during the
  volume spawn pass, visible as two identical `[USER-PF] INST @ sepc=<stack
  VA>` dumps for one pid, then `virtioblkd: endpoint defect`, no splash and
  no greeter (2–5 of 8 interactive 4-CPU boots; never at 1 CPU). The hart
  now parks instead (`park_hart_or_self_wake`: `current = PID 0` → the trap
  epilogue stages the hart's own idle re-entry frame, the waiter registration
  stays, the eventual wake enqueues the task exactly once); the legacy
  self-wake survives only before the SMP runtime is released (single-hart
  bring-up) and for kernel-mode tasks (the S-mode tasks the kernel selftest
  spawns in `interactive-full` boots: `cpu_main` dispatches U-mode frames
  only, so a parked kernel-mode task would be dropped by the idle loop after
  its wake — `watchdog: no progress`). Parking exposed what the spin had been masking: an external
  (PLIC) interrupt that lands on a hart idle in S-mode used to be claimed and
  COMPLETED without delivery (`drain_undelivered`), so a bound level source
  re-asserted at once and the boot hart took S_EXT traps back-to-back without
  ever reaching its idle loop — the block-plane IRQ was never delivered and
  every volume spawn timed out (`init: volume spawn FAIL reason=query`). The
  S-mode trap now claims into a per-hart stash (source stays masked, no
  storm) and the idle loop's `dispatch_external` delivers it under the BKL.
  The BKL's cpu0-right-of-way backoff spin now services TLB shootdown
  mailboxes like the try_lock spin, and the unlocked phase-B byte moves
  (`vmo_create` zeroing, `exec` image copies — SIE=0 in trap context, so a
  shootdown IPI cannot interrupt them) run in 64 KiB chunks with a mailbox
  poll between chunks: a 4 MiB framebuffer VMO memset plus TCG jitter had
  parked the requester past the 400 ms ack budget (`tlb shootdown ack
  timeout hart=2 … acked=3`, 2 of 8 interactive-full boots). The KPANIC line
  now names the silent hart's last activity (`activity=class<n>:0x<detail>`:
  1 trap scause/nr, 2 phase-B zero, 3 phase-B copy, 4 idle loop).
- Kernel TLB shootdown: a waiting initiator now services its own mailbox
  while it spins for acks. Two initiators are possible since `vm_unmap`
  shoots down in phase B with the BKL dropped (a task exit's AS-destroy
  shootdown runs under the BKL on another hart); each waited for the other
  and neither could take a trap (BKL held, or SIE=0 in trap context) — the
  residual `tlb shootdown ack timeout hart=2 … activity=class1:0xd10`
  (fault-probe kill path vs. cpu0's unmap) in 1 of 5 interactive-full boots.
- Kernel user-fault kill path: with nothing runnable left on the hart it
  sret'd into PID 0's stale frame (the boot hart's S-mode context) — the
  fallback A3 had already retired for syscalls, unreachable while blocking
  syscalls self-woke and reached the moment they parked (hart 2 after
  killing the fault-probe, silent for the rest of the boot, 1 of 8). It now
  stages the hart's own idle re-entry frame like the ecall epilogue. The
  gate for that re-entry is the per-hart `cpu_main::sched_loop_entered`
  flag, not the global `smp::runtime_ready()`: the boot hart still runs the
  kernel selftests in kmain while the secondaries already schedule, and its
  PID 0 frame is then the LIVE bring-up context that must be resumed, not
  abandoned. Kill path, blocking-syscall park and ecall epilogue share the
  predicate.
- Kernel kill paths (user fault, ecall-bounds, unresumable task) now wake a
  parent parked in `wait` for that child, exactly as `sys_exit` does. Masked
  until blocking syscalls stopped self-waking: init, blocked in `wait` for
  the supervised fault-probe, stayed parked after the kernel killed the
  probe — `SELFTEST: supervision restart ok` was the last line of the boot
  (1 of 5 interactive-full boots).
- Kernel TLB shootdown no longer waits on harts parked in the scheduler's
  WFI idle (`CPU_IDLE_MASK`): an idle hart has no user translation live and
  flushes at its next user dispatch (`poll_mailbox` before the context
  switch); a lost/late IPI to a sleeping hart therefore cannot become a
  `tlb shootdown ack timeout` panic (seen in 3 of 6 interactive 4-CPU boots
  once the user-fault dump no longer masked the window). The BKL wait loop
  services shootdowns too, and the panic path logs `KPANIC: … hart= epoch=
  requested= acked=` evidence before dying.
- nxboot normalizes the boot hart: OpenSBI on `virt` hands the image to a
  random hart under MTTCG; every interactive boot on hart ≠ 0 (≈ 3 of 4 since
  July) ran SMP DEGRADED (the boot hart was "started" as its own secondary),
  the block-plane IRQs landed on the wrong hart (2 s timeout reads) and the
  volume spawns failed (`volume spawn FAIL reason=header`). The winner now
  starts hart 0 at the loader entry and stops itself — every boot is a
  hart-0 boot, like the deterministic test lanes.
- init pins policyd's client slots (reply inbox 0x9/0xA, logd 0xB): a
  redundant clone of the server pair had displaced them, so every policyd
  audit record and the core-log probe went to a dead slot
  (`SELFTEST: policy allow audit FAIL`, `core services log FAIL`).
- init clamps a placement mask that hits no online CPU to any-CPU (counted
  as `clamped=` in the summary) instead of 22 `affinity FAIL` lines per
  1-CPU boot.
- nexus-metrics OS client replies on the caller's private CAP_MOVE inbox,
  nonce-correlated (metricsd's response endpoint is shared by every client);
  the selftest's rate-window wait is time-bounded (a spin cap ran out before
  one virtual second passed, leaving every later metrics/tracing proof
  `rate_limited`).
- statefs `STATUS_BUSY` (fsck quiesce window) is a distinct transient
  `StatefsError::Busy` retried inside the client's bounded op budget — it
  used to map to `Corrupted`, which keystored reported as MALFORMED and the
  selftest as `device key pubkey FAIL (keygen status=2)` whenever the
  selftest's fsck proof overlapped the device-key persist.
- statefsd's RFC-0091 put seam re-asks policyd up to three times when an
  eval got no answer within its budget (a busy authority is a transient, a
  DENY is a verdict); once exhausted it refuses with its own witness
  `statefsd: abi eval unreachable …` instead of a look-alike `abi deny`
  (the occasional `SELFTEST: statefs put FAIL` in second boots).
- keystored's device-key persist names its failing leg (`keystored: persist
  FAIL step=get|open|seal|put err=<label>`) and the raw wire status
  (`persist put status=0x..`, via `StatefsClient::put_status`) — the rare
  multi-boot `device key pubkey FAIL (keygen status=2)` (a refused put whose
  record still lands) reproduced once in 16 lane runs and never named its
  status before.
- Kernel user-fault dumps fold in interactive boots to the one head line
  (`NEXUS_LOG_EXPAND=trap` or a proof boot prints registers + stack).
- Egress probe uses port 8090 as the denied example (8080–8082 are the
  selftest's own exposures, reachable via the RFC-0092 hairpin).
- RFC-0068 folding restored for interactive boots: app-host arms verdict
  folding and routes its markers through the folding funnel; init's
  post-bootstrap route/volume-spawn traces fold unless expanded; ingressd
  folds routine markers (refusals stay raw).

### Added - 2026-09-08 (TASK-0052 P3: ingressd OS — inbound gateway end to end; TASK-0052 Done)

- netstackd facade (RFC-0092 §5 prerequisites): generic in-facade loopback and
  hairpin — `127/8` listeners never touch the NIC, a connect to `127/8` or to
  the interface's own address pairs with the local listener of that port
  (real `0.0.0.0` listeners included) through a bounded pending queue; peer
  close ⇒ end-of-stream; 512-byte pair buffers; stream slots reused; new
  additive `OP_PEER_ADDR` (`OsTcpStream::remote_endpoint`).
- `ingressd` runs: declarative wiring (server 3/4, reply inbox 5/6, policyd 7,
  netstackd 8), system-volume bundle, `ipc.core` + `policy.delegate`, the one
  `address = "any"` profile; the gateway binds each registered exposure's
  NIC-facing port, admits peers by `OP_PEER_ADDR` → CIDR → token bucket,
  dials the loopback backend and relays within a per-turn budget; refusals
  print `ingressd: deny (reason=…)` and count `ingress_denies_total{subject}`.
- Selftest declares three exposures and proves over the real facade:
  `SELFTEST: ingress allow ok`, `ingress intent deny ok`, `ingress cidr deny
  ok`, `ingress rate ok` (+ `ingressd: ready|port open|deny` in the ladder).
  Open items (UDP data plane, listener-close op, TLS slot) → TASK-0323.

### Added - 2026-09-08 (TASK-0052 P2: ingressd host core + `[[expose]]` grammar)

- `[[expose."<subject>"]]` (RFC-0092 §1) compiles through ONE grammar file
  (`userspace/policy/src/expose.rs`) used by the host `policy` crate, policyd's
  build (validation) and the new `ingressd` build (`EXPOSE_ENTRIES`); bounds,
  `(port, proto)` uniqueness across subjects and the undelivered TLS slot are
  parse errors. `nx policy validate` reports `exposures`.
- New `source/services/ingressd/` (host-testable `no_std` core, not yet
  embedded): identity-bound intent registry with policyd as fail-closed
  authority, CIDR accept filter, deterministic token bucket, bounded stream
  relay and UDP peer table, wire `I`,`G` v1 with the `policy|identity|limit|
  tls|cidr|rate` reason vocabulary. Proof `tests/ingress_host/` (allow end to
  end + `test_reject_intent_policy_denied`, `_forged_intent_sender`, `_cidr`,
  `_rate_exceeded`, malformed frames, IDL↔wire pin, shipped-table consistency).

### Added - 2026-09-08 (TASK-0052 P1: inbound default-deny — only the gateway binds `any`)

- The shared policy grammar refuses `[[net.bind]] action = "allow" address =
  "any"` for every subject but `ingressd` (`AnyBindNeedsGateway`;
  `compile_for(subject, …)`), so a non-loopback bind without an exposure
  intent is refused at netstackd's seam. Host proof
  `test_reject_nonloopback_bind_without_intent`; QEMU `SELFTEST: ingress
  deny ok` (the selftest's bind to the NIC-facing address answers
  `STATUS_DENY`, `!cap-deny … class=net.bind … addr=any`).

### Added - 2026-09-08 (TASK-0052 P0: RFC-0092 Service Exposure Contract seed + ADR-0061)

- Inbound becomes default-deny by contract: only the `ingressd` gateway may
  bind a non-loopback address; services declare exposures
  (`[[expose."<subject>"]]`: port/proto, CIDR allow-list, token-bucket rate,
  TLS slot, loopback backend) and register them by kernel identity; the
  gateway filters and forwards. ADR-0061, IDL seed `ingress.capnp`,
  `docs/security/ingress.md`. Execution TASK-0052 P1–P3.

### Added - 2026-09-08 (TASK-0043 P4: one deny taxonomy + deny counters — TASK-0043 Done)

- `nexus_ipc::audit::DenyReason`: the single vocabulary every enforcer
  names its refusals with (`policy`, `abi-rule:statefs`, `ingress-denied`,
  `egress-denied`, `abi-mode`, `quota-exceeded`); policyd's audit record
  and statefsd's quota deny line use it, unknown tokens are rejected on the
  reader side.
- Per-subject deny counters flushed to metricsd at most once per second
  with a cardinality cap (`nexus_metrics::deny_tally`): `egress_denies_total`
  / `ingress_denies_total` in policyd, `quota_denies_total` in statefsd.
- `docs/security/network-egress.md` (new) and the network boundary in
  `sandboxing.md` (`device.mmio.net` grant = bypass).

### Added - 2026-09-07 (TASK-0043 P3: egress policy proven through netstackd)

- The selftest connects through the facade against its `net.connect`
  profile: targets outside the CIDR or on a refused port are refused by
  policyd before any dial (`!cap-deny: enforcer=netstackd class=net.connect
  dst=…`), an allowed target is admitted, and a refusal under Learn mode is
  collected — `SELFTEST: egress deny ok` / `egress allow ok` / `egress learn
  collected ok` in the ladder. Host proofs `tests/security_v2_host/`
  (`test_reject_egress_cidr`, `test_reject_egress_port`,
  `test_reject_unattributed_connect`, allowed passes, default deny).
- Fixed netstackd's facade, which had served no client in any recorded boot:
  init now delivers its endpoint pair to the facade's fixed slots 5/6 (it
  landed at 3/4 since the volume spawn), and the facade runs at the Normal
  class with a timed kernel park instead of demoting itself to Idle (the
  strict-priority scheduler starved it after its first yield). First
  recorded `SELFTEST: icmp ping ok`.

### Added - 2026-09-07 (TASK-0043 P2: netstackd identity seam, `STATUS_DENY`)

- netstackd carries the kernel-attributed sender into every handler and asks
  policyd (`OP_ABI_EVAL` over init-wired fixed slots 7/8/9) before `connect`
  (`net.connect`), `listen` and `udp bind` (`net.bind` with the address
  class: loopback = 127/8 or the facade's loopback emulation, any otherwise).
  Refusal ⇒ new wire `STATUS_DENY` + `!cap-deny: enforcer=netstackd …`;
  unattributed senders and an unreachable policyd fail closed; subjects
  without an authored profile stay capability-only. `nexus_ipc::policyd::
  seam_admits` / `resolve_policy_slots` / `PolicySlots`;
  `test_reject_unattributed_connect`. netstackd gains `policy.delegate`.
- Fixed `scripts/build.sh`: volume services (netstackd, gpud, windowd,
  dsoftbusd, …) were only built when their release ELF was missing, so the
  QEMU image had shipped their first build since 2026-09-03; cargo now
  always runs for them (incremental). Admitted network tuples are cached per
  boot in netstackd (bounded ring) so dsoftbusd's connect retries do not cost
  a policyd roundtrip each.

### Added - 2026-09-07 (TASK-0043 P1: `/state` byte quotas enforced at statefsd)

- `statefs::quota` (rule, `check_put`, once-per-window warn latch) with
  usage recomputed from the replayed journal map (`used_under`), the
  `[quota."<subject>"]` declaration in the shared policy grammar
  (disjoint prefix sets, corpus fixtures), statefsd's build-time
  `QUOTA_ENTRIES` table and the put-seam gate: over the hard limit ⇒
  `STATUS_QUOTA_EXCEEDED` before the journal append (`statefs: quota deny …`,
  audited), over soft ⇒ `statefs: quota warn …` once per boot, `del` never
  denied. Host proofs `tests/state_quota_host/`; QEMU `SELFTEST: quota deny ok`.

### Added - 2026-09-07 (TASK-0043 P0: RFC-0072 `EDQUOTA` amendment + `/state` quota contract)

- Stable quota codes: statefs `STATUS_QUOTA_EXCEEDED = 12`
  (`StatefsError::QuotaExceeded`) and VFS `EDQUOTA = 14`
  (`VfsError::QuotaExceeded`), distinct from `ENOSPC`/`E2BIG`, with mapping
  tests. RFC-0072 amendment fixes the one `/state` quota model (TASK-0133):
  `[quota."<subject>"]` in the policy SSOT, attribution by declared prefix
  set, hard ⇒ deny before the journal append, soft ⇒ warn once per boot,
  `del` never denied; `docs/storage/quotas.md`. Enforcement follows in P1.
- policyd audit path: the logd append no longer waits up to 500 ms on a full
  logd queue (2 ms, deferred stays counted) and hot-path ALLOWs (delegated
  cap checks, argument evaluations) are not audited — every DENY is. Fixes
  the seams' cap-check timeouts under the icount profile that surfaced once
  v2 replies were audited correctly (TASK-0028 P3).

### Added - 2026-09-07 (TASK-0028 P3: statefsd argument-filter seam, authenticated ABI mode switch — TASK-0028 Done)

- statefsd's `put` is the first RFC-0091 enforcement seam: after the
  capability check it asks policyd `OP_ABI_EVAL` (new
  `nexus_ipc::policyd::abi_eval_on` over the init-wired slots); a refusal
  returns `STATUS_ACCESS_DENIED` and audits `statefsd: abi deny path=…`.
  Subjects without an authored profile are not governed yet
  (`STATUS_UNSUPPORTED` ⇒ capability-only; authoring every writer and
  flipping to deny is the tracked follow-up).
- policyd `OP_SET_ABI_MODE`: the one runtime policy transition —
  authenticated by the sender holding the new `policy.abi_mode` capability,
  epoch-guarded (`STATUS_STALE`), audited (`policyd: abi mode subject=… mode=…
  epoch=…`, `reason=abi-mode`), never persisted; refusals audit
  `reason=abi-rule:<class>`.
- Five new selftest markers in headless/smp1 (`SELFTEST: abi stale epoch
  reject ok`, `abi enforce allow ok`, `abi enforce deny ok`, `abi learn
  collected ok`, `abi mode switch auth ok`) prove the seam, the learn record
  at logd and the switch end to end. `SECURITY_STANDARDS` §4 names the
  exception.

### Added - 2026-09-05 (TASK-0028 P2: RFC-0091 learn pipeline + `nx policy learn-gen`)

- policyd evaluates ABI argument tuples for the seams: `OP_ABI_EVAL`
  (nexus-wire frame) applies the subject's profile, `limits` and mode in
  one place; in Learn mode a refused evaluation emits ONE bounded learn
  record to logd scope `policyd.learn` (dedup ring 64, token bucket 8/s
  burst 32, drop counter) without changing the decision. Mode table and
  collector live in `policyd/src/abi_learn.rs`, the handler in
  `abi_eval.rs`; every boot starts in Enforce.
- One learn-record format (`userspace/policy/src/learn_record.rs`, core-only,
  included by path in policyd) and the generator
  `userspace/policy/src/learn_gen.rs` behind `nx policy learn-gen <log>
  --subject <name> --out <toml> [--allow-any]`: a review-first
  `[abi_profile]` skeleton (dedup, sorted, capped and reported, any-interface
  binds held unless `--allow-any`). Proof: `test_learn_roundtrip` (learn →
  generate → shared schema → matcher), `cargo test -p nx --test policy_cli`.

### Added - 2026-09-05 (TASK-0028 P1: RFC-0091 matcher, codec v2, one policy parser)

- `nexus-abi` `abi_filter`: `net.connect` class, bind address class, port
  ranges, `limits`, epoch, and the RFC-0091 precedence engine (most specific
  rule wins, deny beats allow, no rule ⇒ deny, allow then limits) replacing
  first-match-wins; canonical-path gate before matching; wire v2 codec with
  v1 still decoding (`abi_filter/wire.rs`). `nexus-wire` policyd:
  `MAX_PROFILE_BYTES` 1024, `STATUS_STALE`, `OP_SET_ABI_MODE` frame.
- ONE `abi_profile` schema parser: `userspace/policy/src/schema.rs`, included
  by path in policyd's `build.rs`, which now emits a structured v2 table
  served through `policyd/src/abi_profile.rs`. Shared fixture corpus
  `policies/tests/` (`ok_*` / `reject_*`), `policies/base.toml` migrated to
  schema v2, `nx policy validate --write-manifest` regenerates the manifest.
- Reject suite `cargo test -p nexus-abi -- v2_reject` (shadowing, argument
  injection, regex DoS, stale epoch, unknown class, oversize) plus the parser
  corpus (`test_reject_regex_dos` at the grammar).

### Added - 2026-09-05 (TASK-0028 P0: RFC-0091 policy profile v2 seed)

- RFC-0091 fixes ONE policy-profile schema for ABI argument filters,
  egress and ingress: bounded literal matchers (statefs prefix + payload,
  `net.bind` ports + address class, `net.connect` CIDR + ports, `limits`),
  longest-specific-match with deny-beats-allow precedence (replacing v1's
  first-match-wins), an additive wire v2 with a monotone per-subject epoch,
  bounded learn records + `nx policy learn-gen`, and `OP_SET_ABI_MODE` as
  the single authenticated, epoch-guarded runtime transition. Execution
  TASK-0028 P1–P3; the netstackd seams follow in TASK-0043/0052.

### Changed - 2026-09-05 (TASK-0035 P4: close — the RFC-0089 OTA lane is complete)

- RFC-0089 status: Phase 10 kind 4 ✅, Phase B orchestration ✅ (journal
  resume, reuse index, bundle-delta); the §12.6 journal text matches the
  delivered NXSJ (bound to the target's NXSV digests). TASK-0035 Done —
  with TASK-0321 the whole RFC-0089 lane (boot images, verified system
  volume, bundle sets, reuse, deltas, journal resume) is proven in
  `test-all`.

### Added - 2026-09-05 (TASK-0035 P3: `bundle-delta` — a changed bundle ships as an RFC-0090 delta against the active volume)

- Engine: kind 4 `bundle-delta` (`kind_data` = base window sha256). The
  RFC-0090 `DeltaAdapter` gained a bundle mode whose target comes from the
  stream header and is bound by the assembler to the NEW index;
  `updates::bundle_delta` adds `VolumeBase` (one active window, byte-
  addressed) and `SetSink` (kinds 6/2/4). The base window is located on the
  ACTIVE volume before any write (`delta-base`); the reconstructed window
  takes the normal readback-verified path — `updated: component
  bundle-delta reconstructed (name=…)`.
- `nx image ota --bundle-set --delta-from-volume <active.img | dir>` emits
  changed bundles as `.nxdelta` streams (unchanged reused, new in full;
  JSON `bundle_set.delta`); `image fixtures --reuse-from` also emits
  `bundle-delta.nxs`.
- New QEMU lane `ota-bundle-delta` (`just ci-os-ota-bundle-delta`, in
  `test-all`): the crown flip with the changed bundle as a delta —
  `SELFTEST: ota bundle delta ok`.

### Added - 2026-09-04 (TASK-0035 P2: host reuse index)

- `nx image ota --bundle-set <dir> --reuse-from <active.img | dir>` ships
  only the bundles whose window digest changed against the device's
  `system-a` (read from a built disk image, or rebuilt from the factory
  bundle directory) and prints the reuse manifest (`bundle_set.shipped` /
  `.reused`); the device copies every reused window from its active volume
  while re-hashing it against the new index.

### Added - 2026-09-04 (TASK-0035 P1: NXSJ stage journal — a torn bundle-set stage resumes per bundle)

- `updates::stage_journal`: the `NXSJ` sector-1 journal of the inactive
  system slot (target volume + index digests, bundle bitmap, CRC-32). The
  assembler persists it after every verified or reused window (before the
  marker), reads it back on a restage of the same target, readback-verifies
  every journalled window against the new index (stale bits are cleared)
  and rewrites only the rest — `updated: restage resume (bundles=k/N)`.
  Shipped components are still streamed and hashed; verification is never
  skipped. The NXSV commit zeroes the journal.
- New QEMU lane `ota-bundle-resume` (`just ci-os-ota-bundle-resume`, in
  `test-all`): QMP power cut at the first `updated: bundle reused`, boot 2
  restages and resumes (`SELFTEST: ota stage resume ok`).

### Changed - 2026-09-04 (TASK-0321 P5: boot-image floor — apps and `pkg:/` come from the system volume; TASK-0321 Done)

- App bundles live on the verified system volume: `nx app compile` emits the
  ui-program payload + `meta/app.properties`; `scripts/build.sh` packs every
  ui-program project (and the `system` data bundle) next to the services.
  bundlemgrd reads the launcher registry from the volume and serves
  `GET_PAYLOAD` from it; the baked `APP_REGISTRY`/`APP_PAYLOADS` tables are gone.
- New bundlemgrd ops `GET_INDEX` (NXSV-verified index bytes) and
  `GET_FILE_VMO` (any entry, digest-checked, header-last). packagefsd mounts
  `pkg:/` from that index and reads files on demand through one reusable
  VMO — `packagefsd: mounted (system volume slot=… bundles=N files=M)`;
  the RFC-0012 `FETCH_IMAGE` RAM image and the pkgimg v2 transcode are
  retired (`FETCH_IMAGE` → UNSUPPORTED; `SELFTEST: bundlemgrd volume ok`
  replaces the fetch-image probe; the `ota publish b` re-read is gone).
- Fixed: packagefsd's bundlemgrd route was resolved by a nonce-less query
  that consumed the reply to its own server route (its own server pair
  came back) — the registry load never reached bundlemgrd and silently
  fell back to the seed image. Routes are nonce-correlated now and a
  failed mount names its step.
- Harness: the launcher's ready-grace is 200 s (measured ladder 123 s after
  `init: ready` under TCG plus host-load variance) and `RUN_TIMEOUT` 300 s;
  the early stop on the final marker is unchanged.

### Added - 2026-09-04 (TASK-0321 P4b: bulk volume read; gpud + windowd boot from the volume)

- blockproto (ADR-0044 amendment): `OP_ARM_VMO` / `OP_READ_VMO` /
  `OP_RELEASE_VMO` — a client arms a VMO (the message's moved cap) and
  virtioblkd streams a partition byte range straight into it in device
  runs (no IPC per 6 KiB). Codec caps a transfer at 16 MiB; one armed VMO
  per sender; the READ gate applies; `STATUS_NO_VMO` without an arm.
- bundlemgrd serves a bundle ELF with ONE block-plane round trip and
  hashes it out of the VMO; `bundlemgrd: bundle served (name=… read_ms=…
  hash_ms=…)` locates the cost. The selftest deny probe covers READ_VMO.
- gpud and windowd move to the system volume (14 services now; CORE,
  updated, bootctld stay embedded). Measured under TCG: windowd 7 MB read
  in 38 ms, hashed in 881 ms — the residual boot cost is SHA-256 on the
  emulated CPU (≈ 50 ms on real silicon); hash acceleration (Zknh /
  parallel verify) is a tracked follow-up, not a contract change.
- Fixed: the volume assembler re-parsed the active index and allocated
  scratch per reused bundle — on updated's never-freeing bump heap the 13th
  reuse OOM'd. One cached index + one scratch buffer per set.

### Changed - 2026-09-04 (TASK-0321 P4a: 12 services boot from the system volume; boot waves)

- init's boot shape (`bootstrap/core_plane.rs`): wave 0 resumes ONLY
  policyd, virtioblkd and bundlemgrd (server pairs + control channels
  first), grants the disk, runs the volume spawn pass, and only then mints
  endpoints, distributes every server pair and resumes the rest of the
  core — a volume-spawned service is wired exactly like an embedded one.
  `init: timing` gained `volume_ms=`.
- On the volume now (SSOT `scripts/system-volume-services.txt`): metricsd,
  settingsd, timed, abilitymgr, sessiond, netstackd, dsoftbusd, hidrawd,
  touchd, inputd, imed, pinched. The respawn arm re-execs a volume service
  from its kept read-only mapping (`RespawnContext::image_for`); the
  `SELFTEST: service restart ok` pilot (pinched) runs from the volume.
- `nx image fixtures --reuse-from <factory dir>` ships only changed bundles;
  `build.sh` bumps only metricsd in the NEXT set, so the `ota-bundle` lane
  proves device-side reuse (`updated: bundle reused`, count gate ≥ N−1:
  11 reused, 1 shipped) before the flipped volume serves all 12.
- Finding: a resumed service without its server pair retries its route
  probe and each retry parks a moved reply cap in init's 256-slot table —
  resuming the whole core before the ~100 ms pass exhausted it. Finding
  (measured): the 6 KiB block plane costs ~1 ms per round trip; gpud +
  windowd (7.5 MB) would add 1.3 s of boot, so they stay embedded until
  P4b (bulk `OP_READ_VMO` volume read).
- Contract consequence: a boot-image update on a volume-based system
  carries its PAIRED volume. `nx image fixtures` builds `os-B.nxs` as
  boot-image + system-volume (factory set paired with os-B, zero bundle
  components — all reused); the `ota-flip` lane gates the volume rungs on
  both boots. Before this the flipped slot booted without services.

### Added - 2026-09-03 (TASK-0321 P3: bundle-set apply — the system volume travels with the flip)

- The device engine accepts RFC-0089 §12 bundle sets: `system-volume`
  (kind 6, index + signed NXSV paired with the set's boot image) and
  `bundle` (kind 2, one index window each) behind the ordering contract
  `[boot-image|delta]?, system-volume, (bundle)*` and the new rejects
  `order | volume-binding | bundle-not-in-index | volume-digest`;
  `ComponentSink::commit_set` closes a set atomically.
- `updates::volume_apply::VolumeAssembler` (generic, host-proven) writes
  the inactive system slot: index first, bundle windows readback-verified,
  unshipped bundles copied from the ACTIVE volume against the new index
  (`updated: bundle reused`), whole-volume readback, NXSV LAST — a valid
  NXSV exists only over a complete byte-identical volume (power-cut
  matrix). `updated/volume_os.rs` is the block-plane device + markers;
  `updated: restage clean` is real.
- `nx image fixtures --system-bundles <dir>` emits `/updates/bundle-set.nxs`
  (os-B + the NEXT volume from `build/system-bundles-next`, metricsd@1.0.1),
  self-verified through the device engine at factory time.
- New QEMU lane `ota-bundle` (`just ci-os-ota-bundle`, in `test-all`; two
  boots, one uart): stage the set → switch → reset → `bundlemgrd: system
  volume verified (slot=b …)` → `init: spawn from volume svc=metricsd
  bundle=metricsd@1.0.1` → commit → `SELFTEST: ota bundle-set ok`; the
  selftest cross-checks bundlemgrd `VOLUME_STATUS` + `QUERY_BUNDLE` on
  boot 2 and `verify-nxupdate` gates the disk.
- `storage` / `storage-virtio-blk` declare the `nexus_env` cfg via
  `[lints.rust] unexpected_cfgs.check-cfg`: compiled for the HOST as a
  build-dependency (selftest-client → `updates` → `storage`) they no longer
  raise `unexpected_cfgs` under the warning gate.

### Added - 2026-09-03 (TASK-0321 P2: system-volume verifier + init volume spawn — metricsd boots from the volume)

- bundlemgrd verifies the system volume paired with the MEASURED boot slot
  (`bundlemgrd/src/volume.rs`): NXSV against the baked OS anchor
  (`policies/os-trust.toml`, same parser as nxboot), pairing on the booted
  image digest + rollback line, bounded index (≤ 256 KiB); serves a bundle's
  `payload.elf` into the caller's VMO hashed against the index entry digest,
  header last. Wire ops `QUERY_BUNDLE` / `GET_BUNDLE_ELF` / `VOLUME_STATUS`.
- init spawns volume services in a second pass after the MMIO grants
  (`bootstrap/volume_spawn.rs`: VMO → RO `vm_map` → `exec_v2`, no kernel
  change); `service_source.rs` includes `scripts/system-volume-services.txt`
  at compile time (single SSOT); `NEXUS_VOLUME_SPAWN=1` is the build default.
- virtioblkd partition gates are op-aware: system-a/b READ for bundlemgrd +
  updated, WRITE for updated only; `SELFTEST: blk system volume deny ok`.
- Markers gated in headless/smp1: `bundlemgrd: system volume verified (slot=`,
  `init: spawn from volume svc=metricsd`, `SELFTEST: blk system volume deny ok`.
- Fixed (latent, surfaced by the shifted init tail): `updated`'s marker
  writer and init's `debug_write_bytes` wrote UART lines byte-by-byte
  (`putc` per character), so any concurrent service output could tear a
  marker (`updated: ready (bootctl cl` + `abilitymgr: ready`,
  `SELFTEST: crash-loop apphost: start`) and the ladder/evidence assembler
  read it as missing/unknown. Both now write one fragment per `debug_write`
  (kernel-serialized under the UART lock).

### Added - 2026-09-03 (TASK-0321 P1: system-volume formats + builder)

- `storage::pkgimg_bundles`: pkgimg v3 (`PKGIMGV3`) — per-entry sha256,
  bundle table with contiguous 4 KiB-aligned windows, window sha256 (the
  reuse unit) and launch params (`stack_pages`, `global_pointer`);
  index-only parse for the boot-time read, lazy bundle/entry verification;
  7 tests incl. the `test_reject_pkgimg_v3_*` suite.
- `bootfmt::nxsv`: the RFC-0089 §12.2 system-volume descriptor codec
  (sign/verify, layout golden, reserved fail-closed).
- `nx image build --system-bundles <dir>` populates `system-a` (NXSV-last,
  paired with boot-a) and writes `<out>.system-a.pkgimg`; `nx image verify`
  verifies signature, pairing, volume/index digests and every bundle/entry
  digest (`system_a.absent` on a factory-empty slot); `nx image ota
  --bundle-set <dir>` emits `[boot-image, system-volume, bundle…]`
  (kinds 6/2 constants in `updates::component_set`; device engine accepts
  them from P3).
- Build: `scripts/system-volume-services.txt` (SSOT, pilot metricsd),
  `scripts/build.sh` emits `.nxb` bundle directories via nxb-pack, the
  launcher hands them to `nx image build`, `check-image-budgets.sh` gains the
  `system-a(vol)` row. Services stay embedded until P2 (`NEXUS_VOLUME_SPAWN`).
- nx structure: `commands/image_ota.rs` split out; `tests/image_volume_cli.rs`.

### Added - 2026-09-03 (TASK-0321 P0: OTA Phase B contract — verified system volume)

- RFC-0089 §12 is normative: pkgimg v3 system volume + signed `NXSV0001` root
  descriptor (NXBD shape, own magic; binds volume/index digests, build id,
  rollback index and the paired boot image's digest), component kinds
  2 `bundle` / 4 `bundle-delta` / 6 `system-volume`, ordering rule +
  `ComponentSink::commit_set`, bundlemgrd as verifier paired to the measured
  boot slot, op-aware partition gates, reuse + restage semantics, marker and
  reject vocabulary. Open question „volume format“ resolved. Status-at-a-
  Glance: Phase 9 ✅ (0140), Phase 10 ✅ kind 3 (0034), Phase B 🚧.
- ADR-0060: system-volume trust tier — `bundlemgrd` verifies and reads,
  `init` remains the sole spawner (mapped RO VMO → `exec_v2`, no kernel
  change), CORE never on the volume, one bundle model/registry
  (`BundleSource`), pilot service metricsd.

### Changed - 2026-09-03 (Sub-80 tracking + end-state ledger rewrites for Phase 1)

- `tasks/IMPLEMENTATION-ORDER.md`: the Defer-Bucket became the **Sub-80 Tracking**
  section — package rows for Phase 1 (sub-54 without networking, order
  0321 → 0035 → 0028 → 0043 → 0052), a HOLD table for the dsoftbus family
  (joint review pending), the Phase 2 table (0054–0079).
- Ledgers TASK-0321, 0035, 0028, 0043, 0052 gained a binding „End-state
  rewrite 2026-09-03“ section (decisions, packages, `test_reject_*`,
  markers, corrected touched paths, DoD) — production-grade end system,
  no interim implementations. Phase B decisions: pkgimg v3 + signed NXSV,
  bundlemgrd = verifier, init = sole spawner, pilot metricsd,
  `ComponentSink::commit_set`, op-aware partition gates, one bundle
  authority. Security: one policy-profile schema v2 (0028) shared by
  0043/0052/0189/0229; quota model = TASK-0133 at statefsd; egress +
  ingress share the netstackd identity/deny prerequisite.

### Added - 2026-09-03 (TASK-0055D: dev-mode display/profile presets for QEMU)

- SystemUI manifest registry gains **presets**
  (`source/services/systemui/manifests/presets/<id>/preset.toml`, 7 shipped:
  `phone-portrait/-landscape`, `tablet-portrait/-landscape`, `laptop`,
  `laptop-pro`, `convertible`): registered profile + shell pairing, w×h@hz,
  orientation, dpi class, emulated input. `systemui::resolve_preset` /
  `switch_preset_shell` validate deterministically (unknown ids, disallowed
  shell, mode outside `[320, 1280×800]` or contradicting orientation,
  non-pace-able Hz); 13 new host tests incl. the `test_reject_*` suite and
  the convertible tablet↔desktop switch preserving device identity.
- `nx ui preset list|env <id>`: resolves a preset into the launcher env
  `just start` already honours (`QEMU_GPU_XRES/YRES` → fw_cfg display-mode,
  `QEMU_PROOF_POINTER_SOURCE`, `NEXUS_PROFILE_INPUT_*`, `NEXUS_UI_PRESET_*`);
  unknown preset = `validation_reject` (exit 3) listing the valid ids.
  `just start-preset <id>` / `just preset-list` recipes.
- windowd prints `windowd: ready (w=<w>, h=<h>, hz=120)` and
  `display: mode <w>x<h> argb8888` for the mode it actually resolved
  (byte-identical to the ladder literals at the 1280×800 baseline); a
  600×800 preset boot now reports `w=600` / `600x800` instead of the
  baseline literals (boot-proven: `windowd: display mode 600x800` →
  `windowd: ready (w=600, h=800, hz=120)`).
- Retired `tools/systemui_profile_qemu_devices.py` (no callers; superseded by
  the registry-backed `nx` command).
- Honest recut: Hz stays 120 (pacer SSOT), mode ceiling 1280×800 (layout
  max), guest profile/shell still follow product + `ui.shell.mode` —
  guest-side preset ingestion seeded as TASK-0322.

### Changed - 2026-09-03 (OTA lane reconciliation: Phase B ledger seeded)

- `tasks/TASK-0321` seeded: RFC-0089 §12 Phase B (verified `system-a/b`
  volume, service migration out of the boot image, `bundle` components with
  unchanged-bundle reuse) had no execution ledger although TASK-0035 was
  parked behind it. Board lane row 12; 0035 now depends on 0321.
- Ledger hygiene: TASK-0198 `Draft` → `In Progress` (Phase 1 delivered
  2026-08-25 as lane package 1); stale TASK-0315 `Draft` board row → Done.

### Added - 2026-09-01 (TASK-0034: `.nxdelta` boot-image deltas — RFC-0090)

- **`.nxdelta` v1 stream format** (RFC-0090, the normative execution of
  RFC-0089 §11's reserved seam): deltas are `.nxs` v2 COMPONENT KINDS
  (kind 3 `boot-image-delta`), never a new container. The component's
  `size`/`sha256` describe the DELTA STREAM — the manifest signature binds
  the payload before any decoder runs; target truth rides the verbatim
  signed NXBD in `kindData`. Base substitution closes in O(1): the
  stream's `base_sha256` must equal the loader-verified ACTIVE NXBD's
  digest (reject `delta-base` before any write); malformed streams reject
  `delta-format`; reconstruction flows through the UNCHANGED readback/
  NXBD-last tail. New crate `userspace/nxdelta`: bounded no_std streaming
  decoder (header-sized carry, no per-record allocation) + deterministic
  host emitter (rollsum index, greedy scan, COPY coalescing — emit twice
  ⇒ identical bytes). Stored ADDs in v1; zstd reserved behind an
  RFC-0009 D4 decision. Resume = RFC-0089 §8 idempotent restage (no
  checkpoint files).
- **Emission**: `nx image ota --delta-from <base>` (an append-shaped 2 MB
  change deltas to ~10 KB); `nx image fixtures` ships two new factory
  fixtures (a real reconstruction with a COPY window over the running
  image + the wrong-base deny).
- **Proofs**: `tests/nxdelta_host` (format floor) +
  `component_set_delta.rs` (REAL engine × REAL adapter: byte-identity,
  deny-before-write, truncation, power-cut restage) on the host; in QEMU
  the headless/smp1 ladders gate `updated: stage rejected (delta-base)` →
  `SELFTEST: ota delta base deny ok` → `updated: component
  boot-image-delta verified` → `SELFTEST: ota delta stage ok`.

### Added - 2026-09-01 (TASK-0140: Updates v1 UI/CLI over the real OTA engine)

- **`nx update` CLI** (canonical `nx`, no new binary): offline surfaces over
  built artifacts — `status` decodes BSB + slot NXBDs through the same
  `bootfmt` codecs the loader links, `check` enumerates `/updates/*.nxs`
  and verifies every candidate through the REAL device engine (baked
  anchor + disk floor), `stage` is the RFC-0089 §9 provisioning drop
  (verify FIRST, stable reject vocabulary, then write), and
  `switch`/`rollback` are honest preflights (`applied=false` — the live
  transitions belong to the device). Process-boundary tests lock output,
  rejects and exit classes; the `ota-flip` harness now runs
  `nx update status` against the disk the LIVE machinery just wrote
  (`verify-nxupdate`) — the honest CLI↔live-services seam, since no
  host↔guest transport exists.
- **Settings → Info → System update** (DSL sub-page, appearance pattern):
  every field is service truth from `svc.updates.status/feed/check`
  (updated forwards bootctld's status pinned at 17 bytes + an 8-byte
  staged-build tail); action rows ask the engine and render success, the
  machine's reject, or the policy DENIED state — no control that lies.
  Page logic host-proven in the settings conformance suite; the live read
  surface gated as `SELFTEST: updates surface ok` (status/feed/check
  coherence against the boot authority) in headless + smp1.
- **`updates.manage` gate** (deny-by-default): `updated` is now an
  enforcement point (`policy.delegate`) — mutating ops (stage/switch and
  the new `OP_ROLLBACK` pass-through) require the policyd-granted
  `updates.manage` on the kernel-attributed sender; a deny answers the
  dedicated `STATUS_DENIED` plus a greppable audit line. Reads stay open.
  Gate decision host-proven (`test_reject_*` in `updated::manage_gate`);
  the granted path is exercised by the whole OTA ladder (selftest-client
  holds the grant). The declarative app route (`svc.updates` → updated,
  `nexus.permission.UPDATES`, settings-only pack ceiling, child slot 19)
  deliberately does NOT confer mutation authority.

### Added - 2026-08-31 (TASK-0289-B: the boot trust floor closed — backstops + measured boot)

- **Measured-boot surface** (`qemu-soft-root`, never a hardware claim): the
  loader's validated handoff record crosses into userland read-only —
  `SYSCALL_BOOT_HANDOFF` (57) copies the raw kernel-validated bytes,
  bootctld serves them verbatim via the dedicated `OP_GET_MEASURED` (12),
  and every proof lane REQUIRES `SELFTEST: measured boot log ok`: the
  measured slot cross-checked against the boot-state authority. Probed at
  OTA-phase START on purpose — probed after the phase's stage/switch it
  honestly failed, because boot-time evidence must be checked before the
  state machine moves.
- **Three loader-backstop lanes, gated in `test-all`** — the trust
  decisions proven at the only layer that still works when userspace is
  gone: `nx image backstop` arms boot-b with a tampered payload behind a
  VALID descriptor (loader rejects `digest`; stage-time verification never
  saw those bytes) or a validly-signed downgrade under the factory floor
  (loader rejects `rollback 0 < min 1`); both fall back loudly and the
  full ladder still passes. The tries-exhaustion lane runs FOUR boots in
  one uart: the real container staged and switched, two trial boots
  honestly bricked (init parks before any service — a live userspace
  would roll back in software and shadow the loader), the harness plays
  the power-cycle role via QMP, and the loader alone walks
  `2->1`, `1->0`, `fallback (slot=b exhausted) -> slot=a`.
- **Rollback observation**: bootctld now recognizes the actuator's
  exhaustion shape on disk against a still-pending record and rolls the
  RECORD back instead of re-projecting (which would hand the broken image
  its tries back); the uncommitted-block discriminator keeps the
  commit→projection crash window on its old re-project path. Normative in
  RFC-0089 §6, host-tested as a shape matrix.
- Shared bounded fw_cfg reader in `nexus-abi` (`fwcfg::read_named_file`);
  bootctld's fixed reply buffer sized for the largest payload with the
  silent-truncation trap documented (the P8 additive-tail family).

### Added - 2026-08-31 (TASK-0179: apply engine v2 — the first update that changes what the machine boots)

- **Crown proof** (`just ci-os-ota`, gated in `test-all`): two boots in ONE
  uart. Boot 1 streams the real ~19 MB container into the inactive slot
  (verify → digest → readback → NXBD last) and schedules the switch; the
  SBI reset hands the decision to `nxboot`, which picks the new slot from
  the projected BSB and prints a DIFFERENT build id (`otaB…` at rollback
  index 2, above the factory floor); boot 2 proves the machine runs it, the
  health quorum commits it and the anti-downgrade floor rises 1 → 2.
- **`.nxs` v2 apply core** (`updates::component_set`): device-anchor
  signature (the in-archive publisher id is a lookup hint, never a trust
  input), stage-time anti-downgrade, 64-KiB streaming into a sink that owns
  the commit point. Stable rejects `untrusted publisher | sig | digest |
  bounds | path | component kind unsupported | downgrade | io | slot-active`,
  each with a host test; power-cut matrix proves a torn stage never leaves a
  bootable half-slot.
- **Path staging replaces the inline stage** (`OP_STAGE_SOURCE`; the 8-KiB
  inline `OP_STAGE` is retired, no dual API) plus offline feed ops.
- `nx image fixtures` emits the container set and SELF-VERIFIES each one
  against the real device anchor at build time; `nx image build` seeds the
  factory anti-downgrade floor from the shipped image's index.

### Fixed - 2026-08-31 (defects the OTA lane exposed, each latent before it)

- **nxfs**: 4 MiB file cap with whole-file materialisation on every read and
  write. Recut to extent streaming (windowed reads, windowed CoW writes,
  allocation-free `read_into`); cap 64 MiB.
- **vfsd**: the splice window was allocated PER REQUEST on a bump heap that
  never frees — one file's worth of arena per read, fatal on a 19 MB
  container. Now one reusable window per service lifetime.
- **keystored** advertised a 1 MiB verify payload while the shared receive
  path truncated at 512 bytes, so every signature over a >408-byte message
  failed as "malformed". The declared bound is now true and pinned to the
  kernel's per-message maximum; the 512-byte limit is named at its source.
- **Verify errors** collapsed to `sig`, blaming publishers for broken
  transport hops. Split into `sig` / `io` / `untrusted publisher`, with a
  keystored-vs-local cross-check and a verifier known-answer test.
- **Harness**: `read -t` leaves a PARTIAL line in the variable on timeout and
  it was published as a complete one, so slowly-emitted markers were
  reported missing while the guest had printed them correctly (twice
  dismissed as flakes). Fragments are accumulated now.
- **Anti-downgrade was vacuous on fresh devices**: the factory shipped floor
  0 with an index-0 image, and a fresh bootctl record projected its own 0
  over any factory value. Floor now equals the shipped index and the record
  adopts it at genesis.
- **Additive-tail readers**: three decoders required an EXACT payload length
  on a field that grows by contract (updated, the selftest, init) — every
  addition turned into a silent FAILED, and slot normalisation stopped
  working unnoticed. Readers now require only what they read.
- **Profile `extends` did not inherit marker expectations**, so every derived
  lane saw its parent's legitimate markers as "unexpected".
- **`MemBlockDevice` preallocated the whole device**, so a full-layout
  fixture cost its size per test instance (OOM-killed with parallel tests).
  It is sparse now: unwritten blocks read as zero.
- The launcher rebuilt `nx` only when the binary was absent, shipping a stale
  image assembler for a whole run.

### Added - 2026-08-30 (TASK-0036-B: bootctld projects the boot record to the BSB — the loader now follows runtime boot state)

- **BSB runtime projection** (`bootctld::bsb`, ADR-0058 runtime-writer row):
  every committed record mutation projects to the `bsb` partition (record
  FIRST, BSB second, alternate-block write with seq+1; a crash between the
  two heals via the idempotent startup resync). The projection maps
  `BSB.active_slot` to the standing KNOWN-GOOD slot (the machine's rollback
  target while a trial is pending) so the loader's exhaustion fallback can
  never boot the slot that just failed its trials.
- **Actuator discipline enforced at resync**: the startup reconciliation
  classifies on-disk drift (`Equal` / `ActuatorPending` / `Drift`) and never
  overwrites a loader trial decrement or exhaustion clear — the loader and
  the record's boot-attempt tick each decrement once per boot and converge.
- **Plumbing**: bootctld joins the fixed-slot block plane (init-wired
  0xF0..0xF2); virtioblkd's partition gate admits ONLY bootctld to the bsb
  partition; GET_STATUS grew an additive tail (projection-synced flag +
  seq) proven by `SELFTEST: bootctl bsb ok`; the ota selftest now
  normalizes back to slot A at phase END (the BSB projects the record and
  the loader obeys it on the next boot).
- Proofs: `bootctld: bsb sync (seq=` + `SELFTEST: bootctl bsb ok` gated in
  headless/smp1; keep-blk boot 2 boots through a bootctld-projected block
  (`nxboot: bsb ok (slot=a seq=8)`); reset three-boot lane green; 5 host
  tests (golden, idempotency, actuator-absorption, crash-window,
  fail-closed masks).

### Added - 2026-08-30 (TASK-0289 Phase A: nxboot first-stage loader + boot flip — verified A/B boot is live)

- **`nxboot`** (`source/boot/nxboot/`, ADR-0059): a ≤256 KiB bare-metal
  S-mode loader is now the VMM `-kernel` payload in every lane. Per boot it
  reads the BSB double block, selects the slot (trial decrement BEFORE
  load, exhaustion fallback — ADR-0058 actuator discipline), walks the GPT
  via the shared `storage` authority, verifies the slot NXBD signature
  against the build-baked `policies/os-trust.toml` anchor plus the rollback
  floor and the streamed image sha256, writes the measured handoff page and
  chains into the verified image. Failures are stable
  (`nxboot: verify FAIL (slot=<s> nxbd|sig|digest|rollback…|io)`, fallback
  to the other slot, both-bad ⇒ loud PANIC + SBI reset) — unverified bytes
  never boot (qemu-soft-root honesty label).
- **Kernel measured-boot consumption**: `neuron::boot_handoff` captures the
  CRC'd record pre-SATP (the page sits above every kernel-managed range —
  audited, ADR-0059 amended: loader home 0x9200_0000, handoff 0x9300_0000)
  and reports `KSELFTEST: boot handoff ok (measured)`; direct-kernel dev
  boots (`NEXUS_DIRECT_KERNEL=1`) stay honest with
  `neuron: boot handoff absent (direct kernel)`.
- **Harness**: nxboot rungs + the measured-handoff rung are REQUIRED
  markers in every proof profile; `nxboot: PANIC`/unexpected `verify FAIL`
  are fatal signatures; `bootfmt` gained the handoff-page codec;
  `check-image-budgets.sh` gates the loader's 256 KiB loadable budget.
  Proofs: headless/keep-blk/reset lanes green through the loader; fallback
  fixture boots A after rejecting a scheduled broken slot B.

### Changed - 2026-08-25 (TASK-0315: ONE GPT disk — virtioblkd is the sole block owner, partition-scoped IPC everywhere)

- **The two-device storage topology is gone**: QEMU boots a single
  `nx image`-built GPT disk (`build/nexus.img`, RFC-0089 §2 layout incl.
  the A/B slot partitions); `NEXUS_KEEP_BLK=1` keeps state/data and
  refreshes boot-a via `nx image patch` (the end-state flasher write
  shape). The blk/data reverse-enumeration swap finding is structurally
  dead.
- **virtioblkd is real** (was a 70-line parked stub, not even in the OS
  image): sole MMIO owner, one CRC-validated GPT parse
  (`virtioblkd: gpt ok (parts=7)`), blockproto server with
  kernel-attributed per-partition gates — statefsd → `state`, vfsd →
  `data`, everyone else DENIED (`SELFTEST: blk cross-partition deny ok`
  gated; boot/bsb selectors deny until updated/bootctld join in later
  packages). Zero-allocation serve path (`blockproto` `_into` codec
  family) — the Vec-per-request first cut died of bump-heap exhaustion
  mid-ladder, now a recorded trap.
- **Clients demoted to least privilege**: statefsd's direct-MMIO backend
  is DELETED — `RemoteBlockDevice` attaches the state partition over IPC
  inside the unchanged pristine upgrade window (fixed-slot wiring
  0xF0..0xF2 in the spawn-time distribution pass beats any early mutating
  op; the first attach blocks bounded like the old inline device init).
  nxfsd's `/data` store likewise. Double slot-48/49 grants removed.
- **IRQ completion is LIVE**: init wires a dedicated notify endpoint;
  `virtioblkd: irq endpoint bound` + `blk: irq completion on` are gated
  required markers (the TASK-0314 poll-fallback marker recut as planned).
- Four QEMU-round findings recorded in the ledger (nx host-env leak,
  cap_query endpoint blindness, selftest slot-number rigidity, bump-heap
  Vec fatality). Structure-ratchet splits: `blk_plane.rs`, `affinity.rs`,
  `upgrade_exec.rs`.

### Added - 2026-08-25 (TASK-0260 image scope: `nx image` — deterministic GPT disk + NXBD signer + factory BSB + `.nxs` v2 emission)

- **`nx image build/verify/patch/ota`**: the host-side RFC-0089 artifact
  authority. The 384 MiB GPT disk (`bsb | boot-a/b | system-a/b | state |
  data`) realizes `storage::layout::NEXUS_DISK_LAYOUT` — a new shared table
  consumed by nx image now and by virtioblkd (TASK-0315) and nxboot
  (TASK-0289) next, so the three can never drift. Boot slots are written
  NXBD-LAST (descriptor zeroed → padded body → signed descriptor): an
  interrupted write leaves an invalid slot, never a half-bootable one.
- **`userspace/bootfmt`** (new crate): NXBD (512-byte signed boot
  descriptor) and BSB (512-byte selection double block, CRC + pick rule)
  codecs — no_std, panic-free on untrusted bytes; verification is pure
  Ed25519 (the nxboot trust root links exactly this), signing is a host
  feature. Goldens, tamper, torn-block and zeroed-slot-invalid proofs.
- **`.nxs` v2 schema landed** in the SSOT
  (`tools/nexus-idl/schemas/system-set.capnp`): `ComponentManifest`
  (schemaVersion 2, typed components, kinds 2–5 reserved). `nx image ota`
  emits deterministic containers; the signed NXBD rides in the boot-image
  component's `kindData`, so the publisher signature transitively binds
  the descriptor that itself carries the OS-image signature.
- Determinism proven end to end: build twice ⇒ byte-identical images;
  no wall clock in any written byte. Dev signing seeds documented under
  `keys/` (proof-key doctrine; production provisioning replaces them).

### Added - 2026-08-25 (TASK-0314: virtio-blk driver v2 — request ring, multi-sector runs, IRQ machinery)

- **Request ring** (`storage-virtio-blk/src/ring.rs`, host-proven): descriptor
  free-list with rollback on partial reservation, per-id in-flight
  accounting, used-ring reclamation validating device-provided ids. Kills
  the v1 publish-descriptor-0-and-count design at the root — the TASK-0293
  long-sequential-read deadlock class is regression-proven with 70 000
  sequential requests across the u16 index wrap, out-of-order completion
  and backpressure tests. `QUEUE_LEN` 8 → 64, four bounded request slots.
- **Multi-sector runs**: one virtio request carries up to 16 KiB;
  `BlockDevice` gained `read_blocks`/`write_blocks` (default sector loop,
  run-capable override in the virtio wrapper); `nxfs::Dev` now issues ONE
  request per 4 KiB logical block instead of eight serialized sector
  requests with a per-read heap bounce buffer (8 → 1 proven by op
  counters, not wall clock).
- **IRQ completion machinery**: PLIC line derived from the granted
  transport window, blocking endpoint wait with deadline, the
  drain→ack→`irq_complete` ordering, and a `bind_irq_endpoint` owner API.
  Endpoint PROVISIONING recuts to TASK-0315's block server (endpoint
  creation is init-factory-gated; aliasing service ctrl slots would be an
  interim hack) — until then the honest `blk: poll fallback (no irq)` is a
  gated required marker. MMIO backend split into `mmio.rs` (ratchet).

### Added - 2026-08-25 (TASK-0036 Phase A: health-commit v2 — quorum + wall-clock deadline in bootctld)

- **Boot record v3** (22 bytes): the v2 layout extended with the RFC-0089
  §13 fields — anti-downgrade floor (`rollback_min_index`, raise-only;
  the commit-path raise lands with TASK-0179), health quorum mask, and an
  absolute commit deadline. Versioned decode (v3/v2/v1/legacy), writes
  always v3, snapshot-restore commit discipline unchanged.
- **Health-commit is now a QUORUM decision**: the commit is private and
  reachable only through the completed declared reporter mask
  (`updated` pass-through + `selftest-client` direct, kernel-attributed
  identities; duplicates idempotent, unknown reporters rejected). A single
  health call can no longer commit a trial slot.
- **Wall-clock deadline**: armed at switch (`now + 120 s`, absolute so the
  machine stays clock-injectable); a pending trial past its deadline rolls
  back at the next boot attempt regardless of tries left.
- Proofs: 22 bootctld host tests; QEMU chain gated every proof boot —
  `bootctld: commit deadline armed` → `bootctld: health quorum ok (2/2)` →
  `SELFTEST: bootctl quorum ok`, with the FAIL twin as a fatal signature.

### Security - 2026-08-25 (TASK-0198 Phase 1: device publisher trust anchor + verifier verdict authority)

- **Closed a live trust-bypass hole**: `.nxs` system-set signatures were
  verified against the publisher key READ FROM THE ARCHIVE ITSELF — any
  self-signed archive passed. `SystemSet::parse` now REQUIRES a publisher
  trust anchor (no trust-free variant); membership is checked before any
  signature use (order proven by a panicking verifier in
  `test_reject_untrusted_publisher`). Device anchor =
  `policies/update-trust.toml` baked into `updates::trust::BAKED_PUBLISHERS`
  (nxra BAKED_TRUST pattern; malformed trust file fails the build — reject
  cases host-proven via the shared parser).
- **Verifier verdict is final**: updated's KeystoredVerifier no longer
  re-adjudicates a keystored "signature invalid" with a local verify. The
  pure mapping `updated::verify_policy::decide` (host-tested) accepts only
  on Valid, fails closed on protocol breakage, and reserves the loud local
  fallback (`updated: verify fallback (keystored unavailable)`) for
  transport unavailability — still bound to the baked anchor.
- **Deny lane gated every proof boot** (headless/smp1/reset): the selftest
  stages a validly self-signed fixture (untrusted dev seed) before the happy
  path; `updated: stage rejected (untrusted publisher)` +
  `SELFTEST: updates trust reject ok` are required markers, the FAIL twin is
  a fatal harness signature.

### Added - 2026-08-25 (Updates/OTA lane seeded: RFC-0089 + ADR-0058/0059 + ledger recuts)

- **RFC-0089 seeded** — the end-to-end OTA contract the repo never had:
  `.nxs` v2 signed COMPONENT manifest (v1 kind `boot-image`; `bundle`/
  `*-delta`/`rotation-record` reserved so the bundle-set evolution adds
  kinds without reworking transport/verify/trust/staging), device trust
  anchor (build-baked publisher set — closes the live hole where system-set
  signatures were verified against a key read from the archive itself),
  path-based staging (replaces the 8 KiB inline stage cap), NXBD 512-byte
  signed boot descriptors (written LAST — a torn stage can never produce a
  bootable half-slot), the `nxboot` first-stage loader (verify signature +
  digest + rollback floor BEFORE any OS code; loud fallback; measured-boot
  handoff), the BSB boot-selection projection, triple-enforced
  anti-downgrade, and health-commit v2 (quorum + wall-clock deadline).
  RFC-0012 is superseded in part and banner-annotated.
- **ADR-0058** (BSB: derived projection of the bootctld record with a
  field-level dual-actor write matrix; double-block power-cut atomicity)
  and **ADR-0059** (first-stage boot chain: `nxboot` position, frozen
  loader scope, size budget, measured-boot handoff page ABI).
- **Lane rewrites of existing ledgers** (user rule: change tasks, don't
  re-seed): 0036 (health-commit v2 + BSB projection), 0140 (UI/CLI over
  the real engine), 0179 (component apply engine — owner of the crown
  proof: first real slot flip with a different build id visible on uart),
  0198 (phase cut: device trust anchor first), 0260 (`nx image` GPT
  assembler + NXBD signer), 0289 (`nxboot` + boot flip + backstop proofs);
  rebase notes in 0034/0035/0197/0261/0315. Board hygiene: 0089/0090/0174
  regrouped out of Updates (24 → 21), `.nxs`/`.nxdelta`/`pkgimg`/NXBD/BSB/
  `nxboot`/`updated` registered in TRACK-AUTHORITY-NAMING.

### Added - 2026-08-24 (TASK-0053: .nxra signed recovery action tokens — break-glass on the ops surface)

- **RFC-0088 seeded and shipped v1**: one fixed 136-byte Ed25519 token
  authorizes exactly ONE mutating recovery action (slot-switch /
  target-set / fsck-repair / reset) for a sender standing policy would
  deny — additive break-glass; updated's OTA ladder and admin subjects
  run untouched. Deliberately NOT CBOR (repo wire-format line; bounded
  fixed layout, no new parser dependency).
- **Trust = image-baked anchor**: `policies/nxra-trust.toml` bakes into
  `nxra::BAKED_TRUST` at build time (narrow parser, violations fail the
  build); honest label — as strong as image integrity, hardware root
  lands with TASK-0289. The proof key ships for proof images only.
- **Replay = per-(verifier, key) monotone high-water mark** — bounded by
  construction, no nonce GC; persisted as an Integrity ENVELOPE at
  `/state/boot/nxra.hwm.<keyid8>` BEFORE the action executes
  (consume-before-act; a burned token is re-mintable, never a brick).
  Time windows are optional and reject `no-clock` fail-closed (the
  recovery graph runs no timed).
- **bootctld enforcement + proof chain every boot**: standing gates run
  first; the token path answers with stable reject labels verbatim.
  Required markers: `SELFTEST: nxra require ok` →
  `bootctld: nxra accept (key=… action=slot-switch)` →
  `SELFTEST: nxra accept ok` (state-neutral: the authorized switch dies
  `NotStaged` at the machine) → `bootctld: nxra reject (reason=replay)`
  → `SELFTEST: nxra replay deny ok`. The statefsd fsck-repair gate is a
  recorded recut (dead code until a token-carrying client exists).
- **DevX**: `nx recovery token-make/-show` (deterministic signer; verdict
  against the baked anchor is data, nx exit classes stay the contract).
  Docs: `docs/reliability/nxra.md`.

### Added - 2026-08-24 (TASK-0051B: crash evidence at rest — on-device .nxcd writer + retention + redaction)

- **The canonical crash artifact now exists AT REST on the device**: after a
  crash reap, execd converts the bounded NMD1 frame into the ONE `.nxcd`
  container (0048 conversion SSOT — `nxcd` went no_std for it; plain
  `.nxcd` on device, the zstd wrapper stays host-tool-only per RFC-0009)
  and deletes the `.nmd` intermediate. The ADR-0056 exit reason rides
  `header.json`; the NMD1 stack/code previews survive as new bounded
  container sections (`stack.bin`/`code.bin`) instead of dying with the
  intermediate. Conversion failure degrades loudly and keeps the raw NMD1
  (`crash: container write degraded` is fatal in proof boots).
- **Redaction is policy, not code**: attachment level resolves from policyd
  once per boot, deny-by-default (`crash.attach.full` →
  `crash.attach.stack` → none); the granted conservative default is
  stack-only, `crash.attach.full` is deliberately NOT granted.
- **Retention is a budget, not hope**: once per boot `nxcd::plan_purge`
  runs over `/state/crash/` (8 artifacts / 256 KiB, newest-first, `.nmd`
  leftovers included), deletions are marked and audited as evidence-class
  records (`execd.audit` → 0049C ring). Placement decision recorded:
  statefs KV records (bounded ≤ 32 KiB per artifact); bulk captures move
  to `/data` with TASK-0317.
- Proofs: `crash: dump written` + `crash: retention gc on` +
  `SELFTEST: crash artifact ok` (container magic + intermediate gone)
  required in the ladder; host contracts in
  `execd/tests/crash_store_contract.rs` + extended `nxcd` matrix.

### Added - 2026-08-24 (TASK-0051: recovery operations surface — fsck op, bootctld ops, nx diagnose)

- **fsck is now an OS operation on the mounted store**: statefs wire ops
  `OP_FSCK_CHECK`/`OP_FSCK_REPAIR` run the delivered 0026/0027 engine
  in-service — policy-gated (`statefs.read`/`statefs.admin`,
  deny-by-default), quiesce-gated (`STATUS_BUSY` while any txn is open;
  fsck re-opens from the raw device and would drop RAM-staged txns), with
  the virtio-upgrade re-open pattern after the run. ONE repair semantics:
  the op layer adds transport + gating only; the engine matrix and the
  `fsck-statefs` host twin stay the SSOT.
- **The fsck scan streams instead of slurping**: the engine used to
  materialize the whole journal region (`vec![0u8; region]` — a 64 MiB
  `alloc_zeroed` that killed statefsd's 1 MiB heap mid-op). A bounded
  sliding window (`statefs::fsck_window`) keeps the walk O(window)
  resident and lets a clean journal read ~journal-length bytes instead of
  the whole region; two window-spanning matrix cases pin the behavior.
- **Induced-corruption REPAIR proof without tooling**: reset-lane boot 1
  leaves a txn open across the SBI reset (PREPARE/PAYLOAD are journaled at
  append time; the RAM stage dies with the boot) — boot 2 repairs the
  durable orphan end to end: `statefsd: fsck repaired (n=1)` →
  quiesce-busy → check clean → `SELFTEST: recovery fsck ok`, all required.
- **bootctld ops lane**: `OP_GET_RECORD` (read-only snapshot) and the
  recovery commit block — while the session graph is recovery, every slot
  mutation rejects with `STATUS_COMMIT_BLOCKED` BEFORE the sender gate
  (`bootctld: commit blocked (target=recovery)`, proven from the recovery
  boot). `bootctld: switch scheduled (to=<slot>)` is emitted only after
  the record persisted and is now required in the OTA ladder.
- **`nx diagnose` — the ONE diagnostic bundle** (Keystone Gate 6):
  host-side assembly over the SSOT decoders (statefs replay, logd evidence
  ring, bootctld record, fsck verdict) into a deterministic plain-ustar
  `.tar` (mtime 0, fixed order; byte-identical for identical images). The
  fsck outcome is data inside the bundle — nx exit classes stay the CLI
  contract. Docs: `docs/reliability/recovery-operations.md`.

### Added - 2026-08-24 (TASK-0050 PR-5: boot targets materialize — the recovery cycle is real; 0050 closed)

- **A boot target now selects what actually RUNS**: init always spawns
  and wires the complete topology (identical slot layout — the positional
  contracts never shift), then materializes the resolved target as a
  RESUME SET (`boot_graph` SSOT: core ⊆ safe ⊆ normal, host-tested with
  the critical-boot floor pinned). Wave 1 resumes only the core; the
  bootctld handshake resolves the one-shot target (fail-open to normal);
  wave 2 + the display/input drivers resume per graph — recovery keeps
  them suspended. The reset lane proves the FULL cycle in one uart
  stream: normal (arm recovery) → the recovery graph
  (`SELFTEST: recovery graph reached`; a segment gate proves windowd
  never came up inside boot 2) → normal again
  (`SELFTEST: recovery cycle ok`, roundtrip cleared, full ladder).
  Escalation-to-safe is recut to the respawnable() widening (it would be
  dead code until critical-boot services flow through the restart
  engine); the safe graph itself is defined and reachable via
  SET_TARGET. TASK-0050 is closed — the reliability spine's boot-state
  chapter (0049 → 0049B → 0049C → 0050) is complete.

### Added - 2026-08-24 (TASK-0050 PR-4: boot targets — set, reset, consumed exactly once)

- **The one-shot boot target works end to end, proven across a real
  reboot**: bootctld serves `OP_SET_NEXT_BOOT`/`OP_SET_TARGET` gated on
  the delegated policyd capability `boot.target` (deny-by-default;
  unknown target bytes are wire-rejected and probed); `OP_RESET` upgraded
  to `boot.reset` with the sender gate as defense in depth. The reset
  lane now proves the full RFC-0087 §4 contract: boot 1 arms
  `next_boot=recovery` → real SBI reboot → boot 2's authority loads
  `target=normal next=recovery`, init consumes it WITH the boot-attempt
  ack (`init: next boot target=recovery` — the same persisted commit
  clears it) → the selftest reads `(normal, none)` back →
  `SELFTEST: boot target roundtrip ok`. Six chain markers gated.
  Materializing the target as a reduced stage graph is PR-5.

### Added - 2026-08-24 (TASK-0050 PR-3: the repo's first REAL system reset)

- **The OS can reboot itself — and proves it**: `SYSCALL_SYSTEM_RESET`
  (56) wraps SBI SRST (cold reboot / shutdown; `sbi-rt` already shipped
  it). The primitive is dumb but identity-bound to bootctld in the kernel
  — a reset always travels through the boot-state authority, everyone
  else gets EPERM. bootctld serves `OP_RESET` sender-gated (policyd
  `boot.reset` upgrades this with the target ops).
- **New `reset` proof lane, wired into `test-all`** (`ci-os-reset`): the
  guest arms a statefs sentinel early in bringup, requests the reset, and
  QEMU restarts the same machine — the uart stream carries BOTH boots
  (`SELFTEST: reset request` → `bootctld: reset (reboot)` → second
  `init: ready` → `SELFTEST: reset ok` → full ladder). Never a simulated
  "would have rebooted" print; the gates demand two boots in one log and
  make `reset refused` fatal.

### Added - 2026-08-24 (TASK-0050 PR-2: updated becomes a bootctld client — one writer, proven)

- **The boot record has exactly one writer now**: bootctld serves the
  full mutation wire (stage/switch/health/rollback/boot-attempt),
  sender-gated on kernel-attributed identity with deterministic
  `STATUS_DENIED`. Every mutation is both-or-neither — snapshot → mutate
  → persist; a failed persist restores the snapshot, so RAM and disk can
  never tell different stories (the old writer mutated first). updated
  keeps the OTA fassade (wire, SystemSet verification, audit markers —
  the ladder is unchanged and green through the relocation) and delegates
  via a bounded client; `updates::bootctrl` and updated's persistence
  path are deleted. init's boot-attempt handshake calls bootctld directly
  over a pre-minted init-owned endpoint (the responder is not serving yet
  at that point) — bootctld is bespoke-wired with fixed slots and loads
  the record eagerly; the reply already carries the one-shot `next_boot`
  for PR-5's target graphs.
- **Torn contract markers fixed**: init printed supervision markers as
  per-byte writes — a freshly resumed service tore its ready line into
  the middle of `init: service restarted …`, breaking the paired
  exit/restart harness count on smp1. All gate-counted supervision
  markers (exit, restarted, crash-loop blocked, persist) are now single
  atomic `debug_println` lines.

### Added - 2026-08-20 (TASK-0050 PR-1: bootctld — the single boot-state authority boots)

- **`bootctld` exists and owns the boot record's shape**: the proven
  RFC-0012 A/B machine relocated verbatim from `userspace/updates` and
  extended with the RFC-0087 §4 target axis (`boot_target`, one-shot
  `next_boot`). The v2 record (same key `/state/boot/bootctl.v1`) persists
  EVERY field — including the rollback slot the v1 codec lost, killing the
  replay-reconstruction hack on load; v1/legacy records migrate on read,
  unknown target bytes fail closed. The OS slice is deliberately
  READ-ONLY (`bootctld: target=normal next=none` from the real record;
  mutating ops answer UNSUPPORTED) so `updated` stays the record's single
  writer until the client conversion flips — never two writers during the
  transition. 13 host tests incl. the ported OTA machine flows; spawned
  last (no boot-layout shift); critical-boot/Always supervision tier.
- **Harness time budget re-measured**: the reliability-spine proofs grew
  the ladder past the old caps — the outer `RUN_TIMEOUT` (90s→180s) was
  cutting the restart storm's third cycle deterministically, looking
  exactly like an init hang; launcher ready-grace 90s→150s. Early-stop
  still ends green runs ~2 seconds after their final marker.

### Added - 2026-08-20 (TASK-0049C: the evidence journal survives reboot — 0049C closed)

- **Crash and exhaustion evidence now outlives the boot**: logd persists
  evidence-class records (`event=crash.v1`, `event=exhaust.v1`, deny/audit
  records — allow-audits stay RAM-only as the spill's own echo) to a fixed
  slot ring under `/state/logd/evidence/` (32 × ≤512 B ⇒ 16 KiB by
  construction, drop-oldest IS the rotation), each spill riding ONE
  journal-v2 transaction. The QUERY wire gained an additive source byte:
  `persisted` queries answer from a boot-loaded mirror through the same
  renderer. Spill I/O is fully decoupled from request handling (bounded
  pending queue + between-requests tick), arms on the first crash/exhaust
  event, loads the mirror one slot per quiet tick, and degrades terminally
  LOUD after consecutive failures. Proofs: `SELFTEST: evidence query ok`,
  `SELFTEST: evidence budget ok` (40-record flood, on-disk keys ≤ 33),
  keep-blk double boot replays the ring (`logd: evidence persist on
  (loaded=0x16)`, gated > 0 on the cold-boot lane).

### Fixed - 2026-08-20 (five systemic reliability bugs surfaced by the evidence lane)

- **logd query pagination lost records (wire bug since RFC-0011)**: the
  bounded encoder skipped records that did not fit the 512 B page while
  paging resumes past the page's max timestamp — a skipped record was
  never served again. Crash reports vanished on preserved-image boots
  (`SELFTEST: crash report FAIL`). The encoder now stops at the first
  non-fitting record; store caps guarantee any record fits an empty page.
- **Cross-service wait triangle**: statefsd (cap check) → policyd
  (audit-ACK wait) → logd (spill txn) → statefsd composed bounded waits
  into fail-closed policy DENIALS for uninvolved services. policyd's audit
  append is now fire-and-forget with inbox drain.
- **metricsd's retention bulk path had no reply consumer** — every PUT/DEL
  reply rotted on statefsd's shared response queue (the exact wedge class
  fixed in 0049B). Bulk ops now CAP_MOVE replies onto metricsd's own inbox
  and drain it before each send.
- **statefsd txn gate checked `statefs.boot` before `statefs.write`**,
  minting a policyd deny audit per op for every ordinary txn writer (for
  the spill, that audit was itself evidence — a 1:1 loop). Order flipped.
- **statefsd died of bump-heap exhaustion** (384 KiB) on preserved-image
  boots under journal replay + compaction + evidence churn — the store
  exited mid-proof. Heap raised to 1 MiB; the per-request Vec churn is a
  recorded buffer-reuse follow-up.

### Added - 2026-08-20 (TASK-0049B PR-B3c: restart counters that survive reboot — 0049B closed)

- **Supervision now has a memory**: init persists a per-service restart
  counter at `/state/init/restarts/<svc>` (`bootstrap/persist.rs`) over a
  nonce-correlated statefs v2 wire on its own pre-minted slots, with strict
  PUT+SYNC **before** `task_resume` — the record is durable before any
  client can observe the restarted instance. init's policy identity is the
  kernel-set `"init-lite"` id; `policies/base.toml` grants it
  `statefs.read`/`statefs.write`. The end-phase proof is now a 3-cycle
  restart **storm** with client slot hygiene (previous SEND cap closed
  after each re-resolve — the consumer half of no-rights-drift) and a
  counter truth assert (`SELFTEST: crash-loop count ok`); the keep-blk
  double boot replays the baseline (`SELFTEST: crash-loop persist ok`).
  RFC-0087 §3 gained the normative client re-attach contract.

### Fixed - 2026-08-20 (statefsd: a dead-beat client can no longer wedge the state store)

- **statefsd was silently DEAF from the exec phase on in every proof boot**:
  it replied on the shared response queue with a blocking send, and
  metricsd's retention writer never drains its replies (its statefs recv
  slot aliases the logd reply inbox — follow-up recorded in TASK-0049B).
  Eight abandoned replies filled the depth-8 queue and parked statefsd in
  the send — invisible until TASK-0049B's end-phase traffic finally spoke
  to statefsd after exec. The reply send is now bounded (500 ms) and drops
  LOUD (`statefsd: rsp queue stalled (dropping reply)` +
  `statefsd: dropped reply op=0x..`) — RFC-0087 exhaustion-is-an-event
  applied to the server's own reply path.

### Added - 2026-08-20 (TASK-0049B PR-B3b: the first real supervised service restart)

- **A real service dies and comes back — end to end, every boot**: the
  pinched pilot (`bootstrap/respawn.rs`) is re-provisioned from boot-held
  state only, which makes no-rights-drift structural: the `'static` image
  ELF, init-owned ctrl endpoints re-transferred to slots 1/2, the surviving
  client-owned response endpoint to slot 4 — only the owner-bound request
  endpoint (it died WITH the service) is re-minted, with RECV to the new
  instance, a fresh SEND clone to the client and a RouteTable update, then
  `clear_stale`. The trigger is the identity-gated `OP_SELFTEST_CRASH`
  (kernel-attributed sender id — the deny path has no forgeable surface by
  design). The standing end-phase detector proves the whole ADR-0057 story
  in one boot: crash → `init: service exit name=pinched reason=error` →
  supervised backoff → `init: service restarted name=pinched pid=…` → the
  NEW instance answers → `SELFTEST: service restart ok` (gated
  full/headless/smp1). The harness guard is now PAIRED counting: every
  announced service death must match a supervised restart, unpaired either
  way is red. Known residual (recorded in the ledger): pinched's same-AS
  worker threads survive the main task parked — TASK-0304 Part 2 is now
  actually needed by respawn.

### Added - 2026-08-20 (TASK-0049B PR-B3a: staleness at the resolve authority)

- **A dead service's routes answer STALE, not dangling slots**: the ADR-0057
  staleness contract landed at the repo's REAL resolve authority — init's
  responder + `RouteTable` (the ADR is amended: samgrd is a secondary
  self-scoped registry today and inherits the contract if it becomes the
  broker). The supervision sweep marks a service stale at its death line;
  `lookup_by_name` answers `TargetStale` (distinct from RouteNotFound,
  ADR-0054 discipline) and the responder wires it as the new routing
  `STATUS_STALE`. Client side, `route_with_nonce_budgeted` keeps re-asking a
  stale target until its deadline (RFC-0025 bounded re-resolve) and surfaces
  `TargetStale` — never a hammering loop, never a silent Rejected. Enablers:
  `Rights` is cfg-free (pure bitflags) and `route_table` is host-testable,
  settling the RFC-0066 "route_table host-testability is Phase 2" debt (its
  lookup tests had never actually run). The boot-positive STALE→OK proof
  lands with PR-B3b's real-service restart (a proof boot forbids real
  service deaths by design).

### Added - 2026-08-20 (TASK-0049B PR-B2: restart engine + standing fault injector)

- **Supervision acts now, deterministically**: the restart/backoff/crash-loop
  engine is pure and host-tested (`supervision_engine.rs` — injected time,
  ADR-0056 exit reasons as input, decisions as values; exact
  500→1000→2000→4000 schedule with clamp, cap exactly at the threshold and
  terminal, window aging, and `clean` never burns budget under any policy).
  A standing fault injector (ADR-0048 doctrine) proves it with REAL kernel
  fault exits every boot: a supervised `demo.fault` child is restarted with
  backoff (`init: restart svc=fault-probe attempt=0x1..0x4`), the second
  exit proves the restarted child ran (`SELFTEST: supervision restart ok`),
  and the fifth crash parks it (`init: crash-loop blocked svc=fault-probe
  reason=fault` + `SELFTEST: crash-loop cap ok`) — gated on full, headless
  and smp1, with fail-loud verdicts for every degenerate path. Real-service
  restarts (ADR-0057 re-provisioning, samgrd staleness, client re-resolve)
  and counter persistence follow in PR-B3.

### Added - 2026-08-20 (TASK-0049B PR-B1: init observes every service death)

- **A dying boot service is no longer invisible**: boot services are init's
  kernel children and `wait` is parent-bound, so init is the ONLY possible
  reaper — and until now nobody reaped them at all. init's responder loop now
  runs one bounded `wait_nohang_with_reason` sweep per round
  (`bootstrap/supervision.rs`) and announces every death exactly once with
  kernel truth: `init: service exit name=<svc> reason=<label> code=0x<hex>`
  (ADR-0056 reasons — a fault kill is not a voluntary exit). A one-shot
  exit0 probe proves the sweep every boot (`SELFTEST: init supervision sweep
  ok`, gated full/headless/smp1), and a real service death in a proof boot is
  FATAL at the death line (no restart exists yet — the ladder must not run
  against a corpse). The supervision policy SSOT ships alongside:
  `service_supervision.rs` — criticality tiers + restart policy for the whole
  fleet (incl. bespoke services that must never grow a ServiceSpec) + the one
  declared backoff schedule, host-tested (coverage, RFC-0087 critical-boot
  floor, schedule shape). Restart/backoff (the action half) is the next PR.

### Added - 2026-08-20 (TASK-0049 PR-3: exhaustion is an event — statefs upgrade window)

- **Losing `/state` durability is no longer silent** (RFC-0087 §1): statefsd's
  virtio upgrade window — RAM-first for a deterministic `ready`, upgraded to
  virtio-blk only while pristine — could be lost two ways without a word (an
  early mutating op flipped a bool; the retry budget ran out with no final
  verdict), leaving the whole boot RAM-backed. The window is now a pure,
  host-tested state machine (`statefsd/src/upgrade_window.rs`; terminal
  states announce exactly once) and each terminal degradation emits
  `statefsd: degrade ram-backed (<reason>)` plus an `event=exhaust.v1` audit
  record via the existing statefsd.audit logd path. The QEMU harness treats
  the degrade marker in a proof boot as FATAL — a RAM-only run would
  fake-green every downstream persistence claim. gpud's GL→2D side was
  already fail-loud (classified `gl init err …` markers from the earlier
  hardening); its logd evidence record follows in TASK-0049C together with
  the systematic evidence-class wiring. With this, TASK-0049 (fault &
  exhaustion truth) is fully delivered.

### Added - 2026-08-19 (TASK-0049 PR-2: kernel-attributed task exit reasons, ADR-0056)

- **The kernel now records WHY a task died and `wait` delivers it** — a page
  fault, a policy/fail-fast kill and a voluntary `exit(-22)` are no longer
  indistinguishable. `task::ExitReason { Voluntary, Fault{cause}, Killed }`
  is recorded at all five death sites (sys_exit; USER-PF kill with the scause
  low byte; ecall-from-unmapped-sepc as synthetic cause 0xF1; two SATP
  fail-fast sites as Killed) and rides the high bits of the `wait`/
  `wait_nohang` status register — old decoders cast `as i32`, so the change
  is invisible to existing callers. `nexus-abi` gains a cfg-free `ExitReason`
  (Clean/Error/Fault{cause}/Killed/Unknown, host-tested decode incl.
  fail-closed Unknown) plus `wait_with_reason`/`wait_nohang_with_reason`.
  execd consumes the truth: crash decisions on the real reason, one
  `execd: exit pid=<p> reason=<label> code=<c>` line per child, `reason=` in
  the crash.v1 envelope, reason+cause tail bytes on `OP_WAIT_PID`. Proof: new
  `demo.fault` payload (prints its marker, then dereferences VA 0) — one boot
  shows `reason=clean code=0`, `reason=fault code=-22` and `reason=error
  code=42`, gated as `SELFTEST: exit reason ok` on full/headless/smp1.
  Also: the ADR-0054 errno gap from PR-1 is closed (`SysError::Transfer`
  splits into ESRCH/ENOSPC/EINVAL/EPERM instead of collapsing to EPERM).
  Structure-ratchet splits alongside: `task/exit_reason.rs`,
  `task/affinity.rs`, compact `demo.fault` builder.

### Fixed - 2026-08-19 (TASK-0049 PR-1: exec/crash/minidump proof chain reanimated)

- **The retired exec-chain proof is back and hard-gated** (open point #102):
  the exit0-lifecycle / minidump-v1 / crash-report ladder plus its three
  negative rejects (forged metadata, no-artifact, mismatched build_id) and the
  spoofed-requester/malformed-request rejects run again in QEMU — 16/16 UART
  markers, gated in `scripts/qemu-test.sh` for `full`, `headless` AND the
  deterministic `smp1` lane (the headless arm had NEVER gated the chain; that
  was half the masking). Two follow-on root causes fixed during restore:
  (1) the selftest-side statefs cap grant into the `demo.minidump` child raced
  the child's exit once children actually run (post-0080D-R1 resume fix) — the
  grant moved into execd, BEFORE `task_resume` (grants-before-resume,
  `source/services/execd/src/child_grants.rs`); (2) execd never had a statefsd
  route at all (`init: route statefsd NOT_FOUND`) — added declaratively
  (`REQUIRED_ROUTES` + execd wiring arm named route), which also makes execd's
  own crash-dump writer resolvable for the first time. Structure-ratchet
  splits shipped alongside: selftest soak detectors → `probes/soaks.rs`,
  execd grant family → `child_grants.rs`, execd named routes →
  `route_provision::provision_execd_named_routes`. Known follow-up recorded in
  the TASK-0049 ledger: kernel `errno.rs` collapses every transfer error to
  EPERM (ADR-0054 gap, folded into the exit-reason kernel PR).

### Changed - 2026-08-18 (reliability lane recut: contracts + ledgers, no code)

- **Reliability spine seeded (planning-only)**: the sub-80 recovery lane
  (`0049`/`0050`/`0051`/`0053`) was recut against code ground truth — the old
  sequence built crash forensics and operator escape hatches on top of missing
  primitives (no OS-side supervision, no reset path, RAM-only evidence, every
  fault indistinguishable from `exit(-22)`, TASK-0018's OS proof retired during
  the RFC-0068 exec migration). New contracts: **RFC-0087** (failure model:
  exit reasons, exhaustion-is-an-event, supervision tiers, restart = derivation,
  boot targets, evidence retention), **ADR-0055** (`bootctld` = single
  boot-state authority; `updated` becomes client; `rebootd`/`bootargd` dead),
  **ADR-0056** (kernel-attributed task exit reasons through `wait`),
  **ADR-0057** (restart re-provisions from declared topology only + samgrd
  staleness/re-resolve). Ledgers: `0049` rewritten (fault & exhaustion truth +
  proof reanimation), new `0049B` (service supervision v1), `0049C` (persistent
  evidence journal), `0051B` (crash evidence at rest — owns the old crashd
  scope, no daemon), `0050`/`0051`/`0053` rewritten, `0050B` seeded Deferred
  (no recovery shell in the consumer end state), `0178` Superseded. Twelve
  adjacent ledgers rebased; authority registry + production gates + status
  board updated. `TRACK-TIME-AS-RESOURCE` seeded (S3K-inspired conserved
  time/budget rights; slice mechanism rejected; all gates RED — no tasks).

### Added - 2026-08-18 (statefs record encryption v2b, opt-in AEAD at rest)

- **statefs record encryption (TASK-0027)**: opt-in XChaCha20-Poly1305 sealing
  of value payloads for enrolled non-boot-critical prefixes (`/state/app/` →
  class `app`), engine-owned: sealed `NXR1` values (36-byte overhead) stay
  sealed in memory and through compaction; `get` opens on demand (plaintext on
  the wire, `EINTEGRITY` on tamper/splice); replay AEAD-verifies under the
  installed context (tampered txn chunk poisons its whole transaction). Nonce
  = per-store salt ‖ txn-counter id ‖ chunk index — deterministic, never
  sampled (RFC-0009: no getrandom; `chacha20poly1305` added
  no-default-features), never reused (replay re-seeds the counter above every
  sealed header). Keys per class via HKDF over the deterministic device-seed
  signature of `statefs.record.v1.<class>` — statefsd-local, no keystored
  oracle. Enablement = admin meta record `/state/statefsd/enc.v1` behind the
  new `statefs.admin` capability; `statefsd: encryption on (xchacha20poly1305)`
  only after an in-process seal/open/tamper self-check; default stays off
  (`statefsd: encryption off`). fsck counts sealed values and verifies them
  with `--enc-key-hex/--enc-class/--enc-salt-hex` (report-only, never rewrites
  ciphertext). QEMU: `SELFTEST: statefs enc roundtrip ok` (enable + put/get
  equality before/after Sync+Reopen) + fake-green guard coupling the on-marker
  and the roundtrip in both directions.
- **keystored: keep-blk device-identity fix (found by the double-boot
  ladder)**: the initial store load can race statefsd's mem→virtio upgrade —
  on a preserved image keystored believed "no key" and regenerated the device
  key at the keygen op, forking the device identity and orphaning every
  envelope MAC'd under the previous boot's key. The keygen op now re-reads the
  persisted record before ever generating
  (`keystored: device key reloaded (pre-keygen)`).

### Added - 2026-08-18 (statefs journal v2: statefsd 2PC wire ops + QEMU closure)

- **statefsd journal v2 service closure (TASK-0026, step 4 + ladder)**: txn wire
  ops `TXN_BEGIN/PUT/COMMIT/ABORT` (opcodes 7–10, appended status
  `TXN_LIMIT = 11`) with the same per-key capability table and TASK-0025
  envelope verify-at-`TXN_PUT` as the plain put path; between-requests
  compaction tick with a no-fake-green verify. QEMU proof (headless +
  keep-blk double boot): `statefsd: journal v2 mounted (2PC)`,
  `SELFTEST: statefs v2 crash-atomic ok`, `statefsd: compaction done (gen=`,
  `SELFTEST: statefs v2 compact ok`, `SELFTEST: statefs cold-boot seeded` /
  `persist ok`; markers + ok/FAIL fake-green guards registered in
  `scripts/qemu-test.sh` (cold-boot strictness via
  `REQUIRE_STATEFS_COLD_BOOT=1` on the preserved-image second boot).
- **statefs engine: bump-allocator-proof hot paths (found by the first QEMU
  round, real bug)**: the compaction tick's original reopen-verify replayed a
  full second engine state per cycle and — os-lite services never free —
  exhausted statefsd's 384 KiB heap at generation 7. Replaced by
  `verify_last_compaction`: bounded device readback (superblock + checkpoint +
  snapshot byte-compare against the cycle's serialized state, O(one block)
  memory), proven tamper-detecting by a new `TamperDevice` negative test.
  Append/put paths now reuse persistent scratches (record encoding via new
  `statefs::record::encode_record_into`, block RMW buffer, value-capacity
  reuse on overwrites) — steady-state overwrite churn allocates nothing per
  put (QEMU heap watermark 50% after 20 compaction generations, previously
  alloc-fail).

### Added - 2026-08-15 (fsck-statefs: offline journal validate/repair)

- **fsck-statefs host tool (TASK-0026, step 3)**: offline validation/repair of
  statefs journal images, mirroring the nxfs fsck split — no_std-compatible
  core `statefs::fsck` (`userspace/statefs/src/fsck.rs`) + thin CLI
  `tools/fsck-statefs` (`fsck-statefs [--repair] [--dry-run] <image>`).
  Validates v1 and v2 layouts (superblock sanity, checkpoint↔superblock
  gen/entries consistency, framing/CRC, txn completeness, zeroed-tail
  discipline) and detects orphaned transactions (PREPARE/PAYLOAD without
  COMMIT/ABORT). Stable exit codes: 0 clean / 1 orphans found-or-repaired /
  2 unrecoverable (byte offset + stable reason). Repair is append-only (one
  `TXN_ABORT` per orphan, committed data never rewritten) and counts only
  after the repaired journal re-validates clean; `--dry-run` prints the plan
  without writing. Covered by a 16-test outcome matrix
  (`userspace/statefs/tests/fsck.rs`) + 9 CLI-contract tests.

### Added - 2026-08-15 (statefs journal v2: 2PC + bounded compaction, engine)

- **statefs journal v2 engine (TASK-0026, steps 1–2, host-first)**: transactional
  record set `PREPARE/PAYLOAD/COMMIT/ABORT/SYNC` (opcodes `0x10`–`0x14`) on the
  frozen NXSF framing with committed-only replay (prepared-without-commit is
  discarded wholesale, nxfs discipline), plus crash-safe bounded compaction:
  `CHECKPOINT (0x03)` snapshot into the inactive half of an A/B region split,
  atomic `NXS2` superblock flip, zeroed-tail write head. Reopen cost is now
  proportional to the live journal instead of lifetime writes — defusing the
  `MAX_REPLAY_RECORDS` boot time bomb (`/state` refusing to open). v1 journals
  replay byte-identically; first compaction upgrades them to generation 1.
  New modules `journal_v2.rs`/`compact.rs` (+ `protocol` split out of lib.rs),
  SpyDevice crash-injection suite (`tests/crash_injection.rs`): both-or-neither
  at every write cut, v1→v2 upgrade, threshold rotation, incremental-replay
  op-count bound, `test_reject_*` negatives. statefsd wiring + fsck follow.

### Added - 2026-08-15 (statefs authenticity envelopes + crashdump host pipeline)

- **statefs write-path hardening v1 (TASK-0025, steps 1–3)**: values can now be
  wrapped in an authenticity envelope (`NXEV` v1: seq counter, subject/purpose
  meta, optional HMAC-SHA256 keyed via HKDF over a device-key signature of the
  label `statefs.envelope.v1`). statefsd verifies enrolled prefixes on put
  (decode → MAC → anti-rollback seq check), audits denials, and enforces a
  250 ms write budget. New wire statuses `9` (integrity violation) and `10`
  (rollback detected). Signing authorization is label-scoped: the new
  `crypto.derive.statefs` capability only allows signing the fixed derivation
  label; generic device signing still requires `crypto.sign`. settingsd now
  uses the shared `statefs::client` (hand-rolled wire copy deleted). QEMU
  proof: `statefsd: write hardening on (auth-envelope)`,
  `SELFTEST: statefs auth put ok` / `tamper deny ok` / `rollback deny ok`.
  Step 4 closes the first-party migration window: keystored
  (`/state/keystore/*` incl. `device.signing`) and updated
  (`/state/boot/bootctl.v1`) now write Integrity envelopes
  (read-modify-write, seq = last-seen + 1 via the new `statefs::writer`
  helper); legacy raw values stay readable, host suites gained
  roundtrip/legacy/stale-seq/malformed contract tests.
- **Ladder honesty fixes (found while proving TASK-0025)**: `scripts/qemu-test.sh`
  gained a statefs-hardening fake-green guard (the proof-manifest phase walker
  counted FAIL marker variants as "marker seen", so a run with three
  `SELFTEST: statefs * FAIL` lines exited 0); the selftest device-key probe now
  does a bounded re-recv on keygen — an abandoned recv left the late response
  queued and poisoned all subsequent probes, and `SELFTEST: device key pubkey ok`
  had been silently absent from every earlier "green" run.
- **Crashdump v2a host pipeline (TASK-0048, Done)**: canonical `.nxcd`/
  `.nxcd.zst` crash-artifact container (`nxcd` crate), Build-ID-keyed `nxsym`
  symbol indexer with ELF-free lookup, and `nx crash ls|show|export|purge|grep`
  over new and legacy dumps.

### Fixed - 2026-08-07 (the dhcp lane raced the guest clock against host DNS)

`[profile.dhcp]` runs at `-smp 1`, and the launcher turns on `-icount 1,sleep=on`
whenever there is one hart. icount decouples guest time from the wall clock, so
the guest's DNS deadline expired long before slirp's forwarder returned a reply
that took a few real milliseconds. DHCP, ICMP and TCP passed in the same run —
none of them needs a host answer inside a guest deadline.

Measured on Ubuntu 26.04 / QEMU 10.2.1: 3/3 runs with icount ended in
`dbg:netstackd: dns h1 deadline` → `netstackd: net dns proof fail` (exit 1); the
same build with `QEMU_NO_ICOUNT=1` emitted `SELFTEST: net udp dns ok` and exited
0. Whether the lane was green therefore depended on how fast the host's resolver
answered, which is exactly what a proof must not depend on.

The profile now declares `QEMU_NO_ICOUNT = "1"`, the same way `[profile.smp]`
already does. icount exists for reproducible *scheduling* proofs; this lane
proves network behaviour against real host I/O. Determinism for the boot ladder
stays in `[profile.smp1]`.

### Fixed - 2026-08-07 (`make initial-setup` could not bootstrap a current Ubuntu at all)

`scripts/install-deps.sh` listed `qemu-system-riscv64` and `qemu-system-misc` as
literal package names. On Ubuntu 25.10+ RISC-V was split out of
`qemu-system-misc`; `qemu-system-riscv64` survives only as a *virtual* name with
two providers, so `apt-get install` refuses it and the whole setup aborted before
installing anything. `dpkg -s` also always fails for a virtual name, so the
idempotency probe had never worked there either.

Package names drift per distro **and** per release, so the fix is structural:
every entry is now a candidate list and the first name the local package index
actually knows wins (`qemu-system-riscv` on 26.04, `qemu-system-misc` on 24.04,
no version special-casing). Non-essential groups (GUI, optional) warn instead of
aborting, so a renamed display package can no longer block a whole setup.

Also missing, and now installed: `just` (which `scripts/fmt-clippy-deny.sh` —
called by setup itself — shells out to), `ripgrep` (`just deadcode`,
`just arch-gate`, QEMU failure triage), `cargo-deny` (`just check`),
`cargo-nextest`, the `miri` component (`just test-all`), and the GTK/OpenGL QEMU
display backends without which `just start` cannot open its virgl window. Where
a distro ships no package, the tool is installed from crates.io as a fallback.
Setup also fetches the declared build inputs (three submodules + pinned Noto
fonts) — previously it never did, so a fresh clone failed in `build.rs`.

New `scripts/check-deps.sh` (`make doctor`) is the post-condition: it verifies
CAPABILITIES, not package names — binaries, Python ≥ 3.11, toolchain/target/
components, `llvm-objcopy`, QEMU's `virt` machine and `gtk`/`egl-headless`
display backends, submodules + fonts, rootless podman — and prints the exact
command that fixes each failure. It is the only host statement that means the
same thing on Ubuntu, Fedora and Arch.

`scripts/fetch-inputs.sh` is now the single source of truth for the input list
(`just submodules`/`fonts`/`inputs` and `make initial-setup` both call it), so
the two spurs cannot drift. CI's qemu job picks its QEMU package the same
resilient way and gained `ripgrep`, whose absence made red lanes report nothing
useful (`rg` exiting 127 inside an `if` is invisible to `set -e`).

Setup no longer runs the full fmt+clippy+deny gate at the end (that is
`just check`); it runs the doctor instead. It now also wires
`scripts/fmt-clippy-deny.sh` as the `pre-commit` hook, which README had claimed
for a while and the Makefile had explicitly not done.

Noted, not changed: `mold` and `flatbuffers-compiler` are installed by all three
spurs but used by none (no `-fuse-ld=mold` and no `flatc` invocation exists in
the tree). Left in place to keep host/container/CI parity intact.

### Fixed - 2026-08-05 (`ci-os-os2vm` ran a 2-VM profile through the single-VM harness)

`[profile.os2vm]` declares `runner = "tools/os2vm.sh"`, but `ci-os-os2vm` ran
`RUN_OS2VM=1 just test-os os2vm` — and `test-os` invokes
`scripts/qemu-test.sh`, which does not reference `RUN_OS2VM` anywhere. The
variable was set and silently ignored, so the lane booted ONE VM and then
demanded cross-VM markers that cannot exist there. It now delegates to
`test-os2vm`, which runs the declared harness and checks the `os2vm` marker
group against node A's log.

This does NOT make the lane green, and saying so is the point: with the correct
harness it fails as `OS2VM_E_DISCOVERY_TIMEOUT` (`cross-vm markers pending:
A=0 B=0` for the full 180 s window) — cross-VM discovery never happens at all.
The wrong runner was masking a real dsoftbus defect behind a fabricated one.
`SELFTEST: dsoftbus os connect FAIL` is present in every run log back to
2026-07-24; `just ci-network` has been red at least that long, unnoticed because
it is in neither `test-all` nor CI.

Still open, deliberately untouched here: (1) the dsoftbus cross-device discovery
failure itself, and (2) `[profile.quic-required]`, which uses the single-VM
runner yet sets `REQUIRE_DSOFTBUS=1` — demanding a peer connect that the marker
contract itself documents as impossible there ("no peer in single-VM profiles",
`markers/net.toml`). Changing what that profile asserts is a marker-contract
decision, not a drive-by edit.

### Added - 2026-08-05 (make "green here ⇒ green in CI" checkable instead of hoped)

Three CI breaks in one day, patched one at a time. Reviewing them together, they
were two failure classes, and only one of them is about test coverage:

- **Coverage** — `test-all` simply did not run `lint-kernel`.
- **Environment** — the gate's inputs were implicit, so it measured the MACHINE.
  A box that had provisioned an input months ago stayed green while a fresh
  checkout failed. No amount of local test coverage can catch this: a
  100 %-covering gate would have passed all three breaks.

So the answer is not "more tests" but three mechanisms, one per class and one to
verify the whole thing:

- **`just inputs`** (`submodules` + `fonts`) is now the declared SSOT for
  everything a checkout needs but does not carry in-tree, and a dependency of
  every recipe that compiles the workspace. Inputs that are declared cannot be
  ambiently missing.
- **`just ci-parity`** (in `just check`, `scripts/check-ci-parity.sh`) asserts
  that every `just` recipe the workflow invokes is transitively reachable from
  `test-all`. Deliberate divergences live in `config/ci-parity.allow` with a
  rationale, and an entry whose CI step disappears fails the gate, so the
  allowlist cannot rot. Verified against the real regression: deleting
  `lint-kernel` from `test-all` reproduces the 2026-08-05 break as a gate
  failure.
- **`just ci-verify`** runs the gates in a PRISTINE clone of HEAD provisioned
  with exactly `just inputs` — the clean-room that answers the half `ci-parity`
  cannot ("same recipes" vs "same inputs"). It also catches uncommitted or
  untracked files a gate silently leans on, since it verifies HEAD rather than
  your working tree. Proven from a genuinely empty state: with neither the Inter
  submodule nor the pinned Noto OTFs present, `just check` self-provisions and
  passes.

CI checkout slimmed to match: `submodules: recursive` is gone from all six jobs.
It pulled `tools/qemu-src` (1.9 GB) plus its nested `roms/edk2` and OpenSSL on
every job, for a tree no build or test tool references — it is excluded from the
cargo workspace, every script takes `qemu-system-riscv64` from `PATH`, and CI
installs that from apt. Those nested sources are exactly what reddened
structure-gate. The build's real submodule needs are now declared by `just
inputs` and provisioned by the recipe that needs them.

Honest limits: toolchain versions from apt, the RustSec advisory DB and MTTCG
timing stay outside local control, so this makes the prediction reliable, never
proven.

### Fixed - 2026-08-05 (CI was red where `test-all` was green: two holes in the gate)

A green `just test-all` is supposed to predict a green CI. It did not: CI's
`lint`, `host tests` and `kernel` jobs all failed on a commit that passed
`test-all` locally. Two distinct holes, both now closed in the justfile (the
gate SSOT), not papered over in the workflow.

- **Fonts — the gate was environment-shaped.** `nexus-text-baked`'s build
  script bakes its atlases from the pinned Noto Sans CJK OTFs, which are ~50 MB
  and therefore gitignored and fetched by `scripts/fetch-fonts.sh`. Nothing in
  the gate chain ever *called* that script, so a machine that had run it once
  (every developer box) stayed green while a fresh checkout (every CI runner)
  died in the build script — a failure `test-all` could never have reproduced
  locally, no matter how complete it was. New `just fonts` recipe (~150 ms
  checksum no-op when the OTFs verify) is now a dependency of every recipe that
  compiles the workspace: `lint`, `test-host`, `test-e2e`, `diag-host{,-strict}`,
  `diag-os{,-strict}`, `build-os-workspace`, `test-os`. CI additionally caches
  `resources/fonts/noto`, and the qemu job calls `just fonts` explicitly because
  it shells out to `scripts/qemu-test.sh` directly rather than through a recipe.
- **structure-gate scanned submodule contents.** Same shape as the fonts: the
  LOC ratchet walked `tools/`, which contains the `qemu-src` submodule, so what
  it saw depended on which submodules happened to be checked out. A
  `submodules: recursive` CI runner pulls qemu-src's nested `roms/edk2` — which
  vendors pyca-cryptography's Rust x509 sources — and flagged 8 over-limit files
  a developer box never had. `scan_loc` now prunes every path registered in
  `.gitmodules`: the ratchet governs code this repo owns, "split by
  responsibility" is not actionable advice for vendored QEMU/EDK2/OpenSSL, and
  an upstream bump can no longer red the gate. The five now-unreachable
  `tools/qemu-src/rust/**` entries are dropped from `config/loc-baseline.txt`.
- **`test-all` ran `build-kernel` but never `lint-kernel`.** The kernel builds
  and lints under different flags — clippy is denied via `deny(warnings)` in
  `lib.rs` under the riscv/none cfg — so a clean cross-build proved nothing
  about kernel clippy. CI ran both; `test-all` ran only the first. `just
  lint-kernel` is now chained into `test-all`, and the three lints it had been
  hiding are fixed: a `needless_return` in `smp::bringup::wait_for_online_mask`
  (the cfg'd tail block is the function's trailing expression), a stray
  `#[must_use]` on `VaSpace::admits_fixed` (its `Result` already carries one),
  and a `doc_lazy_continuation` cascade in `wake_expired_blocked`'s doc comment,
  where a line starting with `>10 ms` opened an unintended markdown blockquote.

### Fixed - 2026-07-31 (`just test-all` green again: three gates were red, four warnings were yellow)

`just test-all` had been failing since 2026-07-22 (arch-gate) and 2026-07-30
(image budget). Each failure was a real signal that had simply never been
answered — no gate was weakened to get green.

- **selftest-client**: `os_lite/settings_watch.rs` spelled two marker
  step-prefixes as local `&str` consts, which broke arch-gate Rule 3 (marker
  literals live only in the manifest-generated SSOT). They now reference
  `M_SELFTEST_SETTINGS_WATCH_STEP_0X` / `M_SELFTEST_I18N_SWITCH_STEP_0X` —
  byte-identical strings, so the marker contract is unchanged. The literals
  slipped in when the fail-prefix moved from a `b"…"` byte string (which the
  rule's regex does not match) to a `&str` const.
- **selftest-client**: `MmioBus` and its `nexus_hal::Bus` impl are now gated
  with `#[cfg(feature = "smoltcp-probe")]`, matching their only consumer
  (`net/smoltcp_probe.rs`). The feature is off by default precisely to avoid
  unused-code warnings, but `mmio.rs` was never gated with it — so every
  default OS build emitted never-constructed + unused-import warnings and the
  real build's `NEXUS_WARN_GATE=1` failed. Two dead import lines dropped, plus
  an unused `VIRTQ_DESC_F_NEXT` in the probe lane itself.
- **nexus-vmo**: dropped `PAGE_SIZE_BYTES`, orphaned when RFC-0085 P5
  (`aa79dc5c`) deleted its only consumer `Vmo::map_ro_pages`.
- **image budgets**: app-host is 18.8 MB against a 14 MB ceiling because
  `45780c77` raised its bump heap 8 → 16 MiB for TASK-0311 without moving the
  budget. Raised to 24 MB with the rationale inline — 16.8 MB of the image is
  the FIXED heap and does not grow with code; only the ~2 MB text half does,
  and a further heap doubling still trips the gate. Recorded in the TASK-0311
  ledger, per the gate's own instruction.
- **dsl_apps_conformance**: `hover_sweep`'s `bundlemgr.enumerate` fixture
  predated the RFC-0086 window-state merge — it returned rows without
  `running` (and duplicated `iconArt`), so the re-render after `Loaded` died
  with `UnknownField` before the sweep started. The fixture now mirrors the
  real `app-host` row shape. Production code was correct; only the fixture had
  rotted. It is the only shell test that runs root effects, which is why
  nothing else caught it.
- **systemui_bootstrap_shell_host**: four launcher tests still called
  `navigate("/launcher")`, but the launcher stopped being a route when
  design_handoff_launcher §9/§10 made it an OVERLAY over the shell home
  (`ui/pages/Routes.nx` says so in a comment) — they died on an unmatched
  route. They now open it the way the shell does, via
  `PanelStore.panel = "launcher"`. The profile-divergence test additionally
  asserted a phone Back button (`launcher.back`) that no longer exists
  anywhere in the tree; it now pins the real divergence — desktop takes
  `LauncherWindow` (section header leads, identity footer ends), phone takes
  `LauncherFullscreen` (its own greeting, neither header nor footer) — by the
  launcher's own keys and their order rather than the whole scene's
  first/last text, since home chrome now brackets both. Its shared
  `app_entry()` helper got the same `running` field.

Both test failures were masked: `cargo test` stops at the first failing
target, so only one surfaced per run. `--no-fail-fast` over the whole host
workspace is now clean.

Known-open (unchanged by this pass): `just deadcode` cannot fail. Its
allowlist reduces to one empty line, and `grep -vFf` treats an empty pattern
as matching everything, so all ~40 `#[allow(dead_code)]`/`#[allow(unused)]`
sites pass unchecked.

### Fixed - 2026-07-30 (Shell panels round 2: the desktop/tablet switch actually switches)

The Control Center's Ansichtsmodus tile was a silent no-op, and the dead zone
fixed in round 1 was only half of it. The other half is a recorded seam
(TASK-0307): login applies the session product's shell config to windowd
directly and never writes `ui.shell.mode`, so settingsd holds `tablet` while
the screen shows desktop. The tile writes the opposite of what it sees —
`tablet` — settingsd finds no change, notifies nobody, and windowd never hears.

- **desktop-shell**: a root `@effect` asserts `device.profile` into
  `ui.shell.mode` at mount, so the authority tracks what is on screen and the
  tile's write is always a real change. Through settingsd (ADR-0053), not in
  windowd, which must not write settings. Pinned for both profiles.
- **desktop-shell**: notification cards carry the handoff's `0 2px 10px`
  shadow, which is what makes the stacked mail card read as a stack. Only safe
  now that an outer shadow is knocked out of its own element.

Still open: the session product and `ui.shell.mode` are two authorities for one
thing, so the switch is session-scoped and does not survive a reboot.

### Fixed - 2026-07-30 (Shell panels round 1: shadows stop darkening glass, text gets an ellipsis)

A visible boot found five things. Four were platform bugs, not markup.

- **Drop shadows were painted UNDER their own element.** CSS paints an outer
  `box-shadow` "as if the border box were opaque" — never beneath the element.
  Ours filled the interior at full alpha: invisible under an opaque box, very
  visible under a translucent one, so every glass surface composited over its
  own shadow and read several shades too dark. The casting shape is now
  knocked out in both painters — the `FS_SHADOW` shader takes the unshifted
  shape as `CONST[3]`, `paint_shadow_row` does the same with a 1px feather.
- **Cut text was invisible.** Nothing wraps (`layout_lines` yields one line),
  so an overlong run was clipped mid-glyph and read as a shorter label. `…` is
  baked into every face now and `nexus_text_baked::ellipsis_cut` places the cut
  so the prefix plus the ellipsis fits; the painter marks any run wider than
  its own box. No opt-in — `.truncate(n)` stays unimplemented, since it means a
  MULTI-line clamp and there are no multiple lines.
- **theme**: the dark `glassPanel` was `#121214@0.40` where
  `design_handoff_panels` specifies `rgba(255,255,255,0.10)` — opposite
  polarity, four times the coverage. The dark tint came from the login handoff
  and still holds for card/window, which sit on a surface; a panel floats over
  the wallpaper and takes its depth from blur. Light's border and top-shine
  moved to the handoff's .75/.22. Dock and taskbar share the level and move
  with it.
- **desktop-shell**: the Control Center's two tile columns were `.grow(1)`,
  which splits only the FREE space, so they came out 17px apart and the
  narrower tile's right-hand slice fell outside its own hit box — taps there
  reached the panel's no-op absorber and the mode switch appeared dead. Stated
  at 144 each (the handoff's `1fr 1fr`), with a test that taps both edges.
- **desktop-shell**: `.shrink(0)` on every fixed-size lead (tile icon circle,
  radio lead, notification app icon) — a long label used to squeeze the 26px
  circle into an ellipse — and a taller notification peek, since at the
  handoff's 7px a card's corner radius clamps to 3.5 and reads as a pill bar.
- **app-host / text-baked**: split by responsibility for the size gate —
  `paint/collect.rs` (the three scene walkers that must agree on node
  numbering) and `text-baked/metrics.rs` (run measurement + the ellipsis cut).

### Added - 2026-07-30 (Shell status panels: topbar + six drop-downs, design handoff 1:1)

`design_handoff_panels` ported: the 36px top bar and all six drop-downs —
Control Center · Mitteilungen · Kalender · WLAN · Ton · Batterie — rebuilt
against the handoff's geometry, with the tablet/desktop switch and dark/light
functional and everything else locally interactive demo state (no `svc.*`, no
markers). See `tasks/TASK-0312-shell-panels-design-handoff.md`.

- **desktop-shell**: ONE `TopBar` component replaces the bar that was written
  out inline in both `ShellPage`s, and ONE `PanelHost` replaces the four-level
  `if/else` panel cascade that was also duplicated. Twelve shared parts
  (`ToggleTile`, `RadioRow`, `GlassToggle`, `Meter`, `SignalBars`,
  `CountBadge`, `AppearanceButton`, `MuteButton`, …), five demo stores, 70 new
  i18n keys across all five catalogs — the calendar's weekday names were raw
  German strings before and never translatable.
- **DSL**: `.rounded()` also takes raw Int px. The checker never rejected a
  numeric arg; the runtime dropped it, so `.rounded(18)` compiled clean and
  painted a square corner.
- **DSL**: new read-only `device.theme` (`dark`|`light`). The app-host had the
  packed theme byte one line above every `device_for` call and never passed it
  on, which is why the Control Center carried two appearance buttons instead
  of the handoff's one.
- **Motion**: new `slideDown` token — a drop-down falls out of the bar rather
  than rising into it. The host's travel sign keyed on the PROPERTY, so
  without that fix it would have been an alias for `slideUp`.
- **Type ladder**: baked the 11px Latin caption rung, so `.textSize(xs)`
  finally renders at 11 instead of falling onto the 13px face. That put `sm`
  (12) on an exact 11/13 tie for the first time; the tie-break now rounds UP,
  which preserves every existing token's face. `type_ladder_resolution` pins
  the whole mapping.
- **Slider** rebuilt to the handoff's 28px pill track: the fill is a flex
  weight (so the control has no fixed width), never narrower than its 28px
  handle, with the glyph riding inside it. New `sliderTrack`/`sliderFill`/
  `sliderIcon` roles — a slider's track is a recess in both themes while its
  fill is bright in both, a polarity no existing role had. `ProgressBar` now
  honours `.fg()` so a battery meter is not progress-blue.
- **Theme**: `glassPanel` blur 40 → 72 (the handoff's panel depth, shared with
  dock and taskbar); ten new icon symbols.
- **app-host**: `anim.rs` split — interaction motion (hover/press/toggle
  thumb) moved into the child module `anim/interaction.rs`, reaching the
  parent's private helpers without widening anything. 892 → 776 LOC.
- **Tests**: 11 new `shell_panels` proofs (per-mode panel existence, the two
  real service writes in both directions, "no demo control reaches a service",
  mute↔slider, calendar clamping, the dimmed network list carrying no
  handlers), a shell budget probe (182 KB of 512; 264 nodes of 4096), and
  motion added to the token-vocabulary lockstep — that seam had no test.

### Fixed - 2026-07-30 (Settings round 3: menus open, two-line sidebar, budget headroom)

"Still no menu opens" was latency, not routing: a structural tap re-rastered
the full 1280-row frame (~1.4 s press→present under TCG), so the second
click toggled the menu closed before the first one ever showed. And the
handoff's sidebar rows are two-line (title + smaller description) — the
compact rows were a round-2 regression workaround, not the design.

- **app-host**: `layout_diff::changed_row_span` — prefix/suffix box+text
  diff bounds a structural repaint to the changed row span (full repaint
  only past 80 % of the surface); layer set resubmitted on span presents.
  Menus now present in well under a second on TCG.
- **layout engine**: a `.scroll` viewport's WIDTH no longer leaks its
  content width into the parent flex negotiation (the `min-width: 0`
  analog of the existing main-axis rule), and a column parent stretches a
  scroll child to the pane width (block fill-available). The settings
  overview grid used to measure 745 px through the content pane's
  scroller: the window row's deficit path squeezed the fixed 240 px
  sidebar to 228 (labels overlapped their icons — overview mode only) and
  the pane overflowed the window's right edge by 13 px. Regression tests
  in the engine suite and `budget_probe` (mode-invariant sidebar).
- **windowd**: the freeform default frame is ¾ wide × **⅚ tall** of the
  work area (960×620 at 1280×800) — at ¾ (526 rows) a settings-class
  sidebar could not seat twelve sections; chromeless (`plain`) windows are
  no longer charged a WM title bar they never draw.
- **window-kit + settings**: two-line sidebar rows restored per the
  handoff (38 px, tight leading, `.hitSlop(3)` keeps the ~44 px input
  target); all twelve sections + account footer fit the new frame.
- **budgets** (the "is this app too big?" audit): app-host heap 8→16 MiB
  (`heap-16m`) with one-time 50/75/90 % watermark markers (the bump
  allocator never frees; every structural tap leaks ~100–300 KB — the
  honest arena fix is in the TASK-0311 backlog); execd payload VMO
  256→512 KiB on both contract sides (settings' NXLC container was at
  93 %); `budget_probe` asserts ≤90 % payload, node cap at 9 %.

### Fixed - 2026-07-29 (Settings repair round: five platform bugs behind "selecting anything freezes")

The settings rebuild's real-session test failed four ways (freeze on select,
a seam mid-window, glass stacks showing only the wallpaper, wrong landing
page). All were platform bugs the host suite could not see, fixed at the
owning layer — boot-proven end-to-end (landing on Verbindungen, toggles,
visible working menus, live accent switch to violet, clean maximize,
navigation after fullscreen).

- **dsl-runtime**: `hit_scrolled` tested every clipped box against the ONE
  active scroll viewport — a page with a sidebar and a scrolling content
  pane had 100 % of its content handlers rejected. Now per-box clip testing
  (active/nested/foreign viewports); the scrolled painter mirrors it.
  `path_to_box_id` (and app-host's `collect_texts`/`caret_input`) now count
  in the engine's visit order — `.overlay()` children are placed LAST, and
  the declaration-order count misresolved every handler/text behind a
  non-last open overlay.
- **app-host**: the 3-slice compositor band only supports FULL-WIDTH scroll
  viewports; pages whose statics share rows with the viewport (settings'
  sidebar beside the pane) fall back to the plain path with a marker —
  statics used to vanish below the header (the seam) and page-root overlays
  were invisible-but-hittable (the "freeze"). The largest of several
  `.scroll` containers wins the band, with a marker. Only glass ROOTS are
  submitted as compositor regions (under the 16-layer cap; overflow logs).
- **windowd**: `finish_window_transitions` now runs on empty animation ticks
  — a `from == target` spring dies on its first step emitting nothing, and
  the old early-return wedged `pending_wm`/the gpud exit transform forever
  (window invisible, input eating: the hard freeze after fullscreen).
  `CONTROL_WIN_MOVE` only starts a drag while the button is DOWN (the
  sticky-drag → surprise top-snap-fullscreen trigger). Fixed band slices
  composite with the same frosted backdrop as the body (blur seam);
  straddling glass regions split across band slices; WM-maximized freeform
  windows keep their blur band; freshly allocated band rows are zeroed.
- **scene_raster + layout engine**: glass boxes REPLACED the pixels beneath
  them — nested glass (a subtle row on a windowPane pane) erased its parent
  and every stack showed only the wallpaper. The engine now stamps
  `LayoutBox::glass_nested` (real tree ancestry); only glass roots reset,
  nested glass blends src-over.
- **gpud**: the GL atlas alias (4000 rows) had drifted from windowd's
  allocator (6400) — bands past VMO row 7200 sampled foreign rows as
  garbage after maximize. Aligned, plus a sample-side clamp.
- **settings app**: lands on `browse`/Verbindungen (the handoff's initial
  state; the overview is an entered mode), sidebar without `.scroll`
  (single-band rule) with compact single-line items so all 12 sections fit.
- Module-ratchet splits on the way: `layout/geometry.rs`,
  `scene_raster/scrolled.rs`, `windowd/compositor/material_glass.rs`,
  `gpud/virgl_composite_selftest.rs`.

### Added - 2026-07-29 (Settings design handoff, Phase 0+1)

The settings app was showing about a sixth of its handoff: 8 of 12 sidebar
entries, 3 of 12 section bodies, no overview, no appearance page, no
scrolling, chip rows where the design has grouped list rows — and it
hand-wrote the window chrome that `WinAppWindow` exists to provide. This
round rebuilds it against `docs/design_handoff_os_settings_window/`, in the
enterprise layout (`docs/dev/dsl/project-layout.md`): one page, ~25
components by domain, five domain stores.

- **Platform, so the app could be written honestly:**
  - `Select` and `Breadcrumbs` are reachable from the DSL. Both kit crates
    were built "DSL-emittable" and had no runtime arm, so any page needing
    them had to rebuild the look. `Select` is the closed trigger only, as its
    module doc specifies; the option panel stays an app-owned `.overlay()`.
  - The accent palette grows 6 → 9 (`nexus-theme-tokens::ACCENT_PALETTE` and
    settingsd's validator, both append-only): `teal`, `amber`, `graphite`.
    All nine handoff swatches now write for real. settingsd gained a lockstep
    test so the validator's literal list cannot drift from the palette.
  - 17 icon symbols for the settings rows (`[icons.symbols]`).
- **The app:** all 12 sections with their handoff rows and values, the
  12-card overview, the breadcrumb trail, the ⋯ menu with jump-to-section,
  the responsive/overlay panes from `WinAppWindow`, a scrolling content pane,
  and the full appearance page (mode tiles, 9 accents, icon styles, folder
  colours). `Window { mode: freeform }` restores the handoff's floating glass
  window — `fullscreen` forces an opaque page base and skips windowd's
  backdrop-blur band.
- **What is deliberately NOT functional** is recorded rather than faked: the
  ~34 demo switches sit in their own store and reach no service; Modus
  "Automatisch" is drawn but writes nothing (windowd's `ThemeMode` is
  `dark|light`); the ~20 chevron sub-pages are Phase 2, so those rows render
  as value rows instead of chevrons that push nothing. Non-parity table in
  `docs/dev/ui/design-token-audit.md`.
- **Test-helper fix:** `common::dispatch` in `dsl_apps_conformance` passed an
  empty i18n key table, so any scene re-emitted after a dispatch read back as
  a list of blank strings. Added `dispatch_with_keys` and documented the
  trap on both.

### Fixed - 2026-07-29 (TASK-0308 W1-W5: the phone windowing model, built once, correctly)

R1-R4 (below) fixed what a floating glass window RAN into; this round builds
the model it was always supposed to live in — iOS/Android, not desktop: the
shell status bar and taskbar are always usable, every window is draggable by
its grab strip, the strip can never leave the band between the bars, and glass
composites as layers over whatever is really beneath it.

- **Drag clamps** (`nexus-widget-window::DragBounds`, one envelope for title
  drags AND top-edge resizes): the grab strip — WM title bar, or the app's own
  chrome row on a chromeless window — stays in `[status bar, taskbar)`. The
  body is free: it may hang behind the taskbar or partly off the right edge
  (64px stay visible). Previously `clamp_pos` allowed y=0..display and a
  window dragged under the bar could never be closed again: `input.rs`
  refuses presses above the bar by design.
- **`CONTROL_WIN_MOVE` (7)**: chromeless (`style: plain`) windows are
  draggable again. Stash lost its title bar in P9 (`plain` is the only route
  to window glass) with no replacement channel. Now the window-kit chrome row
  itself is the grab strip: a press on any empty stretch dispatches
  `WinAct("move")` → the existing `window.control` path → windowd raises the
  window and runs the SAME drag it runs for a WM title bar (clamp, release
  snap, fullscreen excluded). Every app on the kit inherits this.
- **A failed DSL mount shows NO window** (fail-closed). It used to present
  the 320×240 teal probe fill — bring-up proof turned fail-open ghost: an
  intermittent payload-grant timeout made a window titled "App" pop up that
  the user never launched. The failure stays loud in the log; the process
  exits for execd to reap.
- **Scrollable windows keep their pane glass** (`windowd/band_map.rs`,
  host-tested): the 3-slice scroll composite skipped ALL material regions
  ("scroll takes priority"), so the moment a freeform window became banded its
  panes sat flat on the window blur — read as "panel floats on the wallpaper".
  Scene rects now translate into the packed band per slice (header/footer
  fixed, content shifted by scroll and clipped to the viewport), and the
  regions composite AFTER the slices — so a pane frosts the window content
  beneath it, the window frosts the windows beneath it (the GL path has been
  destination-so-far since TASK-0070 Phase 4; `gpud: rt backdrop dst ok`).
- **Glass blur is cached again** (`gpud/backend/blur_cache.rs`): the GL RT
  build-up re-renders every present, so every glass layer paid snapshot + two
  gaussian passes on every cursor move — the windowd-side `BackdropCache`
  never survived into this path (its fields are dropped at the `Command`
  encoding), invisible at 1-2 glass layers, ruinous at the 5-10 the app panels
  brought (34ms avg presents). Now a per-layer FNV key over everything
  composited below (post transform/scroll, wallpaper generation included)
  gates the blur: unchanged backdrop = one masked draw from a packed cache
  texture (the gaussian shader at radius 0 doubles as the masked copy);
  changed = blur live + refill. Pure key/packing state is host-tested.

### Fixed - 2026-07-29 (TASK-0308 R1-R4: what Phase 9 uncovered — all below the app layer)

Making Stash a floating glass window ran four paths that had never executed.
None of the fixes is in an app: Stash only showed them first.

- **A text field's hit box was not the strip it painted.** A row child grown by
  `flex_grow` had its BOX written at the allocation while its SUBTREE was laid
  out against the hugged measurement — so a 732px search strip sat over a 180px
  `TextInput`. Since `View::focus_text_at` resolves a tap against that input's
  rect, a click right of the placeholder claimed no focus, app-host sent no
  `OP_SURFACE_TEXT_FOCUS`, windowd recorded no text route, and every imed
  commit for the surface was dropped — typing did nothing, silently, with no
  error anywhere in the chain. Fixed in the engine (`row_child_constraints`,
  split out to `userspace/ui/layout/src/constraints.rs`), plus
  `TextField::fill_row()` and a stretched `GlassTextField` column so the
  painted strip and the hittable strip are one rectangle.
- **`on Change -> dispatch(...)` was dead while typing, in every app.**
  `insert_text`/`backspace_text` wrote the binding and never fired the
  enclosing Change handler; `Change` was only ever consulted for focus
  resolution and the I-beam cursor. `focus_text_at` now resolves the enclosing
  dispatch ONCE per focus (by handler path prefix, so a re-emit can re-resolve
  it) and the edit path runs it. Both launchers get live search from the same
  change.
- **A resized surface inherited the old surface's glass rectangles.**
  `handle_surface_create` reset content/header/footer but not `layers`, and
  app-host never re-announced after a re-create — visible as a rectangle stuck
  in the top-left of a maximized window, because a window whose content fits
  takes the compositor path that actually reads `layers`.
- **App chrome sat behind the shell status bar.** There was no safe-area
  mechanism at all: apps carried hard-coded spacers (Settings' was 40px against
  a 36px bar) and windowd skips presses above the bar, so a maximized window's
  chrome had four usable pixels. windowd now decides
  (`bar_geometry`: freeform frames start below the bar, fullscreen frames start
  at y=0 and carry a top INSET), ships it in the long-unused `y` of
  `OP_SURFACE_RECT`, and the scene root absorbs it as padding — the app's
  background still reaches y=0 so the translucent bar sits on it, only the
  content moves down. Padding rather than a wrapper node because node ids are
  pre-order: an extra node shifts every id and breaks handler box-ids, text
  collection and animation keying alike.
- **Two blocking vfsd round-trips per search**: `files.count` re-read the same
  directory the listing had just read. app-host caches the last `readdir_page`
  per path and every write path invalidates it; the DSL's `timeoutMs` is no
  longer discarded.

### Changed - 2026-07-28 (TASK-0308 Phase 9: Stash design parity)

The file manager now matches its design handoff. Most of the work was below
the app — five defects that all shared one shape: something was authored, and
nothing above it could see that it never arrived.

- **Six theme roles were unreachable.** `divider`, `glassHover`, `glassActive`,
  `toggleOnBg`, `toggleOffBg` and `notifDot` were in every `.nxtheme.toml` but
  had no `ColorToken`, so no `.nx` page could name them — hairlines were drawn
  with the OPAQUE `border` role instead. `token_vocabulary_lockstep.rs` now
  asserts the checker's list and the runtime's map are a bijection.
- **New glass levels `windowPane` + `windowBar`** carry the handoff's
  `--glass-window-pane-*` / `--glass-window-bar-*`. Window panes previously
  inherited `glassPanel` — the near-black dock-tile level, which is correct on
  a wallpaper and wrong on window glass. No wire change: `glass_level` is a
  blur bucket, and the tint is painted app-side.
- **Four icon symbols rendered as grey placeholder boxes** (`square.grid.2x2`,
  `arrow.clockwise`, `arrow.uturn.backward`, `calendar`): a symbol name travels
  as a prop string, so the compiler never sees it.
  `tests/dsl_apps_conformance/tests/icon_symbols.rs` scans every shipped `.nx`
  file and names the file, line and symbol.
- **The hover wash was switched off platform-wide** because it followed the
  handler box's corner radius and a handler is often a square wrapper around a
  pill. Fixed by aiming it (`app-host/src/hover_wash.rs`, host-tested) instead
  of deleting it, and by separating the WASH's size rule from the GROW's — the
  shared ≤160px rule had excluded every full-width list row.
- **An orphaned event opened Stash's search field on every launch.** An
  `@effect` on an event nothing dispatches is a ROOT effect, and
  `run_initial_effects` dispatches roots through the REDUCER. The test that
  covered it fired the orphan directly, so it could never fail.
- **Window geometry**: `mode: freeform` now asks the compositor for its frame
  (it used to mount at the 320x240 probe fallback), windowd answers with the
  same centred three-quarter frame the WM applies on a mode switch (it used to
  answer with an unframed slot's 1280x3072 ceiling), and a cascaded origin is
  clamped onto the work area. App stacks went 8 → 16 pages: `app-host` recurses
  over its own scene, and Stash overflowed 8 pages by 48 bytes.

### Changed - 2026-07-28 (RFC-0085: the kernel owns every virtual address)

Userspace no longer invents virtual addresses anywhere in the tree. New
syscalls `vm_map` (53), `vm_unmap` (54) and `mmio_map_auto` (55) map whole
ranges at KERNEL-CHOSEN addresses inside a managed per-process window
(`[0x5000_0000, 0x8000_0000)`, first-fit, superpage-phase-aware — ≥2 MiB
ranges promote to 2 MiB leaves). The fixed-VA ancestors `map` (4) and
`mmio_map` (27) and their nexus-abi wrappers (`vmo_map`, `vmo_map_page`,
`vmo_map_page_sys`, `mmio_map`) are DELETED; both numbers are retired and
never reused.

- gpud's ~12 000-syscall framebuffer map loop became ONE call
  (`handoff_to_ready_ms` 63–69 → 0); its two fixed VA arenas, hidrawd's
  nine windows, the six copies of `0x2000_e000` and virtio-blk's
  module-global windows are gone. `release_resource` really unmaps, and
  `vmo_destroy` refuses EBUSY while any address space still maps the range.
- Map errors keep their identity across the ABI (ADR-0054):
  `AbiError` gained `OutOfMemory`/`NoSpace`/`NotFound`/`Busy`, and the
  historic ENOMEM/ENOSPC→`SpawnFailed` collapse is gone (spawn wrappers
  translate locally).
- First gated mm markers ever: `KSELFTEST: vm map ok / vm unmap ok /
  vm map reject ok` plus the userspace `SELFTEST: vm map roundtrip ok`.
- SMP fixes shaken out by the first real shootdowns: the S_SOFT doorbell
  is consumed BEFORE the mailbox checks (a check-then-clear race lost
  shootdown requests), the boot hart now enables `sie.SSOFT` (it was deaf
  to secondary-initiated shootdowns), every trap entry acks pending
  shootdowns, and the vm_unmap shootdown wait runs with the BKL dropped
  (phased like `vmo_create`) so `bkl budget ok` holds at SMP≥2.
- Torn-marker fix: 13 services' per-byte `emit_line` fallbacks now emit
  one atomic `debug_write` line (a preemption mid-`rngd: ready` dropped
  the tail and failed the ladder).


### Fixed - 2026-07-27 (three visual defects the greeter showed first: hover plate, square blur, stretched wallpaper)

All three were platform faults surfaced by the login screen, not greeter code —
the greeter's `.nx` page is unchanged.

- **Hover drew a white box where only the icon should grow.** The DSL paint path
  stacked a wash plate plus a bright 2 px ring on top of the hover-grow spring.
  The wash follows the box's `corner_radius`, and an icon button's handler box
  carries none — so a hovered *circle* wore a white *square*. Motion is now the
  whole affordance: the control springs to 1.06 and nothing else paints. Window
  chrome keeps its title-bar wash (its own path, and those buttons don't grow).
- **Rounded glass had blurred backdrop standing outside its corners.** The
  frosted-glass backdrop pass blurred the layer's bounding RECTANGLE while the
  fill on top was rounded, so every pill, avatar and circular power button sat
  in a visible blurred square. The final blur pass now carries the layer's
  corner radius and writes the rounded-rect SDF coverage as its alpha
  (`FS_BLUR_ROUND`, alpha-over blend) — the same analytic curve the content pass
  uses, so blur edge and fill edge are one line. Square layers keep the old
  shader and blend byte-identically.
- **The wallpaper was stretched, not covered.** The bake mapped the full source
  onto the full panel: a 3:2 image squashed ~7% into an 8:5 screen. It now takes
  the largest centred window of the source with the target's aspect — one axis
  whole, the other cropped evenly — matching the design contract's
  `object-fit: cover`. Never a letterbox: the window is inscribed in the source,
  so every destination pixel has source behind it. windowd's runtime cover LUT
  already did this for non-native display modes; the bake was the odd one out.

Proven on a visible boot (greeter + desktop, 1280×800 virgl): button bbox
corners now read plain wallpaper where they read blurred backdrop before, the
hover ring is gone from both the greeter submit button and the dock, and the
wallpaper is aspect-correct with no bars. `gpud: rt backdrop dst ok` still
fires. Blur shader source moved to `gpud/src/virgl_blur_shaders.rs`
(structure-gate ratchet on `backend/virgl3d.rs`).

### Changed - 2026-07-27 (settings distribution v2 — one authority, snapshots, reemit; RFC-0083 / TASK-0307)

One accent tap used to tear down and remount every DSL app (initial effects
re-run, services re-fetched), back up input by 36 events and time out the
persist. The concept was wrong, not a bug: split authority (theme keys wrote
to windowd, everything else to settingsd, GET always read settingsd), 2 s
yield-spins in the app-host per settings call, replies gated behind statefsd
round-trips, fire-and-forget pushes with no loss detection, and a full app
remount as the reaction to a COLOR change.

Now: **settingsd is the one authority** (ADR-0053) — every settings key
routes there; it validates, applies live, replies in microseconds
(persistence is async, coalesced, retried with backoff, and honestly
reported), and notifies watchers with self-healing delivery (registration
burst = boot restore; a dropped event is re-sent as full state on the next
change). windowd folds theme+accent+profile+region into ONE versioned
presentation snapshot (`OP_SURFACE_SETTINGS`, retained latest-wins,
per-frame retry, never blocking the compositor) and applies its own chrome
from the same events — its 3-GET boot probe (24×250 ms) is deleted. Apps
apply the snapshot as a **reemit, never a remount**: store state survives,
`@effect on Load` does not re-run, `if device.profile` arms re-select live
(profile switches included; `ProfileEvent::Changed` is the data-reload
hook). Legacy wire ops 16/17/23 and the CONTROL theme/accent/profile writes
are deleted, their numbers reserved. Every yield-spin on these paths became
a kernel-parked deadline wait.

Security: theme/shell writes now require a granted settingsd route (pack
ceiling `settings|shell`) instead of the windowd request slot every windowed
app holds. Recorded follow-ups: statefsd hardening, per-key write ACLs, and
a measured kernel finding — a foreign-held send cap on a service-pair
endpoint starves the system when used (watch-as-wake-source deferred; side
channel + bounded 500 ms idle tick shipped instead).

### Fixed - 2026-07-26 (the UI "barely reacted" — a dropped ack, not a dropped click; TASK-0306)

Diagnosed from a real interactive boot, and the first hypothesis was wrong in
a useful way: **no tap was ever lost.** `FAIL desktop input send` = 0 across
the whole session. The input path already retries a tap 400 times.

What was lost were **ACKs**. All three ack senders did this:

```rust
Err(_) => { debug_println("WINDOWD: FAIL desktop event send"); true }
```

One attempt, no retry, and `true` returned on failure. The asymmetry was the
bug: the frame a client merely *reads* got 400 retries, the frame a client is
**blocked waiting on** got one shot and a lie. A dropped present-ack does not
lose a pixel — it leaves the client waiting for a reply that never comes.
The 504 ms `STALL present stuck` in the log lands **1.2 ms** after exactly
that send failing, and the compositor loop falls from 56 Hz to 17 Hz.

- **One delivery contract** (`client_surface::Delivery`) replaces three copies
  of the same guesswork: `Blocking` for anything a client waits on (present /
  create / destroy acks, taps), `Coalescing` for anything the next frame
  supersedes (hover motion, region pushes). `send_client_frame` returns
  whether it actually delivered.
- The recovery was **already in the tree** — `compositor/mod.rs` falls back to
  `reply_and_close_wait` / `server.send`, both `Wait::Blocking` and neither
  losable. The `true`-on-failure return is what kept it from ever running.
- Measured over 8 boots: `FAIL desktop event send` 2 → **0**,
  `surface present stale` 4 → **0**.

### Changed - 2026-07-26 (SMP bring-up: stop starving the hart we wait for)

Every boot came up with **3 of 4 harts**, and a *different* hart went missing
each time (`got=0x7`, then `got=0xb`, then `got=0xd`) — a race, not dead
silicon. The boot hart waited like this:

```rust
loop { if online() { return true } if timeout() { return false } spin_loop(); }
```

A **hot spin, up to 500 ms per hart**. Under TCG that burns the boot hart's
whole scheduler quantum and starves the very vCPU it is waiting for. The
kernel already knew this 400 lines away — `kmain_secondary` parks in WFI with
the comment *"under icount/TCG a spinning vCPU steals whole scheduler
quanta"* — the bring-up wait never got the same treatment.

- The wait now parks in WFI on a self-armed SBI timer (no scheduler timer
  exists yet at that point in kmain, so it arms its own; `sstatus.SIE` stays
  clear so the timer only *wakes* WFI and is never taken as a trap into a
  half-built scheduler). It also bumps liveness, removing the documented
  "watchdog: no progress right after cpu0 sched loop" hazard.
- All-4-hart rate: **0 / 3 boots → 7 / 8 boots.**
- **Not deterministic, and not claimed as fixed.** New instrumentation
  (`BRINGUP_ASM_SEEN`, written by the entry stub as its first instruction)
  shows the residual failure as `asm=0 stage=0`: the hart never executes even
  the first instruction of our stub while SBI reports it STARTED. That is
  below our code, and the existing retry cannot help because SBI then answers
  `ALREADY_AVAILABLE`.
- Methodology note: the first version of that instrument was a plain
  `static [u64; N]`, which can land in `.rodata` (`AM`, no `W`) — the store
  would be dropped and it would read 0 forever, "confirming" whatever you
  hoped. It is an `AtomicU64` now.

Still open (measured, not fixed): IPC syscalls hold the global kernel lock for
10–25 ms (`long ecall nr=14 25ms`, `nr=0 21ms`, `nr=26 13ms`), which is what
makes 17 service selftests start inside a 241 ms window and drain over 2.6 s.
See `tasks/TASK-0306`.

### Added - 2026-07-26 (the type ramp the design system always assumed it had — RFC-0082 / TASK-0305)

The login greeter was supposed to be a re-skin. It turned out the platform
could not render the design at all: **every text run in every DSL app was
being drawn at 13px or 16px, in Regular 400**, no matter what the page asked
for. `.textSize(display)` (36px in the type scale) painted identically to
`.textSize(md)`; `.fontWeight()` was declared, documented, type-checked — and
had no runtime arm whatsoever. The type scale existed in the tokens and died
in the painter. It read as a spacing bug for a long time because measurement
used the *token* size, so boxes were laid out at 36px while glyphs came out
at 16.

- **A (size, weight) ladder in the baked atlas.** `nexus-text-baked` now bakes
  13/16 Regular (full Latin+CJK), 13/16/21 SemiBold and 21 Regular (Latin),
  36 SemiBold (Latin) and a 120px Light face carrying **digits only**. Every
  face declares a charset budget: a full charset above 16px is forbidden — the
  hangul syllable block alone would add hundreds of MB to an atlas that is
  mapped into every app-host as one shared RO VMO (RFC-0080). Resolution is
  `FontSize::nearest(px, weight)`, and **size wins over weight**: the other
  order answers `nearest(14, Light)` with the 120px hero face.
- **Light 300 and SemiBold 600 are instanced, not vendored.** `fontdue` has no
  variation-axis API, so the weighted rungs come from `ttf-parser`'s `wght`
  axis filled by a nonzero-winding scanline rasterizer in the build script.
  Regular 400 keeps going through `fontdue`, which is why the 13/16px Latin
  coverage is **byte-identical** and nothing reflowed.
- **CJK above 16px falls back to the 16px full face** — smaller than its
  neighbours, but rendered. Bounded and documented, never blank.
- `.fontWeight` (+ `light`), `.leading` (+ a `flat` step), `.textAlign`,
  `.border`, `.borderColor` and the four per-edge paddings stop being no-ops.
- **`.textShadow(none|soft|strong)`** (modId 50): one extra glyph pass at a
  1px offset. Deliberately not a blur — the row painter has no offscreen
  buffer, so the tokens are emphasis steps and the docs say so.
- **`.bgFade(top, bottom)`** (modId 51): a vertical fade between two color
  TOKENS, so a vignette follows the theme (`.bgGradient` keeps taking raw hex
  because app-icon artwork colors are data).
- **Unknown token arguments are compile errors.** `.fg(oNSurface)` used to
  type-check and then resolve to `None` at runtime — the node painted its
  default and the author got no signal at all.

### Fixed - 2026-07-26 (glass had no edges, and five widgets each drew it differently)

- **`GlassSurface.border` was resolved from the theme and then dropped.** Every
  glass surface in the OS — dock, control center, launcher, cards — has been
  edgeless. It now paints the 1px hairline, plus the design system's
  `inset 0 1px 0` top-shine as a real pixel line
  (`VisualStyle.inset_highlight`). The same authored `edgeHighlight` alpha
  feeds both jobs at different strengths: full for the crisp line, capped at
  15% for the soft wash, because the login recipe's 0.60 bleaches a whole pane.
- **One glass recipe.** `Style::glass(level, tokens)` is now the single
  definition; `Card`, `Banner`, `Toast`, `Avatar`, the `TextField` pill and the
  DSL's `.material()` all route through it. Each had hand-rolled its own
  subset before — which is exactly how `Card` ended up without a shine while
  `Stack.material(card)` had one.
- **`.grow()`/`.shrink()` never reached kit widgets.** Every kit arm built its
  own node and dropped the flex item, so a `.grow(1)` `TextField` laid out
  0px wide inside a row.
- **Localized dates.** `probe/clock.rs` hard-coded English weekday and month
  names; de/en/ja/ko/zh now each get their own names *and* their own field
  order ("Sonntag, 26. Juli" vs "Sunday, July 26"). The CJK glyphs those can
  emit are pinned into the baked charset — they live in host Rust, so the
  i18n-catalog sweep would never have seen them.

### Fixed - 2026-07-26 (two gates that were already red on main)

Found while proving the greeter, both predating it, both reported with numbers
rather than quietly patched:

- **`contract-windowd-size` had been failing on `main`.** windowd was 537 KB
  over its 8 MB budget before this branch touched anything — it links the
  ~4.4 MB shared glyph atlas, now half its image — and the gate ran only in
  `ci-os-headless`, never in `test-all`. Replaced the windowd-only tripwire
  with `contract-image-budgets`: a declared budget per service against the
  224 MB kernel VMO arena, a catch-all bound for anything unlisted,
  non-service images excluded *with a stated reason*, a usage table printed on
  every run — and wired into `just test-all`. The real fix (windowd mapping
  the shared atlas VMO the way an app-host does, RFC-0080) is recorded in
  `tasks/TASK-0076B`, not pretended away by a bigger number.
- **`just diag` had been failing on `main`**: four dead-code denials in
  windowd (`atlas.rs`, `window_scene.rs`) whose only callers live in OS-gated
  compositor code. cfg-gated per the repo rule, not blanket-allowed.

Also worth writing down: `just check` and `just test-host` do **not** compile
the OS cfg. Two breaks in this branch (`self.locale` vs `locale_tag`, an
unqualified `BakedTextMeasure`) were invisible to both and only fell out of
`just diag`.

### Changed - 2026-07-26 (the greeter, and an OS-wide glass re-tune)

- **The greeter is rebuilt to `design_handoff_os_login`**: wallpaper tint and
  vignette, date + hero clock, the active user's glass avatar with derived
  initials, a 44px glass password pill with the submit arrow inside it, the
  switcher and session actions along the bottom. It reads through a new
  on-glass token family (`onGlass*`, `glassIcon`, `glassPlaceholder`,
  `glassFocus`, `glassFill`, `wallpaperTint`, `wallpaperVignette`,
  `textShadow*`, `transparent`) because it paints on a photograph, where
  `onSurface` — tuned for a solid panel — disappears against a bright sky.
- **`svc.session.users()` returns records `{id, label}`** instead of bare
  strings, and `svc.session.active()` names the user sessiond would log in by
  default. The greeter was rendering raw user *ids* because `login` needs the
  id and the row could only carry one string. Pre-selection asks the
  authority: the DSL cannot index a list, and guessing "element zero"
  client-side is the break `docs/dev/ui/shell/session.md` forbids.
- **`glassPanel` and `glassCard` carry the handoff's login values** in both
  themes — notably a dark *tint* (`#121214@.40`) in dark mode instead of the
  white wash, which greys a photograph out rather than sinking into it. This
  changes the dock, control center, launcher and every card OS-wide; that was
  the intent.
- **`Avatar` derives initials from a display name** and honours its modifiers
  (it ignored all of them and was hard-coded to a flat `SurfaceVariant` disc).
  `GlassTextField` gains `FieldVariant::{Boxed,Glass,Bare}` + `pill()`, and
  the DSL forwards `variant`/`error`/`helper`/`size`/`disabled`.

### Fixed - 2026-07-26 (boot stuck on the splash — an aliased gpud route, and two waits that never decided)

- **The gpud route answer is now validated, not believed.** Routing v1 carries
  no reply nonce, and ~1 in 2 interactive boots came back from
  `new_for("gpud")` with a recv slot equal to **windowd's own server inbox**.
  Every gpud round-trip then read client requests instead of gpud replies: the
  reply drain refused to run (correctly, since 2026-07-25), the cursor-upload
  ack never matched (`windowd: cursor upload failed`), and the framebuffer
  handoff never acked. `ensure_gpud_client` now rejects that provably-wrong
  answer (`windowd: FAIL gpud route answered our own inbox slot=… — using the
  wired pair`) and binds the pair init declared. The query is still issued —
  its stale-`ROUTE_RSP` drain is load-bearing; an unconditional wired bind
  regressed the headless framebuffer handoff 4/4.
- **In-flight present credits are a lease, not a promise.** With no acks
  credited, `frames_in_flight` pinned at `MAX_IN_FLIGHT` and windowd stopped
  presenting after two frames. gpud's reveal gate is bounded — but it is
  evaluated *inside the present path*, so with no presents even its 1.2 s hard
  cap never ran: the splash held forever
  (`build/logs/manual--2026-07-26T10-31-30`). After
  `PRESENT_ACK_LEASE_NS` (0.5 s) without a credited ack, presenting resumes
  anyway with `windowd: FAIL present-ack lease expired — presenting without
  credits`. A stale credit costs a redundant frame; withholding presents costs
  the session.
- **The rule behind all three instances** (this, the desktop-bind deferral, the
  320x240 content-rect fallback) is now normative in
  `docs/architecture/16-rust-concurrency-model.md` §"Anti-Patterns ❌ 5": every
  wait terminates in a decision (ready or explicitly degraded), and its
  deadline must be evaluated on a path that cannot be starved by the very thing
  it bounds.
- Proof: 8/8 interactive 4-hart virgl boots reached `gpud: desktop reveal`
  (the route rejection fired in 3 of them, the lease in 1), against **3 of 6
  stuck on the splash** on the same tree without the fix. `cursor upload
  failed` and `drain skipped` are gone from all 8.

### Changed - 2026-07-25 (soft-RT: the deadline sweep no longer holds the BKL ~2 s per boot)

- **Attribution first.** All three syscalls observed holding the BKL >10 ms in a
  4-hart interactive boot (`KINIT: long ecall nr=0|18|26|40`, i.e. `yield`,
  `ipc_recv_v1/v2`, `waitset_wait`) share exactly one body: the deadline sweep
  `syscall::api::wake_expired_blocked`, which is O(tasks) and runs at EVERY
  scheduling transition. New probe (`trap::budgets::record_sweep`, reported as
  `KINIT: sweep bring-up|steady max=… tasks=… calls=… mean=… skipped=…`)
  measured it: **241,917 and 388,736 calls per boot at 6–7 µs each ≈ 1.7–2.3
  seconds of BKL held**, with 6–13 ms outliers that were the worst holds in the
  run. On a global lock, per-transition O(tasks) work *is* the throughput
  ceiling.
- **O(1) gate in front of the scan.** `trap::budgets::NEXT_DEADLINE_NS` holds
  the earliest armed deadline: `TaskTable::block_current` lowers it whenever a
  task blocks with one, and every scan that does run republishes the exact
  minimum still pending, so skipping while `now < min` cannot lose a wakeup.
  Result on the same boots: **6,251 / 3,787 scans executed vs 819,145 / 268,006
  skipped** (97–99 % gone), sweep max 13.1 ms → 4.2 ms and 6.2 ms → 1.1 ms,
  aggregate BKL time in the sweep down ~87–94 %. In the deterministic 1-hart
  lane the sweep is now 2 µs max with 87,500 skips in the steady window.
- **Not fixed by this, and now isolated:** the worst-case ~12 ms hold persists
  in `ipc_recv_v2`/`yield` with the sweep down at 1–4 ms, so the remaining
  spike is elsewhere in those syscalls (next suspects: `Scheduler::purge` —
  O(cpus × queues) on every block — and the wake IPI path). Gates green:
  `just check`, `build-kernel`, `ci-os-smp1` (`KSELFTEST: bkl budget ok`),
  `ci-os-smp` (2-hart).

### Fixed - 2026-07-25 (`just start` dead-session race — windowd was eating client frames off an aliased endpoint)

- **The desktop-bind race is a lost-frame bug, not a reordering one.** In a
  4-hart virgl `just start` (`build/logs/manual--2026-07-25T15-57-20`) windowd
  bound its gpud route via a runtime `KernelClient::new_for("gpud")` route
  query instead of the persistent pair init wires into slots 5/6. That query's
  recv side aliased windowd's OWN server endpoint, so `drain_gpud_replies`
  consumed **29 client frames** as unknown present verdicts and logged them as
  `gpud reply foreign frame op=0x49` — `0x49` is `b'I'`, the first byte of the
  client-surface envelope `[b'I', b'N', version, op]`. The casualties explain
  every symptom of that boot: the app-host's events-attach (`len=12` =
  `SURFACE_EVENTS_FRAME_LEN`) → `WINDOWD: desktop bind deferred` with no
  attach left to complete it; its geometry intent → the 8 s content-rect
  timeout at 2.4 s + 8 s = the `desktop surface created id=1 320x240` observed
  at 11.2 s; inputd's batches (`len=32`) → the `push backpressure` flood,
  `hidrawd: chain I2 wire send FAIL` and a desktop that never logged
  `desktop input routed`. The healthy boot 70 s later had **0** such drops.
- **The drain now only reads an endpoint that is exclusively windowd's.**
  `compositor::run` publishes windowd's own server recv slot
  (`KernelServer::slots().0`) before anything can present, and
  `drain_gpud_replies` refuses to consume from a gpud route whose recv slot IS
  that inbox (one-shot `windowd: FAIL gpud reply endpoint aliases server inbox
  slot=… — drain skipped`). Skipping the drain only stops crediting present
  completions — the in-flight bound throttles presents — whereas consuming a
  client request loses it forever, because the capability an events-attach
  carries cannot be re-delivered. Route SELECTION is deliberately unchanged:
  binding the runtime to the init-wired pair instead broke the framebuffer
  handoff in the headless lane (`gpud: ERROR attach framebuffer resource
  create failed` → `chain G4 scanout FAIL`, reproduced 4/4), so the fix stays
  on the drain, which is where the defect was.
- **Belt-and-braces + host test.** `nexus-display-proto` gained
  `envelope::is_client_envelope()` (the envelope moved into its own module,
  shrinking the 978-LOC `client_surface.rs`; covered by
  `tests/client_envelope.rs` against every client op and every gpud status
  byte). The drain uses it as a second line of defence: a client frame that
  reaches it anyway stops the drain at once with `windowd: FAIL gpud reply ate
  client frame op=… len=…` instead of eating a stream.
- **No more probe-size desktop.** `request_content_rect` re-drives the intent
  once (a lost ask is indistinguishable from a slow WM until the second one
  also goes unanswered), and app-host now treats "no content rect" for a
  compositor-owned surface (desktop/overlay/fullscreen) as a hard failure —
  `APPHOST: FAIL no content rect …` + `exit(-1)` — instead of mounting a
  320x240 "desktop" that presents frames and never routes input.

### Fixed - 2026-07-25 (the "deterministic" boot gate was the MTTCG lane — flaky `runtime timer budget ok`)

- **`just ci-os-smp1` now really runs one hart with icount.** It passed `SMP=1`
  to `--profile=smp`, but that profile declares
  `env = { REQUIRE_SMP = "1", SMP = "2", QEMU_NO_ICOUNT = "1" }` and
  `pm_apply_profile_env` overrode the caller silently — so the hard `test-all`
  boot gate was the 2-hart MTTCG lane (every run dir records `"smp":"2"`,
  `"require_smp":"1"`, empty `qemu_icount_args`). That is where the flaky
  `KSELFTEST: runtime timer budget ok` came from: it is a *secondary-hart*
  proof, and MTTCG hart bring-up is nondeterministic — two runs on 2026-07-25
  lost cpu1 outright (`cpu1_online=0`, `tlb shootdown skipped (smp=1)`), one
  brought cpu1 up but never reached the tick proof. The `make test` "SMP=1
  parity" run had the same defect, making it a duplicate of the strict run.
- **The lane is now a declaration, not an env tweak.** New
  `[profile.smp1]` (extends `headless`, `env = { SMP = "1", QEMU_NO_ICOUNT =
  "0" }`, no `REQUIRE_SMP`) in the proof-manifest owns the deterministic
  topology; `ci-os-smp1`, `make test`'s parity run, and the docs select it by
  name and pass no topology env at all. Because it extends `headless`, the
  one-hart gate now verifies the **full** userspace ladder (init → services →
  `SELFTEST: *`) instead of the 10-marker SMP subset, with
  `KSELFTEST: tlb shootdown skipped (smp=1)` as the explicit "no secondary
  hart" line.
- **The contradiction can't come back.** A caller env value that contradicts a
  manifest-declared profile key is a hard error before any build or boot
  (`NEXUS_PROFILE_ENV_OVERRIDE=1` = loud local escape hatch), redundant
  topology env was removed from `ci-os-smp`, and two host tests pin the pair:
  `accept_boot_lane_topology_is_declared` plus
  `reject_require_smp_without_two_harts_on_disk` (any lane demanding
  secondary-hart proofs must declare `SMP >= 2`). Also dropped the floating
  `cargo +stable` used to build the manifest CLI inside the harness — one
  pinned toolchain, per CLAUDE.md.

### Fixed - 2026-07-24 (Settings app couldn't reach settingsd — atlas slot collision)

- **Toggling a setting in the Settings app now applies.** RFC-0080 granted the
  shared glyph-atlas VMO into app-host child slot **15**, but that is exactly the
  `nexus-sdk-routes` `child_slot` of the `settings` route — so execd's settingsd
  grant to the Settings app failed (`execd: FAIL app route grant svc=settings`)
  and every toggle died with `apphost: dsl svc settings.set FAIL (settingsd
  unreachable)`. The atlas VMO moved to slot **19** (clear of the route range
  11..=18) in execd (`CHILD_ATLAS_VMO_SLOT`) + app-host (`ATLAS_VMO_SLOT`); the
  atlas still maps (boot-proven), and the settings route now gets slot 15.

### Added - 2026-07-24 ("Forget learned words" — RFC-0075 Phase 4, TASK-0204)

- **A "Forget learned words" button** in Settings → General management clears the
  IME's learned personalization. Implemented as a one-shot value on the existing
  key: the button sets `ime.personalization = "forget"`; on the next focus imed
  clears its store, re-enables learning, truncates the on-disk blob, and writes
  the key back to `on` (so it never rests at `forget`). settingsd's validator
  accepts `on`/`off`/`forget`. Proof: imed host tests 16/16
  (`forget_clears_learned_words`); `ci-os-smp1` green.

### Added - 2026-07-24 (IME personalization is toggleable — RFC-0075 Phase 4, TASK-0204 complete)

- **"Adaptive suggestions" On/Off toggle** in Settings → General management,
  completing the personalizable IME (RFC-0075 Phase 4 / TASK-0204).
  - imed reads `ime.personalization` (settingsd `OP_GET` over its existing
    settings route, on focus-gain, 30 ms bounded so it never blocks the serve
    loop) and applies it via `store.set_enabled`. Off = no reads, no writes, no
    learning, and drops any in-memory learning immediately; a transient GET miss
    keeps the current state (never a silent flip).
  - Settings UI: the toggle dispatches `SetPersonalization` →
    `svc.settings.set("ime.personalization", …)`; i18n in all 5 catalogs.
  - Proof: imed host tests 15/15 (incl. `toggle_off_disables_learning`);
    `ci-os-smp1` green (9/9, every ime marker unchanged). imed's unit tests were
    split to `imed/src/tests.rs` (module-size ratchet). "Forget learned words"
    UI is a noted follow-up (`ImedCore::forget_learned` exists; needs a
    Settings→imed command path).

### Added - 2026-07-24 (IME candidates adapt to use — RFC-0075 Phase 4, TASK-0204 2b-live)

- **imed now learns from commits and reranks the candidate strip.** `ImedCore`
  owns a per-locale `PersistentStore`:
  - **train**: the single commit choke point (`plan()`, for engine-handled
    commits — CJK candidate selects, dead-key composes) bumps the committed
    candidate's frequency + the `(prev, cand)` bigram + recency. NEVER for
    password fields (the password bypass never reaches `plan()`).
  - **rank**: `plan()` reranks the visible candidate page via the store
    (`ime-core CandidatePage::reordered`) — the user's frequent/recent/in-context
    picks surface first; untrained candidates keep the engine's table order (so
    `SELFTEST: ime v2 candidates ok` is unchanged).
  - **persist**: `os_lite` loads the locale blob on layout switch
    (`core.load_store`) and flushes on focus loss (`core.flush_store`,
    coalesced), both over the statefsd `StatefsBlobIo`.
  - Proof: imed host tests 14/14 (`text_field_commit_trains`,
    `password_field_never_trains`, `learned_words_persist_across_reload`);
    `ci-os-smp1` green with every ime marker unchanged (no regression). The
    visible reordering is an interactive proof (`just start`).
  - Next (2b-Settings): the `ime.personalization` toggle + "forget" UI.

### Added - 2026-07-24 (IME personalization persists through statefsd — RFC-0075 Phase 4, TASK-0204 2b-substrate)

- **`SELFTEST: ime ranking persist ok`** — imed now persists its adaptive-ranking
  store through the REAL statefsd route, end to end:
  - **init route** (`provision_imed_legs`): imed gets a SEND clone of statefsd's
    request endpoint (pinned slot 0x0B) + a private CAP_MOVE reply inbox (0x0C/
    0x0D) — the same imperative recipe as its settingsd leg, no fleet collapse
    (`init: imed route->statefsd ok`).
  - **`imed/src/statefs.rs`**: a `StatefsBlobIo` (ime-ranker `BlobIo`) over the
    pinned slots — statefsd v1 GET/PUT, bounded + fail-closed (a statefs miss
    degrades to no-persist, never a boot hang).
  - **policy** (`policies/base.toml`): `imed` granted `statefs.read` +
    `statefs.write` (deny-by-default; imed persists only committed candidates
    under `state:/ime/…`, never typed field text).
  - **proof**: imed round-trips a trained fixture at boot (PUT → GET → ranking
    preserved), the marker emitted RAW so it can't be lost post-verdict-flush.
    `ci-os-smp1` green (9/9 chain markers unchanged).
  - Next (2b-live): train-on-commit + rank-the-strip + flush-on-focus-loss +
    the Settings toggle/forget UI.

### Added - 2026-07-24 (IME ranking runs in the OS — RFC-0075 Phase 4, TASK-0204 Package 2a)

- **`SELFTEST: ime ranking ok`** — selftest-client now depends on `ime-ranker`
  and drives a pure-crate probe in the bringup ladder: one commit lifts a
  table-last candidate to the front, and that learned order survives an NDJSON
  export→import (the shape the statefs load path reconstructs). Proves the
  deterministic ranker runs correctly under the REAL service allocator
  (no_std + alloc), not just on host. Green in `ci-os-smp1` (9/9 chain markers
  unchanged); marker registered in the proof-manifest + qemu-test.sh sequence.
  Chosen as the first OS slice because it needs no init wiring (the
  imed→statefsd route is delicate) and no live candidate-flow surgery — those
  land in 2b with the real statefs round-trip (`SELFTEST: ime ranking persist ok`).

### Added - 2026-07-24 (IME personalization persistence binding — RFC-0075 Phase 4, TASK-0204 Package 1)

- **`ime-ranker` persistence binding** (`persist.rs`): the host-testable half of
  wiring the ranking store to disk, storage-agnostic behind a `BlobIo` trait
  (imed will back it with statefsd `state:/ime/<lang>/…`; tests use a fake map).
  - `PersistentStore` wraps `MemStore` with a dirty flag and the
    `ime.personalization` on/off gate. One NDJSON blob per locale holds dict +
    bigrams (self-describing format → one file, not two).
  - **Coalesced write-back**: `train` only marks dirty; `flush` writes once, and
    only when dirty + enabled + under `BLOB_MAX` (64 KiB) — never per-keystroke.
  - **Fail-closed load**: a missing / oversized / non-UTF-8 / bad-header blob
    yields an EMPTY store, never a failure (reuses the TASK-0203 reject matrix on
    the read buffer).
  - **Toggle gate**: off means no reads, no writes, no learning; `set_enabled`
    off drops in-memory learning immediately; `forget_all` clears + truncates.
  - Proof: `cargo test -p ime-ranker` 23/23 (round-trip preserves ranking across
    reload, coalesced flush, toggle-off does zero IO, disabling drops learning,
    corrupt/oversize load empty, forget truncates); `just check` + `test-host`
    green. Package 2 binds it into imed + Settings + selftest.

### Added - 2026-07-24 (IME adaptive ranking + NDJSON — RFC-0075 Phase 4, TASK-0203 complete)

- **`userspace/ime-ranker`** (new, no_std-capable, zero deps): the deterministic
  personalization layer that reorders an engine's table-order candidates by what
  the user actually picks — without ever becoming nondeterministic or unbounded.
  - Fixed-point **Q8.8** scoring (`score.rs`): four saturating signals — personal
    frequency, in-context `(prev, cand)` bigram, a mild length prior, and a
    coarse recency bucket (a caller-supplied monotonic counter, never a raw
    timestamp). No floats, no RNG → bit-reproducible.
  - `train`/`rank` (`lib.rs`): `train` bumps freq + bigram + recency from a
    committed candidate (never raw field text; password fields never call it);
    `rank` returns a permutation with stable tie-breakers (score desc → engine
    table index → candidate bytes), so untrained candidates keep table order and
    a trained one overtakes it.
  - `PersonalStore` trait + `MemStore` reference impl (`store.rs`):
    storage-agnostic (TASK-0204 binds it to statefsd), deterministic sorted
    iteration, bounded per-locale quota (≤4096) with deterministic
    least-valuable-first eviction; `forget` erases a candidate and every bigram
    that referenced it.
  - NDJSON interchange (`ndjson.rs`): `export_ndjson`/`import_ndjson` written
    once over the trait — a versioned header then one JSON line per record with
    hex-encoded candidate bytes (pure ASCII → exact length bound, no CJK
    escaping). A byte-identical round trip; import is fail-closed (bound the
    line before parsing, skip malformed/oversized with a capped error count,
    reject a bad-version header outright, enforce the quota via eviction).
  - Proof: `cargo test -p ime-ranker` 16/16 (overtake, in-context bigram,
    recency, determinism, fail-closed oversized candidate, eviction bound +
    determinism, NDJSON round-trip + reject matrix + quota); `just check` +
    `test-host` green. Next: TASK-0204 binds the store to statefsd + Settings UI.

### Fixed - 2026-07-24 (Shared-AS reap ordering — TASK-0304 Part 1)

- **A reaped thread no longer logs a spurious `TASK: destroy as failed InUse`.**
  `reap_child` used to unconditionally `destroy` the reaped task's address space;
  for a thread that shares its AS with a still-living parent (and parked worker
  threads), `destroy` correctly refused with `InUse` but the refusal was logged
  as an error. It now destroys the shared AS only when the reaped task was its
  **last** owner (a returned `InUse` is accepted silently — a co-owner is still
  alive, and the AS is reclaimed when that last owner is reaped). Investigation
  confirmed this was never a leak: `detach` releases the reaped thread's
  reference, and the AS is reference-counted by its owner set. Active teardown of
  *parked daemon* worker threads when their owning service exits stays deferred
  (TASK-0304 Part 2 — needs cross-hart quiesce; no shipping service needs it).
  Proof: `ci-os-smp1` green; the `InUse` line is gone; `SELFTEST: thread spawn
  ok` / `workpool bounded ok` still green.

### Added - 2026-07-24 (Process reaper — service-driven zombie reclaim — RFC-0081)

#### Repeated app launches no longer exhaust the kernel heap

- **execd is now the reaper-of-record.** Since RFC-0079 a closed-window app-host
  self-exits, but nothing reaped it: `execd` only waited on an explicit
  `OP_WAIT_PID`, and no client waits for a fire-and-forget window. The exited
  task stayed a Zombie, so its heap-backed page-table address space was never
  destroyed — a handful of launches filled the 8 MiB kernel heap and PANICked
  (`ALLOC-FAIL`, the heap had been bumped 2→8 MiB purely as a bridge).
- **`SYSCALL_WAIT_NOHANG` (52)** — a non-blocking sibling of `wait`: reaps one
  ready zombie child (`reap_child` → detach + destroy AS) or returns `0` instead
  of blocking. `nexus-abi::wait_nohang() -> Option<(Pid, i32)>`.
- **execd sweeps its exited children each serve-loop iteration** (before handling
  the request), so a new spawn first reclaims prior closures — the arena and heap
  never accumulate across launches. Exit codes are cached on the child record so
  an `OP_WAIT_PID` client still gets its status after the sweep reaped the child;
  crash reporting is factored into an idempotent `handle_child_exit` (runs once,
  no double-report).
- Proof: `ci-os-smp1` green (9/9); the boot log shows `execd: reaped pid=44
  code=0` firing exactly at the greeter launch (reclaim-before-spawn), no
  `ALLOC-FAIL` / `VMO-POOL exhausted`. The reap→free invariant is pinned by the
  existing target `address_space::tests`. The `8 MiB` heap stays as conservative
  desktop headroom (no longer a bridge).
- Refactor (module-size ratchet): execd's pure crash-field byte serializers
  moved to `execd/src/crash_fields.rs` (`os_lite.rs` back under baseline).
- Not in scope: terminating sibling **threads** that share an AS on process exit
  (the `destroy as failed InUse` seen only for the kernel workpool selftest) —
  needs race-free cross-hart teardown, seeded as TASK-0304.

### Added - 2026-07-23 (RO-only VMO right — RFC-0080 hardening)

#### The shared atlas is now write-protected by the kernel, not by convention

- **`CapabilityKind::VmoRo`** — a READ-ONLY alias of a VMO's physical pages,
  derived from a `Vmo` via the new `vmo_share_readonly` syscall (51). It is a
  *contained* addition: existing `Vmo` caps behave exactly as before, so there
  is zero audit surface on the write path. `sys_map` runs a `VmoRo` cap's
  requested page flags through `vmo_ro::force_readonly` (WRITE|EXECUTE are
  ALWAYS cleared, VALID|READ|USER always set) before installing the mapping, and
  `vmo_write` rejects `VmoRo` — a holder can never obtain a writable or
  executable view, even if it asks.
- **execd drops the writable cap.** After filling the shared glyph atlas, execd
  derives the RO alias and closes the writable one, keeping only the alias. It
  therefore grants RO-only clones to every app-host, and not even execd can
  corrupt the atlas after fill. Closes the RFC-0080 "compromised app-host
  runtime" corruption vector.
- The RO-forcing bit function lives in the pure, host-tested `vmo_ro` module
  (like `waitset`/`fence`/`image_allocs`/`ipc_eof`), kept out of the
  target-gated `mm`/`syscall` tree so its security invariant is unit-tested.
- Refactor (module-size ratchet): the kernel-managed user VMO arena
  (`VMO_POOL`/`VmoPool`) moved from `syscall/api/vmo.rs` (987 → 648 LOC) into a
  new `syscall/api/vmo_pool.rs`; behavior unchanged (pure code move).
- Proof: `neuron` host tests (`vmo_ro` truth table, 2/2, + 29 total green);
  `ci-os-smp1` atlas-RO chain (`execd: atlas vmo ready/granted` →
  `APPHOST: atlas mapped`, Latin+CJK render, no `VMO-POOL exhausted`).

### Added - 2026-07-23 (shared glyph-atlas RO VMO — RFC-0080 Phase 1)

#### Opening N app windows adds ~0 atlas bytes

- **The atlas is ONE shared read-only copy now.** execd creates + fills a single
  glyph-atlas VMO from the embedded blob at startup (`execd: atlas vmo ready`)
  and RO-clone-grants it into every app-host's fixed slot before resume;
  app-host `vmo_map_page`s it read-only at `0x3000_0000` and installs it as the
  text atlas base (`APPHOST: atlas mapped`). The physical pages are shared, so
  N open windows share ONE copy instead of `exec` copying ~4.25 MB per launch.
- **app-host no longer embeds the blob** (its ELF shrank 5.9 → 1.66 MB, −4.25 MB):
  its `nexus-text-baked` (and dsl-runtime's — layout only measures, never draws,
  so it needs no coverage) build with `embedded-atlas` OFF. windowd keeps its
  embed (single instance). Because scripts/build.sh builds each service
  separately, the feature split holds without unification.
- **Fail-visible, never fake**: a missing/failed atlas VMO makes text render
  blank (empty coverage), never garbage or a crash; markers record it.
- Proof: visible boot renders Latin + CJK from the shared VMO; a 5-launch
  open/close storm adds ~0 atlas bytes with zero `VMO-POOL exhausted`;
  `ci-os-smp1` green with the atlas markers. `execd`/`app-host` went
  `forbid`→`deny(unsafe_code)` for the one mapped-pointer install; the atlas
  VMO logic lives in `execd/src/atlas_vmo.rs`.
- Follow-up: a RO-only VMO right (so the MAP cap can't be mapped WRITE) — DONE,
  see the RFC-0080 hardening entry above. A kernel static-VMO zero-copy variant
  (no owner copy at all) remains deferred; the 224 MB arena / 8 MiB heap bridges
  are intentionally left as-is (desktop system, conservative headroom).

### Changed - 2026-07-23 (nexus-text-baked: runtime atlas base — RFC-0080 Phase 0)

#### Foundation for sharing the glyph atlas as ONE read-only VMO

- `nexus-text-baked` now resolves each face's coverage through a process-global
  **atlas base** (`AtomicPtr` + a compile-time per-face `(offset, len)` into ONE
  concatenated `font13 ++ font16` blob) instead of two `&'static` `include_bytes`
  slices. `set_atlas_base(ptr, len)` installs a mapped read-only VMO; without it
  the `embedded-atlas` feature (default ON) lazily backs the base with the
  linked blob, so windowd/host/tests stay byte-identical with zero setup.
- This is the library half of RFC-0080: it lets a consumer (app-host) drop the
  ~4.25 MB blob from its image and back the atlas with a shared VMO, killing the
  per-instance duplication that `exec` copies on every window launch (the
  pressure behind the 160→224 MB arena + 2→8 MiB heap bridges). The VMO
  provisioning (execd owns + RO-clone-grants; app-host maps) is Phase 1.
- Proof: a host golden installs the base at a heap copy and renders
  byte-identically to the embedded path; `ci-os-smp1` green (all consumers keep
  the embedded blob). Because scripts/build.sh builds each service with its own
  `cargo build -p …`, Phase 1 can flip app-host to the VMO without feature
  unification pulling the blob back in.

### Added - 2026-07-23 (kernel, IPC last-sender EOF — RFC-0079)

#### Closing a window now terminates the app process (arena reclaim fires)

- **The other half of the leak fix**: RFC-0075 8f reclaims a process image
  when a task EXITS, but a closed app WINDOW never exited its process — the
  app-host parked forever on its event-channel `recv` (windowd closes its
  SEND cap on window-close, but the endpoint stays alive). Each launch spawned
  a fresh ~14 MB app-host; none were ever reaped.
- **IPC last-sender EOF (opt-in)**: a new `IPC_SYS_EOF` recv flag makes a
  blocking `recv` return `PeerClosed` (errno EPIPE → `IpcError::Disconnected`)
  when the endpoint HAD a sender and its last SEND cap has closed, instead of
  blocking. Fail-safe by construction — EOF requires BOTH a monotonic
  per-endpoint `had_sender` latch AND a fresh all-tables scan proving zero
  live SEND caps (`endpoint_send_cap_count`, mirroring `vmo_overlap_count`).
  A recv WITHOUT the flag is never affected, so every server that blocks
  before its first client is safe. `cap_close` of the last SEND cap wakes the
  endpoint's recv-waiters so a blocked receiver returns promptly.
- **app-host self-exits on window close**: its event loop opts into EOF and
  exits on `Disconnected` (a process may always exit ITSELF — no cross-task
  kill, no policyd gate; the reaper #29 stays a separate design). The exit
  runs the RFC-0075 8f reclaim, closing the loop.
- **Two cap-leak fixes were required** for the last-sender scan to reach zero:
  execd's `grant_clone` now closes its COPIED grant clone after transferring
  it (`cap_transfer_to_slot` copies — execd was retaining a live SEND cap to
  every child's event channel, a per-launch leak), and app-host closes its own
  leftover SEND clone after attaching it to windowd.
- **Marker atomicity (infra)**: `selftest-client`'s `emit_line` wrote markers
  byte-by-byte via `debug_putc`, leaving a per-byte window that merged
  concurrent SMP markers (e.g. a `SELFTEST:` line spliced with
  `inputd: keymap set …`) and tripped the evidence assembler. It now emits the
  whole line in one `debug_write` (serialized under the kernel UART lock).
- **Refactors** (module ratchet): `ipc/endpoint.rs` (the `Endpoint` struct out
  of `ipc/mod.rs`) and `syscall/api/ipc_recv_v2.rs` (recv-v2 out of `ipc_msg`);
  the pure decision lives in the host-tested `ipc_eof.rs`.
- Proof: `ipc_eof::should_disconnect` host reject-matrix; `ci-os-smp1` green
  (every non-opted server recv still blocks); visible boot — each window close
  yields exactly one app exit (1:1) and an open/close storm keeps the arena
  bounded (zero `VMO-POOL exhausted`).

### Fixed - 2026-07-23 (kernel, process-image arena reclaim)

#### Process images return to the VMO arena on task exit (RFC-0075 8e)

- **Root cause of the arena exhaustion**: `exec` allocated every PT_LOAD
  segment, the user stack and the bootstrap meta/info pages from `VMO_POOL`
  but NOTHING ever freed them — the arena was bump-only for process images.
  Each launch consumed ~14 MB (a service ELF's RO segment alone is ~5.5 MB
  with the CJK atlases) permanently; the earlier 160→224 MB arena bump was a
  bridge over this leak.
- **The fix**: each task now records the arena ranges backing its image
  (`ImageAllocs`, a fixed-capacity per-task record — no kernel-heap churn);
  `exec` fills it, and `exit_current` returns it. A single teardown funnel
  (`exit_current_and_release`) covers `sys_exit` AND the trap handler's four
  fault-exit paths, so no exit can forget the memory. `free()` validates
  bounds + overlap (a wrong range is logged, never blindly freed); the
  exec_v2 failure path also returns its partial allocations instead of
  leaking them.
- **Honest scope**: this reclaims memory only when a task actually EXITS.
  Closing an app WINDOW today does not terminate the app process — it parks
  (the "open reaper", follow-up #29) — so the user's open/close storm still
  needs #29 (or IPC last-sender-EOF so app-host self-exits) to trigger this
  reclaim. This change is the mechanism that half needs; the 8 MiB kernel
  heap + 224 MB arena bridges stay until #29 lands.
- Refactor (module-size ratchet): the exec stack-mapping logic (identical in
  `sys_exec`/`exec_v2`) is now one `map_process_stack` helper, and the legacy
  guarded-stack allocator moved to `task/stack_pool.rs`.
- Proof: `ImageAllocs` host unit tests (record/drain/overflow) + `ci-os-smp1`
  green (real `e2e exec-elf` child exit runs the reclaim path; zero
  `IMAGE-RECLAIM incomplete`, zero pool corruption).

### Fixed - 2026-07-22 (evening, input-UX hardening II)

#### IME v2 follow-through: crash fix, typing resilience, caret, I-beam, remount locale

- **Kernel heap 2→8 MiB (crash fix)**: page tables are heap-backed and every
  app now maps a larger image (CJK atlases) — a live session PANICked
  (`ALLOC-FAIL`, heap full at ~20 address spaces) when the OSK launched as
  the 6th app. Dead apps also keep their address space until a parent WAITs
  (zombie reap = follow-up #29; a failing `destroy as failed err=InUse` on
  the reap path is recorded) — the grown heap is the bridge, the reaper is
  the fix.
- **Fast typing no longer loses input**: inputd aborted the WHOLE keyboard
  batch (`STATUS_OVERFLOW`) on any per-event error — one Ctrl chord,
  unmapped usage, or non-monotonic hidraw timestamp silently ate every
  other key of the batch (fast typing packs several keys per chunked
  drain). Per-event resilience now: an unproducible key skips ITS event,
  repeat arming is best-effort. New host test `keyboard_batch.rs`
  (rollover, chord-skip, timestamp-regress survival); 5/5-key burst proven
  live in greeter and chat composer.
- **Text caret (v1)**: the focused TextField paints a 2-px bar after its
  content on both render paths (plain + banded) — append-only caret model;
  blink needs a frame pulse and stays a recorded follow-up. Empty fields
  keep an anchor run so the caret shows before the first character.
- **I-beam cursor over editable fields**: new `OP_SURFACE_CURSOR_HINT=25`
  (app → windowd, semantic shape ids, fail-closed decode + tests) — the
  app owns hover semantics inside its surface and sends hints only on
  enter/leave; windowd arms the vendored theme's `text.svg` I-beam (new
  shape-cache slot 5, ring slots moved to 6+) for app windows AND the
  desktop surface (greeter/shell).
- **Mode/theme switches keep the language (the "tablet switch broke my
  language" report)**: profile/theme remounts rebuild the DslApp from the
  payload at the BAKED catalog — the last-applied region (locale/tz/keymap)
  is now remembered and re-applied after every remount. This also restores
  the OSK rows after a mode switch (the keymap axis survives, the
  `KeymapEvent` reload fires again); live-proven: control center stays
  German after desktop→tablet, OSK keeps full rows at the session composer.
- Composer latency note: each commit still re-emits the whole banded scene
  (~texts=125) — keys are never lost now, but fast bursts render with lag;
  the per-commit re-emit ceiling is the known WebRender-stage follow-up.

### Added - 2026-07-22 (morning, 8c/8d)

#### IME v2 Phases 8c+8d (RFC-0075): input UX hardening + CJK font foundation

- **TextFields finally PAINT their text** (root cause, not a patch): the
  store/insert side was always wired (compiler-synthesized `Change → Bind`,
  `write_binding`, re-emit) — but `collect_texts` only harvested
  `LayoutNode::Text`, so no TextField ever painted content OR placeholder.
  New `TextInput` arm paints the content (bullet-masked when `secure`) or
  the dimmed placeholder (~55 %); caret painting = recorded follow-up.
  The greeter password field is now `secure: true` (was about to echo
  plaintext the moment painting worked).
- **OSK dismiss + tablet-only (user decisions)**: an `X` key in the action
  row dismisses the OSK via the existing `window.control` path — windowd
  treats minimize on `WIN_LEVEL_OVERLAY` as a dismiss latch
  (`osk_dismissed`, cleared on the next focused=1 announce), and app-host
  re-announces focus when an already-focused field is tapped again so the
  next tap reopens it. `want_osk` is gated to
  `shell_profile_wire() != PROFILE_DESKTOP` (revert of the 8-phase
  every-profile choice — profile = OSK policy).
- **CJK glyphs are REAL now (8d)**: `nexus-text-baked` bakes multi-face
  A8 atlases — Inter for Latin + the PINNED Noto Sans CJK faces per script
  (JP kana/punctuation, KR compat jamo + the FULL hangul syllable block —
  typing composes arbitrary syllables, SC han). The WIDE tail is bounded
  by construction: fixed ranges + the han actually used (extracted from
  every app i18n catalog + the IME engines' output tables + OSK labels)
  + the secure-field bullet `•`; misses still render an honest `?`.
  Fonts arrive via `scripts/fetch-fonts.sh` (pinned commit + SHA256 —
  the noto-cjk repo is too large for a submodule); OTFs are build inputs
  only, never image payload.
- **Kernel memory layout followed the image** (~+8 MB atlases): init-lite
  RAM window 8M→24M, kernel page pool 0x8200_0000/24M, user VMO arena
  0x8380_0000 and grown 160→224 MB — the atlases ride in EVERY app-host
  instance and a logged-in session exhausted 160 MB (silent app-death
  failure mode). Follow-up recorded (now load-bearing): share ONE atlas
  via RO VMO instead of per-instance duplicates.
- **Settings offers 日本語/한국어/中文** language chips (natively labeled,
  readable now that the glyphs exist) → `ui.locale` ja-JP/ko-KR/zh-CN.
- **Boot-race mitigation (pulled forward)**: windowd parks composed
  intent replies until the app's event channel attaches
  (`pending_intent_replies`, flushed on attach) and the app-side
  content-rect + payload budgets are 8 s (the grown image lengthened
  early-boot drains); the deep cause (windowd lagging seconds at early
  boot) stays a recorded follow-up.
- **Launched-window locale gap CLOSED (found on the way)**: the attach
  burst is theme+profile+REGION, but `wait_for_boot_pushes` returns on
  profile — a NORMAL window left the region frame queued and the
  create/present ack-wait stashes were never applied, so launched apps
  (chat) painted their baked-default English. app-host now drains the
  queued region non-blocking after mount, before the first render.

### Added - 2026-07-22 (night, 8b)

#### IME v2 Phase 8b (RFC-0075): data-driven OSK layouts + region env axes

- **180 languages ≠ 180 `if` trees**: the OSK rows are DATA —
  `keymaps::osk_rows(LayoutId, row) → &[OskKey{label,key,action}]` is the
  layout SSOT (KR shows jamo labels over the 2-set Latin keys it
  dispatches; jp/zh share the us rows), served to the app as
  `svc.ime.rows(layout, row) → List<OskKey>` (app-host answers natively).
  The ime-ui renders four `List(...)` templates (the launcher-grid
  mechanism — a new KeyRow primitive was evaluated and REJECTED as
  accidental complexity); its per-layout view branches are gone.
- **`device.locale` / `device.keymap` env axes** (DEVICE_FIELDS rows 7/8,
  runtime-varying `FixtureEnv` String fields): string-equality arms for the
  RARE structural cases, re-selected on reemit like a size-class change.
  `OP_SURFACE_REGION` carries the keymap tag as an OPTIONAL trailing field
  (old frames decode with an empty tag); windowd holds a third watch
  subscription (`input.keymap`, second cloned push cap).
- **Globe = system-wide layout switch (user decision)**:
  `svc.ime.cycle(current)` (cycle order = platform data) → imed sets the
  engine AND persists `input.keymap` via a new settingsd route (init-wired
  slots 8/9/10, private reply inbox, mint→grant per request; cycle guard —
  the inputd relay of the same tag never re-writes). settingsd stays the
  SSOT: Settings picker, hardware keymap, engine and every OSK follow.
  `KeymapEvent::Changed(tag)` (region-push driven) reloads the rows.
- **Fix found on the way**: the create/present ack waits (`recv_ack`)
  DROPPED the attach-time region push for LAUNCHED window apps — the
  chat-app "English despite de-DE" gap. All three pre-loop drains now
  stash region pushes; the recreate path applies them.
- Splits: dsl-runtime `fixture_env.rs`.

### Added - 2026-07-22 (night)

#### IME v2 Phase 3 (RFC-0075, TASK-0150): candidate strip + CJK OSK, OS

- **imed hosts the engines**: `ImedCore` now drives `ime_core::Engine`
  (enum dispatch) — new semantics: COMPOSITION is focus-independent (the
  deterministic probes exercise the real engine without a field), DELIVERY
  stays focus-gated, and PASSWORD fields bypass the engine entirely (raw
  commits, no preedit/candidates/learning — fail-closed in the core).
  `CommitText` widened to the 64-B `TextRun` bound (CJK candidate commits).
- **Wire (additive)**: `OP_SET_LAYOUT=8` (inputd relays applied
  `input.keymap` changes on the main endpoint; the OSK globe sends it on
  the capability-gated osk endpoint) + the osk-endpoint reply now echoes
  the step's COMMIT to the injecting sender only (probe observability;
  ime-ui sends fire-and-forget and never gets an echo).
- **Strip data path**: imed pushes `OP_PREEDIT`/`OP_CANDIDATES` (bounded
  ≤ 8 × 32 B) → windowd relays to the ime-ui overlay as the new
  `OP_SURFACE_IME_STATE=24` (preedit / candidate-page kinds) — never to
  the focused app; app-host dispatches `ImeStripEvent::Preedit/Cands`.
- **ime-ui**: composition strip row (preedit + up to 8 tappable candidate
  chips → `svc.ime.select`), layout cycle de → us → jp → kr → zh on the
  globe key (`svc.ime.layout` retargets the engine; SetLayout clears the
  strip), KR rows show 2-set jamo labels (dispatching the Latin keys the
  engine maps), jp/zh ride the us rows (romaji/pinyin).
- **Proofs**: `SELFTEST: ime v2 cjk jp ok` (layout jp + `nn`+Enter echoes
  ん through the REAL service path) and `SELFTEST: ime v2 candidates ok`
  (pinyin `nihao` + space + select(0) commits 你好) green in `ci-os-smp1`;
  interactive: chat-composer focus → OSK → globe to jp → romaji preedit in
  the strip → candidate tap → `apphost: text commit applied` + strip clear.
- **ja/ko/zh catalogs for every `@t()` app** (user request): chat,
  desktop-shell, greeter, ime-ui, settings, stash — full key parity with
  de/en; `ui.locale` `ja-JP`/`ko-KR`/`zh-CN` selects them by primary subtag.
- **Known gap (recorded)**: the UI font has NO CJK glyph coverage — kana/
  hangul/han render as `?`. The byte path is proven (probes + markers);
  glyph coverage is a font task (same class as the `⌫`/`🌐` gaps).
- OSK shows in EVERY shell profile now (profile = layout, not keyboard
  presence; HID-presence-based hiding is a recorded follow-up); band 312 px.

### Added - 2026-07-22 (later)

#### Full de/en catalogs for every DSL app (RFC-0077 follow-through)

- Every `@t()`-using app now ships BOTH `i18n/en.json` (the baked default)
  and `i18n/de.json` with full key parity: **stash**'s baked default was
  authored in German — it moved verbatim to `de.json` and `en.json` is now
  real English (sidebar labels are catalog keys; the on-disk folder names
  `/Bilder` … are paths, not labels, and stay); **chat** got its German
  catalog and consistent English fixtures. greeter, desktop-shell,
  settings, ime-ui were already complete. `calculator` uses no `@t()`
  (digits/operators) and `window-kit` is a library whose `win.*` keys
  resolve in the consuming app's catalogs — neither needs own files.


#### IME v2 CJK engines, host (TASK-0149 Done)

- **`ImeEngine` trait + `Engine` enum-dispatch** in `userspace/ime-core`
  (no_std, alloc-free): one deterministic composition contract for Latin
  (the Phase-0 composer, adapted), **JP** (romaji→kana longest-match with
  っ sokuon + ん rules and a const kana→kanji lexicon; trailing lone `n`
  resolves to ん on the final commit; the kana reading is always the last
  candidate), **KR** (2-set dubeolsik: Latin→jamo, Unicode syllable
  algebra, compound medials/finals, jong-steal, jamo-splitting backspace)
  and **ZH** (pinyin exact-buffer lookup with paging). All outputs bounded
  (preedit ≤ 64 B, candidates ≤ 8 × 32 B/page); `EngineId::for_layout`
  follows `input.keymap` (unknown → Latin, fail-open).
- **Bounded user-dict API** (`UserDict<N>`, default 1024/lang):
  `train`/`lookup`/`forget` with frequency ranking, insertion-order
  tie-breaks and lowest-freq-oldest-first eviction — deterministic;
  storage + adaptive ranking land with TASK-0203/0204.
- **Proofs**: 12 host goldens (`tests/cjk_contract.rs`) — にほんご→日本語,
  きって/かんじ/ん edges, 한 + backspace split + jong steal + 닭/와
  compounds, 你好 + 10-candidate paging, user-dict determinism, one-session
  engine swap behind the trait, 10k-key fixed-seed no-panic soak per engine.

### Added - 2026-07-22

#### IME v2 Phase 2 (RFC-0075, TASK-0147 Done): on-screen keyboard

- **Capability-gated OSK injection**: imed serves a second, DEDICATED
  `imed-osk` endpoint via a kernel waitset (main + osk multiplexed) —
  possession of the route cap IS the injection authorization (app processes
  carry no sender identity on server endpoints). init mints the endpoint
  (RECV pinned to imed slot 5), execd provisions the SEND only to bundles
  holding the new `nexus.permission.IME`, and the new `ime` bundle TYPE is
  the pack-time privilege ceiling (nxb-pack) — deny-by-default with zero
  runtime identity checks. `source=osk` on the main endpoint stays DENIED;
  mis-tagged `source=hw` frames on the osk endpoint are DENIED.
- **ime-ui overlay app** (`userspace/apps/ime-ui`): the OSK as a DSL app —
  `Window { style: plain, level: overlay }`, de/us layouts (on-keyboard
  globe toggle; keymap-driven layout + shift = recorded follow-ups), taps
  dispatch through the new `svc.ime.key/action` DSL surface (route slot 18,
  fire-and-forget). Not user-launchable (launcher type allowlist).
- **Overlay window band**: new `WindowRole::Overlay` z-band (above all
  floating windows), chromeless, docked to the bottom display edge
  (`OSK_BAND_H` = 264, WM-owned geometry), shown WITHOUT stealing window
  focus (`WindowStack::show_unfocused`). windowd shows/hides the band on
  text focus in touch profiles and lazily launches `ime-ui` on first use —
  pure compositing + lifecycle request, no OSK drawing in windowd.
- **Kernel**: `DEFAULT_CAP_SLOTS` 128 → 256 (recorded urgent follow-up —
  init's table ran AT the ceiling; late clones NoSpace-failed).
- **Proofs**: `init: imed osk recv ok` + `execd/selftest route->imed-osk
  ok`, `SELFTEST: ime v2 osk ok` (positive accept + mis-tag deny) in
  `ci-os-smp1`; interactive OSK typing in a visible boot.
- Structure-gate splits: windowd `runtime/intent.rs` + `window_state.rs`;
  app-host `effect_ime.rs`; init `route_provision` osk legs +
  `endpoints::clone_osk_pair/close_wired_eps`.

### Fixed - 2026-07-22

#### i18n v2 follow-up: two container regressions (RFC-0077)

- **Greeter/shell opened as a floating window** (session start broken): the
  pre-mount window-intent reader parsed the raw payload — for apps with
  locale packs that is now an NXLC container, not a program, so the intent
  tags silently fell back to defaults. All pre-mount `ProgramReader` uses now
  go through `probe/locale.rs::payload_nxir` (container-aware).
- **Fresh mounts ignored the configured locale/tz** (Settings opened English
  despite `ui.locale=de-DE`): the attach-time `OP_SURFACE_REGION` push was
  drained and DROPPED by the pre-mount waits (`wait_for_boot_pushes`,
  `request_content_rect`) — and windowd re-pushes only on change. The drains
  now STASH the region push (`boot::RegionPush`) and app-host applies it
  right after mount, so the FIRST frame renders in the configured language.

### Added - 2026-07-21 (late night)

#### i18n v2 (RFC-0077, TASK-0240/0241 Done): runtime language switch

- **Locale packs**: bundle build compiles every `i18n/<tag>.json` into an
  index-aligned `NXL1` pack (key order = NXIR `i18nKeys`; absent keys fall
  back to the baked default text) and ships apps as an `NXLC` payload
  container (`nexus_dsl_core::compile_project_bundle`, new `locale_pack`
  module; pack-less apps keep the raw `.nxir` payload). Deterministic bytes;
  fail-closed bounded parsing on both sides (`test_reject_*` truncation +
  mutation matrices in `tests/dsl_goldens/tests/i18n_packs.rs`).
- **Runtime swap**: app-host splits the container at mount (`probe/locale.rs`),
  resolves `@t()` through `CatalogOverBaked` (active pack catalog → baked
  default) at every dispatch site, and applies the `OP_SURFACE_REGION`
  locale tag (exact tag, then primary subtag `de-DE`→`de`): swap +
  `view.reemit()` + relayout + bounded `apphost: locale <tag> applied`.
- **windowd** subscribes `ui.locale` as a second watch on its one push
  channel (`cap_clone` the SEND half before the first `OP_WATCH` cap-move —
  each moved cap = one subscriber slot; no wire/table change).
- **Settings → Allgemeine Verwaltung**: language picker (Deutsch/English →
  `ui.locale`); full German catalogs for settings, greeter and desktop-shell
  (gaps in the existing `de.json` files filled).
- **Proofs**: `SELFTEST: i18n switch ok` (ui.locale flip round-trip through
  the watch spine, end state = shipped default `de-DE`) in the boot gate;
  live re-render via `apphost: locale <tag> applied` in a visible boot.
- Structure-gate splits: app-host `probe/env.rs` (theme tokens + device env)
  + `probe/locale.rs`; dsl-core `locale_pack.rs`.

### Added - 2026-07-21 (night)

#### Wall-clock v1 (RFC-0076, TASK-0297 Done): live clock end-to-end

- **timed reads the goldfish RTC itself** (documented deviation: no rtcd
  service — a 2-register read-only device vs scarce init cap-table headroom);
  `rtc-goldfish` driver lib (`source/drivers/rtc/goldfish-rtc`, dtb-verified
  window 0x101000), policy-gated `device.mmio.rtc` grant, anchor =
  RTC epoch + monotonic delta; `OP_GET_WALLTIME=4` serves UTC,
  `STATUS_UNAVAILABLE` while unanchored — never fake time.
- **tz-lite** (`userspace/tz-lite`): 9-zone curated table (= `time.zone`
  validator SSOT, settingsd pin test), EU/US/AU DST rules, Hinnant civil
  conversion, 12/24h formatting — 5 host goldens incl. DST boundaries.
- **Region fan-out pulled forward from RFC-0077**: `OP_SURFACE_REGION=23`;
  windowd watches settingsd (`time.`) on its own init-provisioned channel
  and pushes tz/hour-format at attach + on change.
- **Live clock**: app-host minute tick (`svc.time` SDK route slot 17,
  `nexus.permission.TIME`) dispatches `ClockEvent::Tick(time, date)`;
  greeter + shell bind `$state.clock/date` (static demo strings removed);
  Settings General: timezone + 24h/12h chip pickers.
- **Proofs**: `timed: walltime anchored`, `SELFTEST: walltime rtc ok`,
  `SELFTEST: clock tz ok` deterministic in `ci-os-smp1`; **live**
  `apphost: clock tick applied` (visible boot — greeter clock state changed).
- **Cap-table cascade fixed**: windowd→abilitymgr and abilitymgr→execd
  routes were still `cap_clone`-based and NoSpace-failed after the new
  pre-mints (silently killing the greeter launch); both converted to direct
  transfers. Kernel `DEFAULT_CAP_SLOTS` raise = urgent recorded follow-up.

### Added - 2026-07-21 (evening)

#### Settings spine (RFC-0078, TASK-0298): General-management keys + OP_WATCH push propagation

- **5 new registry keys** (validated, persisted, non-secret charter pinned):
  `region.country` (DE), `input.keymap` (de — DE QWERTZ ships), `time.zone`
  (Europe/Berlin, curated zone list = future tz-lite SSOT), `time.format`
  (24h), `ime.personalization` (on).
- **`OP_WATCH`/`OP_EVENT`**: bounded change propagation — the watch request
  cap-moves the subscriber's push channel; ≤8 subscribers, drop-oldest +
  resync flag, dead-subscriber reclaim (host-tested `WatchTable`).
- **inputd consumer**: watches `input.` on an init-provisioned fixed-slot
  channel (pre-minted — cap-table ceiling — and closed after wiring) and
  swaps the live keymap on push (`inputd: keymap set <layout>`).
- **Settings app**: General management is real — Country/Region and
  Keyboard-layout chip pickers write through `svc.settings`.
- **Proofs**: `SELFTEST: settings watch ok` (subscribe → flip `input.keymap`
  us→de → both pushes observed; end state = shipped default) deterministic in
  `ci-os-smp1`. `@mint-pair` allowlist extended to the selftest harness.
  Trap fixed en route: a yield-spin settle suppressed the kernel
  `KSELFTEST: runtime timer budget ok` proof — waits are deadline-blocked
  recvs now.

### Added - 2026-07-21 (later)

#### IME v2 Phase 1 (RFC-0075, TASK-0147 Part 1): imed service real — typing lands in apps

- **imed is a real bootstrapped service**: `ImedCore` (focus gate + ime-core
  composition + push planning, host-tested) + os-lite serve loop with kernel
  `sender_service_id` identity gates (OP_KEY only from inputd, OP_SET_FOCUS
  only from windowd; rejects answer non-blocking, OK pushes stay silent).
  Boot: `init: start/up imed`, `imed: ready` in the deterministic ladder.
- **Init topology**: `ServiceId::Imed = 26`, pre-minted server pair, cpu0
  affinity (interactive chain), routes inputd→imed / windowd→imed /
  imed→windowd / selftest→imed. **Cap-table lesson:** init's 128-slot cap
  table is at its ceiling by late wiring — the routes use direct
  `cap_transfer` (target-side allocation); late `cap_clone`s NoSpace-fail
  (recorded follow-up in TASK-0147).
- **inputd** forwards every resolved key (Text/Dead/Action) to imed
  fire-and-forget per batch (`forward_keys_to_imed`, fixed frames, hot
  pointer path untouched); imed is the focus gate.
- **windowd** routes text as pure compositor plumbing
  (`compositor/runtime/text_input.rs`): `OP_SURFACE_TEXT_FOCUS` from apps is
  identity-resolved (owner sid; desktop surface included) and relayed to
  imed; imed's `'I','E'` pushes (magic-discriminated on the server endpoint)
  are translated to `OP_SURFACE_TEXT` on the focused surface's event channel.
- **app-host**: tap-to-focus announces widget focus transitions upward
  (`apphost: text focus set/cleared`); `OP_SURFACE_TEXT` commits/actions
  insert into the focused DSL field (imed wire `OP_ACTION=7` added for
  Enter/Backspace pass-through).
- **Legacy `source/services/ime` deleted** (TRACK-AUTHORITY-NAMING closure);
  dead selftest dep removed.
- **Proofs**: `SELFTEST: imed reject foreign ok` (foreign-identity OP_KEY
  DENIED — deterministic every boot); `just ci-os-smp1` green end-to-end;
  positive chain PROVEN LIVE (QMP tap + key → `apphost: text focus set` →
  `apphost: text commit applied`, one-shot count-only marker).
- **`OP_SURFACE_TEXT_FOCUS` carries the app's own `surface_id`**: windowd's
  server endpoint has no per-sender identity for app processes
  (`sender_sid == 0`) — identity-derived sender resolution was replaced by
  surface claims (focus-misdirection-only blast radius; recorded follow-up
  shared with `OP_SURFACE_CONTROL`).
- **Regression fixed (was: "320x240 desktop / splash hang")**: the two imed
  endpoint mints pushed init's 128-slot cap table to its ceiling, breaking
  runtime `@mint-pair` for app event channels — init now closes its imed
  pair caps after wiring (mint→grant→close). Plus `inputd = ["ipc.core"]`
  (`!route-deny: inputd → imed`) and key-forward failure instrumentation.
- Side fix: hidrawd dead `WireMeta` count fields (warning-gate break from the
  2026-07-20 input-storm commit) removed.

### Added - 2026-07-21

#### IME v2 Phase 0 (RFC-0075, TASK-0146): host composition core + focused-field model + wire codecs

- **RFC-0075 seeded** — the IME v2 contract: two-level text-focus model,
  imed wire protocol, composed-text delivery, typed-text security invariants
  (supersedes the RFC-0058 stub contract for everything beyond TASK-0059).
- **`userspace/ime-core` (new):** no_std/alloc-free dead-key/compose state
  machine (DE `´` `` ` `` `^`, const compose tables, bounded preedit,
  deterministic `ImeOutcome`); 12 contract tests incl. fallback (`´`+`x` →
  `´x`), cancel (Escape/Backspace), flush-and-pass (Enter).
- **`userspace/keymaps`:** DE dead keys are now marked `KeyOutput::Dead(char)`
  (EQUAL `´`/`` ` ``, GRAVE `^`); only the composer interprets them — US and
  the merged jp/kr/zh tables are unchanged.
- **Wire codecs (golden bytes + reject matrices):**
  `nexus-wire/src/imed.rs` (MAGIC `'I','E'`: SET_FOCUS/KEY/COMMIT/PREEDIT/
  CANDIDATES/CANDIDATE_SELECT, bounded candidate-list packing) and
  `nexus-display-proto/src/surface_text.rs` (new module: `OP_SURFACE_TEXT=21`,
  `OP_SURFACE_TEXT_FOCUS=22` with caret-anchor rect; op 23 reserved for
  RFC-0077 region push).
- **DSL focused-field model (`nexus-dsl-runtime/src/focus.rs`):**
  tap-to-focus on Change-bound fields, focused `insert_text`/`backspace_text`
  (bounded 256 chars), focus survives re-emits by binding identity;
  `TextField { secure: true }` renders bullets (the real value never enters
  the scene), reports password in the focus snapshot.
- Fixed a latent test-compile break in `nexus-gfx`
  (`command/buffer_wire_tests.rs` used `super::buffer` from a nested module —
  landed broken in the 2026-07-20 content-epoch commit).
- No OS/QEMU behavior change yet — typing lands in apps with TASK-0147
  (`imed` service wiring); no markers added in this slice.

### Changed - 2026-07-20

#### Kernel: earliest-deadline timer arming + affinity-respecting steal park (ADR-0052)

- **`arm_wakeup` (EDT coalescing):** every timer-arming path (timer caps, timed
  IPC recv/send, waitset, fence) now keeps the EARLIEST pending deadline armed
  per hart instead of last-writer-wins on the single mtimecmp register; the
  timer-IRQ re-arm folds in blocked-task IPC/waitset/fence deadlines instead
  of clobbering them to the 10 ms fallback tick. Fixes windowd's 120 Hz pacer
  slipping to the 100 Hz tick under SMP=4 (measured: drag-time `slip=` <1 ms
  bucket 0-3 → 8-14 ticks/s). Self-heal: an elapsed shadow deadline never
  suppresses a new arm (S-mode timer traps don't clear the shadow).
- **Steal park respects affinity homes:** an affinity-rejected stolen task is
  parked on its HOME CPU's queue, not cpu0's — `schedule_next` is
  affinity-blind, so the old cpu0 park ran background work on the pinned
  display hart.
- New deterministic KSELFTESTs: `edt arm ok`, `steal park ok`
  (`selftest/smp_sched.rs`, split out of `selftest/mod.rs` with the existing
  steal probes).

#### gpud: double-buffered GL scanout (tear-free SMP=4 presents)

- Every virgl buildup present renders into a BACK render target
  (`GL_SCANOUT_RES_B`) and flips via `SET_SCANOUT` + `RESOURCE_FLUSH` as the
  batch tail — the host GTK draw (async under MTTCG) can only ever sample
  complete frames. This removes the mouse/drag flicker that appeared with
  SMP=4: previously each present cleared + rebuilt the LIVE scanout texture
  over a ~21 ms window the host could sample mid-composite. Copy-fallback via
  `SCANOUT_FLIP = false` (atomic fullscreen `RESOURCE_COPY_REGION`). One-shot
  honest marker `gpud: gl flip on`; `scanout_sample` reads the front RT.

#### windowd/gpud: per-layer content epoch — window drags stop re-uploading the atlas

- `Layer`/`Command::CompositeLayer` gain `content_epoch` (wire: 18→19 words;
  the serializer's bounds check also fixed — it reserved 17 words for an
  18-word payload). windowd bumps ONE global atlas epoch at every atlas write
  choke point and stamps it into each emitted layer; gpud re-uploads the GL
  atlas texture only when the layer set's epoch changed (invalidated on an
  abandoned present batch). Drags/transforms re-emit the scene every frame but
  never write content — their per-layer `TRANSFER_TO_HOST` train collapses,
  and with the SUBMIT_3D coalescer the present drops from ~15 to ~4 ring
  entries (measured: drag enq 21ms → 11-13ms, entries/present 15 → 4).

#### windowd/gpud: SMP-flicker triage diagnostics

- `windowd: loop hz=` gains `nack=`/`fullrq=` counters and a pacer-slip
  histogram (`slip=a/b/c/d`: <1/1-3/3-8/≥8 ms, decoded from `OP_TIMER_FIRED`
  deadline+now); `gpud: present us` gains `win_ms=` (window wall-clock → real
  present rate).

#### nexus-wire: declarative service wire codec + nexus-abi identity split (ADR-0051, TASK-0296)

- **New crate `source/libs/nexus-wire`** (no_std, `forbid(unsafe_code)`, zero
  deps): SSOT for the nine service↔service wire protocols (execd, updated,
  routing, bundlemgrd, sessiond, settingsd, bundleimg, policy, policyd).
  Frames are **declared** via the `frames!` DSL over a small codec core
  (`Writer`/`Reader`, the magic/version/op guard, `op|0x80` reply convention
  and length-prefix bounds written once) instead of 66 hand-coded
  encode/decode functions. Wire bytes unchanged — all golden-byte tests moved
  verbatim and pass unmodified; every protocol gained a deterministic
  truncation/mutation reject matrix (`codec::testing::assert_reject_matrix`).
- **nexus-abi shrinks to its charter** (kernel↔userspace ABI): the wire half
  moved out; `nexus_abi::<svc>` paths keep resolving via transitional
  re-exports (zero churn across the ~51 dependent crates). The 4103-LOC
  `lib.rs` monolith is dissolved: syscall wrappers split into
  `src/syscall/{mod,ipc,types,task,time,caps,memory,debug}.rs` (root paths
  preserved via re-exports), root `lib.rs` is now 183 lines, and the
  grandfathered structure-gate entry is deleted from `config/loc-baseline.txt`.
- `abi_filter::MAX_PROFILE_BYTES` is now defined at its wire bound
  (`nexus_wire::policyd`) and re-sourced by `abi_filter` (single definition,
  clean dependency direction).

### Changed - 2026-07-17

#### Repository hygiene track — structure, docs, gates, zero warnings

- **Agent config SSOT**: `CLAUDE.md` (new) + slim `AGENTS.md` pointer replace the
  six drifted rule sets (`.cursorrules`, `.clinerules`, `.cursor/`, `cline/`,
  `.deepseek/`, `agents.md` — all deleted); `.claude/skills/` gains
  `boot-proof` and `verify` workflows.
- **Docs restructure**: single architecture index (`docs/architecture/README.md`,
  old `docs/ARCHITECTURE.md` merged+deleted); `graphics/` + `inference/`
  subdirs; new `docs/README.md` master index; ADR index + template
  (ADR-0019 documented as retired); RFC-0033 number collision resolved —
  DSoftBus mux RFC renumbered to **RFC-0060**; 871-line `testing/index.md`
  split into seven focused docs; run-log/hypothesis-grid reference now at
  `docs/testing/run-logs.md`; UI doc duplicates merged; `resources/README.md`.
- **Build tooling**: `scripts/fmt-clippy-deny.sh` delegates to just recipes
  (no more divergent flags); `config/os-services.txt` = SSOT of the 17-crate
  OS slice (dep-gate/diag-os/make); new `just check`, `lint-kernel`,
  `deadcode`, `logs-gc`, `check-markers`, `test-os2vm`; `test-all` redesigned;
  `visible-bootstrap` profile removed (headless GPU coverage stays in
  `ci-os-display-gpu-pci`).
- **Test infra**: chain-marker contract SSOT `tools/nx/chains/markers.txt`
  (sim tests + real uart reconciliation via `scripts/check-chain-markers.sh`,
  wired into proof profiles); stale `ui_v3a_host`/`ui_v3b_host` and
  `chain_dsl_mount` removed (tested deleted legacy APIs); os2vm runs land in
  `build/logs/os2vm--<ts>/`; selftest arch-gate green again (dispatch split,
  51 markers back-filled into the proof manifest).
- **Zero warnings**: `just diag-host` / `diag-os` / `diag-kernel` all clean
  (legacy dead code deleted, contract surfaces kept with reasoned allows);
  workspace-wide rustfmt applied (245 files).
- **CI + community**: `ci.yml` rewritten as thin just-recipe wrappers
  (`build.yml`/`ci-kernel.yml` deleted); new `CONTRIBUTING.md`,
  `CODE_OF_CONDUCT.md`, `SECURITY.md`, `docs/dev/git-workflow.md`;
  CODEOWNERS fallback owner; README current-state refresh.
- **Repo state**: nested `.claude/worktrees/` removed (drafts archived on
  branch `worktree-dsl-0075-frontend-ir-cli`); `neuron-boot.map` untracked;
  committed scratch/junk deleted; `build/logs/` retention via `just logs-gc`.
- Follow-ups tracked in `tasks/TRACK-REPO-HYGIENE-FOLLOWUPS.md`.

### Changed - 2026-06-12

#### TASK-0064 (UI v6a): Rescoped — Window Management v1 (Chat-Window + Drag)

- **Scope change**: TASK-0064 von abstraktem WM-Layer (z-order/focus/states + transitions)
  auf konkretes Chat-Window rescoped. Der Chat wird das erste echte Window.
- **RFC-0064**: Design seed contract created. Chat-Window mit Title-Bar, Drag, X-Close,
  Z-Order. Chat-Button links neben Hamburger-Menu.
- **Deferred**: Scene Transitions (Crossfade/Slide) → TASK-0064B.
  Multi-Window, Resize, IPC → zukünftige Tasks.
- **Touched**: TASK-0064 updated, RFC-0064 created, .cursor/ state files updated.

#### TASK-0063 (UI v5b): Scene graph GPU pipeline + virtual list + theme tokens + virgl — Done

- **Scene graph as rendering authority**: `generate_commands_into()` translates
  all `RenderPrimitive` variants into GPU CommandBuffer commands. `flush_pending_damage`
  now drives rendering exclusively from the scene graph dirty set — no CPU compositing.
- **CPU compositor removed**: Deleted `backdrop.rs`, `scene.rs`, `shadow.rs`,
  `surface.rs`, `source.rs` from `windowd/src/compositor/`. All rendering is GPU-only.
- **Scene graph extensions**: `MAX_NODES` raised 256→2048. Added `batch_insert`,
  `recycle_node`, `set_text_content`, `set_rect`, `free_slots` for virtual list support.
  `Group` nodes with `BoxShadow` now emit blur+fill shadow commands.
- **Virgl feature gate** (`gpud`): New `virgl` Cargo feature with runtime capability
  detection via `VIRTIO_GPU_F_VIRGL` feature bit. Emits `gpud: virgl ready` or
  `gpud: cpu fallback`. Separable gaussian blur (`blur_backdrop_separable_vmo`)
  serves as reference for future GPU shader dispatch.
- **Virtual list widget** (`nexus-virtual-list`): `VirtualList<P: ItemProvider>` with
  overscan, recycling pool, scroll anchor, mixed-height measurement cache.
  `ItemProvider` trait for lazy-loading page providers.
- **Theme tokens**: `ThemeRegistry` with dependent notification and 2PC-ready
  switching (`prepare_switch`/`commit_switch`/`abort_switch`).
- **Dual-panel blur**: Chat panel with `BackdropFilter` + `Group` shadow mounted
  in `SystemUiShell` alongside the proof panel. Shared backdrop cache in one CB.
- **Host tests** (`tests/ui_v5b_host/`): 19 tests covering scene graph wiring,
  virtual list (1000 items, mixed heights, scrolling, anchor stability),
  lazy-loading provider, chat mockup, and theme token resolution.

### Changed - 2026-06-02

#### TASK-0062 Phase 6: GPU-only display architecture — windowd sole owner

- **Architecture**: Removed fbdevd/ramfb from OS graph. windowd is sole display owner,
  gpud is pure GPU driver. Follows the common mobile-graphics pattern: one compositor,
  one GPU driver, zero-copy VMO handoff via `OP_SET_FRAMEBUFFER_VMO`. No fbdevd,
  no ramfb, no handoff from another service.

- **gpud**: `service_main_loop` now only probes device and becomes IPC-ready.
  No startup `create_resource`/`set_scanout`/splash. `OP_SET_FRAMEBUFFER_VMO`
  now emits `gpud: scanout ok` / `gpud: cursor on` / `gpud: display ready` on
  successful scanout. Splash module (`splash.rs`) deleted.

- **windowd**: Always creates own framebuffer VMO (`vmo_create`). Removed
  `OP_SEND_COMPOSED_FRAME_VMO` handler (fbdevd VMO handoff path). Removed
  `KernelClient` import from compositor main loop.

- **init-lite**: `fbdevd` removed from `build.rs` default_candidates.

- **selftest observer**: Routes to `windowd` instead of `fbdevd` for display
  evidence (`route_with_retry("windowd")`).

- **Markers**: `qemu-test.sh` expected sequence updated for GPU-only path.
  `bringup.toml` fbdevd entries removed. `ui.toml` architecture comment
  and marker names updated.

- **Tests**: 16 new spec-validation tests in `gpud/tests/protocol_tests.rs`
  covering format constants, command types, response types, MMIO offsets,
  and wire-format struct sizes.

- **Cleanup**: Unused imports removed from gpud and windowd. Deleted
  `source/drivers/gpud/src/splash.rs`.

### Fixed - 2026-06-01

#### nexus-init OS build regression (RFC-0061 incomplete refactoring)
- **`source/init/nexus-init/Cargo.toml`**: Added `[[bin]] required-features = ["std-server"]` to prevent RISC-V compilation of host-only binary.
- **`source/init/nexus-init/src/lib.rs`**: Added missing `extern crate alloc;` for `no_std` OS builds.
- **`source/init/nexus-init/src/os_payload.rs`**: Added `pub(crate) use` re-exports (`debug_write_*`, `fatal_err`, `ServiceNameGuard`, `RouteTable`, etc.) for items moved to `bootstrap/` during RFC-0061 refactoring. Made private constants and type aliases `pub(crate)`.
- **`source/init/nexus-init/src/bootstrap/helpers.rs`**: Added `pub(crate)` visibility to functions used by sibling modules. Added missing imports (`LineBuilder`, `log_topics`, `extern` symbols). Made `ServiceNameGuard` struct and fields `pub(crate)`.

#### Compiler warnings
- **gpud/backend.rs**: Prefixed unused closure params with `_`, added `#[allow(dead_code)]` on `ResourceRecord` and `CURSOR_QUEUE_INDEX`.
- **windowd/compositor/backdrop.rs**: Removed unused imports.

#### Proof-manifest
- **markers/ui.toml**: Changed `fbdevd: ready` from `phase=end emit_when={profile=visible-bootstrap}` to `phase=bringup` (fbdevd now starts early per RFC-0059 Phase B).

### Changed - 2026-05-31

#### RFC-0059 Phase 3–6: Production-Grade Display Pipeline

- **gpud**: Display resource upgraded from 64×64 proof to 1280×800 (`DISPLAY_WIDTH`/`DISPLAY_HEIGHT`).
  `virtio-gpu-device` promoted to primary QEMU display (before `ramfb`). New markers:
  `gpud: scanout 1280x800 bgra8888`, `gpud: display ready (w=1280, h=800)`.
- **gpud**: New IPC op `OP_SET_FRAMEBUFFER_VMO` (3) — windowd sends framebuffer VMO for
  zero-copy GPU scanout. `VirtioGpuBackend::attach_external_framebuffer()` attaches external
  VMO as virtio-gpu resource backing, sets as primary scanout.
- **fbdevd**: Boot splash optimized from 800 per-row `vmo_write` calls to single bulk write.
  fbdevd promoted to Priority-0 (3rd service spawned) for <200ms splash visibility.
- **windowd**: Defensive init with wallpaper fallback (solid dark-blue 160×100 when JPEG
  unavailable). New diagnostic markers: `windowd: runtime init start/ok`,
  `windowd: wallpaper loaded (jpeg)`, `windowd: wallpaper fallback solid`.
- **windowd**: `try_handoff_framebuffer_to_gpud()` sends framebuffer VMO to gpud on registration.
  Falls back silently to CPU ramfb path when gpud unreachable.
- **fbdevd**: `register_framebuffer_with_windowd()` exponential backoff (10ms→500ms) with
  diagnostic marker on 3rd retry.

### Changed - 2026-05-22

#### TASK-0059: Compositor module refactoring

- **Refactored**: `source/services/windowd/src/os_lite.rs` (4860 line monolith) split into
  `source/services/windowd/src/compositor/` — 18 focused files with clear ownership boundaries.
  No functional change. All 9 host tests pass. `lib.rs` public API unchanged.
- **Module structure**: `runtime.rs`, `surface.rs`, `backdrop.rs`, `filter.rs`, `shadow.rs`,
  `scene.rs`, `types.rs`, `cache.rs`, `primitives.rs`, `sdf.rs`, `tile_map.rs`, `damage.rs`,
  `blur.rs`, `source.rs`, `path_cache.rs`, `cursor.rs`, `font.rs`, `tests.rs`.
- **Renamed**: `os_lite` → `compositor` throughout (`lib.rs`, module declarations, imports).

### Fixed - 2026-05-21

#### TASK-0059: ShadowCache heap exhaustion on bump allocator

- **Crash fix**: Removed `to_vec()` heap allocation from `compute_shadow_row` hot path.
  Per-row shadow caching with `Vec<u8>` exhausted the 512KB bump allocator (~3500 bytes/row
  × 316 shadow rows = ~1.1MB). Only visible with real display (QEMU `DISPLAY_BACKEND=none`
  skipped the rendering path entirely).
- **Removed**: `ShadowCache` field, import, and all cache get/insert logic from
  `windowd/src/os_lite.rs`. Shadow compositing now executes inline with zero heap allocations
  using pre-allocated `shadow_scratch` + `blur_row_buf`.
- **Added**: `ShadowArena` (64KB pre-allocated buffer pool) in `nexus-effects` for
  production-grade per-box shadow caching (follow-up optimization).
- **Tests**: 8 new tests — `ShadowArena` alloc/reset/overflow/get, alloc-fail prevention
  budget checks, deterministic reset behavior.

### Added - 2026-05-18

#### TASK-0059: UI v3b clip/scroll/effects + IME stub + filter-box proof element

- **Layout engine clip+scroll**: `clip_rect` and `scroll_offset` fields on `LayoutBox`; `Overflow::Hidden` containers propagate scissor rects to children; `compute_scroll_damage()` (bounded, allocation-free) and `LayoutResult::reposition_scroll()` (place-only, no remeasure)
- **TextInputNode**: new `LayoutNode::TextInput` variant with content, cursor_pos, placeholder, and max_length; measures like TextNode
- **Filter-box proof element**: `filter_words()` pure function on 15-word static list; filter-box layout tree (TextInput + `Overflow::Hidden` scrollable word list) integrated into windowd proof panel; 3 cards (hover/click/key) in vertical column, scroll card removed
- **Effects crate (`nexus-effects`)**: box blur (3×3 and 1×3), drop shadow compositing, `EffectBudget` with deterministic degrade, LRU `EffectCache`, `CursorBlink` timer
- **IME stub (`imed`)**: focus routing, `CaretSelection` helpers, caret movement, selection range, 6 unit tests
- **Host tests (`tests/ui_v3b_host/`)**: 23 tests covering scroll damage (4), clip boundaries (2), `filter_words` (6), filter-box layout (3), scroll reposition, effect budget (3), blur (2), cursor blink (2), proof panel filter integration
- **12 OS markers defined** in `windowd/markers.rs` (clipping, scroll, text input, filter, effects, selftest summary)

### Added - 2026-05-19

#### TASK-0059 Phase 6a: Separable blur + shadow properties + two-pass renderer

- **Separable blur (`nexus-effects`)**: `blur_1d()` sliding-window box blur (O(w·h) per pass), `blur_separable()` 2D box blur via horizontal+vertical passes, zero-copy with reused row/transpose buffers
- **Shadow types (`nexus-layout-types`)**: `BoxShadow` (offset, blur_radius, spread, color), `TextShadow` (offset, blur_radius, color), `ShadowLevel` enum (Sm/Md/Lg/Xl/Xxl2) with `to_box_shadow()` Tailwind presets
- **VisualStyle extensions**: `shadow: Option<BoxShadow>`, `text_shadow: Option<TextShadow>`, `opacity` changed to `Option<Fraction>` with `blend_factor()` for alpha compositing
- **Fraction helpers**: `OPAQUE`/`TRANSPARENT` constants, `as_u8()`, `blend_factor()` returning (numerator, 256) for `over` operator
- **Two-pass renderer (`windowd/os_lite.rs`)**: zero-copy `compute_shadow_row()` per-row shadow compositing (alpha mask → horizontal blur → tint → over-composite); `shadow_scratch` + `blur_row_buf` pre-allocated at startup; `blur_row_horizontal()` inline zero-allocation single-row blur
- **Host tests (`tests/ui_v4_host/`)**: 21 tests covering `blur_separable` (2), `blur_1d` (2), `BoxShadow`/`TextShadow` defaults (2), `ShadowLevel` presets (6), `VisualStyle` extensions (5), `Fraction` (4)
- **103 total host tests passing** across layout (9), windowd (31), ui_v3a (13), ui_v3b (20), ui_v4 (21), headless (9)

#### TASK-0059 Phase 6b: MSDF atlas for text and icon rendering

- **MSDF crate (`nexus-msdf`)**: build-time atlas generator rendering 95 printable ASCII glyphs (32-126) as 32×32 signed distance fields via `fontdue` + Inter font; packs into 1024×96 BGRA atlas embedded via `include_bytes!(env!())` for `no_std` compatibility
- **SDF computation**: two-pass 8SSEDT distance transform producing approximated Euclidean signed distance fields (0 = outside, 128 = edge, 255 = inside)
- **Runtime sampler**: `sample_atlas(ch, u, v) -> u8` bilinear-interpolated SDF lookup; `sdf_to_alpha(sd, aa_width) -> u8` smoothstep anti-aliasing; `glyph_metrics(ch) -> Option<&GlyphMetrics>` for advance/bearing/atlas position
- **Zero runtime allocations**: all data in static embedded arrays; `fontdue` only at build time; `no_std` + `alloc` compatible
- **22 host tests**: atlas dimensions/constants (6), glyph metrics lookup (5), SDF sampling correctness (7), sdf_to_alpha math (4)
- **43 total ui_v4_host tests** (21 phase6a + 22 phase6b), dep-gate PASS

#### TASK-0059 Phase 6c: Analytical SDF shapes for anti-aliased rendering

- **SDF crate (`nexus-sdf`)**: `sd_circle`, `sd_rect`, `sd_rounded_rect`, `sd_triangle` analytical signed distance primitives; `smoothstep` cubic Hermite interpolation; `fill_alpha`/`border_alpha` rendering combinators; `rounded_rect_fill_alpha`/`rounded_rect_border_alpha` convenience functions; `no_std` + `libm`, zero allocations, deterministic
- **Renderer integration (`windowd/os_lite.rs`)**: `fill_sdf_circle_row`/`stroke_sdf_circle_row` replace hard-edged `fill_circle_row`/`stroke_circle_row` for anti-aliased circles; `fill_sdf_rounded_rect_row`/`stroke_sdf_rounded_rect_row` used for `ShapeKind::Rect` with `corner_radius > 0`; hard-edged rects keep fast `fill_row_rect` span-fill path
- **23 SDF host tests**: circle (4), rect (3), rounded rect (4), triangle (3), smoothstep (3), fill/border alpha (4), rounded rect convenience (2)
- **66 total ui_v4_host tests** (21 phase6a + 22 phase6b + 23 phase6c), 148 total host tests, dep-gate PASS

#### TASK-0059 Phase 6d: 9-slice shadow compositing

- **9-slice shadow (`nexus-effects`)**: `NineSliceShadow` decomposition (corner_size, blur_radius, spread, color); `composite_nine_slice_shadow()` renders 4 corners with 2D separable blur, 4 edges by stretching blurred corner columns/rows, center fill with solid shadow alpha — ~90% fewer blur ops than full-surface; `EffectCache` integration with compound key `(elem_w, elem_h, params)`
- **Bug fix**: `blur_1d` vertical pass used wrong stride (`w*4` instead of `h*4`) for transposed buffer; fixed
- **8 host tests**: basic output, zero-size noop, budget exhaustion, corner blur verification, center fill solidity, cache hit/miss, different params → different cache keys, area ratio vs full-surface blur
- **74 total ui_v4_host tests** (21+22+23+8), 156 total host tests, dep-gate PASS

#### TASK-0059 Phase 6e: Dual-kawase blur

- **Dual-kawase blur (`nexus-effects`)**: `dual_kawase_blur()` — downscale pyramid (2× box-filter per level), iterative `stride_blur_3x3` with configurable sample step (1, 2, 4, …), bilinear upscale reconstruction; O(log(radius)) samples/pixel vs O(radius²) for box blur; `stride_blur_3x3` underflow fix for `isize` offset arithmetic
- **7 host tests**: identity (r=0, iter=0), solid color preservation, edge blur spread, small image noop, iteration comparison, large radius 48×48
- **81 total ui_v4_host tests** (21+22+23+8+7), 163 total host tests, dep-gate PASS

#### TASK-0059 Phase 6f: Render cache + damage integration

- **Specialized caches (`nexus-effects`)**: `ShadowCache` (256-entry LRU, keyed by node_id_hash + params, per-node invalidation), `TextCache` (512-entry LRU, keyed by glyph_id + scale_bucket, per-scale invalidation); existing `EffectCache` retained for 9-slice backward compat; `RenderCache` aggregator with `begin_frame()`, `invalidate_dirty()` (shadows cleared on dirty, text survives), `note_scroll()` (no invalidation), `clear()` (full clear on theme change)
- **15 host tests**: ShadowCache (insert/get, miss, update, LRU eviction, node invalidation, clear), TextCache (insert/get, miss, LRU eviction, scale invalidation), RenderCache (clear, dirty invalidate, scroll preserve, no-dirty no-op, begin_frame)
- **96 total ui_v4_host tests** (21+22+23+8+7+15), 170+ total host tests, dep-gate PASS
- **RFC-0058 Phase 6 complete** — NeX UI Rendering Pipeline fully implemented

### Fixed - 2026-05-20

- **Budgeted first-frame glass quality**: `write_current_frame` now calls `select_glass_quality(self.mode.height)` instead of forced `GlassQuality::High`. On 800-row screens this degrades to `Opaque` (no blur), preventing the high-quality backdrop blur from blocking boot scanout. Previously caused black-screen QEMU boot.
- **Test string contract fix**: `windowd_first_frame_uses_budgeted_glass_quality` assertion updated from 3-arg to 4-arg `write_rows` call to include the `paint_only: false` parameter.

### Added - 2026-05-15

#### RFC-0057: UI v3a layout engine contract seed (pretext philosophy)

- Created design seed for the deterministic layout engine (`docs/rfcs/RFC-0057-ui-v3a-layout-engine-pretext-contract.md`):
  - Rust type system: `Stack` (flex row/column), `Grid` (fraction columns), `Spacer`, `FlexItem`, `EdgeInsets`
  - `MeasureText` callback trait decoupling layout from `nexus-shape` (pure Rust: rustybuzz + fontdue, no C libs)
  - Naming aligned with DSL v0.1a (`Stack` not VStack/HStack; `padding`/`margin`/`gap` mirror modifiers)
  - Paragraph/run cache + line-layout cache split following chenglou/pretext prepare/layout philosophy
  - Fixed-point arithmetic (no `f32`/`f64` in layout math)
  - windowd proof panel replacement contract (hardcoded positions → layout-tree-driven)
  - Invalidation matrix for TASK-0059 scroll-as-place-only handoff
- TASK-0058 updated: concrete types, pretext reference, shape cache integration, windowd integration plan
- TASK-0059 updated: `depends-on: [TASK-0058]`, pretext reuse for scroll damage math, place-only contract
- RFC-0057 v2: Visual primitives (`Rgba8`, `Border`, `EdgeBorder`, `CornerRadius`, `VisualStyle`), Text styling (`TextAlign`, `LineHeight`, `FontWeight`, `WhiteSpace`, `TextStyle`), Container features (`Overflow`, `Position`, `ZIndex`, `flex_wrap`, `row_gap`), Theme token integration contract
- Phases restructured: 0=Container layout, 1=Visual+Text primitives, 2=Text wrapping+caches, 3=Host tests, 4=windowd
- TASK-0058: `flex_wrap`, `Position`, `ZIndex`, `row_gap`, `WhiteSpace` added to type system
- RFC-0057 status: Draft → In Progress; TASK-0058: In Progress (implementation starting)
- .cursor files synced: current_state, next_task_prep, context_bundles, pre_flight, stop_conditions

### Added - 2026-05-17

#### TASK-0058 **DONE** — production-grade layout engine
- 31 host tests, windowd integrated, no duplicate structure
- ProofPaintRole system + proof_box_rect guard clause for allocation-free rendering
- RFC-0057: Done

### Added - 2026-05-16

#### TASK-0058 impl done (31 tests)
- nexus-layout-types + nexus-layout (Flex+Grid engine)
- nexus-shape wrap.rs (UAX#14) + cache.rs
- tests/ui_v3a_host JSON goldens (4 tests)
- windowd: layout_panel.rs integrated into os_lite.rs (single source of truth, no duplicate structure)

### Changed - 2026-05-11

### Added - 2026-05-17

#### TASK-0058 **DONE** — production-grade layout engine
- 31 host tests, windowd integrated, no duplicate structure
- ProofPaintRole system + proof_box_rect guard clause for allocation-free rendering
- RFC-0057: Done

### Added - 2026-05-16

#### TASK-0058 impl done (31 tests)
- nexus-layout-types + nexus-layout (Flex+Grid engine)
- nexus-shape wrap.rs (UAX#14) + cache.rs
- tests/ui_v3a_host JSON goldens (4 tests)

### Changed - 2026-05-11

#### TASK-0056C / RFC-0055 present-input perf latency coalescing (`TASK-0056C`, `RFC-0055`)

- Closed the embedded reactor/runtime floor for present-input perf with deterministic latency coalescing:
  - `windowd` now implements deterministic pointer-motion burst coalescing (bounded batch + latest-wins) while preserving click, focus, wheel, and keyboard edges as individually observable events
  - `windowd` implements explicit no-damage frame skip (frame-level hash match, max 3 consecutive, forced present on 4th)
  - `windowd` implements explicit no-visible-state-change skip (semantic state, bounded counter, requires at least 1 frame shown)
  - All skip decisions check both damage and visible-state before skipping; if either is true, present proceeds
  - Added idle-cheap / wakeup-collapse telemetry and stable counter infrastructure
- Authority boundaries preserved: `inputd` normalizes input, `windowd` decides compose/skip/present, `fbdevd` handles cadence/scanout
- Proof package `tests/ui_v2c_host` with 22 host tests (coalescing, skip rules, reject-edge, boundedness assertions)
- `RFC-0055` promoted to Complete; implementation checklist fully checked
- QEMU marker ladder (56C perf markers) remains deferred to follow-up; `just diag-os` RISC-V build passed clean

### Changed - 2026-04-29

#### TASK-0055B / RFC-0048 visible QEMU scanout bootstrap (`TASK-0055B`, `RFC-0048`)

- Closed the narrow visible-bootstrap slice with a deterministic QEMU `ramfb` first-frame path:
  - `scripts/run-qemu-rv64.sh` now has an opt-in `NEXUS_DISPLAY_BOOTSTRAP=1` graphics path (`-display gtk`, `-device ramfb`) while preserving headless default runs
  - `nexus-init` grants `selftest-client` a policy-gated `device.mmio.fwcfg` capability for QEMU `fw_cfg` access
  - `selftest-client` writes the fixed `1280x800` ARGB8888 framebuffer VMO and configures `etc/ramfb` through `fw_cfg` DMA
  - `windowd` owns the fixed visible bootstrap mode, pattern, present evidence, and fail-closed marker gating
  - proof-manifest profile `visible-bootstrap` is explicitly a harness/marker profile, not a SystemUI/launcher start profile
- Added proof coverage for visible bootstrap mode/capability/pre-scanout rejects and QEMU marker validation:
  - `cargo test -p windowd -p ui_windowd_host -- --nocapture`
  - `RUN_UNTIL_MARKER=1 RUN_TIMEOUT=190s just test-os visible-bootstrap`
- Visible SystemUI/launcher profile selection, input routing, cursor, dirty-rect display service behavior, virtio-gpu, perf budgets, and kernel/core production-grade display closure remain follow-up scope.

### Changed - 2026-04-27

#### TASK-0055 / RFC-0047 headless windowd present closure (`TASK-0055`, `RFC-0047`)

- Closed the headless `windowd` surface/layer/present slice after critical remediation (`RFC-0047` Done, `TASK-0055` Done):
  - `source/services/windowd` now owns bounded surface IDs, VMO-shaped buffer validation, layer commits, damage-aware composition, and minimal present acknowledgements
  - `source/services/windowd/src/lib.rs` is now a facade over focused modules instead of a monolith
  - `tests/ui_windowd_host` proves exact two-surface composition, no-damage present skip, deterministic layer ordering, present acknowledgements, generated Cap'n Proto roundtrips, vsync/input-stub behavior, atomic commit preservation, and expanded reject paths
  - `userspace/apps/launcher` is now the canonical `launcher` package; the old `source/apps/launcher` placeholder was removed
  - `selftest-client`, proof-manifest markers, `scripts/qemu-test.sh`, and `tools/postflight-ui.sh` now gate honest UI present markers
- Added proof coverage:
  - `cargo test -p windowd -p ui_windowd_host -p launcher -p selftest-client -- --nocapture`
  - `cargo test -p ui_windowd_host reject -- --nocapture`
  - `cargo test -p ui_windowd_host capnp -- --nocapture`
  - `cargo test -p launcher -- --nocapture`
  - `RUN_UNTIL_MARKER=1 RUN_TIMEOUT=190s just test-os`
  - `scripts/fmt-clippy-deny.sh`
  - `make build` → `make test`
  - `make build` → `make run`
- Visible scanout, real input routing, GPU/display-driver work, rich display presets, and kernel/MM/IPC/zero-copy production closure remain follow-up scope.
- VMO scope is explicitly limited to UI-shaped `windowd` handle/rights/byte-length validation; no new kernel VMO capability-transfer or zero-copy production claim is made.

#### TASK-0054 / RFC-0046 host renderer closure (`TASK-0054`, `RFC-0046`)

- Closed the narrow host-first UI renderer proof floor and RFC contract:
  - `userspace/ui/renderer` provides a safe Rust BGRA8888 `Frame`, checked dimensions/stride/damage newtypes,
    deterministic clear/rect/rounded-rect/blit/text primitives, and bounded full-frame damage overflow behavior
  - `userspace/ui/fonts` provides the repo-owned deterministic fixture font; no host font discovery or locale fallback
  - `tests/ui_host_snap` proves expected pixels, full rounded-rect/text masks, damage behavior, snapshot/golden
    comparison, PNG metadata independence, golden update gating, artifact path confinement, anti-fake-marker source
    scanning, and required reject classes
- Added host proof coverage:
  - `cargo test -p ui_renderer -- --nocapture`
  - `cargo test -p ui_host_snap -- --nocapture`
  - `cargo test -p ui_host_snap reject -- --nocapture`
  - `just diag-host`
  - `just test-all`
  - `just ci-network`
  - `scripts/fmt-clippy-deny.sh`
  - `make clean`, `make build`, `make test`, `make run`
- Synchronized `TASK-0054` to `Done`, `RFC-0046` to `Done`, RFC index, status board, implementation order, and UI testing docs.
- OS/QEMU present markers, compositor/windowd wiring, GPU/device paths, and Gate A kernel/core production-grade claims remain out of scope.

### Changed - 2026-04-26

#### TASK-0047 / RFC-0045 host-first closure (`TASK-0047`, `RFC-0045`)

- Closed the Policy as Code v1 host-first contract floor:
  - active policy root is now `policies/nexus.policy.toml`
  - `recipes/policy/` is legacy documentation only, not a live TOML authority
  - `userspace/policy` provides deterministic `PolicyVersion`, bounded evaluator traces, and stable reject classes
  - Config v1 carries policy candidate roots as `policy.root`
  - `policies/manifest.json` records the deterministic tree hash and validates fail-closed when missing or stale
  - `policyd` stages configd-fed `PolicyTree` candidates through `configd::ConfigConsumer` and rejects stale/unauthorized lifecycle changes
  - external `policyd` host frame operations for `Version`, `Eval`, `ModeGet`, and `ModeSet` are backed by `PolicyAuthority` and bounded audit events
  - the `policyd` service-facing check frame evaluates through the unified authority
  - `nx policy` lives under `tools/nx` with deterministic JSON/exit contracts; `nx policy mode` is explicit host preflight only
- Added host proof coverage:
  - `cargo test -p policy -- --nocapture`
  - `cargo test -p nexus-config -- --nocapture`
  - `cargo test -p configd -- --nocapture`
  - `cargo test -p policyd -- --nocapture`
  - `cargo test -p nx -- --nocapture`
- Synchronized Policy as Code architecture docs and added a local `tools/nx/README.md` entrypoint for the canonical CLI.
- OS/QEMU policy markers remain gated and intentionally unclaimed.

### Changed - 2026-04-24

#### TASK-0046 / RFC-0044 closure sync (`TASK-0046`, `RFC-0044`)

- Closed the Config v1 host-first contract floor:
  - JSON-only authoring for layered config sources under `/system/config` and `/state/config`
  - canonical Cap'n Proto effective snapshots remain the runtime/persistence authority
  - `configd` subscriber/update notification seam is covered by deterministic host tests
  - `nx config push` now writes deterministic state overlay `state/config/90-nx-config.json`
- Added closure-proof coverage:
  - lexical-order layer-directory merge proof in `nexus-config`
  - non-JSON authoring reject proof in `nexus-config`
  - `nx config reload --json` and `nx config where --json` contract tests
  - `nx config effective --json` parity proof against `configd` version + derived JSON
- Synchronized status/index/queue surfaces:
  - `tasks/TASK-0046-config-v1-configd-schemas-layering-2pc-nx-config.md` → `In Review`
  - `docs/rfcs/RFC-0044-config-v1-configd-schema-layering-2pc-host-first-os-gated.md` → `Done`
  - `docs/rfcs/README.md`, `tasks/IMPLEMENTATION-ORDER.md`, `tasks/STATUS-BOARD.md`
  - `.cursor/current_state.md`, `.cursor/handoff/current.md`, `.cursor/next_task_prep.md`, `.cursor/pre_flight.md`, `.cursor/stop_conditions.md`, `.cursor/context_bundles.md`
- Normalized touched Rust source headers to the documented standard (`OWNERS` / `STATUS` / `API_STABILITY` / `TEST_COVERAGE` / `ADR`) and refreshed docs to describe the current proof state.

### Changed - 2026-04-23

#### TASK-0032 / RFC-0041 status synchronization (`TASK-0032`, `RFC-0041`)

- Updated execution/contract status to the requested review state:
  - `tasks/TASK-0032-packagefs-v2-ro-image-index-fastpath.md` → `status: In Review`
  - `docs/rfcs/RFC-0041-packagefs-v2-ro-image-index-fastpath-host-first-os-gated.md` → `Status: Done`
- Synced RFC index wording in `docs/rfcs/README.md`:
  - `RFC-0041` now tracked as `Done`
  - execution SSOT `TASK-0032` now tracked as `In Review`
- Synced task tracking views:
  - `tasks/IMPLEMENTATION-ORDER.md` now has an `In Review` section with `TASK-0032`
  - `tasks/STATUS-BOARD.md` queue head and contract-status lines now point to `TASK-0032` / `RFC-0041`
  - `tasks/STATUS-BOARD.md` cumulative done table now includes `TASK-0029` and `TASK-0031`
- Updated packaging documentation `docs/packaging/nxb.md` with explicit `pkgimg-build` / `pkgimg-verify` usage notes for PackageFS v2 image generation and verification.

### Changed - 2026-04-23

#### TASK-0032 prep sync + queue/workfile alignment (`TASK-0029`, `TASK-0031`, `TASK-0032`, `RFC-0041`)

- Added `TASK-0029` and `TASK-0031` to the cumulative Done table in `tasks/IMPLEMENTATION-ORDER.md`.
- Created RFC seed contract for the active SSOT task:
  - `docs/rfcs/RFC-0041-packagefs-v2-ro-image-index-fastpath-host-first-os-gated.md`
- Linked the new seed from `tasks/TASK-0032-packagefs-v2-ro-image-index-fastpath.md` and updated `docs/rfcs/README.md` index entries.
- Synced active task prep workfiles for `TASK-0032` posture:
  - `.cursor/context_bundles.md`
  - `.cursor/pre_flight.md`
  - `.cursor/stop_conditions.md`

### Changed - 2026-04-20

#### TASK-0023B Phase 6 functional closure + RFC-0038 → Done (`TASK-0023B`, `RFC-0038`)

- `TASK-0023B` advanced from `Draft` to `In Review` after Phase 6 (replay capability) reached functional closure across all six cuts.
- `RFC-0038` advanced from `Draft` to `Done`. One environmental closure step remains and is documented inline in the RFC header: external CI-runner replay artifact for P6-05; recipe lives in `docs/testing/replay-and-bisect.md` §7-§11.
- Phase 6 deliverables (cuts P6-01 → P6-06) shipped:
  - `tools/replay-evidence.sh` — bounded `--max-seconds` replay with hard env-override gate (`PROFILE` / `SELFTEST_PROFILE` / `RUN_PHASE` / `REQUIRE_*` / `KERNEL_CMDLINE` rejected), persistent worktree (`target/replay-worktree`) + Cargo cache reuse, automatic `NEXUS_SKIP_BUILD=1` warm-replay (cold ~67s, warm ~14s on dev box), structured logs, deterministic `nexus-evidence` / `nexus-proof-manifest` binary resolution.
  - `tools/diff-traces.sh` + `docs/testing/trace-diff-format.md` + `docs/testing/trace-diff-fixtures.json` — phase-aware classifier with `exact_match` / `extra_marker` / `missing_marker` / `reorder` / `phase_mismatch` classes.
  - `tools/bisect-evidence.sh` — bounded binary-search bisect with mandatory `--max-commits` + `--max-seconds`; synthetic mode extended to `good | drift | bad` so allowlist-absorbed drift is reported separately from regressions.
  - `scripts/regression-bisect.sh` — CI-friendly wrapper.
  - `docs/testing/replay-and-bisect.md` — operator workflow, append-only allowlist policy, evidence-map (§9), synthetic bad-bundle reproducer (§10), and the explicit remaining environmental step (§11).
- Phase-6 proof floor verified locally with reproducible artifacts:
  - empty-diff replay vs good bundle on native (`.cursor/replay-dev-a.json`) and containerized CI-like host (`.cursor/replay-ci-like.json`),
  - synthetic bad-bundle (tampered + re-sealed) classified diff with non-zero exit (`.cursor/replay-synthetic-bad.{log,json}` — `status: "diff", classes: ["missing_marker"]`),
  - 3-commit good→drift→regress bisect smoke (`.cursor/bisect-good-drift-regress.json` — `first_bad_commit: c2cccccc`, `drift_commits: [c1bbbbbb]`),
  - all hard gates verified (`--max-seconds`/`--max-commits` mandatory exits; `PROFILE` env override rejected with explicit error).
- Status synchronized across:
  - `docs/rfcs/RFC-0038-selftest-client-production-grade-deterministic-test-architecture-refactor-v1.md`
  - `docs/rfcs/README.md`
  - `tasks/TASK-0023B-selftest-client-production-grade-deterministic-test-architecture-refactor.md`
  - `tasks/STATUS-BOARD.md`
  - `tasks/IMPLEMENTATION-ORDER.md`
  - `docs/adr/0027-selftest-client-two-axis-architecture.md` (Current state section refreshed; ADR remains `Accepted` because Phase 4-6 work consumes the two-axis structure rather than altering it)
  - `docs/testing/index.md` (RFC-0038 added to Related RFCs; topic guides extended with §9-§11 anchors)
  - `source/apps/selftest-client/README.md` (Status section rewritten with full P1-P6 closure table + remaining environmental closure step)
  - `.cursor/handoff/current.md`, `.cursor/current_state.md`, `.cursor/next_task_prep.md`
- Sequencing: queue head moves to `TASK-0024` (DSoftBus QUIC recovery / UDP-sec) once the external CI-runner replay artifact for P6-05 is captured and the documented status flip is applied.

### Changed - 2026-04-15

#### TASK-0023 gate-prep sync (`TASK-0023`)

- Archived `.cursor/handoff/current.md` snapshot to `.cursor/handoff/archive/TASK-0022-dsoftbus-core-no-std-transport-refactor.md`.
- Synchronized `TASK-0023` to explicit blocked-state truth:
  - follow-up routing now explicit (`TASK-0024`, `TASK-0044`),
  - RED feasibility point resolved as documented gate outcome,
  - security proof test names aligned to existing host reject suites.
- Updated active workfiles and queue docs for production-grade anti-drift clarity (`.cursor/current_state.md`, `.cursor/handoff/current.md`, `.cursor/next_task_prep.md`, `.cursor/pre_flight.md`, `.cursor/stop_conditions.md`, `tasks/IMPLEMENTATION-ORDER.md`, `tasks/STATUS-BOARD.md`).
- Synced architecture/distributed docs that still referenced `TASK-0022` review state:
  - `docs/architecture/README.md`
  - `docs/adr/0005-dsoftbus-architecture.md`
  - `docs/distributed/dsoftbus-lite.md`

#### TASK-0022 closure sync (`TASK-0022`, `RFC-0036`)

- `TASK-0022` is now `Done` after final production-quality verification and closure sync.
- `RFC-0036` is `Complete` and remains aligned as the closed contract seed for this slice.
- `TASK-0023` gated-contract closure is now done with blocked/no-go unlock outcome; sequential queue head is `TASK-0024` unless resequenced.
- `dsoftbus-core` crate boundary and review evidence synchronized into process docs:
  - `tasks/IMPLEMENTATION-ORDER.md`
  - `tasks/STATUS-BOARD.md`
  - `.cursor/current_state.md`
  - `.cursor/handoff/current.md`
  - `.cursor/next_task_prep.md`
- Fresh quality/security/performance verification pass run:
  - `cargo +nightly-2025-01-15 check -p dsoftbus-core --target riscv64imac-unknown-none-elf`
  - `cargo test -p dsoftbus --test core_contract_rejects -- --nocapture`
  - `cargo test -p dsoftbus -- reject --nocapture`
  - `just test-dsoftbus-quic`
  - `just deny-check`
  - `just dep-gate && just diag-os`
  - `RUN_UNTIL_MARKER=1 RUN_TIMEOUT=190s just test-os`
  - `just test-e2e && just test-os-dhcp`

### Changed - 2026-04-14

#### DSoftBus QUIC host-first closure sync (`TASK-0021`, `RFC-0035`)

- `TASK-0021` advanced from `In Review` to `Done`.
- Queue head advanced to `TASK-0022`.
- Closure state synchronized across task/board/workfiles:
  - `tasks/TASK-0021-dsoftbus-quic-v1-host-first-os-scaffold.md`
  - `tasks/STATUS-BOARD.md`
  - `tasks/TRACK-PRODUCTION-GATES-KERNEL-SERVICES.md`
  - `.cursor/current_state.md`
  - `.cursor/handoff/current.md`
  - `.cursor/next_task_prep.md`
  - `README.md`
- Cargo-deny duplicate handling is now explicit and strict:
  - `multiple-versions = "deny"` remains enforced,
  - narrow compatibility skips were added only for `getrandom` (`0.2/0.3`) and `windows-sys` (`0.52/0.61`).
- Fresh green gate evidence includes:
  - `just test-os-dhcp`
  - `just test-dsoftbus-host`
  - `just test-all`
  - `just deny-check`

### Changed - 2026-04-10

#### DSoftBus mux v2 production closure (`TASK-0020`, `RFC-0033`, `RFC-0034`)

- `TASK-0020` is closed as `Done` with host, single-VM, and 2-VM marker proofs plus deterministic perf/soak and release-evidence artifacts.
- `RFC-0033` status is now `Complete` (mux v2 contract closure).
- `RFC-0034` status is now `Complete` for legacy `TASK-0001..0020` production-closure scope.
- Sequential queue head moved to `TASK-0021` after `TASK-0020` closeout.

### Changed - 2026-03-27

#### DSoftBus mux v2 kickoff (`TASK-0020`, `RFC-0033`)

- Verified `TASK-0019` closeout remains documented as `Done` across task status, board views, and changelog evidence.
- Moved `TASK-0020` to `In Progress` as the active sequential queue head.
- Moved `RFC-0033` to `In Progress` with `TASK-0020` as execution SSOT.
- Synced working-state artifacts for active execution context:
  - `.cursor/current_state.md`
  - `.cursor/handoff/current.md`
  - `.cursor/next_task_prep.md`
  - `.cursor/pre_flight.md`
  - `.cursor/stop_conditions.md`
  - `.cursor/context_bundles.md`

### Changed - 2026-03-27

#### ABI syscall guardrails v2 closeout (`TASK-0019`, `RFC-0032`)

- `TASK-0019` status advanced from `In Review` to `Done` after closing host/OS/QEMU proof gates.
- Workspace/task status sources were synchronized for drift-free closure:
  - `.cursor/current_state.md`
  - `.cursor/handoff/current.md`
  - `.cursor/next_task_prep.md`
  - `.cursor/pre_flight.md`
  - `.cursor/stop_conditions.md`
  - `tasks/IMPLEMENTATION-ORDER.md`
  - `tasks/STATUS-BOARD.md`
  - `tasks/TASK-0019-security-v2-userland-abi-syscall-filters.md`
- Root documentation now reflects closure and queue progression:
  - `README.md` (TASK-0019 done, next queue head TASK-0020)
- Additional green gate verification for this closeout:
  - `make build MODE=host`
  - `make test MODE=host`
  - `make run MODE=host RUN_UNTIL_MARKER=1 RUN_TIMEOUT=190s`

### Changed - 2026-03-26

#### Crashdump v1 final hardening closure sync (`TASK-0018`, `RFC-0031`)

- `TASK-0018` final hardening slice is now reflected across implementation + proof docs:
  - identity/report validation is fail-closed and deterministic,
  - explicit negative E2E markers are part of the canonical QEMU ladder:
    - `SELFTEST: minidump forged metadata rejected`
    - `SELFTEST: minidump no-artifact metadata rejected`
    - `SELFTEST: minidump mismatched build_id rejected`
- `execd` crash publish path now validates reported metadata against decoded bounded minidump bytes before emitting `execd: minidump written`.
- `statefsd` crash-write subject canonicalization is documented and unit-tested as a pure helper (narrow, path-bound mapping only; no broad SID-0 bypass).
- Task planning/status artifacts were synchronized for queue visibility and anti-drift:
  - `tasks/IMPLEMENTATION-ORDER.md`
  - `tasks/STATUS-BOARD.md`
  - `.cursor` SSOT/handoff/pre-flight/stop-conditions files
- Verification set for this sync includes:
  - `cargo test -p crash -- --nocapture`
  - `cargo test -p execd -- --nocapture`
  - `cargo test -p minidump-host -- --nocapture`
  - `cargo test -p statefsd -- --nocapture`
  - `just dep-gate`
  - `just diag-os`
  - `RUN_UNTIL_MARKER=1 RUN_TIMEOUT=90s ./scripts/qemu-test.sh`

### Changed - 2026-03-24

#### Networking modularization + address governance closure sync (`TASK-0016B`, `RFC-0029`, `ADR-0026`)

- `netstackd` modular refactor closure is now synchronized in docs and task/rfc state:
  - `main.rs` is entry/wiring only, with runtime split under `source/services/netstackd/src/os/**`.
  - handler and IPC helper seams are now the canonical extension points for follow-on networking tasks.
- Networking address/profile governance is now explicit and centralized:
  - `docs/architecture/network-address-matrix.md` is the SSOT for QEMU + os2vm address profiles.
  - `docs/adr/0026-network-address-profiles-and-validation.md` records policy-level decisions.
- DNS proof validation remains deterministic but is now protocol-semantic (port/QR/TXID) rather than source-IP-pinned, avoiding backend-specific false negatives.
- Task board and implementation-order docs were refreshed to match real task/RFC status progression (`TASK-0016` Done, `TASK-0016B` Complete, `RFC-0028` Completed, `RFC-0029` Completed).
- Verification set for this sync includes:
  - `just dep-gate`
  - `just diag-os`
  - `just test-os-dhcp-strict`
  - `RUN_OS2VM=1 RUN_TIMEOUT=180s OS2VM_PROFILE=ci RUN_PHASE=end tools/os2vm.sh`

### Changed - 2026-02-11

#### Perf/Power v1 closure (TASK-0013; RFC-0023 implemented)

- Kernel QoS syscall decode now deterministically rejects malformed/overflowed wire args with `-EINVAL` (no silent clamp).
- QoS authority model enforced and audited: self-set allows equal/lower only, escalation requires privileged `policyd/execd` path.
- New `timed` service path operational in OS bring-up with deterministic coalescing windows and bounded registration limits.
- Proof ladder extended and validated with deterministic markers, including negative over-limit and reject-path checks.
- Address-space/page-table lifecycle hardening landed during closure debugging to remove `KPGF`/allocation leak regressions in QEMU runs.

### Changed - 2026-02-10

#### Kernel SMP v1 closure sync (TASK-0012 Done; RFC-0021 Complete)

- Hardened SMP v1 proof semantics from marker-presence to causal anti-fake evidence:
  - `request accepted -> send_ipi success -> S_SOFT trap observed -> ack`
- Added deterministic SMP counterfactual proof marker:
  - `KSELFTEST: ipi counterfactual ok`
- Added/validated required SMP negative proof markers:
  - `KSELFTEST: test_reject_invalid_ipi_target_cpu ok`
  - `KSELFTEST: test_reject_offline_cpu_resched ok`
  - `KSELFTEST: test_reject_steal_above_bound ok`
  - `KSELFTEST: test_reject_steal_higher_qos ok`
- Canonical SMP harness gate now explicitly uses `REQUIRE_SMP=1` for SMP marker ladder runs.
- Documentation synchronized across task/rfc/testing/architecture/handoff to preserve drift-free follow-up prerequisites for TASK-0013/0042/0247/0283.

#### Build/QEMU reliability sync (default marker-driven run + blk lock serialization)

- `make run` now defaults to marker-driven mode (`RUN_UNTIL_MARKER=1`) so default runs complete green when the selftest ladder reaches `SELFTEST: end`.
- Added serialized lock handling for shared QEMU block image access in `scripts/run-qemu-rv64.sh` to avoid concurrent `blk.img` write-lock failures.

### Added - 2026-01-14

#### Observability v1 (TASK-0006: Complete)

**New Services**:
- `logd`: Bounded RAM journal for structured logs
  - Wire protocol v1: APPEND/QUERY/STATS (versioned byte frames for OS, Cap'n Proto for host)
  - Ring buffer semantics: drop-oldest on overflow, deterministic counters
  - Authenticated origin: `sender_service_id` from kernel IPC metadata
  - RFC: `docs/rfcs/RFC-0011-logd-journal-crash-v1.md` (Complete)

**Logging Integration**:
- `nexus-log` extended with `logd` sink (`sink-logd` feature)
- Core services integrated: `samgrd`, `bundlemgrd`, `policyd`, `dsoftbusd`
- Existing UART readiness markers preserved for deterministic testing
- Fallback: UART-only if `logd` unavailable

**Crash Reporting**:
- `execd` crash reporting for non-zero exits
  - UART marker: `execd: crash report pid=<pid> code=<code> name=<name>`
  - Structured crash event appended to `logd` (queryable for post-mortem)
  - Stable crash event keys: `event=crash.v1`, `pid`, `code`, `name`, `recent_count`
  - Reserved keys for future: `build_id`, `dump_path`

**Testing**:
- Host tests: `cargo test -p logd`, `cargo test -p nexus-log`
- QEMU markers (all green as of 2026-01-14):
  - `logd: ready`
  - `SELFTEST: log query ok`
  - `SELFTEST: core services log ok`
  - `execd: crash report pid=... code=42 name=demo.exit42`
  - `SELFTEST: crash report ok`

**Documentation**:
- New: `docs/observability/logging.md` (usage guide)
- New: `docs/rfcs/RFC-0011-logd-journal-crash-v1.md` (contract seed)
- Updated: `docs/architecture/` (10+ files), `docs/testing/index.md`, ADR-0017

**Demo Payloads**:
- `demo.exit42` added to `userspace/apps/demo-exit0` for crash report testing

**Breaking Changes**: None (additive only)

**Known Limitations (v1 scope)**:
- Journal is RAM-only (no persistence)
- No streaming/subscriptions (bounded queries only)
- No remote export (deferred to TASK-0040)
- No metrics/tracing integration (deferred to TASK-0014)

### Added - 2026-01-25

#### Policy authority + audit baseline v1 (TASK-0008: Done; RFC-0015: Complete)

- `policyd` established as the **single policy authority** with deny-by-default semantics.
- Audit trail for allow/deny decisions (via `logd`), binding authorization to kernel `sender_service_id`.
- Policy-gated sensitive operations (baseline): signing/exec/install paths enforced without duplicating authority logic.
- Contract: `docs/rfcs/RFC-0015-policy-authority-audit-baseline-v1.md`

### Added - 2026-01-27

#### Device identity keys v1 (TASK-0008B: Done; RFC-0016: Done)

- OS/QEMU device identity key generation path proved without `getrandom`:
  - virtio-rng MMIO → `rngd` (entropy authority) → `keystored` (device keygen + pubkey-only export).
- Bounded entropy requests and negative proofs (oversized/denied/private-export reject); no secrets logged.
- Contract: `docs/rfcs/RFC-0016-device-identity-keys-v1.md`

### Added - 2026-02-02

#### Device MMIO access model v1 (TASK-0010: Done; RFC-0017: Done)

- Kernel/userspace contract for capability-gated device MMIO mapping (`DeviceMmio` + mapping syscall).
- Enforced security floor: USER|RW mappings only, never executable; bounded per-device windows; init/policyd control distribution.
- Contract: `docs/rfcs/RFC-0017-device-mmio-access-model-v1.md`

### Added - 2026-02-06

#### Persistence v1 (TASK-0009: Done; RFC-0018: Complete; RFC-0019: Complete)

- StateFS journal format v1 + `/state` authority service (`statefsd`) with deterministic host + QEMU proofs.
- IPC request/reply correlation v1 (nonces + bounded reply buffering) to keep shared-inbox flows deterministic under QEMU.
- Modern virtio-mmio default for virtio-blk in the canonical QEMU harness (legacy remains opt-in).
- Contracts:
  - `docs/rfcs/RFC-0018-statefs-journal-format-v1.md`
  - `docs/rfcs/RFC-0019-ipc-request-reply-correlation-v1.md`

### Changed - 2026-02-09

#### Kernel simplification (TASK-0011: Complete; RFC-0001: Complete)

- Kernel tree reorganized into stable responsibility-aligned directories (mechanical moves + wiring only).
- Kernel module headers normalized; invariants and test scope made explicit to lower debug/navigation cost.
- Contract: `docs/rfcs/RFC-0001-kernel-simplification.md`

---

## Previous Releases

See Git history for releases prior to 2026-01-14.