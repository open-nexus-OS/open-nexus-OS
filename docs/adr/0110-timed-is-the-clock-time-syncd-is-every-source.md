<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# ADR-0110: timed is the clock, time-syncd is every source; time enters through `time.set`

- Status: Proposed (TASK-0299, 2026-12-16)
- Date: 2026-12-16
- Links:
  - Tasks: `tasks/TASK-0299-time-sync-v1-sntp-seed.md` (P1, P2)
  - RFCs: `docs/rfcs/RFC-0131-time-enters-timed-through-one-door-sources-in-time-syncd-bounds-in-timed.md`
    (the contract), RFC-0076 (wall clock v1, two lines superseded), RFC-0130 (I2C, amended)
  - Decision source: `build/agents/result-architect-task0299-time-2026-12-16.md`
  - Supersedes: ADR-0012 (time sync architecture, a placeholder design)

## Context

timed answers every sleep and deadline of the fleet. It also anchors the wall clock once from the
goldfish RTC. The board has no goldfish device. Its only RTC sits on the PMIC behind an I2C bus
and loses the time on a power loss: it comes back at 2000-01-01. Network time needs a UDP client
and a parser. TLS needs a "now" it can trust, or none at all. If timed read an I2C device or
spoke SNTP, the fleet's timer authority would take a blocking exchange into a driver and a network
parser into its loop.

## Decision

- **timed is the one wall clock and holds no hardware.** Its goldfish read is deleted.
- **time-syncd, an OS service, owns every time source:** the RTC (from the tree by compatible:
  goldfish over MMIO, the PMIC RTC through i2cd) and SNTP over the stack's UDP client. It never
  serves time.
- **Time enters timed only through `OP_SET_WALLTIME`.** It is accepted only from a holder of the
  capability `time.set`, asked of policyd for the kernel's sender id; deny-by-default.
- **Bounds** (floor 2026-12-01, ceiling 2100, pair age, uncertainty) and the step and slew rules
  live in timed (RFC-0131). The floor is what makes any RTC reset value "unset".
- **Out of scope:** persisting a last time, authenticated network time, RTC alarms, PMIC
  regulators.

## Consequences

- **Positive:**
  - The timer authority stays hardware-free and parser-free.
  - One door, one capability and one bound make the clock reviewable.
  - TLS gets `None` instead of a reset value.
  - The same service carries QEMU and the board.
- **Negative / accepted cost:**
  - A new boot service (topology, init, policy rows).
  - timed gains a policyd route and a reply inbox.
  - i2cd becomes multi-bus, with function nodes and register windows.
  - SNTP is unauthenticated: an on-path attacker can set a time ≥ the floor within the first
    three sets.
- **Follow-ups:** authenticated time, and a persisted last time as a lower bound after a power
  loss.

## Alternatives considered

- **timed reads the RTC (RFC-0076 as written):** a blocking I2C exchange or a stray-dropping reply
  inbox in the timer loop, plus board knowledge in the authority.
- **SNTP inside netstackd:** the socket owner would hold `time.set`.
- **A hard-coded sender-id compare:** a second permission mechanism beside policyd.
