# Copyright 2024 Open Nexus OS Contributors
# SPDX-License-Identifier: Apache-2.0

set shell := ["/usr/bin/env", "bash", "-c"]

toolchain := "nightly-2026-11-07"
cargo_target_dir := env_var_or_default("NEXUS_CARGO_TARGET_DIR", justfile_directory() / "target")

# Common flags (suppress unexpected_cfgs and set nexus_env)
host_rustflags := "--check-cfg=cfg(nexus_env,values(\"host\",\"os\")) --cfg nexus_env=\"host\""
# The OS image has two targets (ADR-0099): every userspace program is built for `os_target`
# (hard float), the kernel and the first-stage loader for `kernel_target` (integer only).
# Their flags live in ONE place: `.cargo/config.toml` `[target.<triple>] rustflags`. An
# OS-target cargo call never sets RUSTFLAGS (it would replace that list, not extend it); a
# lint recipe APPENDS through `--config` (cargo joins the arrays).
os_target     := "riscv64gc-unknown-none-elf"
kernel_target := "riscv64imac-unknown-none-elf"
os_cargo     := "env -u RUSTFLAGS -u CARGO_ENCODED_RUSTFLAGS cargo +" + toolchain
lint_deny_flags := "[\"-D\",\"warnings\"" + (if env_var_or_default("NEXUS_ALLOW_WARN","") == "1" { ",\"--cap-lints=warn\"" } else { "" }) + "]"
os_lint_warn := "--config 'target." + os_target + ".rustflags=[\"-W\",\"unexpected_cfgs\",\"-W\",\"dead_code\"]'"
os_lint_deny := "--config 'target." + os_target + ".rustflags=" + lint_deny_flags + "'"
kernel_lint_deny := "--config 'target." + kernel_target + ".rustflags=" + lint_deny_flags + "'"

export CARGO_TARGET_DIR := cargo_target_dir

# rustup installs its proxies into ~/.cargo/bin and wires that into the shell
# PROFILE — which the shell you are in right now has not read if rustup was
# installed after it started. Without this, every recipe dies with a bare
# "cargo: command not found" on a freshly provisioned box until the user opens
# a new terminal, which reads as a broken repo rather than a stale PATH. Mirrors
# the same export in the Makefile.
export PATH := env_var("HOME") / ".cargo/bin:" + env_var("PATH")

default: help

# -----------------------------------------------------------------------------
# Reference board (TASK-0327, Block 0 of the hardware fast track). Thin
# wrappers: the behaviour and the exit codes live in scripts/board-*.sh so the
# proof lane (TASK-0327B) and a human use the same code. docs/board/bpi-f3.md.
# -----------------------------------------------------------------------------
board-devices *args:
    @scripts/board-devices.sh {{args}}

board-inputs:
    @scripts/fetch-board-inputs.sh

board-serial *args:
    @scripts/board-serial.sh {{args}}

board-flash *args:
    @scripts/board-flash.sh {{args}}

# TASK-0260 P2: the board's disk (the eMMC's user area + boot0) and its flash plan from the last OS
# build (`just build-os-workspace`); then `just board-flash --plan build/board/bpi-f3/flash`.
board-image *args:
    @scripts/board-image.sh {{args}}

# RFC-0107 (TASK-0327B): the board's boot trace, read without a serial adapter — the trace
# partition pulled from the eMMC by the stock system (adb); the latest boot becomes
# build/logs/board--<ts>/uart.log.
board-log:
    @scripts/board-log.sh

board-ack MARKER:
    @scripts/board-ack.sh {{MARKER}}

# TASK-0327B P4 (H0c): the board proof lane — flash, operator-prompted boot, the trace pulled
# and judged (ladder, FAIL gate, manifest); `--log=<uart.log>` judges a capture without a board.
# `*args=''`: CI's distro `just` (1.21) rejects a bare variadic after a defaulted parameter.
board-test PROFILE='board-headless' *args='':
    @scripts/board-test.sh --profile={{PROFILE}} {{args}}

# TASK-0331 P1: the desk-side bus node of the real-link proof (`nx lab peer`), state under
# build/lab/bus. Order: `just lab-peer pin` (the board running), `just lab-peer init --cidr <desk
# range>`, build the image with `env $(just lab-peer env) …`, `just lab-peer run` while the board
# boots; `scripts/board-test.sh` section 3e judges both sides. Ids are written, never printed
# (only `env` prints the lab's own id, for the build).
lab-peer *args:
    @env -u RUSTFLAGS -u CARGO_ENCODED_RUSTFLAGS cargo build -q -p nx
    @target/debug/nx lab peer {{args}}

# The board lane inside test-all: only with NEXUS_BOARD=1 (a desk with the board), never silent.
board-lane:
    #!/usr/bin/env bash
    set -euo pipefail
    if [ "${NEXUS_BOARD:-0}" = "1" ]; then
      scripts/board-test.sh --profile="${NEXUS_BOARD_PROFILE:-board-headless}"
    else
      echo "[skip] board lane: set NEXUS_BOARD=1 at a desk with the board (just board-test PROFILE=board-headless)"
    fi

# -----------------------------------------------------------------------------
# DSL toolchain (TASK-0075): builds the nx-dsl backend and runs it directly,
# or through the `nx dsl` shim (NX_DSL_BACKEND delegation).
#   just dsl lint ui/pages/Home.nx      just dsl build -o target/dsl app.nx
# -----------------------------------------------------------------------------
dsl *ARGS:
    @cargo build -q -p nx-dsl
    @target/debug/nx-dsl {{ARGS}}

# The same via the `nx` CLI shim (proves the delegation contract).
nx-dsl-shim ACTION *ARGS:
    @cargo build -q -p nx-dsl -p nx
    @NX_DSL_BACKEND=target/debug/nx-dsl target/debug/nx dsl {{ACTION}} -- {{ARGS}}

# -----------------------------------------------------------------------------
# Help & Task Catalog
# -----------------------------------------------------------------------------
help:
    @echo "Open Nexus OS - common tasks:\n"
    @echo "[Developers: Host]"
    @echo "  just test-host           # run host test suite (exclude kernel)"
    @echo "  just test-e2e            # run host E2E tests (nexus-e2e + remote_e2e + logd-e2e + vfs-e2e + e2e_policy)"
    @echo "  just fmt-check           # check formatting (the pinned toolchain)"
    @echo "  just lint                # clippy (host cfg, exclude kernel)"
    @echo "  just miri-strict         # miri (no FS/network) for samgr,bundlemgr"
    @echo "  just miri-fs             # miri with FS isolation disabled"
    @echo
    @echo "[Reference board (TASK-0327; docs/board/bpi-f3.md)]"
    @echo "  just board-devices       # is the board connected, and in which mode (stock / download)? + serial adapter"
    @echo "  just board-inputs        # fetch + verify the pinned vendor boot pieces (~250 MB once)"
    @echo "  just board-serial [PORT] # debug UART console, logged to build/logs/board--<ts>/uart.log"
    @echo "  just board-image                # the board's disk (eMMC user area + boot0) + flash plan from the last OS build"
    @echo "  just board-flash --stage-only   # boot ROM → SPL → U-Boot in RAM, print the board's variables, write nothing"
    @echo "  just board-flash --plan DIR     # write a flash plan to the eMMC (raw regions, sizes checked first; asks)"
    @echo "  just board-flash --verify DIR   # read every region back from the stock system (adb) and compare"
    @echo "  just board-log           # the eMMC boot trace (no serial adapter): latest boot → build/logs/board--<ts>/uart.log"
    @echo "  just board-ack MARKER=x  # a human check becomes a 'board-visual: x' marker in the board log"
    @echo
    @echo "[Kernel Developers]"
    @echo "  just build-kernel        # cross-compile kernel (riscv)"
    @echo "  just build-nexus-log-os  # cross-compile nexus-log (userspace sink)"
    @echo "  just build-init-lite-os  # cross-compile init-lite userspace payload"
    @echo "  just test-os             # run kernel selftests in QEMU (default profile=headless)"
    @echo "  just ci-os-headless       # headless CI (no display, full service chain)"
    @echo "  just ci-os-display-gpu    # GPU pipeline verification via UART markers"
    @echo "  just test-os smp         # SMP-gated QEMU smoke (2 harts; REQUIRE_SMP declared by the manifest)"
    @echo "  just ci-os-smp1          # deterministic 1-hart boot gate (profile smp1: -smp 1 + icount; the test-all boot proof)"
    @echo "  just ci-os-sdhci         # the SDHCI lane: boot + every store over QEMU's sdhci-pci + emmc, no virtio disk"
    @echo "  just ci-os-usb           # the USB lane: QEMU's xHCI, a hub, a boot keyboard + mouse — xhcid enumerates them"
    @echo "  just ci-os-usb-visible   # the desktop driven over USB alone: injected input via xhcid + hidrawd's USB source"
    @echo "  just ci-os-statefs-damage # two damaged blocks of the state store: found, healed, nothing lost"
    @echo "  just ci-os-lowmem        # real memory pressure: the kernel's own critical level squeezes, swaps out and kills a frozen app"
    @echo "  just ci-os-many-windows  # twelve windows from the launcher in one frame, then the compositor's restart: all twelve back"
    @echo "  just ci-os-many-apps     # forty launches from the launcher: the apps' number is bounded by memory, not a table (ADR-0093)"
    @echo "  just ci-os-smp           # SMP=2 real-parallelism lane (MTTCG, bounded retry; CI coverage)"
    @echo "  just ci-os-smp8          # eight harts with the lock rank check: every kernel path races without a kernel lock (RFC-0102)"
    @echo "  just test-mmio           # run QEMU until MMIO phase is complete"
    @echo "  just ci-os-dhcp           # QEMU smoke with DHCP requested (deterministic fallback allowed)"
    @echo "  just ci-os-dhcp-strict    # QEMU smoke with strict DHCP gate (requires net: dhcp bound)"
    @echo "  just ci-os-net-kill       # the network driver killed under traffic: it comes back, the running transfer finishes"
    @echo "  just ci-os-wlan-sim       # a simulated WiFi: joined from Settings, the drivers killed, joined again at the next boot"
    @echo "  just ci-os-os2vm          # 2-VM DSoftBus QEMU harness via PROFILE=os2vm"
    @echo "  just test-dsoftbus-2vm-pcap # 2-VM DSoftBus harness + PCAP capture (legacy; keep for diagnostics)"
    @echo "  just test-dsoftbus-mux    # TASK-0020: requirement-named mux host suites"
    @echo "  just test-dsoftbus-quic   # TASK-0021: host QUIC transport + selection suites"
    @echo "  just test-dsoftbus-host   # full userspace/dsoftbus host regression"
    @echo "  just ci-network           # PROFILE-driven aggregate (replaces legacy test-network)"
    @echo "  just qemu                # boot kernel in QEMU (manual)"
    @echo "  just start               # build + launch interactive OS with full breadcrumbs"
    @echo "  just test-init           # run host init test (nexus-init spawns daemons)"
    @echo "  INIT_LITE_LOG_TOPICS=svc-meta just qemu  # opt-in init-lite log topics"
    @echo "  tools/uart-filter.py --strip-escape uart.log | less  # decode legacy escape logs"
    @echo
    @echo "[Project Maintainers]"
    @echo "  just lint                # run clippy checks"
    @echo "  just fmt-check           # verify rustfmt formatting"
    @echo "  just arch-check          # userspace/kernel layering guard"
    @echo "  just brief               # active milestone, this week's sprint, open work (RFC-0115)"
    @echo "  just ledger-gate         # planning documents are canonical and follow the rules"
    @echo "  just arch-gate           # selftest-client structural gate (ADR-0027)"
    @echo "  just deny-check          # cargo-deny license/advisory check"
    @echo "  just test-all            # host tests + miri + arch-check + kernel selftests"
    @echo "  just logs-gc             # prune build/logs/ to newest 5 runs per profile (just logs-gc 10 keeps more)"
    @echo
    @echo "[Diagnostics (match rust-analyzer / editor)]"
    @echo "  just diag-host           # cargo check (host cfg) with check-cfg + warnings"
    @echo "  just diag-os             # cargo check (os cfg, riscv target) with check-cfg + warnings"
    @echo "  just diag-kernel         # cargo check neuron (riscv target) with warnings"
    @echo "  just dep-gate            # RFC-0009: check OS graph for forbidden crates"
    @echo "  just os2vm               # TASK-0005: opt-in 2-VM QEMU harness (cross-VM DSoftBus)"
    @echo "  just os2vm-pcap          # same as os2vm but captures PCAPs for Wireshark"
    @echo
    @echo "[Build Cache]"
    @echo "  CARGO_TARGET_DIR defaults to <repo>/target for just recipes"
    @echo "  NEXUS_CARGO_TARGET_DIR=/path/to/target just test-all  # override target dir"

# -----------------------------------------------------------------------------
# BUILD INPUTS — the SSOT for everything a checkout needs but does not carry
# in-tree. Every recipe that compiles the workspace depends on `inputs`.
#
# WHY this exists as a declared dependency and not as a README step: a gate
# whose inputs are implicit measures the MACHINE, not the code. Both CI breaks
# of 2026-08-05 were exactly that — a box that had provisioned an input months
# ago stayed green while a fresh checkout (every CI runner) failed, and no
# amount of local test coverage could have reproduced it. Declare inputs, and
# the failure mode cannot recur.
# -----------------------------------------------------------------------------

# The input list itself lives in scripts/fetch-inputs.sh, NOT here: `make
# initial-setup` must fetch the same inputs without depending on `just` (the
# make spur stays self-contained, see the note above `run:` in the Makefile).
# Two lists would be two truths, and the drift would only show on a fresh
# checkout — exactly the failure mode this section exists to prevent.
#
# Deliberately NOT `--recursive`: tools/qemu-src is a 1.9 GB vendored QEMU tree
# that no build or test tool references (it is excluded from the cargo
# workspace, and every script takes qemu-system-riscv64 from PATH — CI installs
# it from apt). Recursing into it also pulled its nested roms/edk2 + OpenSSL,
# whose vendored pyca-cryptography sources reddened structure-gate on files no
# developer box ever had.
submodules:
    @scripts/fetch-inputs.sh --submodules

# Pinned Noto Sans CJK OTFs: ~50 MB, gitignored, fetched at a pinned commit +
# SHA-256 (scripts/fetch-fonts.sh, contract in font-library.md). No-op once
# they verify. `nexus-text-baked`'s build script bakes its atlases from these
# and hard-fails when they are absent.
fonts:
    @scripts/fetch-inputs.sh --fonts

# Everything above, in one dependency edge for other recipes to declare.
inputs:
    @scripts/fetch-inputs.sh

# Build the bootable NEURON binary crate
build-kernel:
    {{os_cargo}} build -p neuron-boot --target {{kernel_target}} --release

# Cross-compile the shared logging shim with the OS sink
build-nexus-log-os:
    @{{os_cargo}} build -p nexus-log --features sink-userspace --target {{os_target}} --release

# Cross-compile the os-lite init payload
build-init-lite-os:
    @{{os_cargo}} build -p init-lite --target {{os_target}} --release

# Build only the kernel library with its own panic handler (no binary)
build-kernel-lib:
    {{os_cargo}} build -p neuron --lib --features panic_handler --target {{kernel_target}}


qemu *args:
    # ensure the binary is built before launching
    just build-kernel
    RUN_TIMEOUT=${RUN_TIMEOUT:-90s} RUN_UNTIL_MARKER="${RUN_UNTIL_MARKER:-1}" scripts/qemu-launcher.sh {{args}}
    @echo "[hint] Default stop mode is RUN_UNTIL_MARKER=1 (init+grace). Set RUN_TIMEOUT=0 for endless interactive run or QEMU_TRACE=1 for tracing."

start *args:
    # self-contained interactive path: build first, then keep the same guest
    # alive with the richer breadcrumb ladder. Default to the host build path so
    # interactive starts do not rebuild the dev container or compile cargo-udeps.
    #
    # UART verdict grid (see docs/adr/0040 §8): an interactive boot folds each subsystem/service's
    # markers into one `[ts] OK <group> N/N <ms>` line (compact; failures + slow groups stand out).
    # To see one group's FULL raw markers while the rest stay folded — the focus-while-debugging
    # lever — set NEXUS_LOG_EXPAND to a comma list of group names, e.g.:
    #     NEXUS_LOG_EXPAND=netstackd just start   # netstackd raw, everything else folded
    #     NEXUS_LOG_EXPAND=gpud just start        # gpud raw, netstackd folded
    # Nothing is hidden — folding is just the default view; expand recalls the raw stream per group.
    # (Proof boots `just test-os` never fold, so verify-uart sees every raw marker.)
    GPU_MODE=${GPU_MODE:-virgl} make MODE=${NEXUS_START_BUILD_MODE:-host} build
    NEXUS_SKIP_BUILD=1 NEXUS_DISPLAY_BOOTSTRAP=1 GPU_MODE=${GPU_MODE:-virgl} QEMU_SESSION_MODE=interactive QEMU_MARKER_LEVEL=full NEXUS_SELFTEST_MODE=interactive-full QEMU_PROOF_POINTER_SOURCE=${QEMU_PROOF_POINTER_SOURCE:-tablet} QEMU_DISPLAY_BACKEND=${QEMU_DISPLAY_BACKEND:-gtk} QEMU_GPU_XRES=${QEMU_GPU_XRES:-1280} QEMU_GPU_YRES=${QEMU_GPU_YRES:-800} RUN_UNTIL_MARKER=0 RUN_TIMEOUT=${RUN_TIMEOUT:-0} scripts/qemu-launcher.sh {{args}}
    @echo "[hint] just start = GPU_MODE=virgl in a visible gtk,gl=on window (a VNC readback cannot share a GL window context — use `just start-vnc` + tools/visual-postflight.py to judge the DISPLAY from the host). GPU_MODE=mmio just start = plain virtio-gpu-device 2D path. A black window with green markers is a display-truth bug: check `gpud: features=` first (TASK-0324)."

# Interactive REAL GPU compositor (virgl) over an egl-headless + VNC pipe. This is
# the off-screen counterpart to `just start` (which now defaults to a visible
# virgl gtk,gl=on window): same GL-scanout compositor, served over VNC instead of
# a local window — handy for remote viewing or capture. VNC forwards mouse/keyboard
# to the guest. Needs a VNC viewer (none ships by default):
#   pacman -S tigervnc   → vncviewer localhost:5979
#   or krdc              → krdc vnc://localhost:5979
start-vnc *args:
    GPU_MODE=virgl make MODE=${NEXUS_START_BUILD_MODE:-host} build
    @echo "[VNC] real GPU compositor up — connect now:  vncviewer localhost:5979   (or  krdc vnc://localhost:5979)"
    NEXUS_SKIP_BUILD=1 NEXUS_DISPLAY_BOOTSTRAP=1 GPU_MODE=virgl QEMU_SESSION_MODE=interactive QEMU_MARKER_LEVEL=full NEXUS_SELFTEST_MODE=interactive-full QEMU_PROOF_POINTER_SOURCE=${QEMU_PROOF_POINTER_SOURCE:-tablet} QEMU_DISPLAY_BACKEND=egl-headless QEMU_VNC_DISPLAY=79 QEMU_GPU_XRES=${QEMU_GPU_XRES:-1280} QEMU_GPU_YRES=${QEMU_GPU_YRES:-800} RUN_UNTIL_MARKER=0 RUN_TIMEOUT=${RUN_TIMEOUT:-0} scripts/qemu-launcher.sh {{args}}

# TASK-0055D: launch the interactive OS under a dev display/profile PRESET.
# `source/services/systemui/manifests/presets/<name>/preset.toml` is the SSOT
# (registered profile + shell, w×h@hz, orientation, emulated input);
# `nx ui preset env` validates + resolves it into the env `just start`
# already honours — QEMU_GPU_XRES/YRES (→ fw_cfg display-mode, RFC-0074) and
# QEMU_PROOF_POINTER_SOURCE (→ input injector). `just preset-list` shows the
# catalog; an unknown/invalid preset stops BEFORE any build/launch.
#   just start-preset tablet-portrait      # 600×800 touch, tablet shell
#   just start-preset laptop               # 1280×800 mouse+kbd, desktop shell
start-preset preset *args:
    cargo +{{toolchain}} build -p nx
    mkdir -p build && target/debug/nx ui preset env {{preset}} > build/preset.env
    set -a && . build/preset.env && set +a && just start {{args}}

preset-list:
    cargo +{{toolchain}} build -p nx
    @target/debug/nx ui preset list

# TASK-0023B P4-06: `test-os` now accepts an optional PROFILE arg that
# `scripts/qemu-test.sh` forwards to the manifest CLI (`nexus-proof-manifest
# list-env --profile=…`). Default `headless` runs without display.
# Use `just test-os full` for display (requires GTK), `just test-os headless` for CI.
# The profile owns the lane's topology (harts, icount, REQUIRE_* gates) — do
# NOT hand it `SMP=`/`QEMU_NO_ICOUNT=` env; a contradicting value is a hard
# error, and a matching one is a second copy that can drift.
# Migration target: invoke `just test-os <headless|smp1|smp|dhcp|os2vm>`
# (positional arg; just 1.47 parses `PROFILE=foo` after the recipe name as
# another recipe name, not a parameter override) everywhere.
test-os profile='headless': inputs
    #!/usr/bin/env bash
    set -euo pipefail
    # TASK-0331 P0 (runner truth): a profile runs under the runner it declares (harness.toml).
    env -u RUSTFLAGS -u CARGO_ENCODED_RUSTFLAGS cargo build -q -p nexus-proof-manifest --bin nexus-proof-manifest
    runner=$(target/debug/nexus-proof-manifest runner --profile={{profile}})
    case "$runner" in
      scripts/qemu-test.sh)
        scripts/qemu-test.sh --profile={{profile}}
        echo "[hint] Kernel triage: illegal-instruction dumps sepc/scause/stval+bytes; enable trap_symbols for name+offset; post-SATP marker validates return path."
        ;;
      tools/os2vm.sh)
        RUN_OS2VM=1 RUN_TIMEOUT=${RUN_TIMEOUT:-300s} tools/os2vm.sh
        latest=$(ls -dt build/logs/os2vm--* 2>/dev/null | head -1)
        [[ -n "$latest" ]] || { echo "[error] no build/logs/os2vm--* run dir found" >&2; exit 1; }
        bash scripts/check-chain-markers.sh --log "$latest/uart-A.txt" --groups os2vm --node A
        bash scripts/check-chain-markers.sh --log "$latest/uart-B.txt" --groups os2vm --node B
        ;;
      *)
        echo "[error] profile {{profile}} declares runner '$runner', which test-os does not know" >&2
        exit 1
        ;;
    esac

# Deterministic SMP ladder retired in TASK-0023B P4-10:
# `test-smp`/`test-os-dhcp`/`test-os-dhcp-strict` were soft-deprecated in
# P4-06 and have been deleted. The canonical recipes are now PROFILE-driven:
#   - SMP gate         : `just ci-os-smp`         (SMP=2 strict + SMP=1 parity)
#   - DHCP soft        : `just ci-os-dhcp`        (PROFILE=dhcp)
#   - DHCP strict      : `just ci-os-dhcp-strict` (PROFILE=dhcp-strict)
#   - 2-VM DSoftBus    : `just ci-os-os2vm`       (PROFILE=os2vm)
#   - Aggregate matrix : `just ci-network`        (replaces legacy test-network)
# All `REQUIRE_*` env knobs are sourced from `proof-manifest.toml` via
# `nexus-proof-manifest list-env --profile=<name>`; arch-gate Rule 6 prevents
# any new `REQUIRE_*` literal from leaking back into a `test-*` recipe.

# Run only until device-MMIO proofs are complete (faster local iteration).
test-mmio:
    RUN_PHASE=mmio RUN_UNTIL_MARKER=1 RUN_TIMEOUT=${RUN_TIMEOUT:-190s} just test-os

test-init:
    scripts/host-init-test.sh

# -----------------------------------------------------------------------------
# TASK-0023B P4-06 — CI matrix: profile-driven QEMU smoke recipes.
#
# These are the canonical `ci-*` entry points; all CI plumbing should call
# `just ci-<flavor>` rather than the soft-deprecated `test-os-dhcp` /
# `test-dsoftbus-2vm` / `test-network` family. Each recipe forwards a
# manifest profile to `qemu-test.sh`, which sources its env via
# `nexus-proof-manifest list-env --profile=<flavor>` (single source of truth).
# -----------------------------------------------------------------------------
ci-os-full:
    just test-os full

ci-os-headless:
    just contract-image-budgets
    just test-os headless

# CI contract: per-service IMAGE BUDGETS (spawn-time VMO-arena allocation).
# Silent-death prevention — see scripts/check-image-budgets.sh.
contract-image-budgets:
    @scripts/check-image-budgets.sh


ci-os-display-gpu-pci:
    GPU_MODE=pci just test-os display-gpu

# The `visible-bootstrap` profile / `test-os-visible-pci` recipe were removed
# 2026-07 (repo hygiene): headless GPU coverage lives in `ci-os-display-gpu-pci`,
# interactive visible boots in `just start`. See docs/testing/os-markers.md.

# Deterministic single-hart boot gate (the hard `test-all` boot proof): the
# `smp1` profile DECLARES `-smp 1` + icount, which removes the MTTCG/host
# scheduling variance — the proof ladder is reproducible (two back-to-back
# runs on 2026-07-25 produced an identical marker set; only diagnostic counter
# values move). It proves the SMP-capable kernel boots and drives the full
# selftest ladder + chain-marker contract on one hart.
# Topology is NOT passed as env here: until 2026-07-25 this recipe passed
# `SMP=1` to the `smp` profile, which declares `SMP=2 QEMU_NO_ICOUNT=1` and
# silently won — so the "deterministic gate" actually ran the 2-hart MTTCG
# lane and inherited its flaky `runtime timer budget ok`. Profile env
# conflicts are now a hard error (scripts/qemu-test.sh:pm_apply_profile_env).
ci-os-smp1:
    RUN_UNTIL_MARKER=1 RUN_TIMEOUT=${RUN_TIMEOUT:-200s} just test-os smp1
# TASK-0246 P5: the SDHCI lane — QEMU's SD host (`sdhci-pci`, 8-bit) with an eMMC holding the
# system image and no virtio disk (`[profile.sdhci]`): the loader reads the boot disk by PIO,
# the block owner serves it by ADMA2, every store mounts over it. One hart + icount.
ci-os-sdhci:
    RUN_UNTIL_MARKER=1 RUN_TIMEOUT=${RUN_TIMEOUT:-240s} just test-os sdhci
# TASK-0328 U1 (RFC-0099): the USB lane — QEMU's xHCI (`qemu-xhci`) with a full-speed hub and a
# boot keyboard and mouse behind it (`[profile.usb]`): xhcid brings the controller up, enumerates
# through the hub and runs both HID boot interfaces, driven by its interrupt alone. One hart +
# icount.
ci-os-usb:
    RUN_UNTIL_MARKER=1 RUN_TIMEOUT=${RUN_TIMEOUT:-240s} just test-os usb
# TASK-0253B (RFC-0099 §5): the desktop driven over USB alone — the visible lane without a virtio
# input device (`[profile.usb-visible]`): the injector's QMP input reaches QEMU's USB keyboard and
# mouse, xhcid pushes their boot reports to hidrawd's USB source, and the input chain runs to the
# launcher click (`SELFTEST: ui v2 input ok`).
# TASK-0074: the lane also logs in and drives the shell's modal (pill → power → ESC) on the
# one-hart TCG guest; the extra choreography needs the longer budget. TASK-0066 tiles a window,
# TASK-0067B types into the shell's search, copies, pastes and presses the copied card — the
# last run reached its final marker at ~605 s of 660 s before the copy steps were added.
# TASK-0068 adds the capture phase (Print → drag → shutter, ~60 s): a green run ends at ~640 s,
# and one 2026-10-09 run spent a minute at half host speed — 900 s keeps the old margin.
# TASK-0333 6d-2 adds the lifecycle phase after tiling (Super+Ctrl+M, a 5 s grace until the freeze,
# Super+Ctrl+M again, ~10 s). Run THIS recipe for the lane: a plain `just test-os usb-visible` is
# cut by the profile's shorter default budget two seconds after the app goes hidden.
ci-os-usb-visible:
    RUN_UNTIL_MARKER=1 RUN_TIMEOUT=${RUN_TIMEOUT:-900s} just test-os usb-visible
# TASK-0333 6f-3 (RFC-0100 §5): REAL memory pressure (`[profile.lowmem]`) — the usb-visible
# desktop and input chain, then the kernel's own `critical` level in place of the drill: the
# injector launches settings and hides it, the harness takes memory once the app is frozen, memd
# squeezes, swaps out and kills it (`reason=oom`) and journals the kill; the injector launches
# settings again and the app restores its state. No modal, tiling, clipboard or capture phase.
# Run THIS recipe for the lane: the profile's default budget is the headless one (a green run's
# QEMU part takes ~160 s, the lowmem phase ~90 s of it — 480 s keeps a 3x margin).
# Real memory pressure: the kernel's own critical level squeezes, swaps out and kills a frozen app.
ci-os-lowmem:
    RUN_UNTIL_MARKER=1 RUN_TIMEOUT=${RUN_TIMEOUT:-480s} just test-os lowmem
# TASK-0348 (RFC-0114 §7): the compositor's tables grow with the windows (`[profile.many-windows]`)
# — the usb-visible desktop and input chain on a 1 GiB guest, then the launcher's settings button
# pressed twelve times (each press a new instance) until one frame draws all twelve windows from
# their own buffers (`windowd: windows drawn (n=12)`). Before RFC-0114 the fifth was refused.
# A launch takes ~15 s on the one-hart TCG guest (measured on usb-visible): ~4 min of
# choreography after the ~70 s to the desktop; 720 s keeps a 2x margin.
ci-os-many-windows:
    RUN_UNTIL_MARKER=1 RUN_TIMEOUT=${RUN_TIMEOUT:-960s} just test-os many-windows
# TASK-0352 (ADR-0093): the apps' number is bounded by memory alone (`[profile.many-apps]`) — the
# same desktop, the settings button pressed forty times (~15 s a launch on TCG: ~10 min after the
# ~70 s to the desktop). P0 measures today's ceiling (`abilitymgr: launch refused (app=settings`,
# the 32-instance table); P1 flips the profile's wait to forty launches and no refusal.
ci-os-many-apps:
    RUN_UNTIL_MARKER=1 RUN_TIMEOUT=${RUN_TIMEOUT:-1500s} just test-os many-apps
# TASK-0324 P0: display truth — the real GL compositor (virgl, egl-headless +
# VNC) with a HOST-side pixel proof: the desktop snapshot must be non-black and
# must differ from the boot splash. Markers alone shipped a black screen.
ci-os-visible:
    RUN_UNTIL_MARKER=1 RUN_TIMEOUT=${RUN_TIMEOUT:-240s} just test-os visible

# M-L: the visible lane at the layout maximum (1920x1080) — the board's mode on QEMU's virgl display.
ci-os-visible-fhd:
    RUN_UNTIL_MARKER=1 RUN_TIMEOUT=${RUN_TIMEOUT:-240s} just test-os visible-fhd

# TASK-0251 P2a step 3: the board's picture on QEMU — the 2D scanout (the CPU executor the board's
# display controller shows) at 1920x1080, captured over VNC and judged like the GL lanes.
ci-os-visible-2d:
    RUN_UNTIL_MARKER=1 RUN_TIMEOUT=${RUN_TIMEOUT:-240s} just test-os visible-2d

# RFC-0139 (TASK-0134): a damaged block of the state store. The first boot seeds the store; then
# the first superblock copy and one snapshot block are overwritten in the image; the second boot
# must find both, prove that nothing is missing, heal, and still hold what the first one wrote.
# Two damaged blocks of the state store: found, healed, nothing lost.
ci-os-statefs-damage:
    env -u RUSTFLAGS -u CARGO_ENCODED_RUSTFLAGS cargo +{{toolchain}} build -q -p nx
    RUN_UNTIL_MARKER=1 just test-os
    target/debug/nx image damage --image build/nexus.img --part state --statefs sb0 --statefs snapshot
    RUN_UNTIL_MARKER=1 just test-os statefs-damage

# TASK-0050: real system-reset lane — the guest SBI-reboots mid-run and the
# harness proves BOTH boots in one uart stream (profile owns the topology;
# timeout widening lives in qemu-test.sh's reset arm).
ci-os-reset:
    just test-os reset

# TASK-0179 CROWN LANE: the first update that actually changes what the
# machine boots. Boot 1 stages the real `os-B.nxs` into the inactive slot
# and schedules the switch; the SBI reset hands the decision to nxboot,
# which picks the new slot from the projected BSB and prints a DIFFERENT
# build id; boot 2 proves the machine runs it and the quorum commits it.
# Both boots land in ONE uart stream (profile owns the topology; the
# widened timeout lives in qemu-test.sh's ota-flip arm).
ci-os-ota:
    just test-os ota-flip

# TASK-0321 P3 (RFC-0089 §12): the bundle-set crown proof — two boots, one
# uart: boot 1 stages os-B + the system volume + metricsd@1.0.1 as ONE set
# into the inactive slot pair and switches; boot 2 runs slot b, bundlemgrd
# verifies system-b, init spawns metricsd@1.0.1 FROM the flipped volume.
ci-os-ota-bundle:
    just test-os ota-bundle

# TASK-0035 P1: NXSJ stage journal — power cut mid-stage, boot 2 resumes.
ci-os-ota-bundle-resume:
    just test-os ota-bundle-resume

# TASK-0035 P3: bundle-delta (kind 4) reconstructed from the active volume.
ci-os-ota-bundle-delta:
    just test-os ota-bundle-delta

# TASK-0289-B loader backstops: boot-time tamper + downgrade rejects
# (armed disk, single boot each) and the tries-exhaustion fallback (FOUR
# boots, bricked trials power-cycled via QMP) — the boot trust floor
# proven with userspace dead.
ci-os-ota-backstops:
    just test-os ota-tamper
    just test-os ota-downgrade
    just test-os ota-fallback

# TASK-0330 P7: a kernel that faults says where, and the words survive the reset — two boots
# in one uart on two harts. The kernel is built with the proof fixture (the profile passes
# `selftest_kernel_fault`); the next OS build without it rebuilds the ordinary kernel and
# repacks the boot payload — run one before `just board-image` (a kernel with the fixture
# says so at boot: `KSELFTEST: kernel fault fixture armed`).
ci-os-kfault:
    just test-os kfault

# TASK-0330 P2 (RFC-0102): the lock-order stress lane — eight harts, the kernel built with the
# rank check (the profile passes `lock_rank_check`). The next OS build without it rebuilds the
# ordinary kernel — run one before `just board-image`.
ci-os-smp8:
    RUN_UNTIL_MARKER=1 RUN_TIMEOUT=${RUN_TIMEOUT:-600s} just test-os smp8

# SMP=2 REAL-PARALLELISM lane (MTTCG, icount impossible — it forces
# single-threaded round-robin vCPUs and would kill the cpu1/per-hart/IPI
# proofs). MTTCG + host-scheduling variance make several of its timing proofs
# (lock and timer budgets, service selftests) inherently non-deterministic, so this
# lane is BOUNDED-RETRY and is NOT the hard test-all gate (that is the
# deterministic ci-os-smp1). A real regression is deterministic and fails every
# attempt; a scheduling flake passes on retry. Interleaved-UART marker
# corruption is separately fixed by the line-atomic kernel log (nexus-log
# record_lock). Run in CI for parallelism coverage. RETRY count via SMP_RETRIES.
# Topology (SMP=2, icount off) is declared by `[profile.smp]`, not here — a
# second copy in this recipe could only drift out of sync with it.
ci-os-smp:
    #!/usr/bin/env bash
    set -uo pipefail
    tries="${SMP_RETRIES:-3}"
    for attempt in $(seq 1 "$tries"); do
        echo "==> ci-os-smp (SMP=2 MTTCG) attempt $attempt/$tries"
        if RUN_UNTIL_MARKER=1 RUN_TIMEOUT="${RUN_TIMEOUT:-300s}" just test-os smp; then
            echo "[ok] ci-os-smp passed on attempt $attempt/$tries"
            exit 0
        fi
        echo "[warn] ci-os-smp attempt $attempt/$tries failed (MTTCG non-determinism) — retrying" >&2
    done
    echo "[error] ci-os-smp failed all $tries attempts — deterministic across retries = real regression" >&2
    exit 1

ci-os-dhcp:
    RUN_TIMEOUT=${RUN_TIMEOUT:-190s} just test-os dhcp

# TASK-0023B P4-10: strict DHCP gate via PROFILE=dhcp-strict (manifest extends
# `dhcp` with REQUIRE_QEMU_DHCP_STRICT=1). Replaces the legacy
# `test-os-dhcp-strict` recipe deleted in P4-10.
ci-os-dhcp-strict:
    RUN_TIMEOUT=${RUN_TIMEOUT:-190s} just test-os dhcp-strict

# RFC-0134 (TASK-0377 P2): the network driver ended under a transfer, and back (`[profile.net-kill]`):
# the dhcp ladder, then the driver exits with its device running, init restarts it, the new one
# resets and claims the device, and the stream that ran arrives whole.
# The network driver killed under traffic: it comes back and the running transfer finishes.
ci-os-net-kill:
    RUN_TIMEOUT=${RUN_TIMEOUT:-240s} just test-os net-kill

# TASK-0249 P3, TASK-0378 (`[profile.wlan-sim]`, `[profile.wlan-sim-again]`): WiFi without a chip —
# a network joined on Settings' page with its passphrase, a lease on the second interface, the
# default way to the radio and back, the radio's driver ended and back, its access points silent and
# back; a login password set and a passphrase shown for it (TASK-0107/0108). Then the same machine
# boots again: it joins the network it knows before anyone logs in, and the greeter asks for the
# password.
# A simulated WiFi: joined from Settings, joined again at the next boot; the login password.
ci-os-wlan-sim:
    RUN_UNTIL_MARKER=1 RUN_TIMEOUT=${RUN_TIMEOUT:-840s} just test-os wlan-sim
    RUN_UNTIL_MARKER=1 RUN_TIMEOUT=${RUN_TIMEOUT:-720s} just test-os wlan-sim-again

# 2-VM DSoftBus lane: `test-os` runs the profile's declared runner (tools/os2vm.sh) and checks
# the os2vm marker group. The single-VM `quic-required` lane is folded in here (TASK-0331 P0):
# the bus has one transport, and a QUIC lane without a peer proves nothing.
ci-os-os2vm:
    just test-os os2vm

# Aggregate: profile-driven network matrix (replacement for `test-network`).
ci-network:
    just ci-os-dhcp
    just ci-os-net-kill
    just ci-os-wlan-sim
    just ci-os-os2vm

# -----------------------------------------------------------------------------
# TASK-0023B P4-08 — runtime-profile QEMU smoke recipes.
#
# These recipes set `NEXUS_SELFTEST_PROFILE=<name>` at runtime through QEMU
# `fw_cfg`, so the same built artifacts can be reused across profile
# selections. The QEMU runner stays on the harness-side `full` profile
# (full env wiring); the OS binary itself decides which phases to actually
# execute, emitting `dbg: phase X skipped` for the others. Manifest /
# dispatcher contract is locked by `cargo test -p nexus-proof-manifest
# --test runtime_profiles`. Per-profile UART verification (deny-by-default
# on unexpected markers) lands in P4-09.
# -----------------------------------------------------------------------------
ci-os-runtime-bringup:
    NEXUS_SELFTEST_PROFILE=bringup just test-os headless

ci-os-runtime-quick:
    NEXUS_SELFTEST_PROFILE=quick just test-os headless

ci-os-runtime-none:
    NEXUS_SELFTEST_PROFILE=none just test-os headless

# -----------------------------------------------------------------------------
# Opt-in OS 2-VM harness (TASK-0005)
# -----------------------------------------------------------------------------

os2vm:
    @RUN_OS2VM=1 RUN_TIMEOUT=${RUN_TIMEOUT:-180s} tools/os2vm.sh

# Reconcile the chain-marker contract against a uart log (default: latest run).
check-markers log="build/logs/latest/uart.log":
    bash scripts/check-chain-markers.sh --log {{log}}

os2vm-pcap:
    @RUN_OS2VM=1 OS2VM_PCAP=1 RUN_TIMEOUT=${RUN_TIMEOUT:-180s} tools/os2vm.sh

# `test-dsoftbus-2vm` removed in TASK-0023B P4-10; use `just ci-os-os2vm`.
# The PCAP variant is preserved for diagnostic captures (Wireshark workflows).
test-dsoftbus-2vm-pcap:
    just os2vm-pcap

# TASK-0020 requirement-named host suites (deterministic contract surface).
test-dsoftbus-mux:
    @scripts/hypothesis-log.sh H2 "justfile:test-dsoftbus-mux:start" "start target"
    cargo +{{toolchain}} test -p dsoftbus --test mux_contract_rejects_and_bounds -- --nocapture
    cargo +{{toolchain}} test -p dsoftbus --test mux_frame_state_keepalive_contract -- --nocapture
    cargo +{{toolchain}} test -p dsoftbus --test mux_open_accept_data_rst_integration -- --nocapture
    @scripts/hypothesis-log.sh H2 "justfile:test-dsoftbus-mux:end" "target completed"

# TASK-0021 targeted host QUIC proof suites (real transport + selection/reject contract).
test-dsoftbus-quic:
    cargo +{{toolchain}} test -p dsoftbus --test quic_host_transport_contract -- --nocapture
    cargo +{{toolchain}} test -p dsoftbus --test quic_selection_contract -- --nocapture

# Full userspace dsoftbus host regression (includes mux + reject suites).
test-dsoftbus-host:
    @scripts/hypothesis-log.sh H2 "justfile:test-dsoftbus-host:start" "start target"
    cargo +{{toolchain}} test -p dsoftbus -- --nocapture
    @scripts/hypothesis-log.sh H2 "justfile:test-dsoftbus-host:end" "target completed"

# `test-network` removed in TASK-0023B P4-10; use `just ci-network` for the
# PROFILE-driven aggregate matrix (dhcp + os2vm).

# -----------------------------------------------------------------------------
# Host test suites
# -----------------------------------------------------------------------------

# One pinned toolchain everywhere (see CLAUDE.md "Toolchain"): lint/fmt/test use
# the SAME `{{toolchain}}` as every real build path (make build, scripts/build.sh,
# just start). This is deliberate — a floating `+stable` diverged from the pinned
# build toolchain and let a 1.87-only API (is_multiple_of) pass lint but break the
# build, and floated rustfmt local≠CI. rustfmt is now version-pinned → deterministic.
fmt-check:
    @echo "==> rustfmt (pinned {{toolchain}})"
    @rustup component add --toolchain {{toolchain}} rustfmt >/dev/null 2>&1 || true
    @if ! cargo +{{toolchain}} fmt --all -- --config-path config/rustfmt.toml --check; then \
        echo "error: rustfmt check failed."; \
        echo "error: do not use plain 'cargo fmt'; use the repo-approved format command:"; \
        echo "  cargo +{{toolchain}} fmt --all -- --config-path config/rustfmt.toml"; \
        exit 1; \
    fi

lint: inputs
    @echo "==> clippy (host cfg, exclude kernel)"
    @env RUSTFLAGS='{{host_rustflags}}' cargo +{{toolchain}} clippy --workspace --exclude neuron --exclude neuron-boot -- -D warnings -D clippy::unwrap_used -D clippy::expect_used -W dead_code -A unexpected_cfgs

test-host: inputs
    @echo "==> Running host test suite (exclude kernel)"
    @env RUSTFLAGS='{{host_rustflags}}' cargo +{{toolchain}} test --workspace --exclude neuron --exclude neuron-boot

# The kernel's OWN host tests. `test-host` excludes neuron (it needs nightly
# features and a cross target for most of its code), which until TASK-0054C P3b
# meant NOTHING ran the 45 tests the crate does compile on host: the router's
# state-machine fuzz feeds `ipc_stats`, `ipc_eof`'s reject matrix, `va_space`,
# `vmo_ro`, `waitset`, `sync`. They exist precisely because the modules that own
# them are declared un-gated at the crate root so their logic is testable
# without QEMU — a test that no gate runs is not a proof.
test-kernel: inputs
    @echo "==> Running kernel host tests (neuron, host cfg)"
    @env RUSTFLAGS='{{host_rustflags}}' cargo +{{toolchain}} test -p neuron

# Pack the app bundles (`bundles/<app>/manifest.toml` → `target/bundles/<app>.nxb`).
# RFC-0065: chat/search ship as real `.nxb` bundles with Cap'n Proto manifests;
# bundlemgrd enumerates them and abilitymgr resolves the launch ability.
# NOTE: payload is the demo-exit0 ELF placeholder (source/apps/demo-exit0) until each app crate ships its own
# ELF (TASK-0065 P4); the manifest is the canonical, signable artifact.
pack-bundles:
    #!/usr/bin/env bash
    set -euo pipefail
    echo "==> Packing app bundles (RFC-0065)"
    out="target/bundles"
    mkdir -p "$out"
    placeholder="$out/.placeholder.elf"
    printf '\x7fELF nexus app payload placeholder' > "$placeholder"
    for app in chat search; do
        echo "--- $app ---"
        cargo run -q -p nxb-pack -- --toml "bundles/$app/manifest.toml" "$placeholder" "$out/$app.nxb"
        echo "    -> $out/$app.nxb/manifest.nxb"
    done
    echo "[ok] bundles packed under $out/"

test-e2e: inputs
    @echo "==> Running host E2E tests"
    @env RUSTFLAGS='{{host_rustflags}}' cargo +{{toolchain}} test -p nexus-e2e -p remote_e2e -p logd-e2e -p vfs-e2e -p e2e_policy

# Back-compat alias
test:
    just test-host

# -----------------------------------------------------------------------------
# Miri (memory model)
# -----------------------------------------------------------------------------

miri-strict:
    @RUSTUP_TOOLCHAIN={{toolchain}} cargo miri setup
    @env MIRIFLAGS='--cfg nexus_env="host"' RUSTUP_TOOLCHAIN={{toolchain}} cargo miri test -p identity

miri-fs:
    @RUSTUP_TOOLCHAIN={{toolchain}} cargo miri setup
    @env MIRIFLAGS='-Zmiri-disable-isolation --cfg nexus_env="host"' RUSTUP_TOOLCHAIN={{toolchain}} cargo miri test -p samgr -p bundlemgr

arch-check:
    cargo +{{toolchain}} run -p arch-check

# Structural quality gate (<1s): module-size ratchet (~600 LOC,
# config/loc-baseline.txt) + service layout (src/ + tests/,
# config/service-layout.allow). See .claude/skills/code-quality.
structure-gate:
    ./scripts/check-structure.sh

# Regenerate the LOC baseline after real file splits (never to hide growth).
structure-baseline:
    ./scripts/check-structure.sh --update-loc-baseline

# -----------------------------------------------------------------------------
# Aggregates
# -----------------------------------------------------------------------------

# Fast pre-commit gate (~3-5 min): formatting, clippy, licenses, layering, structure.
check: fmt-check lint deny-check arch-check structure-gate ledger-gate build-truth init-sync slot-ssot platform-literals fixed-windows display-ssot wait-not-poll ipc-bounds payload-vmo retired-names cache-lines ci-parity board-goldens firmware-provenance identifying-values

# RFC-0115: every planning document (tasks, tracks, RFCs, milestones, sprints) is canonical
# frontmatter that follows the rules; `nx ledger lint --fix` renders, `--notes` lists dangling ids.
ledger-gate:
    @cargo +{{toolchain}} run -q -p nx -- ledger lint

# RFC-0115: what a session reads first — the active milestone, this week's sprint, open work.
brief:
    @cargo +{{toolchain}} run -q -p nx -- ledger brief

# TASK-0329 P0: every firmware blob under resources/firmware/ is named in its README with its
# sha256 (the hash holds) and has its LICENSE beside it — never a patched or undocumented blob.
firmware-provenance:
    @./scripts/check-firmware-provenance.sh

# CLAUDE.md security-invariants (operator 2026-12-14): no MAC address, private key block or
# password/Wi-Fi key/token value in the tree — synthetic values only via
# config/identifying-values-allow.txt.
identifying-values:
    @./scripts/check-identifying-values.sh

# TASK-0260B: each board tree's golden (the nexus-fdt/nexus-soc host tests read it) is the tree
# the board boots — config/board/<board>/board.dts compiled byte for byte.
board-goldens:
    @./scripts/check-board-goldens.sh

# TASK-0324 P0: service features/ELF paths have one home (crate manifest + discover-services.sh).
build-truth:
    @./scripts/check-build-truth.sh

# TASK-0324 P2 (RFC-0093 §2): ready markers funnel through nexus_service_entry::ready();
# `init: up` only from the responder's `@ready` arm.
init-sync:
    @./scripts/check-init-sync.sh

# TASK-0054C P2-g: the input chain survives a real drag. Every other lane drives
# input politely, which hid a per-request allocation that killed inputd in twenty
# seconds and took the whole input chain with it. Needs QMP (visible profile).
input-flood:
    @./scripts/input-flood-lane.sh

# TASK-0054C P3b (RFC-0096): the IPC payload bounds have ONE value on both sides
# of the ABI. The kernel does not depend on nexus-abi, so the mirror is checked
# mechanically instead of remembered. See scripts/check-ipc-bounds.sh.
ipc-bounds:
    @./scripts/check-ipc-bounds.sh

# TASK-0033 P1 (RFC-0097): ONE payload-VMO header and ONE status table. The same
# 16 bytes carried two magics with two status spaces, and the private one
# collided with bundlemgrd's generic replies (`STATUS_MALFORMED` ==
# `PAYLOAD_STATUS_OK` == 1), so an error read as success. A second magic is how
# that returns. See scripts/check-payload-vmo.sh.
payload-vmo:
    @./scripts/check-payload-vmo.sh

# TASK-0324 P4 (RFC-0093 §4): capability slots have one home (nexus-service-topology);
# the remaining positional declarations are a shrinking ratchet.
slot-ssot:
    @./scripts/check-slot-ssot.sh

# RFC-0098 C1/C3 (TASK-0245 P4): no platform address, IRQ arithmetic or timebase constant
# outside the device tree — the literals TASK-0245 deleted stay deleted.
platform-literals:
    @./scripts/check-no-platform-literals.sh

# TASK-0286 P3b (RFC-0098 C4): physical memory has ONE owner — the frame pool
# over the tree's banks. No kernel source names a fixed physical window, the
# retired arena/pool types, or a RAM literal.
fixed-windows:
    @./scripts/check-no-fixed-windows.sh

# TASK-0324 P6 (RFC-0093 §5), RFC-0098 C7: the VISIBLE display mode has one authority
# (gpud, which grants it with the framebuffer) and one clamp policy (`nexus_display_proto`);
# the retired query protocols stay retired. See scripts/check-display-ssot.sh.
display-ssot:
    @./scripts/check-display-ssot.sh

# TASK-0324 P7: a reply is WAITED for (kernel wake), never polled against a clock; ratchet only shrinks.
wait-not-poll:
    @./scripts/check-wait-not-poll.sh

# TASK-0246 P4a (ADR-0067): a renamed service stays renamed (the block owner is `blkd`).
# The retired spellings are listed only in the gate's table and appear elsewhere only in
# dated records (ledgers, changelog, ADRs, RFCs, measurements). See scripts/check-retired-names.sh.
retired-names:
    @./scripts/check-retired-names.sh

# TASK-0330 P10: every hot word that owns a cache line lies in the link section the linker
# script asserts to be one line per word. See scripts/check-cache-lines.sh.
cache-lines:
    @./scripts/check-cache-lines.sh

# CI/test-all COVERAGE parity: every `just` recipe the workflow invokes must
# also be reachable from `test-all`. Mechanical guard against the drift that let
# `lint-kernel` run in CI but never locally. See scripts/check-ci-parity.sh.
ci-parity:
    @./scripts/check-ci-parity.sh

# -----------------------------------------------------------------------------
# CLEAN-ROOM: reproduce a CI runner locally.
#
# Coverage parity (`ci-parity`) answers "do we run the same recipes?". This
# answers the harder half — "against the same inputs?". It runs the gates in a
# PRISTINE checkout of HEAD provisioned with exactly `just inputs`, so it
# catches the class no amount of test coverage can:
#   * gitignored build inputs nobody fetches (the 2026-08-05 font break)
#   * files CI has and you don't, or vice versa (the edk2 structure-gate break)
#   * uncommitted/untracked files a gate silently leans on
# It verifies HEAD, not your working tree — uncommitted work is invisible to it
# BY DESIGN, because it is invisible to CI too.
#
#   just ci-verify              # the lint job (`check`) — where 2 of 3 breaks landed
#   just ci-verify check test-host lint-kernel
#
# The room lives OUTSIDE the repo (override with NEXUS_CI_VERIFY_DIR): nested
# inside build/ it would still be inside this workspace, and cargo walks up to
# the outer Cargo.toml — "current package believes it's in a workspace when it's
# not". The CHECKOUT is always pristine; the target dir persists across runs so
# a second run is quick. A warm target dir cannot mask an input-provisioning
# bug — only a dirty checkout could, and that is what gets rebuilt every time.
# -----------------------------------------------------------------------------
ci-verify *recipes='check':
    #!/usr/bin/env bash
    set -euo pipefail
    root="$(pwd)"
    room="${NEXUS_CI_VERIFY_DIR:-${TMPDIR:-/tmp}/open-nexus-ci-verify}"
    sha="$(git rev-parse HEAD)"
    if [ -n "$(git status --porcelain --untracked-files=no)" ]; then
        echo "[warn] working tree is dirty — ci-verify checks HEAD ($(git rev-parse --short HEAD)), not your edits."
    fi
    echo "==> clean-room checkout of $sha -> $room"
    rm -rf "$room"
    git clone --quiet --local --shared "$root" "$room"
    git -C "$room" checkout --quiet "$sha"
    # Resolve submodules from the local clones when present: same objects CI
    # would fetch, without re-downloading them. Local paths mean file:// URLs,
    # which git >= 2.38 refuses for submodules by default (CVE-2022-39253).
    # It has to travel in the ENVIRONMENT, not the room's config: the clone runs
    # as a child process that reads the new submodule's config, not the
    # superproject's, so `git -C "$room" config protocol.file.allow always` is
    # silently ignored. Exported here so the room's own `just submodules` — which
    # carries no -c flag of its own — inherits it too.
    for s in $(scripts/fetch-inputs.sh --list-submodules); do
        if [ -e "$root/$s/.git" ]; then
            git -C "$room" config "submodule.$s.url" "$root/$s"
            export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=protocol.file.allow GIT_CONFIG_VALUE_0=always
        fi
    done
    echo "==> provisioning inputs (exactly what CI provisions)"
    ( cd "$room" && git submodule update --quiet --init $(scripts/fetch-inputs.sh --list-submodules) )
    for r in {{recipes}}; do
        echo "==> [clean-room] just $r"
        ( cd "$room" && NEXUS_CARGO_TARGET_DIR="$root/build/ci-verify-target" just "$r" )
    done
    echo "[ok] ci-verify: {{recipes}} green in a pristine checkout of $sha"

# Kernel clippy (nightly, build-std). Split out of the host `lint` because it
# needs -Z build-std and the bare-metal target. Immediate abort is a panic strategy since the
# 1.101 line (it was a build-std feature): core is rebuilt with it.
lint-kernel:
    {{os_cargo}} clippy \
        -Z build-std=core,alloc \
        --config 'target.{{kernel_target}}.rustflags=["-Zunstable-options","-Cpanic=immediate-abort"]' \
        --target {{kernel_target}} -p neuron -- -D warnings

# Dead-code scan against the time-boxed allowlist (config/deadcode.allow).
deadcode:
    bash tools/deadcode-scan.sh

# Reproduce EXACTLY what `make MODE=host build` / `just start` compile, on the
# same pinned toolchain: the full host workspace (which includes non-excluded
# test crates like dsl_conformance — the crate that broke with a 1.87-only API)
# PLUS the real OS cross-build. This is the step that makes a green `test-all`
# actually predict a green `make build`/`just start`/CI, instead of testing a
# different toolchain than the one that ships.
build-os-workspace: inputs
    @echo "==> full host workspace build (pinned {{toolchain}}, as make build)"
    @env RUSTFLAGS='{{host_rustflags}}' cargo +{{toolchain}} build --workspace --exclude neuron --exclude neuron-boot
    @echo "==> real OS cross-build (scripts/build.sh, warning-gated)"
    @NEXUS_WARN_GATE=1 ./scripts/build.sh

# Full gate: everything `check` covers, plus the hard warning gate, the real
# build reproduction, dead-code/dep hygiene, host+e2e tests, miri, kernel, and
# the QEMU SMP lane. Green test-all ⇒ green make build + just start + CI.
test-all:
    @scripts/hypothesis-log.sh H5 "justfile:test-all:start" "start aggregate gate"
    just check
    just diag
    just deadcode
    just dep-gate
    just build-os-workspace
    just contract-image-budgets
    just test-host
    just test-e2e
    just miri-strict
    just miri-fs
    just build-kernel
    just lint-kernel
    just test-kernel
    just ci-os-smp1
    just ci-os-smp8
    just ci-os-sdhci
    just ci-os-usb
    just ci-os-visible
    just ci-os-usb-visible
    just ci-os-lowmem
    just ci-os-many-windows
    just ci-os-many-apps
    just ci-os-visible-fhd
    just ci-os-visible-2d
    just input-flood
    just ci-os-statefs-damage
    just ci-os-reset
    just ci-os-ota
    just ci-os-ota-bundle
    just ci-os-ota-bundle-resume
    just ci-os-ota-bundle-delta
    just ci-os-ota-backstops
    just ci-network
    just board-lane
    @scripts/hypothesis-log.sh H5 "justfile:test-all:end" "aggregate gate completed"

# -----------------------------------------------------------------------------
# Diagnostics (reproduce editor/rust-analyzer output)
# -----------------------------------------------------------------------------

# Host: enable cfg validation and surface warnings (including unexpected cfg).
# This intentionally excludes the kernel crates (they require nightly features).
diag-host: inputs
    @echo "==> diag-host (toolchain={{toolchain}}, nexus_env=host)"
    @rustc +{{toolchain}} -V
    @cargo +{{toolchain}} -V
    @env RUSTFLAGS='{{host_rustflags}} -W unexpected_cfgs -W dead_code' cargo +{{toolchain}} check --workspace --exclude neuron --exclude neuron-boot --all-targets --message-format=short

# OS: enable cfg validation and surface warnings for riscv builds (os-lite style).
# Note: OS builds are a *slice* (kernel + init-lite + OS services). Do not use --all-targets on bare-metal
# as it pulls in cfg(test) paths and host-only crates which is not representative.
diag-os: inputs
    @echo "==> diag-os (toolchain={{toolchain}}, targets={{os_target}} + {{kernel_target}}, nexus_env=os)"
    @rustc +{{toolchain}} -V
    @cargo +{{toolchain}} -V
    @echo "==> kernel libs (neuron)"
    @{{os_cargo}} check -p neuron --target {{kernel_target}} --message-format=short
    @echo "==> userspace payload (init-lite)"
    @{{os_cargo}} check {{os_lint_warn}} -p init-lite --target {{os_target}} --message-format=short
    @echo "==> OS services (os-lite feature set; list = config/os-services.txt)"
    @{{os_cargo}} check {{os_lint_warn}} $(grep -v '^#' config/os-services.txt | sed 's/^/-p /' | tr '\n' ' ') --target {{os_target}} --no-default-features --features os-lite --message-format=short
    @echo "==> os slice: resolved feature sets beyond os-lite (build-truth SSOT: discover-services.sh)"
    @{{os_cargo}} check {{os_lint_warn}} -p gpud --target {{os_target}} --no-default-features --features "$(GPU_MODE=virgl scripts/discover-services.sh --cargo-features gpud)" --message-format=short

# Kernel-only: quickest way to see unused/dead_code in neuron.
diag-kernel:
    {{os_cargo}} check -p neuron --target {{kernel_target}} --message-format=short

# -----------------------------------------------------------------------------
# Warning gate — the hard version of the diag-* surfacers. Any warning
# (dead_code, unexpected_cfgs, unused) fails the build under BOTH cfgs. This is
# what turns the H4b warning telemetry into an actual gate: `just diag` is
# chained into `test-all`, so a warning can never slip to a push again.
# Escape hatch: NEXUS_ALLOW_WARN=1 downgrades to warn (local exploration only).
# -----------------------------------------------------------------------------
diag: diag-host-strict diag-os-strict diag-kernel-strict

diag-host-strict: inputs
    @echo "==> diag (host, deny warnings)"
    @env RUSTFLAGS='{{host_rustflags}} -D warnings -A unexpected_cfgs {{ if env_var_or_default("NEXUS_ALLOW_WARN","") == "1" { "--cap-lints=warn" } else { "" } }}' cargo +{{toolchain}} check --workspace --exclude neuron --exclude neuron-boot --all-targets --message-format=short

diag-os-strict: inputs
    @echo "==> diag (os slice, deny warnings)"
    @{{os_cargo}} check {{os_lint_deny}} -p init-lite --target {{os_target}} --message-format=short
    @{{os_cargo}} check {{os_lint_deny}} $(grep -v '^#' config/os-services.txt | sed 's/^/-p /' | tr '\n' ' ') --target {{os_target}} --no-default-features --features os-lite --message-format=short
    @{{os_cargo}} check {{os_lint_deny}} -p gpud --target {{os_target}} --no-default-features --features "$(GPU_MODE=virgl scripts/discover-services.sh --cargo-features gpud)" --message-format=short

diag-kernel-strict:
    @echo "==> diag (kernel, deny warnings)"
    @{{os_cargo}} check {{kernel_lint_deny}} -p neuron --target {{kernel_target}} --message-format=short

# -----------------------------------------------------------------------------
# License & Advisory Check (cargo-deny)
# -----------------------------------------------------------------------------

deny-check:
    @echo "==> cargo-deny check (licenses + advisories)"
    @cargo deny check --config config/deny.toml

# -----------------------------------------------------------------------------
# Architecture Gate (TASK-0023B P3-03 / RFC-0038 refinement (7) / ADR-0027)
# -----------------------------------------------------------------------------

# Mechanical structural enforcement for selftest-client (5 rules; allowlists in
# source/apps/selftest-client/.arch-allowlist.txt). Cheap; runs before dep-gate
# so structural drift fails fast.
arch-gate:
    bash scripts/check-selftest-arch.sh

# -----------------------------------------------------------------------------
# Dependency Hygiene Gate (RFC-0009)
# -----------------------------------------------------------------------------

# Forbidden crates that MUST NOT appear in the OS/QEMU dependency graph.
# See docs/rfcs/RFC-0009-no-std-dependency-hygiene-v1.md for rationale.
forbidden_crates := "parking_lot parking_lot_core getrandom ring aws-lc-rs aws-lc-sys"

# Check OS dependency graph for forbidden crates (RFC-0009 Phase 2 enforcement).
# Fails with exit code 1 if any forbidden crate is found.
# Chains arch-gate first so the cheap structural check fails fast (TASK-0023B P3-03).
dep-gate: arch-gate
    #!/usr/bin/env bash
    set -euo pipefail
    echo "==> RFC-0009 Dependency Hygiene Gate"
    echo "    Forbidden crates: {{forbidden_crates}}"
    echo "    Target: {{os_target}} (OS/QEMU slice)"
    echo ""
    # OS services to check — SSOT list shared with diag-os and `make dep-gate`.
    services=$(grep -v '^#' config/os-services.txt | tr '\n' ' ')
    found_forbidden=0
    for svc in $services; do
        echo "--- Checking $svc ---"
        # The service's graph as the OS links it: its feature set, normal and build edges (a
        # test's peer — a host TLS server — is no part of the image). A graph that does not
        # resolve fails here instead of printing nothing and passing.
        feats=$(GPU_MODE=virgl QEMU_SESSION_MODE=proof scripts/discover-services.sh --cargo-features "$svc" 2>/dev/null || echo os-lite)
        if ! tree_output=$(cargo +{{toolchain}} tree -p "$svc" --target {{os_target}} --no-default-features --features "$feats" -e normal,build 2>&1); then
            echo "[FAIL] cargo tree failed for $svc:"
            echo "$tree_output" | tail -5
            found_forbidden=1
            continue
        fi
        for forbidden in {{forbidden_crates}}; do
            # The tree's own drawing characters, then the crate's name: `─` is one of them (a
            # pattern without it matched no nested crate, 2026-12-18).
            if echo "$tree_output" | grep -qE "^[│├└─ ]*$forbidden v"; then
                echo "[FAIL] Found forbidden crate '$forbidden' in $svc dependency graph!"
                echo "$tree_output" | grep -E "$forbidden" | head -5
                found_forbidden=1
            fi
        done
    done
    echo ""
    if [[ "$found_forbidden" -eq 1 ]]; then
        echo "[FAIL] RFC-0009 dependency hygiene violated!"
        echo "       Fix: keep OS crates on their manifest feature set (discover-services.sh --cargo-features <svc>)."
        echo "       See: docs/rfcs/RFC-0009-no-std-dependency-hygiene-v1.md"
        exit 1
    else
        echo "[PASS] RFC-0009 dependency hygiene: no forbidden crates in OS graph."
    fi

# -----------------------------------------------------------------------------
# Log retention — build/logs/ grows one dir per QEMU run (<profile>--<timestamp>).
# Keep the newest N runs per profile prefix; the `latest` symlink survives.
# -----------------------------------------------------------------------------
logs-gc keep="5":
    #!/usr/bin/env bash
    set -euo pipefail
    logdir="build/logs"
    [[ -d "$logdir" ]] || { echo "[logs-gc] $logdir does not exist — nothing to do"; exit 0; }
    before=$(du -sh "$logdir" 2>/dev/null | cut -f1)
    # Collect profile prefixes from "<profile>--<timestamp>" dir names.
    prefixes=$(find "$logdir" -mindepth 1 -maxdepth 1 -type d -name '*--*' -printf '%f\n' | sed 's/--.*//' | sort -u)
    removed=0
    for prefix in $prefixes; do
        # Newest first (timestamp suffix sorts lexicographically); drop beyond N.
        stale=$(find "$logdir" -mindepth 1 -maxdepth 1 -type d -name "${prefix}--*" -printf '%f\n' | sort -r | tail -n +$(( {{keep}} + 1 )))
        for d in $stale; do
            rm -rf "${logdir:?}/$d"
            removed=$(( removed + 1 ))
        done
    done
    # Heal a dangling latest symlink after GC.
    if [[ -L "$logdir/latest" && ! -e "$logdir/latest" ]]; then rm -f "$logdir/latest"; fi
    after=$(du -sh "$logdir" 2>/dev/null | cut -f1)
    echo "[logs-gc] kept newest {{keep}} runs per profile; removed $removed dirs ($before -> $after)"
