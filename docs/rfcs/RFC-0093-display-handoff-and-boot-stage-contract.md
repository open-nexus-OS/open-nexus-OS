---
schema: 1
id: RFC-0093
title: "Display handoff and boot-stage contract — routing v2, readiness verbs, stage fence, ONE slot topology, handoff v2"
status: done
status_note: "Phase 1 seed 2026-09-09; execution TASK-0324 P2–P9, complete 2026-09-15"
owners: ["@runtime", "@gpu", "@ui"]
created: 2026-09-09
updated: 2026-09-09
subsystem: ui
tasks: [TASK-0324]
links:
  - label: Tasks
    target: "`tasks/TASK-0324-display-handoff-deterministic-by-construction.md` (execution + proof, P0–P9)"
  - label: ADR
    target: "`docs/adr/0062-boot-stage-fence-and-readiness-barriers.md` (the one synchronization decision this contract rests on)"
  - label: RFCs
    target: "`docs/rfcs/RFC-0069-init-declarative-service-manifest-slot-discipline-boot-stages.md` (the manifest spine; §4 \"boot stages\" is implemented here), `docs/rfcs/RFC-0066-production-grade-service-chain-declarative-routing-typed-ipc-inprocess-tests.md` (declarative routes), `docs/rfcs/RFC-0013-boot-gates-readiness-spawn-resource-v1.md` (init markers A1–A4), `docs/rfcs/RFC-0074-display-mode-authority-fwcfg.md` (display-mode SSOT), `docs/rfcs/RFC-0068-structured-event-observability-subject-grouped-journal-renderer.md` (UART folding)"
  - label: ADRs
    target: "`docs/adr/0041-never-black-boot-splash-atomic-desktop-reveal.md` (atomic desktop reveal — kept, mechanism replaced), `docs/adr/0050-display-mode-authority.md` (display-mode authority — the query chain is retired), `docs/adr/0057-service-restart-capability-re-resolve.md` (`STATUS_STALE`), `docs/adr/0052-per-hart-earliest-deadline-timer-and-affinity-respecting-steal.md` (kernel timeline fence)"
  - label: Docs
    target: "`docs/testing/os-markers.md` \"Display truth\", `docs/boot-init/nexus-init.md`, `docs/boot-init/boot.md`"
---

<!-- Copyright 2026 Open Nexus OS Contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->

# RFC-0093: Display handoff and boot-stage contract — routing v2, readiness verbs, stage fence, ONE slot topology, handoff v2

## Status at a Glance

- **Phase 0 (build truth + honest GL path + `visible` pixel lane)**: ✅ 2026-09-09 (TASK-0324 P0)
- **Phase 1 (this contract + ADR-0062)**: ✅ 2026-09-09 (TASK-0324 P1 — paper)
- **Phase 2 (`@ready` verb, honest `init: up`)**: ✅ 2026-09-09 (TASK-0324 P2 — `test-all` green over 8 lanes, 0 announce failures, `init: up` follows `<svc>: ready` everywhere)
- **Phase 3 (routing v2: nonce mandatory, parked replies, fail-closed)**: ✅ 2026-09-10 (TASK-0324 P3 — `test-all` green over 8 lanes; park scope amended below with implementation evidence)
- **Phase 4 (ONE slot topology crate; every bespoke init arm deleted)**: ✅ 2026-09-12 — the crate, the declared arm and every consumer: windowd (P4a), inputd (P4b), gpud + the fleet-wide MMIO slot (P4c), hidrawd (P4d), the app-child table (P4e), execd (P4e-2), the generic arm's fifteen services + the block plane (P4f-1a/1b), policyd + keystored (P4f-2), updated + bundlemgrd (P4f-3), netstackd + dsoftbusd + metricsd (P4f-4), the proof harness (P4f-5) and the closure (P4f-6). 191 → 0 positional slot declarations; `check-slot-ssot.sh` is an absolute gate that proves its own scanner; init has neither an order-based capability transfer nor a clone taken for one left; `just test-all` green in one run per package
- **Phase 5 (stage fence replaces every `yield_()` sync)**: ✅ 2026-09-12 — TASK-0324 P5-a (kernel floor: the fence signaller is checked by identity, `test_reject_*`), P5-b (stages declared, signalled from evidence, proven in the ladder), P5-c (services wait on the fence; init's yield barriers and the hand-ordered driver resume deleted); zero `FAIL stage wait`
- **Phase 6 (handoff v2: reveal handshake, seq acks, kernel display mode, readback off-scanout)**: ✅ 2026-09-14 — TASK-0324 P6-a (one display-mode source, no query protocol), P6-b/c (sequence-tracked present acks, reveal as a handshake; lease, stall recovery, deadline, pixel probe and both time caps deleted), P6-d (display truth through a probe render target, reveal gated time-free); `visible` handshake seq=2, pixel 40.09 %
- **Phase 7 (waits without clocks, §7)**: ✅ 2026-09-14 — TASK-0324 P7-a…P7-d: `check-wait-not-poll.sh` at zero (60 → 0 polls, 133 → 0 clock-bound forms), death wakes + EOF-on-waitset in the kernel, timer-notify pairs, `OP_ARM_VMO`, the login in the revealed frame; `just test-all` green over 10 lanes
- **Phase 8 (closure docs/gates, init without clocks)**: ✅ 2026-09-15 — TASK-0324 P8: init's exchanges waited, the responder on one waitset with a timer-notify pair, the kernel EOF latch set whenever no foreign sender remains, `check-wait-not-poll.sh` over `source/init`, LOC baseline ratcheted, RFC-0069/0013 + ADR-0041/0050 closed; `just test-all` green over 10 lanes
- **Amendment 2026-09-15 (TASK-0054C P2-b, §7 EOF latch):** the waitset EOF latch is consumed
  when a receiver OBSERVES an empty queue (or a new sender writes) — never by dequeuing a
  frame. P8's "cleared by every receive" left a waitset blind to a peer that wrote and then
  died: its last frame's receive took the latch with it, and only a blocking EOF-opted receive
  (the live scan) still saw the death. Every bounded wait in the fleet is now a kernel timer on
  a declared notify pair beside the endpoint (`nexus_ipc::timer`), and the latch outliving the
  frames is what lets that waitset learn of the death.
- **Phase 9 (8/8 boots)**: ✅ 2026-09-15 — TASK-0324 P9: 8/8 boots EXIT=0, pixel diff vs splash 31.76–32.74, boot total_ms 1274–1276 in the `just start` environment, each with the marker ladder and the pixel proof

Definition:

- "Complete" means the **contract** is defined and the **proof gates** are green (tests/markers). It does not mean "never changes again".

## Scope boundaries (anti-drift)

- **This RFC owns**: the routing frame v2 and its reply-parking semantics; the readiness verbs (`@ready`, `@stage`) on the init control channel; the boot-stage fence values and the fence-capability handout; the slot topology as ONE declarative source for init, services and app children; the windowd↔gpud handoff contract v2 (attach ack, reveal handshake, present sequence acks); the rule that the display mode has exactly one source; and the marker/proof contract for display truth.
- **This RFC does NOT own**: the compositor/present pipeline (scene graph, damage, layers, cursor compositing — RFC-0059/0067); the session/greeter design (only the poll mechanics go, TASK-0324 P7); build truth (delivered P0, documented in `docs/graphics-ui/display-chain.md`); supervision/restart semantics (RFC-0087, ADR-0057); the network family; QEMU/virglrenderer behaviour.

### Relationship to tasks (single execution truth)

- Tasks (`tasks/TASK-*.md`) define **stop conditions** and **proof commands**.
- TASK-0324 executes every phase, one package per phase, each package atomic per consumer (an init arm and its consumer change in the same package) and each package re-proving its blast radius (volume boot, OTA lanes incl. `bundle reused`, reliability, ingress/egress, folding).

## Context

`just start` showed a black window with every marker green (2026-09-09). Build truth and the
2D-on-GL scanout were fixed in P0. Underneath, the display chain is synchronized by luck:
positional slots hardcoded on both ends of every pair; nonce-less route queries whose answers
can be misread by the wrong waiter (windowd needed alias guards, packagefsd silently fell back
to a RAM seed, TASK-0321 P5); `init: up <svc>` printed for a process that was merely resumed;
`yield_()` and driver resume order used as barriers; a reveal decided by a 3-pixel probe under
time caps; present acks under a lease with a "STALL" recovery; the display mode asked from the
device at three places with retry loops. Every one of these is a race by construction on SMP,
and every one has a witness in the 2026-09 logs (`touchd` never ran to ready in proof boots;
1/16 silent stalls; 1/14 silent policy denies from a missing reply).

## Goals

- **Readiness is a message, not a print.** A service is ready when it says so on its control
  channel; init records it; `init: up` is emitted only then.
- **Routes are answered exactly once, to the right waiter, when the target exists.** Nonce is
  mandatory; a route to a not-yet-ready target is parked, never polled and never faked.
- **Stages are a kernel fence.** Platform < DisplayReady < SessionStart < ShellVisible, signalled
  by init from `ready[]`/`@stage`, awaited by children with a WAIT-only fence capability at a
  declared slot. No `yield_()` synchronization anywhere in init.
- **One slot topology.** `ServiceId`, `ServiceSpec` with server/reply/route/extra slots and stage
  live in ONE crate that init, every service and every app child compile against; no positional
  slot literal survives outside generated constants.
- **Handoff v2.** The attach ack carries the mode and content rect; the desktop is revealed by an
  explicit `OP_REVEAL` handshake; every present carries a sequence number that its ack echoes;
  the display mode has one source (`boot_display_mode()`); pixel proof is the display gate.

## Non-Goals

- Changing what the compositor draws or how (scene graph, damage, GPU layers).
- A generic "service mesh" or dynamic service discovery beyond `samgrd` (RFC-0066).
- 2D-device path changes (`virtio-gpu-device`): it stays the only path for non-GL devices,
  selected by `scanout_policy.rs` (P0) — not a dual structure.

## Constraints / invariants (hard requirements)

- **Determinism**: no timing caps decide correctness. A reveal, a route answer, a stage signal
  each happen on an explicit event or the boot fails loudly.
- **No fake success**: `init: up`, `stage: …`, `display: first scanout ok`, `gpud: desktop
  reveal` are emitted only when the named event was observed.
- **Bounded resources**: parked routes ≤ `PARK_MAX = 32`; ready table = `ServiceId::COUNT`
  bits; one fence per boot; control-channel replies are bounded-blocking with the queue depth
  as the only wait bound; present sequence window ≤ 64 outstanding.
- **Security floor**: identity from `sender_service_id`; the fence capability handed to children
  carries WAIT rights only (a child can never signal a stage); route answers are policy-checked
  fail-closed (policy unreachable ⇒ deny + `!route-deny (policy unavailable)`).
- **No dual structure**: each phase deletes the mechanism it replaces in the same package and
  adds a structure gate (`check-slot-ssot.sh`, `check-init-sync.sh`, grep gates in tests) so the
  old form cannot be built into again.
- **Stubs policy**: none. A headless boot reaches `@ready`/`@stage` through the same verbs.

## Proposed design

### 1. Routing v2 (normative wire; replaces the v1 optional-nonce extension)

Frames keep the `'R','T'` magic and `VERSION = 1`; the nonce becomes mandatory and rides in the
reply. Layout (all integers little-endian):

| Frame | Bytes |
|---|---|
| `ROUTE_GET` | `[R, T, 1, OP_ROUTE_GET=0x40, name_len:u8, name[name_len], nonce:u32]` — `name_len` 1..=48; frames without the nonce ⇒ `STATUS_MALFORMED` + `!route-malformed` |
| `ROUTE_RSP` | `[R, T, 1, OP_ROUTE_RSP=0x41, status:u8, send_slot:u32, recv_slot:u32, nonce:u32]` — nonce echoed; a reply whose nonce is not the waiter's is a protocol error at the waiter (`!route-nonce-mismatch`), never consumed |

Status codes are unchanged (`OK=0, NOT_FOUND=1, MALFORMED=2, DENIED=3, STALE=4`) with tightened
semantics:

- An ask whose target is momentarily **unresolvable** — the supervisor marked it stale and is
  restarting it (ADR-0057) — is **parked** in init (`route_park.rs`: bounded ring of
  `{chan, target, nonce}`, `PARK_MAX = 32`) and answered **exactly once** when the route is
  re-provisioned (`init: route resumed svc=… -> …`). A re-ask from the same requester replaces
  the parked entry (its nonce superseded the old one); a requester that exits loses its parked
  asks; overflow is loud (`init: FAIL route park overflow svc=… -> …`) and falls back to a
  `STATUS_STALE` answer rather than dropping the ask. The client never re-asks in a loop —
  that loop was the storm that filled init's control queue (TASK-0324 P2 finding).
- **Amendment 2026-09-09 (P3, implementation evidence).** The Phase-1 seed said an ask is
  parked until the target announces `@ready`. That is wrong by construction and is not
  implemented: readiness is a *service-side* fact, and making a synchronous route ask wait for
  it is cyclic — `bundlemgrd` asks for `metricsd`, and `metricsd` boots from the very system
  volume `bundlemgrd` serves; the same shape exists for every service that resolves a route
  lazily inside its serving loop. Routing therefore waits only on init's OWN bookkeeping
  (route provisioning), and ordering by readiness is the stage fence's job (§3, P5). Endpoints
  are queues: a client that resolves a route before the target serves does not lose messages,
  it fills a bounded queue — which is what the stage fence exists to order.
- `STALE` means "registered but dead" (ADR-0057) and is **terminal for that ask**: the client
  decides, it never re-asks in a loop. It reaches a client when init could not park (overflow),
  and when nothing brings the target back this boot — no restart policy, a crash loop
  (RFC-0087 `blocked`), a respawn that failed. An ask parked while the restart was still
  scheduled is answered the moment the supervisor gives up (`init: route given up svc=… -> …`).
- **Amendment 2026-12-25.** Until then init parked every ask for a dead service. On the board a
  driver crashed five times, init gave it up, and the harness waited on its ask for good.
  `RouteTable` tells the two states apart (`TargetStale`: comes back, `TargetGone`: given up).
- `DENIED` covers policy denial AND policy unavailability (`policyd_route_allowed` is
  fail-closed: unreachable ⇒ deny, witness `!route-deny (policy unavailable)`).
- Replies are sent bounded-blocking on the control channel; a reply that cannot be delivered
  within the queue drain bound is `init: FAIL route reply drop svc=…` (loud), never a silent loss.

Deleted with this phase (P3): `query_route` v1 (nonce-less ask + its 32-frame stale-reply
drain + `ROUTE_QUERY_TIMEOUT`), the client-side STALE re-ask loop, and windowd's
`SERVER_RECV_SLOT`/`ALIAS_REPORTED`/`note_server_recv_slot` alias guards (both the bind guard
and the drain guard). windowd's wired-slot fallback is positional-slot structure and belongs to
P4. Gates: `route_park` unit tests (incl. `test_reject_park_overflow_is_loud`) and
`scripts/check-init-sync.sh` — no `query_route` anywhere, no alias guards in windowd, and the
responder never builds a route reply outside `route_reply::send_route_rsp`.

### 2. Readiness verbs on the init control channel (normative)

The control channel already carries ASCII verbs (`@reply`, `@mint-pair`). Two one-way verbs are
added, same framing (verb text, no payload unless stated):

| Verb | Direction | Meaning |
|---|---|---|
| `@ready` | child → init | the sender's `entry()` reached its serving loop. `nexus_service_entry::ready(marker)` prints the service's `<svc>: ready` marker AND sends `@ready` (one call, one place; `check-init-sync.sh` rejects any other `": ready"` print). |
| `@stage <name>` | windowd → init | `display-ready` after the P6 reveal ack; `shell-visible` after the shell's first presented frame. Only windowd may send it (identity check); others ⇒ `!stage-deny`. |

init keeps `ready[ServiceId]` (`ready_table.rs`), sets it on `@ready` from the pid it spawned
for that id (`test_reject_ready_from_unknown_pid`, `test_reject_double_ready_without_exit`),
clears it on exit (supervision sweep), and emits `init: up <svc>` **only** from that handler
(RFC-0013 A1 becomes literally true: `init: up` = init observed `@ready`). Marker order in proof
manifests: `<svc>: ready` precedes `init: up <svc>`.

### 3. Boot-stage fence (normative; ADR-0062)

One kernel timeline fence per boot (`fence_create` / `fence_signal` / `fence_wait`, syscalls
41–43). Values are monotone:

| Stage | Value | init signals when |
|---|---|---|
| `Platform` | 1 | every CORE service (policyd, virtioblkd, bundlemgrd, statefsd, samgrd, …) is `ready[]` |
| `DisplayReady` | 2 | every display service in the boot graph is `ready[]` AND windowd sent `@stage display-ready` |
| `SessionStart` | 3 | `samgrd` registry populated AND the bootctld handshake completed |
| `ShellVisible` | 4 | windowd sent `@stage shell-visible` |

- `ServiceSpec.stage: Stage` names the stage a service belongs to; `nexus_service_entry::os::
  bootstrap` calls `fence_wait(STAGE_FENCE_SLOT, spec.stage.prerequisite(), 0)` before
  `entry()` (Platform services have no prerequisite). The fence capability is handed to every
  child at the declared extra slot `StageFence` with **WAIT rights only**; if the kernel's cap
  transfer cannot express that mask today, ADR-0062 scopes the kernel change and its proof
  (`KSELFTEST: fence transfer ok`).
- Recovery/safe graphs derive their barrier sets from `boot_graph::includes`; an empty set
  signals immediately (recovery reaches `DisplayReady` without a display).
- The existing `stage: display-ready` / `stage: session-start` markers move to the signal sites
  (strings unchanged); `stage: shell-visible` is added.
- Deleted (P5): every `yield_()` used as a barrier in init, the ordered `resume_drivers` list
  (order becomes irrelevant: dependencies are parked routes + the fence). Gate:
  `check-init-sync.sh` rejects `yield_()` in `source/init/nexus-init/src`;
  `test_reject_stage_order_monotonic`, `test_reject_stage_barrier_depends_on_excluded_service`,
  `test_reject_route_to_later_stage_without_park`.
- Liveness witness: a quiet-system timeout (every hart idle, nothing runnable, tasks blocked)
  prints a kernel snapshot (`KSELFTEST: liveness snapshot …`) — the open 1/16 stall evidence
  item of P0 gets a kernel witness before P5 may claim determinism.

### 4. ONE slot topology (normative)

Crate `source/libs/nexus-service-topology` (`no_std`, `forbid(unsafe_code)`): `ServiceId`,
`Route`, `ServiceSpec { id, exposes_server, reply_inbox, routes_to, announce, stage,
server_slots: SlotPair, reply_slots: Option<SlotPair>, extra_slots: &[NamedSlot] }`,
`REQUIRED_ROUTES`, `SERVICE_SPECS` for every service, `route_slots(from, to) -> SlotPair`,
`extra_slot(svc, NamedSlot) -> u32`. Named extra slots cover MMIO (48), IRQ notify, settings
watch (0x40/0x41), settings (0x20–0x22), the stage fence. `nexus-sdk-routes` (app children) keeps its API and its own child-slot space (a per-app
capability table, not the service one) but is JOINED to this crate by
`test_reject_sdk_routes_diverge_from_topology`: every `svc.*` row must name a declared
service. Slots migrate ONE CONSUMER PER PACKAGE; until a consumer is migrated its slots read
`SlotPair::UNDECLARED`, `test_reject_partial_slot_declaration` fails a half-declared service,
and `scripts/check-slot-ssot.sh` ratchets the remaining positional declarations down
(they may shrink, never grow). init provisions every declared slot through one generic arm
(`declared_slots.rs`, `cap_transfer_to_slot`); services and drivers compile against generated
constants. Deleted (P4a–P4f, atomic per consumer): every `new_with_slots(…)`, every
`*_SLOT: u32 = <literal>` outside generated files, every `"<svc>" =>` arm in `wiring.rs`,
`is_bespoke_wired`, the slot-order comments. Gate: `check-slot-ssot.sh` in `just check`;
`test_reject_slot_collision_per_service`, `test_reject_route_without_slots`,
`test_reject_service_missing_from_specs`, `test_reject_clone_leak`.

- **Amendment 2026-09-10 (P4a-P4e-2, implementation evidence).** "Every `"<svc>" =>` arm in
  `wiring.rs` is deleted" is too broad and is not what the migrations do. What a bespoke arm
  holds is two different things: WHICH slot a capability lands in (topology — deleted from the
  arm, declared once, pinned by `declared_slots.rs`) and WHICH capability is handed over at all
  — clone vs. move of a shared endpoint, an endpoint minted per service (execd's recv-wake
  probe), a route recorded for later name resolution. The second kind is per-service
  provisioning, not slot topology, and moving it into a generic table would only rebuild the
  same decisions behind an indirection. So the arms shrink to their provisioning decisions and
  move to their own modules (`bootstrap/execd_wiring.rs`), the slot decisions leave them
  entirely, and `is_bespoke_wired` stays as the gate that keeps the GENERIC arm off a service
  that provisions itself. The mechanical guarantee is the ratchet, not the arm count:
  `check-slot-ssot.sh` (191 → 134 positional declarations so far) plus
  `test_reject_partial_slot_declaration`.
- **Amendment 2026-09-11 (P4f-1b, implementation evidence).** The route model gains a third
  delivery kind, `PrivateInbox { inbox_send }`: replies return on an inbox that belongs to ONE route
  (request SEND at `slots.send`, the inbox's RECV at `slots.recv`, its SEND at `inbox_send`). It
  existed before it had a name — imed's settingsd and statefsd legs were hand-built that way so a
  slow statefs PUT can never swallow a settings reply — and modelling it as named slots instead
  would have hidden two provisioned edges from `REQUIRED_ROUTES` and the policy coverage test.
- **Amendment 2026-09-11 (P4f-1b).** A service that RUNS before init wires it allocates its own
  capabilities (VMOs, endpoints) at the lowest free slots, so a late pin can find its declared slot
  occupied. The kernel refuses that (`set_if_empty`) and the pin fails loudly — observed for
  virtioblkd, whose virtqueue VMOs sat in the reply-inbox slots it never used. Invariant: every
  capability init grants an early-running service is pinned before the service runs, or declared
  above the range its own allocations reach; the stage fence (§3) must make "resumed" imply "wired".
- **Amendment 2026-09-11 (P4f-6, closure — implementation evidence).** "Every `new_with_slots(…)`
  is deleted" overstates it: services still build clients from slot numbers — but only from
  declared constants. The rule the gate enforces is sharper, and absolute since P4f-6 (the
  ratchet baseline is gone, 191 → 0): outside `nexus-service-topology` (the slots init
  provisions) and `nexus-abi` (the slots the kernel installs itself — a task's bootstrap
  endpoint, init's endpoint factory — mirrored there like the syscall numbers) no source carries a
  capability slot as a literal: no `const`/`let` slot literal, no literal `new_with_slots`
  argument, no literal `cap_transfer_to_slot` pin; the scanner proves itself on fixtures on every
  run. The control channel stopped being a parameter: `route_with_nonce_budgeted` reads
  `CTRL_SLOTS`. `test_reject_service_missing_from_specs` and `test_reject_clone_leak` landed as
  promised; the latter encodes that a transfer DUPLICATES a capability — init had taken 19 clones
  it never needed. The closure scan also surfaced a route that existed only in its consumer:
  statefsd sent its audit trail to a literal slot 8 that nobody provisioned; the leg is declared now.
- **Amendment 2026-09-11 (P4f-5, implementation evidence).** A consumer that runs before wiring
  receives its STATIC capabilities before it first runs: the proof harness (wave 1) is provisioned
  right after the server-pair distribution, by the same function that serves the generic arm
  (`declared_routes.rs`). Dynamic grants stay dynamic and in-band — `@mint-pair`, and a restarted
  service re-resolved by name (ADR-0057): the slot number travels in the route answer, so it is not
  topology. Routing proofs check the SSOT: the harness compares init's routing answer with the
  declaration (`route_matches`, `test_reject_route_answer_diverging_from_declaration`); its
  `SELFTEST: ipc routing <svc> ok` markers used to follow a hardcoded slot table and proved only
  that a client object could be constructed.
- **Amendment 2026-09-11 (P4f-4, implementation evidence).** A route's delivery kind follows the
  TARGET's reply discipline, not the endpoints init happens to mint. netstackd answers every RPC on
  the caller's CAP_MOVE reply cap and nowhere else, so dsoftbusd's netstackd leg is `ReplyInbox`; the
  per-client netstackd "response endpoint" init minted for it never carried a byte and is deleted
  (the selftest's twin goes with P4f-5). The generic arm resolves a `ReplyInbox` target through the
  minted-pair table (`Endpoints::server_pair`) instead of a hand-kept `ServiceId` → capability match
  that silently skipped any target nobody had added. With the last unmigrated spec declared, the
  order-based pre-grant branch is deleted and `test_reject_partial_slot_declaration` no longer
  exempts unmigrated specs. Witness markers name routes, not slot numbers:
  `init: netstackd policy slots 7/8/9` became `init: netstackd route->policyd ok`.
- **Amendment 2026-09-10 (P4e-2).** A service's server pair is not necessarily handed out by
  its wiring arm: the task-#123 pre-grant pass (`distribute_server_pair_for`) runs first for
  every service with a pre-minted pair, and the arm's own branch is a fallback that normally
  never runs. The pin belongs where the capability is actually transferred, so that pass is
  declaration-driven too — and it never falls back to an order-based transfer when a declared
  pin fails: a failed pin leaves the service unwired with a witness (`init: FAIL declared
  slot …`), which is a dead route you can see, not a service listening on a slot nobody knows.

### 5. Handoff contract v2 — windowd ↔ gpud (normative wire)

`nexus-display-proto` control frames (`[op:u8, payload…]`, integers little-endian):

| Frame | Bytes |
|---|---|
| **framebuffer request** (v3, 2026-09-30) | `[OP_FRAMEBUFFER_REQUEST=14]` from windowd, once at start, before its compositor exists |
| **framebuffer grant** (v3) | `[status:u8, mode_w:u16, mode_h:u16, len:u32]` (9 bytes) on gpud's response endpoint + CAP_MOVE of a clone of gpud's framebuffer object; an OK grant with a zero or above-`LAYOUT_MAX` mode or `len` below the layout's resource does not decode (`test_reject_*` in `nexus_display_proto::grant`) |
| attach request | `[OP_SET_FRAMEBUFFER_VMO=3, handoff_id:u32]` — since v3 **no cap**: the framebuffer is the one gpud granted; an attach carrying a cap is refused (`STATUS_MALFORMED`, cap closed) |
| **attach ack v2** | `[status:u8, handoff_id:u32, seq:u32, mode_w:u16, mode_h:u16, content_x:u16, content_y:u16, content_w:u16, content_h:u16]` (21 bytes; `status` = `STATUS_OK/MALFORMED/DEVICE_ERROR`) |
| present | `[OP_PRESENT_DAMAGE=4, seq:u32, CommittedBuffer…]` — `seq` strictly increasing per windowd instance, window ≤ 64 outstanding |
| **present ack v2** | `[status:u8, seq:u32]` — echoes the presented `seq`; an unknown or already-acked `seq` at windowd is `windowd: FAIL present ack seq=<n> unexpected` (never forgotten, never "stalled"). Amended 2026-10-22 (RFC-0110): followed by `[at_ns:u64, period_ns:u32, cadence:u8]` — when the present reached the glass, the refresh period, the cadence the driver holds (18 bytes); a decoder of the head reads its first five bytes alike |
| **reveal** | `[OP_REVEAL=13]` from windowd when the desktop is complete (wallpaper + cursor upload + first present) AND the session's desktop surface — the greeter, or the shell of an active session — has presented its first frame (P7-d, TASK-0065B: the revealed frame contains the login; `present_acks::RevealGate`); gpud latches `reveal_requested` and answers `[STATUS_REVEALED=3, seq:u32]` after the first presented frame at or after that seq |

Rules:

- `OP_GET_DISPLAY_MODE = 11` and `decode_display_mode_reply` are **retired** (P6), and so is
  the kernel relay that replaced them (syscall 50, amended 2026-09-30 by RFC-0098 C7). The
  display mode has ONE authority, gpud: it reads the lane's request from its own tree slot,
  takes the device's capability, applies `resolve_display_mode` and names the result (`gpud:
  display mode WxH (request|device|maximum)`); a device whose capability disagrees with the
  request is `gpud: FAIL display mode <req> vs device <cap>`. windowd receives the mode with
  the framebuffer grant (`windowd: display mode from gpud (WxH)`); inputd asks windowd ONCE
  over its declared reply inbox (`OP_GET_DISPLAY_SPACE`, `input-live-protocol`; `inputd:
  display space from windowd (WxH)`) — no retry, no default `(1280, 800)` anywhere. A stack
  without gpud is named (`windowd: display none (…)`) and runs display-less at `LAYOUT_MAX`.
- The framebuffer is gpud's (v3): made FOR the scanout device — at the first grant, or at
  bring-up where the device needs one contiguous run (the board's display controller, amended
  2026-10-04 by TASK-0251 P2a step 2: the run is found most surely before the fleet takes
  memory) — kept for gpud's lifetime, granted to windowd by clone; windowd allocates no
  framebuffer.
- One request loop, one display (amended 2026-10-04): gpud's loop owns this wire for every
  display behind `backend::display::Display` — the virtio GPU (2D or virgl) and the board's
  display controller. A display that switches what it scans holds the splash until the first
  present after `OP_REVEAL` and acks `STATUS_REVEALED` only once its switch took
  (`splash_hold`: a switch that does not read back keeps the splash and acks no reveal). The
  virtio 2D scanout replaces the splash at the attach (its frames before the reveal are visible;
  the 2D path is the headless proof path, the GL scanout holds).
- Reveal is a handshake, not a heuristic: `REVEAL_FALLBACK_NS`, `REVEAL_HARD_CAP_NS`, the
  3-pixel `plane0_has_content` probe and the three `gpud: desktop reveal (…)` variants are
  deleted; one marker `gpud: desktop reveal (handshake seq=<n>)`. Never-black (ADR-0041) holds
  by construction: the splash stays until `STATUS_REVEALED`; a dead windowd is a supervision
  restart, not a black screen.
- `display: first scanout ok` is emitted on `STATUS_REVEALED` (a pixel-backed event), then
  `windowd: present visible ok`; `windowd: fb handoff to gpud ok` stays on the attach ack.
- Present acks are sequence-tracked; `PRESENT_ACK_LEASE_NS`, `LAST_ACK_NS`, `LEASE_REPORTED`,
  the STALL recovery and `FIRST_HANDOFF_DEADLINE_NS` are deleted; the attach stays blocking
  (gpud is ready by construction after §2/§3; a dead peer is a kernel error per ADR-0057).
- gpud's readback proof reads from a non-scanout probe render target (`gl_probe.rs`), never the
  scanout; the same primitive is the ONE readback authority later consumers (screen capture,
  TASK-0068) build on.

Gate: `test_reject_present_ack_without_seq`, `test_reject_attach_ack_without_mode`,
`test_reject_reveal_without_handshake`, `test_reject_unknown_ack_seq`,
`test_reject_grant_without_a_buildable_mode`, `test_reject_grant_smaller_than_the_layout`,
`test_reject_refused_or_malformed_display_space`; structure gate: no `OP_GET_DISPLAY_MODE`, no
`1280, 800` literal, no `DISPLAY_MODE_RETRY` in windowd/inputd; no `nsec()` in gpud's reveal
path; no VMO allocation in windowd (rule 7); the relay's names in `check-retired-names.sh`;
`scripts/qemu-test.sh` REQUIRES the chain (`gpud: display mode … (request)`, `gpud: framebuffer
granted`, `windowd: display mode from gpud`, `inputd: display space from windowd`) with the
lane's mode in every display lane.

### 6. Display truth as a gate (normative, delivered P0)

The `visible` lane (virgl + egl-headless + VNC) takes a splash snapshot at `gpud: scanout ok`
and a desktop snapshot after `systemui: first frame visible`; the desktop must be non-black AND
differ from the splash (`tools/pixel_proof_judge.py`); under `GPU_MODE=virgl` the booted gpud
must announce `gpud: features=os-lite,virgl` and `gpud: cpu fallback` is a contract violation.
The app-host mount line `APPHOST: mounted hash=` is required in the same block (TASK-0076B
closure). `just test-all` runs the lane.

### 7. Waits without clocks (normative, TASK-0324 P7)

- **A reply is waited for, never polled and never timed.** A request/reply exchange
  (`nexus_ipc::exchange`) moves a SEND clone of the caller's reply channel with the request and
  blocks on that channel's RECV with last-sender EOF opted in (RFC-0079). Exactly two things end
  the wait: the reply frame, or the peer's death — the kernel reaps a dying task's capabilities
  through the same last-peer scan a `cap_close` runs and wakes the receiver with `PeerClosed`.
  The channel's owner is never its own peer; a SEND cap in flight inside a queued message is a
  live peer. No client-side deadline exists in request/reply code; a live-but-silent peer is a
  supervision fact (ADR-0057), not a client timer. `scripts/check-wait-not-poll.sh` holds the
  clock-bound wait forms and the poll-against-clock functions at ZERO (P7-d; the ratchet files
  are gone).
- **Routes are declared, never asked for while serving.** A service's own server pair and every
  leg it uses are pinned before it is resumed (§4); a route ask (`route_with_nonce`) is one
  waited ask that init answers, parks or rejects — it is never made at start-up for the
  service's own route, inside a request handler, or from a library on its first use, because
  init may be blocked in a synchronous exchange with the asker at that moment. The asker need
  not be the one init calls: whoever that service sends to and waits for is on the same chain.
  On 2026-12-25 statefsd's first refused write asked for metricsd's route while init waited for
  statefsd to keep a restart count, and the boot stood. `wait_chain_tests.rs` (nexus-init) walks
  the declared routes from the services init calls and refuses a route ask in any of them.
- **Compositor time is display completion.** windowd waits on ONE waitset (RFC-0033) over its
  server endpoint, gpud's replies, the settings push channel, the session push channel and
  abilitymgr's replies. Every gpud reply is a display-ring completion and clocks the next
  frame; the in-flight depth is the throttle. No timer cap, no idle tick, no cadence.
- **Session state is pushed.** `OP_WATCH` (nexus-wire `sessiond`) moves a SEND cap of the
  subscriber's push channel; sessiond acknowledges on it, pushes a `GET_STATE`-shaped snapshot
  at once and one per transition, and drops a watcher whose push fails. windowd's channel is
  declared (`SESSION_WATCH_RECV/SEND`) and pre-minted by init.
- **Pacing is a timer-notify pair, never a recv timeout (P7-d).** A service that has a
  clock-bound fact of its own (an indicator's expiry, a persist floor, a splash frame, a
  minute boundary) declares a timer-notify endpoint (`NamedSlot::TimerNotifyRecv/Send`;
  app children get theirs from execd), binds a kernel ONE-SHOT timer to its SEND half and waits
  on the RECV half as a waitset member, armed at the exact deadline and disarmed when nothing
  is owed. Idle is zero wakes. gpud's `FrameClock` is the display's own refresh for the phases
  it presents itself (a synthetic vblank on a device without one).
- **Peer death reaches a waitset.** The kernel's last-peer scan latches `eof_pending` on the
  endpoint it decided EOF for; `waitset_wait` counts a latched member as ready, the waiter's
  EOF-opted receive reports `PeerClosed`. A send to the endpoint or a receive from it clears
  the latch — the live scan remains the decision.
- **Shared-memory handshakes answer.** bundlemgrd's VMO ops take the destination VMO from a
  preceding `OP_ARM_VMO` (kept per KERNEL sender identity, bounded) and answer
  `[status, len]` on the request's reply cap AFTER the header write; the consumer waits for
  the answer (init, execd — before it resumes the child — and packagefsd); nobody polls a
  header. The app-host reads its payload header once.
- **The reveal frame contains the login** (TASK-0065B): `OP_REVEAL` is sent when the desktop
  is complete AND the session's desktop surface presented its first frame (§5); the stage
  order of §3 is unchanged.
- **Every leg is pinned before the task runs**: init's cap-distribution pass precedes the core
  resume, so a service's first exchange at start-up (bootctld's record attach) finds its slots.
- **Amendment 2026-12-09 (TASK-0370 P0): one service loop, no yield.** A service runs
  `nexus_ipc::service_loop`: its request endpoint, its notify endpoints and its DEADLINE
  SOURCES (`DeadlineSource { kind: Protocol | Device | Design | Lifecycle, slack_ns, next, run }`)
  are declared; with the request endpoint alone the loop is the one-trap `serve_next`, otherwise
  one waitset (≤ 16 members) with ONE one-shot timer armed at the earliest `next + slack`, and a
  fire runs every source whose `next` has passed (in-process coalescing, never early). A
  transient receive error returns to the blocking wait; 64 in a row (an endpoint defect) or a
  disconnected request endpoint end the service with one line and `exit` — the supervisor
  decides, a client error never ends it. `IpcError::Timeout` is gone (its one producer, a dead
  route target, is `IpcError::Stale`); `nexus_ipc::budget` is `nexus_ipc::route` +
  `exchange::send_blocking`. Nothing calls `yield_`: a halt parks on a word nobody wakes
  (`nexus_abi::futex::park_forever`), a driver waits on its interrupt plus its watchdog (gpud
  binds its completion line before the first command and refuses to run without it), a long
  computation is preempted. `scripts/check-wait-not-poll.sh` rules 5–7 hold yields and
  self-bound timers at the ratchet `config/wait-not-poll-ratchet.txt` (selftest observers;
  netstackd, dsoftbusd and their callers until TASK-0375 / TASK-0370 P1).

### Phases / milestones (contract-level)

- **Phase 2** `@ready` + honest `init: up` (§2) — proof: `ci-os-smp1`, `ci-os-reset`, all `ota-*`, `visible`, ingress lanes; `check-init-sync.sh`.
- **Phase 3** routing v2 (§1) — proof: host `test_reject_*`, the same lanes; `init_caps N/N` tally; `!route-deny` watch.
- **Phase 4** topology crate (§4), six atomic sub-packages — proof per consumer: host tests + the consumer's lanes; `check-slot-ssot.sh`.
- **Phase 5** stage fence (§3) — proof: init host tests, `ci-os-smp1` (`stage:` order), `ci-os-reset`, `ci-os-ota-fallback`, `visible`, `display-gpu`; kernel selftest lane if the rights mask lands.
- **Phase 6** handoff v2 (§5) — proof: gpud/windowd/display-proto host tests, chain simulations byte-identical, `visible`, `display-gpu`, `ci-os-smp1`, input lanes.
- **Phase 7** waits without clocks (§7) — proof: nexus-ipc + kernel `ipc_eof` host tests, the router EOF-latch test, `present_acks` reveal-gate tests, nexus-wire `bundlemgrd` arm/done goldens, `armed_vmo` tests, `SELFTEST: exec child eof on exit ok`, `windowd: session watch subscribed`, `gpud: hold tick alive` (frame clock), `apphost: clock tick applied`, the pixel proof (greeter in the revealed frame), `check-wait-not-poll.sh` at zero, every lane.
- **Phases 8–9** closure docs/baselines/gates, 8/8 `just start`-env boots with pixel proof + `just test-all`.

## Security considerations

- **Threat model**: a child forging `@ready` for another service or signalling a stage (spoofed
  readiness); a stale/foreign route reply consumed by the wrong waiter (confused deputy —
  observed in TASK-0321 P5); policy unreachable at route time (privilege by outage); a
  compromised windowd claiming reveal.
- **Mitigations**: `@ready`/`@stage` bound to the spawned pid + `sender_service_id`; nonce
  mandatory and echoed; parked replies answered once; fail-closed policy check; the fence cap is
  WAIT-only; reveal is gpud's latch answered only after a real present.
- **Open risks**: the kernel rights mask for the fence cap (ADR-0062 scopes it); the liveness
  witness for silent stalls (§3) is a kernel selftest addition.

## Failure model (normative)

- Route to an unknown service ⇒ `NOT_FOUND`; to a dead service whose restart is scheduled ⇒
  parked (answered by the re-provisioned route; overflow ⇒ `STALE` + loud marker); to a dead
  service nothing brings back ⇒ `STALE` at once; policy deny/unavailable ⇒ `DENIED` + witness.
- Attach to a device whose mode disagrees with the boot mode ⇒ gpud `FAIL` + service exit
  (supervision restart; splash stays).
- Present ack with unknown seq ⇒ windowd `FAIL` marker (lane fails), never silent.
- No silent fallback exists in this contract; every deleted fallback is named in the phase that
  deletes it and guarded by a structure gate.

## Proof / validation strategy (required)

### Proof (Host)

```bash
cd /home/jenning/open-nexus-OS && cargo test -p nexus-init && cargo test -p nexus-service-topology && cargo test -p nexus-display-proto && cargo test -p gpud && cargo test -p windowd
```

### Proof (OS/QEMU)

```bash
cd /home/jenning/open-nexus-OS && just ci-os-smp1 && just ci-os-visible && just ci-os-reset && just ci-os-display-gpu-pci
```

### Deterministic markers (three-way SSOT: `scripts/qemu-test.sh`, `tools/nx/chains/markers.txt`, proof manifest)

- kept, re-sourced: `init: up <svc>` (after `<svc>: ready`), `stage: display-ready`, `stage: session-start`, `display: first scanout ok` (on `STATUS_REVEALED`), `gpud: probe sample ok` (P6-d: read through the probe RT, never the scanout), `SELFTEST: display nonblack ok`
- added: `stage: shell-visible`, `windowd: reveal requested`, `gpud: desktop reveal (handshake seq=<n>)`, `KSELFTEST: fence transfer ok` (if the kernel mask lands), `KSELFTEST: liveness snapshot …`
- removed: `gpud: desktop reveal (TIME CAP …)`, `gpud: desktop reveal (plane0 ready, cursor slow)`, `windowd: FAIL present-ack lease expired`, `windowd: STALL present stuck`, windowd/inputd display-mode query lines

## Alternatives considered

- Keep optional nonces and alias guards (rejected: the confused-deputy class stays; TASK-0321 P5 proved it bites silently).
- Time-capped reveal with a pixel probe (rejected: correctness by timer; black-or-not depends on host load).
- `init: up` from resume (rejected: RFC-0013 A1 already forbids reading it as ready; the honest version costs one verb).
- Per-service fences (rejected: one timeline fence with monotone values is sufficient and cheaper; ADR-0052 already provides it).
- Keep positional slots with a lint (rejected: two sources of truth; the crate makes the lint unnecessary).

## Open questions

- Fence-capability rights mask in the kernel cap transfer — decided in ADR-0062 when P5 measures whether `cap_transfer_to_slot` can restrict rights today (owner @kernel-team, TASK-0324 P5).

---

## Implementation Checklist

- [x] **Phase 0**: build truth + visible pixel lane — proof: `just ci-os-visible` (TASK-0324 P0, 2026-09-09)
- [x] **Phase 1**: this contract + ADR-0062 — proof: `just check`
- [x] **Phase 2**: `@ready` + honest `init: up` — `nexus_service_entry::ready`, `ready_table.rs`, responder arm, `check-init-sync.sh` in `just check`; proven 2026-09-09 by `just test-all` (8 lanes green)
- [x] **Phase 3**: routing v2 — nonce mandatory, `route_park.rs`, one reply path, fail-closed policy, `query_route` + alias guards deleted; proven 2026-09-10 by `just test-all` (8 lanes, park observed 3× per lane)
- [x] **Phase 4**: topology crate, bespoke arms deleted — proof: `check-slot-ssot.sh` (absolute since P4f-6) + per-consumer lanes
- [x] **Phase 5**: stage fence — init tests + `stage:` order in `ci-os-smp1`; proven 2026-09-12 (P5-c, `just test-all`)
- [x] **Phase 6**: handoff v2 — display lanes + chain simulations; proven 2026-09-14 (P6-d, `visible` handshake seq=2)
- [x] **Phase 7–9**: polls deleted (gate at zero, 2026-09-14), closure + init without clocks (2026-09-15), 8/8 boots EXIT=0, pixel diff vs splash 31.76–32.74, boot total_ms 1274–1276 (2026-09-15)
- [x] QEMU markers appear in `scripts/qemu-test.sh` and pass.
- [x] Security-relevant negative tests exist (`test_reject_*`).
