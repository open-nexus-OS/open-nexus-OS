<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# 2026-12-14 — the Ethernet MAC, the TRNG and the clocks on the stock system (TASK-0138 P0)

Status: **measured on the stock system over adb (root, read-only), Ethernet cable to the desk's
router, the internet reachable.** One session covers the three SoC blocks the NET lane needs:
the MAC (N2, TASK-0138), the TRNG (N3, TASK-0194 P1) and the real-time clocks (N4, TASK-0299 P2).

## Question

1. Link, descriptor rings, interrupt and TCP throughput of the MAC as the stock OS drives it:
   the numbers TASK-0138's gates are judged against.
2. How often the MAC interrupts on an idle link: what "0 wakeups/s on an idle link" can mean.
3. What the lease offers: lease time, resolver, time server.
4. Which TRNG block the stock system uses and how fast it delivers.
5. Which of the two real-time clocks the stock system keeps its time in.

## Instrument

- `/proc/device-tree/soc/…` raw cells (`xxd -p`), `/sys/bus/mdio_bus`, `/sys/class/{net,rtc,misc/hw_random}`,
  `/sys/kernel/debug/clk/clk_summary`, `ethtool` (link, coalescing, features, MAC counters),
  `nmcli` (the lease), `resolvectl`, `timedatectl`.
- Register windows word by word with `busybox devmem <addr> 32` (264 words for the MAC, 64 for the
  TRNG), read twice 2 s apart; the raw files are next to this README. DRAM is closed to
  `/dev/mem` on this kernel (`mmap: Operation not permitted`), so the descriptors themselves
  could not be read.
- Throughput: 256 MiB of zeros per run over one TCP connection, `nc` on the board, `socat` on the
  host, three runs per direction; wire bytes from the MAC's own counters, interrupts from
  `/proc/interrupts`, CPU from `/proc/stat` before/after (`throughput-runs.txt`).
  **The host reaches the router over WLAN, not a cable**, so the path, not the board, may bound
  these numbers. Our OS is later measured over the same path, so the ratio stays fair.

## Results

### The MAC

| item | value |
|---|---|
| node | `ethernet@cac80000` (`end0`, cabled) and `ethernet@cac81000` (`end1`, no carrier); `compatible = "spacemit,k1x-emac"` in the vendor tree, `"spacemit,k1-emac"` in ours |
| window | `0xcac8_0000`, 0x420 bytes: DMA block at 0x000–0x044, MAC block from 0x100 (`emac0-regs-idle-*.txt`) |
| interrupt | PLIC 131 (`end1`: 133), edge, all 2474 counts on hart 0 since boot |
| link | 1000 Mb/s full duplex, autonegotiated, RGMII, external PHY at MDIO address 1, PHY id `0x001cc916`, pause rx/tx, PHY is clock slave |
| rings | `tx-ring-num = rx-ring-num = 0x400` (1024 each) in the tree; live: TX base `0x5811_0000` (reg 0x1c), RX base `0x5811_4000` (reg 0x20), the current-descriptor words (0x30 TX `…0090`, 0x38 RX `…7010` → `…7040`) step in 16 bytes: **1024 descriptors × 16 B = 16 KiB per direction, bases in the low 2 GiB** |
| thresholds | `rx-threshold = 0xc`, `tx-threshold = 0x5ee` (1518); MAC words 0x10c/0x1c4 = `0x5ee`, 0x110/0x114 = `0x600` (1536-byte buffers) |
| coalescing | `rx-usecs 120`, `rx-frames 64` (driver defaults; TX not coalesced) |
| offloads | TX checksum off, TSO off, scatter-gather on (GSO/GRO in software) |
| MAC address | from the tree: `local-mac-address`/`mac-address` and an `nvmem-cells` entry named `mac-address`; the address MAC words 0x120–0x128 hold it; the locally-administered bit is set |
| clocks | `emac0_bus_clk` (gate), `emac0_ptp_clk` 500 MHz; APMU word `0xd428_2be4` (base `0xd428_2800` + `ctrl-reg 0x3e4`) = `0x0000a007`, matching socd's table |
| delay line | APMU `0xd428_2be8` (`dline-reg 0x3e8`) = `0x3c01_4901`: `tx-phase 0x3c`, `rx-phase 0x49` from the tree, delay-line tuning enabled, the reference clock from the PHY |
| PHY reset | `emac,reset-gpio = <gpio 110>`, active low, delays 10 ms / 100 ms |
| power | power domain index 0 of the APMU controller; `dma-burst-len 5`; interconnect `dma-mem` |

| throughput (payload, one TCP stream) | run 1 | run 2 | run 3 | MAC interrupts/s | CPU (of 8 harts) |
|---|---|---|---|---|---|
| board → host (TX) | 446 Mbit/s | 514 Mbit/s | 532 Mbit/s | 760–900 | ≈ 6 % (≈ 0.5 hart) |
| host → board (RX) | 643 Mbit/s¹ | 798 Mbit/s | 797 Mbit/s | ≈ 7 000 | ≈ 3 % (≈ 0.2 hart) |

¹ includes the connection setup and the receiver's start.

**Idle link:** 15 interrupts in 10 s (1.5/s), and the MAC's counters show where they come from:
of 4893 frames received since the link came up, 2494 were multicast and 623 broadcast. The
network itself sends the board about one frame per second.

### The lease and the resolver

Lease time 864 000 s (10 days); server = gateway = DNS server = the router; the lease also names a
**time server** (option 42, the router) and a search domain. A name resolves in 35 ms through the
router (AAAA answers first). The interface carries ULA and link-local IPv6 addresses next to the
IPv4 lease.

### The TRNG

`crng@f0703800`, `compatible = "spacemit,hw_crng"`, window 0x100 bytes, one clock and one reset, no
interrupt in the tree. The stock kernel registers it as the hardware RNG (`rng_quality 900`), and
the kernel's pool reports ready at 3.9 s. `/dev/hwrng` delivers **59 kB/s** (1 MiB in 17.7 s).
Live window: five non-zero words (0x40/0x44 = `0x03c0_0000`, 0x64 = `0xd`, 0xc4/0xc8 a 64-bit
value that did not change between two reads 2 s apart, so it is latched until a new request).

### The clocks

| clock | node | state in the stock tree | used |
|---|---|---|---|
| SoC RTC | `rtc@d4010000`, `mrvl,mmp-rtc`, IRQ 21/22 (1 Hz, alarm) | **`disabled`** | no |
| PMIC RTC | `spm8821@41` on `i2c@d401d800` (`spacemit,k1x-i2c`, IRQ 19), child `rtc` | okay | **yes**: `rtc0`, `hctosys=1`, it set the system clock at 4.95 s of boot |

The PMIC RTC read `08:19:03` UTC while the network-synchronized system clock read
`08:19:03.15`: it carried the right time into this boot. The first network time arrived 2 min
after boot (the stock time daemon's first server timed out; it asks a public server, not the router
the lease names).

**Power removed for one minute, then a cold boot (the operator, 08:27 UTC):** the PMIC RTC came
back at its reset value. The stock kernel logged `setting system clock to 2000-01-01T00:00:00 UTC`
at 4.95 s; the time daemon restored its last recorded timestamp (`time unset or jumped backwards`)
and reached a network server 3 min 11 s after boot, then wrote the RTC: 1 min later it read
`08:30:27` against the host's `08:30:26`. **No backup cell keeps the PMIC RTC on this board as
it stands on the desk**: it carries the time across a reset, not across a power loss. (Whether
the board has a socket for a cell was not inspected.)

### Follow-up for the driver design (same day, same stock system)

| question | answer |
|---|---|
| neighbours of the TRNG in page `0xf070_3000` | `/proc/iomem` lists only `crng@f0703800` in that page (the fuse bank sits at `0xf070_2990`, the page before) |
| TRNG clock / reset cells | `clocks = <&ccu 0x92>`, `resets = <&reset 0x51>` (stock ids) |
| PHY reset line | GPIO 110 (`mdio-reset`, out, high = released) is pad **116** (`gpio-ranges`: GPIOs 110 → pins 116), pad word `0xd401_e1d0` = `0x0000_b040`; `end1`'s PHY reset is GPIO 115 |
| PHY interrupt | the stock PHY node names none (`phy-mode`, `device_type`, `compatible`, `reg` only): link state comes from MDIO |
| where the MAC address comes from | an **I2C EEPROM** (`atmel,24c02` at address 0x50 on `i2c@d4012000`, node `disabled` in the stock tree, so the kernel never touches it) in the ONIE TLV format: header `TlvInfo\0`, version 1; TLV `0x24` (base MAC, 6 bytes; the value is not recorded — it identifies the board), TLV `0x2a` (MAC count) = 2, TLV `0x23` = the board serial. The stock boot loader reads it and writes `local-mac-address` into the tree (end1 = base + 1). **Our boot chain carries no MAC address at all** (no `local-mac-address` and no `mac-address` anywhere in our tree, loader or init). Instrument: one combined I2C transfer (address pointer 0, read 32 bytes) over `/dev/i2c-2`, no data written |

The EEPROM's controller is the same `spacemit,k1x-i2c` block as the PMIC's (`i2c@d401d800`,
TASK-0299 P2): one I2C controller driver serves both.

## Verdict

1. **The MAC is a plain two-ring DMA engine**: 16-byte descriptors, 1024 per direction, one
   interrupt line, an external RGMII PHY behind MDIO with a GPIO reset and a delay line in the
   APMU. TASK-0138 P1's driver process needs the window, IRQ 131, DMA memory below 2 GiB, the MDIO
   access in the MAC window, the reset GPIO and the APMU delay word. Our tree has the MAC nodes,
   clocks and resets, but no PHY/MDIO node, no reset GPIO, no delay-line values and no MAC
   address: P1 adds them to `config/board/bpi-f3/board.dts`, the one hardware truth.
2. **The descriptor bit layout was not measurable** (DRAM closed to `/dev/mem`). The P1 design
   takes it from the stock kernel's driver as a name and layout reference only (driver-bringup
   legal rule) and proves it on the board in the first cycle.
3. **Gate for P2's throughput**: ≥ 80 % of this path's stock numbers, best effort: **TX ≥ 410
   Mbit/s, RX ≥ 640 Mbit/s** (80 % of the median 514 / 797), measured over the same host path.
4. **Gate for the idle link, sharpened by this measurement**: an idle link is not silent (about
   1 frame/s arrives). "0 wakeups/s" becomes **no driver or stack wakeup without a received frame
   or a declared deadline**: driver wakeups ≤ received frames + lease deadlines over a 10 s window.
5. **Lease and resolver**: one DHCP renewal deadline per 5 days (T1 = half of 10 days) is the only
   timer the lease needs. The router answers DNS and offers time, so TASK-0299 can take its first
   server from the lease (option 42) instead of a configured pool.
6. **TRNG**: an MMIO block with a clock and a reset, no interrupt, 59 kB/s. That is enough for
   seeding rngd's pool at boot (TASK-0194 P1). Its register protocol is not visible in the idle
   window; the P1 design takes it from the stock driver as a reference, the same way as the MAC.
7. **RTC**: the time lives in the **PMIC over I2C**, not in the SoC RTC (disabled in the stock
   tree). TASK-0299 P2 therefore needs an I2C controller driver (`spacemit,k1x-i2c`) and the
   PMIC's RTC registers (added to P2 on 2026-12-14). **The RTC does not survive a power loss**
   (reset to 2000-01-01 after one minute without power): it is a second source across a reset
   only. After a power loss the clock must recognize the reset value as "unset", not as a time,
   and take the network (or a recorded last time as a lower bound) instead; the stock system
   writes the RTC once it has network time, and ours must too.

## Follow-up 2026-12-14: the I2C controllers (step 0d of package 2)

Raw words, tree cells, pads, clocks: `i2c-regs.txt`. Both controllers are the same block
(`spacemit,k1x-i2c`, window 0x38, edge interrupts PLIC 38 and 19, functional clock 31.5 MHz),
programmed identically by the stock system (`0x10` = 0x082c469f, `0x14` = 0x142a, matching the
tree's `i2c-lcr`/`i2c-wcr`), and idle and stable across two reads. The EEPROM's bus
(`i2c@d4012000`) is **enabled** in the stock tree and in use by the audio codec at 0x19; only the
EEPROM node itself is disabled. **The stock tree's nvmem cells for the EEPROM (`mac_address0@0`,
`mac_address1@6`, raw 6-byte cells) do not match the part's content**, which starts with the ONIE
header: a MAC taken from those cells would be the bytes `TlvInf`. Our tree must describe the
EEPROM by its TLV layout, not by raw offsets.

## Follow-up 2026-12-15/16: the MAC's own counters, and why our driver read bytes the DMA never wrote

**Question** — our first leases took retries; answers carried the previous request's transaction
id, a frame repeated byte for byte, and frames the MAC counted never reached the stack as sent.
Lost on the wire, lost in the MAC, or read wrongly?

**Instrument** — the MAC's statistics block (control word 0x1a8 receive / 0x1b4 transmit: index
plus bit 15, wait for bit 15 to clear, read the high and low halves), named from the stock driver's
`ethtool -S` (counts only): transmit 0 ok, 1 total, 2 ok bytes, 3 errors, 4–7 single/multiple/late/
excessive collisions, 8 unicast, 9 multicast, 10 broadcast, 11 pause; receive 0 ok, 1 total, 2 CRC
errors, 3 alignment errors, 4 errors, 5 ok bytes, 6 total bytes, 7 unicast, 8 multicast,
9 broadcast, 10 pause, 11 length errors, 12 undersize, 13 oversize, 14 fragments, 15 jabber, 16–22
size buckets (64, 65–127, 128–255, 256–511, 512–1023, 1024–1518, 1519+), 23 dropped FIFO full,
24 truncated FIFO full. The counters count before the address filter (stock: MAC receive ok 268
against the kernel's 150 received). Besides them: the MAC's current-descriptor registers 0x030 /
0x038 against the driver's ring heads, and — for two runs only — the address filter opened with
every frame classed by the destination the driver read from its buffer.

**Results** (board logs `board--2026-12-15T15-27-39` … `board--2026-12-16T09-00-00`):
- The MAC sent every frame the stack queued (transmit counter 0 = the stack's count). Its
  current descriptors equalled the driver's heads at every sample.
- With the filter open, MAC total = driver total (5283 = 5283): no frame lost — but 619 were read
  with a destination the MAC had not classed them by. With 0xA5 stored into each receive buffer
  before arming, 486 of 955 frames still read 0xA5 after the DMA completed.
- Cause, in our code: `MappedMem::clean`/`flush` (nexus-abi) admitted a range only if its offset
  was a multiple of its length — the aligned-word predicate. Two of three receive buffers, nearly
  every received frame and nearly every transmitted frame were refused, so no `cbo` ran.
- With the range predicate (`nexus_abi::within`): `refused=0`, driver classes equal the MAC's at
  every sample (drift 0), every answer carries its request's id, a lease at the first exchange at
  boot and after a cable pull, `SELFTEST: net resolve ok`, `board-test` PASS.

**Verdict** — not the SoC: the cache instructions work as specified once they run. The driver
maintains the shared buffers by range (ADR-0106 addendum 2026-12-16), and a refused range is a
FAIL line, never a silent counter. Still open: the receive-done status bit (DMA_STATUS bit 4)
stays set after its own acknowledge from before the first link up (stock idle: clear), so the
driver masks it and every received frame waits for the 3 s silence read.

## Follow-up 2026-12-16: the receive-done bit that no acknowledge cleared

**Question** — why does DMA_STATUS bit 4 (receive done) read set from before the first link up
and survive its own write-1 acknowledge on our driver, when the stock system's clears?

**Instrument** — on the stock system, read-only under a ping: 600 samples of DMA_STATUS (0x008)
and DMA_IRQ_ENABLE (0x00c) with `devmem`, and `ethtool -c`. On ours, three measurement lines,
since removed: an acknowledge probe (write bit 4 alone, write 0, write the whole word back, stop
the receive DMA and write bit 4 again), then the status after each of the fifteen writes of the
start sequence.

**Results** (board logs `board--2026-12-16T09-42-20` … `board--2026-12-16T13-16-30`):
- Stock: bit 4 appears and clears again (1 of 600 samples set); the enable toggles between 0xD5
  and 0xC4 while its driver polls. Its mitigation register (0x02c) reads 0x80924040: enabled,
  64 frames (bits 7:0), timeout 0x09240 (bits 27:8) — `ethtool -c` reads `rx-frames 64`,
  `rx-usecs 120`, so the timeout counts 312 per microsecond.
- Ours, the probe: no write cleared bit 4, not even with the receive DMA stopped. Writing back
  only bits that read set (as the stock driver does) changed nothing — that was not the cause.
- Ours, the start sequence: the status reads 0 after the reset, a plain re-read and the DMA
  configuration, and 0x10 right after our write of 0 to the mitigation register; nothing else
  set it. The MAC block's own interrupt status (0x1e0) read 0 throughout.
- With the stock mitigation word: bit 4 stays clear through the whole start, no bit masked,
  every answer read by its interrupt (offer and ack read 0.1–1.0 ms after they arrived), net-lease
  chain 2 bound, 0 WARN, `board-test` PASS.

**Verdict** — a mitigation word with a frame count of 0 holds receive done set; no acknowledge
clears it. The driver writes the stock word; the host model holds the bit for a frame count of 0,
so the old word turns the device suite red (`test_reject_a_mitigation_word_that_holds_receive_done`).
The earlier reason for mitigation off (a DHCP offer waited ~10 s) came from the cycles before the
cache fix and does not stand. Unexplained: one earlier run (2026-12-15, before the cache fix)
wrote 0 and showed no stuck bit.

## Follow-up 2026-12-17: our own system on the PMIC RTC, three boots (TASK-0299 P2)

**Question.** Does our system read and write the PMIC RTC as the stock one does — the time
carried across a reset, the reset value after a power loss reported and never taken — and how far
is the RTC-anchored clock from network time?

**Instrument.** The board lane (`scripts/board-test.sh --profile=board-headless`), time-syncd's
lines and `timesync: check offset_us=` (the offset timed applied for an admitted SNTP sample from
the lease's server). Logs: `build/logs/board--2026-12-17T{11-12-47,14-07-54,14-26-12,15-07-48}`.

**Results.**

| Boot | RTC before | time-syncd | First offset | Later offsets |
|---|---|---|---|---|
| cycle 1 (11-12-47) | — | `rtc unavailable`: socd's bring-up of `i2c@d401d800` failed, `step=read-back reg=apbc+0x20 val=0x0` | — | 0 … 6.7 ms |
| the RTC not yet written by us — set by the stock system, as far as the order of boots says (14-07-54) | a valid time | `rtc read (source=i2c)`, then `rtc written (readback ok)` | 352 ms | 0.3 … 3.8 ms |
| after a reset, the RTC written by us (14-26-12) | our time | `rtc read (source=i2c)`, `rtc written (readback ok)` | −73.8 ms | −1.5, −0.3 ms |
| after every supply was removed, USB included (15-07-48) | the reset value | `rtc unset`, network time anchors, `rtc written (readback ok)` | 0 (the anchor) | −1.9 … 0.9 ms |

- The bus's clock and reset word (`apbc+0x20`) reads as zero whatever it holds, on our system as
  in the stock kernel's own note: a bring-up that checks its write by reading fails there. socd
  writes that word unread (RFC-0106, amendment 2026-12-17) — 2 writes, both gates on.
- The boot at 14-07-54 was meant to follow a power loss and read a valid time; which cables were
  out was not recorded. It read the reset value only after every cable was out, USB included.
  Inferred, not measured: the RTC keeps its time while any supply is connected.
- The RTC counts whole seconds; written at a second's boundary it came back 74 ms from network
  time one reset later — inside the 100 ms target. Set by the stock system it was 352 ms off.

**Verdict.** The RTC path is the stock system's and behaves as measured on 2026-12-14: carried
across a reset, the reset value after a full power loss, written once network time is known. The
board's proof needs both boots (`rtc read (source=i2c)` or `rtc unset`), which the ladder takes as
alternatives.

## Follow-up 2026-12-18: the MAC's group filter (TASK-0331 P1)

**Question.** Which group frames does the MAC hand our driver, and what must the driver program
so the bus's discovery group reaches the stack?

**What is known.** The stock system's idle dumps (`emac0-regs-idle-{a,b}.txt`) show the address
control `0x118 = 0x1` (filter 1, not promiscuous) and the four hash words `0x150`–`0x15c` holding
a few set bits in 16-bit words, while the MAC's counters count multicast frames received: the
hash is active with no further enable bit. Our driver wrote none of the four words until today.
**Not measured:** the hash function (which bit a group address selects) and the words' value
after the soft reset.

**Decision.** The driver writes all ones to the four words (`regs::MULTICAST_HASH_ALL`), before
receive is enabled: every group frame reaches the stack, and the stack drops a datagram to a
group it did not join (`test_reject_datagram_to_a_group_not_joined`). All ones and all zeros are
the two settings whose meaning does not depend on the function; the address control stays filter
1 only. The driver prints what it reads back: `emacd: rx filter (groups=all hash=… control=…
reset=…)`.

**Result (our system, `build/logs/board--2026-12-18T15-23-39`, against
`board--2026-12-18T11-40-50` without the writes).**

| | hash words | MAC counters: unicast / multicast / broadcast | frames the driver got |
|---|---|---|---|
| before (never written) | the reset value, read today as `0000.0000.0000.0000` | 54 / 88 / 63 | 117 = unicast + broadcast |
| after (all ones) | read back `ffff.ffff.ffff.ffff`, control `0x1` | 296 / 1161 / 156 | 1613 = all three |

- The soft reset leaves the four words zero, and zero drops every group frame: the MAC counted
  88 of them and delivered none. The words are 16 bits wide and hold the write.
- With all ones every group frame arrives; the desk's lab node reached the board by the group
  (`host_to_board=group`), which the earlier image could not have shown.
- Cost on the desk's LAN: 1161 group frames in about 200 s (6 per second) wake the driver; wakes
  without work stayed rare (`empty=9` of 2005 wakes, before 4 of 274).

**Open measurement.** The exact filter needs the hash function: on the stock system, join one
group, dump the four words, leave, dump again (a join-and-diff per group address), and the driver
contract must carry the joined groups first (RFC-0105 §1).

## Follow-up 2026-12-22: a register read under the MAC's soft reset (TASK-0377)

**Question.** What does the MAC's soft reset leave of a dead driver's ring bases? The next driver's
claim rests on it (RFC-0134).

**Instrument.** The stock system, the interface up; register words written and read as root from
user space.

**Result.**

- Stopping the DMA (control, receive and transmit enable, interrupt enable to 0) leaves both ring
  bases and both current-descriptor words set. Only their being set was recorded, not their values.
- **A register read while the soft reset bit is set never returns.** The first read after
  `config = 1` stalled the bus and took the whole board with it: no log, no USB, a manual restart.
- **The reset keeps the ring bases.** Second run, no register read from the write that sets the bit
  until 12 ms after the write that clears it; three times, each time the same:

| state | config | control | ring bases | current descriptors |
|---|---|---|---|---|
| running | `0x00060020` | `0x3` | set | set |
| stopped | `0x00060020` | `0x0` | set | set |
| 12 ms after the reset | `0x0` | `0x0` | **set** | **zero** |
| 0 written to both bases (two of the runs) | `0x0` | `0x0` | zero | zero |

  The interface came back after each run (link down and up).

**Consequence.** `emacd` writes 0 to the reset bit and waits the hold time before its first read, so
a driver that starts after one that died in the middle of its reset does not hang the board
(`source/drivers/net/emacd/src/device/start.rs`, tested in `tests/host/reset.rs`). What shows the
reset are the current-descriptor words: read-only, and cleared by nothing else. The bases it clears
itself and reads back; only then does it claim. Its first version waited for the reset to clear the
bases: at a cold start they are zero, after a driver that died they are not, so the restarted driver
would have stayed down (`emacd: FAIL (step=reset`).

## Follow-up 2026-12-23: a restarted driver receives and never sends (TASK-0377)

**Question.** Board log `board--2026-12-23T10-37-27`: `emacd` was killed, came back, claimed, and the
link came up at 1 Gbit/s. It then received 1694 frames and sent none: every transmit counter 0, the
third descriptor in flight for good, status `0x00230002` (transmit state 3). No lease came back after
a cable flap either. The cold start of the same boot had sent normally. What does the restart do that
the cold start does not?

**Instrument.** The stock system, cable in. A user-space probe stops the MAC, runs one order of
resets, writes back the stock words, waits for the link, queues frames and reads the MAC's own
transmit counter. "PHY reset" is its reset line (10 ms low, 100 ms hold). The first frames after a
reset must reach the ring's start again, so about 300 of the 1000 queued can leave; 0 is dead.

**Result.**

| order | MAC reset ends after the PHY's hold | sent |
|---|---|---|
| MAC reset alone | no PHY reset | 292 |
| PHY reset alone | no MAC reset | 1500 of 1500 |
| PHY reset, MAC reset (what our restart does) | 33 ms (two runs) | **0**, status `0x00230002` |
| the same, the MAC stopped before the PHY reset | 20 ms | **0** |
| the same, the speed word 0x100 cleared before or after the MAC reset | 33 ms | **0** |
| the same, then the MAC's reset line in the APMU | 33 ms | **0** |
| PHY reset, a pause, MAC reset | 58 ms | **0** |
| " | 133, 333, 951, 1331 ms | 315, 319, 330, 318 |
| MAC reset, then PHY reset | before it | 294 |
| PHY reset, MAC reset, link up, MAC reset again | link up | 289 |

- The soft reset keeps the address, filter, size and threshold words, the mitigation word and the
  speed word; it clears control, status, the two enables and the current-descriptor words.
- A run with a 50 ms pause hung the board (a register read inside the reset, most likely by the stock
  driver), so the limit is known only as between 58 and 133 ms.

**Verdict.** The transmitter needs the PHY's clock while the MAC is reset, and after its own reset the
PHY gives it later than the 100 ms hold. Without it the MAC receives, takes a few descriptors and
sends nothing until the next reset; nothing it can be read by shows that. Not the cause: a frame cut
off in the transmitter, the speed word, the block's reset line. That our cold start sends is timing
(the EEPROM read stands between the two resets while the whole system starts), not order; this part
is inferred, not measured.

**Consequence.** No fixed pause: the first link up is the event that shows the clock. `emacd` resets
the MAC again there, then programs it, then publishes the link
(`source/drivers/net/emacd/src/device/mod.rs`, tests `a_restarted_driver_sends_after_a_reset_without_the_phys_clock`,
`nothing_is_read_while_the_link_reset_is_held`). A later cable flap resets nothing: the PHY is not
reset then.

**Confirmed** on our system, one boot (`board--2026-12-23T11-42-45`): cold start bound; `emacd` ended
under a stream, back, bound, all 8,388,608 bytes arrived; 60 windows; cable out and in, bound; the
switch in Settings off and on, bound. 553 frames sent after the restart.
