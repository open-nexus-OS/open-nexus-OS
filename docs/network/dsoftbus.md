---
schema: 1
title: "DSoftBus (dsoftbusd)"
role: guide
subsystem: distributed
sources: [userspace/dsoftbus, source/services/dsoftbusd, source/libs/nexus-noise-xk, source/libs/nexus-discovery-packet, tools/os2vm.sh, tools/nx/src/lab_link.rs, tools/nx/src/lab_peer, source/services/policyd/src/remote_eval.rs, policies/overlays]
contracts: [RFC-0128, ADR-0107, ADR-0005, RFC-0008, RFC-0060, RFC-0105, RFC-0028, RFC-0030]
verified: 2026-12-28
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# DSoftBus (dsoftbusd)

> **Purpose** — how two devices find each other, authenticate, multiplex streams and reach each other's services and files, on the host and on the OS.
> **Owns** — `userspace/dsoftbus/` (host library + `core/` no_std contract), `source/services/dsoftbusd/` (OS daemon)
> **Contracts** — [RFC-0128](../rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md) (the one session path: QUIC-v2, discovery, admission, trace, obs), [ADR-0107](../adr/0107-a-remote-device-is-a-principal-of-the-policy-authority-the-bus-is-its-only-seam.md) (remote principals), [ADR-0005](../adr/0005-dsoftbus-architecture.md) (architecture), [RFC-0008](../rfcs/RFC-0008-dsoftbus-noise-xk-v1.md) (Noise XK), [RFC-0060](../rfcs/RFC-0060-dsoftbus-streams-v2-mux-flow-control-keepalive.md) (mux v2), [RFC-0028](../rfcs/RFC-0028-dsoftbus-remote-packagefs-ro-v1.md) (remote packagefs RO), [RFC-0030](../rfcs/RFC-0030-dsoftbus-remote-statefs-rw-v1.md) (remote statefs RW)
> **Invariants** — dsoftbusd never owns MMIO; all I/O goes through netstackd's socket contract v2 (RFC-0105). Nothing crosses a session before Noise XK authenticates it, and no remote-service byte before policyd allowed that stream for that remote principal (ADR-0107). Remote access is deny-by-default and bounded, and every reject fails closed.
> **Read next** — [authority.md](authority.md), [address-matrix.md](address-matrix.md), [../security/identity.md](../security/identity.md)

## Shape

| Layer | Host (`userspace/dsoftbus`, `nexus_env="host"`) | OS (`source/services/dsoftbusd`) |
|---|---|---|
| Discovery | in-process registry (`InProcAuthenticator`) or the sockets API over `userspace/nexus-net` (`FacadeAuthenticator`, `FakeNet` in tests) | `dsoftbus_core::discovery`: UDP `0.0.0.0:37020` joined to `239.42.0.1` (`UDP_JOIN`, RFC-0105 §2); announce schedule 0, 250 ms doubling to 96 s, then every 96 s; peer TTL 120 s; connect backoff 1–60 s |
| Identity | static key from the device `Identity`, signed proof | self-certifying device id = 32 hex of BLAKE2s(static key); bring-up key derived from the wired NIC's MAC (test keys until N1, ADR-0061 amendment) |
| Admission | — | policyd `OP_REMOTE_EVAL` per peer (`bus.peer`) and per stream right, in the order parse → global bucket (10/s, burst 20) → self-certification → admission → peer table; an unadmitted announce leaves no state |
| Transport | TCP; QUIC v1 selection `auto\|tcp\|quic` (`transport_selection.rs`, `host_quic.rs`) | QUIC-v2 over UDP `0.0.0.0:34567` only (`dsoftbus_core::transport`, sans-IO): Noise XK handshake (transactional — a forged MSG2/MSG3 is dropped), explicit-nonce packets, RFC 9002 recovery, NewReno, pacing; give-up 10 s, idle 30 s, no keepalive |
| Mux | `mux_v2` (re-exported from `dsoftbus-core`) | `dsoftbus_core::mux_v2`: DATA carries bytes, OPEN may carry the 22 B trace context, RST may carry a reason |
| Remote services | — | mux stream handlers: samgr resolve, bundle list, packagefs RO, statefs RW, `obs/logs`, `obs/metrics`, `bus/diag` |

The discovery announce has a versioned, bounded byte layout with golden vectors (`userspace/dsoftbus/src/discovery_packet.rs`). `userspace/dsoftbus/core` (`dsoftbus-core`, `core + alloc`) holds the transport-neutral contract: the QUIC-v2 transport, discovery and admission, the mux, the trace context, the obs codecs, nonce guards and bounded record rejects.

## OS daemon: one loop

`dsoftbusd` waits in exactly one place: one `nexus_ipc::service_loop::ServiceLoop` over its server endpoint, the netstackd event ring's notify and one timer whose deadline is the minimum of three declared sources — `transport` (Protocol, slack 1 ms: loss time, PTO, ack delay, pacing, handshake give-up, idle), `discovery` (Protocol, 1 s: TTL, backoff) and `announce` (Protocol, 50 ms). There is no mode switch and no role from the IP address: every boot binds, joins and announces on the cable (over WiFi no group is joined, RFC-0137); a single-VM boot admits no one and sits idle; the lower device id of an admitted pair dials the source address of the peer's announce. Sessions are a fixed table of 16; local calls pending on a remote answer ≤ 16 (above it `BUSY`).

IO with netstackd: a `nexus_net::client` session (`Session::open` over the `slots::dsoftbusd::NETSTACKD` / `REPLY` / `NET_EVENTS` slots of `nexus-service-topology`) — control by `exchange`, one event ring per session (RFC-0105 §2). Routes to policyd and metricsd (`slots::dsoftbusd`) serve admission and the obs/trace services.

The local API for selftest-client is documented in `source/services/dsoftbusd/src/os/local_api.rs`: `[D,S,2,op]`, answered only on the moved reply capability; ops PEERS, RESOLVE, BUNDLE_LIST, PKGFS, STATEFS, DIAG, PING, OBS_LOGS, OBS_METRICS, TRACE, STATS.

## Mux v2

`userspace/dsoftbus/core/src/mux_v2/`:

| Bound | Value |
|---|---|
| frame payload | 32 KiB |
| buffered bytes per stream | 256 KiB |
| initial stream credit | 64 KiB |
| session credit pool (send) and unread cap (receive) | 64 KiB each |
| priorities | `0..=7` (`0` highest), high-priority burst limit 8, then lower queues get a round-robin turn |

A stream's OPEN-ACK is valid in `Open` and `HalfClosedLocal` (a request is sent whole — OPEN, DATA, FIN in one flight). Reject labels: `mux.reject.frame_oversize`, `mux.reject.invalid_stream_state_transition`, `mux.reject.window_credit_overflow_or_underflow`, `mux.reject.unknown_stream_frame`, `mux.reject.unauthenticated_session`, `mux.reject.stream_limit_exceeded`, `mux.reject.duplicate_stream_name`, `mux.reject.invalid_stream_name`, `mux.reject.bad_context`. RST reasons (`rst_reason`): protocol, acl, rate_limit, busy, unavailable, unknown_service.

## Remote services

`source/services/dsoftbusd/src/os/gateway/`. A stream is admitted in the order opener parity → known service name → the remote principal's right at policyd → (obs only) its bucket (4/s, burst 8); a refusal is an RST with the reason.

| Stream | Right | Backend | Contract |
|---|---|---|---|
| samgr | `remote.samgr.resolve` | samgrd | resolve status |
| bundle | `remote.bundle.list` | bundlemgrd | bundle list (the SSOT `nexus_abi::bundlemgrd` wire) |
| pkgfs | `remote.pkgfs.read` | packagefsd | `STAT`/`OPEN`/`READ`/`CLOSE` on `pkg:/…` and `/packages/…` only; path ≤ 192 B, read ≤ 128 B, ≤ 8 open handles (`packagefs_ro.rs`) |
| statefs | `remote.statefs.shared` | statefsd | GET/PUT/DELETE/LIST; writes only under `/state/shared/`; frame ≤ 256 B, key ≤ 96 B, value ≤ 128 B, list ≤ 64 (`statefs_rw.rs`) |
| obs/logs | `obs.logs.read` | logd QUERY v2 | cursor `{since, max ≤ 32, scope ≤ 32 B}` → page ≤ 4 KiB; the scope is filtered over ≤ 8 logd pages per request, so an empty page with a moved cursor is not the end |
| obs/metrics | `obs.metrics.read` | metricsd `OP_SNAPSHOT` | `{cursor, max ≤ 16}` → page ≤ 4 KiB |
| bus/diag | `remote.bus.diag` | — | discard sink verifying N pattern bytes → (count, ok) |

Every remote PUT/DELETE reject prints an audit line (`dsoftbusd: audit remote statefs put reject <reason>`). A sampled OPEN context makes the serving node write `span trace=<T> parent=<S> span=<id> root=<hex8>` to logd scope `dsoftbusd.trace` before it answers, and print `dsoftbusd: trace context propagated root=<A> trace=<T>`.

## Proof

| Layer | Command |
|---|---|
| Host, core | `cargo test -p dsoftbus-core` (`quic_v2_recovery`, `quic_v2_rejects`, `discovery_hardening`, `trace_ctx`, `obs_codec`) |
| Host, full | `just test-dsoftbus-host` (`cargo test -p dsoftbus`) |
| Host, mux | `just test-dsoftbus-mux` |
| Host, daemon | `cargo test -p dsoftbusd` (`gateway_admission`, `local_api_contract`, `reject_remote_statefs`, `reject_remote_packagefs`, `reject_transport_validation`, …) |
| Host, policy | `cargo test -p policy -p policyd` (remote principals, the remote overlay's rejects, `OP_REMOTE_EVAL` rejects, the os2vm row sync) |
| QEMU, 2-VM | `just ci-os-os2vm` (= `just test-os os2vm`: `tools/os2vm.sh` with the host relay `nx lab link`, every 13th bus-session frame dropped per direction by default — `OS2VM_DROP_SESSION_EVERY`; checks both nodes' marker groups and `link-summary.json`); logs in `build/logs/os2vm--<timestamp>/` |
| Board ↔ desk | `just lab-peer run` + `scripts/board-test.sh` section 3e — [bus-real-link.md](bus-real-link.md) |

Node A's ladder: `SELFTEST: remote resolve ok`, `remote query ok`, `remote statefs rw ok`, the five `remote pkgfs … ok`, `quic data transfer ok (bytes=262144 kbps=…)`, `quic recovery ok (retransmits=N)`, `quic backpressure ok`, `mux bulk ok`, `bus ping ok (rtt_us=…)`, `trace cross-node ok`, `obs logs read ok`, `obs metrics read ok`, `acl deny ok`, `acl allow ok`, `obs logs rate ok`. Node B: `dsoftbusd: remote statefs served`, `remote packagefs served`, `SELFTEST: obs scrape denied ok`, `SELFTEST: intruder sent`; node A then shows `dsoftbusd: peer refused (acl)`, `rate-limit active (discovery)`, `msg1 refused (unadmitted)`.
