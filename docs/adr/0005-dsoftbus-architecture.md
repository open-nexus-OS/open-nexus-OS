# ADR-0005: DSoftBus-lite Architecture

Status: Accepted
Date: 2025-01-27
Last Updated: 2026-04-15
Owners: @runtime

## Context

The system needs a distributed service fabric for service discovery, authenticated sessions, and reliable communication across devices.

## Decision

Implement `userspace/dsoftbus` as the distributed service fabric with the following architecture:

- **Discovery**: Service announcement and peer discovery
- **Authentication**: Noise protocol for secure handshakes
- **Sessions**: Authenticated connections with device identity
- **Streams**: Reliable framed communication with channel multiplexing
- **Backends**: Host (TCP), OS (userspace sockets facade via `netstackd`)
- **Transport selection contract**: deterministic `auto|tcp|quic` with strict fail-closed semantics
  and explicit fallback markers (host-first QUIC in TASK-0021; OS QUIC follow-on gated)
- **Core transport abstraction seam**: `dsoftbus-core` (`no_std + alloc`) owns transport-neutral
  contract helpers and mux state boundaries; host/OS adapters remain in `userspace/dsoftbus`

## Rationale

- Provides secure distributed communication
- Uses industry-standard Noise protocol
- Supports service discovery and session management
- Enables testing without kernel dependencies

## Consequences

- All distributed communication must use this fabric
- Device identities are cryptographically bound
- Handshake proofs prevent man-in-the-middle attacks
- Frame boundaries are preserved across network transport
- QUIC adoption must not silently bypass authenticated session authority or downgrade policy

## Invariants

- All communication uses Noise protocol for authenticated encryption
- Device identities are cryptographically bound to signing keys
- Handshake proofs prevent man-in-the-middle attacks
- Frame boundaries are preserved across network transport
- IPC RPCs use nonces for reply correlation (prevents reply misassociation)

## IPC Robustness (TASK-0008)

During TASK-0008 implementation, the following IPC robustness improvements were made:

### Reply Correlation via Nonces

`dsoftbusd` ↔ `netstackd` RPCs now include a trailing `u64` nonce:
- Request: `[op, ...payload, nonce:u64]`
- Response: `[op|0x80, ...payload, nonce:u64]`
- Receiver validates that response nonce matches request nonce
- Mismatched nonces are ignored (prevents stale reply consumption)

### Deterministic Slot Assignment

Capability slots are declared once in `nexus-service-topology` and pinned there by init
(TASK-0324 P4f-4):
- `netstackd`: `slots::netstackd::SERVER`
- `dsoftbusd` reply inbox: `slots::dsoftbusd::REPLY` (separate endpoint); netstackd leg:
  `slots::dsoftbusd::NETSTACKD`
- Services use `KernelClient::new_with_slots()` over those constants, never literal numbers

### Capability Closure

All `CAP_MOVE` operations explicitly close the reply capability on all exit paths:
- Prevents capability leaks and resource exhaustion
- Avoids `alloc-fail` due to accumulated unclosed slots

## Implementation Plan

1. ✅ Implement discovery interface and backends (host-first)
2. ✅ Implement Noise protocol handshake (host + OS)
3. ✅ Implement authenticated sessions (loopback scope)
4. ✅ Implement discovery-driven connect + identity binding (TASK-0004)
5. ✅ Implement cross-VM discovery/session + minimal remote proxy (TASK-0005, opt-in)
6. ✅ Implement reliable streams with multiplexing (TASK-0020)
7. ✅ Host-first QUIC v1 transport selection + host runtime proof (TASK-0021)
8. ✅ Extract no_std core seam + transport abstraction (`TASK-0022`, done)
9. ✅ OS QUIC-v2 session enablement shipped in `TASK-0023` (QEMU marker contract proven; follow-on tuning breadth in `TASK-0044`)
10. ✅ Add comprehensive test coverage (host tests green)

## Implementation Status (2026-04-15)

| Component | Host | OS | Task |
| --------- | ---- | -- | ---- |
| Discovery (announce/receive) | ✅ | ✅ (loopback) | TASK-0003C |
| Noise XK handshake | ✅ | ✅ | TASK-0003B |
| TCP sessions | ✅ | ✅ (loopback) | TASK-0003 |
| Discovery-driven connect | ✅ | ✅ | TASK-0004 |
| Identity binding enforcement | ✅ | ✅ | TASK-0004 |
| Dual-node proof | ✅ | ✅ | TASK-0004 |
| Cross-VM sessions (2× QEMU, opt-in) | ✅ | ✅ | TASK-0005 |
| Remote proxy (`samgrd`/`bundlemgrd`, deny-by-default) | ✅ | ✅ | TASK-0005 |
| Modular daemon orchestration (`src/os/**`, thin `main.rs`) | ✅ | ✅ | TASK-0015 |
| Host seam/security-negative tests (`p0_unit`, `reject_transport_validation`, `session_steps`) | ✅ | ✅ | TASK-0015 |
| QUIC v1 host transport selection + runtime proof | ✅ | n/a | TASK-0021 |
| no_std core seam + transport-neutral contract helpers (`dsoftbus-core`) | ✅ | ✅ (explicit unsupported adapter boundary for non-implemented transport paths) | TASK-0022 |
| OS QUIC default mode | n/a | ✅ Disabled-by-default | TASK-0021/TASK-0023 boundary |

**Cross-VM harness contract (opt-in)**:

- Canonical runner: `tools/os2vm.sh`
- Contract seed: `docs/rfcs/RFC-0010-dsoftbus-cross-vm-harness-v1.md`
- Testing guide: `docs/testing/README.md`

**RFC Contracts**:

- RFC-0007: DSoftBus OS Transport v1
- RFC-0008: DSoftBus Noise XK v1
- RFC-0009: no_std Dependency Hygiene v1
- RFC-0035: DSoftBus QUIC v1 host-first scaffold contract
- RFC-0036: DSoftBus core no_std transport abstraction v1

## References

- `userspace/dsoftbus/src/lib.rs` (host-first library)
- `source/services/dsoftbusd/` (OS daemon)
- `source/libs/nexus-noise-xk/` (no_std Noise XK)
- `source/libs/nexus-discovery-packet/` (no_std discovery packet)
- `source/libs/nexus-peer-lru/` (no_std peer LRU)
- `tools/os2vm.sh` (2-VM harness)

## Amendment 2026-12-10 — the OS has one transport (RFC-0128)

In the OS the bus has exactly one session transport: QUIC-v2 over UDP (RFC-0128 §3–§4); the TCP
session path and the single-VM self-talk path are deleted. The `auto|tcp|quic` selection remains a
host-only concern of the `dsoftbus` host backends (their retirement is milestone step N5's).
