<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# ADR-0107: A remote device is a principal of the policy authority; the bus is its only seam

- Status: Accepted (operator 2026-12-10)
- Date: 2026-12-10
- Links:
  - Tasks: `tasks/TASK-0030-dsoftbus-discovery-authz-hardening-mdns-ttl-acl-ratelimit.md`, `tasks/TASK-0040-remote-observability-v1-scrape-over-dsoftbus.md`
  - RFCs: `docs/rfcs/RFC-0128-the-device-bus-has-one-session-path-quic-v2-over-udp-discovery-that-refuses-before-it-trusts.md`
  - Related ADRs: `docs/adr/0061-exposure-intent-instead-of-free-binds.md` (dsoftbusd's NIC exposure and test keys)

## Context

Until 2026-12-10, dsoftbusd answered remote calls (package reads, shared state, service lookups)
with its own authority: any node that completed a handshake could reach whatever dsoftbusd itself
could — a confused deputy. Admission of a peer was a peer-LRU inside dsoftbusd, an eviction target
for a stranger's announces. Remote observability (TASK-0040) would add log and metric reads to
the same hole.

## Decision

1. **A remote device is a principal of policyd**, named by its self-certifying device id (RFC-0128
   §2). The grammar: `[remote."<id>"] allow = [<closed remote vocabulary>], cidr = "<optional>"`.
   The vocabulary is closed: `bus.peer`, `remote.samgr.resolve`, `remote.bundle.list`,
   `remote.pkgfs.read`, `remote.statefs.shared`, `remote.bus.diag`, `obs.logs.read`,
   `obs.metrics.read`. Deny by default: an id without a row is refused.
2. **dsoftbusd is the one enforcement seam.** Only it holds `policy.delegate` and may ask policyd for
   a remote evaluation; it asks before any session state (admission) and before any byte of a remote
   call (the call's right). Local identity stays the kernel's `sender_service_id`.
3. **dsoftbusd reads as a deputy** only for an admitted, authorized principal; the routes dsoftbusd →
   metricsd and → policyd are declared in the topology.
4. **Bring-up pins:** the 2-VM lane's two node ids are pinned in `policies/base.toml` with
   `cidr = "10.42.0.0/24"`, asymmetric (node B grants node A `obs.*`; node A grants node B none), and
   a host test keeps the pins equal to the derived test keys.

## Consequences

- `nexus-peer-lru` is deleted; the peer table (TTL, backoff, admitted peers only) lives in
  dsoftbus-core. No `acl.toml` beside the policy.
- A policy change reaches the bus through policyd's existing reload; dsoftbusd caches at most 32
  decisions per boot.
- Real identities and pairing (N1) change the key source, not this decision.

## Alternatives considered

- **A dsoftbusd-local ACL file:** a second policy authority with its own grammar and reload; refused.
- **Admit every authenticated peer, check per call only:** leaves session state to strangers.
