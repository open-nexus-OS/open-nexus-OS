<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: BSD-3-Clause -->

# The radio's reference (TASK-0249 P2, ADR-0116)

The WiFi chip's radio code in `wlan-chip` is derived from the openly licensed driver of the chip's
family. This tool runs that driver's own C code on made-up registers, without a kernel and without a
chip, and writes down every register it writes and every command it gives, in order. The test
`source/drivers/net/wifid/chip/tests/radio.rs` does the same with our code and compares.

The test keeps only the number of writes and their digest for each of its cases, so it needs neither
this tool nor the reference. Use the tool when the test is red and you want to see the first write
that differs, or when a case or a step is added:

```bash
source/drivers/net/wifid/chip/oracle/oracle.sh <directory with the reference's sources> <output directory>
WLAN_ORACLE=<output directory> cargo test -p wlan-chip --test radio -- --nocapture
```

The first command needs gcc and the headers of the running kernel, builds the reference and runs the
test's cases. The second one names the first difference, or prints the numbers for `REFERENCE`.

| File | Is |
|---|---|
| `oracle.sh` | builds the reference's files with the kernel's headers, links them with what is below, runs the cases |
| `run.c` | the register file, the reference's way to it, the order of the start that our code has too |
| `registers.c` | what the chip answers where a routine waits or reads back; the same rules are in `chip/src/model/radio.rs` |
| `host.c` | the few functions of a kernel the reference calls here; every other one does nothing and is named on stderr |
| `include/` | names newer than the headers |

Sources: `drivers/net/wireless/realtek/rtw89/` at commit
`ec8fa15f156edcd80643ae3ea2b1ffac847b71ec`. They are not in this tree, and neither is a program built
from them: it holds kernel headers under another licence and is made for the desk it runs on.

A made-up register reads as a hash of its address and the case's seed. A routine that reads the wrong
one, or keeps the wrong bits of it, therefore writes something else.
