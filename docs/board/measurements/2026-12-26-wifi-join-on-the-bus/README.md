<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# 2026-12-26 — a join on the bus, as the stock driver does it (TASK-0249 P3)

Status: **measured on the reference board under its stock system (kernel 6.6.63)**, two of the
answers confirmed with our own driver on the same chip. Read before the first transmit of ours.

## Questions

1. Which commands, registers and descriptors make a joined station, in which order?
2. How does a write above one block say its length, and why did the firmware stop on ours?
3. How are received packets gathered, and does the driver change that under load?
4. Why does a busy air wake our driver, and what does the stock driver do about it?

## Instrument

- `sdrec.c`: a module that copies every finished request of the card's bus with its bytes. It only
  listens. `run.py` on the board: leave, join, lease, 5 s quiet, 20 echoes, 8 MB down, 4 MB up;
  `peer.py` is the desk's end. One run, 18.6 MB, no record lost.
- `decode.py` read the recording **on the board** and printed it masked.
- For 2 and 4 our driver ran from the desk
  (`2026-12-26-wifi-driver-from-the-desk/`), with `busy.py` as the load in the air.

**Privacy.** The recording held addresses, a network's name and keys. It never left the board and was
deleted there. The bodies of the key and packet commands were not printed; addresses are left out
below.

## Result

### 1. The join (ms from the first authentication frame)

| ms | direction | what |
|---|---|---|
| 0 | out | authentication, channel 8 of the chip |
| 3.9 | in | its answer |
| 4.3 | out | association request |
| 12.8 | in | its answer |
| 13.3 | registers | `0xC6A0` = the association number; the four access classes `0xC350`–`0xC35C` |
| 13.9 | command | `1.5.2` how it sends, still the lowest rate (68 bytes) |
| 14.0 | command | `1.5.1`, 36 bytes: words 0, 3, 7 = `0x80`, `0x30000000`, `0x30000000` |
| 14.0 | command | `1.8.0` joined: `0x0600B000`, two empty words |
| 14.1 | command | `1.6.0` the address table: the network's address, the association number |
| 14.2 | command | `1.9.1` a packet the firmware keeps |
| 19.8 | in | key frame 1 |
| 20.5 | command | `1.0.1` `00ffff00 ffff0000` |
| 21.2 | out | key frame 2, channel 0, not encrypted |
| 24.7 | in | key frame 3 |
| 25.5 | out | key frame 4 |
| 26.9 | command | `1.0.1` `00ffff00 01ff0000` |
| 27–31 | registers | the port as part of a network: `0xC400` = `0x1E81C`, beacon and contention values |
| 28.2 | command | `2.1.0` the rates to choose from (24 bytes) |
| 29.6 | command | `1.9.1B` (72 bytes): in the public driver this number drops waiting packets; the beacon filter is `1.9.1E` |
| 32.7 | commands | `1.6.0` with the pair key's place, then `1.A.1` the key (40 bytes) |
| 33.2 | commands | the same for the group key |
| 33.6 | registers | `0xCE20` = `0x081644BE`, `0xCE24` = `0x10410` |
| 38.3 | out | the first encrypted packet |
| 45.2 | command | `1.C.0` after the network asked for gathered packets |

The answers to `1.8.0`, `1.6.0`, `1.9.1` and `1.A.1` come within 0.2 to 0.8 ms. Every command is
short, the longest 256 bytes.

**Leaving** is the same way back: beacon filter off, a deauthentication, `1.C.0` for each group of
gathered packets, for each key its place in the address table cleared and an empty `1.A.1`, the
tables as before a join, `1.8.0` with `0x04008100`, the address table without a network, the kept
packets deleted, `0xC400` back to `0xC004`.

**What stands before a packet** (48 bytes = 12 words; words 4 and 5 hold the packet's number once it
is encrypted):

| kind | channel | word 0 | word 3 | word 6 | word 7 | word 10 |
|---|---|---|---|---|---|---|
| management | 8 | `0x00488400` | sequence | `0x40040000` | 0 | 0 |
| key frame | 0 | `0x00408C00` | `0x2000` + sequence | `0x42040800` | `0x00800000` | `0x88000000` |
| data | 0 | `0x0040AC00`, `0x0040BC00` | `0x2000` + sequence | `0x42040800`, gathered `0x22000800` | `0x0080003F`, gathered `0x0080403F` | `0x88000000` |

Word 2 = the packet's length; for management also `0x00240000`. A report on what became of a frame is
asked for with word 7 = `0x90000000`, word 9 = `0x400` and a number in word 10.

### 2. The length of a write

| write | low 12 bits of the address | seen |
|---|---|---|
| up to one block (512 bytes) | the length in units of 8 bytes | 1,102 of 1,102 |
| above one block, `0x20` at `0x1001` set | **what was filled up to the block's end**, in units of 2 bytes; bit 0 changes with every such write | 458 of 458, 457 changes |

Word 1, bits 15 to 8, of the first packet: how many packets the write gathers (0 = one). Up to 32
were seen, 16 most often; 25,600 bytes the longest write. Each packet begins on a multiple of 8.

**So our stop of the morning is explained:** with that bit the chip takes the low bits of a long
write for what was filled up. Ours said a length there. Tried on the chip: the bit set and our long
command (a list of 38 channels, 1,100 bytes) in the second form: it is taken, the scan runs, no stop.
Both ways work; the driver goes the stock driver's way as soon as it sends data, because only that
one is proven for gathered packets.

### 3. Gathering of what comes in

The stock driver writes the two registers for it (`0x8900`, `0x8904`) at the start and never again,
not at the join and not under load. During the download: 3,226 reads/s, half of them 1,736 bytes or
less, the longest 19,743 bytes, half of the gaps 127 us or less. What units the registers count in is
not answered by this; it is a question of speed (P5).

Idle and joined the stock driver still sends 210 commands/s over the bus and 21 reads/s.

### 4. A busy air

`0xCE40` says for which packets the chip writes a report. The stock driver sets one bit more than the
reference and ours: `0x10`, only packets whose receiver is this station, a group or everybody. In 3 s
of quiet it got 32 reports for 32 packets of its own.

Our driver, 25 s with two scans, the desk sending 30 Mbit/s through the air:

| | without the bit | with the bit |
|---|---|---|
| bytes read | 145,784 | 20,624 |
| reads | 177 | 119 |
| networks / access points | 4 / 9–10 | 4 / 9–10 |
| frames without their report | 0 | 0 |

One run each. The bit is in the driver since. The number that counts, wakeups on our own system in a
busy air, comes with the next board cycle (without it: 1,500 a second).
