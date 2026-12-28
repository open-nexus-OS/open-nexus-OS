#!/usr/bin/env bash
# Copyright 2026 Open Nexus OS Contributors
# SPDX-License-Identifier: Apache-2.0
#
# CONTEXT: The board proof lane in one command (TASK-0327B P4 H0c). A profile's ladder is
#          judged on the desk board the way a QEMU lane is judged: the same marker vocabulary
#          (`nexus-proof-manifest verify-uart` for surprise and forbidden lines), the same FAIL
#          gate (`config/fail-marker-allow.txt`), and a REQUIRED ladder that lives here, in the
#          harness, as `scripts/qemu-test.sh` keeps its own. The board has no serial adapter at
#          the desk, so the transcript is the boot trace on the eMMC (RFC-0107), pulled by
#          `scripts/board-log.sh` once the stock system is back; the operator's hands are the
#          reset button and the microSD, prompted step by step with the LED ladder as the wait
#          signal. Nothing here passes by timeout: a trace without the loader's banner is a FAIL,
#          a missing rung names the rung, an operator-acked marker (`board-visual: <name>`,
#          `scripts/board-ack.sh`) is asked for, never assumed.
# OWNERS:  @tools-team @runtime
# STATUS:  Functional
# API_STABILITY: Stable (exit codes, `[PASS]`/`[FAIL]` lines)
# TEST_COVERAGE: `--log` against archived traces (no board): docs/board/measurements; the desk
#                board for the live path
# DEPENDS_ON: scripts/board-image.sh, board-flash.sh, board-log.sh, board-ack.sh; adb; cargo
#
# Usage:
#   scripts/board-test.sh [--profile=board-headless|board-visible] [--no-flash]
#   scripts/board-test.sh --profile=<p> --log=<uart.log>   # judge a capture, no board steps
#
# Exit codes: 0 [PASS] · 1 [FAIL] (a rung missing, a FAIL marker, a manifest violation, no banner)
#             · 2 a tool or step failed · 3 no stock system on adb · 4 an operator step refused

set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET_ROOT="${CARGO_TARGET_DIR:-$ROOT/target}"
MANIFEST="$ROOT/source/apps/selftest-client/proof-manifest/manifest.toml"
# The lane-wide allow list plus the board's own known reds (each with its tracking reference).
ALLOW="$ROOT/config/fail-marker-allow.txt"
ALLOW_BOARD="$ROOT/config/fail-marker-allow-board.txt"

PROFILE="board-headless"
LOG=""
FLASH=1
ADB_WAIT_S="${BOARD_ADB_WAIT_S:-240}"

for arg in "$@"; do
  case "$arg" in
    --profile=*) PROFILE="${arg#*=}" ;;
    --log=*) LOG="${arg#*=}" ;;
    --no-flash) FLASH=0 ;;
    -h|--help) sed -n '24,29p' "$0"; exit 0 ;;
    *) echo "[error] unknown flag: $arg" >&2; exit 2 ;;
  esac
done

log() { printf '\033[1;34m[board-test]\033[0m %s\n' "$*"; }
err() { printf '\033[1;31m[board-test][error]\033[0m %s\n' "$*" >&2; }
fail() { printf '\033[1;31m[FAIL]\033[0m %s: %s\n' "$PROFILE" "$*"; exit 1; }

# An operator step: printed, waited for on the terminal, refusable. Never a timeout that
# passes: without a terminal the lane cannot run the live path at all.
prompt() {
  [ -t 0 ] || [ -r /dev/tty ] || { err "an operator step needs a terminal: $1"; exit 4; }
  printf '\033[1;33m[board-test][operator]\033[0m %s\n  Enter when done, q to abort: ' "$1"
  local ans
  read -r ans </dev/tty || ans=q
  [ "$ans" != "q" ] || { err "aborted at: $1"; exit 4; }
}

# The REQUIRED ladder per profile — the harness owns it (the manifest only names the
# vocabulary). Every literal here must be a declared marker (mirror check below). Judged by
# PRESENCE, exactly as `scripts/qemu-test.sh` judges its `expected_sequence`: the rungs come
# from independent services on four harts, so their order differs from boot to boot (measured
# 2026-09-29: `bundlemgrd: system volume verified` lands between `blkd: ready` and `blkd: trace
# os ok` in one boot and elsewhere in the next); a missing rung is reported by its position so
# the first hole names the phase that stopped.
ladder_headless=(
  "nxboot: platform="
  "nxboot: bsb ok (slot="
  "nxboot: verify ok (slot="
  "nxboot: fdt ok ("
  "nxboot: jump slot="
  "KSELFTEST: boot handoff ok (measured)"
  "KSELFTEST: platform from fdt ok ("
  "KGATE: smp bringup ok mask="
  # TASK-0330 P1/P8 (RFC-0118): the per-hart state holds exactly the machine's CPUs, the
  # tree's CPUs and clusters are online (the bring-up gate above judges the mask against the
  # machine), and a device line is taken on the hart its driver runs on — the storage host's
  # driver is homed off CPU 0 on any board with more than one hart.
  "KSELFTEST: per-hart state ok ("
  "KSELFTEST: smp online ok"
  "KSELFTEST: irq off boot hart ok ("
  # TASK-0362 P1 (RFC-0119): a thread's floating-point registers are its own — the soak's two
  # threads keep their patterns, the kernel wrote 10 000 states without the unit ever on for
  # a thread without one, and a state written on one CPU was loaded on another.
  "SELFTEST: fpsoak ok"
  "KSELFTEST: fp state lazy ok ("
  "KSELFTEST: fp state moved ok ("
  # TASK-0362 P2 (RFC-0119): the same for the vector registers (every byte of v0–v31, the
  # length, the type and the control register), and the kernel's answer to what every CPU
  # offers a program held when the soaks acted on it.
  "SELFTEST: vsoak ok"
  "SELFTEST: hw probe ok ("
  "KSELFTEST: vector state lazy ok ("
  "KSELFTEST: vector state moved ok ("
  # TASK-0362 P4 (ADR-0099 rule 4): the painter's fill and blend on the unit the kernel's
  # answer names leave the bytes of their scalar reference, and app-host chose its kernels.
  "SELFTEST: paint kernels ok ("
  "apphost: paint kernels ("
  # TASK-0333 6a (RFC-0100 §1, ADR-0073): a task's exit frees every object it owned, and a
  # child's death is one frame into the endpoint its parent bound — on four harts too.
  "KSELFTEST: task exit releases ok ("
  "KSELFTEST: child exit notify ok ("
  # TASK-0348 (RFC-0112): transfers only into one's own child, REPLACE_DEAD, and what a dead
  # endpoint's queue carried released at its death — on four harts too.
  "KSELFTEST: cap transfer rules ok ("
  "KSELFTEST: in-flight caps released ok"
  # TASK-0330 P4: a bind through a capability that outlived its endpoint is refused.
  "KSELFTEST: stale endpoint binds refused ok ("
  # TASK-0333 6b-3 (RFC-0100 §1): an object whose last capability closed while mapped dies at its
  # last unmap.
  "KSELFTEST: vm unmap reclaim ok ("
  # ADR-0109, RFC-0134 (TASK-0377): what a dead driver named to its device is parked until the
  # next one claimed it — on the board's own pool.
  "KSELFTEST: device tenure ok ("
  # ADR-0118 (TASK-0111 P0): a process pays for the memory objects it creates and is refused past
  # its limit.
  "KSELFTEST: mm limit ok ("
  # TASK-0333 6d (ADR-0082): the process orders and their refusals, on four harts too.
  "KSELFTEST: process ctl ok ("
  # TASK-0333 6e-0 (ADR-0085): the memory pressure sink — bind, the level, the refusal, the
  # clear — and the booted pool's watermarks in order (two banks on the board).
  "KSELFTEST: mem pressure notify ok ("
  "KSELFTEST: vmo purge ok ("
  # TASK-0330 P4: the copies into and out of an object run without the kernel lock; the
  # object's own count refuses a seal, an unlock and a destroy under a copy in flight.
  "KSELFTEST: vmo copy ok (reject=seal,unlock,destroy,sealed,unlocked)"
  # TASK-0333 6f-0 (RFC-0100 §5): the page compressor's ratio and cost per page on the board's
  # core — the numbers the pool and the swap stage are cut by.
  "KSELFTEST: mem compress ok ("
  # TASK-0333 6f-1 (ADR-0087): the squeeze on the board's harts — the refusals, the three page
  # outcomes, the shootdown before the frames go back, every page back byte-exact.
  "KSELFTEST: task squeeze ok ("
  # TASK-0333 6f-2 (ADR-0088): the swap stage on the board's harts under the boot proof's own
  # key — the refusals, the seal, the park, the page-in byte-exact, the kill, the drop.
  "KSELFTEST: swap ok ("
  "KSELFTEST: mem watermarks ok ("
  # TASK-0333 6e-2 (ADR-0086): the one memory authority is up, heard the kernel's first pressure
  # frame at its bind (two banks on the board) and tells the harness the sink is its own.
  "memd: ready"
  "memd: pressure (level="
  "SELFTEST: memd bound ok ("
  # TASK-0333 6d-1 (ADR-0082): execd's probe child frozen while parked in its receive (a call to
  # it refused, no hart ran it), thawed (the ping delivered), then killed on order (EOF, reaped
  # as killed — no crash report).
  "KSELFTEST: task freeze ok ("
  "SELFTEST: exec child freeze thaw ok"
  # TASK-0333 6f-1 (ADR-0087): the probe child squeezed while frozen, its pattern whole after the
  # thaw — a real process on the board's core.
  "SELFTEST: exec child squeeze ok ("
  "SELFTEST: task kill ok"
  # TASK-0333 6d-3 (ADR-0084): every installed app's manifest grants published to the one
  # permission authority from the verified volume; the harness reads one set back and a publish
  # from a stranger is refused.
  "bundlemgrd: app grants published (n="
  "SELFTEST: app grants ok (app="
  "SELFTEST: app grants put deny ok"
  # TASK-0333 6b-2b (ADR-0078): a lazy object made for a device commits what it is told, in reach.
  "KSELFTEST: vmo lazy device ok ("
  # TASK-0348 (ADR-0092): the board's GPU does not snoop the caches — zeroes and writes cleaned.
  "KSELFTEST: vmo clean ok ("
  # TASK-0347 (ADR-0091): no authority over another address space, no kernel panic from a
  # caller's size — on the board's own heap and pool.
  "KSELFTEST: ambient authority reject ok ("
  "KSELFTEST: spawn ok pid="
  "init: ready"
  "blkd: backend ok (kind="
  "blkd: gpt ok (parts="
  "blkd: ready"
  "blkd: trace os ok (slot="
  "bundlemgrd: system volume verified ("
  "policyd: ready"
  "stage: platform"
  "SELFTEST: soc glue display ok"
  # TASK-0333 6a (RFC-0100 §1): ten VMO-holding children exited and reaped; the kernel's
  # record after the loop holds less than one holder more than before — what dies is freed.
  "SELFTEST: rss loop ok ("
  # TASK-0111 P0 (ADR-0118): the limit on a real process, and a heap of 256 MiB — the board has
  # the memory, so an undeclared app's default reaches.
  "SELFTEST: heap limit refuse ok ("
  "SELFTEST: heap grow 256m ok ("
  "gpud: dc encoder ok (hpd=1"
  "gpud: dc scanout ok ("
  # RFC-0108 (TASK-0334): the greeter's launch judged against the UX contract — the prefix is
  # the rung; a `FAIL` is red unless config/fail-marker-allow-board.txt names it with the
  # package that tracks it.
  "apphost: ux launch "
  "gpud: dc vblank armed ("
  # TASK-0329 G1 (RFC-0101 Phase 2): the GPU online — its node through socd, the window and
  # the core id, the published firmware started and answering, one address space bound and
  # unbound, a null job's completion bridged to a kernel fence sixty-four times.
  "gpud: gpu glue ok ("
  "gpud: gpu core ok ("
  "gpud: gpu fw ok ("
  "gpud: gpu mmu ok ("
  "gpud: gpu fence ok ("
  # TASK-0169B (RFC-0101 Phase 3): the GPU draws — the open driver's two transfer jobs for this
  # core, captured on the host as the scene bundle, replayed into a plane of the ring: a
  # full-plane fill timed against the stock 1.8 ns a pixel, then the textured quad with four
  # sample pixels read back and the plane on the glass.
  "gpud: gpu fill ok ("
  "gpud: gpu quad ok ("
  # TASK-0215 5a (RFC-0101 Phase 4): the render queue — the open driver's render pass replayed
  # with the render context, free lists and dataset built by the device; the blended quad's
  # four samples read back.
  "gpud: gpu render ok ("
  # TASK-0215 5c-2 P4d (RFC-0101 §7b): the compositor's pipeline library taken for the render
  # rungs' context (the boot rungs' fixture) — every entry accepted, its programs and our setup
  # programs placed, the kicks naming them.
  "gpud: gpu library ok (client=gpud"
  # TASK-0215 5b: dynamic geometry — three quads at positions and tints the device chose, the
  # per-draw blocks and stream records written by the device, each quad's centre read back
  # (drawn with the library's premultiplied layer since 5c-2 P4d).
  "gpud: gpu quads ok ("
  # TASK-0215 5c-1: a pass limited to its quad's area — two CPU sentinels outside it (one in
  # the quad's own tile, one far) kept, the quad's sample right, cheaper than the whole plane.
  "gpud: gpu area ok ("
  # TASK-0215 5c-2 P3c (ADR-0072): the compositor's layer compiled from WGSL by our toolchain
  # (resources/gpu/pipelines), replace and premultiplied — both samples right, the opaque layer
  # no slower a pixel than the stock stack's opaque fill.
  "gpud: gpu pipeline ok ("
  # TASK-0215 5c-3 P4b: the glass blur at windowd's other radii (8, 30, 40), each read against
  # its radius's formula.
  "gpud: gpu blur radii ok ("
  # TASK-0215 5c-3 P4b: a texture named at any texel — rectangles of a strip named 1, 2, 3, 4
  # and 8 texels past an aligned column, each read back at the texel its address names.
  "gpud: gpu texel offsets ok ("
  # TASK-0215 5c-3 P1: what a frame needs of a pass — draws of different pipelines and textures
  # in one pass, into two targets through their own end-of-tile programs; then passes through
  # rings that reuse lines once the timeline reached the pass that read them — every sample right.
  "gpud: gpu mixed ok ("
  # TASK-0215 5c-3 P4a: the mixed pass taken apart — six passes, each timed at the submit, the
  # geometry and the fragment stage (the draw count, the pipeline changes, a texture in the
  # display's memory, the GPU's idle).
  "gpud: gpu passes ("
  # TASK-0215 5c-3 P2: several contexts — the rungs' context torn down by the firmware's
  # cleanup, then two contexts of two clients drawing side by side through the same addresses
  # into their own memory, each refused the other's, both torn down with every page back.
  "gpud: gpu contexts ok ("
  # TASK-0215 5c-3 P2c: a fault stays in its context — the context whose pass writes an
  # address its space no longer maps is lost alone (refused by name, its lists rebuilt for the
  # firmware), the other draws beside and after it, a fresh context draws, every page back.
  "gpud: gpu containment ok ("
  # TASK-0215 5c-3 P3: windowd's own context, opened at windowd's request over IPC at the
  # highest priority with windowd's library (a moved VMO) — the sender checked, the context made
  # as the rungs' is, every entry placed; gpud holds no library of its own.
  "gpud: gpu library ok (client=windowd"
  # TASK-0215 5c-3 P4b, 5d: windowd's desktop drawn on the GPU in windowd's context — the frame
  # plan lowered for the board (glass blurred into its cache, the slot's pass), waited, flipped;
  # the board's display has no other drawing path (5d deleted the CPU composite: a present the
  # GPU does not draw is `gpud: FAIL dc present (`, never tolerated).
  "gpud: gpu desktop ok ("
  # TASK-0333 6b-2b (ADR-0078): that frame drawn from the split layout — the ring its own
  # contiguous object, the surfaces a lazy object entered page by page as the GPU sampled it.
  "gpud: layout split ok ("
  # TASK-0215 5c-4, 5d: the stock stack's gate scene (the wallpaper and a screen-sized glass at
  # quarter size) and a hover frame over the cached glass, drawn by windowd's executor — a
  # measurement until it meets the stock's 23.3 ms and 8.3 ms (`gpud: gpu gate scene ok (`; its
  # FAIL form is allow-listed with its cause: a pass's fragment job starts 12 ms after its
  # geometry job, cycles 38–42; carried to layer 8).
  # Block 2 (TASK-0328 U3, RFC-0099 §6): the host node and the on-board hub up through socd,
  # the DWC3 in host mode, the xHCI as measured on the stock system (version 1.10, two root
  # ports, 64 slots, 64-byte contexts, one scratchpad, line 125), the high-speed hub with its
  # five ports and TT think time on root port 1, the desk's keyboard (3434:0123) and the
  # mouse's receiver (046d:c53f) enumerated through it, hidrawd naming both.
  "init: usb host from tree ("
  "socd: bring-up /soc/storage-bus/usb@c0a00000 ok ("
  "socd: bring-up /soc/storage-bus/phy@c0a30000 ok ("
  "socd: bring-up /soc/storage-bus/phy@c0b10000 ok ("
  "socd: bring-up /usb-hub ok ("
  "xhcid: soc glue ok (host + hub up through socd)"
  "xhcid: dwc3 host ("
  "xhcid: usb2 phy ("
  "xhcid: ss phy pll ready ("
  "xhcid: controller ok (version=1.10 ports=2 slots=64 csz=64 scratch=1 irq=125)"
  "xhcid: ready (ports=2 connected="
  "xhcid: hub (slot=1 port=1 speed=high ports=5 ttt=3)"
  "xhcid: device enumerated (vid=3434 pid=0123 class=3 speed=full"
  "xhcid: hid boot interface (vid=3434 pid=0123 role=keyboard if=0 ep=0x81 mps=8 interval=1"
  "xhcid: device enumerated (vid=046d pid=c53f class=3 speed=full"
  "xhcid: hid boot interface (vid=046d pid=c53f role=mouse if=1 ep=0x82 mps=32 interval=1"
  "hidrawd: usb hid device (vid=3434 pid=0123 role=keyboard)"
  "hidrawd: usb hid device (vid=046d pid=c53f role=mouse)"
  # TASK-0138 P1/P2 (RFC-0105 §1, RFC-0130): the I2C controller's owner, the MAC's driver with
  # its address from the identity EEPROM, the MAC programmed after its own reset, the stack
  # attached, the link up, a lease from the desk's router. (The idle gate is judged on the
  # `emacd: stats (` line, the TCP rates by the operator's host-side measurement.)
  "i2cd: ready (buses="
  "emacd: device bound (irq="
  "emacd: mac from eeprom"
  # RFC-0134 (TASK-0377): what the MAC was left with, then its reset read back — before the
  # driver claims it and names a ring to it.
  "emacd: found ("
  "emacd: reset done ("
  # TASK-0331 P1: the group filter as read back from the MAC — every group frame passes it (the
  # hash function is not measured), the address filter is filter 1 only, never promiscuous.
  "emacd: rx filter (groups=all hash=ffff.ffff.ffff.ffff control=0x1"
  "emacd: ready"
  "net: emac up"
  "emacd: link up ("
  "net: dhcp bound "
  # TASK-0194 P1 (ADR-0108): the SoC's TRNG feeds rngd — startup test passed, generator seeded —
  # and the device key and statefs encryption have real entropy (their FAIL lines are no longer
  # allow-listed on the board).
  "rngd: trng up (startup ok)"
  "rngd: ready"
  "SELFTEST: rng entropy ok"
  "SELFTEST: device key persist ok"
  # TASK-0299 P2 (RFC-0131, ADR-0110): time-syncd reads the power chip's RTC through i2cd — after
  # a reset it carries the time (`rtc read (source=i2c)`, `walltime rtc ok`), after a power loss
  # it holds its reset value and is reported, never taken (`rtc unset`, `walltime rtc unset`);
  # network time from the lease's server (or the default) anchors or refines timed, and the RTC
  # is written once after it. `A||B` = either rung. The power chip's bus is the second one
  # (`i2cd: ready (buses=2)`, judged with the offsets in 3c).
  "time-syncd: ready"
  "timesync: rtc read (source=i2c)||timesync: rtc unset"
  "timed: walltime anchored"
  "timesync: anchored (sntp)"
  "timesync: check offset_us="
  "timesync: rtc written (readback ok)"
  "SELFTEST: walltime net ok"
  "SELFTEST: walltime rtc ok||SELFTEST: walltime rtc unset"
  "SELFTEST: time set denied ok"
  # ADR-0112 (TASK-0194 P2): fetchd waits on its request endpoint. What it fetched over Ethernet
  # is judged in 3d (an image built without the desk's lab endpoint says `skipped`).
  "fetchd: ready"
  # TASK-0139 (ADR-0111): the interface's switch is a settings key the stack follows — held
  # until the key's first value, then up; settingsd refuses the key to a sender without
  # `net.configure`; the shell got its event pair and heard the stack's first record (the
  # dropdown's "cable connected" and Settings' page are written by that event alone).
  "net: admin up"
  "SELFTEST: net config denied ok"
  "execd: app events pair granted svc=net"
  "apphost: net applied"
  # TASK-0248 P2 (ADR-0114, ADR-0115, RFC-0135): the page both SD hosts share has one owner, the
  # card behind the second host is the measured chip, its firmware runs and answers; both services
  # end and come back (their lines in order and the transport's counters: 3a').
  "init: sdio plane from tree (base="
  "sdhostd: ready (hosts=2 fn=1 id=024c:b852 "
  "wifid: firmware up (version="
  "wifid: radio up (paths=2 "
  "wifid: ready (first event ms="
  "sdhostd: stats (open=1 "
  "SELFTEST: wlan driver restart ok"
  # TASK-0249 P2: the radio listened on every channel the rules allow and lists who it heard.
  "wifid: scan done (n="
)
# Block 1's desktop (TASK-0251 P2a step 2): windowd granted the controller's framebuffer, the
# reveal switched the controller from the splash to it, windowd heard the reveal ack. Block 2's
# gate (TASK-0253B P4): a real USB HID event inside the harness's bounded wait, and the
# operator's ack that keyboard and mouse move the desktop.
ladder_visible=(
  "${ladder_headless[@]}"
  "gpud: framebuffer granted ("
  # TASK-0333 6e-4: the framebuffer lent to the compositor (and its context's buffers) charged
  # to it and taken by the memory authority.
  "gpud: gpu memory charged (client="
  "memd: gpu charge (client="
  "windowd: display mode from gpud ("
  "gpud: dc reveal flip ok ("
  "windowd: desktop revealed"
  # TASK-0251 P2a step 3c: the pointer is the controller's layer — armed and read back, and
  # windowd on the overlay path (moves are `OP_MOVE_CURSOR`, no present).
  "gpud: dc cursor layer ok ("
  "windowd: hw cursor on"
  "inputd: live pointer route on"
  "inputd: live keyboard route on"
  # RFC-0108 (TASK-0334): a 32-frame window on the GPU and a 16-input window in the
  # compositor, each judged — the operator's series fills both.
  "gpud: ux frame "
  "windowd: ux input "
  # RFC-0101 §8 (TASK-0216): the vertical blank is the frame clock and no present is drawn in
  # view — the interrupt served for a second, the first flip written inside the blank.
  "gpud: dc vblank ok ("
  "gpud: dc flip ok ("
  # TASK-0348 (RFC-0114, ADR-0092): the shell's surface is a buffer gpud made for it — bound in
  # windowd's GPU context, mapped by the app, read in place by the frame (no row copied).
  "gpud: surface alloc ok ("
  "apphost: surface mapped ("
  "windowd: compose copies=0 ("
  # TASK-0333 6e-2 (ADR-0086): the first app the operator opens reaches the memory authority
  # as a band — the lifecycle authority's push on the declared leg. (The kill drill never runs
  # on a board: it would end an app the operator is using; the QEMU lanes prove the chain.)
  "memd: band (pid="
)
acks_headless=()
# TASK-0074: every visual task ships an operator rung — the shell's first modal (power button
# → alert → ESC/Cancel → Confirm → system toast) is `modal`.
# TASK-0333 6d-2 (ADR-0083): the operator hides the focused app (Super+Ctrl+M), waits past the
# grace, brings it back — the app returns where it was, the shell smooth; the act lines are
# `windowd: minimize id=app` → `execd: freeze (pid=` → `abilitymgr: suspend (inst=` →
# `execd: thaw (pid=` (an ack without them is not given).
# TASK-0333 6e-1 (ADR-0086): the operator opens settings, goes to another section, closes the
# window (Super+Ctrl+W) and opens settings again — it comes back on that section; the act lines
# are `apphost: persist saved (` → `SELFTEST: app restore ok (` (an ack without them is not given).
# TASK-0346 (RFC-0113): the operator clicks into a text field — the caret blinks where the click
# landed — selects by mouse (drag, double click) and by keyboard (Shift+arrows, Ctrl+Shift+arrows),
# deletes a word, undoes, types on: `caret`, act lines `windowd: caret layer on` → `apphost: input
# session (` with `actions=` above 0 and no loss line — and no `windowd: layers over the frame
# bound` behind the caret line (the first cycle's caret was that dropped layer). Then Settings ›
# Allgemeine Verwaltung › Tastaturkurzbefehle — its window — every category tapped, closed with
# Fertig: `shortcuts`, act line `apphost: shortcuts listed (`.
acks_visible=("desktop" "typed" "pointer" "modal" "tile" "clipboard" "screenshot" "gpu-desktop" "lifecycle" "restore" "caret" "shortcuts")

case "$PROFILE" in
  board-headless) ladder=("${ladder_headless[@]}"); acks=("${acks_headless[@]}") ;;
  board-visible) ladder=("${ladder_visible[@]}"); acks=("${acks_visible[@]}") ;;
  *) err "unknown board profile: $PROFILE (board-headless|board-visible)"; exit 2 ;;
esac

# The host `nx`/`nexus-proof-manifest`: the OS RUSTFLAGS must not leak in.
pm_cli() {
  (cd "$ROOT" && env -u RUSTFLAGS -u CARGO_ENCODED_RUSTFLAGS cargo build -q --release -p nexus-proof-manifest) || return 1
  echo "$TARGET_ROOT/release/nexus-proof-manifest"
}

# ---- the live path: flash, boot, pull ------------------------------------------------------
if [ -z "$LOG" ]; then
  if [ "$FLASH" = 1 ]; then
    log "building the board image"
    "$ROOT/scripts/board-image.sh" >/dev/null || { err "board-image failed"; exit 2; }
    prompt "hold the download key (FDL) while resetting the board — download mode"
    log "flashing the plan"
    "$ROOT/scripts/board-flash.sh" --plan "$ROOT/build/board/bpi-f3/flash" --yes || { err "board-flash failed"; exit 2; }
    log "the board reboots into the eMMC (fastboot reboot)"
  else
    prompt "microSD out, reset: the board boots the eMMC"
  fi
  prompt "watch the user LED: it lights while the boot comes up and goes dark when the kernel's runtime starts (lit for good = stopped early; flicker = panic; the slow milestone ladder only with the deprecated /chosen/nexus,boot-led-ladder); when the desktop shows and a minute has passed, put the microSD in and reset — Enter when the stock system's green heartbeat shows"
  log "waiting for the stock system on adb (up to ${ADB_WAIT_S}s)"
  waited=0
  until [ "$(timeout 5 adb get-state 2>/dev/null)" = "device" ]; do
    sleep 5; waited=$((waited + 5))
    [ "$waited" -lt "$ADB_WAIT_S" ] || { err "no stock system on adb after ${ADB_WAIT_S}s"; exit 3; }
  done
  "$ROOT/scripts/board-log.sh" >/dev/null || { err "board-log failed (rc=$?)"; exit 2; }
  LOG="$ROOT/build/logs/latest-board/uart.log"
fi
[ -f "$LOG" ] || { err "no transcript at $LOG"; exit 2; }
log "judging $LOG as profile $PROFILE"

# ---- 1. the loader's banner: no banner, no boot ---------------------------------------------
grep -q "nxboot: platform=" "$LOG" || fail "no loader banner in the trace — the chain stopped before nxboot"

# ---- 2. the manifest's mirror check + surprise/forbidden lines --------------------------------
cli="$(pm_cli)" || { err "building nexus-proof-manifest failed"; exit 2; }
declared="$("$cli" list-markers --profile="$PROFILE" --manifest="$MANIFEST" --format=lines)"
# A rung `A||B` is present when either alternative is; each alternative must be declared.
rung_alternatives() { printf '%s\n' "${1//||/$'\n'}"; }
for m in "${ladder[@]}"; do
  while IFS= read -r alt; do
    grep -qF -- "$alt" <<<"$declared" || fail "ladder literal not declared in the manifest for $PROFILE: '$alt'"
  done < <(rung_alternatives "$m")
done
set +e
verify_out="$("$cli" verify-uart --profile="$PROFILE" --manifest="$MANIFEST" --uart="$LOG" 2>&1)"
verify_rc=$?
set -e
if [ "$verify_rc" != 0 ]; then
  printf '%s\n' "$verify_out" >&2
  fail "verify-uart reported violations"
fi

# ---- 3. the FAIL gate, as the QEMU harness keeps it ------------------------------------------
# The kernel's markers arrive behind its logger prefix (`[ERROR smp] KSELFTEST: … FAIL`); an
# anchor on the bare marker never saw them (26 board traces with `bkl budget FAIL` judged green,
# found 2026-10-10).
# RFC-0113: a key lost on the way (a sequence gap, a failed send, a key windowd could not hand on).
fail_re="^(\[[A-Z]+ [^]]*\] )?(K?SELFTEST): .* FAIL|^gpud: FAIL|^xhcid: FAIL|^emacd: FAIL|^sdhostd: FAIL|^wifid: FAIL|^init: FAIL plane|^inputd: FAIL (input gap|key send)|^WINDOWD: FAIL key input"
fail_lines="$(grep -aE "$fail_re" "$LOG" || true)"
for allow in "$ALLOW" "$ALLOW_BOARD"; do
  if [ -n "$fail_lines" ] && [ -f "$allow" ]; then
    fail_lines="$(printf '%s\n' "$fail_lines" | grep -vFf <(grep -v '^#' "$allow" | sed '/^[[:space:]]*$/d') || true)"
  fi
done
if [ -n "$fail_lines" ]; then
  printf '%s\n' "$fail_lines" | sort | uniq -c >&2
  fail "FAIL markers in the trace (not allow-listed in config/fail-marker-allow.txt or config/fail-marker-allow-board.txt)"
fi
tolerated="$(grep -aE "$fail_re" "$LOG" | grep -Ff <(grep -v '^#' "$ALLOW_BOARD" 2>/dev/null | sed '/^[[:space:]]*$/d') || true)"
[ -z "$tolerated" ] || log "known board reds tolerated (config/fail-marker-allow-board.txt): $(printf '%s\n' "$tolerated" | wc -l)"
# The lock budgets are time numbers and tolerated on the board; a stall is not a time number:
# a lock waited on until the kernel named its holder stays red whatever the allow list says.
lock_stalls="$(grep -ac 'KINIT: lock stall ' "$LOG" || true)"
stalls_counted="$(grep -a 'KINIT: lock classes (' "$LOG" | grep -o 'stalls=[0-9]*' | tail -n 1 | cut -d= -f2 || true)"
if [ "${lock_stalls:-0}" -gt 0 ] || [ "${stalls_counted:-0}" -gt 0 ]; then
  fail "lock stall in the trace (KINIT: lock stall lines=${lock_stalls:-0}, stalls=${stalls_counted:-0})"
fi

# ---- 3b. the net-lease chain (TASK-0138 P2): every link up's hops against their order and
# budgets (tools/nx/chains/net-lease.txt) — printed before the ladder, so a missing lease shows
# where it stopped and why; judged after it.
chain_rc=0
bash "$ROOT/scripts/check-net-lease-chain.sh" --log "$LOG" || chain_rc=$?

# ---- 4. the required ladder (presence, as the QEMU harness judges it) --------------------------
pos=0
prev="(start)"
for m in "${ladder[@]}"; do
  pos=$((pos + 1))
  grep -aFq -f <(rung_alternatives "$m") "$LOG" || fail "rung missing: '$m' (rung $pos of ${#ladder[@]}, last present: '$prev')"
  prev=$m
done
log "ladder complete: ${#ladder[@]} rungs present"
[ "$chain_rc" -eq 0 ] || fail "net-lease chain not complete (exit $chain_rc; the hop report above names the first divergence)"

# RFC-0134 (TASK-0377 P2): an image built with `NEXUS_LAB_BULK_ADDR` ends the MAC's driver while
# the desk streams to it (`nx lab bulk --listen <desk>:12500`) and must take it back: the seven
# steps in order. `skipped` = the desk's peer was not reached; nothing was ended or proven.
if grep -aFq "SELFTEST: net driver kill skipped" "$LOG"; then
  fail "the net driver was not ended: no stream from the desk (nx lab bulk on port 12500?)"
elif grep -aFq "emacd: selftest crash requested (" "$LOG"; then
  bash "$ROOT/scripts/check-net-restart.sh" --driver emacd --log "$LOG" \
    || fail "the net driver did not come back as RFC-0134 says (the steps above)"
fi

# ---- 3a. the network's speed (TASK-0249 P0): the same image reads it against the same peer before
# the kill. A reading that is not whole is red; a rate under the target (80 % of the stock system's
# on the same path) is said by the tool and stays green (best effort).
if grep -aFq "SELFTEST: net perf " "$LOG"; then
  "$ROOT/target/debug/nx" net perf "$LOG" --check \
    || fail "the network's speed was not read (the lines above)"
else
  log "net: perf not read — the image carries no desk address (NEXUS_LAB_BULK_ADDR)"
fi

# ---- 3a0. the storage's speed (TASK-0318 P1): the block service's own figures and one file through
# the user's file system. A reading that is not whole is red; a rate under the target (80 % of the
# stock system's on the same medium) is said by the tool and stays green (best effort).
"$ROOT/target/debug/nx" disk perf "$LOG" --check \
  || fail "the storage's speed was not read (the lines above)"

# ---- 3a'. the WiFi chip behind the SD host service (TASK-0248 P2): the transport's counters at the
# chip's first answer, and both services ended by the harness and back. `WLAN_EXPECT=joined` for a
# cycle in which a network is joined or known (TASK-0249 P3): a log without the join and an address
# over it is red then.
wlan_args=(--log "$LOG")
[ "${WLAN_EXPECT:-}" = joined ] && wlan_args+=(--joined)
bash "$ROOT/scripts/check-wlan.sh" "${wlan_args[@]}" \
  || fail "the WiFi chip did not start or come back as RFC-0135 says, or no network was joined (the steps above)"

# ---- 3b'. the network's state as the stack last said it (TASK-0139): `nx net status` over the
# stack's `net: state` lines. The board ends bound, switched on; a line the tool cannot parse is
# a drift between the stack and its one decoder. NET_EXPECT overrides the state for a cycle that
# ends with the switch off or the cable out (`NET_EXPECT=down`).
if [ -x "$ROOT/target/debug/nx" ]; then
  "$ROOT/target/debug/nx" net status "$LOG" --check --expect "${NET_EXPECT:-bound}" \
    || fail "nx net status: the stack's last state is not '${NET_EXPECT:-bound}' (or a state line does not parse)"
else
  log "nx net status skipped: target/debug/nx is not built"
fi

# ---- 3c. time (TASK-0299 P2): the power chip's bus up, which boot this was, the offsets -------
# The board's tree enables two controllers (the EEPROM's and the power chip's); a bus that
# failed is named `i2cd: bus 0x… FAIL (step=…)` and is not counted. The offsets are a target
# (|offset| < 100 ms, best effort): reported, never a FAIL.
grep -aFq "i2cd: ready (buses=2)" "$LOG" \
  || fail "i2cd drives fewer than the tree's two controllers: $(grep -aE '^i2cd: (ready|bus )' "$LOG" | tr '\n' ' ')"
if grep -aFq "timesync: rtc unset" "$LOG"; then
  log "time: boot A — the RTC held its reset value (power loss), network time anchored timed"
else
  log "time: boot B — the RTC carried the time across the reset"
fi
offsets="$(grep -aoE 'timesync: check offset_us=-?[0-9]+' "$LOG" | sed 's/.*=//' | tr '\n' ' ')"
worst="$(for n in $offsets; do echo "${n#-}"; done | sort -n | tail -1)"
log "time: offsets_us=[${offsets% }] worst=${worst:-none} (target < 100000, best effort)"

# ---- 3d. TLS over Ethernet (TASK-0194 P2, ADR-0112): fetchd against the desk's lab server -------
# An image built with `NEXUS_LAB_TLS_ADDR` fetches once per leaf key type and must refuse four
# certificates, each by its label; one built without it says `skipped` and proves nothing here
# (said, never counted as ok). The handshake times are a target (<= 1000 ms, best effort).
if grep -aFq "SELFTEST: tls fetch skipped (no lab endpoint)" "$LOG"; then
  log "tls: skipped — the image carries no lab endpoint (no TLS proof in this cycle)"
else
  for m in \
    "fetchd: trust loaded (roots=1 pins=7)" \
    "SELFTEST: tls fetch ecdsa ok" \
    "SELFTEST: tls fetch ed25519 ok" \
    "SELFTEST: tls fetch rsa ok" \
    "SELFTEST: tls reject bad_chain ok" \
    "SELFTEST: tls reject name_mismatch ok" \
    "SELFTEST: tls reject expired ok" \
    "SELFTEST: tls reject unpinned ok"; do
    grep -aFq "$m" "$LOG" \
      || fail "tls: '$m' missing; fetchd said: $(grep -aE '^fetchd: ' "$LOG" | tr '\n' ';')"
  done
  if grep -aE "^fetchd: " "$LOG" | grep -aEq "lab\.test|https?:|[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+"; then
    fail "tls: a fetchd line names a host, an address or a URL"
  fi
  handshakes="$(grep -aoE 'fetchd: get ok \(.*handshake_ms=[0-9]+' "$LOG" | sed 's/.*=//' | tr '\n' ' ')"
  log "tls: 3 fetches, 4 refusals; handshake_ms=[${handshakes% }] in the order ecdsa ed25519 rsa (target <= 1000, best effort)"
fi

# ---- 3e. the bus on the real link (TASK-0331 P1, RFC-0128 Proof): the desk's lab peer ------------
# An image built with `NEXUS_LAB_BUS_PEER` and its remote overlay (`just lab-peer env`) runs the
# real-link ladder against `just lab-peer run` on the desk; one built without says `skipped` and
# proves nothing here (said, never counted as ok). The verdict is `nx lab peer judge`: the board's
# lines and the desk's summary must describe THIS boot (the lab peer's id, the run's trace id, the
# stranger's id, 262144 verified bytes each way). It prints "match"/"missing" and counts — never
# an id or an address — and this section adds none.
BUS_SUMMARY="${NEXUS_LAB_BUS_SUMMARY:-$ROOT/build/lab/bus/summary.json}"
if grep -aFq "SELFTEST: bus real link skipped (no lab peer)" "$LOG"; then
  log "bus: skipped — the image names no lab peer (no two-device proof in this cycle)"
else
  [ -x "$ROOT/target/debug/nx" ] \
    || fail "bus: target/debug/nx is not built (cargo build -p nx) — the real-link proof has no judge"
  set +e
  bus_out="$("$ROOT/target/debug/nx" lab peer judge --log "$LOG" --summary "$BUS_SUMMARY" 2>&1)"
  bus_rc=$?
  set -e
  if [ "$bus_rc" != 0 ]; then
    printf '%s\n' "$bus_out" >&2
    fail "bus: the real-link proof failed; the trace holds $(grep -acE 'dsoftbusd: ' "$LOG") dsoftbusd lines and $(grep -acE 'SELFTEST: (bus|quic|mux) ' "$LOG") selftest lines of the step"
  fi
  log "$bus_out"
fi

# ---- 5. operator-acked markers (board-visible) ---------------------------------------------------
for name in "${acks[@]}"; do
  if grep -q "^board-visual: $name\$" "$LOG"; then
    continue
  fi
  if [ "$LOG" != "$ROOT/build/logs/latest-board/uart.log" ] && [ "$LOG" != "$(readlink -f "$ROOT/build/logs/latest-board/uart.log" 2>/dev/null)" ]; then
    fail "operator marker missing in the capture: board-visual: $name"
  fi
  prompt "look at the monitor: is the desktop of THIS boot showing (board-visual: $name)? Enter = yes, q = no"
  "$ROOT/scripts/board-ack.sh" "$name" >/dev/null || fail "board-ack refused '$name'"
done

printf '\033[1;32m[PASS]\033[0m %s: %d rungs, %d operator marker(s), no FAIL marker, manifest clean (%s)\n' \
  "$PROFILE" "${#ladder[@]}" "${#acks[@]}" "$LOG"
