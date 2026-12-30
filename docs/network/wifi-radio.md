---
schema: 1
title: "The WiFi radio: channels, calibration, limits, a scan"
role: guide
subsystem: networking
sources: [source/drivers/net/wifid/chip/src/radio, source/drivers/net/wifid/chip/src/scan.rs, source/drivers/net/wifid/chip/src/reception.rs, source/drivers/net/wifid/src/air.rs, tools/gen-wlan-tables.py]
contracts: [RFC-0136, ADR-0115, ADR-0116]
verified: 2026-12-29
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# The WiFi radio: channels, calibration, limits, a scan

> **Use this when** you change how the chip's radio is set, or how networks are found.
> **Read next** — [wifi-chip.md](wifi-chip.md) (the driver, the bus, the firmware),
> [wifi-packets.md](wifi-packets.md) (in a network), [wifi.md](wifi.md) (the station and its rules)

## The radio

`wlan_chip::radio` starts it, sets a channel, calibrates and holds the transmit limits.

- **Start**: tables for the baseband and both radio paths, chosen by the front end the factory
  wrote into the chip; then the antenna is given to WiFi alone.
- **Channel**: transmitting stops, the radio is set, the limits of the country for that channel are
  written, transmitting starts again. `tune` says whether the radio holds the frequency.
- **Calibration**: offsets, the balance of the two mixer halves, the amplifier's bend. It works on
  signals the chip sends to itself. Its last part sends real packets to measure the power:
  only with `may_send`, and `wifid` never says so before it is to join a network.
- **Power**: the chip measures what it sends and follows. On a new channel it starts 16 dB low and
  comes up; back on one it settled on before a scan it starts from there. The firmware ends this
  control whenever it changes the channel, and the chip then sends with the value it started from: so
  `hold_power` makes that the settled one before a scan in a network. Without it the station was 25 dB
  too quiet at every stay at home
  (`docs/board/measurements/2026-12-29-wifi-scan-while-joined/`).
- **Limits**: the lower of the table's and the rules' (`Allowance`). A country or a channel the
  table does not know gets the world's value.

- **What fails is said, not hidden**: a calibration that fails on a path leaves that path without the
  correction and is counted in `wifid: radio up`. On the reference board none fails.

**It is held to the reference.** The code is derived from an openly licensed driver, so a test runs
both on the same made-up registers: every write and every command is the same, in the same order,
in 12 cases (countries, front ends, bands, widths). `chip/oracle/` makes the reference's side.

## A scan

The firmware goes over the channels by itself; the host gives it the list, takes the beacons and is
told of each channel and of the end. It listens on each for 120 ms and sends nothing, on no channel:
it asks nobody. `wifid` cuts the list to what the rules let it listen on. The station's `control`
says when: at once, then after 5 s, 10 s, up to 80 s while no network is joined. After a loss a look
at the few channels the network stood on runs beside them, every 3 s for ten minutes
([wifi.md](wifi.md)). While one is joined, only
the user's wish starts a scan. The radio then goes back to the network's channel behind every other
stop and stays there for 45 ms, so the connection rests for one stop (at most 150 ms) and not for
the scan. The firmware tells the access point of each absence and says when it is where; the driver
hands over frames only while it knows the radio is at home (`air/scanning.rs`), the others wait in
the stack's ring. Such a plan has more stops than one command holds: the driver gives it in two. A
new channel, network or key, a goodbye and an answer in a handshake end the scan first. Its line says
what the connection had of it: `wifid: scan home (stays= of= named= away_ms=)`, the stays at home,
whether the firmware has a word of its own for them, and the longest time away. When it is over the
driver tells the access point that the station is here.

A network the user taps and nobody heard is looked for first: the connection stays until the scan
found it, and if it did not, the record says `not-in-reach`.

A beacon waits for its report, which carries the same small number: how strong it was, and at the
newer rates the channel. For the oldest rates it is the channel the scan is on. A frame without a
report is counted (`unreported`) and dropped.
