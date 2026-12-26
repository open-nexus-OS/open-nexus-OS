<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# 2026-12-26 — our WiFi driver on the real chip, from the desk (TASK-0249 P2)

Status: **measured on the chip of the reference board while the stock system (kernel 6.6.63) ran.**
Our driver, unchanged, started the chip and its radio and listed the networks in reach. The board
cycle of the same day confirmed it on our own system.

## Question

The first board cycle of the radio was red: `wifid` ended five times with a part of the radio that
did not come up, and gave no more reason than that. Why, and does the rest of the way work?

## Instrument

- `drive/`: the driver crate as it is, on the desk. What it hands its transport goes to the board in
  frames of up to 128 operations.
- `sdlink.c`: a module for the stock kernel that runs those operations on the chip's function, in
  order, and answers with their values. `serve.py` passes the frames between it and `adb`.
- `run.sh`: one run. The stock driver goes out, the module in, and both back at the end. A run with
  one scan takes half a minute.
- Between two frames lie about 1 ms of USB. Times of the start are therefore ours only on the board.

**Privacy.** The driver's lines carry counts, channels and signal strengths. No name, no address and
no content of the chip's identity store was printed or kept. The stock system's list of networks was
cut to frequency and signal on the board.

## Result

### Why the radio did not come up

| step | found |
|---|---|
| what failed | the calibration unit: its registers, and a part of the baseband's, read 0 and take no write |
| since when | since the first long command to the firmware, the radio's own registers for path A (1,208 bytes, 1,536 on the bus). `SYS_FUNC_EN` (`0x0002`) goes from 3 to 2 in the same sequence |
| why | the firmware stopped: `0x0164` = 1, `0x016C` = `0x1000` (an error in the chip's DMA part), and took the baseband's release away. The error itself: `DMAC_ERR_ISR` = `0x100`, the host's dispatcher `0x8808` = `0x20`, more payload than announced |
| what was different from the stock driver | not the command and not its transfer (same address, same length, same content but for the sequence). One bit of the bus interface: `0x20` at `0x1001` |
| the bit off | no error; both commands, every channel and the calibration run |

The stock driver sets that bit too, but **after** these two commands: of all its commands only they
are longer on the bus than their address says, because a transfer above one block goes out in whole
blocks. Everything it sends later is short. Our list of channels for a scan is a long command as
well, so the bit stays off. What else it does is not known; the transmit path for data has to look
at it again (P3).

Refuted on the way: a lost first write to the calibration unit (writing again changes nothing), a
baseband register with another value (all of the stock system's values set, still silent).

### The whole way

| item | ours | stock system, same place |
|---|---|---|
| scan, all channels, both bands | 4,914–4,946 ms, 38 channels | 4,352 ms |
| networks / access points | 4 / 9–10 | – / 32 in three scans |
| of them on radar channels | 2 | 10 in three scans |
| strongest at 2.4 GHz (channel 11) | −71 to −73 dBm | −73 dBm |
| strongest at 5 GHz (channel 60, radar) | −68 to −69 dBm | −72 dBm |
| frames without a report, damaged reads | 0, 0 | – |

Three runs, five scans. The stock system's values are the strongest of three scans.

### What the desk shows and the board does not

From the desk the correction of the amplifier's bend fails on path B on every 2.4 GHz channel tried
(1, 7, 13): the chip hears itself with 142 of the 170 the source asks for. At 5 GHz (36, 100, 157) and
on path A it works, and Bluetooth of the stock system is not the reason (the same with its adapter
off). **On our own system it works on both paths**, in all four starts of the board cycle below. A
calibration is therefore judged on the board; why the desk's run differs was not looked for.

### The board cycle (`build/logs/board--2026-12-26T12-38-35`)

Our system alone, the driver killed twice and its host service once on the way.

| item | ours on the board | stock system, minutes later |
|---|---|---|
| first event after the start | 670 ms with the radio's start (553, 552, 480 ms after a kill) | 1,244 ms (2026-12-22) |
| scan, 38 channels | 4,869–4,890 ms, 9 of 9 ended well | 4,352 ms (2026-12-22) |
| networks / access points / on radar channels | 4 / 9–10 / 2–3 | – |
| strongest at 2.4 GHz (channel 11) | −68 to −71 dBm | −72 dBm |
| strongest at 5 GHz (channel 60, radar) | −67 to −69 dBm | −73 dBm |

**Open: a busy air wakes the driver.** While the desk sent at full speed over its own WiFi, `wifid`
woke about 1,500 times a second (4,491 in 3.0 s) for reports on packets that are not ours; in a quiet
air 2 to 5 times. Nobody needs those reports without a scan or a joined network.
