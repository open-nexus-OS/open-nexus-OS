---
schema: 1
id: RFC-0128
title: "The device bus has one session path: QUIC-v2 over UDP, discovery that refuses before it trusts, remote principals, a trace context and observability as bus services"
status: in_progress
owners: ["@runtime"]
created: 2026-12-10
updated: 2026-12-18
subsystem: distributed
tasks: [TASK-0331, TASK-0024, TASK-0030, TASK-0038, TASK-0040]
depends_on: [RFC-0105, RFC-0060]
links:
  - label: "Remote devices are principals of the policy authority"
    target: docs/adr/0107-a-remote-device-is-a-principal-of-the-policy-authority-the-bus-is-its-only-seam.md
  - label: "Socket contract v2 (UDP_JOIN amendment)"
    target: docs/rfcs/RFC-0105-the-network-driver-is-a-process-socket-contract-v2.md
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# RFC-0128: The device bus has one session path

## Why

Measured 2026-12-10, before this RFC: the 2-VM lane had not run green since the boot image became a
container (its private image builder lacked init's hand-off files); the QUIC lane had no peer since
August (dsoftbusd held its single-VM path in proof boots); the cross-node session was TCP while the
QUIC frames existed only on the single-VM self-talk path; discovery reached the peer only through a
unicast copy to a declared address (the socket contract had no group join); a connected but silent
peer parked the handshake (no give-up); and dsoftbusd served remote calls with its own authority.
Five tasks (TASK-0331, 0024, 0030, 0038, 0040) each needed a piece of the same session; one contract
keeps them from growing five paths.

## Scope

- **Owns:** the bus's one session path in the OS (dsoftbusd), the QUIC-v2 wire and its recovery and
  deadlines, the identity scheme, discovery (schedule, TTL, limiters, admission order), the trace
  context on the mux, the `obs/logs`, `obs/metrics` and `bus/diag` services, and every bound.
- **Does not own:** the socket contract (RFC-0105, amended by `UDP_JOIN`), the policy grammar for
  remote principals (ADR-0107), the mux framing beyond the bytes and context it now carries
  (RFC-0060, amended), real keys and pairing (N1), the host backends (`auto|tcp|quic` stays host-only,
  ADR-0005 amended).

## Contract (normative)

### 1. One loop, one path

dsoftbusd runs ONE `ServiceLoop` with three waitset members: its server endpoint, the netstackd
event ring's notify, and one timer whose deadline is the minimum over three declared sources
(§4). There is no mode switch, no single-VM path, no role from an IP address. A single-VM boot binds,
joins, announces on the §5 schedule, admits no one and sits idle. Remote calls answer later: a
pending table of ≤ 16 calls; above it a call gets `BUSY` (local, the one refusal).

### 2. Identity

- **Device id:** 32 hex characters = the fingerprint (Noise hash) of the node's static public key.
- **Key source (bring-up):** derived from the NIC's MAC — test keys, the accepted risk of the ADR-0061
  amendment until N1 replaces the source with keystored. The id scheme stays.
- An announce whose id ≠ fingerprint(key) is refused. The lower id of an admitted pair initiates.

### 3. Wire (QUIC-v2 over UDP)

- **Sockets:** discovery UDP `0.0.0.0:37020` joined to `239.42.0.1`; sessions UDP `0.0.0.0:34567`,
  one socket for all sessions, demultiplexed by connection id. Announces go only to the group; the
  dial target is the source address of the admitted announce.
- **Header (12 B, the AEAD's associated data):** `{'Q','D', version=2, type, dcid:u32, pn:u32}`.
  Version 1 is refused.
- **Types:** `MSG1` = 1, `MSG2` = 2, `MSG3` = 3 (Noise XK payloads), `PROTECTED` = 4 (frames sealed
  with nonce = pn under the direction's key).
- **Frames:** `DATA` = 0x01 `{off:u32, len:u16, bytes}`, `ACK` = 0x02 `{largest:u32, delay_us:u16,
  first:u16, count:u8, count × (gap:u16, len:u16)}` with count ≤ 8, `PING` = 0x03 `{}`, `CLOSE` = 0x04
  `{code:u8}`.
- **Every datagram ≤ 1200 B.** Multi-byte fields of the QUIC-v2 header and frames are big-endian
  (network order); the mux frames, the trace context and the obs codecs inside the stream are
  little-endian.
- A packet touches stream state only after `open()` succeeded and its pn is unseen and inside the
  replay window; the pn is marked seen only after `open()` succeeded, and every frame of the packet
  is validated before any is applied.
- A handshake message that does not authenticate is dropped like any unauthenticated packet: the
  Noise steps are transactional (`nexus-noise-xk`), so a forged MSG2/MSG3 from an off-path sender
  who knows the connection id cannot abort the handshake; the give-up deadline bounds the wait.
- No transport flow control beyond the receive window: data past the 64 KiB window is dropped
  unacknowledged, so the mux credit per session stays ≤ 64 KiB.

### 4. Recovery and deadlines

Recovery follows RFC 9002: kPacketThreshold 3; kTimeThreshold 9/8 with kGranularity 1 ms;
PTO = srtt + max(4·rttvar, 1 ms) + max_ack_delay, doubled per consecutive PTO; kInitialRtt 333 ms;
persistent congestion 3·PTO; ACK every second ack-eliciting packet at once, else within
max_ack_delay 25 ms; NewReno initial window 12 000 B, minimum 2 400 B, halved once per recovery
period; pacing at 1.25·cwnd/srtt with bursts ≤ the initial window.

| source | kind | slack | the minimum over |
|---|---|---|---|
| `transport` | Protocol | 1 ms | loss time, PTO, ack delay, pacing next-send, handshake give-up, idle expiry |
| `discovery` | Protocol | 1 s | peer TTL expiry, connect-backoff end |
| `announce` | Protocol | 50 ms | the next announce |

- **Handshake give-up:** 10 s after the first MSG1 (≥ 3 × the initial PTO of 999 ms).
- **Idle timeout:** 30 s. **No keepalive:** an idle session closes and reopens on demand.

### 5. Discovery

- **Schedule:** on start and on every address change, announce at 0, then at 250 ms doubling up to
  96 s (RFC 6762 §8.3), then every 96 s (80 % of the TTL, RFC 6762 §5.2).
- **Peer TTL:** 120 s after the last admitted announce; on expiry the entry and its session go.
- **Connect backoff per peer:** 1 s doubling to 60 s after a give-up or failure; a new announce from
  that peer ends the wait.
- **Limiters are token buckets refilled on arrival, with no deadline** (dropped work is never
  deferred): discovery global 10/s burst 20; MSG1 per source address 1 per 10 s burst 3 (table ≤ 16,
  LRU); obs requests per remote principal 4/s burst 8.
- **Order on an announce:** bounded parse → global bucket → self-certification → admission
  (policyd `OP_REMOTE_EVAL`, right `bus.peer`, ADR-0107; only allows are cached, ≤ 32 per boot) → peer
  table. An unadmitted announce leaves no state.
  Once a peer has authenticated, its address moves only through a handshake authenticated from the
  new address (`on_handshake_authenticated`, which derives the id from the authenticated key) — also
  after its session ended; a replayed announce from elsewhere leaves at most one candidate address,
  which a failed dial clears.

### 6. Streams, trace context, services

- **Streams:** the mux carries bytes in `DATA` over the session's one ordered stream; one mux stream
  per remote call: `OPEN{name, optional context}` + request `DATA` + `FIN`, answered by `DATA` + `FIN`.
- **Trace context:** a 22 B TLV on `OPEN`: `{ver 1, flags (bit0 sampled, bit1 forced), root_node:u32
  = FNV-1a(root device id), trace:u64, parent_span:u64}`. The pair (root_node, trace) is unique
  across nodes. An unknown version is ignored; a bad length resets the stream. No baggage. Sampling
  at the edge: `trace % 8 == 0` or forced; downstream follows the parent. The serving node records
  its span through metricsd.
- **`obs/logs`:** cursor `{since_nsec, max ≤ 32, scope ≤ 32 B}` → records ≤ 4 KiB + next cursor
  (logd QUERY v2). **`obs/metrics`:** `{cursor, max ≤ 16 series}` → series ≤ 4 KiB (metricsd
  `OP_SNAPSHOT`). A stream is paged answers. Both are authorized per remote principal
  (`obs.logs.read`, `obs.metrics.read`) before any byte, and limited by the per-principal bucket; a
  denial is an explicit reset with the reason.
- **`bus/diag`:** a discard sink (RFC 863 pattern): the receiver verifies N pattern bytes and answers
  (count, ok). `PING peer` measures the transport RTT.

## Invariants

| bound | value | above it |
|---|---|---|
| sessions | ≤ 16 | the longest-idle session closes |
| send buffer | ≤ 64 KiB per session | mux credit backpressure |
| cwnd | ≤ 64 KiB | — |
| reorder buffer | ≤ 32 out-of-order segments inside the 64 KiB receive window | dropped, retransmitted by the peer, counted |
| ACK ranges | ≤ 8 | the oldest are forgotten |
| replay window | 64 pn | — |
| packet numbers | 2^32 − 1 | the session closes |
| pending remote calls | ≤ 16 | `BUSY` |
| multicast groups per stack | ≤ 4 | `NO_BUFS` (RFC-0105 §2) |

Every bound is const-asserted. Rejects with `test_reject_*`: version 1 header, a datagram > 1200 B,
a replayed or out-of-window pn, a frame before a successful open, a malformed `DATA`/`ACK`, an
announce whose id is not its key's fingerprint, an unadmitted peer, an announce flood, a stale
announce, a bad trace-context length, an obs request without the principal's right.

## Failure model

Loss, reordering and duplication are recovered by §4. A dead peer ends by idle timeout or TTL; a
silent handshake by its give-up; a failing peer waits out its backoff. Above every bound the node
degrades (closes, drops, backpressures) rather than refusing, except the pending-call table and the
group table, which refuse locally and count.

## Security

Identity is self-certifying; admission is policyd's (ADR-0107), decided before any session state;
dsoftbusd is the one enforcement seam and reads logs and metrics only as the deputy of an admitted,
authorized principal. Bring-up keys are test keys until N1. No secret is logged; measurements carry
ids, counts and times only.

## Proof

Host: the QUIC-v2 wire and recovery suites (loss, reorder, duplication), discovery and admission
rejects, trace-context codec, obs codec and cursor bounds. QEMU: `just ci-os-os2vm` — both nodes find
each other, hold a QUIC session (TCP fallback forbidden), survive injected loss on the host relay,
refuse an unlisted node before the handshake, carry one trace across both nodes, and node A reads
node B's log and metric under its ACL while node B is refused the reverse.

Real link (TASK-0331 P1): the board and a lab node on the desk (`nx lab peer`, this RFC's core over
LAN sockets) find each other by the group, the desk dials, 262144 verified bytes go each way, the
board pings, a resolve carries a forced trace context, a right the row does not grant is refused,
and a stranger's announces and its one MSG1 get no answer. The lab node is admitted by a build-time
remote overlay (ADR-0107, amendment 2026-12-18). `scripts/board-test.sh` section 3e requires that
the board's trace and the desk's summary describe the same boot
(`docs/network/bus-real-link.md`). The gateway services beyond samgr and bus/diag stay the 2-VM
lane's proof.

## Alternatives considered

- **Keep TCP beside QUIC:** two transports and two recovery stories; refused (operator 2026-12-10).
- **A refill deadline for the token buckets:** adds wakes for work that is dropped, never deferred.
- **ACLs in a dsoftbusd config file:** a second policy authority; refused for ADR-0107.
- **A collector service, retention, clock alignment, baggage, live tail:** no consumer before N5;
  cut (operator 2026-12-10).
