---
schema: 1
id: RFC-0136
title: "The WiFi control contract: what the user wants lives in settings, what is lives in the driver"
status: draft
owners: ["@runtime"]
created: 2026-12-23
subsystem: networking
tasks: [TASK-0249, TASK-0378]
depends_on: [RFC-0078, RFC-0105, RFC-0138]
links:
  - label: ADR
    target: docs/adr/0111-an-app-hears-the-network-through-its-own-stack-session.md
  - label: "Decision (architect, 2026-12-23)"
    target: build/agents/arch-wlan-n1-2026-12-23.md
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# RFC-0136: The WiFi control contract: what the user wants lives in settings, what is lives in the driver

## Why

The shell's WiFi tile and list are demo state; a softmac chip puts the station in our
driver; a passphrase must not reach the process that parses the air; a chip that joins by itself
must fit later.

## Scope

The settings records and their gates, the passphrase's path (its store is RFC-0138's), the driver's state record and
app-facing wire, the rules of the radio, the lines. Not: enterprise networks, an access point role.

## Contract (normative)

- *Desired state* (settingsd; RFC-0078 amendment 2026-12-26): the key `net.wlan` = `on`|`off`; the
  key `net.wlan.join` = a network's id or `auto`; the known networks (≤ 32), each a record `id:u8`,
  `name` (1..=32 bytes), `security` (1 open, 2 WPA2 passphrase, 3 SAE), `auto:bool`, `address[6]`
  (random, locally administered, made when the network is first saved), `item:u32` (the vault's item,
  0 = none). The key `net.wlan.networks` carries only a counter that moves when a record does: a
  watch delivers no name.
- *Ops* (settingsd's wire). A network is named as the page sees it, by name and security kind:
  `NET_SAVE{name, security, passphrase}` keeps it and wants it; `NET_JOIN{name, security}` wants a
  known one; `NET_AUTO{name, security, auto}`; `NET_FORGET{name, security}` deletes the vault's item,
  then the record. All of them and the three keys need `net.configure`. `NET_LIST` returns every
  record in one answer (32 networks fit), to a holder of `net.configure` or `net.station` (the WLAN
  drivers). settingsd holds no secret and has no op that returns one.
- *Answers*: an op that changes something answers a status and `kept` (0 = known for this start only);
  the statuses are ok, denied, malformed, not known, bad passphrase, full, unavailable (the vault,
  the entropy or the store did not answer) and unsupported. After a refusal nothing has changed.
- *A wish is an event*: `NET_SAVE` and `NET_JOIN` set `net.wlan.join` and tell its watchers even when it
  named this network before. The driver then forgets that it was refused, and tries again.
- *Order on the disk*: a secret that a new one replaces is deleted only after the records that no
  longer name it are written; until then the records name it as retired, so a power cut leaves no
  item without an owner. A network the vault did not keep is not written. Records that could not be
  read at the start are read again before the first change; until then an op answers unavailable.
- *The passphrase* is bounded (8..=63 characters or 64 hex digits) and turned into the network's key in
  settingsd; key and passphrase go to the vault in one `ITEM_PUT` (RFC-0138: `use` = the key,
  readers = the declared WLAN drivers; `reveal` = the passphrase as typed) and are wiped. The
  passphrase is in no settings record, no log, no reply. A saved passphrase is shown again only
  through the vault's reveal, never by settingsd or the driver.
- *At rest*: the vault's (RFC-0138). The seal's root is named there; today it is software. When the
  vault answers `persisted = 0` the network is known for this start only and the page says so.
- *The driver* follows `net.wlan.join` and `net.wlan.networks` by a watch, chooses with
  `nexus_wlan::control` (the user's choice if in reach, else the strongest known network with
  `auto`), asks the vault for that network's key (`ITEM_USE{item}`), joins. It holds one key at most
  and wipes it on leave and on radio off. Radio off is the ring's `stack_state` bit1 (RFC-0105),
  nothing else: the driver does not watch `net.wlan`, so the stack's word and the radio's state
  cannot differ. A scan that runs is ended for a join, a leave or the switch.
- *State record* (driver → apps; version 1): `radio:u8, state:u8, error:u8, band:u8, signal:i8,
  joined:u8 (index or 0xFF), count:u8 (≤ 32), generation:u32`, then per network `name_len:u8,
  name[32], signal:i8, security:u8, flags:u8` (1 known, 2 joined, 4 auto, 8 5 GHz; `security` 0 = listed, but
  no way we join it). Networks with an
  empty name are not listed; one entry per (name, security), the strongest.
- *How an app reaches the driver*: there is no route row, since which driver a machine has is known
  only at run time. The driver hands its request endpoint to the stack (`DESK`, RFC-0105 §1); an app
  with a stack session asks for it (`RADIO`, RFC-0105 §2), and the stack asks the policy service
  whether this sender holds `net.survey`. Its holders are Settings and the shell. The answer carries
  a generation; `LINK` tells when another one stands. Until a driver stands the record is `absent`.
- *App-facing wire*, on the app's endpoint pair `app_child::RADIO`: `WATCH` moves a SEND half of it to
  the driver, which keeps up to 8 and sends one word, `moved`, when the record moved; `STATE` → the
  whole record in one answer (at most 1,163 bytes); `SCAN` → `OK`|`BUSY`.
- *Rules of the radio* (`nexus_wlan::regulatory`):
  1. Before a country is known the world rules apply: transmit only where every country allows
     (2.4 GHz, channels 1–11, the lowest limit), listen everywhere else.
  2. The country comes from the access point being joined (its country element), capped by what the
     chip was programmed for; without an element, the device's region setting; without both, the
     world rules stay. No source widens beyond the chip's own.
  3. Radar channels are listen-only; a probe or a join is allowed after a beacon was heard on that
     channel in this scan. A channel switch announcement is obeyed, and transmission on the old
     channel stops with it.
  4. Two gates: the library emits no tune and no transmit outside the rules; the driver holds the
     same rules and refuses a channel or a frame outside them as the last step before the chip.
  5. The table is data generated from the public regulatory database, with its provenance row.
- *Scan*: not joined, the driver scans by itself with a growing gap; joined, only on `SCAN`, one in
  flight, at least 5 s apart, else `BUSY`.
- *A scan while joined* (amendment 2026-12-28): the plan goes back to the network's channel behind
  every other stop and stays there for 45 ms, so the connection rests for one stop (at most 150 ms
  away) and not for the whole scan. The driver sends only while it knows that the radio is at home;
  the stack's frames wait in the ring, a frame of the station's own counts as unsent. The access
  point is told of each absence. A key frame, a channel switch, a loss, a leave or a tune ends the
  scan first.
- *The look* (amendment 2026-12-27): after a loss the driver scans at once only the channels on which
  the lost network's access points stood (at most 4 stops, by the same radio rules), then
  everything once, then looks again every 3 s for 10 minutes, beside the full scan at its growing
  gap, which a look does not move. A join after a loss takes only an access point heard in the scan
  or look that just ended. A look takes no network off the list. Lines: `<driver>: look (stops=)`
  for the first of a loss, `<driver>: look heard (after_ms=)`, `<driver>: looks over`.
- *The named network* (amendment 2026-12-29): a network the user names (`NET_JOIN`, `NET_SAVE`) while
  another is joined is gone to at once only if the last scan heard it. Otherwise the connection stays,
  the driver scans once, and then leaves and joins it, or stays and says `not-in-reach` with the state
  `joined`. With nothing joined that scan comes before any other network is tried. A later scan that
  hears it moves nobody: it was named once.
- *Forgetting by item* (`NET_FORGET_ITEM{item}`, op 10, `net.configure`): the network whose record
  names this item of the vault is forgotten as `NET_FORGET` does; an item no record names is
  deleted alone. The passwords page knows items, not networks.
- *Security kinds joined*: WPA2 with CCMP, with protected management frames when offered; SAE (P6).
  Open networks only by the user's explicit choice, never `auto`. TKIP and WEP: listed, not joined.
- *Lines*, classes and counts only: `wifid: scan done (n= bands= ms= points= radar= stops=)`,
  `wifid: scan heard (band= ch= dbm=)` for the strongest of a band,
  `wifid: join (sec= band= dfs=)`, `wifid: joined (ms=)`, `wifid: join failed (reason=)`,
  `wifid: link down (reason=told code=<n>|silent|moved)`, `wifid: scan failed (stops= ms=)`,
  `wifid: address from profile`.

## Invariants

A passphrase exists in the page, one request, settingsd's derivation, and sealed in the vault. The
driver holds one network's key while it uses it. No log line and no app record but a name field carries a
name; nothing carries an access point's or the station's address. Every transmit is inside the rules.

## Failure model

- settingsd does not answer: the stack holds the switch, so the radio stays off (`held`), as for the
  cable. It answers but cannot list the networks: the radio looks around and joins nothing.
- The vault refuses or has no item: the network is not joined, the record says `refused`.
- The key handshake fails after a good association: `wrong-key`; no automatic second try with the
  same secret until the user or a new scan names the network again.
- A record that does not parse: app-host drops it, keeps the last one and says so once.
- The driver ends: the record is gone with its endpoint, the surfaces show `absent` until the next one.

## Security

The driver is compromised by a frame → it can fetch the keys of the known networks, one
request each (the vault counts them), never a passphrase; it can push a malformed record, which
app-host bounds. Tests: `test_reject_unprivileged_wifi_join`, RFC-0138's two `item_use` rejects,
`test_reject_secret_in_get_or_watch`, `test_reject_passphrase_in_log` (a canary passphrase, name and
address through the whole host path), `test_reject_network_name_beyond_32_bytes`,
`test_reject_scan_while_one_runs`, `test_reject_transmit_without_a_country`,
`test_reject_probe_on_a_radar_channel_before_a_beacon`, `test_reject_channel_outside_the_country`,
`test_reject_radio_frame_outside_the_rules`.

## Proof

Host: settingsd's gates, the canary test, the record codec, `control`'s choice. QEMU: the
simulated radio (`just ci-os-wlan-sim`: joined from Settings, `SELFTEST: wlan sim join ok`, both drivers
ended and back, joined again at the next boot, no name in the log); one switch moving all three
surfaces is a host test over the same events. Board: TASK-0249 P3 and TASK-0378's gates.

## Alternatives considered

State through the stack session (56-byte replies; the stack would relay radio
state). Join as an op on the driver (a second path beside the settings watch; the passphrase in the
air-facing process). The secret in the driver's own store (every known network's key in that
process). A broker service (ADR-0111 refused it).

## Fields the user reads

| Field | Values |
|---|---|
| radio | `absent`, `off`, `on` |
| state | `idle`, `scanning`, `joining`, `joined`, `failed` |
| error | `none`, `wrong-key`, `not-in-reach`, `refused`, `timeout`, `unsupported`, `rules` |

The joined network's address and lease stay in `NetIface` (medium "wlan"). Settings, the top bar and
the Control Center read this one record through one reducer shape; none keeps a truth of its own.

## A chip that joins by itself

Links `nexus_wlan::control` alone: the same desired state, secret request, record and ring. Its
secret kind may differ; the field carries it. Nothing is built for one now.
