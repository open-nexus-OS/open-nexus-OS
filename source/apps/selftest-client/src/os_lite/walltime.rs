// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: wall-time probes (RFC-0076 reads, RFC-0131 sources). The harness starts before
//! time-syncd, so every probe first WAITS for the anchor it proves with timed's held
//! `OP_AWAIT_WALLTIME` (an event, bounded by its deadline) — never a poll of the clock state:
//!   - `walltime_probe`: the RTC anchored the clock, two reads are plausible and track the
//!     monotonic clock (`SELFTEST: walltime rtc ok`);
//!   - `set_denied_probe`: a set from the harness (no `time.set`) is refused `DENIED`
//!     (`SELFTEST: time set denied ok`);
//!   - `point_at_lab_server` + `walltime_net_probe`: `time.server` names the lane's server and
//!     the clock comes to run on network time (`SELFTEST: walltime net ok`).
//! OWNERS: @runtime
//! STATUS: Functional
//! API_STABILITY: Internal (binary crate)
//! TEST_COVERAGE: QEMU marker ladder via `just test-os`; timed's codec in its host tests.
//! RFC: docs/rfcs/RFC-0131-time-enters-timed-through-one-door-sources-in-time-syncd-bounds-in-timed.md

extern crate alloc;

use alloc::vec::Vec;

use nexus_ipc::{Client, KernelClient, Wait as IpcWait};
use timed::protocol::{
    FLAG_RTC_ANCHORED, OP_GET_WALLTIME, OP_RESPONSE, SOURCE_NETWORK, SOURCE_RTC, STATUS_DENIED,
    STATUS_OK,
};
use timed::wall::Source;
use timed::{
    decode_await_walltime_rsp, decode_set_walltime_rsp, encode_await_walltime_req,
    encode_set_walltime_req, AwaitWalltimeReq, ClockStateRsp, SetWalltimeReq,
};

use super::ipc::routing::route_with_retry;

/// The lane's time server (`nx lab sntp`; user-mode networking maps 10.0.2.2 to the host).
const LAB_SERVER: &str = "10.0.2.2:12300";
/// The longest an anchor is awaited: time-syncd's RTC read follows its start; network time
/// needs a lease, a name or the setting, and one exchange.
const RTC_WAIT_NS: u64 = 25_000_000_000;
const NET_WAIT_NS: u64 = 25_000_000_000;
/// 2020-01-01: no reset value of an RTC reaches it.
const EPOCH_2020_NS: u64 = 1_577_836_800_000_000_000;

fn timed() -> Result<KernelClient, ()> {
    route_with_retry("timed").map_err(|_| ())
}

fn call(client: &KernelClient, req: &[u8]) -> Result<Vec<u8>, ()> {
    client.send(req, IpcWait::Blocking).map_err(|_| ())?;
    client.recv(IpcWait::Blocking).map_err(|_| ())
}

/// Held by timed until the clock runs on `want` (`None`: any anchor) or `wait_ns` passes.
fn await_clock(
    client: &KernelClient,
    nonce: u32,
    want: Option<Source>,
    wait_ns: u64,
) -> Result<ClockStateRsp, ()> {
    let now = nexus_abi::nsec().map_err(|_| ())?;
    let req = encode_await_walltime_req(&AwaitWalltimeReq {
        nonce,
        want,
        deadline_mono_ns: now.saturating_add(wait_ns),
    });
    let rsp = decode_await_walltime_rsp(&call(client, &req)?).ok_or(())?;
    if rsp.nonce != nonce || rsp.status != STATUS_OK {
        return Err(());
    }
    Ok(rsp)
}

fn read_walltime(client: &KernelClient, nonce: u32) -> Result<u64, ()> {
    let mut req = [0u8; 8];
    req[..4].copy_from_slice(&[b'T', b'M', 1, OP_GET_WALLTIME]);
    req[4..8].copy_from_slice(&nonce.to_le_bytes());
    let rsp = call(client, &req)?;
    // `[T, M, 1, op|0x80, status, nonce:u32, epoch_ns:u64]`.
    if rsp.len() != 17 || rsp[..5] != [b'T', b'M', 1, OP_GET_WALLTIME | OP_RESPONSE, STATUS_OK] {
        return Err(());
    }
    if u32::from_le_bytes([rsp[5], rsp[6], rsp[7], rsp[8]]) != nonce {
        return Err(());
    }
    let mut b = [0u8; 8];
    b.copy_from_slice(&rsp[9..17]);
    Ok(u64::from_le_bytes(b))
}

/// What the RTC probe found.
pub(crate) enum RtcVerdict {
    /// The RTC anchored the clock, and two reads are plausible and consistent.
    Anchored,
    /// The clock was anchored by another source and no RTC reading counted: the RTC held its
    /// reset value (a power loss) — reported, never taken as time.
    Unset,
}

/// Two reads right behind each other are past 2020; `true` = they moved with the monotonic clock
/// (± 50 ms for the round trips).
fn follows(timed: &KernelClient, nonce: u32) -> Result<bool, ()> {
    let mono_a = nexus_abi::nsec().map_err(|_| ())?;
    let wall_a = read_walltime(timed, nonce)?;
    if wall_a < EPOCH_2020_NS {
        return Err(());
    }
    let wall_b = read_walltime(timed, nonce + 1)?;
    let mono_b = nexus_abi::nsec().map_err(|_| ())?;
    Ok(wall_b.saturating_sub(wall_a) <= mono_b.saturating_sub(mono_a).saturating_add(50_000_000))
}

/// The RTC anchored the clock (any later source is fine: the RTC flag stays), and it moves with
/// the monotonic clock between two sets. A set that falls between two reads steps it, and the
/// lane's server was named a moment ago (1.2 s, `ota-bundle-delta`, 2026-12-30): sets are seconds
/// apart, so only a clock that does not follow fails two pairs of reads in a row.
pub(crate) fn walltime_probe() -> Result<RtcVerdict, ()> {
    let timed = timed()?;
    let state = await_clock(&timed, 0x574C_0000, None, RTC_WAIT_NS)?;
    let rtc = state.source == SOURCE_RTC || state.flags & FLAG_RTC_ANCHORED != 0;
    if !rtc {
        // Anchored, but not by the RTC: on a machine with an RTC that is its reset value.
        return if state.source == SOURCE_NETWORK { Ok(RtcVerdict::Unset) } else { Err(()) };
    }
    if follows(&timed, 0x574C_0001)? || follows(&timed, 0x574C_0003)? {
        Ok(RtcVerdict::Anchored)
    } else {
        Err(())
    }
}

/// A set from a process without `time.set` is refused by name, and the clock stays as it was.
pub(crate) fn set_denied_probe() -> Result<(), ()> {
    let timed = timed()?;
    let nonce = 0x5453_0001;
    let mono_ns = nexus_abi::nsec().map_err(|_| ())?;
    let req = encode_set_walltime_req(&SetWalltimeReq {
        nonce,
        source: Source::Network,
        epoch_ns: EPOCH_2020_NS,
        mono_ns,
        uncertainty_ns: 1_000_000,
    });
    let rsp = decode_set_walltime_rsp(&call(&timed, &req)?).ok_or(())?;
    if rsp.nonce == nonce && rsp.status == STATUS_DENIED {
        Ok(())
    } else {
        Err(())
    }
}

/// Points time-syncd at the lane's server. Early in the run, before the lease, so the server
/// is the first candidate when the network comes up.
pub(crate) fn point_at_lab_server() -> Result<(), ()> {
    let client = route_with_retry("settingsd").map_err(|_| ())?;
    super::settings_watch::set_key(&client, "time.server", LAB_SERVER)
}

/// The clock comes to run on network time.
pub(crate) fn walltime_net_probe() -> Result<(), ()> {
    let timed = timed()?;
    let state = await_clock(&timed, 0x574E_0001, Some(Source::Network), NET_WAIT_NS)?;
    if state.source == SOURCE_NETWORK {
        Ok(())
    } else {
        Err(())
    }
}
