// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: timed daemon — deterministic timer coalescing authority
//! OWNERS: @runtime
//! STATUS: Experimental
//! API_STABILITY: Unstable
//! TEST_COVERAGE: Unit tests in this crate + QEMU marker proof via selftest-client
//! ADR: docs/adr/0017-service-architecture.md
//!
//! SECURITY INVARIANTS:
//! - Timer registrations are bounded per caller (max 64 live timers)
//! - Coalescing windows are deterministic and QoS-class based
//! - Invalid QoS and malformed requests are rejected deterministically
//! - Time enters only through `OP_SET_WALLTIME` (RFC-0131): capability `time.set`, bounds in
//!   `wall`; timed holds no hardware

#![forbid(unsafe_code)]
// The pure protocol and clock need no `std`: a client (time-syncd, the harness) takes them
// without the `std` feature; the service binary builds `--no-default-features --features os-lite`.
#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

use alloc::vec::Vec;

/// The callers `OP_AWAIT_WALLTIME` holds until the clock has an anchor (RFC-0131).
pub mod awaiters;
/// The sleeps `OP_SLEEP_UNTIL` holds until their deadline (TASK-0370 P0).
pub mod sleepers;
/// The wall clock's state: anchor, slew, bounds (RFC-0131).
pub mod wall;

#[cfg(all(feature = "os-lite", nexus_env = "os"))]
mod os_lite;

#[cfg(all(feature = "os-lite", nexus_env = "os"))]
pub use os_lite::*;

/// Timer protocol constants shared by client and service.
pub mod protocol {
    pub const MAGIC0: u8 = b'T';
    pub const MAGIC1: u8 = b'M';
    pub const VERSION: u8 = 1;

    pub const OP_REGISTER: u8 = 1;
    pub const OP_CANCEL: u8 = 2;
    pub const OP_SLEEP_UNTIL: u8 = 3;
    /// RFC-0076: UTC wall-time read (`walltime = rtc_anchor + monotonic
    /// delta`); `STATUS_UNAVAILABLE` while unanchored — never fake time.
    pub const OP_GET_WALLTIME: u8 = 4;
    pub const OP_RESPONSE: u8 = 0x80;

    pub const STATUS_OK: u8 = 0;
    pub const STATUS_INVALID_ARGS: u8 = 1;
    pub const STATUS_OVER_LIMIT: u8 = 2;
    pub const STATUS_NOT_FOUND: u8 = 3;
    pub const STATUS_MALFORMED: u8 = 4;
    pub const STATUS_INTERNAL: u8 = 5;
    /// RFC-0076: no RTC anchor (device unreadable) — honest unavailability.
    pub const STATUS_UNAVAILABLE: u8 = 6;

    pub const MIN_FRAME_LEN: usize = 4;
    pub const REGISTER_REQ_LEN: usize = 18;
    pub const CANCEL_REQ_LEN: usize = 12;
    pub const SLEEP_REQ_LEN: usize = 18;
    /// `[T, M, ver, OP_GET_WALLTIME, nonce:u32]`.
    pub const WALLTIME_REQ_LEN: usize = 8;
    /// `[T, M, ver, 0x84, status:u8, nonce:u32, epoch_ns:u64]`; `epoch_ns` is 0 unless `STATUS_OK`.
    pub const WALLTIME_RSP_LEN: usize = 17;

    /// RFC-0131: the one door time enters by. Needs the capability `time.set`.
    pub const OP_SET_WALLTIME: u8 = 5;
    /// RFC-0131: which source the clock holds. Read-only, any caller.
    pub const OP_CLOCK_STATE: u8 = 6;

    /// RFC-0131: the caller does not hold `time.set`.
    pub const STATUS_DENIED: u8 = 7;
    /// RFC-0131: a bound refused the set; the state is unchanged.
    pub const STATUS_REFUSED: u8 = 8;

    /// `[T, M, ver, 5, nonce:u32, source:u8, rsv:u8=0, epoch_ns:u64, mono_ns:u64,
    /// uncertainty_ns:u32]`.
    pub const SET_WALLTIME_REQ_LEN: usize = 30;
    /// `[T, M, ver, 0x85, status:u8, nonce:u32, applied:u8, offset_ns:i64]`.
    pub const SET_WALLTIME_RSP_LEN: usize = 18;
    /// `[T, M, ver, 6, nonce:u32]`.
    pub const CLOCK_STATE_REQ_LEN: usize = 8;
    /// `[T, M, ver, 0x86, status:u8, nonce:u32, source:u8, flags:u8, uncertainty_ns:u32]`.
    pub const CLOCK_STATE_RSP_LEN: usize = 15;

    /// `source` of a set and of the state; the state also reports `SOURCE_UNSET`.
    pub const SOURCE_UNSET: u8 = 0;
    pub const SOURCE_RTC: u8 = 1;
    pub const SOURCE_NETWORK: u8 = 2;

    /// `applied` of a set reply.
    pub const APPLIED_NONE: u8 = 0;
    pub const APPLIED_ANCHORED: u8 = 1;
    pub const APPLIED_STEPPED: u8 = 2;
    pub const APPLIED_SLEWING: u8 = 3;

    /// `flags` of a state reply.
    pub const FLAG_RTC_ANCHORED: u8 = 1 << 0;
    pub const FLAG_NETWORK_CONFIRMED: u8 = 1 << 1;
    pub const FLAG_SLEWING: u8 = 1 << 2;

    /// RFC-0131: answered when the clock is on the wanted source (`SOURCE_UNSET`: any anchor),
    /// at the latest at the caller's deadline; the reply is the state reply under this op.
    /// Read-only, any caller.
    pub const OP_AWAIT_WALLTIME: u8 = 7;
    /// `[T, M, ver, 7, nonce:u32, want_source:u8, rsv:[u8;3]=0, deadline_mono_ns:u64]`.
    pub const AWAIT_WALLTIME_REQ_LEN: usize = 20;
    /// The furthest deadline an await may name, from now.
    pub const MAX_AWAIT_NS: u64 = 30_000_000_000;
    /// Awaits held at once (each holds a reply capability until its answer).
    pub const MAX_AWAITERS: usize = 8;
}

/// A frame of the set and state ops that does not decode.
#[must_use = "a frame that does not decode must be answered with its status"]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameError {
    /// Wrong length, magic, version or op.
    Malformed,
    /// A field outside its values (an unknown source, a reserved byte that is not zero).
    InvalidArgs,
}

impl FrameError {
    /// The wire status the frame is answered with.
    pub const fn status(self) -> u8 {
        match self {
            Self::Malformed => protocol::STATUS_MALFORMED,
            Self::InvalidArgs => protocol::STATUS_INVALID_ARGS,
        }
    }
}

/// `OP_SET_WALLTIME`: UTC `epoch_ns` at the monotonic instant `mono_ns` (RFC-0131 §Ops).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetWalltimeReq {
    pub nonce: u32,
    pub source: wall::Source,
    pub epoch_ns: u64,
    pub mono_ns: u64,
    pub uncertainty_ns: u32,
}

/// The answer to `OP_SET_WALLTIME`. `applied` is one of `protocol::APPLIED_*`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetWalltimeRsp {
    pub status: u8,
    pub nonce: u32,
    pub applied: u8,
    pub offset_ns: i64,
}

/// The answer to `OP_CLOCK_STATE`. `source` is one of `protocol::SOURCE_*`, `flags` a set of
/// `protocol::FLAG_*`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockStateRsp {
    pub status: u8,
    pub nonce: u32,
    pub source: u8,
    pub flags: u8,
    pub uncertainty_ns: u32,
}

/// Exactly `N` bytes with the family's header for `op`, or nothing.
fn framed<const N: usize>(frame: &[u8], op: u8) -> Option<&[u8; N]> {
    let exact: &[u8; N] = frame.try_into().ok()?;
    let header = [protocol::MAGIC0, protocol::MAGIC1, protocol::VERSION, op];
    exact.starts_with(&header).then_some(exact)
}

fn header<const N: usize>(op: u8) -> [u8; N] {
    let mut out = [0u8; N];
    out[..4].copy_from_slice(&[protocol::MAGIC0, protocol::MAGIC1, protocol::VERSION, op]);
    out
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    let mut le = [0u8; 4];
    le.copy_from_slice(&bytes[at..at + 4]);
    u32::from_le_bytes(le)
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    let mut le = [0u8; 8];
    le.copy_from_slice(&bytes[at..at + 8]);
    u64::from_le_bytes(le)
}

pub fn encode_set_walltime_req(req: &SetWalltimeReq) -> [u8; protocol::SET_WALLTIME_REQ_LEN] {
    let mut out = header(protocol::OP_SET_WALLTIME);
    out[4..8].copy_from_slice(&req.nonce.to_le_bytes());
    out[8] = match req.source {
        wall::Source::Rtc => protocol::SOURCE_RTC,
        wall::Source::Network => protocol::SOURCE_NETWORK,
    };
    out[10..18].copy_from_slice(&req.epoch_ns.to_le_bytes());
    out[18..26].copy_from_slice(&req.mono_ns.to_le_bytes());
    out[26..30].copy_from_slice(&req.uncertainty_ns.to_le_bytes());
    out
}

/// Bounded: the length is checked before any field is read.
pub fn decode_set_walltime_req(frame: &[u8]) -> Result<SetWalltimeReq, FrameError> {
    let f = framed::<{ protocol::SET_WALLTIME_REQ_LEN }>(frame, protocol::OP_SET_WALLTIME)
        .ok_or(FrameError::Malformed)?;
    let source = match (f[8], f[9]) {
        (protocol::SOURCE_RTC, 0) => wall::Source::Rtc,
        (protocol::SOURCE_NETWORK, 0) => wall::Source::Network,
        _ => return Err(FrameError::InvalidArgs),
    };
    Ok(SetWalltimeReq {
        nonce: u32_at(f, 4),
        source,
        epoch_ns: u64_at(f, 10),
        mono_ns: u64_at(f, 18),
        uncertainty_ns: u32_at(f, 26),
    })
}

pub fn encode_set_walltime_rsp(rsp: &SetWalltimeRsp) -> [u8; protocol::SET_WALLTIME_RSP_LEN] {
    let mut out = header(protocol::OP_SET_WALLTIME | protocol::OP_RESPONSE);
    out[4] = rsp.status;
    out[5..9].copy_from_slice(&rsp.nonce.to_le_bytes());
    out[9] = rsp.applied;
    out[10..18].copy_from_slice(&rsp.offset_ns.to_le_bytes());
    out
}

pub fn decode_set_walltime_rsp(frame: &[u8]) -> Option<SetWalltimeRsp> {
    let op = protocol::OP_SET_WALLTIME | protocol::OP_RESPONSE;
    let f = framed::<{ protocol::SET_WALLTIME_RSP_LEN }>(frame, op)?;
    Some(SetWalltimeRsp {
        status: f[4],
        nonce: u32_at(f, 5),
        applied: f[9],
        offset_ns: i64::from_le_bytes(u64_at(f, 10).to_le_bytes()),
    })
}

/// The answer to `OP_GET_WALLTIME` (RFC-0076): UTC nanoseconds since the epoch, meaningful only
/// under `STATUS_OK`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WalltimeRsp {
    pub status: u8,
    pub nonce: u32,
    pub epoch_ns: u64,
}

pub fn encode_walltime_req(nonce: u32) -> [u8; protocol::WALLTIME_REQ_LEN] {
    let mut out = header(protocol::OP_GET_WALLTIME);
    out[4..8].copy_from_slice(&nonce.to_le_bytes());
    out
}

pub fn encode_walltime_rsp(rsp: &WalltimeRsp) -> [u8; protocol::WALLTIME_RSP_LEN] {
    let mut out = header(protocol::OP_GET_WALLTIME | protocol::OP_RESPONSE);
    out[4] = rsp.status;
    out[5..9].copy_from_slice(&rsp.nonce.to_le_bytes());
    out[9..17].copy_from_slice(&rsp.epoch_ns.to_le_bytes());
    out
}

/// A reply of exactly the reply's length under the reply's op, or nothing: a caller never reads
/// a time out of a frame of another shape.
pub fn decode_walltime_rsp(frame: &[u8]) -> Option<WalltimeRsp> {
    let op = protocol::OP_GET_WALLTIME | protocol::OP_RESPONSE;
    let f = framed::<{ protocol::WALLTIME_RSP_LEN }>(frame, op)?;
    Some(WalltimeRsp { status: f[4], nonce: u32_at(f, 5), epoch_ns: u64_at(f, 9) })
}

pub fn encode_clock_state_req(nonce: u32) -> [u8; protocol::CLOCK_STATE_REQ_LEN] {
    let mut out = header(protocol::OP_CLOCK_STATE);
    out[4..8].copy_from_slice(&nonce.to_le_bytes());
    out
}

/// The request's nonce.
pub fn decode_clock_state_req(frame: &[u8]) -> Result<u32, FrameError> {
    framed::<{ protocol::CLOCK_STATE_REQ_LEN }>(frame, protocol::OP_CLOCK_STATE)
        .map(|f| u32_at(f, 4))
        .ok_or(FrameError::Malformed)
}

/// `OP_AWAIT_WALLTIME`: answer once the clock is on `want` (`None`: on any source), by the
/// monotonic instant `deadline_mono_ns` at the latest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AwaitWalltimeReq {
    pub nonce: u32,
    pub want: Option<wall::Source>,
    pub deadline_mono_ns: u64,
}

pub fn encode_await_walltime_req(req: &AwaitWalltimeReq) -> [u8; protocol::AWAIT_WALLTIME_REQ_LEN] {
    let mut out = header(protocol::OP_AWAIT_WALLTIME);
    out[4..8].copy_from_slice(&req.nonce.to_le_bytes());
    out[8] = match req.want {
        None => protocol::SOURCE_UNSET,
        Some(wall::Source::Rtc) => protocol::SOURCE_RTC,
        Some(wall::Source::Network) => protocol::SOURCE_NETWORK,
    };
    out[12..20].copy_from_slice(&req.deadline_mono_ns.to_le_bytes());
    out
}

/// Bounded: the length is checked before any field is read.
pub fn decode_await_walltime_req(frame: &[u8]) -> Result<AwaitWalltimeReq, FrameError> {
    let f = framed::<{ protocol::AWAIT_WALLTIME_REQ_LEN }>(frame, protocol::OP_AWAIT_WALLTIME)
        .ok_or(FrameError::Malformed)?;
    let want = match (f[8], &f[9..12]) {
        (protocol::SOURCE_UNSET, [0, 0, 0]) => None,
        (protocol::SOURCE_RTC, [0, 0, 0]) => Some(wall::Source::Rtc),
        (protocol::SOURCE_NETWORK, [0, 0, 0]) => Some(wall::Source::Network),
        _ => return Err(FrameError::InvalidArgs),
    };
    Ok(AwaitWalltimeReq { nonce: u32_at(f, 4), want, deadline_mono_ns: u64_at(f, 12) })
}

pub fn encode_clock_state_rsp(rsp: &ClockStateRsp) -> [u8; protocol::CLOCK_STATE_RSP_LEN] {
    encode_state_rsp(protocol::OP_CLOCK_STATE, rsp)
}

pub fn decode_clock_state_rsp(frame: &[u8]) -> Option<ClockStateRsp> {
    decode_state_rsp(protocol::OP_CLOCK_STATE, frame)
}

/// The answer to `OP_AWAIT_WALLTIME`: the state reply's layout under the await's op.
pub fn encode_await_walltime_rsp(rsp: &ClockStateRsp) -> [u8; protocol::CLOCK_STATE_RSP_LEN] {
    encode_state_rsp(protocol::OP_AWAIT_WALLTIME, rsp)
}

pub fn decode_await_walltime_rsp(frame: &[u8]) -> Option<ClockStateRsp> {
    decode_state_rsp(protocol::OP_AWAIT_WALLTIME, frame)
}

fn encode_state_rsp(op: u8, rsp: &ClockStateRsp) -> [u8; protocol::CLOCK_STATE_RSP_LEN] {
    let mut out = header(op | protocol::OP_RESPONSE);
    out[4] = rsp.status;
    out[5..9].copy_from_slice(&rsp.nonce.to_le_bytes());
    out[9] = rsp.source;
    out[10] = rsp.flags;
    out[11..15].copy_from_slice(&rsp.uncertainty_ns.to_le_bytes());
    out
}

fn decode_state_rsp(op: u8, frame: &[u8]) -> Option<ClockStateRsp> {
    let f = framed::<{ protocol::CLOCK_STATE_RSP_LEN }>(frame, op | protocol::OP_RESPONSE)?;
    Some(ClockStateRsp {
        status: f[4],
        nonce: u32_at(f, 5),
        source: f[9],
        flags: f[10],
        uncertainty_ns: u32_at(f, 11),
    })
}

/// The state as `OP_CLOCK_STATE` answers it.
pub fn clock_state_rsp(nonce: u32, state: &wall::ClockState) -> ClockStateRsp {
    let source = match state.source {
        None => protocol::SOURCE_UNSET,
        Some(wall::Source::Rtc) => protocol::SOURCE_RTC,
        Some(wall::Source::Network) => protocol::SOURCE_NETWORK,
    };
    let mut flags = 0;
    if state.rtc_anchored {
        flags |= protocol::FLAG_RTC_ANCHORED;
    }
    if state.network_confirmed {
        flags |= protocol::FLAG_NETWORK_CONFIRMED;
    }
    if state.slewing {
        flags |= protocol::FLAG_SLEWING;
    }
    ClockStateRsp {
        status: protocol::STATUS_OK,
        nonce,
        source,
        flags,
        uncertainty_ns: state.uncertainty_ns,
    }
}

/// The outcome of a set as `OP_SET_WALLTIME` answers it.
pub fn set_walltime_rsp(
    nonce: u32,
    outcome: Result<wall::Applied, wall::SetError>,
) -> SetWalltimeRsp {
    let (status, applied, offset_ns) = match outcome {
        Ok(applied) => {
            let kind = match applied.kind {
                wall::AppliedKind::Anchored => protocol::APPLIED_ANCHORED,
                wall::AppliedKind::Stepped => protocol::APPLIED_STEPPED,
                wall::AppliedKind::Slewing => protocol::APPLIED_SLEWING,
            };
            (protocol::STATUS_OK, kind, applied.offset_ns)
        }
        Err(wall::SetError::Denied) => (protocol::STATUS_DENIED, protocol::APPLIED_NONE, 0),
        Err(wall::SetError::Refused(_)) => (protocol::STATUS_REFUSED, protocol::APPLIED_NONE, 0),
    };
    SetWalltimeRsp { status, nonce, applied, offset_ns }
}

/// Hard per-owner timer registration cap.
pub const MAX_TIMERS_PER_OWNER: usize = 64;
/// Global cap to keep service memory bounded under multi-tenant load.
pub const MAX_TIMERS_TOTAL: usize = 1024;
/// Maximum blocking sleep window accepted by OP_SLEEP_UNTIL.
pub const MAX_SLEEP_NS: u64 = 2_000_000_000;

/// Deterministic coalescing windows by QoS class.
pub const QOS_WINDOW_IDLE_NS: u64 = 8_000_000;
pub const QOS_WINDOW_NORMAL_NS: u64 = 4_000_000;
pub const QOS_WINDOW_INTERACTIVE_NS: u64 = 1_000_000;
pub const QOS_WINDOW_PERF_BURST_NS: u64 = 0;

/// Returns deterministic coalescing window for a wire QoS value.
pub const fn coalescing_window_ns(qos_raw: u8) -> Option<u64> {
    match qos_raw {
        0 => Some(QOS_WINDOW_IDLE_NS),
        1 => Some(QOS_WINDOW_NORMAL_NS),
        2 => Some(QOS_WINDOW_INTERACTIVE_NS),
        3 => Some(QOS_WINDOW_PERF_BURST_NS),
        _ => None,
    }
}

/// Aligns a deadline upward into its deterministic coalescing bucket.
pub fn coalesced_deadline(deadline_ns: u64, qos_raw: u8) -> Option<u64> {
    let window = coalescing_window_ns(qos_raw)?;
    if window == 0 {
        return Some(deadline_ns);
    }
    let rem = deadline_ns % window;
    if rem == 0 {
        Some(deadline_ns)
    } else {
        deadline_ns.checked_add(window - rem)
    }
}

/// One live timer registration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimerEntry {
    pub owner_service_id: u64,
    pub id: u32,
    pub deadline_ns: u64,
}

#[must_use = "timer register rejects must be handled"]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegisterReject {
    OverLimit,
    NoSpace,
}

/// Bounded in-memory timer registry.
pub struct TimerRegistry {
    entries: Vec<TimerEntry>,
    next_id: u32,
}

impl TimerRegistry {
    /// Creates an empty bounded timer registry.
    pub fn new() -> Self {
        Self { entries: Vec::new(), next_id: 1 }
    }

    /// Registers a timer for `owner_service_id`, enforcing per-owner and global bounds.
    pub fn register(
        &mut self,
        owner_service_id: u64,
        deadline_ns: u64,
    ) -> Result<u32, RegisterReject> {
        if self.count_for_owner(owner_service_id) >= MAX_TIMERS_PER_OWNER {
            return Err(RegisterReject::OverLimit);
        }
        if self.entries.len() >= MAX_TIMERS_TOTAL {
            return Err(RegisterReject::NoSpace);
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        if self.next_id == 0 {
            self.next_id = 1;
        }
        self.entries.push(TimerEntry { owner_service_id, id, deadline_ns });
        Ok(id)
    }

    /// Cancels a timer owned by `owner_service_id`.
    pub fn cancel(&mut self, owner_service_id: u64, id: u32) -> bool {
        if let Some(pos) = self
            .entries
            .iter()
            .position(|entry| entry.owner_service_id == owner_service_id && entry.id == id)
        {
            self.entries.swap_remove(pos);
            true
        } else {
            false
        }
    }

    /// Returns number of live timers for the given owner.
    pub fn count_for_owner(&self, owner_service_id: u64) -> usize {
        self.entries.iter().filter(|entry| entry.owner_service_id == owner_service_id).count()
    }
}

impl Default for TimerRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalescing_windows_match_contract() {
        assert_eq!(coalescing_window_ns(0), Some(QOS_WINDOW_IDLE_NS));
        assert_eq!(coalescing_window_ns(1), Some(QOS_WINDOW_NORMAL_NS));
        assert_eq!(coalescing_window_ns(2), Some(QOS_WINDOW_INTERACTIVE_NS));
        assert_eq!(coalescing_window_ns(3), Some(QOS_WINDOW_PERF_BURST_NS));
        assert_eq!(coalescing_window_ns(4), None);
    }

    #[test]
    fn coalesced_deadline_aligns_up() {
        let d = 10_000_001u64;
        // Normal = 4ms => 4_000_000ns buckets.
        assert_eq!(coalesced_deadline(d, 1), Some(12_000_000));
    }

    #[test]
    fn test_reject_timer_registration_over_limit() {
        let mut reg = TimerRegistry::new();
        let owner = 0xAABB_CCDD_EEFF_0011u64;
        for i in 0..MAX_TIMERS_PER_OWNER {
            let id = reg.register(owner, i as u64).expect("within per-owner cap");
            assert_ne!(id, 0);
        }
        let reject = reg.register(owner, 123).unwrap_err();
        assert_eq!(reject, RegisterReject::OverLimit);
    }

    #[test]
    fn test_reject_timer_registration_over_global_limit() {
        let mut reg = TimerRegistry::new();
        for i in 0..MAX_TIMERS_TOTAL {
            let owner = (i as u64) + 1;
            let id = reg.register(owner, i as u64).expect("within global cap");
            assert_ne!(id, 0);
        }
        let reject = reg.register(0xDEAD_BEEF, 1).unwrap_err();
        assert_eq!(reject, RegisterReject::NoSpace);
    }

    #[test]
    fn coalesced_deadline_rejects_invalid_qos_wire_value() {
        assert_eq!(coalesced_deadline(1_000_000, 255), None);
    }

    #[test]
    fn cancel_only_owner() {
        let mut reg = TimerRegistry::new();
        let owner_a = 1u64;
        let owner_b = 2u64;
        let id = reg.register(owner_a, 99).expect("register");
        assert!(!reg.cancel(owner_b, id));
        assert!(reg.cancel(owner_a, id));
    }
}
