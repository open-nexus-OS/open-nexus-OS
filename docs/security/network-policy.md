---
schema: 1
title: "Network ingress and egress policy"
role: reference
subsystem: security
sources: [source/services/ingressd, source/services/netstackd/src/os/authz.rs, userspace/nexus-net-os/src/udp.rs, userspace/policy/src/expose.rs, userspace/policy/src/learn_gen.rs, tests/security_v2_host, tests/ingress_host]
contracts: [RFC-0091, RFC-0092, RFC-0105, ADR-0061, ADR-0106]
verified: 2026-12-29
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# Network ingress and egress policy

> **Purpose** — who may connect out, who may listen on the NIC, where each decision is made and enforced, and how refusals show up.
> **Owns** — `source/services/ingressd/`, `source/services/netstackd/src/os/authz.rs`, `userspace/policy/src/expose.rs`
> **Contracts** — [RFC-0091](../rfcs/RFC-0091-policy-profile-v2-schema-wire-argument-matchers.md) (`net.connect` / `net.bind` profiles), [RFC-0092](../rfcs/RFC-0092-service-exposure-contract-ingress-policy-ingressd.md) (exposure contract, ingressd), [ADR-0061](../adr/0061-exposure-intent-instead-of-free-binds.md) (exposure is an intent, not a free bind)
> **Invariants** — default deny both ways. policyd decides, netstackd enforces at its control plane (socket contract v2, RFC-0105), the subject is the kernel sender. An unattributed sender, an unprofiled subject or an unreachable policyd is refused. Only the network drivers (`virtionetd`; `emacd` on the board) hold `device.mmio.net`; the stack never does (ADR-0106).
> **Read next** — [abi-filters.md](abi-filters.md), [policyd.md](policyd.md), [sandboxing.md](sandboxing.md), [../network/authority.md](../network/authority.md)

## Model

| Direction | Rule source | Decided | Enforced | Refusal |
|---|---|---|---|---|
| Egress (`connect`) | `[[abi_profile."<svc>".net.connect]]` — IPv4 CIDR + port ranges | policyd `OP_ABI_EVAL` | netstackd control plane, before any dial (`TCP_CONNECT`, `PING` as `net.connect` to `"echo"`, a UDP record's first use of a destination) | wire `STATUS_DENY`, `!cap-deny: enforcer=netstackd class=net.connect dst=<ip>:<port> subject=0x<sid>` |
| Bind / listen | `[[abi_profile."<svc>".net.bind]]` — ports, `address = "loopback"` (default) or `"any"` | policyd `OP_ABI_EVAL` | netstackd control plane (`TCP_LISTEN`, a fixed-port `UDP_BIND`; a port-0 `UDP_BIND` is a client socket and asks no `net.bind`) | `!cap-deny: enforcer=netstackd class=net.bind port=<p> addr=<a> …`, audit `reason=ingress-denied` |
| Inbound exposure | `[[expose."<svc>"]]` in `policies/*.toml` + `net.expose` capability | ingressd (intent) + policyd (`net.expose`) | ingressd: CIDR filter, token bucket, relay to the loopback backend | `ingressd: deny (reason=…)`, counter `ingress_denies_total{subject}` |

- **A session first**: at `OPEN` netstackd asks for `net.session` (sockets) or `net.status` (link, addressed, medium; the greeter); neither is a refusal, `cap=net.session`.
- **Precedence**: longest CIDR, then narrowest port range; deny beats allow on ties ([abi-filters.md](abi-filters.md)).
- **Network ops need a profile**: netstackd's seam admits only `STATUS_ALLOW` — a subject without an `[abi_profile]` gets no network authority (2026-12-10, closing the hole where `UNSUPPORTED` passed). Other seams keep "governed = authored".
- **Caching**: netstackd caches admitted tuples per boot in a bounded ring and never caches refusals.
- **Wiring**: netstackd reaches policyd over init-pinned fixed slots, never routed from the hot loop. Once armed it prints `net-egress: enforced (netstackd policy seam on)`.

## Ingress: one gateway

- **Only the NIC-facing subjects may bind `address = "any"`** — `NIC_FACING_SUBJECTS = ["ingressd", "dsoftbusd"]` (ADR-0061 amendment 2026-12-10; dsoftbusd for discovery and its session/QUIC ports). The shared grammar refuses it for every other subject (`SchemaError::AnyBindNeedsGateway`). Everyone else's `net.bind` is loopback-only; an outbound UDP socket binds port 0 and receives only from remotes it was admitted to reach.
- **Exposure is an intent**: `[[expose."<subject>"]] {port, proto, cidr_allow, rate_per_s, burst, tls, backend}`. The declared subject registers it with ingressd at runtime. The kernel sender must be that subject, and policyd must confirm it holds `net.expose`; an unreachable policyd means refused.
- **Bounds** (`userspace/policy/src/expose.rs`): ≤ 8 exposures per subject, ≤ 8 CIDRs per exposure, ≤ 64 in total; `rate_per_s` ≤ 10000; `burst` ≤ 1000; `(port, proto)` unique across subjects.
- **TLS / mTLS** is a named slot that the grammar refuses (`tls != "none"`) until termination exists. No stub reports `ok`.
- **Per medium** (RFC-0137): inbound is admitted on the cable only. Over the radio no listener gets a place, a bound UDP socket hears only whom it spoke to, and no multicast group is joined.
- **Stack support** the gateway relies on: the `lo` interface (`127/8` never touches the NIC), hairpin connects to the interface's own address, `CLOSED` events on peer close, and the peer address in the `TCP_ACCEPT` reply for accept-side identity (RFC-0105 §2).
- **Data plane**: per exposure ≤ 16 stream links, 4 KiB windows and a per-turn byte budget; UDP has a peer table.
- **Grants**: ingressd holds `ipc.core` + `policy.delegate` + `net.session`. Its RFC-0091 profile is the one `any` bind plus `net.connect` to `127.0.0.0/8`.

## The user's networks: who may change them, who may look

Three capabilities, each asked by the service that owns the thing, for the kernel's sender
(RFC-0136). None of them carries a passphrase: that is the vault's ([vault.md](vault.md)).

| Capability | What it allows | Asked by | Holders |
|---|---|---|---|
| `net.configure` | the switches `net.ethernet` and `net.wlan`; save, join, change and forget a WiFi network | settingsd | Settings, the shell |
| `net.survey` | to be introduced to the radio's driver: the networks in reach say where a machine is | netstackd | Settings, the shell |
| `net.station` | to read the list of known networks, to join them | settingsd | the WiFi drivers |

An app gets the first two only with the manifest's `NETWORK` permission on top, which the pack step
gives to the bundle types `settings` and `shell` alone. The proof harness holds none of the three
and is refused each (`SELFTEST: net config denied ok`, `SELFTEST: radio deny ok`).

## Outbound HTTPS for a caller: fetchd

A process that needs one HTTPS answer and owns no connection asks fetchd (ADR-0112;
[TLS and fetch](../network/tls.md)). Three things gate it, each at its own authority:

- **Who may ask**: `net.fetch`, checked by policyd on the kernel's sender. In the base policy only
  the selftest holds it.
- **Which hosts**: the image's pin set (`pkg:/trust/tls/pins.bin`). A host without a pin entry gets
  no packet; an image without a set reaches nothing.
- **Which ports and ranges**: fetchd's own `net.connect` profile — ports 53 and 443 anywhere, the
  lab port 8443 on private ranges. It binds nothing.

Refusals are lines with the library's label: `fetchd: get refused (reason=…)`,
`fetchd: denied (cap=net.fetch)`.

## Egress: learn, then enforce

1. Switch the subject to Learn with an authenticated `OP_SET_ABI_MODE` (sender holds `policy.abi_mode`, epoch-guarded, never persisted).
2. Refusals keep failing, and each is also logged once: `abi.learn … class=net.connect arg=<ip>:<port> would=deny`.
3. Run `nx policy learn-gen <log> --subject <svc> --out <toml>`. The skeleton is review-first: a connect rule is always the observed `/32`, never `0.0.0.0/0`, and an `any` bind is commented out unless you pass `--allow-any`.
4. Review it, merge it into `policies/`, and bump `epoch`. Then run `nx policy validate --write-manifest`.

## Audit and counters

- policyd record on logd scope `policyd.audit`: `audit v1 op=abi_eval decision=deny subject=0x<seam> reason=egress-denied` (or `ingress-denied`). Reasons come from `nexus_ipc::audit::DenyReason`.
- Counters `egress_denies_total{subject=0x<sid>}` and `ingress_denies_total{subject}` are counted in policyd and sent to metricsd; ingressd counts its own refusals (address range, rate) under `ingress_denies_total` too. `quota_denies_total` is counted in statefsd. Each flushes at most once per second and keeps at most 15 subject series plus `subject=0xother`.

## The raw-NIC boundary

`virtionetd` holds `device.mmio.net` and drives the NIC; it hands the stack a device ring, never a device capability (ADR-0106). Every policy check above sits in netstackd's control plane. On the board `emacd` does the same; no other subject holds `device.mmio.net`. Never grant it to an app subject.

## Proof

- Host: `cargo test -p security_v2_host` (`test_reject_egress_cidr`, `test_reject_egress_port`, `test_reject_unattributed_connect`, `test_reject_nonloopback_bind_without_intent`); `cargo test -p ingress_host` (`test_reject_intent_policy_denied`, `test_reject_forged_intent_sender`, `test_reject_cidr`, `test_reject_rate_exceeded`, malformed frames); `cargo test -p nexus-ipc audit`; `cargo test -p nexus-metrics deny`.
- QEMU (phase `net`): `SELFTEST: egress deny ok`, `SELFTEST: egress allow ok`, `SELFTEST: egress learn collected ok`, `SELFTEST: ingress deny ok`, `SELFTEST: ingress allow ok`, `SELFTEST: ingress intent deny ok`, `SELFTEST: ingress cidr deny ok`, `SELFTEST: ingress rate ok`; each ingress result follows ingressd's own `ingressd: port open (…)` / `ingressd: deny (reason=…)` line.
