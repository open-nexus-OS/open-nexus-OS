// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: the data path's throughput (TASK-0375 P0 M3, the P3 gate's "bulk transfer Mbit/s
//! before and after"): 120 KiB over a loopback connection through netstackd (socket contract
//! v2, RFC-0105 §2) — the selftest listens on 127.0.0.1:19090, connects to itself and moves the
//! bytes two ways, each run read back intact:
//! - the SAME workload as before v2: 256 blocks of 480 bytes, each written and read back before
//!   the next — `SELFTEST: net bulk tcp (bytes=… us=… kbit_s=…)`;
//! - the contract's own shape: one run through the 64 KiB windows — the writer fills each lease
//!   whole and commits once, the reader takes what is readable —
//!   `SELFTEST: net bulk tcp (mode=window bytes=… us=… kbit_s=…)`.
//! Bench lines, judged by the measurement, never a pass/fail threshold; every wait is a socket
//! event beside the harness's FAIL witness (`SELFTEST: net bulk tcp FAIL` = a step did not end).
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Internal
//! TEST_COVERAGE: QEMU and board (the two bench lines)

use nexus_net::client::{Tcp, TcpOptions};
use nexus_net::layout::event;
use nexus_net::wire::{flags, WireAddr};

use super::ingress_gateway::{accept, LOOPBACK};
use super::Net;
use crate::markers::{emit_bytes, emit_line, emit_u64};

/// The bench's own loopback port (policies/base.toml admits exactly this connect).
const BULK_PORT: u16 = 19_090;
/// One block of the lockstep run (the v1 facade's largest write — the before/after workload).
const BLOCK: usize = 480;
/// Blocks per run: 120 KiB in all.
const BLOCKS: usize = 256;
/// Bytes per run.
const TOTAL: usize = BLOCK * BLOCKS;
/// A step of the window run copies through this much stack at a time.
const CHUNK: usize = 1024;

/// The byte at stream position `pos` (both runs write and check the same pattern).
fn pattern(pos: usize) -> u8 {
    (pos % 251) as u8
}

/// Runs the bench once per mode and prints its lines (or the FAIL line).
pub(crate) fn bulk_tcp_bench(net: &mut Net) {
    for window in [false, true] {
        match run(net, window) {
            Some((bytes, ns)) => {
                let us = (ns / 1_000).max(1);
                let label = if window {
                    crate::markers::M_SELFTEST_NET_BULK_TCP_MODE_WINDOW_BYTES
                } else {
                    crate::markers::M_SELFTEST_NET_BULK_TCP_BYTES
                };
                for (part, value) in [
                    (label.as_bytes(), bytes),
                    (b" us=".as_slice(), us),
                    (b" kbit_s=".as_slice(), bytes * 8 * 1_000 / us),
                ] {
                    emit_bytes(part);
                    emit_u64(value);
                }
                emit_bytes(b")\n");
            }
            None => emit_line(crate::markers::M_SELFTEST_NET_BULK_TCP_FAIL),
        }
    }
}

/// One connection's transfer: `(bytes, ns)` when every byte came back intact.
fn run(net: &mut Net, window: bool) -> Option<(u64, u64)> {
    let at = WireAddr { ip: LOOPBACK, port: BULK_PORT };
    // Request/reply blocks: no Nagle on either end (a small block would otherwise wait for the
    // peer's delayed ACK — the old in-facade loopback had no TCP to delay it).
    let opts = TcpOptions { flags: flags::NODELAY, ..TcpOptions::default() };
    let listener = net.session.tcp_listen(at, 1, opts).ok()?;
    let result = (|| {
        let mut client = net.connect_with(at, opts)?;
        let Ok(mut server) = accept(net, &listener) else {
            net.close(client);
            return None;
        };
        let t0 = nexus_abi::nsec().ok()?;
        let intact = if window {
            window_run(net, &mut client, &mut server)
        } else {
            lockstep_run(net, &mut client, &mut server)
        };
        let ns = nexus_abi::nsec().ok()?.saturating_sub(t0);
        net.close(client);
        net.close(server);
        intact.then_some((TOTAL as u64, ns))
    })();
    let _ = net.session.close(listener.handle());
    result
}

/// 256 × 480 bytes, each block read back before the next.
fn lockstep_run(net: &mut Net, client: &mut Tcp, server: &mut Tcp) -> bool {
    let mut block = [0u8; BLOCK];
    let mut back = [0u8; BLOCK];
    for i in 0..BLOCKS {
        for (k, b) in block.iter_mut().enumerate() {
            *b = pattern(i * BLOCK + k);
        }
        if !net.write_all(client, &block) || net.read_exact(server, &mut back) != Some(true) {
            return false;
        }
        if back != block {
            return false;
        }
    }
    true
}

/// The 120 KiB through the windows: every lease filled whole and committed once; the reader
/// takes what is readable. Waits only when neither side can move.
fn window_run(net: &mut Net, client: &mut Tcp, server: &mut Tcp) -> bool {
    let (mut sent, mut got) = (0usize, 0usize);
    let mut buf = [0u8; CHUNK];
    while got < TOTAL {
        let mut moved = false;
        if sent < TOTAL {
            if let Some(room) = client.room() {
                let take = room.min(TOTAL - sent);
                let mut filled = 0;
                while filled < take {
                    let n = (take - filled).min(CHUNK);
                    for (k, b) in buf[..n].iter_mut().enumerate() {
                        *b = pattern(sent + filled + k);
                    }
                    let put = client.fill(&buf[..n]);
                    filled += put;
                    if put < n {
                        break;
                    }
                }
                sent += filled;
                moved |= filled > 0 && net.session.commit(client);
            }
        }
        loop {
            let n = net.session.read(server, &mut buf);
            if n == 0 {
                break;
            }
            if buf[..n].iter().enumerate().any(|(k, b)| *b != pattern(got + k)) {
                return false;
            }
            got += n;
            moved = true;
        }
        if moved {
            continue;
        }
        // Neither side moved: the next lease of the writer or bytes for the reader. Stale
        // edges go before the levels are read again; an edge raised after that is kept.
        let (c, s) = (client.handle(), server.handle());
        net.session.discard(|e| {
            (e.sock == c && e.kind == event::WRITABLE) || (e.sock == s && e.kind == event::READABLE)
        });
        if server.readable() > 0 || (sent < TOTAL && client.room().is_some()) {
            continue;
        }
        let woke = net.wait_for(super::STEP_MS, |e| {
            (e.sock == c && e.kind == event::WRITABLE)
                || (e.sock == s && e.kind == event::READABLE)
                || (e.kind == event::CLOSED || e.kind == event::ERROR)
                    && (e.sock == c || e.sock == s)
        });
        if woke.is_none_or(|e| e.kind == event::CLOSED || e.kind == event::ERROR) {
            return false;
        }
    }
    true
}
