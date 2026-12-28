#!/usr/bin/env bash
# Copyright 2026 Open Nexus OS Contributors
# SPDX-License-Identifier: Apache-2.0
#
# CONTEXT: CI contract test — per-service IMAGE BUDGETS (TASK-0076B, widened
# from the windowd-only check in TASK-0305).
#
# Every service image is allocated out of the kernel's user VMO arena at spawn
# (`USER_VMO_ARENA_LEN`, source/kernel/neuron/src/mm/mod.rs). Exhausting that
# arena is not a clean error — it is a silent service death, days of debugging
# later. This gate makes image growth VISIBLE with numbers, long before the
# arena wall.
#
# WHY A TABLE AND NOT ONE NUMBER: a budget on a single service is not a
# contract, it is a tripwire someone happened to install. The arena is shared,
# so the budget belongs to every image that draws from it. `OTHER_BUDGET` is
# the catch-all so a service nobody thought to list still cannot quietly
# become the next 10 MB.
#
# RAISING A BUDGET IS A DECISION, NOT A CHORE. Do it consciously, with a note
# in the tasks/TASK-0076B ledger saying what grew and why. The gate prints
# usage percentages on every run precisely so the trend is readable before a
# number has to move.
set -euo pipefail

# ADR-0099: every userspace image is built for the one hard-float target; the first-stage
# loader (and the kernel) for the integer-only one.
TARGET_DIR="target/riscv64gc-unknown-none-elf/release"
KERNEL_TARGET_DIR="target/riscv64imac-unknown-none-elf/release"
KERNEL_MM="source/kernel/neuron/src/mm/mod.rs"

# ── Budgets (bytes). Measured size + headroom, rounded to a clean number. ────
# Arena is 224 MB. These five images are ~64 MB of it at ceiling; the rest of
# the arena carries the RUNTIME VMOs (surfaces, wallpaper planes, the shared
# glyph atlas, per-app-host heaps), which is the larger and more dynamic half.
#
# NOTE ON NESTING: init-lite EMBEDS execd which embeds app-host, so those three
# numbers overlap — they are not additive against the arena. Each is still
# budgeted on its own because each is separately spawned and separately capable
# of running away.
#
#   service      budget      measured 2026-07-31   note
declare -A BUDGETS=(
    [init-lite]=$((24 * 1024 * 1024))   # 17.0 MB — carries the embed chain
    [app-host]=$((14 * 1024 * 1024))    #  6.8 MB — see the heap note below
    [windowd]=$((14 * 1024 * 1024))     #  8.9 MB — see the atlas note below
    [execd]=$((10 * 1024 * 1024))       #  6.8 MB — embeds app-host
    [gpud]=$((2 * 1024 * 1024))         #  0.9 MB
)
# Any service image not named above. Deliberately tight: every service that
# is not one of the five big ones sits at 0.4-0.9 MB today, so 2 MB is a real
# tripwire rather than a formality.
OTHER_BUDGET=$((2 * 1024 * 1024))

# Not arena-allocated service images — excluded WITH a reason, never silently.
declare -A NOT_A_SERVICE=(
    [neuron-boot]="the kernel image itself — loaded by nxboot from the boot slot, not spawned from the arena"
    [recv-wake-probe]="a kernel IPC probe binary, not a service"
    [heap-probe]="a memory-limit probe binary, not a service"
    [nxboot]="the first-stage loader — pre-OS, own 256 KiB budget checked below (ADR-0059)"
)

# app-host note (TASK-0077C, 2026-09-21): back on the 4 MiB heap floor. The
# 24 MB ceiling of 2026-07-31 budgeted a 16 MiB bump heap raised 4->8->16 MiB
# because every structural DSL interaction rebuilt a frame onto memory that
# never freed — each raise bought a few dozen more clicks. ADR-0065 ended
# that: frame output lives in a generation arena (recycled wholesale, two
# generations; 4 MiB reserved since TASK-0333 6b-2, committed only where a
# frame touches it), durable state frees by size class, and a real boot shows
# the base heap flat (`apphost: heap steady`). The 50/75/90% watermark lines
# are gone with the ceiling they warned of. What this budget guards now is
# the ~2 MB text half plus the arena; a heap raise trips it, which is the
# point — the answer to a growing heap is no longer a bigger heap.
#
# windowd note (TASK-0305): ~4.4 MB of its image is the shared glyph atlas,
# linked in via `nexus-text-baked`'s `embedded-atlas` feature — HALF the image.
# RFC-0080 already built the mechanism to map that atlas as one shared RO VMO
# instead (an app-host does exactly this). windowd never became a consumer of
# it. Doing so takes 4.4 MB straight back out and is the real fix; the budget
# here is headroom, not a licence.

fail=0
printf '%-14s %10s %10s %6s\n' "image" "size" "budget" "used"
printf '%-14s %10s %10s %6s\n' "--------------" "----------" "----------" "------"

# The service heap's first extent (TASK-0111 P0, ADR-0118): every service that links
# `nexus-service-entry` starts its heap in the same 1 MiB of `.bss` and grows by mappings the
# kernel charges — bounded by the process's memory limit, never by this gate. The extent is read
# from the source, as the arena is, and subtracted from each image's `.bss`; everything else in
# `.bss` (app-host's frame arena, a service's own tables) still counts, so a raise of THOSE still
# trips the gate.
SERVICE_ENTRY="source/libs/nexus-service-entry/src/grow.rs"
SERVICE_HEAP=$(($(grep -oP 'const FIRST_EXTENT: usize = \K[0-9 *<]+(?=;)' "$SERVICE_ENTRY" | head -1)))
if ((SERVICE_HEAP <= 0)); then
    echo "check-image-budgets: FAIL — could not read FIRST_EXTENT from $SERVICE_ENTRY" >&2
    exit 2
fi

check_one() {
    local name=$1 elf=$2 budget=$3
    # dec = text + data + bss — the image's span: text and data are copied at spawn, .bss is
    # reserved and committed page by page on first touch (ADR-0077) — less the heap's first extent
    # where the image carries it (ADR-0118, `SERVICE_HEAP` above).
    local text data bss dec
    read -r text data bss < <(size "$elf" | awk 'NR==2 {print $1, $2, $3}')
    if [[ -z "$text" || -z "$data" || -z "$bss" ]]; then
        echo "check-image-budgets: FAIL — could not read size of $elf" >&2
        fail=1
        return
    fi
    if ((bss >= SERVICE_HEAP)); then
        bss=$((bss - SERVICE_HEAP))
    fi
    dec=$((text + data + bss))
    local pct=$((dec * 100 / budget))
    printf '%-14s %10d %10d %5d%%%s\n' "$name" "$dec" "$budget" "$pct" \
        "$( ((dec > budget)) && echo '  OVER' || true)"
    if ((dec > budget)); then
        fail=1
    fi
}

if [[ ! -d "$TARGET_DIR" ]]; then
    echo "check-image-budgets: FAIL — $TARGET_DIR missing (build the OS first)" >&2
    exit 2
fi

shopt -s nullglob
hard_float=0
soft_float=0
for elf in "$TARGET_DIR"/*; do
    [[ -f "$elf" && -x "$elf" ]] || continue
    name=$(basename "$elf")
    # Skip build artefacts that are not spawned service images.
    [[ "$name" == *.* ]] && continue
    [[ -n "${NOT_A_SERVICE[$name]:-}" ]] && continue
    budget=${BUDGETS[$name]:-$OTHER_BUDGET}
    check_one "$name" "$elf" "$budget"
    # ADR-0099: one userspace target. The ELF header's flags word (offset 48, bits 1-2) names
    # the float ABI the image was built for: 2 = double — arguments in the float registers.
    abi=$(( (0x$(od -An -tx4 -j48 -N4 "$elf" | tr -d ' ') >> 1) & 3 ))
    if ((abi == 2)); then
        hard_float=$((hard_float + 1))
    else
        soft_float=$((soft_float + 1))
        echo "check-image-budgets: FAIL — $name is not built for the hard-float target (float ABI $abi)" >&2
        fail=1
    fi
done
printf '%-14s %10d hard float, %d soft float\n' "float ABI" "$hard_float" "$soft_float"

for name in "${!NOT_A_SERVICE[@]}"; do
    printf '%-14s %10s %10s %6s  (%s)\n' "$name" "-" "-" "n/a" "${NOT_A_SERVICE[$name]}"
done

# TASK-0289 / ADR-0059: the first-stage loader carries its own HARD budget —
# 256 KiB of LOADABLE bytes (text+data; bss/stack are RAM-only). The linker
# script asserts the same bound at link time; this re-check keeps the trend
# visible next to the service table.
NXBOOT_ELF="$KERNEL_TARGET_DIR/nxboot"
NXBOOT_BUDGET=$((256 * 1024))
if [[ -f "$NXBOOT_ELF" ]]; then
    read -r ntext ndata < <(size "$NXBOOT_ELF" | awk 'NR==2 {print $1, $2}')
    nload=$((ntext + ndata))
    npct=$((nload * 100 / NXBOOT_BUDGET))
    printf '%-14s %10d %10d %5d%%%s\n' "nxboot(load)" "$nload" "$NXBOOT_BUDGET" "$npct" \
        "$( ((nload > NXBOOT_BUDGET)) && echo '  OVER' || true)"
    if ((nload > NXBOOT_BUDGET)); then
        fail=1
    fi
else
    echo "check-image-budgets: FAIL — nxboot ELF missing (the boot flip loads it before the kernel)" >&2
    fail=1
fi

# TASK-0321 (RFC-0089 §12.8, ADR-0060 D7): the system volume has its own row —
# pkgimg v3 bytes vs the `system-a` partition minus the 4 KiB descriptor
# region (32 MiB − 4 KiB). `nx image build --system-bundles` writes the volume
# bytes next to the disk image as `nexus.system-a.pkgimg`. Bytes that MOVE
# from init-lite(embedded) into system-a(volume) must show up here, not vanish
# — that is the whole point of the row existing before the first migration.
SYSVOL_FILE="build/nexus.system-a.pkgimg"
SYSVOL_BUDGET=$((32 * 1024 * 1024 - 4096))
if [[ -f "$SYSVOL_FILE" ]]; then
    svsize=$(stat -c %s "$SYSVOL_FILE")
    svpct=$((svsize * 100 / SYSVOL_BUDGET))
    printf '%-14s %10d %10d %5d%%%s\n' "system-a(vol)" "$svsize" "$SYSVOL_BUDGET" "$svpct" \
        "$( ((svsize > SYSVOL_BUDGET)) && echo '  OVER' || true)"
    if ((svsize > SYSVOL_BUDGET)); then
        fail=1
    fi
else
    printf '%-14s %10s %10s %6s  (%s)\n' "system-a(vol)" "-" "-" "n/a" "no system volume built yet (build/nexus.system-a.pkgimg)"
fi

arena=$(grep -oP 'USER_VMO_ARENA_LEN: usize = \K[0-9]+ \* 1024 \* 1024' "$KERNEL_MM" 2>/dev/null | head -1 || true)
[[ -n "$arena" ]] && echo "  (kernel user VMO arena: ${arena% \* 1024 \* 1024} MB — $KERNEL_MM)"

if ((fail)); then
    cat >&2 <<'EOF'

check-image-budgets: FAIL — an image is over budget.
  Service images allocate from the kernel VMO arena at spawn; exhaustion is a
  SILENT service death, not an error you get to read. Either trim the image or
  raise its budget CONSCIOUSLY, with a note in tasks/TASK-0076B saying what
  grew and why.
EOF
    exit 1
fi

echo "check-image-budgets: OK"
