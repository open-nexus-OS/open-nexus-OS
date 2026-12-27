#!/usr/bin/env bash
# Copyright 2026 Open Nexus OS Contributors
# SPDX-License-Identifier: Apache-2.0
#
# One run of our WiFi driver on the real chip while the stock system runs on the board: the stock
# driver goes out, the test module in, the driver runs on the desk, everything goes back.
# Usage: [DESK_PASS=...] [DESK_BAND=2] run.sh [seconds]
# The network it joins is the one the stock system is in; its name stays in the environment. Without
# DESK_PASS a made-up passphrase is used: the way goes as far as the network's first key check. With
# DESK_PASS=stored the passphrase the stock system keeps for that network is used, if whoever owns
# the network said so: it goes into the environment of the one program and nowhere else.
# Before the first run, once: push sdlink.c and serve.py to /root/link on the board, a Makefile with
# `obj-m := sdlink.o` beside them, and build it there:
#   make -C /lib/modules/$(uname -r)/build M=/root/link modules
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../../../.." && pwd)"
target="$root/target"
CARGO_TARGET_DIR="$target" cargo build --quiet --manifest-path "$here/drive/Cargo.toml"

# After a run the stock system needs up to half a minute to be in its network again.
for _ in $(seq 1 25); do
    # shellcheck disable=SC2016
    DESK_NAME="$(adb shell 'nmcli -e no -g active,ssid device wifi list --rescan no 2>/dev/null |
        sed -n "s/^yes://p" | head -1' </dev/null | tr -d '\r')"
    [ -n "$DESK_NAME" ] && break
    sleep 2
done
export DESK_NAME
if [ "${DESK_PASS:-}" = stored ]; then
    # shellcheck disable=SC2016
    DESK_PASS="$(adb shell 'c="$(nmcli -e no -g GENERAL.CONNECTION device show wlan0)"
        nmcli -s -e no -g 802-11-wireless-security.psk connection show id "$c"' </dev/null 2>/dev/null |
        tr -d '\r')"
    export DESK_PASS
    [ ${#DESK_PASS} -ge 8 ] && echo "a stored passphrase is used"
fi
[ -n "$DESK_NAME" ] || echo "the stock system is in no network: only the scan runs"

back() {
    adb shell 'rmmod sdlink; sleep 1; timeout 30 modprobe 8852bs; echo "stock driver back rc=$?"
        sleep 1; udevadm control --start-exec-queue' </dev/null | tr -d '\r'
    adb forward --remove tcp:5599 || true
}
trap back EXIT
# The device manager would load the stock driver again: its queue is held.
adb shell 'udevadm control --stop-exec-queue; timeout 30 rmmod 8852bs; sleep 2
    insmod /root/link/sdlink.ko; echo "test module rc=$?"; sleep 1' </dev/null | tr -d '\r'
adb forward tcp:5599 tcp:5599 >/dev/null
adb shell 'cd /root/link; timeout 90 python3 -I serve.py' </dev/null &
sleep 1.5
timeout 80 "$target/debug/wlan-from-the-desk" "${1:-20}"
wait
