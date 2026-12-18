<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# ADR-0112: fetchd owns outbound HTTPS for callers without a connection of their own

- Status: Proposed (TASK-0194 P2, 2026-12-18)
- Date: 2026-12-18
- Links:
  - Tasks: `tasks/TASK-0194-networking-v1b-os-devnet-gated-real-connect.md` (P2); builds on it:
    TASK-0177 (declared transfers)
  - RFCs: RFC-0129 (amendment 2026-12-18: hosting on the device, fetchd wire v1, trust in the
    image), RFC-0105 §2/§3 (the stack session, `net.connect`), RFC-0131 (`OP_GET_WALLTIME`)
  - ADRs: ADR-0108 (rngd is the entropy authority)
  - Decision source: `build/agents/result-architect-task0194-p2-device-tls-2026-12-18.md`

## Context

TLS is a library in the process that owns the connection (RFC-0129). On the device no process
owned one: the library was host-proven, and nothing performed a fetch. The obvious owner, the
update service, has no small object to fetch — its contract's unit is a whole container
(RFC-0089 §9) and it keeps acquisition a separate actor; it also stages boot images, and the
process that parses hostile TLS and HTTP input should not be that one. A caller that needs one
HTTPS answer should not have to hold a stack session, a trust set and a handshake of its own.

## Decision

- **A small service, `fetchd`, performs an HTTPS GET for a caller.** One operation, `OP_GET`
  (RFC-0129 "fetchd wire v1"): the URL of a pinned host in, the status, the timings and the body
  up to one IPC frame out. It is not a TLS service: it terminates nothing for others and hands no
  plaintext channel out — a caller gets one bounded answer.
- **Identity is the kernel's sender.** fetchd asks policyd whether `sender_service_id` holds
  `net.fetch` (`OP_CHECK_CAP_DELEGATED`); anything but an allow, policyd unreachable included, is
  `DENIED`. Where it may connect is fetchd's own `net.connect` profile (ports and ranges); which
  hosts is the image's pin set — a host without a pin entry gets no packet.
- **The order is fixed:** frame bounds → capability → pin entry → trusted time → connect. Every
  accepted request gets exactly one answer, at the latest 20 s after acceptance; one fetch runs,
  four wait, more are `BUSY` at once.
- **It runs on the service loop** (RFC-0105 §3): the stack's event endpoint as a notify source,
  one declared protocol deadline, no yield, no poll, no timeout inside the library.
- **The trust set and the client context are loaded at the first request**, from the verified
  volume. A failed load answers `UNAVAILABLE` and is tried again at the next request.

## Consequences

- A second consumer of TLS links the same three seams (`Session::io`, `nexus-tls-os`) with its own
  slots and its own `rng.entropy` and `net.connect` rows; nothing is global.
- Transfers with quotas, progress, pause and resume, bodies above one frame and per-app URL
  policy are TASK-0177's and are added to this service; nothing built here is replaced.
- In the base policy only the selftest holds `net.fetch`, and a default image's trust set is
  empty: until a product caller and a trust set exist, fetchd is inert outside the lab.
- The resolve leg (no `via`) has no device proof before a pinned public endpoint exists.

## Alternatives considered

- **The update service fetches** — no small manifest in its contract; a hostile-input parser in
  the process that stages boot images.
- **The time service fetches** — its contract is "every time source"; a fetch is another job.
- **Fetch inside app-host** — a DSL surface and per-app URL policy: the web lane's and TASK-0177's.
- **A lab address as a settings key or a static host entry** — product surface for a lab; the
  address travels with the request (`via`).
- **A root checked into the repository for the lanes** — its private key would be public.
