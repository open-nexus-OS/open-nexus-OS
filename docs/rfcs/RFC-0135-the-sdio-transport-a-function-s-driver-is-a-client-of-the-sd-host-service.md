---
schema: 1
id: RFC-0135
title: "The SDIO transport: a function's driver is a client of the SD host service"
status: in_progress
owners: ["@runtime"]
created: 2026-12-23
updated: 2026-12-25
subsystem: networking
tasks: [TASK-0248]
depends_on: [RFC-0125, RFC-0105, RFC-0134]
links:
  - label: ADR
    target: docs/adr/0114-a-page-of-registers-is-one-device-with-one-owner.md
  - label: "Decision (architect, 2026-12-23)"
    target: build/agents/arch-wlan-n1-2026-12-23.md
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# RFC-0135: The SDIO transport: a function's driver is a client of the SD host service

## Why

ADR-0114 gives the page of both SD hosts to one owner; the WiFi chip's driver is its
client. The stock driver issues 15,028 commands until its firmware runs and 306 a second on an idle
link, and its WiFi rate is bound by interrupts and commands, not by the air (98 Mbit/s at 32,000
interrupts/s). A call per access would cost two hops each.

## Scope

The object, the op and completion formats, sequences, the interrupt, OPEN, errors,
bounds. Not: the card slot as a disk, a second client per function.

## Contract (normative)

- *Object*, made by the host with `DmaVmo::anonymous(tenure, len)` after its claim, cloned to the
  client in OPEN. Page 0: magic "NXSB", version 1, `fn`, `block_bytes`, `max_xfer`
  (≤ 511 × `block_bytes`), the two ring offsets, `data_offset`, `data_bytes` (64 KiB..=4 MiB, page
  multiple), `vendor`, `device`, `epoch`; one live word `bus` (host: bit0 up, bits 1..=7 a generation
  that moves at every re-enumeration, bits 8.. the clock in 100 kHz). Read once at attach, bounded.
- *Rings* (RFC-0125): `req` S = 32, N = 256 (client produces); `done` S = 16, N = 256 (host
  produces). Every op is answered once. A client has at most N ops out (published and their
  completions not taken back); the host reserves the slot before it takes an op, and one more is an
  index violation: the object is void. So neither side ever waits for space.
- *Op* (32 bytes, little-endian): `op:u8, fn:u8, flags:u16, addr:u32, len:u32, a:u32, b:u32, c:u32,
  tag:u32, 0:u32`. Flags: bit0 `END`, bit1 fixed address, bit2 write (op 1), bit3 read-after-write
  (op 1); the rest 0.

  | op | name | fields | completion value |
  |---|---|---|---|
  | 1 | `RW8` (CMD52) | `a` = byte | the byte read |
  | 2 | `RD` | `len` 1, 2 or 4 | the value |
  | 3 | `WR` | `len` 1, 2 or 4; `a` = value | |
  | 4 | `MASKED` | `a` = set, `b` = clear | the value written |
  | 5 | `UNTIL` | `a` = mask, `b` = want, `c` = tries (1..=4096) \| gap µs (0..=1000) << 16; `len` 1 reads by CMD52, which a function answers before its power is on | the last value; `aux` = tries used |
  | 6 | `DELAY` | `a` = µs ≤ 10,000 | |
  | 7 | `RD_DATA` | `a` = offset in the data area (multiple of 64: the host maintains whole cache lines, the last one is the op's too), `len` 4..=`max_xfer`, a multiple of 4; above `block_bytes` a multiple of it | `aux` = bytes moved |
  | 8 | `WR_DATA` | as 7 | as 7 |
  | 9 | `ON_IRQ` | `a` = n, 1..=8: the next n ops (1–4, 7: nothing that itself waits) are held for the interrupt; one group at a time | |
  | 10 | `IRQ_OFF` | drops the held ops, masks | |
- *Completion* (16 bytes): `tag:u32, status:u16, flags:u16, value:u32, aux:u32`. Flags: bit0 `END`,
  bit1 from the interrupt, bit2 re-tuned before this op. Status: 0 ok, 1 not met, 2 skipped, 3 CRC,
  4 timeout, 5 card error (`aux` = the response's flags), 6 refused, 7 bus gone.
- *Sequence.* Ops up to one with `END`, at most 128. Executed in order; after an op that is not ok
  the rest is `skipped`. Completions are published at `END` or when `req` is empty, not while an op
  waits; then one notify if the client armed its sleep. The host touches the card at most 64 times
  per pass of its loop, and waits in place at most 20 µs: a longer gap or delay is a deadline.
  Measured 2026-12-25 over eight sessions: a look ends after 2.3 µs in the mean and 7 at the most,
  once 20; a hop between two services costs 18 to 23, so a longer look would cost more than sleep.
- *Interrupt.* Held ops run once when the card interrupt fires: mask, run, publish, notify. The
  line stays masked until the next `ON_IRQ`.
- *Checks on every op, before any register:* `fn` is the opened function and not 0; `addr` and
  `addr + len − 1` ≤ `0x1FFFF`; the op's bounds above; `a + len ≤ data_bytes` for data ops; reserved
  bits 0. Failed: `refused`, counted, one line per boot at most four times.
- *Control* on the host's request endpoint, `['S','B',1,op]`: 1 `OPEN{fn, block_log2}` moving the
  SEND half of the client's `BUS_NOTIFY`, answered with the object; 2 `WAKE`, answered with the SEND
  half of the host's `REQ_NOTIFY`; 4 `STATS`:
  the counters as a line, answered (0 ok) to whoever moves a reply capability along; 5
  `SELFTEST_CRASH` (the harness's alone). A message
  moves one capability, so both answers (`['S','B',1,op|0x80,status,0,0,0]`: 0 ok, 1 refused,
  2 absent, 3 failed) come on the `BUS_NOTIFY` that OPEN handed over; its EOF is the host's death.
  Authority:
  the kernel's sender id is a service the topology declares a client of the Sdio plane; one client
  per function. A second `OPEN` from it: the function is reset, the old object is void.
  Host → client, on the client's request endpoint: `['S','B',1,0x10, epoch:u32]` (`BUS_GONE`),
  accepted from the host's sender id only.
- *Errors.* No retry by the host. CRC or timeout: line reset, re-tune if the mode has tuning, status
  on the op. Bus lost: `bus` bit0 0, the card's interrupt masked, every pending op `bus gone`; the
  session stays and answers every further op `bus gone` until its client ends or opens again. An
  open starts over from the card's power.
- *Lines.* `sdhostd: ready (hosts= fn= id=<vendor>:<device> mode= mhz=)`,
  `sdhostd: open (fn= block= id= handed= missed=)` — `missed=1`: the card took a disturbance of
  its lines for a command before it got its address —,
  `sdhostd: stats (open=1 ops= seqs= notify_in= notify_out= irq= card_irq= looks= look_ns=
  look_max_us= slept= failed= refused=)` — `looks`, `look_ns`, `look_max_us`: waits in place, their
  mean and the longest; `slept`: waits on the controller's line —, `sdhostd: card gone (ops=)`,
  `sdhostd: session ended (<why>; ops=)`, `sdhostd: request refused (<why>)`,
  `sdhostd: FAIL (step=<step> …)`.

## Invariants

The client names no memory but offsets in the data area; the descriptor table is the
host's; no value from the object is used unbounded; a sequence costs at most two notifies.

## Failure model

Client gone: seen at a failed notify or its next `OPEN`; the chip is reset (its host is brought up
again, which is the reset of what stands in the slot: RFC-0106, amendment 2026-12-23).
Host gone: its named memory is parked until the next instance has reset both hosts and claimed.
The client hears it at once: its doorbell's last sender died, the receive ends, the client exits and
init starts it again. The next instance sends `BUS_GONE` too; a client of an older epoch exits.
A client that is up before the host has no route to it yet: it ends without a FAIL line and comes
back over init's backoff.

## Security

The client is the least trusted driver (it parses frames from the air). It can reach
one function's address space and its own data area, nothing else. Tests:
`test_reject_op_on_function_zero`, `test_reject_op_on_a_function_not_opened`,
`test_reject_address_beyond_17_bits`, `test_reject_data_range_beyond_the_area`,
`test_reject_cmd53_beyond_the_function_block_window`, `test_reject_until_beyond_its_bounds`,
`test_reject_held_ops_beyond_eight`,
`test_reject_transport_from_a_sender_that_is_not_the_bound_client`,
`a_sequence_costs_at_most_two_notifies`, `ops_after_a_failed_op_are_skipped`.

## Proof

Host: the codec and both sides against the model card, the rejects, the notify counts.
Board: `sdhostd: stats` at the chip's first event with `notify_in + notify_out ≤ ops / 4`, the first
event within 120 % of 1,244 ms (best effort); the kill lane for both services. Measured 2026-12-25:
149 notifies for 1,222 operations (one in eight), the first event after 308 ms.

## Alternatives considered

A call per access (two hops each: about 735 ms for the bring-up against the stock
616 ms). A bare forwarded interrupt (5 hops per receive event). The chip driver mapping the host
(ADR-0114). A copy through a bounce buffer (one copy per aggregate at the rate that is the limit).

## Open

- `max_xfer` is the bus's 511 blocks until the chip's largest aggregate is known.
