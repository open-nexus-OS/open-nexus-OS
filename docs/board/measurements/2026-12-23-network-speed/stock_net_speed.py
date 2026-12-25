#!/usr/bin/env python3
# Copyright 2026 Open Nexus OS Contributors
# SPDX-License-Identifier: Apache-2.0
#
# CONTEXT: The stock system's side of the network's speed (TASK-0249 P0): one TCP connection to
#          `nx lab bulk` on the desk, time boxed, each way several times, what a megabyte cost the
#          harts (/proc/stat) and the interface's interrupts, then echoes 20 ms apart. Prints
#          rates and counts; never an address.
# USAGE:   stock_net_speed.py <interface> <desk-address-file> <port> <seconds> <runs>
#          (root: the connection is bound to the interface)

import re
import socket
import subprocess
import sys
import time

BINDTODEVICE = 25
CHUNK = bytes(p % 251 for p in range(251 * 1024))

iface, desk_file, port = sys.argv[1], sys.argv[2], int(sys.argv[3])
seconds, runs = float(sys.argv[4]), int(sys.argv[5])
desk = open(desk_file).read().split()[0]


def busy_jiffies():
    f = [int(x) for x in open("/proc/stat").readline().split()[1:9]]
    return sum(f) - f[3] - f[4]


def interrupts():
    # The WiFi chip has no line of its own: its host controller's counts for it.
    name = "mmc1" if iface.startswith("wl") else iface
    rows = (l.split() for l in open("/proc/interrupts") if re.search(rf"\b{name}\b", l))
    return sum(int(x) for r in rows for x in r[1:9] if x.isdigit())


def run(ask):
    s = socket.socket()
    s.setsockopt(socket.SOL_SOCKET, BINDTODEVICE, iface.encode())
    s.settimeout(20)
    s.connect((desk, port))
    s.sendall(ask)
    n, cpu, irq, t0 = 0, busy_jiffies(), interrupts(), time.monotonic()
    if ask == b"E":
        got = bytearray(1 << 18)
        while time.monotonic() - t0 < seconds:
            n += s.recv_into(got)
    else:
        while time.monotonic() - t0 < seconds:
            s.sendall(CHUNK)
        s.shutdown(socket.SHUT_WR)
        # The peer's count: the time runs until it has everything.
        n = int.from_bytes(s.recv(8, socket.MSG_WAITALL), "little")
    t = time.monotonic() - t0
    s.close()
    ms = (busy_jiffies() - cpu) * 10
    print(
        f"{'down' if ask == b'E' else 'up  '} {n * 8 / t / 1e6:7.1f} Mbit/s"
        f"  cpu {ms / (n / 1e6):5.1f} ms/MB  irq/s {(interrupts() - irq) / t:7.0f}",
        flush=True,
    )


for ask in (b"E", b"T"):
    for _ in range(runs):
        run(ask)
        time.sleep(0.3)
out = subprocess.run(
    ["ping", "-n", "-I", iface, "-i", "0.02", "-c", "300", desk], capture_output=True, text=True
).stdout
rtt = sorted(float(x) for x in re.findall(r"time=([\d.]+)", out))
if rtt:
    p99 = rtt[int(len(rtt) * 0.99) - 1]
    print(f"echo n={len(rtt)} p50 {rtt[len(rtt) // 2]:.2f} ms  p99 {p99:.2f} ms  max {rtt[-1]:.2f} ms")
