<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# 2026-12-26 — our WiFi driver on the real chip, from the desk (TASK-0249 P2, P3)

Status: **measured on the chip of the reference board while the stock system (kernel 6.6.63) ran.**
Our driver, unchanged, started the chip and its radio, listed the networks in reach, joined one and
took a lease over it. The board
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
Answered the same day, and the bus bit above as well: `2026-12-26-wifi-join-on-the-bus/`.

## The day after: joined, with the network's own key (2026-12-27)

The operator allowed it for this one network: `DESK_PASS=stored run.sh` hands the passphrase the stock
system keeps from the board to the program's environment. It was not printed, kept or logged; the runs'
output has none of it, no name and no address. `drive/traffic.rs` then takes a lease and sends echoes
to the router.

| item | ours, from the desk |
|---|---|
| joined | 23 of 23 kept runs, on both bands, protected by WPA2 |
| wish to joined | 2,174–2,222 ms (eight runs in a row); 1.9 s of it is setting the channel over USB, which the board does within its 370 ms start |
| joined to a lease | 103–212 ms; to the router's first answer 216–334 ms |
| echoes, 56 and 1,472 bytes | 80 of 80 in seven of those eight runs, 79 in one |
| bursts, 12 x 90 echoes of 1,472 bytes | 784 and 759 of 1,080 back, no damaged packet. 90 and 68 found no buffer: the program lends 32. Where the others went is not known |
| the stock driver afterwards | back in its network every time |

**Three faults the real chip showed, all put right and now in the model as well:**

1. **More than 64 KiB waited** in a burst (65,658 bytes). The driver took that for a lie and ended. It
   now reads in parts. Proven with a limit of 4 KiB: 702 reads for 520 interrupts, no damaged packet.
2. **The chip says nothing new until all it spoke of was read.** The first try armed the interrupt
   after each part and stood still: 2 of 1,080 echoes back. Reading on at once: 403 with the same
   small limit.
3. **A goodbye taken for a refusal.** After a driver that ended without a word the access point first
   ends the old connection, then answers. The station left it at the goodbye and tried the network's
   other access points: 5 of 8 runs joined at the first one, and the runs that came to the third had no
   lease. That one is the weakest by far (15 of 100 by the stock system, the first one 32). Now 8 of 8
   at the first, with the goodbye seen in all eight.

**Open: 2.4 GHz wastes air.** With the 5 GHz beacons hidden (`DESK_BAND=2`) join, lease and 80 of 80
echoes work as well, but the access point sends much again that had arrived: 107–163 packets counted
as `repeats` or `late` in a run, 10–16 at 5 GHz. It does not hear all our confirmations. The arbiter
between the two radios is set as the source sets it, and the register of the confirmations' rates
holds the stock driver's word (recorded at 5 GHz). Whether the power is too low or the air too full
was not measured; it belongs to the speed (P5).

### The board cycle of the join (`build/logs/board--2026-12-27T12-42-30`, two boots)

Our system alone. The operator joined from Settings' WiFi page, used the switch, pulled the cable and
put it back, and ran the stress test (60 windows); then a second boot with nothing but the login.

| item | ours on the board | target |
|---|---|---|
| wish to joined | 147 ms from the page, 117 ms after the switch, 219 ms by itself after the boot, 219 ms after the driver and its host service were killed | – |
| wish to an address | 160 and 258 ms; **10,176 ms the first time** | 1,227 ms (150 % of the stock system), best effort |
| default way | cable out: the radio leads; cable in, 5 s later: the cable again | both ways |
| second boot | joined and leased 9.06 s after the start, nobody asked; a user had logged in by then (without a user: the lane `wlan-sim-again`) | without a prompt |
| the network's name in the log, as text or hex | 0 lines | 0 |

**Open: the first request for an address can get lost.** The request sent 0.2 ms after the first join
was never answered, and the cable, which hears every such request of this network, did not hear it
either: it did not get past the access point. The next one was answered within 28 ms, but the
library asks again only after 10 s. In 23 desk runs and three of the four joins here the first one
was answered. Asking again after 1 s, then 2, 4 and 8, would hide such a loss. It belongs to P4.

Not measured: the wakeups of the page while it is open and nothing happens (no window without a
touch), and a wrong passphrase on the board (host tests and the desk run below).

## The same evening: joining, up to the key

The instrument plays the services the driver asks: one known network, the one the stock system was in.
Its name went from the board into the environment and was never printed; its passphrase was **not**
read that evening. A made-up one was used, so the way ends where the access point checks it.

| step | seen |
|---|---|
| scan, then the network chosen by the driver | 5 GHz, a radar channel; the rules let it send there because the access point does |
| authentication, association | answered; the driver went on to the keys |
| key handshake with the made-up passphrase | refused, 6.1 s after the wish: `join failed (reason=wrong-key)` |
| another scan after it | as before |
| the stock driver afterwards | loads and joins its network again |

So frames leave the chip and are confirmed, the station's address and its network's stand in the
table, and frames for this station come in.

**Starts.** 58 of 59 brought the radio up. One ended during the radio's start with the firmware's own
error `0x1F0C0C0C`: by the source's reading a bus access inside the firmware that went wrong. It did
not come back in 52 further starts and is not explained; on our system the driver's next start
follows it.
