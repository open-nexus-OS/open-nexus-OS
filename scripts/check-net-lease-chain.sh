#!/usr/bin/env bash
# Copyright 2026 Open Nexus OS Contributors
# SPDX-License-Identifier: Apache-2.0
#
# CONTEXT: The net-lease chain against a UART log (TASK-0138 P2): every link up's segment is
#          walked hop by hop — N1 link up, N2 a DHCP frame handed to the ring, N3 the driver
#          sent it, N4 the driver received the answer, N5 the stack read it, N6 bound — against
#          the order and the budgets of tools/nx/chains/net-lease.txt. Prints every hop with
#          its time, then the first divergence of each segment.
# OWNERS: @runtime
# STATUS: Experimental
# API_STABILITY: Unstable
# TEST_COVERAGE: --self-test (a bound chain, a stale-xid chain, a lost frame, a frame past the
#                driver's window, a restarted driver, no chain)
#
# Usage: check-net-lease-chain.sh [--log <uart.log>] [--spec <net-lease.txt>] [--self-test]
# Exit:  0 every segment bound (WARNs allowed) · 1 a FAIL · 2 no chain in the log / usage

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LOG="$ROOT/build/logs/latest/uart.log"
SPEC="$ROOT/tools/nx/chains/net-lease.txt"
SELF_TEST=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --log) LOG="$2"; shift 2 ;;
    --spec) SPEC="$2"; shift 2 ;;
    --self-test) SELF_TEST=1; shift ;;
    *) echo "usage: $0 [--log <uart.log>] [--spec <file>] [--self-test]" >&2; exit 2 ;;
  esac
done

# The lines of one interface. The stack says `if=` where it is not the cable (RFC-0137); a driver's
# lines, and init's about it, belong to the interface it serves.
lines_of() {
  awk -v want="$1" '
    /^netstackd: chain N[1256] / {
      own = 0
      if (match($0, / if=[0-9]+/)) { own = substr($0, RSTART + 4, RLENGTH - 4) + 0 }
      if (own == want) { print }
      next
    }
    /^[a-z0-9]+: chain N[34] / { if (($0 ~ /^(wifid|wlansimd): /) == (want == 1)) { print }; next }
    /^init: service restarted name=(emacd|virtionetd) / { if (want == 0) { print }; next }
    /^init: service restarted name=(wifid|wlansimd) / { if (want == 1) { print } }
  ' "$2"
}

# Every interface's chain on its own: their frames count from 1 each.
check() {
  local index rc seen=0 failed=0 part
  part="$(mktemp)"
  for index in 0 1; do
    lines_of "$index" "$1" >"$part"
    [[ -s "$part" ]] || continue
    echo "[net-lease] if=$index"
    rc=0; walk "$part" || rc=$?
    [[ $rc -eq 2 ]] || seen=1
    [[ $rc -ne 1 ]] || failed=1
  done
  rm -f "$part"
  if [[ $seen -eq 0 ]]; then echo "[SKIP] net-lease: no chain in the log (no N1 link up)"; return 2; fi
  return "$failed"
}

walk() {
  local log="$1"
  # Pass 1 reads the budgets, pass 2 the drivers' hops (they may print after the stack's line
  # of the same frame), pass 3 walks the stack's hops in order.
  awk '
    function ms(us) { return sprintf("%.1f ms", us / 1000.0) }
    function field(line, key,   v) {
      # The whole key only: `id=` must not match inside `xid=`.
      if (match(line, "(^| )" key "=[^ ]+")) { v = substr(line, RSTART, RLENGTH); sub(/^ ?[^=]*=/, "", v); return v }
      return ""
    }
    function warn(msg) { warns++; print "  [WARN] " msg }
    function fail(msg) { fails++; seg_failed = 1; print "  [FAIL] " msg }
    function close_segment() {
      if (seg == 0) { return }
      if (!seg_bound) {
        fail("segment " seg ": no address — last step: " last_step)
      }
    }
    # The frames a driver reports from each link up on (nexus_driverkit::netring::hops::HOP_WINDOW).
    BEGIN { HOP_WINDOW = 64 }
    FNR == 1 { pass++; life = 0 }
    # A restarted driver and the ring the stack makes for it count their frames from 1 again
    # (RFC-0134): a frame is named by the life of the driver and its number.
    pass > 1 && /^init: service restarted name=/ { life++ }
    pass == 1 {
      if ($0 ~ /^[a-z_]+=[0-9]+$/) { split($0, kv, "="); budget[kv[1]] = kv[2] * 1000 }
      next
    }
    pass == 2 {
      line = $0; sub(/\r$/, "", line)
      if (line ~ /^netstackd: chain N1 link up/) { at++ }
      # What the driver reported since that link up: HOP_WINDOW frames, then no more.
      if (line ~ /: chain N3 tx n=/ && line !~ /^netstackd:/) { told[at]++; n = field(line, "n") + 0; if (n > newest[at]) { newest[at] = n } }
      # The hops of the driver: when, which pass (by=), and its sum of the frame (sum=, when the
      # driver keeps them; 0 = not kept).
      if (line ~ /: chain N3 tx n=/ && line !~ /^netstackd:/) { n = life "/" field(line, "n"); if (!(n in drv_tx)) { drv_tx[n] = field(line, "t_us") + 0; tx_by[n] = field(line, "by"); tx_sum[n] = field(line, "sum") } }
      if (line ~ /: chain N4 rx n=/ && line !~ /^netstackd:/) { n = life "/" field(line, "n"); if (!(n in drv_rx)) { drv_rx[n] = field(line, "t_us") + 0; rx_by[n] = field(line, "by"); rx_sum[n] = field(line, "sum") } }
      next
    }
    {
      line = $0; sub(/\r$/, "", line)
      if (line !~ /^netstackd: chain N[1256] /) { next }
      t = field(line, "t_us") + 0
      if (line ~ / N1 link up/) {
        close_segment()
        seg++; seg_bound = 0; seg_failed = 0; asked = 0; discovers = 0; last_step = "N1 link up"
        seg_t = t; want = "discover"; print "[net-lease] segment " seg " — link up at " sprintf("%.3f s", t / 1e6)
        next
      }
      if (seg == 0) { next }
      if (line ~ / N2 tx /) {
        n = field(line, "n"); h = life "/" n; step = field(line, "dhcp")
        if (step == "discover") {
          discovers++
          if (!asked) { asked = 1; d = t - seg_t; print "    N1→N2 discover n=" n "  +" ms(d); if (d > budget["ask_ms"]) warn("N1→N2: the network asked " ms(d) " after link up (budget " ms(budget["ask_ms"]) ")") }
          else { warn("DISCOVER sent again (n=" n ", " discovers ". time): the last one got no accepted OFFER") }
          last_tx["discover"] = n
        } else if (step == "request") {
          if (offer_t != "") { d = t - offer_t; print "    N5→N2 request n=" n "  +" ms(d); if (d > budget["react_ms"]) warn("N5→N2: request " ms(d) " after the offer was read") }
          last_tx["request"] = n
        }
        last_step = "N2 " step " n=" n
        id = field(line, "id"); if (id != "") { asked_id[id] = n; asked_step[id] = step; asked_t[n] = t }
        if (!(h in drv_tx) && told[seg] >= HOP_WINDOW && n + 0 > newest[seg]) { warn("N2→N3: " step " n=" n " is past the " HOP_WINDOW " frames the driver reports after a link up") }
        else if (!(h in drv_tx)) { fail("N2→N3: " step " n=" n " never left the driver (no N3)") }
        else {
          d = drv_tx[h] - t; print "    N2→N3 " step " n=" n " sent  +" ms(d) "  by=" tx_by[h]
          if (d > budget["send_ms"]) warn("N2→N3: " step " n=" n " sent " ms(d) " after the stack queued it")
          s2 = field(line, "sum")
          if (s2 != "" && tx_sum[h] != "" && tx_sum[h] != "0x00000000" && s2 != tx_sum[h]) fail("N2→N3: " step " n=" n ": the driver took other bytes than the stack wrote (sum " s2 " → " tx_sum[h] ")")
        }
        next
      }
      if (line ~ / N5 rx /) {
        n = field(line, "n"); h = life "/" n; step = field(line, "dhcp"); xid = field(line, "xid"); bad = field(line, "bad"); rep = field(line, "repeat")
        # Only a server answer belongs to this chain: a received discover/request/inform/
        # release is another client on the network (broadcast), never ours.
        if (step != "offer" && step != "ack" && step != "nak") { next }
        last_step = "N5 " step " n=" n " xid=" xid " bad=" bad
        asks = (step == "offer") ? "discover" : (step == "ack" || step == "nak") ? "request" : ""
        a = life "/" last_tx[asks]
        if (asks != "" && (a in drv_tx) && (h in drv_rx)) {
          d = drv_rx[h] - drv_tx[a]
          print "    N3→N4 " asks " n=" last_tx[asks] " → " step " n=" n "  +" ms(d)
          if (d > budget["answer_ms"] && xid == "match") warn("N3→N4: the " step " came " ms(d) " after its " asks)
        }
        if (h in drv_rx) {
          d = t - drv_rx[h]; print "    N4→N5 " step " n=" n " read  +" ms(d) "  by=" rx_by[h] "  xid=" xid " bad=" bad " eth=" field(line, "eth")
          if (d > budget["deliver_ms"]) warn("N4→N5: " step " n=" n " reached the stack " ms(d) " after the driver received it")
          s5 = field(line, "sum")
          if (s5 != "" && rx_sum[h] != "" && rx_sum[h] != "0x00000000" && s5 != rx_sum[h]) fail("N4→N5: " step " n=" n ": the stack read other bytes than the device wrote (sum " rx_sum[h] " → " s5 ")")
        } else { warn("N5 " step " n=" n " without its driver hop N4 (outside the window?)") }
        id = field(line, "id")
        if (rep == "yes") { fail("N5: " step " n=" n " repeats the previous DHCP frame byte for byte (id " id ")") }
        if (xid == "other") {
          # Which request the answer belongs to, and whether it was late or the wire carried
          # old bytes: an answer to request k that the driver received within the answer
          # budget of the LATEST request m>k, in a pass the interrupt ran, while k was sent
          # long before — the router saw the bytes of k again: m left with stale bytes.
          if (id == "") {
            fail("N5: " step " n=" n " answers an earlier " asks " (xid=other; this log carries no ids to say which)")
          } else if (id in asked_id) {
            k = asked_id[id]; m = last_tx[asks]; q = life "/" k
            since_k = (h in drv_rx && q in drv_tx) ? drv_rx[h] - drv_tx[q] : -1
            since_m = (h in drv_rx && a in drv_tx) ? drv_rx[h] - drv_tx[a] : -1
            why = (since_m >= 0 && since_m <= budget["answer_ms"] && since_k > budget["answer_ms"] && rx_by[h] ~ /irq/) ? "the latest " asks " n=" m " reached the wire with the bytes of n=" k " (stale transmit)" : "it reached the stack late (driver pass by=" rx_by[h] ")"
            fail("N5: " step " n=" n " answers " asked_step[id] " n=" k " (received " ms(since_k) " after it, " ms(since_m) " after the latest n=" m "): " why)
          } else {
            fail("N5: " step " n=" n " answers id " id ", which no N2 of this boot carried (the wire carried bytes the stack never wrote, or the hop window missed it)")
          }
        }
        else if (bad != "none") { fail("N5: " step " n=" n " fails the library checks: " bad) }
        else if (step == "offer") { offer_t = t }
        else if (step == "ack") { ack_t = t }
        next
      }
      if (line ~ / N6 bound/) {
        if (ack_t != "" && asked) { d = t - ack_t; print "    N5→N6 bound  +" ms(d); if (d > budget["react_ms"]) warn("N5→N6: bound " ms(d) " after the ack was read") }
        else if (!asked) { print "    N1→N6 bound (declared address)  +" ms(t - seg_t) }
        seg_bound = 1; bound_segments++; last_step = "N6 bound"; ack_t = ""; offer_t = ""
        next
      }
    }
    END {
      close_segment()
      if (seg == 0) { exit 2 }
      verdict = fails ? "FAIL" : "PASS"
      printf "[%s] net-lease: %d segment(s), %d bound, %d FAIL, %d WARN\n", verdict, seg, bound_segments + 0, fails + 0, warns + 0
      exit fails ? 1 : 0
    }
  ' "$SPEC" "$log" "$log"
}

self_test() {
  local dir; dir="$(mktemp -d)"; trap 'rm -rf "$dir"' RETURN
  cat >"$dir/bound.log" <<'EOF'
netstackd: chain N1 link up t_us=1000000
netstackd: chain N2 tx n=1 dhcp=discover id=0x0000000a sum=0x11111111 t_us=1001000
emacd: chain N3 tx n=1 by=ring sum=0x11111111 t_us=1001100
emacd: chain N4 rx n=1 by=irq sum=0x22222222 t_us=1002000
netstackd: chain N5 rx n=1 dhcp=offer bad=none eth=bcast xid=match repeat=no id=0x0000000a sum=0x22222222 t_us=1002100
netstackd: chain N2 tx n=2 dhcp=request id=0x0000000b sum=0x33333333 t_us=1002200
emacd: chain N3 tx n=2 by=ring sum=0x33333333 t_us=1002300
emacd: chain N4 rx n=2 by=irq sum=0x44444444 t_us=1003000
netstackd: chain N5 rx n=2 dhcp=ack bad=none eth=bcast xid=match repeat=no id=0x0000000b sum=0x44444444 t_us=1003100
netstackd: chain N6 bound t_us=1003200
EOF
  sed -e 's/rx n=2 dhcp=ack \(.*\) sum=0x44444444/rx n=2 dhcp=ack \1 sum=0x44444445/' "$dir/bound.log" >"$dir/sum.log"
  sed -e 's/n=1 dhcp=offer bad=none eth=bcast xid=match/n=1 dhcp=offer bad=none eth=own xid=other/' \
      -e '/n=2/d' -e '/N6/d' "$dir/bound.log" >"$dir/stale.log"
  grep -v 'N3 tx n=1 ' "$dir/bound.log" >"$dir/lost.log"
  echo "no chain here" >"$dir/none.log"
  # The first DISCOVER found no answer, and the frames of a busy link came before the second one:
  # past the window the driver says nothing about it. One frame fewer, and it should have.
  local n
  { sed -n 1,3p "$dir/bound.log"
    for ((n = 2; n <= 64; n++)); do echo "emacd: chain N3 tx n=$n by=ring sum=0x55555555 t_us=1001200"; done
    sed -e 1,3d -e '/N3 tx/d' -e '/N2 tx/s/ n=2 / n=71 /' "$dir/bound.log"
  } >"$dir/busy.log"
  grep -v 'N3 tx n=64 ' "$dir/busy.log" >"$dir/busy-lost.log"
  # The driver died and came back: its numbers begin again, with other bytes.
  { cat "$dir/bound.log"; echo "init: service restarted name=emacd pid=0x0000000000000002"
    sed -e 's/sum=0x\(.\)/sum=0x9/' -e 's/t_us=1/t_us=9/' "$dir/bound.log"; } >"$dir/restart.log"
  grep -v '^init: ' "$dir/restart.log" >"$dir/one-life.log"
  # The radio beside the cable: its driver's numbers begin at 1 as well, with other bytes.
  sed -e 's/^emacd:/wlansimd:/' -e 's/sum=0x\(.\)/sum=0x9/' -e 's/t_us=1/t_us=5/' \
      -e '/^netstackd:/s/$/ if=1/' "$dir/bound.log" >"$dir/radio.log"
  cat "$dir/bound.log" "$dir/radio.log" >"$dir/two.log"
  sed -e '/^netstackd:/s/ if=1$//' "$dir/two.log" >"$dir/mixed.log"
  grep -v '^wlansimd: chain N3 tx n=2 ' "$dir/two.log" >"$dir/radio-lost.log"
  local rc
  rc=0; check "$dir/two.log" >/dev/null || rc=$?
  [[ $rc -eq 0 ]] || { echo "[self-test] two interfaces: exit $rc, want 0" >&2; return 1; }
  rc=0; check "$dir/mixed.log" >/dev/null || rc=$?
  [[ $rc -eq 1 ]] || { echo "[self-test] two interfaces, not told apart: exit $rc, want 1" >&2; return 1; }
  rc=0; check "$dir/radio-lost.log" >/dev/null || rc=$?
  [[ $rc -eq 1 ]] || { echo "[self-test] a frame the radio never sent: exit $rc, want 1" >&2; return 1; }
  check "$dir/bound.log" >/dev/null; rc=$?
  [[ $rc -eq 0 ]] || { echo "[self-test] a bound chain: exit $rc, want 0" >&2; return 1; }
  rc=0; check "$dir/stale.log" >/dev/null || rc=$?
  [[ $rc -eq 1 ]] || { echo "[self-test] a stale-xid chain: exit $rc, want 1" >&2; return 1; }
  rc=0; check "$dir/lost.log" >/dev/null || rc=$?
  [[ $rc -eq 1 ]] || { echo "[self-test] a frame the driver never sent: exit $rc, want 1" >&2; return 1; }
  rc=0; check "$dir/busy.log" >/dev/null || rc=$?
  [[ $rc -eq 0 ]] || { echo "[self-test] a frame past the driver's window: exit $rc, want 0" >&2; return 1; }
  rc=0; check "$dir/busy-lost.log" >/dev/null || rc=$?
  [[ $rc -eq 1 ]] || { echo "[self-test] a frame the driver never sent on a busy link: exit $rc, want 1" >&2; return 1; }
  rc=0; check "$dir/sum.log" >/dev/null || rc=$?
  [[ $rc -eq 1 ]] || { echo "[self-test] a frame the stack read with other bytes: exit $rc, want 1" >&2; return 1; }
  rc=0; check "$dir/restart.log" >/dev/null || rc=$?
  [[ $rc -eq 0 ]] || { echo "[self-test] a restarted driver: exit $rc, want 0" >&2; return 1; }
  rc=0; check "$dir/one-life.log" >/dev/null || rc=$?
  [[ $rc -eq 1 ]] || { echo "[self-test] numbers that begin again in one life: exit $rc, want 1" >&2; return 1; }
  rc=0; check "$dir/none.log" >/dev/null || rc=$?
  [[ $rc -eq 2 ]] || { echo "[self-test] no chain: exit $rc, want 2" >&2; return 1; }
  echo "[self-test] net-lease checker ok"
}

[[ -f "$SPEC" ]] || { echo "[ERROR] no chain spec: $SPEC" >&2; exit 2; }
self_test || exit 2
[[ $SELF_TEST -eq 1 ]] && exit 0
[[ -f "$LOG" ]] || { echo "[ERROR] no log: $LOG" >&2; exit 2; }
check "$LOG"
