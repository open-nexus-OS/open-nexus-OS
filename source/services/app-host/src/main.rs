// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: app-host — the DSL app runtime process (TASK-0080D). Spawned by
//! execd (not a boot service), it validates + mounts a compiled `.nxir`
//! program with the SAME interpreter windowd's demo mount uses, lays the
//! scene out, renders it into its OWN surface VMO and presents through
//! windowd's client-surface wire (ADR-0042: `SURFACE_CREATE` moves the VMO
//! capability, presents are strictly sequenced). R2a: payload embedded at
//! build time (bundle GET_PAYLOAD replaces the byte source, not this code);
//! scene fills only — text lands with the shared text/painter promotion
//! (RFC-0067 P5). Falls back to the R1 solid-fill probe if the mount fails
//! (fail-closed, visibly).
//! OWNERS: @ui @runtime
//! STATUS: Experimental (TASK-0080D R1)
//! API_STABILITY: Unstable
//! TEST_COVERAGE: wire codecs host-tested in nexus-display-proto; the probe
//! itself is proven via QEMU markers (`APPHOST: …`).
//! ADR: docs/adr/0042-cross-process-surface-transport.md

// RFC-0080: installing the shared-atlas base is one raw mapped-VMO pointer →
// `unsafe`. `deny` (not `forbid`) so ONLY `map_atlas_base` may opt in with a
// documented safety contract; everything else stays unsafe-free.
#![deny(unsafe_code)]
#![cfg_attr(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), no_std, no_main)]

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
extern crate alloc;

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
nexus_service_entry::declare_entry!(os_entry);

#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
fn os_entry() -> Result<(), &'static str> {
    // Verdict folding (RFC-0068): routine bring-up markers fold in interactive boots.
    nexus_abi::service_verdict_arm();
    probe::run()
}

#[cfg(nexus_env = "host")]
fn main() {
    println!("app-host: host mode - the probe runs on the OS (QEMU markers)");
}

// The DSL `EffectHost` over execd-provisioned fixed slots (TASK-0080C #16).
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod effect_clipboard;
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod effect_files;
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod effect_host;
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod effect_parse;
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod effect_screencap;
// `svc.shortcuts.list` — the shortcut registry's rows for the settings page (RFC-0113 §7).
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod effect_shortcuts;
// The embedded nexus-query demo store (split out of effect_host — ratchet).
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod effect_ime;
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod effect_query;
mod effect_updates;
// RFC-0086 shell window state: the sid↔app-id join + `svc.shell.activate`.
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod effect_windows;
// The `svc.files` listing filter (RFC-0084 Phase 6). Compiled for the OS build
// — where `effect_host` calls it — and for host TEST builds, where its unit
// tests exercise it. A plain host build compiles it nowhere, so it is never
// dead code: the CLAUDE.md rule for a one-cfg item, instead of a blanket
// `allow(dead_code)`.
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod file_filter;
// The many-files rules (RFC-0133): the batch bound, the free name of a clash, the trash's origin
// record — pure and host-tested; `file_batch_run` loops over vfsd with them (its order of
// requests host-tested under replay), `effect_file_batch` wires that loop to the files slot.
// The `file_filter` shape.
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod effect_file_batch;
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod file_batch;
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod file_batch_run;
// A scroll layer's band: what it draws next, how its ring forgets, what a present names
// (RFC-0109). Same one-cfg shape as `file_filter`: the drawing is in `probe/band.rs`.
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod band_math;
// The ground a scroll band starts from (TASK-0351 P14): one flat opaque box under the
// viewport, else transparent. Same one-cfg shape: the raster is in `probe/band.rs`.
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod band_ground;
// app-host's part of one frame's timeline (RFC-0108 §hops, TASK-0373). Same one-cfg shape: the
// stamps are taken and the lines printed in `probe/hop_trace.rs`.
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod hop_record;
// A `.transition` node as a motion layer the compositor moves (TASK-0354 P2): its subtree, its
// extent, where its enter starts. Same one-cfg shape: the raster is in `probe/motion_layers.rs`.
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod motion_math;
// The kit's sweep loops on a time grid (TASK-0354 P11): where a pip or a shimmer band is at a
// given time. Same one-cfg shape: `probe/anim.rs` writes the position on the frame pulse.
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod loop_math;
// Where the paint-time hover wash goes. Same one-cfg shape as `file_filter`:
// `probe/` is RISC-V-only, so a pure decision that belongs to it lives here
// instead, where host tests can actually reach it.
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod hover_wash;
// The region a box declares (RFC-0116): its material byte and level, a `.lift(dock)` container's
// plain dock region. Same one-cfg shape: `probe/layers.rs` writes the list.
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod region_kind;
// A control's hover and press layers (RFC-0116): the theme's colours on the wash patches and
// their fades. Same one-cfg shape: the pointer and the pulse drive it from `probe/`.
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod interaction_layer;
// What a press does to a control (its dip, its curves, its layers). Same one-cfg shape.
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod layout_diff;
// Where the store's bands and motion layers live: stable places (TASK-0354 P9).
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod modal_edge;
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod press_kind;
// How often a gesture's line is written: a rate, never a total. Same one-cfg shape.
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod line_rate;
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod store_alloc;
// A motion layer's exit: its fate, its revival, its drop (TASK-0354 P9).
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod motion_exit;
// A motion layer's store as a cache of its subtree's rest image: keep, rows or whole; parked
// stores (package B 1a). Same one-cfg shape.
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod motion_reuse;
// Where a clear base holds pixels (RFC-0121): the ink the structure declares. Same one-cfg
// shape: `probe/base_ink.rs` computes it after a relayout.
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod ink;
// Where a painted row's time goes (TASK-0367 P0): one staged pass's sums and its line. Same
// one-cfg shape: `probe/paint/split.rs` runs the pass.
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod raster_split;
// The pixel format the compositor reads (RFC-0109: straight alpha) — every row the painter
// blends premultiplied is divided out once before it leaves. Same one-cfg shape: the rows are
// written in `probe/paint.rs`.
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod straight_alpha;
// TASK-0367 P1: a paint pass planned once — the row painter reads only the plan, so any band of
// a pass's rows paints from it on any thread. Same one-cfg shape: band parity is host-tested.
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod pass_plan;
// The surface's buffer, the pure part (RFC-0114): a slot's rows, the copy-forward, the clean
// spans. Same one-cfg shape as `band_math`: the mapping is in `probe/surface_mem.rs`.
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod slot_math;
// What the app answers to a size windowd asks for (ADR-0119): the pure part.
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod resize_answer;
// The paged track's pure decisions (drag, rubber band, turn, glide, wheel — TASK-0354 P12) —
// same one-cfg shape as `hover_wash`: `probe/scroll/paged.rs` runs them per frame, the decisions
// live here where host tests reach them.
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod pager_math;
// `.motion`'s FLIP arithmetic (TASK-0354 P10): `probe/anim/bound.rs` keeps the rest table.
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod bound_math;
// How often a proof line may fire (once per process for anything typing can trigger) — the
// keystroke privacy rule. Same one-cfg shape: host tests reach the counters.
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod proof_line;
// What a picture shown from a file still owes and what is no longer wanted (RFC-0123 §4) — the
// same one-cfg shape: `probe/pictures.rs` does the I/O, the order of asks is tested on the host.
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod picture_flow;
#[cfg(test)]
mod picture_flow_tests;
// A DSL effect's service call sent without waiting (TASK-0367 P5) — the same one-cfg shape: the
// probe sends and receives, the order of calls is tested on the host.
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod effect_args;
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod effect_replay;
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod svc_call;
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod svc_calls;
#[cfg(test)]
mod svc_calls_chain_tests;
#[cfg(test)]
mod svc_calls_tests;
// `svc.vault.*` and `svc.session.login` (RFC-0138) — the same one-cfg shape: the calls are chains
// of legs in the table above, the codes, lines and `VaultEvent` deadlines are tested on the host.
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod effect_session;
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod effect_vault;
// The network interface as an app's `NetEvent::Changed` record (ADR-0111) — the same one-cfg
// shape: `probe/net.rs` holds the session, the record is tested on the host.
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod net_record;
// The machine's radio as an app's `WlanEvent::RadioChanged` (RFC-0136) — the same one-cfg shape:
// `probe/net/wlan.rs` sends and receives, the order and the records are tested on the host.
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod effect_wlan;
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod wlan_feed;
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod wlan_record;
// A month as the calendar shows it (`CalendarEvent::Month`) — the same one-cfg shape:
// `probe/calendar.rs` dispatches it, the grid is tested on the host.
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod cal_month;
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod time_client;
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod ui_wait;

// The theme-token sets and their pick (`tokens_for`) — the same one-cfg shape: the probe
// renders with them, every palette accent is tested on the host.
#[cfg(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"))]
mod probe;
#[cfg(any(all(nexus_env = "os", target_arch = "riscv64", target_os = "none"), test))]
mod theme_sets;
