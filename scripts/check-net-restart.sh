#!/usr/bin/env bash
# Copyright 2026 Open Nexus OS Contributors
# SPDX-License-Identifier: Apache-2.0
#
# CONTEXT: The network driver ended with its device running, and back (RFC-0134, TASK-0377 P2),
#          against a UART log. Seven steps, each the cause of the next: the driver is asked to end
#          while its device runs; the kernel says the device has no steward; init learns of the
#          death; the new driver says what it found the device doing; the kernel says what its
#          claim freed; the driver is attached a second time; the harness's transfer arrived
#          whole. init's own `service restarted` line has no place in that order — init resumes
#          the new process before it prints it — so it is asked for once, anywhere after the kill.
# OWNERS: @runtime @drivers
# STATUS: Functional
# API_STABILITY: Unstable
# TEST_COVERAGE: --self-test (two good interleavings; a device found quiet; nothing freed; a
#          transfer that ended before the restart; init never said it restarted; two kills; no kill)
#
# Usage: check-net-restart.sh --driver virtionetd|emacd [--log <uart.log>] [--self-test]
# Exit:  0 the driver came back as the contract says · 1 a step failed · 2 usage

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LOG="$ROOT/build/logs/latest/uart.log"
DRIVER="virtionetd"
SELF_TEST=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --log) LOG="$2"; shift 2 ;;
    --driver) DRIVER="$2"; shift 2 ;;
    --self-test) SELF_TEST=1; shift ;;
    *) echo "usage: $0 --driver virtionetd|emacd [--log <uart.log>] [--self-test]" >&2; exit 2 ;;
  esac
done
case "$DRIVER" in
  virtionetd|emacd) ;;
  *) echo "usage: $0 --driver virtionetd|emacd" >&2; exit 2 ;;
esac

check() {
  local log="$1" driver="$2"
  local up="net: virtio-net up"
  [[ "$driver" == "emacd" ]] && up="net: emac up"
  awk -v driver="$driver" -v up="$up" '
    function num(line, key,   v) {
      # The whole key only: `rx=` must not match inside another one.
      if (match(line, "[( ]" key "=[^ )]+")) { v = substr(line, RSTART + 1, RLENGTH - 1); sub(/^[^=]*=/, "", v); return v }
      return ""
    }
    # Bit 2 of the status register (DRIVER_OK), from its hex digits: the low digit decides.
    function driver_ok(hex,   d) { d = tolower(substr(hex, length(hex), 1)); return index("4567cdef", d) > 0 }
    function step(want, line) {
      if (at != want) { fail(line " came as step " want ", expected step " at " next") }
      at = want + 1; print "  " line
    }
    function fail(msg) { fails++; print "  [FAIL] " msg }
    BEGIN { at = 1 }
    { line = $0; sub(/\r$/, "", line) }
    index(line, driver ": selftest crash requested (") {
      kills++
      if (kills > 1) { fail("a second kill: " line); next }
      step(1, line)
      if (num(line, "running") != "1") { fail("the device did not run when its driver ended") }
      if (num(line, "rx") + 0 < 1) { fail("no frame had been received: the kill was not under traffic") }
      next
    }
    kills != 1 { next }
    dev == "" && index(line, "KINIT: device orphaned (dev=") {
      dev = num(line, "dev"); step(2, line); next
    }
    index(line, "init: service exit name=" driver " ") { step(3, line); next }
    index(line, driver ": found (") {
      step(4, line)
      if (driver == "emacd" ? num(line, "running") != "1" : !driver_ok(num(line, "status"))) {
        fail("the new driver found its device quiet: something stopped it before the claim")
      }
      next
    }
    dev != "" && index(line, "KINIT: device claim (dev=" dev " ") {
      step(5, line)
      if (num(line, "freed") + 0 < 1 || num(line, "objects") + 0 < 1) { fail("the claim freed nothing: the dead driver had named memory") }
      next
    }
    line == up { step(6, line); next }
    index(line, "init: service restarted name=" driver " ") { restarted++; print "  " line; next }
    index(line, "SELFTEST: net driver restart ok (") { step(7, line); next }
    END {
      if (kills == 0) { fail("the driver was never asked to end") }
      else if (at != 8) { fail("the run ends before step " at " of 7 (1 kill, 2 orphaned, 3 exit seen, 4 found, 5 claim, 6 up, 7 transfer whole)") }
      if (kills && restarted != 1) { fail("init said " restarted + 0 " restarts of " driver ", want 1") }
      printf "[%s] net-restart: %s\n", fails ? "FAIL" : "PASS", driver
      exit fails ? 1 : 0
    }
  ' "$log"
}

self_test() {
  local dir; dir="$(mktemp -d)"; trap 'rm -rf "$dir"' RETURN
  cat >"$dir/good.log" <<'EOF'
[INFO mm] KINIT: device claim (dev=7 pid=82 freed=0 objects=0)
virtionetd: found (status=0x0)
net: virtio-net up
virtionetd: selftest crash requested (running=1 rx=812)
[INFO mm] KINIT: device orphaned (dev=7 pid=82)
init: service exit name=virtionetd reason=error code=0x0000000000000065
virtionetd: found (status=0xf)
[INFO mm] KINIT: device claim (dev=7 pid=144 freed=16384 objects=2)
init: service restarted name=virtionetd pid=0x0000000000000090
net: virtio-net up
SELFTEST: net driver restart ok (bytes=8388608 gap_ms=900 restarts=1)
EOF
  # init prints its line before the new driver runs: as good.
  { sed -n '1,6p' "$dir/good.log"; sed -n '9p' "$dir/good.log"; sed -n '7,8p;10,11p' "$dir/good.log"; } >"$dir/good2.log"
  sed -e 's/status=0xf/status=0x0/' "$dir/good.log" >"$dir/quiet.log"
  sed -e 's/freed=16384 objects=2/freed=0 objects=0/' "$dir/good.log" >"$dir/leak.log"
  { sed -n '1,5p' "$dir/good.log"; sed -n '11p' "$dir/good.log"; sed -n '6,10p' "$dir/good.log"; } >"$dir/early.log"
  grep -v 'service restarted' "$dir/good.log" >"$dir/unsaid.log"
  { cat "$dir/good.log"; grep 'crash requested' "$dir/good.log"; } >"$dir/twice.log"
  grep -v 'crash requested' "$dir/good.log" >"$dir/none.log"
  local rc name
  for name in good good2; do
    check "$dir/$name.log" virtionetd >/dev/null || { echo "[self-test] $name was refused" >&2; return 1; }
  done
  for name in quiet leak early unsaid twice none; do
    rc=0; check "$dir/$name.log" virtionetd >/dev/null || rc=$?
    [[ $rc -eq 1 ]] || { echo "[self-test] $name: exit $rc, want 1" >&2; return 1; }
  done
  echo "[self-test] net-restart checker ok"
}

self_test || exit 2
[[ $SELF_TEST -eq 1 ]] && exit 0
[[ -f "$LOG" ]] || { echo "[ERROR] no log: $LOG" >&2; exit 2; }
check "$LOG" "$DRIVER"
