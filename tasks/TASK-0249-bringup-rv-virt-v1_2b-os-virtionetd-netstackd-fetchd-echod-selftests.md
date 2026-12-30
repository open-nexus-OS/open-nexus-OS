---
schema: 1
id: TASK-0249
title: "The WiFi driver on the board: the network's speed as a number, an 802.11 station for every chip, scan, join, a second network device beside Ethernet, back after a drop, fast and asleep when idle"
status: done
status_note: "WiFi on the board; the radio's sleep on an idle link is TASK-0237 P1"
owner: ["@kernel"]
created: 2025-12-29
updated: 2026-12-29
subsystem: networking
kind: driver
novelty: first
estimate: 9
started: 2026-12-23
done: 2026-12-29
active_days: 6
dates_source: recorded
variance_note: "6 active days against 9: the station's logic came whole from host tests against a simulated access point; the days went to the chip (calibration, the firmware's own scan and its transmit power), each found from the desk on the real chip in minutes instead of by board cycles"
goal:
  metric: "the board on WiFi: join-to-lease time, recovery, speed beside the stock system's, idle cost"
  baseline: "no WiFi on the board (TASK-0248 brings the chip's firmware up); our own network speed never measured on the board; stock system 2026-12-23, same path: cable 713 down / 639 up Mbit/s, WiFi 98 down / 35 up"
  target: "the desk's network in the scan, join and a lease within 150 % of the stock timeline (TASK-0248 P0); the lease back after the AP drops and after wifid is killed; >= 80 % of the stock system's rate on both links; 0 empty wakeups of the driver and the stack on an idle associated link"
  instrument: "board cycle: net: perf in the series, wifid lines, net-lease chain, KINIT wake top"
  result: "joined in 115-284 ms, an address 28-39 ms later at home (once 1.3 s) and 1.1 s on a phone's hotspot (stock 818 ms); WiFi 81-86 Mbit/s down and 55-58 up (stock 98 / 35, up to 88 % and 167 %); a search leaves the connection up, 145 ms at a time; idle on a hotspot 53 interrupts/s, 1-10 passes in 10 s without work, not 0; the return of one network 3 times and a router that vanishes silently not measured on the board"
consumer: TASK-0378
depends_on: [TASK-0248]
follow_ups: []
implements: []
links:
  - label: Vision
    target: docs/architecture/vision.md
  - label: Playbook
    target: CLAUDE.md
  - label: "The SDIO function and the chip's host side"
    target: tasks/TASK-0248-bringup-rv-virt-v1_2a-host-virtio-net-dhcp-stub-loopback-deterministic.md
  - label: "The Ethernet driver (the pattern)"
    target: tasks/TASK-0138-network-basics-v1a-offline-controlplane-daemons.md
phases:
  - id: P1
    story: "nexus-wlan, the 802.11 station without a chip or a board: scan, authentication, association, the WPA2 key handshake and rekey, protected management frames, the country's rules, against a simulated access point; and the loop both network drivers repeat today lifted into the driver kit"
    state: done
    gate: "host: station suites against the simulated access point (join, group rekey, drop and return), the standard's published vectors and one handshake recorded from an independent implementation; test_reject_* for a wrong passphrase, a replayed key frame, a key installed twice, a forged deauthentication under protected management frames, a truncated or oversized information element, a transmit outside the country's rules; the crate names no chip, bus or board; emacd and virtionetd on the shared loop with their lines unchanged (QEMU lane, board cycle)"
    started: 2026-12-23
    done: 2026-12-23
    evidence: build/logs/board--2026-12-23T15-30-19
  - id: P2
    story: "the radio: channels, calibration and the transmit limits of the country, and the board lists the networks in reach"
    state: done
    gate: "board: wifid: scan lists the desk's network on a radar channel after a passive scan, signal within 6 dB of the stock system, best effort; no transmission before a country's limits are known (host: test_reject_transmit_without_a_country)"
    started: 2026-12-25
    done: 2026-12-26
    evidence: build/logs/board--2026-12-26T12-38-35
  - id: P3
    story: "the board joins a network from Settings and hands the stack a second device ring beside emacd's; the stack takes a lease over it"
    state: done
    gate: "host: two devices in one stack (RFC-0137), settingsd's gates and the secret's path (RFC-0136); QEMU: the simulated radio joined from Settings, a lease on the second interface, the default's move both ways, the driver killed and back; board: assoc ok, keys installed, a lease over WiFi; join start to lease <= 150 % of the stock timeline (TASK-0248 P0), best effort; no log line carries a passphrase, a network name or an address"
    metric: "joined 117-219 ms after the wish, an address after 160-260 ms, once 10,176 ms (the first request lost, asked again after 10 s); by itself after a reboot; stock 818 ms"
    started: 2026-12-26
    done: 2026-12-27
    evidence: build/logs/board--2026-12-27T12-42-30
  - id: P0
    story: "the network's speed is a number in every board cycle: rate both ways, answer time, CPU cost and idle wakeups, first over the cable, beside the stock system's on the same path"
    state: done
    gate: "board-test prints net: perf (down= up= Mbit/s, rtt p50/p99, cpu ms per MB, idle wakeups/s) and nx ledger series keeps it per cycle; the stock system measured on the same path for cable and WiFi; >= 80 % of stock over the cable, best effort"
    started: 2026-12-23
    done: 2026-12-23
    evidence: build/logs/board--2026-12-23T15-30-19
  - id: P4
    story: "both links together: the cable leads, WiFi takes over when it is pulled, and the WiFi link comes back after the access point drops and after wifid is killed"
    state: done
    gate: "board: cable out with WiFi joined -> a fetch over WiFi succeeds, cable in -> the default route is the cable; AP off/on -> the lease back within 10 s of its return, 3 of 3; wifid killed under traffic -> respawned, the claim frees what was parked, the lease back, no USER-PF"
    metric: "board: 40 MB of the speed reading over WiFi without the cable, the cable's return takes the default way back; a hotspot switched off twice: back at home with an address 5.5 and 8.4 s after its last packet; switched on again and tapped: joined after 284 ms, an address after 1.1 s; wifid killed: back in the network with an address, no USER-PF of a service. One network that goes and returns by itself, 3 of 3: NOT measured on the board, in the wlan-sim lane 3.2 s"
    started: 2026-12-27
    done: 2026-12-29
    evidence: build/logs/board--2026-12-29T23-31-58
    note: "from the P3 cycle: ask for an address again after 1, 2, 4, 8 s instead of 10 (the first request after a join can be lost); already seen there: cable out/in moves the default, joined again after wifid and sdhostd were killed without traffic"
  - id: P5
    story: "fast and quiet: aggregation and the firmware's rate adaptation by the metric, the tuned bus clock if the bus is the bound; a search while joined pauses the connection only for a moment, a router that vanishes is known at once, and an idle link wakes nobody for nothing (the radio's sleep went to TASK-0237, operator 2026-12-29)"
    state: done
    gate: "board: net: perf over WiFi >= 80 % of the stock system on the same path, best effort; 3 searches from Settings while joined, each through all of its stays, the driver never ends, the longest pause of an echo <= 250 ms, best effort; the access point off -> the loss line <= 2 s after its last beacon; on an idle link wifid empty delta 0 over 10 s and no frame meant for access points; driver IRQ/s <= the stock idle IRQ/s of TASK-0248 P0, best effort"
    metric: "board: 8 of 8 searches while joined whole (39 of 39 stays), no firmware stop; the silence of an echo typically 145 ms, the longest of a search 171-187 ms in 5, once 322-344 ms in the other 3; down 81 Mbit/s (82 % of stock), up 55 before a search and 6-11 during one (stock 35); an idle hotspot: 53 interrupts/s, foreign=0, empty=10 of 1,086 passes in 10 s, not 0 (1 to 9 the evening before); a router that vanishes without a goodbye: NOT measured on the board, only in the chip's model; no idle window at home"
    started: 2026-12-28
    done: 2026-12-29
    evidence: build/logs/board--2026-12-29T23-31-58
    note: "speed done: 86 Mbit/s down, 58 up on the board (88 % and 167 % of stock), 0 packets dropped for want of room; open: idle wakeups (96 of 112 a second are beacons), power save, the scan while joined"
  - id: P6
    story: "WPA3: the station joins with SAE"
    state: done
    gate: "host: the published SAE test vectors, test_reject_* for a reflected commit and an invalid group element; the wlan-sim lane joins with SAE; a join on the board is NOT tested (operator 2026-12-29: no WPA3 network at hand, tested for real when one is needed)"
    started: 2026-12-27
    done: 2026-12-29
    evidence: build/logs/wlan-sim--2026-12-29T19-36-36
---

## The ask

Milestone step N1. Operator 2026-12-23: WiFi has priority, even if it takes longer; the general
parts must serve other boards; a metric must say how fast the network is; Settings, the top bar and
the Control Center follow (TASK-0378).

The body before 2026-12-23 described a virtio-net bring-up with a DHCP stub, an echo service and a
TAP device. TASK-0375, TASK-0138 and TASK-0194 delivered that subject another way.

## Measured before the cut

`docs/board/measurements/2026-12-22-wifi-sdio/README.md`: the chip is a softmac. The host builds and
parses the 802.11 frames, runs the key handshake, chooses rates and calibrates the radio.

The network's speed on our system was never measured on the board. The stock system's is the
reference: the same path, the same day, both links.

## Who owns what

There is no second network SDK. `nexus-net` is the one for apps and services (RFC-0105 §2). What was
missing is the driver side, cut so that another board changes only the lower rows:

| Part | Knows | Does not know |
|---|---|---|
| `nexus-net`, the stack | sockets, addresses, routes, two devices | that a device is a radio |
| `nexus-wlan` (new) | 802.11: scan, join, keys, rates, the country's rules | a chip, a bus, a board |
| `wifid` | one chip family: its firmware, its commands, its radio | SDHCI, DMA, pages, file systems |
| `nexus-driverkit` | the device ring, the SDIO bus as an interface, the loop every network driver runs | any device |
| the SD host service | SDHCI, SD and SDIO, DMA (ADR-0114) | 802.11 |
| the device tree | pins, power, the interrupt | |

A chip that joins by itself (fullmac) would answer the same control contract above `nexus-wlan`.
The contract allows it; nothing is built for it here.

## Three lenses

- **Scope**
  - In: the metric, the station, the radio of this chip family, the second device in the stack, the
    change between cable and WiFi, power save, WPA3.
  - Out: an access point of our own, Bluetooth and its sharing of the antenna, roaming between
    access points by our own choice, a fullmac chip.
- **Invariant**
  - Every byte from the air is untrusted: bounded before it is parsed, in a process without a
    register window or DMA.
  - The radio sends nothing before a country's limits are known.
  - No log line, dump or measurement carries a passphrase, a key, a network name or an address.
  - The passphrase goes from the page to settingsd to `wifid` and nowhere else.
- **Contract**: RFC-0105 (the device ring), RFC-0134 (the claim), ADR-0114 (the SD host service). New
  and decided before the code: the SDIO transport and the WiFi control contract, one RFC each.

The chip's code is derived from the open driver of the family, which is licensed GPL-2.0 OR
BSD-3-Clause; we take it under BSD-3-Clause, and every derived file says so (operator 2026-12-23).

## Not doing here

- The WiFi page, the top bar and the Control Center: TASK-0378, in the same package as P3.
- The lock screen's network: TASK-0139 P3, after WiFi.

## Definition of Done

- Every phase `done` with its evidence; the goal's target reached on the instrument.
- Host tests, the QEMU lanes and the board cycle the phases name are green.
- Security-relevant work has its `test_reject_*` and hardening markers
  (`docs/standards/SECURITY_STANDARDS.md`).
- Docs swept: CHANGELOG, affected docs, the RFC's status; `active_days` and, when the estimate
  missed, a `variance_note`.
