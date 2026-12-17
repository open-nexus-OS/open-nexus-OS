---
schema: 1
id: RFC-0131
title: "Time enters timed through one door: sources in time-syncd (RTC, SNTP), bounds in timed"
status: draft
owners: ["@runtime"]
created: 2026-12-16
subsystem: networking
tasks: [TASK-0299]
depends_on: [RFC-0076, RFC-0105, RFC-0130]
links:
  - label: ADR
    target: docs/adr/0110-timed-is-the-clock-time-syncd-is-every-source.md
  - label: "Decision (architect, 2026-12-16)"
    target: build/agents/result-architect-task0299-time-2026-12-16.md
  - label: "Measurement (the clocks, the PMIC RTC)"
    target: docs/board/measurements/2026-12-14-ethernet-entropy-clock/README.md
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# RFC-0131: Time enters timed through one door

## Why

timed anchors the wall clock once at boot from the goldfish RTC (RFC-0076). That leaves two gaps:
- On the board there is no goldfish device, so the board boots with no valid time, and
  `SELFTEST: walltime rtc FAIL` sat on the allow-list (removed 2026-12-17, when the board's three
  boots — after a reset, after our own write, after a power loss — read green).
- The board's only RTC is the PMIC's. It keeps time across a reset, but not across a power loss:
  it comes back at its reset value 2000-01-01 (measurement 2026-12-14, "The clocks").

TLS on the device (RFC-0129, TASK-0194 P2) takes `Clock::unix_now() -> Option<u64>`, where `None`
means no trusted time and no handshake. So a reset value served as time is a security defect, not
a cosmetic one. Time from the network and an RTC on an I2C bus both need a contract: who may set
the clock, within which bounds, and what counts as "unset".

## Scope

- **Owns:**
  - the authority split between timed and time-syncd;
  - the ops `OP_SET_WALLTIME` and `OP_CLOCK_STATE`, the capability `time.set`, and the bounds;
  - the step and slew rules;
  - the SNTP client subset, the server candidates, and the RTC source rules;
  - the failure model and the markers.
- **Does not own:**
  - the wire of the existing ops, tz-lite and the zone key (RFC-0076, RFC-0078);
  - the I2C bus ownership (RFC-0130, amended in two lines);
  - the stack's control ops (RFC-0105; this RFC adds one `IF_INFO` row);
  - TLS (RFC-0129).

This RFC supersedes two normative lines of RFC-0076: the authority diagram "timed reads the RTC",
and the security floor "no IPC op accepts externally supplied time in v1".

## Contract (normative)

### Authority

- **timed** is the one wall clock (UTC) and holds no hardware. Time enters it only through
  `OP_SET_WALLTIME`. The monotonic clock, sleeps, registrations and every loop deadline are never
  touched by a set.
- **time-syncd** owns every source: the RTC (chosen from the tree by compatible) and SNTP over the
  stack's UDP client. It never serves time to anyone.
- **Who may set:** only a holder of `time.set`. timed asks policyd for the kernel's
  `sender_service_id`; anything but Allow is `DENIED`. In v1 only time-syncd holds `time.set`.

### Ops (`'T','M'` family, version 1, little-endian, additive)

- `OP_SET_WALLTIME = 5`:
  - request `[T,M,1,5, nonce:u32, source:u8, rsv:u8=0, epoch_ns:u64, mono_ns:u64,
    uncertainty_ns:u32]` (30 bytes);
  - reply `[T,M,1,0x85, status:u8, nonce:u32, applied:u8, offset_ns:i64]` (18 bytes);
  - `source`: 1 RTC, 2 NETWORK;
  - `applied`: 0 none, 1 anchored, 2 stepped, 3 slewing.

  The caller sends a pair: UTC `epoch_ns` at the monotonic instant `mono_ns`, both read against
  the kernel's clock, so IPC delay does not enter the time.
- `OP_CLOCK_STATE = 6`:
  - request `[T,M,1,6, nonce:u32]`;
  - reply `[T,M,1,0x86, status, nonce:u32, source:u8 (0 unset, 1 rtc, 2 network), flags:u8,
    uncertainty_ns:u32]` (15 bytes; unset: `uncertainty_ns = u32::MAX`);
  - `flags`: bit 0 = an RTC reading anchored this boot, bit 1 = network-confirmed, bit 2 = slewing;
  - read-only; any caller with a timed route.
- `OP_AWAIT_WALLTIME = 7`:
  - request `[T,M,1,7, nonce:u32, want_source:u8, rsv:[u8;3], deadline_mono_ns:u64]` (20 bytes;
    `want_source` 0 = any anchor, else answered once the clock runs on that source);
  - reply: the `OP_CLOCK_STATE` layout with op `0x87`;
  - held by timed like a sleep: answered at once when the clock has an anchor, else at the set
    that anchors it, at the latest at the caller's deadline with the state as it is then (unset
    = source 0). Deadline ≤ now + 30 s (`INVALID_ARGS` beyond), at most 8 held (`OVER_LIMIT`).
  - Why: the proof harness starts before time-syncd; this is its ordering edge to the first
    anchor — an event, not a poll — and a machine without any source ends in an honest
    "unset", not a hang.
- New statuses: `DENIED = 7` (no `time.set`) and `REFUSED = 8` (a bound; the state is unchanged).
  A 30-byte set with an unknown `source` or `rsv ≠ 0` is `INVALID_ARGS`, a wrong length or
  header `MALFORMED` — both before policyd is asked. The bounds are inclusive (the floor and the
  ceiling themselves are times). A slew counts as an accepted network set toward the three that
  close the backward step; a refused set counts toward nothing.
  `OP_GET_WALLTIME` is unchanged on the wire and no longer triggers any hardware read.
- A length other than the op's exact length is `MALFORMED`.

### Bounds (consts in timed, relations const-asserted)

- **Floor and ceiling.** `WALL_FLOOR = 2026-12-01T00:00:00Z` and `WALL_CEIL = 2100-01-01T00:00:00Z`;
  a time outside them is `REFUSED`.
  - This one rule makes every RTC reset value "unset". There is no chip-specific compare.
  - The floor only moves forward with releases.
  - "A recorded last time" is the floor plus the in-boot ratchet below. Nothing is persisted in v1
    (operator 2026-12-16).
- **Pair age.** `mono_ns ≤ now` and `now − mono_ns ≤ 2 s`, otherwise `REFUSED`.
- **Uncertainty.** `uncertainty_ns ≤ 1 s`, otherwise `REFUSED`.

### Step and slew

| state | RTC set | NETWORK set |
|---|---|---|
| unset | anchor | anchor |
| rtc (not confirmed) | `REFUSED` (one RTC reading per boot) | step, either direction (network wins) |
| network-confirmed | `REFUSED` | see below |

For a NETWORK set when the clock is network-confirmed:
- `|offset| ≤ 500 ms`: slew at 500 ppm;
- a forward step beyond the window is allowed;
- a backward step beyond the window is allowed only within the first 3 accepted network sets of
  the boot, and `REFUSED` afterwards, with one line per occurrence.

A slew is a ramp that is folded into the anchor at the next set. Between two sets a wall read
never goes backward.

### SNTP (client only, a subset of RFC 4330)

- **Request:** 48 bytes. LI 0, VN 4, mode 3; transmit = a 64-bit nonce; everything else zero.
- **Reply:** parsed over its first 48 bytes. It is accepted only if all of these hold:
  - length ≥ 48, mode 4, VN 3 or 4, LI ≠ 3, stratum 1..=15, transmit ≠ 0;
  - origin = our nonce;
  - it comes from the queried address and port, while one query is outstanding;
  - T3 ≥ T2;
  - delay = (t4 − t1) − (T3 − T2) is within 0..=2 s;
  - root delay < 1 s and root dispersion < 1 s.
- **Sample:** the pair `(T3 + delay/2, t4)` with uncertainty `delay/2 + root dispersion`. No local
  wall clock enters it, so "unset" and "refine" use one formula.
- **Attribution:** the address and the origin are checked before anything the reply says about
  the server. A reply that fails either (or is short, or not a server's) is a stray: it never
  counts against the server — no rotation, no backoff, no kiss — and the query stays out until
  its deadline. A forged kiss from off the path therefore does nothing.
- **NTP era:** a seconds field below `0x8000_0000` is era 1 (2036 and later).
- **Kiss-of-death** (stratum 0): `RATE` doubles that server's interval; `DENY` and `RSTR` drop the
  server until the next address or settings change. A kiss is never taken as time.
- **Schedule:** declared `Protocol` deadlines and one timer.
  - The reply deadline is 2 s.
  - Never two queries to one server within 15 s, across candidate lists too: a new list (a name
    resolved, a lease renewed, the setting changed) restarts the cadence but keeps the gap, and a
    query still out to a server in the new list stays out. The last eight queries are
    remembered; with all eight inside 15 s the next query waits until the oldest ages out.
  - After the first accepted set, the confirming query follows at 16 s; then 64 s, 256 s and
    1024 s; steady at 1024 s.
  - No reply: move to the next candidate, with a per-server backoff that doubles from 16 s to
    1024 s.
  - No address: no deadline is armed.

### Server candidates (in this order)

1. The settings key `time.server`, when it is not empty: `host[:port]` (port 123 by default),
   where `host` is a dotted IPv4 address or a DNS name (RFC 1123 labels, ≤ 253 bytes).
   Validated by settingsd.
2. The lease's option 42 servers (at most two). The client asks for option 42 in its parameter
   request list.
3. The built-in default `pool.ntp.org` (operator 2026-12-16), kept as data in the key table's
   default column.

A name is resolved through the stack's resolver (`RESOLVE`). A candidate that gives no valid
answer is rotated. time-syncd watches the `time.` prefix: a change restarts the candidate list.
The logs never carry a server address, only `server=settings|lease|default`.

`IF_INFO` (RFC-0105 §2, version 1): the reply grows by `ntp0[4], ntp1[4]` (28 → 36 bytes). An
unused entry is `0.0.0.0`. The version-2 additions reserved for TASK-0139 follow after them.

### RTC sources

- The source is chosen from the tree by compatible, and disabled nodes are skipped:
  - `google,goldfish-rtc` → MMIO (QEMU);
  - the PMIC's RTC function child → i2cd by the node's path, class `i2c.rtc` (board).
  - Nothing names a board.
- The RTC is read once at start, before `time-syncd: ready`, and submitted with `source=RTC` and
  an uncertainty of 1 s.
- The PMIC RTC (measured 2026-12-16):
  - six binary registers at 0x0d (second, minute, hour, day−1, month−1, year−2000);
  - read in one burst, and read again until two consecutive reads agree on the second (≤ 20 tries);
  - a write clears `RTC_EN` (0x1d bit 2), writes the six bytes in one burst and sets `RTC_EN`
    again, changing bit 2 only (read-modify-write);
  - range 2000–2063.
- **Writing the RTC:** written after the confirming network sample (the second accepted set, ≥ 16 s
  after the first, inside the slew window), at the next whole second of wall time (one
  `Protocol` deadline), then read back. A source that cannot be written (goldfish) is not written.

### I2C (amends RFC-0130)

- i2cd owns every enabled controller, with one engine per bus.
- A device is a function child node: its chip is the function's parent, its controller the
  chip's parent, its address the chip's `reg`.
- An access is admitted only inside one of the function's register windows, which come from its
  compatible table. The RTC function's windows are `0x0d..=0x12` (read and write) and `0x1d`
  (read and write).
- The consumer of the PMIC RTC is time-syncd, not timed.

## Invariants

| invariant | proof |
|---|---|
| Only a holder of `time.set` changes timed's state | `test_reject_set_without_capability` |
| No accepted time below the floor or above the ceiling; a reset value is unset | `test_reject_set_below_floor` (2000-01-01), `test_reject_set_above_ceiling`, `test_reject_rtc_reset_value` (asserted against timed's floor const) |
| No stale or future pair; uncertainty bounded | `test_reject_set_stale_pair`, `test_reject_set_pair_in_future`, `test_reject_set_uncertainty_over_bound` |
| One RTC reading per boot; no backward step after the third network set | `test_reject_set_rtc_when_anchored`, `test_reject_set_backward_after_confirmation` |
| Reads never go backward between sets; a set never touches the monotonic side | host property tests over generated set sequences |
| SNTP: a reply is accepted only as specified | `test_reject_sntp_{short,mode_not_server,version,leap_unsynchronized,kiss_of_death,bad_stratum,wrong_origin,zero_transmit,negative_delay,delay_over_bound,from_other_address,unsolicited,root_dispersion}` |
| No two queries to one server within 15 s; backoff ≤ 1024 s; no deadline without an address | schedule tests over generated event sequences |
| Option 42 is parsed bounded; `time.server` is validated | `test_reject_dhcp_ntp_option_bad_length`, `test_reject_time_server_malformed` |
| I2C: no bus cycle outside one window; the class is the function's | `test_reject_i2c_function_outside_window`, `test_reject_i2c_function_chip_disabled`, `test_reject_i2c_rtc_without_capability` |

## Failure model

| failure | behaviour |
|---|---|
| No source answers | timed stays unset; `OP_GET_WALLTIME` returns `UNAVAILABLE`; the UI shows `--:--`; TLS has no trusted time |
| RTC below the floor | `timesync: rtc unset`; the reading is never taken as time |
| I2C NAK, I/O error or deny | `timesync: rtc unavailable`; SNTP goes on |
| A set is refused | nothing changes, and the refusal is named on one line |
| No candidate answers | rotate with backoff; nothing changes the clock |
| time-syncd dies | timed keeps its anchor |
| RTC readback differs by more than 1 s | `timesync: rtc write FAIL` |

## Security

- **Threat:** an on-path attacker answers SNTP. Off-path spoofing fails on the nonce and on the
  address and port check. On-path, any time ≥ the floor can be set within the first three sets.
  Open risk; authenticated time comes later.
- **Mitigations:**
  - the floor and ceiling;
  - the in-boot ratchet;
  - `time.set` deny-by-default;
  - the reply is bounded before parsing;
  - one outstanding query per server.
- **Open risk:** settingsd has no per-key write authority (only its key table validates values),
  so any holder of a settingsd route can choose the time source. That follows settingsd's existing
  model and is not changed here.
- **DON'T DO:**
  - a hard-coded sender id compare beside policyd;
  - a chip-specific reset-value compare;
  - a server address or a wall time of the device in a log line beyond offsets;
  - a raw PMIC offset for the RTC class outside its windows.

## Proof

```bash
cargo test -p time_sync -p timed -p p1-rtc -p i2cd -p time-syncd -p nexus-net-os -p settingsd
just test-os            # time-syncd: ready, timesync: rtc read (source=mmio), SELFTEST: walltime rtc ok, SELFTEST: time set denied ok
just test-os dhcp       # with `nx lab sntp`: timesync: anchored (sntp), timed: walltime refined (source=sntp), SELFTEST: walltime net ok
```

Board (one cycle, two boots of our image):
- `i2cd: ready (buses=2)`;
- `timesync: rtc read (source=i2c)`;
- boot A: `timesync: anchored (sntp)` and `timesync: check offset_us=<n>` with |n| < 100 000
  (best effort), then `timesync: rtc written (readback ok)`;
- boot B (after a reset): `timed: walltime anchored` before any SNTP line, and
  `SELFTEST: walltime rtc ok`.

## Alternatives considered

- **SNTP inside timed:** a network parser in the fleet's timer authority.
- **SNTP inside netstackd:** the socket owner would hold `time.set`.
- **timed reads the PMIC RTC:** a blocking I2C exchange inside the timer loop.
- **Goldfish in timed, PMIC in time-syncd:** two RTC paths.
- **A sender-id compare instead of `time.set`:** a second permission mechanism.
- **Step-only:** wall reads go backward.
- **Unlimited backward steps:** they revive expired certificates during uptime.
- **The lease before the user's setting:** an unauthenticated lease would override an explicit
  choice.
- **No public default:** a network whose lease names no time server gives no time, and TLS stays
  off. The operator chose a default.
- **Editing RFC-0076 in place:** a contract that is done would change its security floor silently.
