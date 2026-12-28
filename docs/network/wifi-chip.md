---
schema: 1
title: "The WiFi chip: its driver, its bus, its firmware"
role: guide
subsystem: networking
sources: [source/drivers/net/wifid, source/drivers/sdio/sdhostd, source/libs/nexus-driverkit/src/sdio, source/drivers/storage/sdhci/src/sdio, resources/firmware/wlan]
contracts: [RFC-0135, RFC-0106, ADR-0114, ADR-0116]
verified: 2026-12-28
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# The WiFi chip: its driver, its bus, its firmware

> **Use this when** you work on the WiFi chip's host side, on the SDIO transport under it, or add a
> firmware version.
> **Read next** — [wifi.md](wifi.md) (the layers), [wifi-radio.md](wifi-radio.md) (radio, scan),
> [wifi-packets.md](wifi-packets.md) (a network, its packets), [authority.md](authority.md),
> [../testing/layers.md](../testing/layers.md), the measurements under
> `docs/board/measurements/2026-12-22-wifi-sdio/`, `2026-12-23-wifi-public-firmware/` and
> `2026-12-26-wifi-driver-from-the-desk/`

## The driver's process

`wifid` opens the function, starts the chip and then has one pass, run behind every wake: take the
completions that came, read what the chip has waiting, send what the stack has, arm the interrupt
again. It wakes for the doorbell, the stack's ring, a request and one deadline. No deadline is judged
while a read is out.

- **It recovers nothing.** Whatever goes wrong ends the process with the reason in one line. init
  starts it again, its open resets the chip: one way to a running chip instead of two.
- **The host service's death is an event**: the doorbell's last sender is gone, the receive ends
  (`wifid: ends (the bus is gone)`).
- **Asking for the counters waits for the chip**: `STATS` is answered once the firmware answered its
  first command. The board harness ends both services and waits for that
  (`SELFTEST: wlan driver restart ok`).

`sdhostd` finds its hosts in the page init granted (every one is reset, only the one with a function
is used), brings them up through socd — which takes the chip's supply away and gives it back, the
one reset its bus interface has (RFC-0106) — and claims the page after both resets read back. Only
then does it name memory. For the change to 1.8 V the clock really stops for 10 ms; a host that
keeps it on leaves the chip deaf until its supply was off. Then the clock runs for 1 ms before the
next command. `missed=1` now and then ends nothing.

| Line | Says |
|---|---|
| `init: sdio plane from tree (base= pages= irq= hosts= unbound=)` | the page, its lines, how many hosts lie in it |
| `sdhostd: ready (hosts= fn= id= mode= mhz=)` | the card behind the host, as it runs |
| `sdhostd: open (fn= block= id= handed= missed=)` | a session begins on a chip that just started |
| `sdhostd: stats (…)` | the counters of the open session (RFC-0135) |
| `wifid: firmware up (version= cut= ms=)` | the image runs, the receive side is open |
| `wifid: radio up (paths= no-balance= no-predistortion= ms=)` | the radio holds a frequency and is calibrated; how many paths a calibration failed on |
| `wifid: ready (first event ms=)` | the firmware made this a station and said so |
| `wifid: scan done (n= bands= ms= points= radar= stops=)` | networks, bands, time, access points, those on a radar channel, channels visited |
| `wifid: scan heard (band= ch= dbm=)` | the strongest access point of a band |
| `wifid: scan failed (stops= ms=)` | the firmware gave the scan up |
| `wifid: stats (…)`, `wifid: packets (…)` | what came from the chip and how long the bus was busy (`bus_us`); the network's packets |
| `wifid: join (sec= band= dfs=)`, `joined (ms=)`, `join failed (reason=)` | an attempt and its end |

No line holds a network's name or an address.

A driver that ends says why in `wifid: FAIL (step=chip why=…)`. A firmware that stopped explains
every other error: `Halted(number)` takes its place (4096 = the chip's DMA part).

## How the chip code reaches a register

`bus::Io` reads like register work: one call an access. What runs are sequences: writes, masks and
waits gather until a value is needed or 128 operations are full. Up to running firmware that is
about 1,000 accesses in 52 pairs of notifies, against the model chip.

- **Before the power is on** the chip answers single bytes only (CMD52). Every register goes
  through a window of the bus interface: address, data, command, ready bit.
- **After it** a 32-bit access goes to the register's own address. A write of 8 or 16 bits still
  takes the window.
- **A transfer above one block goes out in whole blocks.** Its address says what was filled up, not
  its length: bit `0x20` at `0x1001` asks for that. The other form there stops the firmware.

## From reset to running firmware

`wlan_chip::start` does this, in this order:

1. **Identify**: the chip's cut, and that its power is off. A chip an earlier driver left on is
   refused (`StillOn`); the host resets the function at every open.
2. **Admit the image**: its SHA-256 is listed for this cut, its header fits its size. A refused
   image leaves the chip off.
3. **Power on**: supplies, the radio die, the clocks.
4. **Prepare**: the chip's buffers, its flow control, its processor in download mode.
5. **Download**: the header (112 bytes on the bus), then packets of at most 2,020 bytes. The chip
   has 640 pages of 64 bytes; 16 packets go in one sequence, then the free pages are read.
6. **Ready**: the chip names its state; anything but "ready" comes back by its name
   (`download::State`).

A host test compares steps 3 and 4 with the stock driver's recorded writes. What is left out has
its reason there (`left_out` in
`source/drivers/net/wifid/chip/tests/bringup.rs`).

## What the chip sends

A read carries several packets, each at a multiple of 8 with its own descriptor: frames, the report
on a received frame, events of the firmware. `wire::received` takes a read apart and ends it at the
first length that does not fit. `wire::Event::parse` knows the events the driver uses; any other is
returned as unknown with its three numbers.

## Firmware and licences (ADR-0116)

- The published image lies unmodified in `resources/firmware/wlan/` with its licence and a
  provenance row; `just firmware-provenance` holds it to its hash.
- A new version is a new line in `image.rs` (`LIST`) and in that README, never a swapped file.
- Files derived from the openly licensed driver of the chip family live in `wlan-chip` alone
  (BSD-3-Clause) and name their source file and commit in the head. Its tables lie as numbers in
  `chip/tables/`, made by `tools/gen-wlan-tables.py` and held to their hashes by the same gate.

## Tests

```bash
cargo test -p wlan-chip            # recorded bring-up, download, codec, the radio, rejects
cargo test -p nexus-driverkit sdio # the transport, both sides
cargo test -p storage-sdhci        # the recorded card start, the controller
cargo test -p sdhostd              # the page's hosts, sessions, resets, what a death leaves
cargo test -p wifid                # the driver's pass, a scan, a network joined, how it ends
scripts/check-wlan.sh              # a board log: the start, the scans, both services killed and back
```

**Try a change on the real chip first**: `run.sh` in the last measurement above runs the driver on
the desk against it.

The model chip (`wlan_chip::model`) answers what was measured and asserts what the real one cannot
forgive: CMD53 before the power is on, a wrong length in an address, more packets than pages.
