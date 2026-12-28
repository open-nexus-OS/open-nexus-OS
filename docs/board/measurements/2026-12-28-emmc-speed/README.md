<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# 2026-12-28 — the internal storage's read speed on the stock system (TASK-0318 P1)

Status: **measured on the stock system over adb (root), read-only.** These values are what
`nx disk perf` sets our own reading against (`../disk-reference.toml`): a target, best effort.

## Question

How fast does the board's eMMC answer the system it ships with: in long runs, and in the short
requests a file system sends.

## Instrument

`stock_emmc_read.py`: one request at a time with `O_DIRECT`, so the page cache answers none of them;
2 s a run, three runs from different places, the median. The stock system runs from the SD card, so
nothing else uses the eMMC.

The bus while it ran: HS400 enhanced strobe, 8 bits, 187.5 MHz (`/sys/kernel/debug/mmc2/ios`) — the
mode our own driver sets.

## Result

| request | KiB/s, three runs | median, per request | p99 |
|---|---|---|---|
| 1 MiB, one after the other | 228,237 / **230,010** / 231,775 | 4,437 us | 4,671 us |
| 512 KiB, one after the other | 186,057 / **191,853** / 196,003 | 2,677 us | 2,764 us |
| 4 KiB, one after the other | 40,016 / **40,164** / 40,250 | 99 us | 128 us |
| 4 KiB, anywhere | 32,721 / **32,794** / 32,829 | 119 us | 215 us |

A request of 4 KiB costs about 100 us wherever it lies: the length of the requests decides, not the
bus. **Not measured:** writes and flushes. The eMMC holds our own system; writing past its file
system would have destroyed it.
