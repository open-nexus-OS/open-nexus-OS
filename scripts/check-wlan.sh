#!/usr/bin/env bash
# Copyright 2026 Open Nexus OS Contributors
# SPDX-License-Identifier: Apache-2.0
#
# CONTEXT: The WiFi chip behind the SD host service (TASK-0248 P2, RFC-0135), against a UART log.
#          START: the transport's counters at the chip's first answer — at most one notify in four
#          operations, the controller's line used, no wait in place beyond its bound — and the time
#          to that answer beside the stock system's (a target, reported). RETURN: the harness ends
#          `wifid` twice, then `sdhostd`; each end is followed by the lines it causes, in order: a
#          dead `wifid` comes back over a chip that starts again; a dead `sdhostd` leaves a device
#          without a steward, takes `wifid` with it, and the next one's claim frees what the dead
#          one had named. init says exactly these restarts.
# OWNERS: @runtime @drivers
# STATUS: Functional
# API_STABILITY: Unstable
# TEST_COVERAGE: --self-test (a good log, two orders of init's lines; too many notifies; a wait
#          beyond its bound; a claim that freed nothing; a driver that never came back; a restart
#          init did not say; one kill only)
#
# Usage: check-wlan.sh [--log <uart.log>] [--self-test]
# Exit:  0 as the contract says · 1 a check failed · 2 usage

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LOG="$ROOT/build/logs/latest/uart.log"
SELF_TEST=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --log) LOG="$2"; shift 2 ;;
    --self-test) SELF_TEST=1; shift ;;
    *) echo "usage: $0 [--log <uart.log>] [--self-test]" >&2; exit 2 ;;
  esac
done

check() {
  awk '
    function num(line, key,   v) {
      if (match(line, "[( ]" key "=[^ )]+")) { v = substr(line, RSTART + 1, RLENGTH - 1); sub(/^[^=]*=/, "", v); return v }
      return ""
    }
    function fail(msg) { fails++; print "  [FAIL] " msg }
    # The steps of one kill, in order.
    function step(want, line) {
      if (at != want) { fail("kill " kills ": out of order (step " want ", expected " at "): " line) }
      at = want + 1; print "  " line
    }
    function closed() { if (kills && at != last + 1) { fail("kill " kills " of " victim ": the log ends before step " at " of " last) } }
    BEGIN {
      # The stock system: 1244 ms from the driver'"'"'s start to the first event; the target is 120 %.
      target = 1493
      # The longest wait in place the transport allows (RFC-0135).
      look = 20
    }
    { line = $0; sub(/\r$/, "", line) }
    index(line, "sdhostd: stats (open=1 ") && !started {
      started = 1; print "  " line
      ops = num(line, "ops") + 0; notes = num(line, "notify_in") + num(line, "notify_out")
      if (ops < 1) { fail("no operation ran") }
      if (4 * notes > ops) { fail("more than one notify in four operations: " notes " for " ops) }
      if (num(line, "irq") + 0 < 1) { fail("the controller'"'"'s line never fired") }
      if (num(line, "look_max_us") + 0 > look) { fail("a wait in place took longer than " look " us") }
      if (num(line, "refused") + 0 > 0) { fail("operations were refused") }
      next
    }
    index(line, "wifid: ready (first event ms=") && !kills {
      ms = num(line, "ms") + 0; print "  " line
      if (ms > target) { print "  [note] the first event came after " ms " ms (target " target ", best effort)" }
      next
    }
    index(line, "wifid: selftest crash requested (") {
      closed(); kills++; of_chip++; victim = "wifid"; last = 4; at = 1; step(1, line)
      if (num(line, "running") != "1") { fail("the chip did not run when its driver ended") }
      next
    }
    index(line, "sdhostd: selftest crash requested (") {
      closed(); kills++; of_host++; victim = "sdhostd"; last = 6; at = 1; step(1, line)
      if (num(line, "open") != "1") { fail("no session was open when the host service ended") }
      next
    }
    !kills { next }
    index(line, "init: service restarted name=wifid ") { back_chip++; next }
    index(line, "init: service restarted name=sdhostd ") { back_host++; next }
    victim == "wifid" && index(line, "init: service exit name=wifid ") { step(2, line); next }
    victim == "wifid" && index(line, "wifid: firmware up (") { step(3, line); next }
    victim == "wifid" && index(line, "wifid: ready (") { step(4, line); next }
    victim == "sdhostd" && at == 2 && index(line, "KINIT: device orphaned (dev=") { dev = num(line, "dev"); step(2, line); next }
    victim == "sdhostd" && dev != "" && index(line, "KINIT: device claim (dev=" dev " ") {
      step(3, line)
      if (num(line, "freed") + 0 < 1 || num(line, "objects") + 0 < 1) { fail("the claim freed nothing: the dead service had named memory") }
      next
    }
    victim == "sdhostd" && index(line, "sdhostd: ready (") { step(4, line); next }
    victim == "sdhostd" && index(line, "wifid: firmware up (") { step(5, line); next }
    victim == "sdhostd" && index(line, "wifid: ready (") { step(6, line); next }
    # Beside the order: it follows the death at once, or behind the kernel'"'"'s and init'"'"'s own lines.
    victim == "sdhostd" && index(line, "wifid: ends (the bus is gone)") { ended++; print "  " line; next }
    END {
      if (!started) { fail("no counters: the chip never answered") }
      closed()
      if (of_chip != 2 || of_host != 1) { fail("kills: " of_chip + 0 " of wifid, " of_host + 0 " of sdhostd, want 2 and 1") }
      if (ended != 1) { fail("wifid did not end with the host service (" ended + 0 " lines, want 1)") }
      if (back_chip != 3 || back_host != 1) { fail("init said " back_chip + 0 " restarts of wifid and " back_host + 0 " of sdhostd, want 3 and 1") }
      printf "[%s] wlan\n", fails ? "FAIL" : "PASS"
      exit fails ? 1 : 0
    }
  ' "$1"
}

self_test() {
  local dir; dir="$(mktemp -d)"; trap 'rm -rf "$dir"' RETURN
  cat >"$dir/good.log" <<'EOF'
[INFO mm] KINIT: device claim (dev=9 pid=60 freed=0 objects=0)
sdhostd: ready (hosts=2 fn=1 id=024c:b852 mode=High-1v8 mhz=46)
wifid: firmware up (version=0.29.29.19 cut=1 ms=640)
wifid: ready (first event ms=642)
sdhostd: stats (open=1 ops=9000 seqs=200 notify_in=190 notify_out=200 irq=400 card_irq=1 looks=8000 look_ns=6000 look_max_us=19 slept=400 failed=0 refused=0)
wifid: selftest crash requested (running=1 rx=1)
init: service exit name=wifid reason=error code=0x0000000000000065
init: service restarted name=wifid pid=0x0000000000000070
wifid: firmware up (version=0.29.29.19 cut=1 ms=700)
wifid: ready (first event ms=702)
wifid: selftest crash requested (running=1 rx=1)
init: service exit name=wifid reason=error code=0x0000000000000065
wifid: firmware up (version=0.29.29.19 cut=1 ms=700)
init: service restarted name=wifid pid=0x0000000000000071
wifid: ready (first event ms=702)
sdhostd: selftest crash requested (open=1 ops=9100)
[INFO mm] KINIT: device orphaned (dev=9 pid=60)
wifid: ends (the bus is gone)
init: service exit name=sdhostd reason=error code=0x0000000000000065
[INFO mm] KINIT: device claim (dev=9 pid=74 freed=2166784 objects=2)
init: service restarted name=sdhostd pid=0x0000000000000074
sdhostd: ready (hosts=2 fn=1 id=024c:b852 mode=High-1v8 mhz=46)
init: service restarted name=wifid pid=0x0000000000000075
wifid: firmware up (version=0.29.29.19 cut=1 ms=700)
wifid: ready (first event ms=702)
EOF
  # wifid may see the end before the kernel's line is out.
  awk 'NR==17{held=$0;next} {print} NR==18{print held}' "$dir/good.log" >"$dir/good2.log"
  sed 's/notify_in=190/notify_in=2900/' "$dir/good.log" >"$dir/notifies.log"
  sed 's/look_max_us=19/look_max_us=210/' "$dir/good.log" >"$dir/look.log"
  sed 's/freed=2166784 objects=2/freed=0 objects=0/' "$dir/good.log" >"$dir/leak.log"
  sed '$d' "$dir/good.log" >"$dir/never.log"
  sed '/restarted name=sdhostd/d' "$dir/good.log" >"$dir/unsaid.log"
  sed '/sdhostd: selftest/,$d' "$dir/good.log" >"$dir/one.log"
  local rc name
  for name in good good2; do
    check "$dir/$name.log" >/dev/null || { echo "[self-test] $name was refused" >&2; return 1; }
  done
  for name in notifies look leak never unsaid one; do
    rc=0; check "$dir/$name.log" >/dev/null || rc=$?
    [[ $rc -eq 1 ]] || { echo "[self-test] $name: exit $rc, want 1" >&2; return 1; }
  done
  echo "[self-test] wlan checker ok"
}

if [[ $SELF_TEST -eq 1 ]]; then
  self_test
  exit 0
fi
[[ -f "$LOG" ]] || { echo "[wlan] no log: $LOG" >&2; exit 2; }
check "$LOG"
