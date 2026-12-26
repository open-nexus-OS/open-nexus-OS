---
schema: 1
id: RFC-0136
title: "The WiFi control contract: what the user wants lives in settings, what is lives in the driver"
status: draft
owners: ["@runtime"]
created: 2026-12-23
subsystem: networking
tasks: [TASK-0249, TASK-0378]
depends_on: [RFC-0078, RFC-0105]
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

The settings records and their gates, the secret's path, the driver's state record and
app-facing wire, the rules of the radio, the lines. Not: enterprise networks, an access point role.

## Contract (normative)

- *Desired state* (settingsd; RFC-0078 amendment): key `net.wlan` = `on`|`off`; key `net.wlan.join`
  = a network id or `auto`; the records `net.wlan.networks` (≤ 32): `id:u8`, `name` (1..=32 bytes),
  `security` (1 open, 2 WPA2 passphrase, 3 SAE), `auto:bool`, `address[6]` (random, locally
  administered, made at creation), `secret_kind`, `secret` (≤ 64 bytes). Ops: `NET_SAVE{name,
  security, passphrase}` → id; `NET_FORGET{id}`. Write capability of all of them: `net.configure`.
  `get` and watch return the records without `secret`. `SECRET{id}` returns kind and bytes to the
  sender id of a declared WLAN driver and to nobody else.
- *The passphrase* is bounded (8..=63 characters or 64 hex), turned into the network's key in
  settingsd, wiped; it is in no record, no log, no reply.
- *At rest*: a statefs prefix enrolled for record encryption; unavailable → not persisted, said.
- *The driver* follows `net.wlan.networks` and `net.wlan.join` by a watch, chooses with
  `nexus_wlan::control` (the user's choice if in reach, else the strongest known network with
  `auto`), asks for that network's secret, joins. It holds one secret at most and wipes it on leave
  and on radio off. Radio off is the ring's `stack_state` bit1 (RFC-0105), nothing else.
- *State record* (driver → apps; version 1): `radio:u8, state:u8, error:u8, band:u8, signal:i8,
  joined:u8 (index or 0xFF), count:u8 (≤ 32), generation:u32`, then per network `name_len:u8,
  name[32], signal:i8, security:u8, flags:u8` (1 known, 2 joined, 4 auto, 8 5 GHz; `security` 0 = listed, but
  no way we join it). Networks with an
  empty name are not listed; one entry per (name, security), the strongest.
- *App-facing wire* on the events pair of the driver's route row: `STATE{part:u8}` → a part of the
  record; `SCAN` → `OK`|`BUSY`; one edge notify when `generation` moves. No policy is asked: the
  route is the right, and the route's permission is ceiling-gated to `settings` and `shell`.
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
- *Security kinds joined*: WPA2 with CCMP, with protected management frames when offered; SAE (P6).
  Open networks only by the user's explicit choice, never `auto`. TKIP and WEP: listed, not joined.
- *Lines*, classes and counts only: `wifid: scan done (n= bands= ms= points= radar= stops=)`,
  `wifid: scan heard (band= ch= dbm=)` for the strongest of a band,
  `wifid: join (sec= band= dfs=)`, `wifid: joined (ms=)`, `wifid: join failed (reason=)`,
  `wifid: link down (reason=)`, `wifid: address from profile`.

## Invariants

A passphrase exists in the page, one request and one derivation. The driver holds
one network's secret while it uses it. No log line and no app record but a name field carries a
name; nothing carries an access point's or the station's address. Every transmit is inside the rules.

## Failure model

- settingsd does not answer: the driver keeps the radio off (`held`), as the stack does for the cable.
- The secret is refused or missing: the network is not joined, the record says `wrong-key` or `refused`.
- The key handshake fails after a good association: `wrong-key`; no automatic second try with the
  same secret until the user or a new scan names the network again.
- A record that does not parse: app-host drops it, keeps the last one and says so once.
- The driver ends: the record is gone with its endpoint, the surfaces show `absent` until the next one.

## Security

The driver is compromised by a frame → it leaks at most the joined network's key, never
a passphrase or another network's key; it can push a malformed record, which app-host bounds. Tests:
`test_reject_unprivileged_wifi_join`,
`test_reject_secret_read_from_a_sender_that_is_not_the_wlan_driver`,
`test_reject_secret_in_get_or_watch`, `test_reject_passphrase_in_log` (a canary passphrase, name and
address through the whole host path), `test_reject_network_name_beyond_32_bytes`,
`test_reject_scan_while_one_runs`, `test_reject_transmit_without_a_country`,
`test_reject_probe_on_a_radar_channel_before_a_beacon`, `test_reject_channel_outside_the_country`,
`test_reject_radio_frame_outside_the_rules`.

## Proof

Host: settingsd's gates, the canary test, the record codec, `control`'s choice. QEMU: the
simulated radio (`SELFTEST: wlan sim join ok`, the page goldens against live events, the switch in
one surface moving the other two). Board: TASK-0249 P3 and TASK-0378's gates.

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
