#!/usr/bin/env bash
# Copyright 2026 Open Nexus OS Contributors
# SPDX-License-Identifier: Apache-2.0
#
# CONTEXT: The simulated radio's lanes against a UART log (TASK-0249 P3, TASK-0378, RFC-0136,
#          RFC-0137). Every step is the cause of the next: the driver is known to the stack, its
#          network is joined (the lane's user saves it, or the machine knew it), a lease on the
#          second interface, the default way to the radio and back, a look around that leaves no hole
#          in the connection and hears every network the first one heard, the radio's driver ended,
#          the new one known to the stack under another number and to every app that followed the old
#          one, joined again; the network silent for twenty seconds and joined again within ten of its
#          return. Then the login password (TASK-0107, TASK-0108): set and asked for a passphrase, or
#          asked at the next boot's greeter, a wrong one first. And what must not be there: a name in
#          reach, a passphrase or a password, any in hex, an app that was started again, a join that
#          failed.
# OWNERS: @runtime @drivers
# STATUS: Functional
# API_STABILITY: Unstable
# TEST_COVERAGE: --self-test (both lanes good; a step missing; WPA2 for WPA3; two steps swapped; one app that did
#          not follow; a name in the log; a passphrase in hex; the second boot asked a user; a late
#          return; a login before the wrong one was refused; the radio told to an app before a login; a
#          look around in a network that heard less than the first)
#
# Usage: check-wlan-sim.sh --lane join|again [--log <uart.log>] · check-wlan-sim.sh --self-test
# Exit:  0 as the contracts say · 1 a step failed · 2 usage

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LOG="$ROOT/build/logs/latest/uart.log"
LANE=""
SELF_TEST=0

# What `wlansimd` puts on the air (`src/networks.rs`) and what the lanes' user types at a password
# (`proof-manifest/scenarios/targets.toml`): made up, and nobody's to read in a log.
CANARIES=("Harbour" "Lighthouse" "Möwe" "Old Pier" "seagulls" "another word" "lanterns" "driftwood" "pebbles")
# The longest way from the access points' return to an address (TASK-0249 P4).
BACK_MS=10000

while [[ $# -gt 0 ]]; do
  case "$1" in
    --log) LOG="$2"; shift 2 ;;
    --lane) LANE="$2"; shift 2 ;;
    --self-test) SELF_TEST=1; shift ;;
    *) echo "usage: $0 --lane join|again [--log <uart.log>] | --self-test" >&2; exit 2 ;;
  esac
done

steps_of() {
  cat <<'EOF'
wlansimd: ready
netstackd: radio desk (gen=1)
EOF
  [[ "$1" == "join" ]] && echo "settingsd: net save (known=1 kept=1)"
  # The network was saved with a passphrase, and its nearer access point offers WPA3 beside WPA2:
  # it is entered with WPA3 (TASK-0249 P6), at the next boot with the point from the vault.
  cat <<'EOF'
wlansimd: join (sec=sae band=5 dfs=0)
wlansimd: joined (ms=
net: dhcp bound 10.77.0.20/24 gw=10.77.0.1 if=1
SELFTEST: wlan sim join ok
virtionetd: selftest crash requested (
net: default route if=1 medium=wlan
net: default route if=0 medium=eth
SELFTEST: wlan sim default ok
wlansimd: scan done (n=
SELFTEST: wlan sim scan ok (hole_ms=
wlansimd: selftest crash requested (
net: link down (driver gone) if=1
netstackd: radio desk (gen=3)
wlansimd: joined (ms=
SELFTEST: wlan sim restart ok
wlansimd: sim ap silent (in_ms=2000 for_ms=20000)
wlansimd: link down (reason=silent)
wlansimd: look (stops=
wlansimd: sim ap back
wlansimd: look heard (after_ms=
wlansimd: join (sec=sae
wlansimd: joined (ms=
SELFTEST: wlan sim back ok (after_ms=
EOF
  if [[ "$1" == "join" ]]; then
    cat <<'EOF'
apphost: dsl svc vault.list ok (n=1)
keystored: user password set (
apphost: dsl svc vault.setPassword ok
apphost: dsl svc vault.reveal wrong
apphost: dsl svc vault.reveal ok
EOF
  else
    cat <<'EOF'
apphost: dsl svc session.login wrong
sessiond: session start (
apphost: dsl svc session.login ok
EOF
  fi
}

check() {
  local log="$1" lane="$2" fails=0 at=0 step line
  while IFS= read -r step; do
    line=$(tail -n "+$((at + 1))" "$log" | grep -anF -m1 -- "$step" | cut -d: -f1 || true)
    if [[ -z "$line" ]]; then
      echo "  [FAIL] not after line $at: $step"
      fails=$((fails + 1))
      break
    fi
    at=$((at + line))
    echo "  $(sed -n "${at}p" "$log" | tr -d '\r')"
  done < <(steps_of "$lane")

  # Every app that followed the first driver follows the new one, and none was started for it. At
  # the second boot nobody is logged in until the radio is through: no app was told of it before.
  local first again
  first=$(grep -acF "apphost: wlan watched (gen=1)" "$log" || true)
  again=$(grep -acF "apphost: wlan watched (gen=3)" "$log" || true)
  if [[ "$lane" == "join" ]]; then
    if [[ "$first" != "$again" ]]; then
      echo "  [FAIL] $first app(s) followed the first driver, $again the new one"
      fails=$((fails + 1))
    fi
    if [[ "$first" -lt 2 ]]; then
      echo "  [FAIL] $first app(s) followed the radio, want the shell and Settings"
      fails=$((fails + 1))
    fi
  elif [[ "$first" -ne 0 || "$again" -lt 1 ]]; then
    echo "  [FAIL] $first app(s) were told of the radio before a login, $again after it"
    fails=$((fails + 1))
  fi

  # The radio's driver ends in the same moment as the cable's (TASK-0249 P4): an app that asks for it
  # then is answered, or the count above misses it. Whether one asked in that moment is the machine's
  # chance; the answer itself is netstackd's host proof (`tests/contract/undelivered.rs`).
  echo "  asked for a dead driver: $(grep -acF "netstackd: radio desk dead (a client asked)" "$log" || true)"

  # The way back: in time, and no try that failed or was given up.
  local back
  back=$(sed -n 's/.*SELFTEST: wlan sim back ok (after_ms=\([0-9]*\)).*/\1/p' "$log" | head -1)
  if [[ -n "$back" && "$back" -gt "$BACK_MS" ]]; then
    echo "  [FAIL] an address $back ms after the access points returned, want $BACK_MS at most"
    fails=$((fails + 1))
  fi
  # The look around from inside a network, last before its proof, hears as many as the first scan.
  local heard inside
  heard=$(sed -n 's/.*wlansimd: scan done (n=\([0-9]*\).*/\1/p' "$log" | head -1)
  inside=$(sed '/SELFTEST: wlan sim scan ok/q' "$log" | sed -n 's/.*wlansimd: scan done (n=\([0-9]*\).*/\1/p' | tail -1)
  if [[ -n "$heard" && "${inside:-0}" -lt "$heard" ]]; then
    echo "  [FAIL] ${inside:-0} network(s) heard from inside one, the first scan heard $heard"
    fails=$((fails + 1))
  fi
  if grep -aE "wlansimd: (join failed|looks over)" "$log"; then
    echo "  [FAIL] a join failed or the looks were given up"
    fails=$((fails + 1))
  fi
  if grep -aF "netstackd: attach refused" "$log"; then
    echo "  [FAIL] the stack refused a driver's ring"
    fails=$((fails + 1))
  fi
  if [[ "$lane" == "again" ]]; then
    for step in "settingsd: load networks (n=1)" "keystored: vault ready (items=1 root=software)"; do
      grep -aqF -- "$step" "$log" || { echo "  [FAIL] missing: $step"; fails=$((fails + 1)); }
    done
    if grep -aF "settingsd: net save (" "$log"; then
      echo "  [FAIL] the known network was saved again: it was to be joined without a user"
      fails=$((fails + 1))
    fi
  fi

  # No line tells who is in reach, or with what: the text, and the ids that are its hex.
  local word hex
  for word in "${CANARIES[@]}"; do
    hex=$(printf '%s' "$word" | od -An -tx1 | tr -d ' \n')
    if grep -aqF -- "$word" "$log" || grep -aqiF -- "$hex" "$log"; then
      echo "  [FAIL] a name in reach or a passphrase is in the log (canary $((${#word})) characters)"
      fails=$((fails + 1))
    fi
  done
  [[ "$fails" -eq 0 ]]
}

self_test() {
  local dir good_join good_again bad=0
  dir="$(mktemp -d)"
  trap 'rm -rf "$dir"' RETURN
  local numbers='s/^/x /; s/back ok (after_ms=$/&4100)/; s/scan done (n=$/&5 ms=9)/'
  { echo "wlansimd: scan done (n=5 ms=9)"; steps_of join | sed "$numbers"; } > "$dir/join"
  printf 'apphost: wlan watched (gen=%s)\n' 1 1 3 3 >> "$dir/join"
  { echo "wlansimd: scan done (n=5 ms=9)"; steps_of again | sed "$numbers"; } > "$dir/again"
  printf '%s\n' 'settingsd: load networks (n=1)' 'keystored: vault ready (items=1 root=software)' \
    'apphost: wlan watched (gen=3)' >> "$dir/again"
  good_join="$dir/join"
  good_again="$dir/again"
  expect() { # want name lane file
    local got=0
    check "$4" "$3" > "$dir/out" 2>&1 || got=1
    if [[ "$got" != "$1" ]]; then
      echo "[error] check-wlan-sim self-test: $2 gave $got, want $1" >&2
      sed 's/^/    /' "$dir/out" >&2
      bad=1
    fi
  }
  expect 0 "the user's lane" join "$good_join"
  expect 0 "the second boot" again "$good_again"
  grep -vF "net: default route if=1" "$good_join" > "$dir/missing"
  expect 1 "a step missing" join "$dir/missing"
  sed 's/(sec=sae /(sec=pass /' "$good_again" > "$dir/older"
  expect 1 "WPA2 where WPA3 is offered" again "$dir/older"
  { grep -F "SELFTEST: wlan sim join ok" "$good_join"; grep -vF "SELFTEST: wlan sim join ok" "$good_join"; } > "$dir/swapped"
  expect 1 "a proof before its cause" join "$dir/swapped"
  sed '$d' "$good_join" > "$dir/one-app"
  expect 1 "an app that did not follow" join "$dir/one-app"
  { cat "$good_join"; echo "wlansimd: heard Lighthouse"; } > "$dir/name"
  expect 1 "a name in the log" join "$dir/name"
  { cat "$good_join"; echo "apphost: saved 73656167756c6c73"; } > "$dir/hex"
  expect 1 "a passphrase in hex" join "$dir/hex"
  { cat "$good_again"; echo "settingsd: net save (known=1 kept=1)"; } > "$dir/asked"
  expect 1 "the second boot asked a user" again "$dir/asked"
  sed 's/(after_ms=4100)/(after_ms=10001)/' "$good_join" > "$dir/late"
  expect 1 "a late return" join "$dir/late"
  grep -vF "session.login wrong" "$good_again" > "$dir/unasked"
  expect 1 "a login before the wrong one was refused" again "$dir/unasked"
  { echo 'apphost: wlan watched (gen=1)'; cat "$good_again"; } > "$dir/early"
  expect 1 "the radio told to an app before a login" again "$dir/early"
  { cat "$good_join"; echo "keystored: 647269667477 6f6f64" | tr -d ' '; } > "$dir/typed"
  expect 1 "a password in hex" join "$dir/typed"
  sed 's/^x \(wlansimd: scan done (n=\)5/x \14/' "$good_join" > "$dir/deaf"
  expect 1 "a look around that heard less from inside a network" join "$dir/deaf"
  [[ "$bad" -eq 0 ]] || return 1
  echo "[PASS] check-wlan-sim self-test (14 cases)"
}

if [[ "$SELF_TEST" == "1" ]]; then
  self_test
  exit $?
fi
case "$LANE" in
  join|again) ;;
  *) echo "usage: $0 --lane join|again [--log <uart.log>] | --self-test" >&2; exit 2 ;;
esac
[[ -f "$LOG" ]] || { echo "[error] no log: $LOG" >&2; exit 2; }
if check "$LOG" "$LANE"; then
  echo "[PASS] the simulated radio ($LANE): joined, leased, led and came back; no name in the log"
else
  echo "[error] the simulated radio's lane ($LANE) broke at the line above" >&2
  exit 1
fi
