---
schema: 1
id: RFC-0105
title: "The network driver is a process and sockets are shared objects: the device ring, socket contract v2"
status: draft
owners: ["@runtime"]
created: 2026-12-09
updated: 2026-12-18
subsystem: networking
tasks: [TASK-0375, TASK-0370, TASK-0138]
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
| 10 `IF_INFO` | — → link, mac, addr/prefix, gateway, dns[2], ntp[2] (the lease's option 42, `0.0.0.0` = none; reply 28 → 36 bytes, amendment 2026-12-16, RFC-0131) | |
| 11 `RESOLVE` | tag, name → status; result = event `RESOLVED` (amendment 2026-12-14) | |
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
  read-write): `[4096 header][rx 2^r][tx 2^t]`, r,t ∈ 12..=20, default 18 (amended
  2026-12-28; it was 16). RX and TX storage ARE the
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


## Amendment 2026-12-14 (TASK-0138 P1/P2: a second net driver, the link lifecycle, the resolver)

Decided in `build/agents/arch-mac-trng-pkg2-2026-12-14.md` (§1, §2, §7, follow-up F1–F5). The ring
stays version 1; nothing below changes a byte that virtionetd or a client writes today.

**§1 — drivers of the plane.** The Net plane has drivers (`virtionetd`, `emacd`). A driver is resumed
when the tree names a device it binds (virtio-net by device id, the MAC by its compatible); the rule
is per driver, not "one per plane". The control frames live once in `nexus-driverkit`
(`netring::control`), the attach exchange once in `nexus_ipc::netdev::attach`; one slot table
`slots::netdriver` for every net driver. netstackd accepts `ATTACH` from a declared driver; after the
first attach only that driver (its restart): `test_reject_attach_from_the_other_net_driver_after_attach`.
netstackd keeps per-interface state; `MAX_IFACES = 1` until the multi-interface RFC (routes, source
selection, the default) — that RFC comes before a second interface on one machine.

**§1 — the `link` word.** bit0 up; **bits 1..=7 the link generation**, incremented (mod 128) by the
driver on every 0 → 1 of bit0 and whenever the attachment point may have changed while up (a WLAN
roam); bits 8.. speed in Mbit/s (0 = unknown). One load gives all three, so a flap between two stack
turns is seen. "Up" = the stack may send IP now (Ethernet: negotiation finished; WLAN: associated and
keyed). virtionetd writes generation 0.

**§1 — `stack_state`.** bit0 attached, **bit1 admin-down** (reserved; built with TASK-0139),
`0x100 | code` refused. Drivers test bits by mask. On bit1 a driver stops receive/transmit, powers
the PHY or radio down and publishes link 0.

**§1 — the driver process (normative for every net driver).** The pass rule: notify handlers only
record; one pass per wake in the drained hook; the device's event source is completed or re-enabled
only with a `Drained` proof (acknowledged, then both directions drained to empty; the type lives in
driverkit); a source that does not re-fire by level is read once more after re-enabling, before
parking. An acknowledge-drain loop is bounded (8 rounds); a status bit still set with no work
behind it is masked, counted and named once (`test_reject_irq_status_bit_that_never_clears`).
`start` resets the device before any DMA (a restarted driver takes over a device in any state). The
stats line carries `wakes irq ring deadline empty rx tx tx_batches`; idle gate for every net driver:
`empty == 0` and `wakes ≤ rx + 2·tx_batches + deadlines`. The shape exists once (2026-12-23,
TASK-0249 P1): driverkit's `netring::shell` holds the pass, the control requests, the attach watch
and the chain's lines, pure over the trait `NetDriver`; `nexus_ipc::netdev::serve` binds it to the
declared endpoints. A driver writes its device, not its loop.

**§1 — driver gone and restart.** netstackd holds its own SEND half of `DEVICE_NOTIFY`, so a dead
driver is seen at the first failing doorbell send: interface `Absent`, `net: link down (driver
gone)`, the device dropped, the DHCP unit parked, address and sockets kept. A re-attach counts as a
generation change. init restarts every driver of this plane after a failure (RFC-0134, "Restarting a
device driver"): what the dead one had named to its device waits, outside the pool, until the next
one has reset the device and claimed it. The device ring object is freed when the re-attach replaces
it. Control op 5, `SELFTEST_CRASH`, ends a driver for the proof (RFC-0134): the harness's alone, no
answer.

**§2 — the interface and its configuration.** States per interface: `Absent`, `Down`, `Acquiring`,
`Unverified` (up after a generation change or re-attach with an unexpired lease held), `Bound`. A
configuration role inside netstackd drives the DHCP unit; the unit never reads the link. Down or
gone: the unit is parked (no socket in the set, no deadline), the held address stays applied but is
not usable for new traffic, sockets untouched. Up or a new generation: the unit is resumed and the
DHCP answer decides "same network" (same lease → `Bound` silently; another lease → every TCP socket
on the old address gets `ERROR`). The address is removed by exactly three causes: expiry, NAK, a
different lease. No lease persistence across reboots, no INIT-REBOOT (the unit's `park`/`resume`
interface keeps both possible inside `dhcp.rs`).

**§2 — events and ops.**
- `ADDR` (kind 7): `flags` = cause: 1 bound, 2 changed, 3 refreshed, 4 lost, 5 unverified (`up`
  stays 1 for 5). Built with TASK-0138 P2. As built: 5 is raised once when a held address stops
  being confirmed (link down, driver gone, another generation while up) and answered by 3 (the same
  lease again — also every renewal), 2 (another lease; each TCP socket on the old address gets
  `ERROR` with status `IO`) or 4 (expiry or NAK; `a` = the address that left, `up` = 0). A session
  opened later hears the level with cause 1 or 5. Lines: `net: link down`, `net: link down (driver
  gone)`, `net: link up` (every up but the boot's first, which is `SELFTEST: net iface ok`),
  `net: lease revalidated <ip>/<p>`, `net: lease ended (expired|nak|changed)`, `net: address lost`.
- `LINK` (kind 10): `a` = the link word, `b` = interface index. Reserved; built with TASK-0139.
- `IF_INFO` v2: request `{ifindex:u8}` (empty = 0); reply adds the whole link word, the interface
  state, a configuration counter, the lease server, seconds to T1 and to expiry. Reserved; built with
  TASK-0139. Lease times come from the acknowledged packet's options 51/58/59/54, parsed bounded
  (`test_reject_dhcp_option_overruns_packet`).
- `RESOLVE` (the reserved op): body `{tag:u32, len:u8, name[len]}`, `len ≤ 253`, labels 1..=63 of
  letters/digits/hyphen, checked before the library sees the name; reply `OK` (accepted),
  `MALFORMED`, `DENY` (no `net.connect` of the sender id to EVERY known name server on port 53 —
  the hosts the name goes to), `NO_BUFS` (16 queries), `NOT_FOUND` (no name server). Checked in
  this order: name, server known, authority, table. Result = event `RESOLVED` (kind 9): `flags` 0 or a status, `a` = tag, `b` = the v4
  address (`u32::from_le_bytes` of its bytes, as `ADDR`'s `a`); a name that does not exist, has
  no A record or was not answered before the library gave up is `NOT_FOUND`. One A record, no cache (the library's answer carries no TTL). A session's queries die
  with it. Rejects: `test_reject_resolve_without_net_connect`, `_name_too_long`, `_bad_label`,
  `_without_name_server`, `_table_full`.

**§2 — Timers.** Still one `Protocol` deadline: the library's DHCP (retransmits, T1, T2, the expiry
of a lease it holds) and DNS retransmits/give-up. The role owns exactly one more value: the expiry
of a HELD lease while the unit does not possess it (parked or re-running). Boot clock only.


## Amendment 2026-12-17 (TASK-0139: the interface's level and its edges for a UI, the user's switch)

Builds what the 2026-12-14 amendment reserved. The ring and the objects are unchanged. Decision:
`build/agents/result-architect-task0139-network-page-2026-12-17.md`, ADR-0111.

**§2 — `LINK` (kind 10), built.** Raised for every session on every link edge the configuration
role acts on — an up it resumes on, a down, the driver gone, the user's switch off and on:
`flags` = the interface state after the edge (0 absent, 1 down, 2 acquiring, 3 unverified,
4 bound), `a` = the link word, `b` = the interface index. It is raised beside `ADDR` cause 5, not
in its place. No level event at `OPEN`: `IF_INFO` is the level. `ADDR` gains no cause.

**§2 — `IF_INFO` v2, built.** Request empty (interface 0) or `{ifindex:u8}`; any other length is
`MALFORMED`, an index ≥ `MAX_IFACES` is `NOT_FOUND`. Reply 56 bytes, the first 36 at the offsets of
the 2026-12-16 form:

| off | field |
|---|---|
| 0 | `link:u32` — the whole link word (bit0 up, bits 1..=7 generation, bits 8.. Mbit/s) |
| 4 | `mac[6]` · 10 `prefix:u8` · 11 `flags:u8` (1 configured, 2 leased, 4 gateway, 8 admin-down) |
| 12 | `addr[4]` · 16 `gateway[4]` · 20 `dns0[4]` · 24 `dns1[4]` · 28 `ntp0[4]` · 32 `ntp1[4]` |
| 36 | `state:u8` (0..=4 as `LINK`'s flags) · 37 `ifindex:u8` · 38 `ifaces:u8` · 39 `medium:u8` (0 not said, 1 Ethernet, 2 WLAN) |
| 40 | `config:u32` — moves with every change of what the reply reports, the two countdowns excepted |
| 44 | `lease_server[4]` (zero = none) |
| 48 | `t1_s:u32` · 52 `expiry_s:u32` — seconds from now; `0xFFFF_FFFF` = none |

One encoder and one decoder (`nexus_net::wire::IfInfo`); the stack writes no reply byte by hand.
`medium` is what the attached driver's declared row says. `IF_INFO` still asks no policy: it
returns the MAC to whoever holds a route to the stack, so the app permission that carries the
route is ceiling-gated at pack time (ADR-0111).

**§2 — `ADDR`'s `b`** = `prefix | up << 8 | ifindex << 16`; the index bits are zero while
`MAX_IFACES` is 1. The index is on the wire now because one interface is not the end state; the
multi-interface RFC still comes before a second interface on one machine. (2026-12-26: that RFC
is RFC-0137. `MAX_IFACES` is 2, 0 = cable, 1 = radio; an `IF_INFO` without an index answers for the
interface that leads. Every "one interface" line of this document reads "per interface".)

**§2 — a client that only watches (app-host for an app).** A session may be opened on an endpoint
pair that carries both its replies and its wakes: a wake frame that precedes a reply is a stray the
call skips, and no reply is outstanding when wakes are drained, because calls are synchronous.
The pair is the client's own (a shared reply inbox loses frames: the client drops what is not its
answer).

**§2 — the state line.** Whenever `config` moves the stack prints one line per interface:
`net: state if=<i> medium=<eth|wlan|-> admin=<on|off|held> link=<up|down> mbit=<n>
state=<absent|down|acquiring|unverified|bound> addr=<dhcp|declared|none> prefix=<n> gw=<0|1>
dns=<0..2> ntp=<0..2> lease_s=<n|->` — classes and counts, never an address, a MAC or a server.
Writer and parser live once (`IfInfo::state_line`, `StateLine::parse`); `nx net status <log>`
renders the last line per interface, the same record the Settings page shows.

**§2 — the user's switch (admin state).** The stack follows the settings key `net.ethernet`
(`on` | `off`, RFC-0078 amendment 2026-12-17) by a watch and keeps `admin: Held | On | Off` per
medium. While not `On`, the role's link input reads 0 — ONE park through the existing down path,
`ADDR` 5 for a held address, `LINK` — the engine is handed no frame and emits none (a received
frame is dropped and counted), and `flags` bit 8 is set. `On` is ONE resume at the next up. The
start is `Held` when the watch was registered (the first value releases it: an interface switched
off sends no DISCOVER at boot) and `On` in a profile without the settings route. An address is
still removed only by expiry, NAK or another lease, never by the switch. Lines: `net: admin down`,
`net: admin up`, `net: admin held (settings)`, `net: admin up (no settings)`. Rejects:
`test_reject_frames_while_admin_down`, `test_reject_admin_value_that_is_not_on_or_off`.

**§1 — `stack_state` bit1 stays reserved and moves to TASK-0249.** "No traffic while off" must not
depend on a driver, so the stack enforces it; what a driver adds on bit1 is power (PHY or radio),
and its first consumer is the radio. No driver changes with this amendment. *Built 2026-12-26
(TASK-0249 P3): bit1 = switched off, written by the stack with the switch, read by the radio's driver
alone; the generation of the link word is counted in one place, driverkit's `link_word`.*

## Amendment 2026-12-18 (TASK-0331 P1: group frames)

**§1 — a driver delivers the group frames the link carries; membership is the stack's.** A
clarification, no wire or ABI change: the stack's group table (`UDP_JOIN`, §2) is the filter, and
it drops a datagram to a group no socket joined (`test_reject_datagram_to_a_group_not_joined`).
virtio-net already behaves so. The board's MAC driver programs its group filter to pass every
group frame, never promiscuous mode. A driver whose device filters by exact group needs the
joined groups from the stack — a new control on this contract, not part of this amendment; its
first consumer is the radio's driver.

## Amendment 2026-12-26 (TASK-0249 P3: the stack introduces the radio's driver, RFC-0136)

**§1 — control op 6, `DESK`.** A driver that has more to say than frames moves the SEND half of its
own request endpoint to the stack, once per start, after `RING`. The stack keeps it only from the
driver of the interface whose medium is the radio, whose ring it holds; anything else is closed. It
goes when the device goes and when another ring is attached, and each time the generation moves on
and every session hears `LINK`. The stack never speaks on it. Line: `netstackd: radio desk (gen=)`.
`STATS` is answered to the proof harness alone, as `SELFTEST_CRASH` is: with the desk in other hands
a driver's request endpoint is no longer known to services only.

**§2 — op 13, `RADIO{have:u32}`.** Which driver runs the radio, if it is another one than `have` (the
generation the caller holds, 0 = none). Four answers: `OK` with the generation and a clone of the desk;
`OK` with `have` itself and no capability; `EMPTY`, no driver stands; `DENY`. The stack asks the policy
service for the sender's `net.survey` (delegated, by the kernel's sender id), keeps a yes and never a
no. Rejects: `test_reject_radio_without_net_survey`,
`test_reject_radio_when_policyd_is_unreachable`, `test_reject_desk_from_a_cable_driver`,
`test_reject_desk_from_a_non_driver`.

## Amendment 2026-12-28 (TASK-0139 P3: the session's kind, the status-only right)

`OPEN` asked nothing but a kernel sender id. It now asks the policy service which KIND of session
that id gets (delegated, as `net.survey`; a yes is kept per boot with its kind, a no never):

| The sender holds | `OPEN` answers | The session |
|---|---|---|
| `net.session` | `OK`, `max_sockets` 64 | full — everything above, unchanged byte for byte |
| `net.status` and not `net.session` | `OK`, `max_sockets` 0 | status |
| neither, or policyd does not answer | `DENY`, no object | none |

The kind is fixed for the session's life. Nothing in the request picks it (`OPEN` has no body), and
`max_sockets` is how a client reads it: no wire field was added.

**A status session** has no socket place and hears one event kind on `SESSION_SOCK`:

- event 11, `STATUS`: `a = ifindex | present << 8 | link << 9 | addressed << 10 | medium << 16`
  (`medium` 0 not said, 1 cable, 2 wlan; every other bit is zero), `b` = how often that interface's
  word changed. `link` = the device reports a link and the interface is in use (not switched off);
  `addressed` = an address is in use on that link. One event per interface at `OPEN`, then one per
  change of the word.
- It never gets `ADDR` or `LINK`, and a full session never gets `STATUS`. The one other event it can
  hear is the session's own `CLOSED` when it gives way to a newer session of its identity.
- Every op but `CLOSE_SESSION` answers `DENY` before its body is read and before any policy
  question is asked on its behalf — the socket ops, `IF_INFO`, `RESOLVE`, `PING`, `RADIO`, an
  unknown op. `KICK` has no reply and only wakes the stack. Each refusal is counted (`denied`).

Refusals for want of `net.session` — an `OPEN` with no right, an op on a status session — write
`!cap-deny: enforcer=netstackd cap=net.session subject=0x<sid>`, 4 lines per boot between them.

Every process that opened a session before holds `net.session` in its policy row from the same
change: time-syncd, fetchd, ingressd, dsoftbusd, the proof harness, Settings and the shell. The first
holder of `net.status` is the lock screen (ADR-0111, amended): a process that takes a password gets
no socket, no address and no way to the radio. No signal class is part of the word: the stack does
not hold the radio's signal.

Rejects (`netstackd/tests/contract/status.rs`): `test_reject_status_session_opens_a_socket`,
`test_reject_status_session_reads_if_info`, `test_reject_status_session_asks_for_the_radio`,
`test_reject_open_without_a_session_right`, `test_reject_open_when_policyd_is_unreachable`,
`test_reject_a_status_holder_never_becomes_full_by_asking_again`; the ring's raw bytes are scanned
for the address and the hardware address in `status_session_hears_link_and_medium_and_no_address`.
A stack client the topology names without `net.session` in its row fails
`every_stack_client_of_the_topology_holds_net_session`.

## Amendment 2026-12-28 (TASK-0249 P4: a call with a reply inbox is answered, always)

**§2 — Control.** A client waits for the answer to a call without a clock, on the endpoint its events
come in on: only an answer ends the wait. So a call that brings a reply inbox gets exactly one, also when
what the answer was to move cannot be handed over. The kernel moves no capability whose endpoint died,
and a driver's desk dies with the driver before the stack is told: the stack then rings the driver, lets
its device and desk go (`net: link down (driver gone)`, `LINK`) and answers `EMPTY`. A socket whose object
did not reach the client is closed and answered `NO_BUFS`, as is a desk that a living driver still holds;
a driver's `NOTIFY` is refused. Line: `netstackd: radio desk dead (a client asked)`. Rejects:
`test_reject_a_client_left_waiting_for_a_dead_drivers_desk` and its neighbours in
`tests/contract/undelivered.rs`. A send to an endpoint nobody receives on is `PeerClosed` for the sender
(`EPIPE`), as it already was for a receiver.

## Amendment 2026-12-28 (TASK-0249 P5: what one connection carries)

**§2 — The TCP socket object.** A stream carries one buffer per answer time. With 64 KiB the board's cable
carried 164–207 Mbit/s where a buffer of 1 MiB carried 548–588, and WiFi sent 39 instead of 65 (board,
2026-12-28). The default of a TCP socket is therefore 2^18 each way; a UDP socket's rings keep 2^16, under
a name of their own (`TCP_LOG2_DEFAULT`, `UDP_LOG2_DEFAULT`). The range, the layout and the window protocol
stay. A client that moves large files still asks for more by the socket.

**The sender holds back.** The stack library had no congestion control: it sent whatever the peer's window
let through. Behind a modelled line of 2 Mbit/s a buffer of 2^18 then brought 0.5 of 2 MiB across in two
minutes.
Every TCP socket now runs Reno (RFC 5681; integers only, the library's cubic controller needs `std`). The
receiver keeps 32 instead of 4 holes in a window before it throws a segment behind them away.

**What it costs.** The stack made the object and pays for its whole length from the call on (ADR-0118):
516 KiB a connection, 33 MiB a session with all 64 sockets at the default. The receive buffer is walked
from end to end, so a stream touches all of it, however fast its client reads.

**Known limits.** A first write of more than one segment waits for the first answer (180 ms at 40 ms an
answer; `NODELAY` avoids it). After a rest the whole window leaves at once. A lost segment is repeated one
by one, and by the clock after 1 s. A session had no budget in bytes yet (amendment 2026-12-29).

Proof: `userspace/nexus-net-os/tests/tcp_path.rs` (`default_window_is_not_the_bound`,
`test_reject_flood_of_a_slow_path`, `the_slow_path_sees_a_flood`, `eight_holes_in_one_window_are_held`);
board: `nx net perf`, the default at 90 % or more of the widest window.

## Amendment 2026-12-29 (TASK-0111 P1: a session's sockets share a budget)

**§2 — what a session may hold.** A session's socket objects take at most 64 MiB. A socket asks for its
sizes as before; the stack grants them, or less. It refuses none for want of budget: a program with
hundreds of connections gets smaller buffers, not errors.

**The rule.** Every socket gets the smallest object (12/12) at any time; those of all places a session can
have, a listener's backlog in every interface included, are set aside (18 MiB). What an object has above
the smallest one comes out of the rest (46 MiB), and one socket takes at most an eighth of what is free
of it. Too large a wish is halved, the larger side first and at equal sizes the send side, until it fits.
64 sockets of the default size get the default size; of 64 that ask for 2^20 each way the first get that
and the last still tens of KiB. A closed socket counts until its object is gone, for every session of its
identity: closing a session frees nothing early.

**What was granted is in the object.** Word `SIZES` (stack-written, offset 72 of both socket headers):
`rx_log2 | tx_log2 << 8`. The client takes the sizes from there and from nowhere else, once, before it
builds its window: each in 12..=20, no other bit set, and the object they describe, rounded to pages,
exactly as long as the capability says (`cap_query`). Anything else is a protocol error and the socket is closed. No op and no
reply changes. The stats line counts the sockets that got less than they asked for (`smaller=`).

Proof: `test_reject_session_over_its_socket_budget`, `test_reject_header_sizes_outside_the_object`.

## Proof

The gates of TASK-0375 P1–P3 and TASK-0370 P1 (`build/agents/arch-net-package-2026-12-09.md`
§Gates): host reject tests, the window property test, the through-test's copy counters; QEMU
headless/SMP, `ci-os-dhcp`, `ci-os-quic`; the idle window's `KINIT: wake top`; the bulk bench before
(17 566 kbit/s) and after.
