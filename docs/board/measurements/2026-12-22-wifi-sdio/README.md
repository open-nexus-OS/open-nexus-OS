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
| data path | CMD53, function 1, incrementing address. Chip registers at `0x10000 + register`; the function's own at `0x1000`; an indirect window at `0x1040..0x1048` until the card is powered; transmit queues at `0x1c000`; receive queue at `0x1f00`, its state (28 bytes) at `0x1110` |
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
| source on the stock system | an array inside the driver module (`…_u3_nic`, 276,472 bytes), **not** a file under `/lib/firmware`. The files there belong to the PCIe/USB driver of the family; parts of their code are identical, the images are not |
| what the chip gets | one 88-byte header command, then 139 packets of at most 2,020 bytes behind a 24-byte descriptor (2,048 with it): **275,360 bytes**, sha256 `08b02320c2889ff66c39daf34a9e79e59f90e304c6d7782003d0c22ca64f4770` |
| header | version words 0.21.105.10, build year 2025 |
| downloads | **two** of the same image per bring-up, at 117–157 ms and at 575–616 ms, 40 ms each (6.8 MB/s) |
| after it | 87 ms of polling, then two 1,184-byte calibration parameter commands at 794 ms and 877 ms |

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
