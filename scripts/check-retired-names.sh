#!/usr/bin/env bash
# Copyright 2026 Open Nexus OS Contributors
# SPDX-License-Identifier: Apache-2.0
#
# CONTEXT: retired names stay retired (TASK-0246 P4a, ADR-0067). A service that was
# renamed must not come back through a stale copy, a script, a policy row, a marker or a
# living document. The table lists each retired name — every spelling it was written in,
# matched exactly and inside longer identifiers (`VIRTIOBLKD_SLOT`) — with its successor and
# the decision that retired it. Exact spellings, not a case-insensitive match: the virtio
# device type `VirtioBlkDevice` contains the old name case-folded and is not the service.
# Every file of the tree is scanned — tracked or new; git-ignored output (build/, target/)
# is not the tree — except the dated records that must keep the old name to stay true
# (task ledgers, the changelog, ADRs, RFCs, board measurements) and this table. Every run
# first proves the scanner on a fixture tree (`--self-test` runs only that).
set -euo pipefail
cd "$(dirname "$0")/.."

# spellings (space-separated) ; successor ; the decision that retired it
RETIRED=(
  'virtioblkd Virtioblkd VirtioBlkd VIRTIOBLKD;blkd;ADR-0067, TASK-0246 P4a: one block owner on every platform'
  'boot_display_mode SYSCALL_BOOT_DISPLAY_MODE resolve_boot_display_mode;gpud (the framebuffer grant, OP_FRAMEBUFFER_REQUEST);RFC-0098 C7, TASK-0251 P1: the display mode is gpud'"'"'s'
  'MmioBus;nexus_driverkit::Mmio / MmioSet over nexus_abi::MmioWindow;TASK-0251 P2 (the MMIO seam): one register bus, no per-driver volatile copy'
  'cursor_take_ownership cursor_saveunder cursor_before_present cursor_after_present cursor_unpaint install_fallback_hw_cursor;the software cursor is windowd'"'"'s BlendCursor (gpud keeps the sprite, backend::cpu_frame);TASK-0251 P2a step 2: the save-under cursor gpud never armed is deleted'
  'present_committed;backend::display::Display::execute (the request loop validates, the display executes);TASK-0251 P2a step 2: one request loop over the virtio GPU and the display controller'
  'set_plane_address;nexus_gfx::backend::dc::flip (address + stride + latch);TASK-0251 P2a step 2: the reveal switch'
  'open_live_devices route_inputd_blocking IngressScratch PolledDeviceFrame HIDRAWD_IDLE_PARK_NS;hidrawd'"'"'s sources (source::HidSource: virtio_source, usb_source) on one waitset, one batch path (batch::Batch);TASK-0253B: one ingress loop over sources, no re-probe timer'
  'text_input_bytes text_input_len MAX_TEXT_INPUT_BYTES push_text_char pop_text_char set_text_input clear_text_input apply_visible_text_input filter_layout_variant_index LIVE_FILTER_VARIANTS;none — typed text reaches apps through imed only (RFC-0075), never the visible state;input-live-protocol v2 (2026-10-08, the keystroke privacy rule): inputd copied every typed character into the state windowd and its observers read'
  'GreeterConfig greeter_config parse_greeter_manifest validate_greeter DEFAULT_GREETER_TOML;the greeter app (userspace/apps/greeter) owns its look;TASK-0251 step 3b (2026-10-09, the 1080p size sweep): the windowd-era greeter appearance config (pixel values at 1280x800) had no reader'
  'composite_scrollable_glass BandGeometry band_region_slice;windowd composes a surface'"'"'s declared scroll layers (compositor/runtime/surface_layers_encode.rs);RFC-0109 / ADR-0076, TASK-0341: the three-slice band is gone, every .scroll is a scroll layer'
  'forward_body_scroll advance_app_scrolls has_scroll_momentum apply_scroll_rows push_scroll_pos MAX_SCROLL_IDS SCROLL_STEP_PX;app-host runs the one scroll physics (probe/scroll.rs), windowd routes the wheel only;ADR-0076, TASK-0341: windowd runs no scroll physics'
  'negotiated_band render_band band_statics_intersect_viewport MAX_BAND_ROWS;app-host scroll layers and their virtual bands (probe/scroll.rs, probe/band.rs);RFC-0109, TASK-0341: no band negotiation, no plain-path re-raster per scroll step'
  'encode_surface_layers decode_surface_layers SURFACE_LAYERS_MAX_LEN handle_surface_layers;OP_SURFACE_TREE (the regions ride the surface'"'"'s structure);RFC-0109, TASK-0341: OP_SURFACE_LAYERS (15) retired'
  'HoverWash paint_row_hover paint_row_scrolled;the wash layer the compositor draws (OP_SURFACE_MOTION);RFC-0109, TASK-0341: a hover re-rasters nothing'
  'vblank_ack;nexus_gfx::backend::dc::irq_clear (a blank wake clears every source it saw raised);TASK-0342 (board cycle 59): clearing the vsync alone left raised sources holding the line up — an interrupt storm'
  'INT_MASK_ONL2 INT_MASK_ALL INT_MASK_STOCK INT_RAW_CLEAR_ALL vblank_enable vblank_disable;INT_ENABLE_ONL2 / INT_STS_ONL2, flip_irq_arm / flip_irq_disarm (an enable word and a write-1-to-clear status, as the vendor header names them);TASK-0342 (board cycles 59–60): the enable word read as a mask and the clears written to the read-only raw word held the line up'
  'flip_in_blank in_blank;flip_latched (the controller takes the latch at its next frame boundary);TASK-0342: a flip that waited for a wake inside the blank waited behind the GPU'
  'small-object-free-list;none — the size-class and large-block lists are every service'"'"'s (nexus-service-entry);TASK-0333 6b-3: no service heap is a bump that never frees'
  'SYSCALL_EXEC_V2 sys_exec_v2 exec_v2_phase_a exec_phase_a ExecArgsTyped ExecV2ArgsTyped OP_GET_BUNDLE_ELF encode_get_bundle_elf decode_get_bundle_elf handle_get_bundle_elf load_segment;exec_vmo / vmo_seal / sealed_image (nexus-abi), OP_GET_BUNDLE_IMAGE (nexus-wire), exec::load_image (the kernel'"'"'s one loader);ADR-0080, TASK-0333 6c-1b: a process runs from a sealed image — syscalls 13 and 17 (pointer + length, a copy per process) are retired'
  'RUSTFLAGS_OS os_rustflags;.cargo/config.toml [target.riscv64imac-unknown-none-elf] rustflags (lint recipes append through --config);TASK-0333 6c-0: an OS-target RUSTFLAGS replaced the configured flags — the shipped image never had +zbb'
  'EMBED_INIT_ELF embed_init load_init_elf SERVICE_IMAGE_TABLE generate_service_table seal_service_image EXECD_APPHOST_ELF EXECD_RECVWAKE_ELF apphost_payload recvwake_payload NEXUS_DIRECT_KERNEL neuron-boot.bin prepare_kernel_bin;the boot image container — nx image payload packs the flat kernel and the bootfs, nxboot places the bootfs, the kernel adopts it (core/bootfs.rs), init reads the table (bootstrap/bootfs.rs);ADR-0081, TASK-0333 6c-2: no program embeds another, and there is no boot without the loader'
  'MAX_CPUS ALL_CPUS_MASK PLIC_SCTX;the machine the device tree names — topology::hart_count / runs / plic_context, nexus_sched::CpuSet (BITS is the one ceiling);RFC-0118, TASK-0330 P1: no array, mask or context table in the kernel is sized by a constant hart count'
  'endpoint_census in_flight_census in_flight_send_cap_count endpoint_send_cap_count capmove_expected_ep;the object'"'"'s header counts the capabilities held to it (cap/held.rs: HeldCounts, Held);RFC-0102, TASK-0330 P5: no path walks every table to learn who holds a capability, and a capability in flight is the one the sender held'
  'KERNEL_LOCK KernelGuard SpinIrqLock phased_syscall bkl_budget_report bkl_budget_reset;none — every kernel lock is a sync::ranked::RankedLock of an RFC-0102 class, a syscall enters through core/trap/ipc_entry.rs serve; nexus_abi::sched::lock_budget_report / lock_budget_reset;RFC-0102 "The end", ADR-0104, TASK-0330 P10: the kernel lock is deleted'
  'MAX_WORKERS PINCHED_WORKERS selftest_pinned pin_worker WORKER_STACKS;nexus_workpool::init() / workers() — a worker per CPU the process may run on (workers_for), placed by the kernel, stacks from one lazy mapping;TASK-0365 P2: no program names a CPU or a count of them'
  'spawn_thread spawn_last_error SpawnFailReason SpawnArgsTyped SYSCALL_AS_SELF SYSCALL_SPAWN_LAST_ERROR sys_as_self STACK_CANARY canaries_intact;nexus_abi::thread::spawn(entry, arg, stack_bytes) / thread::exit — thread_spawn (75) on a stack the kernel makes with a guard page below, thread_exit (76); a refused start answers its errno;RFC-0124 §4, TASK-0364 P4: a thread is started in the caller'"'"'s process by the kernel — syscalls 7, 29 and 49 (a space named by raw handle, a caller-made stack, a canary word) are retired'
  'nexus_sync::SpinLock SpinLockGuard SpinLock::new;nexus_sync::Mutex (Condvar, Once) — an uncontended lock is one atomic operation, a contended one sleeps on its word and names its holder;TASK-0366 P1, RFC-0124 §3: a userspace lock never spins — a preempted holder stalled every hart that wanted the lock, and a word that names the holder lets it run with its waiter'"'"'s time right'
  'selftest_probe_done_fence selftest_probe_job_selfsignal AbiFence AbiSpawn;nexus_workpool on two words — workers sleep on the job word, the caller on the done word (nexus_sync::word); PoolError::Spawn is the one start failure;TASK-0366 P3, RFC-0124 §3: the pool holds no kernel object — its two fences, their capability slots and the probes that checked them are gone (fences stay the cross-process sync object)'
)
# Dated records describe the tree as it was, so they keep the names it had.
HISTORY=(tasks/ CHANGELOG.md docs/adr/ docs/rfcs/ docs/board/measurements/ scripts/check-retired-names.sh)

# scan <repo>: one line per hit, `path:line:text  (retired: old -> new; why)`.
scan() {
  local repo="$1" entry spellings successor why hits sp
  local excludes=() patterns
  for h in "${HISTORY[@]}"; do excludes+=(":(exclude)$h"); done
  for entry in "${RETIRED[@]}"; do
    IFS=';' read -r spellings successor why <<< "$entry"
    patterns=()
    for sp in $spellings; do patterns+=(-e "$sp"); done
    hits="$(git -C "$repo" grep --untracked -n -I -F "${patterns[@]}" -- . "${excludes[@]}" || true)"
    [[ -z "$hits" ]] && continue
    while IFS= read -r hit; do
      echo "$hit  (retired: ${spellings%% *} -> $successor; $why)"
    done <<< "$hits"
  done
}

self_test() {
  local dir hits
  dir="$(mktemp -d)"
  git -C "$dir" init -q
  mkdir -p "$dir/source/services/blkd/src" "$dir/policies" "$dir/docs/architecture" \
    "$dir/docs/adr" "$dir/tasks" "$dir/build"
  echo 'use VirtioBlkd as _;' > "$dir/source/services/blkd/src/main.rs"     # hit (CamelCase)
  echo 'pub const VIRTIOBLKD_WATCHDOG: u32 = 1;' > "$dir/source/services/blkd/src/slots.rs"  # hit
  echo 'let dev = VirtioBlkDevice::new(slot);' > "$dir/source/services/blkd/src/dev.rs"     # the device type
  echo 'virtioblkd = ["device.mmio.blk"]' > "$dir/policies/base.toml"       # hit
  echo 'blkd = ["device.mmio.blk"]' > "$dir/policies/ok.toml"               # successor
  echo 'The owner is `virtioblkd`.' > "$dir/docs/architecture/storage.md"   # hit (living doc)
  echo 'ADR-0044 made virtioblkd the owner.' > "$dir/docs/adr/0044.md"      # history
  echo 'P4a renames virtioblkd.' > "$dir/tasks/TASK-0246.md"                # history
  echo '- virtioblkd became blkd' > "$dir/CHANGELOG.md"                     # history
  echo 'build/' > "$dir/.gitignore"
  echo 'virtioblkd: gpt ok' > "$dir/build/uart.log"                         # ignored output
  git -C "$dir" add source policies docs tasks CHANGELOG.md .gitignore
  echo 'virtioblkd' > "$dir/new-untracked.sh"                               # hit (not yet added)
  hits="$(scan "$dir" | wc -l)"
  rm -rf "$dir"
  if [[ "$hits" -ne 5 ]]; then
    echo "[FAIL] retired-names scanner self-test: expected 5 hits on fixtures, got $hits" >&2
    exit 2
  fi
  echo "[ok]   retired-names scanner self-test (5 hits: every spelling, inside identifiers, tracked or new; the device type, history and ignored output skipped)"
}

self_test
[[ "${1:-}" == "--self-test" ]] && exit 0

found="$(scan .)"
if [[ -n "$found" ]]; then
  echo "$found" >&2
  echo "[FAIL] $(wc -l <<< "$found") line(s) name a retired name outside the dated records" >&2
  exit 1
fi
echo "[PASS] retired names: ${#RETIRED[@]} retired name(s), none in the living tree (history kept in ${HISTORY[*]:0:5})"
