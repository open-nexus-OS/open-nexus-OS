<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# ADR-0061: Inbound exposure is an intent through ONE gateway — no service binds a non-loopback address itself

- Status: Accepted
- Date: 2026-09-08
- Links:
  - Tasks: `tasks/TASK-0052-security-v3-ingress-policy-ingressd-gateway.md` (execution + proof)
  - RFCs: `docs/rfcs/RFC-0092-service-exposure-contract-ingress-policy-ingressd.md` (the contract this decision fixes), `docs/rfcs/RFC-0091-policy-profile-v2-schema-wire-argument-matchers.md` (the `net.bind` address class and the facade seam it relies on)
  - Related ADRs: `docs/adr/0014-policy-architecture.md` (policyd is the single policy authority), `docs/adr/0057-service-restart-capability-re-resolve.md` (the gateway restarts like any service), `docs/adr/0051-nexus-wire-declarative-codec.md` (wire form of the gateway ops)

## Context

Every bind goes through netstackd's facade, which (TASK-0043 P2) knows the kernel-attributed
sender and asks policyd with the RFC-0091 `net.bind` address class. That makes a *policy* for
inbound possible but does not decide *who* may face the NIC. If every service may declare
`address = "any"` in its own profile, exposure review scatters over N profiles, nothing fronts
an exposed port (no CIDR allow-list, no rate limit, no place for TLS), and every exposed service
becomes NIC-facing code. The alternative — a firewall in the kernel — contradicts the
microkernel split (policy authority lives in userspace, the kernel has no network stack).

## Decision

- **Only the gateway binds a non-loopback address.** The shared policy grammar accepts
  `[[net.bind]] address = "any"` solely for the `ingressd` subject; every other subject binds
  loopback-only and a non-loopback bind is refused at the facade (`STATUS_DENY`,
  `ingress-denied`).
- **Exposure is a declared intent, not a bind.** A service that must be reachable declares
  `[[expose."<subject>"]] {port, proto, cidr_allow, rate_per_s, burst, tls, backend}` in the
  policy SSOT and registers the intent with `ingressd` at runtime; the gateway checks the
  kernel-attributed sender against the declared subject and policyd against `net.expose`,
  binds the NIC-facing port itself, filters peers by CIDR, rate-limits with a deterministic
  token bucket, and forwards to the subject's loopback backend.
- **The TLS/mTLS termination seam belongs to the gateway** and is a named slot in the
  contract; until it is delivered the grammar rejects `tls != "none"` — never a stub that
  reports `ok`.
- Out of scope: outbound policy (RFC-0091 `net.connect`), raw-NIC subjects (the
  `device.mmio.net` grant is the boundary), DSoftBus session authorization.

## Consequences

- **Positive**: one reviewable list of everything reachable from outside; one enforcement
  point for CIDR/rate/TLS; exposed services stay loopback-only code; refusals land in the one
  deny taxonomy and counter (`ingress-denied`, `ingress_denies_total{subject}`).
- **Negative / accepted cost**: one extra hop per inbound connection (loopback forward);
  services that bound `any` today must declare exposures (today: none besides the proofs);
  the gateway is a new service with init wiring and its own restart discipline.
- **Follow-ups**: TASK-0052 P1 (bind gate + `SELFTEST: ingress deny ok`), P2 (`ingressd`
  host + `tests/ingress_host/`), P3 (OS wiring + markers); TLS slot with the network track;
  DSoftBus ports (TASK-0030) decided when the network family resumes.

## Alternatives considered

- Per-service `any` binds guarded by policy only — rejected (no accept-side filters, N
  enforcement points, exposed services become NIC-facing).
- Kernel firewall — rejected (policy authority is userspace, the kernel has no stack).
- Gateway inside netstackd — rejected (the stack is not the policy actor; the facade's hot
  loop must stay free of accept-side policy; independent restart).

## Amendment 2026-12-10 — DSoftBus ports (the follow-up named above)

Task: TASK-0370 P1 / TASK-0375 P3. Contract: RFC-0092 §2, RFC-0091 §1/§7, RFC-0105 §2.

- **The NIC-facing set.** The grammar's `NIC_FACING_SUBJECTS = ["ingressd", "dsoftbusd"]`
  replaces the single gateway subject; only these may author `[[net.bind]] address = "any"`
  (`AnyBindNeedsGateway` keeps its name and names the set). `dsoftbusd` is a front in its own
  right because discovery needs a fixed port, multicast and the sender's address — a loopback
  relay through `ingressd` carries none of these (it has no UDP plane, TASK-0323) — and its
  sessions are Noise XK, authenticated before the remote proxy forwards anything. Its profile
  names exactly its ports (discovery UDP 37020 + multicast `239.42.0.1`, sessions TCP/QUIC
  34567-34568), connects to private ranges only, and writes `/state/shared/` only.
- **A client socket is not a bind.** A TCP connect and a UDP socket on an ephemeral port (a
  `UDP_BIND` to port 0: the stack picks the port, no `net.bind` is asked) hear only from the
  remotes they were admitted to reach; a client UDP socket drops and counts anything else.
- **Every client of the network seam is governed.** netstackd refuses an un-profiled subject
  (`STATUS_UNSUPPORTED`) like a deny; the "governed = authored" rule of RFC-0091 §7 stays for
  statefsd's capability-only writers.
- **Accepted risk and its guard.** dsoftbusd's sessions still use deterministic bring-up keys
  ("NOT production custody") and its remote proxy reaches statefs read-write. Today its NIC
  exposure is wider than the profile (un-governed: any port, any address); the amendment
  narrows it to two port sets and private ranges and makes it visible in the policy file. On
  QEMU (slirp NAT, no host forwarding) the exposure is nil. **Guard:** before the first board
  network lane (N1) ships, dsoftbusd's keys come from keystored or its `any` rule narrows to
  loopback.

## Amendment 2026-12-10 — remote principals and the bring-up pins (ADR-0107)

- dsoftbusd holds `policy.delegate`: it is the one seam that asks policyd for a remote principal's
  evaluation (`docs/adr/0107-a-remote-device-is-a-principal-of-the-policy-authority-the-bus-is-its-only-seam.md`).
- The 2-VM lane's two test identities are pinned in `policies/base.toml` with
  `cidr = "10.42.0.0/24"`. **Exposure note:** these are test identities in the shipped policy; once
  the board gets a network (milestone step N2) they are reachable on any link that uses that range.
  The cidr limits the exposure, it does not remove it — they move to a test-only overlay or are
  replaced by keystored identities before N2.
  **Discharged 2026-12-18** (ADR-0107's amendment of that day): the shipped policy names no remote
  principal; the two test identities live in `policies/overlays/os2vm-remotes.toml` and reach an
  image only through the build-time overlay the 2-VM lane sets.
