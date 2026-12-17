---
schema: 1
id: TASK-0299
title: "Time sync v1 (seed): SNTP client in time-syncd → timed anchor refinement"
status: done
status_note: "planned for milestone step N4 (2026-12-11): SNTP on the socket contract, the board's RTC as second source"
owner: ["@runtime"]
created: 2026-07-21
updated: 2026-12-17
subsystem: networking
kind: service
novelty: variant
estimate: 4
started: 2026-12-16
done: 2026-12-17
active_days: 2
dates_source: recorded
variance_note: "estimate 4 d, 2 active days: the i2c controller driver and the socket contract of TASK-0138 carried most of it; a second day went to the board (a clock word that reads zero, the lock sites of TASK-0330 P11)"
goal:
  metric: "real time on the board"
  baseline: "the board boots without a valid time (walltime rtc FAIL is allow-listed)"
  target: "time within 100 ms of a reference after boot, the time zone set, the RTC as a second source"
  instrument: "board cycle: timed lines"
  result: "board 2026-12-17: after a reset the RTC-anchored clock is 73.8 ms from network time (target < 100 ms, best effort), later samples within 4 ms; after a power loss the RTC's reset value is reported unset and network time anchors within the lane's wait; the RTC is written and read back every boot; SELFTEST: walltime rtc FAIL left the board's allow-list; clock tz ok"
consumer: TASK-0194
depends_on: [TASK-0297]
implements: [RFC-0076, RFC-0131]
links:
  - label: Vision
    target: docs/architecture/vision.md
  - label: Playbook
    target: CLAUDE.md
  - label: "Wall-clock baseline"
    target: tasks/TASK-0297-time-v1-rtcd-walltime-tz-live-clock.md
phases:
  - id: P1
    story: "an SNTP client on the socket contract refines timed's anchor; the retry is a declared protocol deadline"
    state: done
    gate: "host: offset math and test_reject_* (kiss-of-death, bad stratum, wrong origin); QEMU: timed anchored from a host server"
    started: 2026-12-16
    done: 2026-12-16
    evidence: build/logs/dhcp--2026-12-16T18-24-25
  - id: P2
    story: "the board sets real time and its zone at boot from the network; the PMIC's RTC (behind the SoC's I2C controller; no backup cell, the SoC RTC is disabled) carries the time across a reset and is written once network time is known"
    state: done
    gate: "board: timed offset < 100 ms, best effort; the PMIC RTC read over I2C (the controller driver of TASK-0138 P2) carries the time across a reset (SELFTEST: walltime rtc ok); after a power loss its reset value (2000-01-01) is reported unset, never taken as time, and the network time (SNTP from the lease's server) wins, a recorded last time only as a lower bound; the RTC is written after the first network time; host: PMIC RTC suites with test_reject_rtc_reset_value, test_reject_* for NAK, bus deadline, out-of-range date (2026-12-14-ethernet-entropy-clock)"
    started: 2026-12-16
    done: 2026-12-17
    evidence: build/logs/board--2026-12-17T15-07-48
    note: "board 2026-12-17, three boots green (121 rungs each): after a reset the RTC we wrote carried the time (first offset -73.8 ms, target < 100 ms best effort; 352 ms with the RTC as the stock system left it), after a full power loss it read its reset value and was reported unset, network time (the lease's server) anchored and the RTC was written and read back. socd writes the bus's clock word unread (it reads zero whatever it holds). Logs board--2026-12-17T14-07-54, 14-26-12, 15-07-48."
---

## Context (seed)

TASK-0297 anchors walltime from the goldfish RTC at boot. Long-running or
RTC-less systems need network time. `source/services/time-syncd` and
`userspace/time_sync` are placeholders today (echo stubs) — this seed
reserves the follow-up so RFC-0076 can pin NTP as an explicit non-goal.

## Scope sketch (to be turned into a full ledger when scheduled)

- SNTP (RFC 4330 subset) client in time-syncd over netstackd UDP; bounded
  parsing of server replies (`test_reject_*` for malformed/oversized).
- New vetted timed op for anchor refinement: accepted **only** from
  time-syncd's `sender_service_id`, sanity-bounded step (reject wild jumps,
  slew-not-step within a small window) — pinned in an RFC extension before
  implementation.
- Honest markers: `timesync: anchored (sntp)` only after a validated
  round-trip; no marker on stub behavior.
- Policy: outbound NTP endpoint config via settingsd key; deny-by-default
  posture for the new timed op.

## Blocking prerequisites

- netstackd UDP readiness for guest-side clients in QEMU (verify before
  scheduling).
- RFC seed extending RFC-0076 (anchor-refinement contract) — required first.
