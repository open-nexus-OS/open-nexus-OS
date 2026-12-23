---
schema: 1
id: TASK-0248
title: "The SDIO function and the WiFi chip's host side: measured on the stock system, host-tested against its recorded frames, the chip's firmware up on the board"
status: in_progress
status_note: "P0 measured and decided 2026-12-22 (softmac; ADR-0114). P1 waits for the operator's cut of N1"
owner: ["@kernel"]
created: 2025-12-29
updated: 2026-12-22
subsystem: networking
kind: driver
novelty: first
estimate: 3
started: 2026-12-22
dates_source: recorded
goal:
  metric: "the WiFi chip's bring-up as the stock system drives it, reproduced by our SDIO function driver"
  baseline: "no SDIO function driver, no WiFi host interface; the SDIO host shares one 4 KiB page with the microSD host (TASK-0246 P0)"
  target: "100 % of the recorded bring-up sequence (SDIO commands, firmware download, the chip's first events) replayed byte-exact on the host; on the board the chip's firmware answers within 120 % of the stock load time"
  instrument: "host suites against the recorded frame set + board cycle (the driver's bring-up lines)"
consumer: TASK-0249
depends_on: [TASK-0377]
follow_ups: []
implements: []
links:
  - label: Vision
    target: docs/architecture/vision.md
  - label: Playbook
    target: CLAUDE.md
  - label: "SDHCI core and the shared page (measured)"
    target: docs/board/measurements/2026-09-24-emmc-sdhci/README.md
  - label: "Device tenure (claim after reset)"
    target: tasks/TASK-0377-a-device-keeps-its-dma-memory-until-the-next-driver-claims-it-device-tenure-in-t.md
phases:
  - id: P0
    story: "the stock system's WiFi measured first: the chip and its SDIO function, bus clock and width, the firmware it loads, the scan-join-lease timeline, its idle power state, a recorded frame set; and the shared SDIO page decided"
    state: done
    gate: "a measurement note in docs/board/measurements/: chip and SDIO vendor/device id, fullmac or softmac (who runs the 802.11 join and WPA: the chip or the host), SDIO clock and bus width, firmware files with size and sha256, scan/auth/assoc/key/lease timeline in ms, stock idle IRQ/s on an associated link, a recorded frame set of the bring-up and one join; an ADR for the 4 KiB page shared by mmc@d4280800 and mmc@d4280000 (one owner of both hosts or a sub-page grant), no over-grant"
    started: 2026-12-22
    done: 2026-12-22
    evidence: docs/board/measurements/2026-12-22-wifi-sdio/README.md
    note: "softmac, SDR104 at 187.5 MHz, firmware 275,360 bytes, first event at 1,244 ms, idle about 350 IRQ/s; ADR-0114: one owner for both hosts of the page"
  - id: P1
    story: "the SDIO function and the chip's host interface, host-tested against the recorded frames: CMD52/CMD53, function enable and block size, the firmware download, the chip's command and event channel"
    state: planned
    gate: "host: the recorded bring-up replayed byte-exact (100 % of recorded commands), event parser suites; test_reject_* for a truncated or oversized event, an unknown event id, a firmware image whose sha256 is not in the provenance list, a CMD53 beyond the function's block window; just diag, just check"
  - id: P2
    story: "on the board the SDIO host comes up through socd, the driver claims its device after its own reset, and the chip's firmware runs under the provenance gate"
    state: planned
    gate: "board: the SDIO function enumerated with P0's vendor/device id, firmware loaded and the chip's first event within 120 % of the stock load time, best effort; the device claimed (TASK-0377) before any DMA memory is named; the microSD host untouched (blkd lines and board-test rungs unchanged)"
---

## The ask

Milestone step N1: WiFi comes last in the network lane. This task ends where the chip's firmware
answers on its command and event channel. Scanning, joining and the keys are TASK-0249.

The body before 2026-12-22 described a virtio-net bring-up with a DHCP stub. TASK-0375 and RFC-0105
delivered that subject another way.

## Measured before the cut

`docs/board/measurements/2026-12-22-wifi-sdio/README.md`, on the stock system, associated:

- SDIO function vendor `0x024c`, device `0xb852`, one I/O function; SDR104 at 1.8 V, 4 bit,
  187.5 MHz actual. 31 ms from CMD0 to the first function register.
- **Softmac.** The host builds and parses the 802.11 frames; the key handshake runs in a host
  process. The estimates of this task and of TASK-0249 were made before that was known.
- Firmware: 275,360 bytes in 139 packets, downloaded twice, 40 ms each. It is an array inside the
  stock driver module; no separate licence for the image was found.
- The chip's first event 1,244 ms after CMD0 (P2's 120 % is measured against this).
- An idle associated link costs the stock system about 350 interrupts/s and 306 CMD53/s.
- The recorded set for P1: `bringup-commands.txt` (every command to 710 ms, firmware packets as
  length and digest) and `channel.txt` (kind, length and time of every channel packet). Neither
  holds an address, a network name or a key.

The host of the WiFi function (`mmc@d4280800`) and the microSD host (`mmc@d4280000`) lie in one
4 KiB page. Decided in `docs/adr/0114-a-page-of-registers-is-one-device-with-one-owner.md`.

## Three lenses

- **Scope**
  - In: the SDIO bus over the SDHCI core (CMD52, CMD53, function setup), the chip's host interface
    up to its first event, the SD host service that owns the page, init's page group, the firmware's
    provenance.
  - Out: 802.11, WPA, a card reader, power states of the radio.
- **Invariant**
  - No process maps a register of a device it does not own: `test_reject_page_shared_by_two_owners`,
    `test_reject_second_grant_into_a_granted_page`,
    `test_reject_page_group_with_unequal_reach_or_coherence`.
  - The chip driver holds no register window and names no DMA memory.
  - Both hosts of the page are reset, and both resets read back, before the one claim.
- **Contract** — ADR-0114; RFC-0134 (the claim); the SDIO transport between the owner and the chip
  driver is a new service wire: its RFC seed is part of P1.

## Open for the operator

- N1's cut after the softmac result: TASK-0249 has to bring an 802.11 station, and both estimates
  need a new base. Nothing of P1 starts before that.
- The firmware image's licence: P2's provenance gate cannot pass without one.

## Not doing here

- Joining a network, scanning, rate selection, the radio's calibration: TASK-0249.
- A block service on the microSD host: its own decision when a card reader is planned.

## Definition of Done

- Every phase `done` with its evidence; the goal's target reached on the instrument.
- Host tests, the QEMU lanes and the board cycle the phases name are green.
- Security-relevant work has its `test_reject_*` and hardening markers
  (`docs/standards/SECURITY_STANDARDS.md`).
- Docs swept: CHANGELOG, affected docs, the RFC's status; `active_days` and, when the estimate
  missed, a `variance_note`.
