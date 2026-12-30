// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: The network's speed as a number (TASK-0249 P0): what one TCP connection of an
//! ordinary client carries each way to a peer on the network, and how long an answer takes. Time
//! boxed, so a slow link costs no more boot than a fast one. Each direction runs `RUNS` times with
//! the windows an app gets by default inside one kernel measurement window
//! (`sched::baseline_window`), whose `KINIT: hart busy pm` line says what the bytes cost the
//! harts; one more run with the widest windows says whether the window was the bound.
//! `nx net perf <uart.log>` reads the lines, `nx ledger series add` keeps them per board cycle.
//! A reading, never a threshold here: `FAIL` is a step that did not end or a wrong byte, and says
//! which and after how many bytes.
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal (binary crate)
//! TEST_COVERAGE: the QEMU kill lane (the lines and their reader; its numbers are the
//!   emulator's); a board built with `NEXUS_LAB_BULK_ADDR`

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;

use nexus_net::client::Tcp;
use nexus_net::layout::{event, PING_LOST, SESSION_SOCK};
use nexus_net::wire::{medium_name, WireAddr, LOG2_MAX, TCP_LOG2_DEFAULT};

use super::lab_stream::{self, pattern, Ask, PERIOD};
use super::session::Arrival;
use super::Net;
use crate::markers::{self as m, emit_bytes, emit_line, emit_u64};

/// Runs per direction: the reader takes the median.
const RUNS: u64 = 3;
/// How long one run sends or receives.
const RUN_NS: u64 = 1_000_000_000;
/// What one read or write moves: whole periods, so every write starts at the pattern's start.
const CHUNK: usize = PERIOD * 64;
/// Echoes to the peer, one after the other.
const ECHOES: u32 = 100;
/// The stack's give-up for one echo.
const ECHO_GIVE_UP_MS: u32 = 1_000;
/// The first echo's sequence.
const ECHO_SEQ: u32 = 0x5045_0000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dir {
    /// The peer sends.
    Down,
    /// This side sends.
    Up,
}

impl Dir {
    fn name(self) -> &'static [u8] {
        match self {
            Dir::Down => b"down",
            Dir::Up => b"up",
        }
    }
}

/// Bytes that arrived, and the time from the first one asked for to the last one.
struct Moved {
    bytes: u64,
    ns: u64,
}

/// Why a run broke off.
#[derive(Clone, Copy)]
enum Why {
    /// No connection to the peer.
    NoStream,
    /// Nothing moved for `STEP_MS`: the path is gone, or the peer reads no more.
    Stall,
    /// The other side ended or reset the stream.
    Ended,
    /// A byte that does not belong there.
    Byte,
    /// The peer counted other bytes than were sent.
    Count,
}

impl Why {
    /// A wait that began at `since` and came back without what it waited for.
    fn after(since: u64) -> Self {
        if now().saturating_sub(since) >= super::STEP_MS * 1_000_000 {
            Why::Stall
        } else {
            Why::Ended
        }
    }

    fn name(self) -> &'static [u8] {
        match self {
            Why::NoStream => b"no-stream",
            Why::Stall => b"stall",
            Why::Ended => b"ended",
            Why::Byte => b"byte",
            Why::Count => b"count",
        }
    }
}

/// A run that broke off, after `at` bytes.
struct Broke {
    why: Why,
    at: u64,
}

/// The reading's one step.
pub(crate) fn perf(net: &mut Net, peer: WireAddr) {
    let medium = net.session.if_info().map_or("", |i| medium_name(i.medium));
    echoes(net, peer);
    for dir in [Dir::Down, Dir::Up] {
        // Opens the window: what the harts did before is not this direction's cost.
        nexus_abi::sched::baseline_window();
        let mut sum = Moved { bytes: 0, ns: 0 };
        for run in 1..=RUNS {
            let Some(moved) = one_run(net, peer, dir, TCP_LOG2_DEFAULT, run) else { return };
            sum.bytes += moved.bytes;
            sum.ns += moved.ns;
        }
        let harts = nexus_abi::sched::online().map_or(0, |set| u64::from(set.bits().count_ones()));
        emit_bytes(m::M_SELFTEST_NET_PERF_SUM_IF.as_bytes());
        emit_bytes(medium.as_bytes());
        emit_bytes(b" dir=");
        emit_bytes(dir.name());
        fields(&[(b" bytes=", sum.bytes), (b" us=", sum.ns / 1_000), (b" harts=", harts)]);
        // Ends it: the kernel's lines for this direction follow the sum.
        nexus_abi::sched::baseline_window();
        if one_run(net, peer, dir, LOG2_MAX, 0).is_none() {
            return;
        }
    }
}

/// One run and its line; `None` once the `FAIL` line is out.
fn one_run(net: &mut Net, peer: WireAddr, dir: Dir, win: u8, run: u64) -> Option<Moved> {
    let mut chunk: Vec<u8> = vec![0; CHUNK];
    // `win` is what the run asks for; the line reports what the stack granted for the side the
    // bytes cross (RFC-0105 §2, amendment 2026-12-29).
    let mut granted = win;
    let moved =
        lab_stream::open(net, peer, if dir == Dir::Down { Ask::Endless } else { Ask::Take }, win)
            .ok_or(Broke { why: Why::NoStream, at: 0 })
            .and_then(|mut stream| {
                let (rx_log2, tx_log2) = stream.sizes();
                granted = if dir == Dir::Down { rx_log2 } else { tx_log2 };
                let moved = match dir {
                    Dir::Down => down(net, &mut stream, &mut chunk),
                    Dir::Up => up(net, &mut stream, &mut chunk),
                };
                net.close(stream);
                moved
            });
    let moved = match moved {
        Ok(moved) => moved,
        Err(broke) => {
            emit_bytes(m::M_SELFTEST_NET_PERF_FAIL_DIR.as_bytes());
            emit_bytes(dir.name());
            emit_bytes(b" why=");
            emit_bytes(broke.why.name());
            fields(&[(b" run=", run), (b" at=", broke.at)]);
            return None;
        }
    };
    let us = (moved.ns / 1_000).max(1);
    emit_bytes(m::M_SELFTEST_NET_PERF_RUN_DIR.as_bytes());
    emit_bytes(dir.name());
    fields(&[
        (b" run=", run),
        (b" win_log2=", u64::from(granted)),
        (b" bytes=", moved.bytes),
        (b" us=", us),
        (b" kbit_s=", moved.bytes * 8_000 / us),
    ]);
    Some(moved)
}

/// Reads for `RUN_NS`; every read is checked at both ends, so a hole or a repeat is seen.
fn down(net: &mut Net, stream: &mut Tcp, chunk: &mut [u8]) -> Result<Moved, Broke> {
    let (start, mut last, mut got) = (now(), now(), 0usize);
    let broke = |why, got: usize| Err(Broke { why, at: got as u64 });
    while last.saturating_sub(start) < RUN_NS {
        let n = net.session.read(stream, chunk);
        if n == 0 {
            let since = now();
            match net.arrival(stream, super::STEP_MS) {
                Arrival::Ready | Arrival::Woke => continue,
                Arrival::End | Arrival::Broken => return broke(Why::after(since), got),
            }
        }
        if chunk[0] != pattern(got) || chunk[n - 1] != pattern(got + n - 1) {
            return broke(Why::Byte, got);
        }
        got += n;
        last = now();
    }
    Ok(Moved { bytes: got as u64, ns: last.saturating_sub(start) })
}

/// Writes for `RUN_NS`, ends the stream and takes the peer's count: the time runs until the peer
/// has everything, not until the last write found room.
fn up(net: &mut Net, stream: &mut Tcp, chunk: &mut [u8]) -> Result<Moved, Broke> {
    for (at, byte) in chunk.iter_mut().enumerate() {
        *byte = pattern(at);
    }
    let (start, mut sent) = (now(), 0u64);
    while now().saturating_sub(start) < RUN_NS {
        let since = now();
        if !net.write_all(stream, chunk) {
            return Err(Broke { why: Why::after(since), at: sent });
        }
        sent += chunk.len() as u64;
    }
    let (since, mut count) = (now(), [0u8; 8]);
    if net.session.shutdown(stream.handle()).is_err()
        || net.read_exact(stream, &mut count) != Some(true)
    {
        return Err(Broke { why: Why::after(since), at: sent });
    }
    if u64::from_le_bytes(count) != sent {
        return Err(Broke { why: Why::Count, at: sent });
    }
    Ok(Moved { bytes: sent, ns: now().saturating_sub(start) })
}

/// The answer time: `ECHOES` echoes to the peer, each after the last one's answer.
fn echoes(net: &mut Net, peer: WireAddr) {
    let mut rtt: Vec<u32> = Vec::with_capacity(ECHOES as usize);
    for seq in ECHO_SEQ..ECHO_SEQ + ECHOES {
        if net.session.ping(peer.ip, seq, ECHO_GIVE_UP_MS).is_err() {
            break;
        }
        let done = net.wait_for(super::STEP_MS, |e| {
            e.sock == SESSION_SOCK && e.kind == event::PING && e.a == seq
        });
        match done {
            Some(e) if e.b != PING_LOST => rtt.push(e.b),
            Some(_) => {}
            None => break,
        }
    }
    rtt.sort_unstable();
    // The value `pm` thousandths of the echoes did not exceed.
    let at = |pm: usize| rtt.get((rtt.len() * pm / 1_000).min(rtt.len().saturating_sub(1)));
    let us = |v: Option<&u32>| u64::from(v.copied().unwrap_or(0));
    if rtt.is_empty() {
        emit_line(m::M_SELFTEST_NET_PERF_RTT_NONE);
        return;
    }
    emit_bytes(m::M_SELFTEST_NET_PERF_RTT_N.as_bytes());
    emit_u64(rtt.len() as u64);
    fields(&[
        (b" of=", u64::from(ECHOES)),
        (b" p50_us=", us(at(500))),
        (b" p99_us=", us(at(990))),
        (b" max_us=", us(rtt.last())),
    ]);
}

/// The rest of a line: `key=value` pairs and its end.
fn fields(pairs: &[(&[u8], u64)]) {
    for (key, value) in pairs {
        emit_bytes(key);
        emit_u64(*value);
    }
    emit_bytes(b")\n");
}

fn now() -> u64 {
    nexus_abi::nsec().unwrap_or(0)
}
