<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# ADR-0114: a page of registers is one device with one owner; the SD host service owns both hosts of the shared page

- Status: Proposed (TASK-0248 P0, 2026-12-22); built in P2 (`sdhostd`, init's page group), its board
  proof is open
- Date: 2026-12-22
- Links:
  - Tasks: `tasks/TASK-0248-bringup-rv-virt-v1_2a-host-virtio-net-dhcp-stub-loopback-deterministic.md` (P1, P2)
  - RFCs: RFC-0017 (the device window grant), RFC-0098 C3 (device descriptors from the tree),
    RFC-0134 (one steward per device record)
  - ADRs: ADR-0109 (device tenure), ADR-0067 (one block owner; untouched)
  - Measurements: `docs/board/measurements/2026-09-24-emmc-sdhci/README.md` (the shared page),
    `docs/board/measurements/2026-12-22-wifi-sdio/README.md` (the chip is a softmac)
  - Decision source: `build/agents/arch-tenure-adoption-sdio-page-2026-12-22.md` §4

## Context

On the board the host of the WiFi function (`mmc@d4280800`) and the microSD host (`mmc@d4280000`)
lie in one 4 KiB page, 0x800 apart. The MMU maps pages: a window for one host is a window for both,
and with it both DMA engines. A grant that names one host would be an over-grant nobody sees. When this
was decided, init skipped the unaligned base, so neither was granted.

The chip runs no 802.11 join of its own. The code that parses frames from the air will run on our
side, and it must not sit in a process that can program a bus master.

## Decision

- **The page is the unit of authority.** The nodes whose register pages intersect are one device:
  one record in the kernel, one tenure, one owner process.
- **The owner is the SD host service.** It knows SDHCI and the SD/SDIO bus, nothing of 802.11 and
  nothing of file systems. The WiFi chip driver is its client over an SDIO transport (CMD52, CMD53,
  the function's interrupt; data in an object the owner made). The client holds no register window
  and names no DMA memory.
- **The claim covers the page.** The owner resets both hosts and reads both resets back before it
  claims. The microSD host then stays idle until a card reader is planned.
- **init enforces it from the tree, without knowing a board.** Enabled nodes whose pages intersect
  form a group; a group goes to exactly one service, as one window. A group bound to two owners is
  granted to neither, by name (`init: FAIL plane <name> (page 0x… has two owners)`). init keeps the
  page ranges it granted and refuses a second service a range that intersects one.

Out of scope: the card reader, a descriptor with more than one interrupt line (needed when the
microSD host is driven), the transport's wire format (an RFC seed of TASK-0248 P1).

## Consequences

- **Positive**: no process maps a register of a device it does not own; the kernel needs no change
  (it already refuses a second, different description of a page); the parser of frames from the air
  has less hardware authority than any other driver.
- **Negative / accepted cost**: one process hop per SDIO transfer. The stock driver issues about
  300 single register accesses a second on an idle link, so the transport has to carry batches.
- **Named residuals**: a disabled node's registers in a granted page are within the owner's reach. A
  machine that boots from a card in that slot binds the page to the block owner; its WiFi plane is
  then refused and says so.
- **Follow-ups**: TASK-0248 P1 writes the chip driver against an SDIO bus trait; P2 puts the process
  boundary there and builds init's page group with `test_reject_page_shared_by_two_owners`,
  `test_reject_second_grant_into_a_granted_page` and
  `test_reject_page_group_with_unequal_reach_or_coherence`.

## Alternatives considered

- **A grant smaller than a page**, each register access through the kernel: a trap per access on a
  chatty bus, and the kernel would hold a register filter for one board's layout.
- **The block service owns the page**: the system disk's owner would carry a bus that a remote party
  loads, and it is not restarted when it dies.
- **The chip driver owns the page**: the largest parser of untrusted frames could command the card
  slot and program two bus masters.
- **Two grants of the same page, by agreement**: the silent over-grant this decision exists to refuse.
