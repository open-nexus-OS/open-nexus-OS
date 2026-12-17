---
schema: 1
id: RFC-0130
title: "One owner of the I2C buses: devices are named by tree path, authority by device class, the identity EEPROM is never written"
status: draft
owners: ["@runtime"]
created: 2026-12-14
subsystem: hardware
tasks: [TASK-0138, TASK-0299]
depends_on: [RFC-0106, RFC-0105]
links:
  - label: "Decision (package 2, follow-up F6)"
    target: build/agents/arch-mac-trng-pkg2-2026-12-14.md
  - label: "Measurement (controllers, EEPROM, PMIC)"
    target: docs/board/measurements/2026-12-14-ethernet-entropy-clock/README.md
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# RFC-0130: One owner of the I2C buses; devices named by tree path

## Why

Two consumers need the SoC's I2C controllers in this lane. The Ethernet driver needs the board's
MAC address, which lives only in an I2C EEPROM in the ONIE TLV format: our boot chain carries no
address at all (measurement 2026-12-14). The time service needs the PMIC's RTC, which sits behind
a second controller of the same block (TASK-0299 P2). Later, the PMIC's regulators will be
reached the same way. A bus with a protocol, interrupts and several clients is neither SoC glue
(socd) nor something one consumer may own. Raw bus access by address would let a client reach any
chip on the board.

## Scope

- **Owns:** the process `i2cd` (one owner of every enabled I2C controller in the tree), its wire
  (`READ`/`WRITE` by tree path), its authority rule, its bounds, and the per-bus transfer machine.
- **Does not own:** clocks, resets and pads (socd, RFC-0106, class `soc.glue.i2c`); what a device's
  bytes mean (the consumer: the `nvmem` library for the EEPROM, time-syncd with the `p1-rtc` codec for the RTC — amendment 2026-12-16, RFC-0131); PMIC functions
  and regulators (their table comes with TASK-0299 P2 and later tasks); device interrupts.

## Contract (normative)

- **Process.** `i2cd` (`source/drivers/i2c/i2cd/`, src/ + tests/) is resumed if the tree names at
  least one enabled controller it binds (`spacemit,k1-i2c`, the mainline name our tree uses; the rule is per driver, as for net
  drivers in RFC-0105). It holds each controller's window and interrupt and brings the controllers
  up through socd before the first register access. One loop: one transfer machine per bus, driven
  by the controller's completion interrupt. A stuck bus is caught by a declared `Device` deadline.
  No handler waits.
- **Wire.** `READ {nonce:u32, path_len:u8, path[..], offset:u16, len:u16}` → `{nonce, status,
  bytes[len]}`; `WRITE {nonce, path_len, path, offset, bytes[..]}` → `{nonce, status}`. A device is
  named by its tree path, never by bus number and address. i2cd resolves the path to a device
  node: the controller is its parent and the address is its `reg`. The access method (an EEPROM's
  offset width, a register map) comes from the node's compatible. There is no raw transfer op.
- **Authority.** Before the first bus cycle, i2cd checks `i2c.<class>` of the kernel's
  `sender_service_id` against policyd for the node's class. A node marked `read-only` refuses every
  `WRITE` from everyone, so the identity EEPROM is never written. For a chip with several functions
  behind one address (the PMIC), the unit of authority is the function's child node.
- **Bounds.** `len ≤ 256` per call; the path is bounded by the tree's own limit; one transfer in
  flight per bus and a queue of 8 (const-asserted). A full queue is not refused: the request is
  answered when the queue has room, and the reply capability is held until then.
- **Status.** `OK`, `MALFORMED`, `DENY`, `NOT_FOUND` (path is not a device node of a bound
  controller), `NAK` (address or data not acknowledged), `IO` (arbitration loss, bus stuck after
  recovery, deadline), `READ_ONLY`.
- **Bus recovery.** If SDA or SCL is held low, i2cd runs the controller's unit reset and up to nine
  recovery clock pulses. A bus that stays stuck answers `IO` and is named once per occurrence.
- **Consumers named here.** emacd reads the `mac-address` nvmem cell its node names
  (`nvmem-cells`, ONIE TLV layout in the tree). It parses the cell with `userspace/nvmem` (TLV
  container: magic, version, length, CRC; base address + index < count). time-syncd reads and
  writes the PMIC's RTC function child (TASK-0299 P2, class `i2c.rtc`).
- **Amendment 2026-12-16 (RFC-0131, TASK-0299 P2).** i2cd drives EVERY enabled controller (one
  window, line and engine per bus; v1 drove the first only, so a second controller is not "one
  more enabled node" without this change). A device may be a function child node: chip = the
  function's parent, controller = the chip's parent, address = the chip's `reg`; an access is
  admitted only inside one of the function's register windows from its compatible table (RTC:
  `0x0d..=0x12`, `0x1d`), the class asked of policyd is the function's. A write is admitted only
  for a class whose table allows it (the EEPROM's never).
- **Function children and windows (as built, TASK-0299 P2 step 9).** A node whose parent is a
  bound controller is a device, looked up in the device table only; otherwise it is a function
  when its parent (the chip, `reg` = the 7-bit address) has a bound controller as its parent, and
  it is looked up in the function table only. Node, chip and controller must each be enabled. The
  chip's compatible is in neither table, so a path to the chip, a function without a table row, a
  function compatible directly on a controller or a device compatible under a chip answer
  `NOT_FOUND`. A table row carries the class (`i2c.<class>`, the function's, never the chip's), the
  offset width and the register windows `(first, count)`; a `READ` or `WRITE` is admitted only if
  `[offset, offset + count)` lies inside ONE window (u32 arithmetic: no straddling, no overflow),
  else `MALFORMED`. EEPROM = `atmel,24c02`, one window `(0, 256)`; RTC = `pmic_rtc::COMPATIBLES`
  with `pmic_rtc::WINDOWS` (`(0x0d, 6)`, `(0x1d, 1)`), class `i2c.rtc` — i2cd copies neither. Writes
  are refused by `read-only` (on the node, or for a function also on its chip), checked before the
  windows; there is no per-class write flag, so "the EEPROM's never" holds through the board
  EEPROM's `read-only` property. Tests: `a_function_child_resolves_to_its_chip_and_controller`,
  `test_reject_i2c_function_outside_window`, `test_reject_i2c_function_chip_disabled`,
  `test_reject_i2c_chip_node_is_not_a_device`, `test_reject_i2c_rtc_without_capability`, the RTC
  time burst's bus bytes as a golden, and a pin that every `pmic_rtc` register lies in the windows.

## Invariants

- No client reaches a device the tree does not name or that its class policy does not allow.
- The identity EEPROM is never written, by anyone.
- One owner per bus, because one process owns all buses.

## Failure model

NAK, arbitration loss, stuck bus and deadline each answer one status. None of them takes the
service down, and none is retried silently: the client sees each one. A controller that fails to
come up leaves its devices `NOT_FOUND` and is named once.

## Security

Identity is the kernel's sender id. Every input is bounded before parsing. Bytes read are never
logged (the EEPROM holds the serial and the MAC). The consumer prints only the source of a value
(`emacd: mac source=nvmem`), never the value itself.

## Proof

Host: a controller model built from the register fact sheet
(`build/agents/legwork-i2c-factsheet-0d-2026-12-14.md`), with the stock register words as goldens
(`i2c-regs.txt`). The tests: a read through the model; the board's TLV as a golden (base address,
index 0 and 1); `test_reject_i2c_path_not_a_device`, `test_reject_i2c_without_capability`,
`test_reject_i2c_write_to_read_only_device`, `test_reject_i2c_bus_stuck_answers_io`; nvmem
`test_reject_tlv_bad_magic`, `_bad_version`, `_length_beyond_device`, `_bad_crc`,
`_mac_cell_wrong_length`, `_mac_index_beyond_count`. QEMU: unchanged (no I2C node on virt, so i2cd
is not resumed). Board: `i2cd: ready (buses=1)` and `emacd: mac source=nvmem` (TASK-0138 P2, H3b).

## Alternatives considered

- **Inside socd:** a bus with a protocol, interrupts and clients is not glue, and socd may itself
  become a client for the PMIC.
- **Inside each consumer:** the PMIC's bus will have more than one client, and two owners of one
  controller corrupt each other's transfers.
- **Raw transfers by bus and address:** a client could reach any chip on the board, and policy could
  not name what it allows.
- **MAC address from a loader fix-up or a property socd writes:** our loader has no I2C, and the
  tree is a read-only alias.
