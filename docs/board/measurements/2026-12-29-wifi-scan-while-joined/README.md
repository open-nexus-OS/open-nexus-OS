<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# 2026-12-29 — a scan while joined: why the firmware stopped (TASK-0249 P5)

Status: **measured on the reference board's chip, driven from the desk under the stock system**; the
fault itself was first seen on the board (`wifid: FAIL (step=chip why=Chip(Halted(4096)))` in 3 of 5
scans while joined).

## Questions

1. Why does the firmware stop during a scan while packets go out?
2. What does the stock driver do when it scans in a network?
3. How many of the chip's pages does a frame take?

## Instrument

- `2026-12-26-wifi-driver-from-the-desk/` with `drive.patch`: a guest that joins, sends an echo every
  `DESK_EVERY` ms whatever comes back, and scans `DESK_SCANS` times. Each word of the scan is printed
  with the frames down and up since the last one, the free pages and the firmware's failure code.
  `sum.py` makes one line a scan. The repeats (`again`) are the router's: a frame it sent twice
  because it did not hear the chip's confirmation.
- `DESK_PATCH` changes one bit of the scan's stops, of the clear-channel rules or of the power
  control on the way to the chip; `snap` compares about 330 registers before the scan and in the
  standing broken state behind it. A register read counts only if the radio was at home before and
  after it.
- `DESK_SIZES`: with every queue held, one frame of each length goes down and the pages are read.
- For 2, the bus recorder of `2026-12-26-wifi-join-on-the-bus/`.

One run takes 30 to 45 s. **Not comparable with the board**: every access costs about a millisecond
over the desk's link, so a calibration takes 1.6 to 2.4 s here.

**Privacy.** The network's name and passphrase went from the board into the program's environment and
nowhere else. The recording never left the board and was deleted there.

## Result

### 1. The station was 25 dB too quiet at home

| step | finding |
|---|---|
| during a scan | frames go down, the pages do not come back: one frame leaves every 40 to 100 ms |
| the router | repeats nearly every frame: it does not hear the chip's confirmations |
| more than 96 packets inside | the chip's dispatcher runs out of descriptors, the firmware stops (4096) |
| after our own tune and calibration | everything that waited leaves at once |
| registers before and in the broken state | `0x5820` bit 31 and `0x5818` bit 28 are off: **the firmware switches the control of the transmit power off when it changes the channel, and does not switch it on again** |
| what the chip sends with then | the value the control was started from, `0x5818` bits 0–7 = `0xC0` = −16 dB; the control had settled on about +9 dB (`0x1C60`, top byte, quarters of a dB) |

Written over before the scan with the value the control had settled on (`Radio::hold_power`):

| | scans | stays at home | echoes back | fewest free pages of 1,672 | stops |
|---|---|---|---|---|---|
| before | 3 of 5 ended in a stop | – | – | below 1,300 | 4096 |
| after, one echo every 10 ms | 9 of 9 whole | 39 of 39 each | 98 to 99 % | 1,620 | none |

Between two stays the radio is away for 219 to 388 ms (desk).

**Measured and not the cause**: whether the stops away from home may send, hold what waits, or tell the
access point; the clear-channel rules; the clock that follows foreign beacons; the oldest rates; the
arbiter with the other radio on the antenna (all its registers are the same); the band, radio,
limits or reset part of a tune alone.

**The firmware's own frames.** Its code for a stay at home was 3. With the frames for "away" and
"back" given to it at the join (`Member::words`) it is 1: one of the two still does not go. The
driver says "here" itself when the scan is over, as the public driver does.

### 2. The stock driver does not use the firmware's scan

In a network it moves the radio itself: four foreign channels of about 120 ms, then about 420 ms at home,
the frames for "away" and "back" from the host. An echo every 10 ms: 1,035 of 1,035 came back, with
four pauses of 281 to 481 ms. Ours goes home behind every channel instead.

### 3. Pages

With `n` = the 48 bytes before the frame, the frame, and 8 more when the chip enciphers it: a frame
takes `2 * ceil(n / 128)` pages of 64 bytes. Exact for all 63 lengths measured, 78 to 1,434 bytes. The
driver had counted 2 more: it believed short frames gone that still waited, and handed the chip more
packets than it has descriptors for.

### 4. On the board (the same evening)

Our system, joined to the home network (5 GHz), eight searches: six from Settings, two begun by a tap on
the phone's hotspot. The desk sent an echo every 10 ms and noted each silence above 60 ms.

| | value |
|---|---|
| searches whole | 8 of 8, 39 of 39 stays each, 6.85 s |
| firmware stops | none |
| a silence, typical | 145 ms (142 to 146, the median of each search) |
| the longest of a search | 171 to 187 ms in 5 of 8; one single silence of 322, 326 and 344 ms in the other three |
| sending while it searches | 6 to 11 Mbit/s, 55 right before: the radio is at home for about 28 of 176 ms |

A phone's hotspot switched off twice: it said goodbye, the driver looked around (4.87 s) and was back at
home with an address 5.5 and 8.4 s after the hotspot's last packet. Switched on again and tapped: found by the
search, joined after 284 ms, an address after 1.1 s (the first DISCOVER found no answer, both times). A
hotspot that vanishes without a goodbye was not tried on the board.

## What would refute it

A stop with 4096 while the free pages stay above 1,600, or a scan on the board whose stays bring no
frames back although `0x5818` holds the settled value.
