<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# 2026-12-23 — the public firmware on this board's WiFi chip (TASK-0248 P1)

Status: **measured on the stock system (kernel 6.6.63) over adb (root).** The public,
redistributable image runs on this chip over SDIO: first event, scan, join, traffic.

## Question

1. Does the firmware image that is published for this chip's PCIe and USB variants, under a licence
   that lets us ship it, run on the SDIO variant on this board?
2. If so: which one, and is anything lost against the image in the stock driver?

## Instrument

- The stock driver module with another image in the array it downloads from. The array of the other
  chip cut, unused here, gives the room; the array's symbol and its length point there.
- `sdrec.c` (`../2026-12-22-wifi-sdio/`): every download is compared packet by packet with the
  images, on the board. A test counts only when the packets on the bus are the image's.
- `fwswap.c` (this folder): puts an image into the module's own array between the first and the
  second download, because the stock driver does not go on after a first download of another image.
- Two controls: the unchanged module, and an image emptied except for its first and last 4 KiB.
- The device manager reloads the stock module when the card comes back; its queue is held meanwhile.

**Privacy.** Names, addresses and register contents were masked or left out on the board. Every
recording and every test module was deleted there; the stock system runs its own module again.

## Result

| image | bytes | full packets on the bus from it | chip's status after the download | second download with it |
|---|---|---|---|---|
| stock, version 0.29.105.10 (2025) | 276,544 | 135 of 136 | ready after 59 ms | scan (8 networks), joined |
| public 0.29.29.19 (2026) | 327,080 | **161 of 161** | **ready after 62 ms** | **scan (7), joined** |
| public 0.29.29.15 (2025) | 326,616 | 160 of 161 | ready after 63 ms | scan (8), joined |
| public 0.27.32.1 (2022) | 268,992 | 131 of 132 | ready after 59 ms | 2 networks, no usable link |
| emptied | 276,544 | — | refused, three attempts | — |

Counted are the packets of full size (2,020 bytes); the public image has 164 with the shorter last
one of each section. The packets missing from a count are the ones the driver puts together itself: the signature in the
security section. "Ready" is state 7 in bits 7..5 of the firmware control register.

Traffic to the desk over WiFi, three runs of 3 s each, with the stock driver:

| image | down Mbit/s | up Mbit/s | answer p50 ms |
|---|---|---|---|
| stock | 105.5 / 92.5 | 37.4 / 49.4 | 3.97 |
| public 0.29.29.19 | 79.8 / 80.8 / 84.1 | 29.4 / 47.6 / 38.3 | 3.98 |
| public 0.29.29.15 | 73.5 / 79.0 / 87.0 | 47.0 / 31.8 / 46.4 | 4.28 |

## What follows

1. **We ship the public image 0.29.29.19**: cut B, the normal type; 327,080 bytes, sha256
   `9c11d7c7cf296c6deea77377211ac969f4f1478fd503051cd75e5f60e80e0fc3`. No image leaves the stock
   system. Its header is 144 bytes (80 of them go to the chip), its three sections are 311,464,
   13,424 and 2,048 bytes, and it carries no second signature set: nothing has to be chosen.
2. The stock driver refuses it after a first download without another access to the chip: 4,262 bus
   steps after the download are the same as with its own image. That is the driver's own check; the
   version words in the header are not it. Our driver has no such check.
3. The rate below the stock image's is with a driver made for the other image. It says nothing about
   ours; the target stays the one in `../net-reference.toml`.

## Also read for the next phases

- **The chip's supplies and lines** (device tree): one 1.8 V regulator feeds the I/O (`vqmmc`, the
  third buck converter), GPIO 67 switches the module's power, GPIO 116 releases the WiFi part, the
  pad at register 0x10c is its wake interrupt. The host's functional clock is 375 MHz, two clocks and two resets.
- **A register access costs 17–25 µs in the stock system** from one completion to the next, a 2 KB
  read 34–50 µs.
- **The recorder shows a small read's buffer from before its data arrived** (the controller is not
  coherent and the probe runs before the unmap): the value printed at a 4-byte CMD53 read belongs to
  the access before it. The stock driver goes on with the right value. Lengths, addresses, writes
  and CMD52 are not affected. The chip itself needs no second read.
- **Under load the stock driver moves one frame per operation down** (p50 2,048 bytes, p90 3,584,
  most 56,320) with 1.6 other commands each, and 6.6 KB up (most 25,600) with 10.7 others. This is
  the bus work the first measurement found to be the limit.
- The desk's access point announces its country and offers no protected management frames; P6 needs
  another peer for those.

## The chip's interface on the bus

Read with the corrected recorder over one bring-up and join (control words only). All addresses are
function 1's. This is what the chip crate's host side is written from; no open source has it.

| what | how |
|---|---|
| a MAC register, 32 bits | CMD53 at its own address, 4 bytes |
| a MAC register, 8 or 16 bits, and every one before the power is on | the window: `0x1040` = address with bit 31 set, `0x1044` = data, `0x1048` = 4, 5 or 6 for a write of 1, 2 or 4 bytes, 8 for a read; done when bit 7 of `0x1043` is set. 12 bytes in one command once the power is on, byte by byte before |
| interrupt mask, status | `0x1100` (0x0001_0001 in operation: bit 0 receive), `0x1104`; bit 0 of the status = a receive waits |
| bytes waiting | `0x1108` |
| receive | CMD53 at `0x1f00`, the bytes waiting rounded up to whole 512-byte blocks above one block. Several packets in one read (156 of 210 reads), each at the next multiple of 8 |
| receive descriptor | 16 bytes, 32 with bit 31 of word 0; length = bits 13..0, shift = bits 15..14 (2 bytes each), type = bits 27..24 (0 a frame, 1 the report on a received frame, 10 an event of the firmware), driver info = bits 30..28 (8 bytes each) |
| free pages for a transmit | 28 bytes at `0x1110`; word 0 = 0x0020_0280 during the download, 0x0020_0688 after it |
| transmit | CMD53 at `0x10000`, channel in bits 15..12, length / 8 rounded up in bits 11..0; on the bus the length is a multiple of 8 up to one block, whole blocks above it |
| transmit descriptor | 24 bytes; 48 with bit 22 of word 0; word 0 bits 19..16 = the channel, bit 20 = firmware download; word 2 bits 13..0 = the packet's length |
| channels seen | 12 commands and download, 8 management, 0 data |
| a command | 8 bytes behind the descriptor: category bits 1..0, class 7..2, function 15..8, sequence 31..24; then the length with these 8 bytes |

## Limits

- An earlier reading of the same day put the images into the wrong array (cut C) and "joined" with
  all of them. The emptied image joined too, which is how it was found. Hence the packet comparison.
- Traffic runs are a level, not a distribution, on one evening's air, across two bands.
