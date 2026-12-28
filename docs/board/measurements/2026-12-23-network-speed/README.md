<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# 2026-12-23 — the network's speed on the stock system, cable and WiFi (TASK-0249 P0)

Status: **measured on the stock system (kernel 6.6.63) over adb (root).** These values are what
`nx net perf` sets our own reading against (`../net-reference.toml`): a target, best effort.

## Question

How fast is the network on this board with the system it ships with, what does a megabyte cost the
CPU, and how long does an answer take: over the cable and over WiFi, to the same machine.

## Instrument

- One TCP connection to the desk, time boxed (cable 4 s, WiFi 3 s), three runs each way, a stream
  of a fixed pattern. Down = the desk sends; up = the board sends, the desk counts, and the time
  runs until the count is back. The connection is bound to the interface.
- Cost: busy time of all eight harts (`/proc/stat`) divided by the megabytes. Idle load is in it.
- Interrupts of the MAC's line, or of the SD host's line for WiFi (`/proc/interrupts`).
- Answer time: 300 ICMP echoes, 20 ms apart.
- `stock_net_speed.py` is the script, with the two request letters of `nx lab bulk` so that both
  systems now talk to the same peer; the runs below used the same script against a peer of the
  same protocol with other letters.

**The path.** The desk itself sits on WiFi, and the cable goes to an access point that bridges to
the same network. So the air is part of both paths, and "cable" here is not a wire end to end.

## Result

| | down Mbit/s | up Mbit/s | CPU down ms/MB | CPU up ms/MB | interrupts/s down / up | answer p50 / p99 / max ms |
|---|---|---|---|---|---|---|
| cable | 774 / 687 / **713** | **639** / 651 / 615 | 4.1–4.9 | 2.6–2.8 | ~6,400 / ~1,100 | 1.90 / 18.7 / 52.3 |
| WiFi, run A | 79 / **79** / 92 | 37 / **48** / 57 | 76–90 | 33–56 | ~32,000 / ~5,100 | not taken |
| WiFi, run B | **98.1** / 88.4 / 103.3 | 52.4 / 31.2 / **34.7** | 76–90 | 33–56 | ~32,000 / ~5,100 | 3.4 / 22.8 / — |

Bold = the median, the value the reference file carries (WiFi: run B, the one with the echoes).

## Our own system over the same path

Board cycle `2026-12-23T15-30-19`, the same desk and peer, read by the image itself
(`SELFTEST: net perf …`, judged by `nx net perf --check`; the values are in `../series.toml`).

| | down Mbit/s | up Mbit/s | CPU down ms/MB | CPU up ms/MB | answer p50 / p99 ms |
|---|---|---|---|---|---|
| cable, the stack's default window (64 KiB) | **172** (24 % of stock) | **182** (28 %) | 36.8 | 35.5 | 1.96 / 22.8 |
| cable, a 1 MiB window (one run each way) | 795 | 628 | not taken | not taken | |

The driver and the ring carry the stock system's rate: with the wide window the rate is 112 % and
98 % of it. What holds the default back is the window: 64 KiB per answer time. The cost per
megabyte is eight to thirteen times the stock system's; it is taken over all harts, so the idle
load of the desktop is in it, and at a quarter of the rate it weighs four times as much.

### 2026-12-28: a default buffer of 256 KiB, packets recovered in one round trip

Board cycle `2026-12-28T21-50-13`, four starts on one image; the desk still on WiFi, so its air is
part of the cable's path too. The median of three runs with the default buffer; "wide" is one run
with 1 MiB.

| | down Mbit/s | wide | up Mbit/s | wide | CPU down ms/MB | CPU up ms/MB | answer p50 / p99 ms |
|---|---|---|---|---|---|---|---|
| WiFi | **86** (88 % of stock) | 93 | **58** (167 %) | 60 | 33.4 | 88.8 | 5.1 / 80 |
| cable, first start (idle at the greeter) | **453** (64 %) | 501 | **366** (57 %) | 439 | 20.0 | 23.2 | 2.0 / 59 |
| cable, second start (three runs: 156, 162, 438) | **162** | 697 | **349** (55 %) | 431 | 20.7 | 28.6 | 2.1 / 165 |

- WiFi is past its target both ways; the chip's driver dropped no packet (`drop_nobuf=0`, 92 in the
  cycle before). The default buffer reaches 93 % of the wide one: the window is not the bound.
- The cable is 2.5 times the old default and below its target. The same image read 162 and 697 in
  one start, so this path is no measure of the cable; that needs a desk on a cable.
- One start ended during its first upward run; its downward runs were 80, 89 and 67 over WiFi.

## What follows

1. **WiFi on the stock system is bound by its bus work, not by the air.** 98 Mbit/s cost 17 times
   the CPU per megabyte of the cable, at five times the interrupts. A driver that moves more
   frames per bus command has room above the stock value.
2. The target of N1 over WiFi is 80 % of 98 down and 35 up; over the cable 80 % of 713 and 639.

## Limits

- WiFi roamed between a channel in the 2.4 GHz band and one in the 5 GHz band during the runs;
  the spread of the upward runs is that. Three runs of 3 s are a level, not a distribution.
- One desk, one room, one evening's air. Compare readings only when they were taken on the same
  path; `nx net perf` cannot know that.
