#!/usr/bin/env bash
# Copyright 2026 Open Nexus OS Contributors
# SPDX-License-Identifier: Apache-2.0
#
# CONTEXT: The WiFi chip behind the SD host service (TASK-0248 P2, RFC-0135), against a UART log.
#          START: the transport's counters at the chip's first answer — at most one notify in four
#          operations, the controller's line used, waits in place within their bound — and the time
#          to that answer beside the stock system's (a target, reported). RETURN: the harness ends
#          `wifid` twice, then `sdhostd`; each end is followed by the lines it causes, in order: a
#          dead `wifid` comes back over a chip that starts again; a dead `sdhostd` leaves a device
#          without a steward, takes `wifid` with it, and the next one's claim frees what the dead
#          one had named. init says exactly these restarts. SCAN (TASK-0249 P2): the radio came up,
#          no scan was given up, one heard a network, and no line of `wifid` holds an address; the
#          time over all channels stands beside the stock system's (a target, reported). JOIN
#          (TASK-0249 P3): the time from the wish to a network and to an address over it; with
#          `--joined` a log without both is red.
# OWNERS: @runtime @drivers
# STATUS: Functional
# API_STABILITY: Unstable
# TEST_COVERAGE: --self-test (a good log, two orders of init's lines; too many notifies; a wait
#          beyond its bound; a claim that freed nothing; a driver that never came back; a restart
#          init did not say; one kill only; no scan, one that heard nothing, one given up; an address)
#
# Usage: check-wlan.sh [--log <uart.log>] [--joined] [--self-test]
# Exit:  0 as the contract says · 1 a check failed · 2 usage

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LOG="$ROOT/build/logs/latest/uart.log"
SELF_TEST=0
JOINED=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --log) LOG="$2"; shift 2 ;;
    --joined) JOINED=1; shift ;;
    --self-test) SELF_TEST=1; shift ;;
    *) echo "usage: $0 [--log <uart.log>] [--joined] [--self-test]" >&2; exit 2 ;;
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
      # The stock system: 4352 ms over all channels; again 120 %.
      scan_target = 5222
      # The stock system: 818 ms from the wish to the address; the target is 150 %.
      join_target = 1227
    }
    { line = $0; sub(/\r$/, "", line) }
    # What identifies a device has no place in a log.
    index(line, "wifid: ") && line ~ /[0-9a-fA-F][0-9a-fA-F](:[0-9a-fA-F][0-9a-fA-F])(:[0-9a-fA-F][0-9a-fA-F])(:[0-9a-fA-F][0-9a-fA-F])/ {
      fail("wifid names an address (line " NR ")"); next
    }
    index(line, "sdhostd: stats (open=1 ") && !started {
      started = 1; print "  " line
      ops = num(line, "ops") + 0; notes = num(line, "notify_in") + num(line, "notify_out")
      if (ops < 1) { fail("no operation ran") }
      if (4 * notes > ops) { fail("more than one notify in four operations: " notes " for " ops) }
      if (num(line, "irq") + 0 < 1) { fail("the controller'"'"'s line never fired") }
      # A look ends itself at its bound and sleeps: one that took longer was off the processor
      # (measured on the board: 20, 87 and 1779 us, once each). A bound that does not hold shows
      # in the mean, or in nobody ever sleeping.
      if (num(line, "look_ns") + 0 > look * 1000) { fail("the waits in place took longer than " look " us in the mean") }
      if (num(line, "slept") + 0 < 1) { fail("no wait ever slept") }
      if (num(line, "look_max_us") + 0 > look) { print "  [note] one wait in place lasted " num(line, "look_max_us") " us: its thread was off the processor" }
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
    # The radio: beside the kills, each start of the driver scans.
    index(line, "wifid: radio up (") && !radio { radio = 1; print "  " line; next }
    index(line, "wifid: scan done (") {
      if (!scans++) { print "  " line }
      ms = num(line, "ms") + 0; heard += num(line, "n"); radar += num(line, "radar")
      if (num(line, "stops") + 0 < 1) { fail("a scan without a stop: " line) }
      if (ms > scan_target && !slow++) { print "  [note] a scan took " ms " ms (target " scan_target ", best effort)" }
      next
    }
    index(line, "wifid: scan failed (") { fail("the firmware gave a scan up: " line); next }
    index(line, "wifid: scan heard (") { if (scans == 1) { print "  " line } next }
    # A network: the driver'"'"'s own time to it, then the stack'"'"'s from the link to the address.
    index(line, "wifid: join failed (") { print "  [note] " line; next }
    index(line, "wifid: joined (ms=") { joins++; joined = num(line, "ms") + 0; next }
    index(line, "netstackd: chain N1 link up ") && index(line, " if=1") { up = num(line, "t_us") + 0; next }
    index(line, "netstackd: chain N6 bound ") && index(line, " if=1") && joined != "" {
      leases++; ms = joined + int((num(line, "t_us") - up) / 1000)
      print "  a network joined in " joined " ms, an address over it after " ms " ms"
      if (ms > join_target) { print "  [note] the target is " join_target " ms, best effort" }
      joined = ""; next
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
      if (!radio) { fail("the radio never came up") }
      if (!scans) { fail("no scan ended") }
      # The board stands on a desk with a network in reach.
      if (scans && !heard) { fail("no scan heard a network") }
      if (scans) { print "  scans=" scans " networks=" heard + 0 " on radar channels=" radar + 0 " (sums)" }
      if (want_joined && !leases) { fail(joins ? "the network joined gave no address" : "no network was joined") }
      closed()
      if (of_chip != 2 || of_host != 1) { fail("kills: " of_chip + 0 " of wifid, " of_host + 0 " of sdhostd, want 2 and 1") }
      if (ended != 1) { fail("wifid did not end with the host service (" ended + 0 " lines, want 1)") }
      if (back_chip != 3 || back_host != 1) { fail("init said " back_chip + 0 " restarts of wifid and " back_host + 0 " of sdhostd, want 3 and 1") }
      printf "[%s] wlan\n", fails ? "FAIL" : "PASS"
      exit fails ? 1 : 0
    }
  ' want_joined="${2:-0}" "$1"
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
wifid: radio up (paths=2 no-balance=0 no-predistortion=0 ms=900)
wifid: ready (first event ms=902)
wifid: scan done (n=3 bands=2 ms=4700 points=5 radar=1 stops=38)
wifid: scan heard (band=2 ch=6 dbm=-60)
wifid: scan heard (band=5 ch=100 dbm=-50)
EOF
  # wifid may see the end before the kernel's line is out.
  awk 'NR==17{held=$0;next} {print} NR==18{print held}' "$dir/good.log" >"$dir/good2.log"
  sed 's/notify_in=190/notify_in=2900/' "$dir/good.log" >"$dir/notifies.log"
  sed 's/look_max_us=19/look_max_us=1779/' "$dir/good.log" >"$dir/good3.log"
  sed 's/look_ns=6000/look_ns=21000/' "$dir/good.log" >"$dir/look.log"
  sed 's/slept=400/slept=0/' "$dir/good.log" >"$dir/awake.log"
  sed 's/freed=2166784 objects=2/freed=0 objects=0/' "$dir/good.log" >"$dir/leak.log"
  sed '/first event ms=902/d' "$dir/good.log" >"$dir/never.log"
  sed '/restarted name=sdhostd/d' "$dir/good.log" >"$dir/unsaid.log"
  sed '/sdhostd: selftest/,$d' "$dir/good.log" >"$dir/one.log"
  sed '/wifid: scan done/d' "$dir/good.log" >"$dir/silent.log"
  sed 's/scan done (n=3 bands=2/scan done (n=0 bands=0/' "$dir/good.log" >"$dir/deaf.log"
  sed 's/scan done (n=3 bands=2/scan failed (stops=9/' "$dir/good.log" >"$dir/broke.log"
  sed 's/heard (band=2/heard (at=02:00:00:00:00:01 band=2/' "$dir/good.log" >"$dir/names.log"
  local rc name
  for name in good good2 good3; do
    check "$dir/$name.log" >/dev/null || { echo "[self-test] $name was refused" >&2; return 1; }
  done
  for name in notifies look awake leak never unsaid one silent deaf broke names; do
    rc=0; check "$dir/$name.log" >/dev/null || rc=$?
    [[ $rc -eq 1 ]] || { echo "[self-test] $name: exit $rc, want 1" >&2; return 1; }
  done
  # A network joined and its address; without either only when nobody asked for one.
  { cat "$dir/good.log"; cat <<'EOF'
wifid: join (sec=wpa2 band=5 dfs=1)
wifid: joined (ms=210)
netstackd: chain N1 link up t_us=53203000 if=1
netstackd: chain N6 bound t_us=53230000 if=1
EOF
  } >"$dir/joined.log"
  sed '/chain N6/d' "$dir/joined.log" >"$dir/noaddress.log"
  check "$dir/joined.log" 1 | grep -qF "an address over it after 237 ms" \
    || { echo "[self-test] a joined network was refused" >&2; return 1; }
  for name in good noaddress; do
    rc=0; check "$dir/$name.log" 1 >/dev/null || rc=$?
    [[ $rc -eq 1 ]] || { echo "[self-test] $name --joined: exit $rc, want 1" >&2; return 1; }
  done
  echo "[self-test] wlan checker ok"
}

if [[ $SELF_TEST -eq 1 ]]; then
  self_test
  exit 0
fi
[[ -f "$LOG" ]] || { echo "[wlan] no log: $LOG" >&2; exit 2; }
check "$LOG" "$JOINED"
