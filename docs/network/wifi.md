---
schema: 1
title: "WiFi: the layers and the station"
role: guide
subsystem: networking
sources: [userspace/nexus-wlan]
contracts: [RFC-0135, RFC-0136, RFC-0137, ADR-0114, ADR-0115]
verified: 2026-12-24
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# WiFi: the layers and the station

> **Use this when** you work on joining a network, or want to know which layer a change belongs to.
> **Read next** — [wifi-chip.md](wifi-chip.md) (the chip, its driver, its bus, its firmware),
> [authority.md](authority.md), [../testing/layers.md](../testing/layers.md)

## Shape

The board's chip is a softmac on an SDIO bus: it sends and receives frames, everything above that
is ours. Its SD host shares one page of registers with the microSD host, so one service owns both
(ADR-0114) and the WiFi driver is that service's client.

| Layer | Crate | Knows |
|---|---|---|
| the SD controller and the card behind it | `storage-sdhci` (`sdio`) | commands, timing, voltage; no function's registers |
| the transport between the two processes | `nexus-driverkit` (`sdio`) | sequences of register work in a shared ring (RFC-0135); no chip |
| the page of both SD hosts | `sdhostd` (`source/drivers/sdio/sdhostd`) | the machine's hosts out of the tree, their power and reset, one session per function; no chip |
| the 802.11 station | `nexus-wlan` (`userspace/nexus-wlan`) | networks, keys, the country's rules; no chip, no bus, no board |
| the chip's host side | `wlan-chip` (`source/drivers/net/wifid/chip`) | this chip's registers, firmware, commands and events; no endpoint, no service |
| the chip's driver | `wifid` (`source/drivers/net/wifid`) | the process around the chip code: one pass, one deadline, its death |

Another chip replaces the last two rows, another board's controller the first. The station stays.

## The station

`nexus-wlan` is a library of state machines: events and an instant go in, actions come out. It
sends nothing, waits for nothing and asks no clock, so it runs whole on the host.

| Module | Does |
|---|---|
| `control` | which network: the user's choice, else the strongest known one; its own scans and their gaps; what became of an attempt |
| `record` | the state record the surfaces read (RFC-0136) |
| `station` | one attempt to join, and the connection that comes of it |
| `rsn` | the key handshake, from the network's key to the keys the chip installs |
| `receive` | order of received frames: repeats out, aggregates in order, packet numbers checked |
| `data` | 802.11 frames to Ethernet frames and back, in place |
| `scan`, `regulatory` | what was heard, bounded; where the radio may send, and how strong |

A chip whose firmware joins by itself links `control` and `record` alone.

**What a driver does.** It carries out `station::Action` in its order, hands every management frame
and every key frame to `Station::handle`, and calls it again at `next_deadline`. It holds its own
copy of the rules (`Action::Rules`) and asks it before a frame or a channel reaches the chip: the
second of the two gates. `model/src/radio.rs` is such a driver in 400 lines.

**What the station refuses.** A key a second time, a forged goodbye on a network with protected
management frames, a frame in the clear on an encrypted one, a repeated packet number, an
aggregate that is a plain packet relabelled, a frame on a channel the country does not allow. Each
has its `test_reject_*`.

**Why a join failed.** Our proof went out and nothing valid came back: the key is wrong
(`WrongKey`), and it is not tried again before the user changes something or asks for a scan. No
answer at all is `Timeout`, a "no" of the access point is `Refused`, a channel the rules close is
`Rules`.

**Its proof.** `nexus-wlan-model` is an access point, a radio and an air that loses, repeats and
delays, under a clock that is a number. The access point's side of the handshake is written on its
own; that both agree with the rest of the world is proven by a handshake recorded from an
independent implementation (`userspace/nexus-wlan/tests/vectors/`) and the standard's published vectors.

## Tests

```bash
cargo test -p nexus-wlan           # vectors, elements, rules, order, control, the handshake
cargo test -p nexus-wlan-model     # joins, losses, forged frames, against the access point
```
