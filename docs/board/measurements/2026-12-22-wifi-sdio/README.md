<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# 2026-12-22 — the WiFi function on the stock system: the SDIO bus, the firmware, one join (TASK-0248 P0)

Status: **measured on the stock system over adb (root), associated with the desk's network.** Two
recordings: the driver module reloaded once with events only, once with every SDIO command and its
payload. The board's own system was not involved.

## Question

1. Which chip and SDIO function, at what clock, width and signalling.
2. Who runs the 802.11 join and the key handshake: the chip (fullmac) or the host (softmac).
3. Which firmware the chip gets, from where, how long the download takes.
4. The timeline from the card's reset to a lease, and what an idle associated link costs.
5. The recorded command sequence TASK-0248 P1 replays on the host.

## Instrument

- `/sys/bus/sdio/devices/*`, `/sys/kernel/debug/mmc1/ios`, `/proc/interrupts` (the host's line 100),
  the module's parameters, the kernel log.
- Kernel events `mmc/*` and `cfg80211/*` (`/sys/kernel/tracing`), no overrun, around
  `modprobe -r` / `modprobe` of the vendor driver.
- `sdrec.c` (this folder): a passive probe on the `mmc_request_done` tracepoint, built on the board
  against its own kernel headers. It copies each finished request of `mmc1` (time, opcode,
  argument, response, error, payload) into memory and changes nothing. 0 records lost.
- Unloading the driver removes the card, and the bus finds it again by itself: CMD0, CMD5, CMD11,
  CMD3, CMD7. The second recording therefore starts at a true enumeration. Times below are
  milliseconds after that CMD0 unless a row says otherwise.

**Privacy.** The raw recording held the station's address, the access point's address, the network's
name, frames of the key handshake and the installed keys. It was read by scripts that print counts,
and deleted. What is in this folder:
- `bringup-commands.txt`: every command from CMD0 to 710 ms. Firmware packets are a length and a
  digest. Checked before it landed: neither the station's nor the access point's address occurs in
  it, as a byte string or byte by byte over successive reads; the station's address first crosses
  the bus at 1037 ms.
  A 4-byte CMD53 read shows the value of the access BEFORE it (found 2026-12-23: the probe reads the
  buffer before the data is in memory; `sdrec.c` syncs it since then); addresses, lengths, writes and CMD52 are as they were.
- `setup-registers.txt` (2026-12-24): the register work after the firmware's second start and the
  opening of the receive side, one access a line, without the tables loaded between the two. No
  value of the chip's identity store is in it.
- `voltage-switch.txt` (2026-12-25, `vsrec.c`): the host's registers, the GPIO levels and the pads
  while the bus changes to 1.8 V. Registers of the host only, nothing of the card but its answers
  to CMD0, 3, 5, 7 and 11.
- `channel.txt`: from 117 ms to the end, the KIND of every packet on the chip's command and event
  channel with its length and time. No contents.

## Results

### The function and the bus

| item | value |
|---|---|
| SDIO function | vendor `0x024c`, device `0xb852`, class 7, one I/O function (CMD5 answers OCR `0x90ffffff`), CCCR rev 3 / SDIO 3.0 |
| bus | SDR104, 1.8 V, 4 bit, 208 MHz asked, **187.5 MHz actual**; tuning runs in the stock host driver; host uses ADMA |
| enumeration | CMD0, CMD8 (times out: not a memory card), CMD5 ×2, CMD11 (1.8 V), CMD3, CMD7, then CCCR/CIS by CMD52; **31 ms** to the first function register |
| function setup | block size 512 (`0x110/0x111`), I/O enable (`0x2` = 2), interrupt enable (`0x4` = 3) only at 448 ms |
| data path | CMD53, function 1, incrementing address. Chip registers at their own address, the baseband's at `0x10000 + register` (corrected 2026-12-26); the function's own at `0x1000`; an indirect window at `0x1040..0x1048` until the card is powered; transmit queues at `0x1c000`; receive queue at `0x1f00`, its state (28 bytes) at `0x1110` |
| commands per bring-up | 15,260 until the second firmware download has ended, 64,717 until the lease: almost all are 4-byte register accesses |

### Softmac: the host runs the join

- The vendor driver on the host builds and parses the frames: `issue_auth`, `issue_assocreq`,
  `OnAuthClient`, `OnAssocRsp` are functions of the module, and its log names each step
  (`start auth`, `auth success, start assoc`, `assoc success`).
- The key handshake runs in `wpa_supplicant`; the four EAPOL frames pass through the host, and the
  keys reach the chip by `rdev_add_key` followed by two commands on the channel.
- Beacons and probe responses arrive at the host as raw management frames (`RX type 0`).
- The open driver for the same chip family (PCIe and USB; it has no SDIO part) depends on the
  kernel's 802.11 stack and is licensed GPL-2.0 OR BSD-3-Clause.

### Firmware

| item | value |
|---|---|
| source on the stock system | an array inside the driver module (`…_u2_nic`, 276,544 bytes: the chip is cut B; corrected 2026-12-23, this row named the array for cut C), **not** a file under `/lib/firmware`. The files there belong to the PCIe/USB driver of the family; parts of their code are identical, the images are not |
| what the chip gets | one 88-byte header command, then 139 packets of at most 2,020 bytes behind a 24-byte descriptor (2,048 with it): **275,360 bytes**, sha256 `08b02320c2889ff66c39daf34a9e79e59f90e304c6d7782003d0c22ca64f4770` |
| header | version words 0.29.105.10, build year 2025 (corrected 2026-12-23) |
| sections | 259,104 + 14,208 + 2,048 bytes = the 275,360; in the third, bytes 448..960 are the first of two signature sets that stand behind it in the array. Built that way from the array, the digest above comes out |
| downloads | **two** of the same image per bring-up, at 117–157 ms and at 575–616 ms, 40 ms each (6.8 MB/s) |
| after it | 87 ms of polling, then two 1,184-byte calibration parameter commands at 794 ms and 877 ms |

### Power

Read 2026-12-23 from the running tree, the pad and GPIO registers and the kernel log; nothing written.

| item | value |
|---|---|
| supply of the chip (WiFi and Bluetooth half) | GPIO 67 (bank 2, line 3), driven high |
| enable of the WiFi half | GPIO 116 (bank 3, line 20), driven high; the wake pad beside it is GPIO 66. **It resets nothing on the bus**: low for 20 ms, the selected chip answers CMD52 while it is low and after (`pwrtest.c`, 2026-12-25) |
| what resets the bus interface | the supply: GPIO 67 low for 100 µs, then 10 ms on, enable, 20 ms — the chip no longer answers CMD52 (-110) until it is enumerated again |
| level of the bus | the 1.8 V rail of the power chip's third converter, always on: the host's signal supply too |
| pads | the bus, GPIO 15..20: `0xd041` each (function 1, pulled up); GPIO 67 `0xc440`, GPIO 116 `0xd040`, GPIO 66 `0xb020` |
| order | supply on at 44.5 s, the radio's sequence at 58.215 s, the bus starts at most 26 ms later |
| the host's base clock | 375 MHz; transmit delay code `0x8f`, tuning windows [0,77) [84,109) [142,255), code 198 chosen |

The hold between supply and enable was not measured: seconds pass there on the stock system. Ours
is chosen (`wlan-vmmc`, `wlan-pwrseq` in `config/board/bpi-f3/board.dts`), and so are our 10 ms
without the supply: 100 times what the measurement needed.

### The change to 1.8 V

Read 2026-12-25, after our first board cycle left the chip in the middle of it (`SwitchEnd`).

| step | the stock host |
|---|---|
| before | 1.8 V signalling and the asynchronous interrupt are set in `0x3c` before CMD11; the clock runs on demand (`0x108` = `0x75090400`, bits 11 and 12 clear) |
| CMD11 | the card answers, CMD and DAT0-3 are low 9 µs before the command is reported done |
| clock off | `0x2c` = 0, 1.3 ms after the answer, for 13.0 ms |
| clock on | `0x2c` = `0xd543`, then `0x108` = `0x75091c00`: only now is the clock kept on without a command |
| card ready | DAT0 and CMD high at the latest 15 µs after the clock |
| after | 1.2 ms later bits 11 and 12 are cleared again, then CMD3 |

A host whose bits 11 and 12 stay set never stops the clock: the card then waits for the stop, holds
its lines, and answers no command until its supply was off.

### Timeline

| step | time |
|---|---|
| CMD0 → first function register | 31 ms |
| → first download starts / second ends | 117 ms / 616 ms |
| → **the chip's first event on the channel** | **1,244 ms** (the reference for TASK-0248 P2's 120 %) |
| scan (all channels, both bands) | 4,352 ms |
| join asked → auth sent | 338 ms and 314 ms (two joins): channel switch and calibration |
| auth → answered | 2.4 ms and 3.4 ms |
| assoc → answered | 3.2 ms and 33 ms |
| EAPOL 1/4 → 4/4 | 14 ms and 18 ms |
| join asked → keys installed | 468 ms |
| join asked → lease | at most 818 ms (the address was polled every 200 ms) |

### An idle associated link

| sample | interrupts/s | packets |
|---|---|---|
| 15 s | 358 | 58 |
| 12 s | 348 | 15 |
| 10 s | 356 | 12 |
| 12 s, 10 s, 10 s | 4,193 / 3,694 / 1,619 | 7 / 16 / 14 |

The floor is **about 350 interrupts/s for one packet a second**: 306 CMD53/s, all register accesses.
The cause of the three high samples was not measured; a background scan is likely. The driver's power-save mode is on
(`rtw_lps_mode=4`, `rtw_ips_mode=5`), the radio's sleep state itself was not read.

## Verdict

1. **Softmac.** TASK-0249 has to bring an 802.11 station: scan, authentication, association, the
   WPA key handshake, rate selection and the chip's radio calibration, none of which the chip does.
   The estimates of TASK-0248 and TASK-0249 were made without knowing this.
2. TASK-0248 P1's subject is right and its reference exists: enumeration, function setup, download
   and the command/event channel, in `bringup-commands.txt` and `channel.txt`. A replay is byte-exact
   for registers and lengths; firmware packets compare by digest.
3. The bus is chatty by design of the vendor driver, not of the chip: 4-byte accesses one by one.
   0 empty wakeups on an idle link (TASK-0249 P3) is far below the stock floor of 350 interrupts/s.
4. **Open for P2:** the firmware's provenance. The image is part of a driver module under a dual
   MIT/GPL notice; no separate licence for the image was found on the system.
