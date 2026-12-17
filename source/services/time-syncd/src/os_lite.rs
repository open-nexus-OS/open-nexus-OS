// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: time-syncd's ONE loop (RFC-0131, TASK-0370 P0 service loop). At start it reads the
//! RTC once and offers timed the reading (`source=RTC`), then says `time-syncd: ready`, then
//! subscribes `time.server` at settingsd and opens one netstackd session — in that order, so a
//! machine without a network still gets its RTC time. Afterwards it waits in exactly one place,
//! the ServiceLoop waitset over:
//!   - SERVER: its own endpoint (it serves no time; nothing routes to it),
//!   - NET_EVENTS: the session's events (`ADDR` edges, `READABLE` of the client socket,
//!     `RESOLVED`); the drained hook takes them,
//!   - WATCH: settingsd's `time.server` events (the registration burst is the start value),
//!   - TIMER: one declared protocol deadline — the machine's (`sync::Sync::deadline`).
//! The machine decides; this file carries frames. No line names an address or a time value
//! beyond the offset timed applied.
//! OWNERS: @runtime
//! STATUS: Experimental (TASK-0299 P1)
//! API_STABILITY: Internal
//! TEST_COVERAGE: the machine in tests/sync.rs; QEMU `time-syncd: ready`, `timesync: rtc read
//!   (source=mmio)`, `timesync: anchored (sntp)` on the dhcp lane
//! ADR: docs/adr/0110-timed-is-the-clock-time-syncd-is-every-source.md

use alloc::boxed::Box;
use alloc::format;

use nexus_ipc::service_loop::{
    AfterDrain, DeadlineKind, DeadlineSource, NotifySource, Request, Responder, ServiceLoop,
};
use nexus_net::client::{Session, Udp};
use nexus_net::layout::{event, SESSION_SOCK};
use nexus_net::wire::{WireAddr, LOG2_MIN};
use nexus_service_topology::slots::time_syncd as topo;
use nexus_wire::settingsd as swire;
use time_sync::schedule::Source as Candidate;
use time_sync::sntp::{Endpoint, Sample};
use timed::protocol::{SET_WALLTIME_RSP_LEN, STATUS_OK};
use timed::wall::Source as WallSource;
use timed::{decode_set_walltime_rsp, encode_set_walltime_req, SetWalltimeReq};

use crate::os_rtc::{plan_from, Reading, Rtc};
use crate::rtc::WritePlan;
use crate::sync::{Action, Heard, Sync};

/// The entry's error: the step that failed.
pub type Result<T> = core::result::Result<T, &'static str>;

/// The one settings key it reads.
const KEY: &str = "time.server";
/// The netstackd session number (one session per process).
const SESSION_NUMBER: u32 = 0;
/// Datagrams and events taken per pass; more = the hook asks for another pass.
const DRAIN_PER_PASS: usize = 16;
/// A reply is 48 bytes; a longer datagram (extension fields) is read over its first 48 when it
/// fits here and dropped otherwise.
const DATAGRAM_MAX: usize = 128;
/// Server refusals named on the console (then counted silently).
const MAX_REFUSAL_LINES: u32 = 8;

/// Everything time-syncd owns.
struct State {
    sync: Sync,
    session: Option<Session>,
    udp: Option<Udp>,
    /// The nonce of the next timed call.
    nonce: u32,
    anchored_line: bool,
    refusal_lines: u32,
    /// The machine's RTC and the nonce of its i2cd calls.
    rtc: Rtc,
    rtc_nonce: u32,
    /// The pending write-back (once per boot, after the first admitted network time).
    rtc_write: Option<WritePlan>,
    rtc_written: bool,
}

/// The kernel's clock (ns); a refused read is 0 (nothing becomes due early on it).
fn now_ns() -> u64 {
    nexus_abi::nsec().unwrap_or(0)
}

fn line(text: &str) {
    let _ = nexus_abi::debug_println(text);
}

/// Builds the state and runs the loop; never returns.
pub fn service_main_loop() -> Result<()> {
    nexus_abi::service_verdict_arm();
    let mut state = Box::new(State {
        sync: Sync::new(),
        session: None,
        udp: None,
        nonce: 0,
        anchored_line: false,
        refusal_lines: 0,
        rtc: Rtc::find(),
        rtc_nonce: 0,
        rtc_write: None,
        rtc_written: false,
    });
    read_rtc(&mut state);
    let _ = nexus_service_entry::ready("time-syncd: ready");
    watch_setting();
    open_session(&mut state);
    nexus_abi::service_verdict_flush("time-syncd");
    ServiceLoop::new("time-syncd", topo::SERVER, on_request)
        .with_notifies([
            NotifySource { recv_slot: topo::NET_EVENTS.recv, on_frame: on_net_wake },
            NotifySource { recv_slot: topo::WATCH_RECV, on_frame: on_setting },
        ])
        .with_deadlines(topo::TIMER, [SYNC, RTC_WRITE])
        .on_drained(drained)
        .run(&mut *state)
}

/// The machine's one deadline: a query's reply deadline, the next query, a name's retry.
const SYNC: DeadlineSource<State> = DeadlineSource {
    kind: DeadlineKind::Protocol,
    slack_ns: 10_000_000,
    next: |s| s.sync.deadline(),
    run: |s, now| carry(s, now),
};

/// The RTC's write-back at the next whole second after the first network time.
const RTC_WRITE: DeadlineSource<State> = DeadlineSource {
    kind: DeadlineKind::Device,
    slack_ns: 0,
    next: |s| s.rtc_write.map(|p| p.at_mono_ns),
    run: |s, _now| write_rtc(s),
};

/// Nothing routes to time-syncd; a stray request is dropped (its reply capability closes).
fn on_request(_state: &mut State, _request: &Request<'_>, _responder: &mut Responder<'_>) {}

/// A wake frame of the event endpoint: the work is the drained hook's.
fn on_net_wake(_state: &mut State, _hdr: &nexus_abi::MsgHeader, _frame: &[u8]) {}

/// A settingsd event: the `time.server` value (the registration burst carries the start value).
fn on_setting(state: &mut State, _hdr: &nexus_abi::MsgHeader, frame: &[u8]) {
    let Some((_flags, key, value)) = swire::decode_event(frame) else { return };
    if key == KEY {
        state.sync.set_setting(now_ns(), value);
    }
}

// --- the RTC --------------------------------------------------------------------------------

/// Reads the machine's RTC once and offers timed the reading. Below the floor it is "unset" (a
/// chip's reset value after a power loss), never time.
fn read_rtc(state: &mut State) {
    let reading = state.rtc.read(&mut state.rtc_nonce);
    let mono_ns = now_ns();
    match reading {
        Reading::Time(epoch_ns) => {
            line(&format!("timesync: rtc read (source={})", state.rtc.label()));
            // The chip counts whole seconds: one second of uncertainty.
            offer(state, WallSource::Rtc, epoch_ns, mono_ns, 1_000_000_000);
        }
        Reading::Unset => line("timesync: rtc unset"),
        Reading::Unavailable => line("timesync: rtc unavailable"),
    }
}

/// The planned write-back is due: write, read back, one line either way; never again this boot.
fn write_rtc(state: &mut State) {
    let Some(plan) = state.rtc_write.take() else { return };
    state.rtc_written = true;
    match state.rtc.write(plan, &mut state.rtc_nonce) {
        Ok(()) => line("timesync: rtc written (readback ok)"),
        Err(step) => line(&format!("timesync: rtc write FAIL (step={step})")),
    }
}

// --- settingsd ------------------------------------------------------------------------------

/// Subscribes `time.server` (the SEND half of the declared watch channel moves to settingsd).
/// Refused = no setting is ever read: the lease and the default stay the candidates.
fn watch_setting() {
    let mut req = [0u8; 72];
    let Some(n) = swire::encode_watch_req(KEY, &mut req) else { return };
    let Ok(cap) = nexus_abi::cap_clone(topo::WATCH_SEND) else {
        line("timesync: settings watch refused");
        return;
    };
    if nexus_ipc::exchange::send_with_cap(topo::SETTINGSD.send, &req[..n], cap).is_err() {
        let _ = nexus_abi::cap_close(cap);
        line("timesync: settings watch refused");
    }
}

// --- the stack ------------------------------------------------------------------------------

fn open_session(state: &mut State) {
    match Session::open(topo::NETSTACKD.send, topo::REPLY, topo::NET_EVENTS, SESSION_NUMBER) {
        Ok(session) => state.session = Some(session),
        Err(_) => {
            line("timesync: netstackd session refused (no network time)");
            return;
        }
    }
    on_address(state, now_ns());
}

/// The address level moved (or is read for the first time): the lease's time servers with it;
/// the client socket once there is an address.
fn on_address(state: &mut State, now: u64) {
    let Some(session) = state.session.as_mut() else { return };
    session.discard(|e| e.sock == SESSION_SOCK && e.kind == event::ADDR);
    let Ok(info) = session.if_info() else { return };
    let online = info.configured().is_some();
    if online && state.udp.is_none() {
        let any = WireAddr { ip: [0; 4], port: 0 };
        match session.udp_bind(any, LOG2_MIN, LOG2_MIN) {
            Ok(udp) => state.udp = Some(udp),
            Err(_) => line("timesync: client socket refused"),
        }
    }
    state.sync.set_link(now, online && state.udp.is_some(), info.ntp);
}

/// Once per wake, last before the park decision: the session's events, the datagrams, then
/// what the machine has to do; park only on an armed, empty event ring.
fn drained(state: &mut State, now: u64) -> AfterDrain {
    let mut more = take_events(state, now);
    more |= read_datagrams(state, now);
    carry(state, now);
    let Some(session) = state.session.as_mut() else { return AfterDrain::Park };
    match session.arm_park() {
        Ok(true) if !more => AfterDrain::Park,
        Ok(_) => AfterDrain::Again,
        Err(_) => {
            line("timesync: event ring broken (no network time)");
            drop_session(state, now);
            AfterDrain::Park
        }
    }
}

/// The queued events: an address edge, a resolver's answer, the session's end. `true` = the
/// pass was cut at its bound.
fn take_events(state: &mut State, now: u64) -> bool {
    let Some(session) = state.session.as_mut() else { return false };
    session.disarm();
    let (mut address, mut ended) = (false, false);
    let mut taken = 0;
    while taken < DRAIN_PER_PASS {
        let Ok(Some(e)) = session.next_event() else { break };
        taken += 1;
        if e.sock != SESSION_SOCK {
            continue;
        }
        match e.kind {
            event::ADDR => address = true,
            event::CLOSED => ended = true,
            event::RESOLVED => {
                let addr = (e.flags == 0).then(|| e.b.to_le_bytes());
                state.sync.resolved(now, e.a, addr);
            }
            _ => {}
        }
    }
    if session.take_rescan() {
        address = true;
    }
    if ended {
        line("timesync: netstackd ended the session (no network time)");
        drop_session(state, now);
        return false;
    }
    if address {
        on_address(state, now);
    }
    taken == DRAIN_PER_PASS
}

/// Every datagram of the client socket (bounded per pass), handed to the machine. `true` =
/// more may wait.
fn read_datagrams(state: &mut State, now: u64) -> bool {
    let (Some(session), Some(udp)) = (state.session.as_ref(), state.udp.as_mut()) else {
        return false;
    };
    let mut buf = [0u8; DATAGRAM_MAX];
    for _ in 0..DRAIN_PER_PASS {
        let d = match session.recv_from(udp, &mut buf) {
            Ok(Some(d)) => d,
            Ok(None) | Err(_) => return false,
        };
        if d.len > buf.len() {
            continue;
        }
        let from = Endpoint { addr: d.from.ip, port: d.from.port };
        match state.sync.datagram(now, from, &buf[..d.len]) {
            Heard::Refused(why) => {
                if state.refusal_lines < MAX_REFUSAL_LINES {
                    line(&format!("timesync: server refused ({why:?})"));
                }
                state.refusal_lines = state.refusal_lines.saturating_add(1);
            }
            Heard::Sample(_) | Heard::Stray => {}
        }
    }
    true
}

fn drop_session(state: &mut State, now: u64) {
    state.udp = None;
    state.session = None;
    state.sync.set_link(now, false, [[0; 4]; 2]);
}

/// Runs what the machine says is due: resolve a name, send a query, offer a sample.
fn carry(state: &mut State, now: u64) {
    for action in state.sync.poll(now) {
        match action {
            Action::Resolve { tag, name } => {
                let asked =
                    state.session.as_mut().is_some_and(|s| s.resolve(tag, name.as_bytes()).is_ok());
                if !asked {
                    // The machine retries a failed name after its retry interval.
                    state.sync.resolved(now, tag, None);
                }
            }
            Action::Send { to, packet, .. } => {
                let to = WireAddr { ip: to.addr, port: to.port };
                if let (Some(session), Some(udp)) = (state.session.as_ref(), state.udp.as_mut()) {
                    // A refused send is a query without an answer: its deadline rotates.
                    let _ = session.send_to(udp, to, &packet);
                }
            }
            Action::Set { sample, from } => offer_sample(state, &sample, from),
        }
    }
}

// --- timed ----------------------------------------------------------------------------------

fn offer_sample(state: &mut State, sample: &Sample, from: Candidate) {
    let uncertainty = u32::try_from(sample.uncertainty_ns).unwrap_or(u32::MAX);
    let Some(offset_ns) =
        offer(state, WallSource::Network, sample.epoch_ns, sample.mono_ns, uncertainty)
    else {
        return;
    };
    if !core::mem::replace(&mut state.anchored_line, true) {
        line(&format!("timesync: anchored (sntp) server={}", from.label()));
    }
    if state.rtc.writable() && !state.rtc_written && state.rtc_write.is_none() {
        state.rtc_write = Some(plan_from(sample.epoch_ns, sample.mono_ns, now_ns()));
    }
    line(&format!("timesync: check offset_us={} server={}", offset_ns / 1000, from.label()));
}

/// `OP_SET_WALLTIME` to timed: the applied offset (ns), or `None` with one line on a refusal.
fn offer(
    state: &mut State,
    source: WallSource,
    epoch_ns: u64,
    mono_ns: u64,
    uncertainty_ns: u32,
) -> Option<i64> {
    state.nonce = state.nonce.wrapping_add(1);
    let nonce = state.nonce;
    let req = encode_set_walltime_req(&SetWalltimeReq {
        nonce,
        source,
        epoch_ns,
        mono_ns,
        uncertainty_ns,
    });
    let mut out = [0u8; SET_WALLTIME_RSP_LEN];
    let rsp = nexus_ipc::exchange::call_into(topo::TIMED.send, topo::REPLY, &req, &mut out)
        .ok()
        .and_then(|n| decode_set_walltime_rsp(out.get(..n)?))
        .filter(|r| r.nonce == nonce);
    match rsp {
        Some(r) if r.status == STATUS_OK => Some(r.offset_ns),
        Some(r) => {
            line(&format!("timesync: set refused (status={})", r.status));
            None
        }
        None => {
            line("timesync: timed unreachable");
            None
        }
    }
}
