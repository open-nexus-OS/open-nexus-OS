// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0
//
//! CONTEXT: `nx lab peer` — the rungs this node asks of the device, and the stranger (TASK-0331
//! P1; the asker's flight follows dsoftbusd's `os/local_calls.rs`). One call at a time, each on
//! its own mux stream: the bulk to the device's diag sink (R6), a samgr resolve that carries a
//! forced trace context with this run's trace id (R7), and a stream the lab row grants no right
//! to, which must come back as `RST{acl}` (R8). A call whose session ended is asked again on
//! the next one (three tries). The stranger runs last (R9): an id the device's policy does not
//! name announces from this host's address and sends exactly ONE handshake MSG1 from its own
//! port — a MSG1 from an admitted address takes a token of that address's bucket before the
//! endpoint is matched, so a second one would be a different proof.
//! OWNERS: @tools-team
//! STATUS: Functional
//! API_STABILITY: Unstable
//! TEST_COVERAGE: `tests.rs` (two nodes over loopback sockets; the stranger gets no answer)

use std::collections::VecDeque;
use std::net::SocketAddrV4;

use dsoftbus_core::diag::{decode_answer, pattern_byte};
use dsoftbus_core::discovery::{DeviceId, Discovery};
use dsoftbus_core::mux_v2::{
    rst_reason, PriorityClass, SendBudgetOutcome, StreamId, StreamName, StreamState, WindowCredit,
    DEFAULT_INITIAL_STREAM_CREDIT,
};
use dsoftbus_core::trace_ctx::{SpanId, TraceContext, TraceId};
use dsoftbus_core::transport::{ConnectionId, Identity, Session, Stats, MAX_DATAGRAM, MS};
use nexus_noise_xk::StaticKeypair;

use super::io::Io;
use super::link::{stream_name, Link, DIAG};
use super::summary::{Asked, Plan, Stranger};

/// The name the resolve asks for: a service every image runs.
const RESOLVE_NAME: &[u8] = b"bundlemgrd";
/// samgrd's `RESOLVE_STATUS` answer: `S`, `M`, version 1, op 6 with the answer bit, status.
const RESOLVE_ANSWER_HEAD: [u8; 4] = [b'S', b'M', 1, 6 | 0x80];
/// Diag DATA frames carry this many bytes.
const DIAG_CHUNK: usize = 4096;
/// Priorities: requests on the control class, the bulk on a bulk class (as the device's own).
const PRI_CONTROL: u8 = 1;
const PRI_BULK: u8 = 6;
/// An answer is at most this long (anything longer is not one of ours).
const MAX_ANSWER: usize = 64;
/// A call the device neither answers nor resets ends after this long.
const CALL_GIVE_UP_NS: u64 = 60_000 * MS;
/// A call is asked again on a new session this often.
const MAX_TRIES: u8 = 3;
/// The base of this tool's stream counters. A session's stream names are ONE name space for
/// both ends (the mux refuses a duplicate), and a device counts its own calls from 1: the lab
/// counts from here, the dialer on odd and the responder on even counters.
const SEQ_BASE: u32 = 0x1ab0_0000;
/// The stranger: announces, the gap between its steps, how long it listens for an answer.
const STRANGER_ANNOUNCES: u32 = 2;
const STRANGER_GAP_NS: u64 = 1_000 * MS;
const STRANGER_LISTEN_NS: u64 = 3_000 * MS;

/// What a call asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Diag(u32),
    Resolve,
    Refused,
}

/// The call in flight.
struct Call {
    kind: Kind,
    sid: StreamId,
    pri: PriorityClass,
    sent: u32,
    fin: bool,
    answer: Vec<u8>,
    started: u64,
    base: Stats,
}

/// The asker's rungs.
pub(crate) struct Ladder {
    queue: VecDeque<(Kind, u8)>,
    call: Option<Call>,
    seq: u32,
    trace: u64,
    span: u64,
}

impl Ladder {
    /// The rungs of `plan`; `trace` and `span` are this run's random trace context.
    pub(crate) fn new(plan: &Plan, trace: u64, span: u64) -> Self {
        let mut queue = VecDeque::new();
        if let Some(total) = plan.ask_diag {
            queue.push_back((Kind::Diag(total), 0));
        }
        if plan.ask_resolve {
            queue.push_back((Kind::Resolve, 0));
        }
        if plan.ask_refused {
            queue.push_back((Kind::Refused, 0));
        }
        Self { queue, call: None, seq: 0, trace, span }
    }

    /// Every rung was asked and ended (answered, refused or given up).
    pub(crate) fn done(&self) -> bool {
        self.queue.is_empty() && self.call.is_none()
    }

    /// When the call in flight gives up.
    pub(crate) fn next_deadline(&self) -> Option<u64> {
        self.call.as_ref().map(|c| c.started.saturating_add(CALL_GIVE_UP_NS))
    }

    /// The session ended: the call in flight is asked again on the next one.
    pub(crate) fn on_down(&mut self) {
        if let Some(call) = self.call.take() {
            if let Some(front) = self.queue.front_mut().filter(|(k, _)| *k == call.kind) {
                front.1 = front.1.saturating_add(1);
            }
        }
        self.queue.retain(|(_, tries)| *tries < MAX_TRIES);
    }

    /// Moves the rungs on over an up session: opens the next call, sends, reads its end.
    pub(crate) fn progress(
        &mut self,
        link: &mut Link,
        own: &DeviceId,
        now: u64,
        asked: &mut Asked,
    ) {
        loop {
            if self.call.is_none() {
                if self.queue.is_empty() {
                    return;
                }
                if !self.open(link, own, now, asked) {
                    continue;
                }
            }
            self.send(link);
            if !self.receive(link, now, asked) {
                return;
            }
        }
    }

    /// Opens the front rung's stream; `false` if the mux refused it (the rung is over).
    fn open(&mut self, link: &mut Link, own: &DeviceId, now: u64, asked: &mut Asked) -> bool {
        let Some(&(kind, _)) = self.queue.front() else { return false };
        let (prefix, pri, ctx) = match kind {
            Kind::Diag(_) => (DIAG, PRI_BULK, None),
            Kind::Resolve => {
                let ctx = TraceContext::start_at_edge(
                    own.as_str(),
                    TraceId(self.trace),
                    SpanId(self.span),
                    true,
                );
                asked.trace = self.trace.to_string();
                ("samgr", PRI_CONTROL, Some(ctx))
            }
            Kind::Refused => ("statefs", PRI_CONTROL, None),
        };
        self.seq = self.seq.wrapping_add(1);
        let counter = SEQ_BASE | (self.seq << 1 & 0xffff) | u32::from(link.initiator);
        let base = link.session.stats();
        let credit = WindowCredit::new(DEFAULT_INITIAL_STREAM_CREDIT);
        let opened = match (
            link.next_stream_id(),
            PriorityClass::new(pri),
            StreamName::new(stream_name(prefix, counter)),
        ) {
            (Some(sid), Some(pri), Ok(name)) => link
                .mux
                .as_mut()
                .is_some_and(|m| m.open_stream_with_context(sid, pri, name, credit, ctx).is_ok())
                .then_some((sid, pri)),
            _ => None,
        };
        let Some((sid, pri)) = opened else {
            // Not a rung the mux takes on this session: it is over, unanswered.
            self.queue.pop_front();
            return false;
        };
        self.call = Some(Call {
            kind,
            sid,
            pri,
            sent: 0,
            fin: false,
            answer: Vec::new(),
            started: now,
            base,
        });
        true
    }

    fn send(&mut self, link: &mut Link) {
        let (Some(call), Some(mux)) = (self.call.as_mut(), link.mux.as_mut()) else { return };
        if call.fin {
            return;
        }
        match call.kind {
            Kind::Resolve => match mux.send_data(call.sid, call.pri, RESOLVE_NAME) {
                Ok(SendBudgetOutcome::Sent { .. }) => {}
                Ok(SendBudgetOutcome::WouldBlock { .. }) => return,
                Err(_) => {}
            },
            Kind::Diag(total) => {
                // `count:u32le`, then the pattern; the mux's credit bounds what is queued —
                // WouldBlock ends this turn.
                let end = total.saturating_add(4);
                let header = total.to_le_bytes();
                let mut chunk = [0u8; DIAG_CHUNK];
                while call.sent < end {
                    let n = ((end - call.sent) as usize).min(DIAG_CHUNK);
                    for (k, b) in chunk[..n].iter_mut().enumerate() {
                        let at = call.sent + k as u32;
                        *b = header
                            .get(at as usize)
                            .copied()
                            .unwrap_or_else(|| pattern_byte(at - 4));
                    }
                    match mux.send_data(call.sid, call.pri, &chunk[..n]) {
                        Ok(SendBudgetOutcome::Sent { .. }) => call.sent += n as u32,
                        Ok(SendBudgetOutcome::WouldBlock { .. }) => return,
                        Err(_) => break,
                    }
                }
            }
            // No request: the device decides on the stream's name before it reads a byte.
            Kind::Refused => {}
        }
        let _ = mux.close_stream(call.sid, call.pri);
        call.fin = true;
    }

    /// Reads the call's answer; `true` when the call ended (the next rung may open).
    fn receive(&mut self, link: &mut Link, now: u64, asked: &mut Asked) -> bool {
        let cur = link.session.stats();
        let (Some(call), Some(mux)) = (self.call.as_mut(), link.mux.as_mut()) else { return false };
        let mut buf = [0u8; MAX_ANSWER];
        while mux.readable(call.sid) > 0 && call.answer.len() < MAX_ANSWER {
            match mux.read(call.sid, &mut buf[..MAX_ANSWER - call.answer.len()]) {
                Ok(n) if n > 0 => call.answer.extend_from_slice(&buf[..n]),
                _ => break,
            }
        }
        let reset = match mux.stream_state(call.sid) {
            Some(StreamState::Closed) if mux.readable(call.sid) == 0 => None,
            Some(StreamState::Reset) => {
                Some(rst_reason::label(mux.reset_reason(call.sid).unwrap_or(0)).to_string())
            }
            None => Some("gone".to_string()),
            _ if now >= call.started.saturating_add(CALL_GIVE_UP_NS) => {
                let _ = mux.reset_stream(call.sid, call.pri);
                Some("unanswered".to_string())
            }
            _ => return false,
        };
        let _ = mux.release_stream(call.sid);
        let a = call.answer.as_slice();
        match (call.kind, reset) {
            (Kind::Refused, reason) => asked.right_refused = reason.or(Some("served".to_string())),
            (_, Some(reason)) => asked.call_refused = Some(reason),
            (Kind::Diag(_), None) => {
                if let Some((count, ok)) = decode_answer(a) {
                    let ms = (now.saturating_sub(call.started) / MS).max(1);
                    asked.diag_bytes = count;
                    asked.diag_ok = ok;
                    asked.kbps = u64::from(count) * 8 / ms;
                    asked.retransmits = cur.retransmits.saturating_sub(call.base.retransmits);
                }
            }
            (Kind::Resolve, None) => {
                if a.len() >= 5 && a[..4] == RESOLVE_ANSWER_HEAD {
                    asked.resolve_status = Some(a[4]);
                }
            }
        }
        self.call = None;
        self.queue.pop_front();
        true
    }
}

/// Where the stranger is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Idle,
    Announce { at: u64, left: u32 },
    Msg1 { at: u64 },
    Listen { until: u64 },
    Done,
}

/// The stranger: an identity nobody's policy names, on this host's address.
pub(crate) struct StrangerRun {
    keys: StaticKeypair,
    id: DeviceId,
    eph_seed: [u8; 32],
    step: Step,
    /// The device's static key and session endpoint, taken when the stranger starts.
    target: Option<([u8; 32], SocketAddrV4)>,
}

impl StrangerRun {
    /// A stranger from a fresh secret (never stored).
    pub(crate) fn new(secret: [u8; 32], eph_seed: [u8; 32], out: &mut Stranger) -> Self {
        let keys = StaticKeypair::from_secret(secret);
        let id = DeviceId::from_static_key(&keys.public);
        out.id = id.as_str().to_string();
        Self { keys, id, eph_seed, step: Step::Idle, target: None }
    }

    pub(crate) fn started(&self) -> bool {
        self.step != Step::Idle
    }

    pub(crate) fn done(&self) -> bool {
        self.step == Step::Done
    }

    /// Starts the attempt against the device at `addr` whose static key is `key`.
    pub(crate) fn start(&mut self, now: u64, key: [u8; 32], addr: SocketAddrV4) {
        if self.step == Step::Idle {
            self.target = Some((key, addr));
            self.step = Step::Announce { at: now, left: STRANGER_ANNOUNCES };
        }
    }

    pub(crate) fn next_deadline(&self) -> Option<u64> {
        match self.step {
            Step::Announce { at, .. } | Step::Msg1 { at } => Some(at),
            Step::Listen { until } => Some(until),
            Step::Idle | Step::Done => None,
        }
    }

    /// A datagram reached the stranger's socket.
    pub(crate) fn on_answer(&mut self, out: &mut Stranger) {
        out.answers = out.answers.saturating_add(1);
    }

    /// Whatever is due at `now`.
    pub(crate) fn on_deadline(&mut self, now: u64, io: &Io, out: &mut Stranger) {
        let Some((key, addr)) = self.target else { return };
        match self.step {
            Step::Announce { at, left } if now >= at => {
                let packet = Discovery::new(self.id, now).announce_packet(
                    io.stranger_port(),
                    &self.keys.public,
                    &[],
                );
                if packet.is_ok_and(|p| io.stranger_announce(&p)) {
                    out.announces_sent += 1;
                }
                let at = now.saturating_add(STRANGER_GAP_NS);
                self.step = match left {
                    0 | 1 => Step::Msg1 { at },
                    _ => Step::Announce { at, left: left - 1 },
                };
            }
            Step::Msg1 { at } if now >= at => {
                // The first flight of a real XK handshake toward the device's key — exactly one
                // datagram; the session object is dropped, nothing retransmits.
                let ident =
                    Identity { local: self.keys, remote_static: key, eph_seed: self.eph_seed };
                let mut session = Session::connect(ConnectionId(0x5712_a9e1), &ident);
                let mut datagram = [0u8; MAX_DATAGRAM];
                if let Some(n) = session.poll_transmit(now, &mut datagram) {
                    if io.stranger_send(addr, &datagram[..n]) {
                        out.msg1_sent += 1;
                    }
                }
                self.step = Step::Listen { until: now.saturating_add(STRANGER_LISTEN_NS) };
            }
            Step::Listen { until } if now >= until => {
                out.ran = true;
                self.step = Step::Done;
            }
            _ => {}
        }
    }
}
