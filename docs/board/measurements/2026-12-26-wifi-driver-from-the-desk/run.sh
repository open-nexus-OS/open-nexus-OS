#!/usr/bin/env bash
# Copyright 2026 Open Nexus OS Contributors
# SPDX-License-Identifier: Apache-2.0
#
# One run of our WiFi driver on the real chip while the stock system runs on the board: the stock
# driver goes out, the test module in, the driver runs on the desk, everything goes back.
# Usage: run.sh [seconds]
# Before the first run, once: push sdlink.c and serve.py to /root/link on the board, a Makefile with
# `obj-m := sdlink.o` beside them, and build it there:
#   make -C /lib/modules/$(uname -r)/build M=/root/link modules
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../../../.." && pwd)"
target="$root/target"
CARGO_TARGET_DIR="$target" cargo build --quiet --manifest-path "$here/drive/Cargo.toml"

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
