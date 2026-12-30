---
schema: 1
title: "The WiFi chip in a network: joining, keys, packets"
role: guide
subsystem: networking
sources: [source/drivers/net/wifid/chip/src/transmit.rs, source/drivers/net/wifid/chip/src/association.rs, source/drivers/net/wifid/chip/src/model/network.rs, source/drivers/net/wifid/src/path.rs, source/drivers/net/wifid/src/can.rs, source/drivers/net/wifid/src/air.rs, userspace/nexus-wlan/src/traffic.rs]
contracts: [RFC-0105, RFC-0137, ADR-0115]
verified: 2026-12-29
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# The WiFi chip in a network: joining, keys, packets

> **Use this when** you change what the chip is told about a network, or how a packet goes through it.
> **Read next** — [wifi.md](wifi.md) (who decides), [wifi-chip.md](wifi-chip.md) (the driver, the bus),
> [wifi-radio.md](wifi-radio.md), the recording in
> `docs/board/measurements/2026-12-26-wifi-join-on-the-bus/`

## Who does what

The station decides and says `Action`s in an order; `wifid` (`air.rs`) carries them out on the chip in
that order. The chip numbers nothing and decides nothing: it repeats a frame until it is confirmed,
gathers frames, and enciphers data.

| Work | Where |
|---|---|
| frame numbers, packet numbers, the order of what comes in | `nexus_wlan::traffic` |
| enciphering data, both ways | the chip, with the key its table names |
| enciphering management frames | `path.rs`: the chip leaves them to software |
| what this radio can do, as the network is told | `can.rs` |

## The last look at the rules

`Air::may_send` stands in front of every frame: the station's rules allow the channel the radio is
on, and no scan has the radio away from the network's channel (`test_reject_send_while_away`). The
driver keeps its own copy of the rules (`Action::Rules`); a frame they refuse is counted (`lost=`)
and never reaches the chip (`test_reject_radio_outside_the_rules`). Before a scan, another channel,
another network or another pair key the driver waits until what it gave the chip has left. The link
opens the same way: only when the chip has answered every command, so no packet meets a key still on
its way.

## What the chip knows of a network

`association::Member` tells it, by commands in the stock driver's recorded order: how this station
sends, that it joined, its row in the table of addresses, the rates to choose from, that missed
beacons are reported. The host tests compare the words with the recording.

- **A key** lies in a table of its own; the row of addresses says which one a frame with that index
  uses. The pair key has place 0. Of the group's keys two are held: while the network changes over,
  both open frames.
- **Leaving takes all of it back**: the keys, the rows for gathered frames, the network's address.
- **Missed beacons** come as an event. The station then asks the access point before it leaves it.

## A frame on its way out

48 bytes stand before each frame (`transmit::About`): its channel in the chip, length, number, the
lowest rate, the key's place, whether it may be gathered.

- Up to 32 frames go down in one sequence. The driver sleeps while it runs.
- The chip has 1,672 pages of 64 bytes; a frame takes `2 * ceil(bytes / 128)`, its 48 bytes and the
  cipher's check included. And it has 112 descriptors for packets that wait; the driver uses 96. The
  host counts both and never sends without room: the frame stays in the stack's ring, which is how the
  stack hears that the air is slower than it is. The chip says only how many pages are free, so which
  frames left is worked out queue by queue, never more than did: one packet too many stops the
  firmware (`never_more_frames_wait_in_the_chip_than_it_has_descriptors_for`).
- **Without room** the driver looks once a millisecond until there is some: the one place where it
  asks instead of being told.
- Management frames have a channel of their own; frames of the key handshake go at the lowest rate.

## A frame on its way in

The chip says how many bytes wait; one read takes up to 64 KiB of them. With more waiting (seen in a
burst, 65,658) a read may end inside a packet: its first part is kept and the next read brings the
rest. **Until all it spoke of was read the chip says nothing new**, no length and no interrupt
(measured 2026-12-27). The driver therefore reads the rest at once and arms the interrupt behind the
last read. A number no chip has memory for (1 MiB and more) ends the driver.

The chip says of each frame whether it opened it. One that is protected and was opened by nobody goes
no further (`closed=`). The library puts gathered frames back in order, drops repeats and hands an
Ethernet frame to the stack's ring.

| Counter of `wifid: packets (…)` | Is |
|---|---|
| `tx`, `rx` | the stack's frames that were sent, those that were handed to it |
| `batches`, `looks` | sequences with frames, looks for room |
| `unsent`, `drop_nobuf` | the stack's frames without a network, frames without a buffer of the stack |
| `repeats`, `late` | the same frame again; it came after its place in the order was given up, or again after it was handed on. Many of both = the access point does not hear our confirmations |
| `missing` | a gathered frame that did not come before its place was given up. As many `late` ones = we do not wait long enough |
| `closed`, `dropped`, `refused` | no key opened it; its packet number or a missing part; not of this network |
| `lost` | the station's own frames without a channel, room or key |

## Tests

```bash
cargo test -p wlan-chip --test network   # words against the recording, keys, room, every length
cargo test -p wifid join                 # the driver, the model chip and a modelled access point
```

The second one is the whole way without a radio: join, a lease's frames, new keys, gathered frames, a
scan in between, a chip that is full, an access point that vanishes, off and on again. The model chip
has no cipher; the test brings one and takes the key from where the chip finds it.
