---
schema: 1
id: RFC-0105
title: "The network driver is a process and sockets are shared objects: the device ring, socket contract v2"
status: draft
owners: ["@runtime"]
created: 2026-12-09
subsystem: networking
tasks: [TASK-0375, TASK-0370]
depends_on: [RFC-0125, RFC-0120, RFC-0091, RFC-0006]
links:
  - label: "The shared ring"
    target: docs/rfcs/RFC-0125-the-shared-ring.md
  - label: ADR
    target: docs/adr/0106-the-network-driver-and-the-sockets-share-memory-with-the-stack-never-a-capability-to-each-other.md
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# RFC-0105: The network driver is a process; socket contract v2

## Why

netstackd holds the virtio-net device inside the stack, wakes every 5 ms, and serves sockets as
480-byte request/reply frames a client polls (TASK-0375 P0: rx 4 / tx 5 copies, ~400 wakeups/s
idle, 17.6 Mbit/s client-visible on QEMU). The end state (decided 2026-12-08, architect plan §3):
one driver process per network card speaking a device ring, a stack that sleeps until a frame, a
request or its own protocol deadline, and sockets whose bytes live in an object the client reads
and writes in place — zero copies across process boundaries, one inside the stack per direction.


## §1 The device ring (driver ↔ stack)

- **One object**, made by the DRIVER with `DmaVmo::anonymous(device_slot, len)` (the stack holds no
  device capability), `cap_clone`d and moved to the stack in `ATTACH`; the stack maps it with
  `SharedVmo::map`. Layout: page 0 = device header; four RFC-0125 rings (S = 8, N = `buf_count`:
  a ring holds every buffer, so none is ever full); then `buf_count × 2048` bytes at a page boundary.
- **Device header** (creator = driver, read once by the stack at attach, bounded): magic "NXND",
  version 1, `buf_bytes` = 2048, `buf_count` (power of two, 16..=4096), `head_room` (≤ 256),
  `tail_room` (≤ 64), `mtu` (576..=1500; `head_room + 14 + mtu + tail_room ≤ 2048` const-checked),
  `mac[6]`, the four ring offsets, the buffer offset. Live words: `link` (driver: bit0 up, bits 8..
  speed Mbit/s), `stack_state` (stack: 0 none, 1 attached, 0x100|code refused).
- **Descriptor** `{buffer:u16, offset:u16, len:u16, flags:u16}`; `flags` bit0 = error, the rest 0.
- **Rings and owners:** `rx_free` (stack→driver: empty buffers), `rx_done` (driver→stack: frames),
  `tx` (stack→driver: frames, written at `offset = head_room`), `tx_done` (driver→stack). The STACK owns
  the allocator; every buffer is in exactly one state per side (stack: Free | LentRx | LentTx; driver:
  NotMine | Rx | Tx). The header a device needs (virtio-net's 12 bytes, later a bus header) lands in
  the head room in place.
- **Checks, both sides, on every pop** (`netring::{StackSide, DriverSide}`): buffer `< buf_count`; the
  buffer is in the state the popping side expects; `offset ≥ head_room` (tx) / `offset + len ≤
  buf_bytes − tail_room`; `len ≥ 14`; reserved flags 0. A bad descriptor is counted and dropped, the
  buffer keeps its previous owner (never used, never freed twice).
  Tests: `test_reject_descriptor_index_out_of_range`, `test_reject_descriptor_len_beyond_buffer`,
  `test_reject_buffer_returned_twice`, `test_reject_buffer_not_lent`,
  `test_reject_descriptor_inside_head_room`, `test_reject_descriptor_reserved_flags`.
- **Control.** `ATTACH` is three frames on netstackd's request endpoint (`slots::virtionetd::NETSTACKD`),
  because a message moves one capability (amended 2026-12-10, as built in `source/drivers/net/virtionetd`):
  1. `['N','D',1,1]` + a clone of the device object as the moved capability; no answer.
  2. `['N','D',1,2]` as an `exchange` call; the answer `['N','D',1,0x82, status,0,0,0]` moves the SEND
     half of netstackd's `DEVICE_NOTIFY`.
  3. `['N','D',1,3]` + the SEND half of the driver's `RING_NOTIFY`; the stack then writes
     `stack_state` and sends one notify on it.
  Authority: `sender_service_id` is a service the topology declares as a driver of the Net plane
  (`test_reject_attach_from_a_non_driver`: the capability is closed unmapped, one line, counted). Link changes = the `link`
  word + a notify. A second `ATTACH` from the same driver replaces the device (its restart): lent
  buffers are forgotten, sockets live on.
- **Notify endpoints (static, topology):** `netstackd::DEVICE_NOTIFY` (driver sends, stack waits),
  `virtionetd::RING_NOTIFY` (stack sends, driver waits). Wakes follow RFC-0125 per ring.
- **The driver process** `virtionetd` (binary in `source/drivers/net/virtionetd`): holds
  `device.mmio.net`, the device's IRQ (`irq_bind` → `IRQ_NOTIFY`), its DMA; loop =
  `ServiceLoop{request endpoint; notifies [IRQ_NOTIFY, RING_NOTIFY]; on_drained}` — no deadline, no
  timer. It prints `net: virtio-net up` after DRIVER_OK and `stack_state == 1`, and
  `virtionetd: stats (rx= tx= drop_nobuf= bad=)` when the selftest's end marker asks (existing
  observer pattern) or at exit.
- **Time (RFC-0120, the P2 gate):** the driver holds a reservation of its own — its work comes from
  interrupts, not from a waiting client. Bound by init like the chain's: a second table
  `DEVICES: &[(&str, Reservation)] = &[("virtionetd", Reservation { share_ppm: 50_000, period_ns: 4_000_000 })]`
  in `source/init/nexus-init/src/affinity.rs` (inputd's values: known to pass the share/budget
  bounds), a fourth right "the devices' right" derived from the root next to chain/supervision/apps,
  `apps_time_ppm` subtracts it, `apply_time_right` (`bootstrap/resume.rs:156`) serves both tables.
  netstackd holds none: control calls run on the caller's loan (ADR-0102), kicks and frames in the fair
  class. RFC-0120 gets one amendment line.

## §2 Socket contract v2 (client ↔ stack) — replaces RFC-0006's facade wire

**Control** = `nexus_ipc::exchange` calls on netstackd's request endpoint. Frame
`['N','S',2,op, session:u32]` + body, little-endian; reply `['N','S',2,op|0x80,status,0,0,0]` + body.
Address on the wire: `{tag:u8 (4|6), 0, port:u16, bytes[16]}` — v6 is refused `UNSUPPORTED` now.
Status: 0 OK, 1 NOT_FOUND, 2 MALFORMED, 4 IO, 5 TIMED_OUT (the protocol gave up; events only),
6 DENY, 7 UNSUPPORTED, 8 NO_BUFS, 9 ADDR_IN_USE, 10 NOT_CONNECTED, 11 NO_ADDRESS, 12 EMPTY.
(3 = WOULD_BLOCK is retired: nothing in v2 invites a retry.)

| op | body → reply | moved capability |
|---|---|---|
| 1 `OPEN` | — → answered on the event endpoint: `['N','S',2,0x81,session,status, slots:u16, max_sockets:u16]` | request: SEND right of the client's event endpoint · answer: the session object |
| 2 `CLOSE_SESSION` | — → status | |
| 3 `TCP_CONNECT` | addr, flags (1 NODELAY, 2 KEEPALIVE), rx_log2, tx_log2, give_up_ms (0 = 10 000) → status, sock | reply: the socket object |
| 4 `TCP_LISTEN` | addr, backlog (1..=8), rx_log2, tx_log2, flags → status, listener | |
| 5 `TCP_ACCEPT` | listener → status (OK \| EMPTY), sock, peer addr | reply: the socket object |
| 6 `UDP_BIND` | addr (port 0 = a client socket on an ephemeral port), rx_log2, tx_log2 → status, sock | reply: the socket object |
| 7 `SHUTDOWN` | sock → status (FIN after what is committed) | |
| 8 `CLOSE` | sock → status | |
| 9 `PING` | v4 addr, seq, give_up_ms → status; result = event | |
| 10 `IF_INFO` | — → link, mac, addr/prefix, gateway, dns[2] | |
| 11 `RESOLVE` | name → `UNSUPPORTED` until milestone step N2 (frame reserved) | |
| 12 `UDP_JOIN` | sock, v4 group → status (amendment 2026-12-10, RFC-0128) | |
| 15 `KICK` | — (fire-and-forget, no capability, no reply) | |

- **Session** = (kernel `sender_service_id`, the number the process chose at `OPEN`) — the RFC-0122
  rule (two instances of one app share an identity). ≤ 4 per identity, ≤ 32 in all, ≤ 64 sockets per
  session (const-asserted; one more session makes the identity's longest-idle one give way with an
  event `CLOSED` on socket 0xFFFF_FFFF — degraded, not refused). Every op resolves its handles inside
  the sender's session only: `test_reject_a_session_number_of_another_client`,
  `test_reject_socket_handle_of_another_session`, `test_reject_kick_for_a_socket_of_another_session`
  (a kick or op naming a session the sender does not hold changes nothing and is counted),
  `test_reject_open_without_event_endpoint`.
- **Multicast membership** (`UDP_JOIN`, amendment 2026-12-10 for RFC-0128 discovery): admitted
  only on a fixed-port socket of the sender's session — never a port-0 client socket — and only if
  the kernel-attributed subject's profile admits `net.connect` to (group, the socket's port); the
  matcher and grammar are unchanged. Membership is refcounted per group and left with the last member
  socket or session. ≤ 4 groups per stack (const = the engine's group table); a join above it is
  `NO_BUFS` and counted — the documented exception to "degrade, don't refuse", because the group table
  is configuration, not load. Status: a group outside 224/4 is `MALFORMED` before policy, a handle
  outside the session `NOT_FOUND`, a non-UDP handle `UNSUPPORTED`, a client socket `DENY` without
  asking policy (counted `join_refused`), a policy refusal `DENY`. The body is a raw v4 group (v6
  needs a new body). `test_reject_join_without_profile_grant`, `test_reject_join_on_client_socket`,
  `test_reject_join_non_multicast_address`, `test_reject_join_socket_of_another_session`,
  `test_reject_join_above_the_group_table`, `test_group_left_when_last_member_closes`.
- **Policy** at the control plane, one seam (`authz.rs`, RFC-0091 §7): `net.connect` at `TCP_CONNECT`
  (addr, port) and at `PING` (addr, `echo` — port 0 in the matcher, which no transport op may name:
  `TCP_CONNECT` to port 0 is `MALFORMED` before policy, a record to port 0 is dropped and counted);
  `net.bind` at `TCP_LISTEN` and at a `UDP_BIND` to a fixed port, with the address class (`127/8` =
  loopback, everything else = any; a non-loopback bind is admitted only for the grammar's NIC-facing
  fronts, ADR-0061 as amended). A `UDP_BIND` to port 0 makes a **client socket**: the stack picks its
  port from `49152..=65535` (the range TCP connects use), asks no `net.bind`, and delivers to it only
  datagrams whose source is a remote the socket was admitted to reach — anything else is dropped and
  counted (`unsolicited`). Every UDP record's destination meets `net.connect` at its first use: each
  socket remembers its last 8 admitted remotes (const-asserted; a miss is evaluated and replaces the
  oldest — degraded above the bound, never refused); a refusal is never remembered. Every client of
  the stack is governed: an un-profiled subject (`STATUS_UNSUPPORTED`) is refused like a deny. The
  port-set special case (`config.rs` `LOOPBACK_*`) is deleted with the in-facade loopback.
  `test_reject_udp_record_to_unadmitted_destination`, `test_reject_unattributed_connect`,
  `test_reject_ping_denied_by_policy` (kept), `test_reject_client_udp_socket_hears_only_admitted_remotes`,
  `test_reject_connect_to_port_zero_never_asks_policy`, `test_reject_unprofiled_subject_at_the_network_seam`.
- **Session object** (stack makes it, both map read-write; 8 KiB): one RFC-0125 ring (S = 16, N = 256,
  stack produces) + words `stack_need_kick` (stack stores 1 before it parks; a client that changed a
  socket word does `swap(0) == 1` → `KICK`), `overflow` (stack). **Event** `{kind:u8, flags:u8, 0:u16,
  sock:u32, a:u32, b:u32}`: 1 READABLE (RX empty→non-empty), 2 WRITABLE (a new lease or more room, only
  when the client set `tx_want`), 3 CONNECTED, 4 ACCEPTED (sock = listener), 5 CLOSED (a: 0 FIN, 1
  reset), 6 ERROR (a = status), 7 ADDR (a = v4, b = prefix | up<<8), 8 PING (a = seq, b = rtt µs or
  0xFFFF_FFFF). A full ring drops the event and counts `overflow`; every event is an edge of a LEVEL
  kept in the socket's own header, so a client that sees `overflow` move rescans its sockets
  (degraded, not refused). The stack notifies the event endpoint by RFC-0125's `cons_need_wake`.
- **TCP socket object** (stack makes it lazily committed, zero at create; ONE object, both map
  read-write): `[4096 header][rx 2^r][tx 2^t]`, r,t ∈ 12..=20, default 16. RX and TX storage ARE the
  stack library's socket buffers (`SocketBuffer::new(&'static mut [u8])`); an object is never reused
  for a second connection (this replaces M3's epoch-on-abort: an aborted socket's object dies with it).
  Header words — stack-written: `state` (1 ESTABLISHED, 2 RX_EOF, 4 TX_SHUT, 8 RESET), `error`,
  `rx_head`, `rx_want_kick`, `tx_epoch`, `tx_off`, `tx_len`, local addr, peer addr; client-written:
  `rx_tail`, `tx_commit` (u64 = epoch<<32 | n), `tx_want`. The stack keeps private shadows of
  everything it published and of everything it applied; it never reads its own words back.
  - **RX = a ring.** Physical offset = position mod 2^r. The client reads `[rx_tail, rx_head)` in
    place and stores `rx_tail`; it kicks only if `rx_want_kick` is set (the stack sets it when less
    than half the buffer is free — the peer may be throttled). Stack, BEFORE every poll, for every
    TCP socket: `d = rx_tail − applied`; `d > head_published − applied` → clamp, count
    (`test_reject_rx_tail_beyond_head`); `recv(|buf| (min(d, buf.len()), ()))` at most twice (the
    wrap); the first slice's offset must equal `applied mod 2^r`, else the socket is aborted (an
    internal invariant, never trusted). AFTER the poll: `rx_head = applied + recv_queue()`.
  - **TX = a lease.** A lease is `(tx_epoch, tx_off, tx_len)`: the free region starts at physical
    `tx_off` and wraps. The client writes at `(tx_off + filled + i) mod 2^t`, then ONCE stores
    `tx_commit = (epoch, n)` and kicks; after its commit it writes nothing until `tx_epoch` changes.
    Within a lease the stack only GROWS `tx_len` (ACKs free room; `tx_off` is fixed because the stack
    calls no `send` on a socket whose lease is outstanding). Stack, before every poll: a commit of
    the current epoch with `n > 0` → `n = min(n, len_published)` (excess counted,
    `test_reject_tx_commit_beyond_lease`; another epoch: ignored, `test_reject_tx_commit_of_a_stale_epoch`),
    then apply: buffer not empty → `send(|buf| …)` once or twice, the first slice's offset must equal
    `tx_off`; buffer EMPTY and `tx_off != 0` (the library snaps to 0) → inside the one `send` closure,
    which then spans the whole storage, move the committed bytes to the front
    (`copy_within(off..off+n, 0)`, or `rotate_left(off)` when they wrap) and return `n`. After the
    poll a new lease is issued for every socket whose commit was applied: empty buffer →
    `send(|_| (0, ()))` first (base 0), `tx_off` = the closure slice's offset, `tx_len = capacity −
    send_queue()`, then `tx_epoch += 1` last. This is race-free by construction: geometry changes
    only between a client's commit and its next lease, when an honest client is silent; a dishonest
    one damages its own stream.
  - Listening: `backlog` library sockets wait on the port, each with its object; an established one
    raises `ACCEPTED`; `TCP_ACCEPT` hands its object out and a fresh one takes its place.
- **UDP socket object:** `[4096 header][rx ring][tx ring]`, both RFC-0125 (S = 8), records
  `{len:u16, kind:u8 (0 pad | 4 | 6), flags:u8, port:u16, 0:u16, addr[16]}` + payload padded to 8; a
  record never wraps (a pad record fills the tail). The stack copies once per direction between the
  record ring and the library's small private packet buffers (M3: the library chooses the TX slot).
  A record with a bad length/kind/reserved field is dropped and counted
  (`test_reject_udp_record_len_beyond_ring`).
- **Loopback = a second interface, not a second mechanism.** `lo` (medium-ip, MTU 4096, a fixed frame
  pool, `127.0.0.1/8` plus the NIC's own address for the hairpin) with its own socket set; the target
  class (`entry_pure::local_target`, kept) picks the set; a listener on the NIC address or 0.0.0.0 has
  backlog sockets in both. The same objects, the same windows, the same events — the bench compares
  like for like. `LoopBuf`, `Stream::Loop`, `PendingQueue`, `LoopUdp` are deleted.
- **Copies, as the gate must report them:** TCP rx 1, TCP tx 1 (`tx_moved` bytes separately: a
  commit that met a drained buffer), UDP 2/2. Our code copies no TCP payload byte; the one copy per
  direction is the library's (frame ↔ socket buffer). Stated in the RFC, not rounded.
- **Timers.** One `Protocol` deadline = the library's `poll_at` over both interfaces, slack 1 ms.
  Keep-alive is off unless asked. DHCP is the library's state machine: `Configured`/`Deconfigured`
  seen after a poll set the address and raise `ADDR`. No fallback by deadline: the address profile is
  declared — a table MAC → static address for the 2-VM harness's nodes (ADR-0026's matrix), DHCP
  for every other MAC. `fallback_ipv4_config`, the `qemu-smoke` deadline and
  `net: dhcp unavailable (fallback static …` are deleted; the static profile prints
  `net: static address <ip>/<prefix> (profile os2vm)`.

## §3 What is rewritten or deleted

- RFC-0006: its "Contract / interface (normative)" wire (ops 1–13, 480-byte reads, `WOULD_BLOCK`)
  is superseded by RFC-0105 §2; status via `nx ledger`. The trait section points to the new trait.
- `docs/network/authority.md`: rule 1 → "one stack, one driver process per NIC speaking the device
  ring; a feature extends the socket contract or sits above it"; rule 2 → "`device.mmio.net` belongs
  to the NIC's driver process and to nothing else — not the stack, not the harness"; rule 4 deleted.
- **`nexus-net` trait** (the client contract; `poll`/`next_wake` leave it — they are the stack's):
  ```rust
  pub trait Net {
      type Udp: UdpSocket; type Stream: TcpStream; type Listener: TcpListener<Stream = Self::Stream>;
      fn udp_bind(&mut self, local: NetSocketAddr) -> Result<Self::Udp, NetError>;
      fn tcp_listen(&mut self, local: NetSocketAddr, backlog: usize) -> Result<Self::Listener, NetError>;
      fn tcp_connect(&mut self, remote: NetSocketAddr) -> Result<Self::Stream, NetError>; // Connected|Error event
      fn next_event(&mut self) -> Option<Event>;   // never blocks
      fn wait(&mut self) -> Result<(), NetError>;  // parks until an event is queued
  }
  pub trait TcpListener { type Stream; fn accept(&mut self) -> Result<Self::Stream, NetError>; }
  pub trait TcpStream { fn read(&mut self, b: &mut [u8]) -> Result<usize, NetError>;
      fn write(&mut self, b: &[u8]) -> Result<usize, NetError>; fn flush(&mut self) -> Result<(), NetError>;
      fn close(&mut self); }
  ```
  No `deadline` parameter anywhere. `WouldBlock` = "not ready, the event says when"; `TimedOut` = the
  protocol gave up. `fake_accept_respects_deadline` / `fake_read_respects_deadline` are deleted,
  replaced by `fake_accept_would_block_then_accepted_event`, `fake_read_would_block_then_readable_event`.

Lenses — Scope: driverkit, nexus-abi `shared_mem`, `source/drivers/net/virtio` (binary), topology,
init's time table, policies, netstackd, nexus-net, nexus-net-os, the clients; out: IPv6, the resolver
(N2), UDP in place, TLS, a second NIC, the kernel (no change needed). Invariant: neither side of an
object trusts an index, length, buffer number, epoch or count from it — every one is loaded once,
bounded against a private shadow, and a failure is counted, never acted on (the rejects named in §1/§2).
Contract: RFC-0105 (new) + an ADR for the two boundaries (driver↔stack, client↔stack objects), RFC-0125,
amendments to RFC-0006, RFC-0120, ADR-0026.


## Proof

The gates of TASK-0375 P1–P3 and TASK-0370 P1 (`build/agents/arch-net-package-2026-12-09.md`
§Gates): host reject tests, the window property test, the through-test's copy counters; QEMU
headless/SMP, `ci-os-dhcp`, `ci-os-quic`; the idle window's `KINIT: wake top`; the bulk bench before
(17 566 kbit/s) and after.
