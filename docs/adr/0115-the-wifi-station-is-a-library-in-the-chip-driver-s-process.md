<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# ADR-0115: the WiFi station is a library in the chip driver's process; the driver never sees a passphrase

- Status: Proposed (TASK-0249 P1, 2026-12-23)
- Date: 2026-12-23
- Links:
  - Tasks: `tasks/TASK-0249-bringup-rv-virt-v1_2b-os-virtionetd-netstackd-fetchd-echod-selftests.md`
  - RFCs: RFC-0136 (the WiFi control contract), RFC-0135 (the SDIO transport), RFC-0105 (the device ring)
  - ADRs: ADR-0114 (the chip driver holds no window), ADR-0111 (an app's events pair)
  - Decision source: `build/agents/arch-wlan-n1-2026-12-23.md` D3, D4

## Context

The board's WiFi chip leaves the 802.11 station to the host: management frames, the key handshake,
the choice of a network. That code parses bytes anybody nearby can send. It could sit in a service
of its own, in the network stack, or with the chip's driver.

## Decision

- **`nexus-wlan` is a library**, `userspace/nexus-wlan`: a pure state machine that takes events and
  returns actions. It names no chip, no bus and no board, and is written from the standard.
- **It runs in the chip driver's process.** That process holds no register window, no interrupt line
  and no memory a device knows (ADR-0114), so there is no hardware authority to separate it from. A
  process between station and chip would add two hops to every batch of data, and the measured
  limit of the stock system is exactly that kind of cost.
- **What must be separated from it is the secret.** settingsd takes the passphrase, derives the
  network's key and wipes it. The driver asks for the key of the one network it is joining
  (2026-12-26: from the vault, ADR-0117; settingsd keeps no secret).
- **What the chip's firmware can do is a capability word.** The library's functions do the rest, so
  a chip with less firmware uses the same station.
- **The surfaces reach this process through the stack's introduction** (RFC-0136), never by a route
  that names a driver: an app does not know which chip a machine has.
- **A chip that joins by itself** links only the library's `control` part.

## Consequences

- A fault in a parser costs the driver's process and the network keys it can ask for, never a
  passphrase. init starts it again.
- The station is tested against a model access point without a chip, and against vectors that are
  not ours: the standard's, and a handshake recorded from an independent implementation.
- A second chip family writes a driver, not a station.

## Alternatives

- **A station service between stack and driver**: two hops for each batch, no authority removed.
- **The station in the network stack**: the stack would know what a radio is, and one process would
  parse the air and hold every socket.
- **A broker for scan results and state**: ADR-0111 refused one; its events row carries the record.
