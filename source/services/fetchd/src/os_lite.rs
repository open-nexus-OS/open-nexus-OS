// Copyright 2026 Open Nexus OS Contributors
// SPDX-License-Identifier: Apache-2.0

//! CONTEXT: fetchd's ONE loop (ADR-0112, TASK-0370 P0 service loop). It says `fetchd: ready`
//! and waits in exactly one place, the ServiceLoop waitset over:
//!   - SERVER: `OP_GET` from a holder of `net.fetch` (the reply capability is held until the
//!     one answer),
//!   - NET_EVENTS: the session's events (the socket's edges, `RESOLVED`, the session's end);
//!     the drained hook takes them,
//!   - TIMER: one declared protocol deadline — the earliest accepted request's answer.
//! The stack's session and the trust set are opened at the first accepted request (nothing at
//! start depends on the stack or the volume). The machine decides; this file carries frames.
//! No line names a URL, a host, an address or a time value.
//! OWNERS: @networking
//! STATUS: Experimental (TASK-0194 P2)
//! API_STABILITY: Internal
//! TEST_COVERAGE: the machine in tests/job.rs; QEMU `fetchd: ready`, `fetchd: trust loaded`,
//!   `SELFTEST: tls fetch …` and `SELFTEST: tls reject …` on the dhcp lane
//! ADR: docs/adr/0112-fetchd-owns-outbound-https-for-callers-without-a-connection-of-their-own.md

use alloc::boxed::Box;
use alloc::format;
use alloc::sync::Arc;

use nexus_ipc::service_loop::{
    AfterDrain, DeadlineKind, DeadlineSource, NotifySource, Request, Responder, ServiceLoop,
};
use nexus_ipc::ReplyCap;
use nexus_net::client::{Session, SessionIo, TcpOptions};
use nexus_net::layout::{event, tcp, SESSION_SOCK};
use nexus_net::wire::WireAddr;
use nexus_service_topology::slots::fetchd as topo;
use nexus_tls::{ClientContext, Clock, Entropy, PinPolicy};
use nexus_tls_os::ipc::Ipc;
use nexus_tls_os::trust::{PINS_BYTES_MAX, PINS_PATH, ROOTS_BYTES_MAX, ROOTS_PATH};
use nexus_tls_os::{RngdEntropy, SystemTrust, TimedClock};

use crate::job::{Env, Fetcher, Link, StackError, Tls};
use crate::wire::{reason, status, Reply};

/// The entry's error: the step that failed.
pub type Result<T> = core::result::Result<T, &'static str>;

/// The capability a request's sender must hold.
const CAP: &str = "net.fetch";
/// policyd's delegated capability check and its allow status (`nexus_ipc::policyd`).
const OP_CHECK_CAP_DELEGATED: u8 = 5;
const STATUS_ALLOW: u8 = 0;
/// The netstackd session number (one session per process).
const SESSION_NUMBER: u32 = 0;
/// Events taken per pass; more = the hook asks for another pass.
const DRAIN_PER_PASS: usize = 16;

/// Everything outside the machine: the stack's session, policyd, the volume, the console.
struct Os {
    session: Option<Session>,
    /// The handshake's entropy source (leaked once: the provider wants it `'static`).
    entropy: Option<&'static dyn Entropy>,
    policy_nonce: u32,
}

struct State {
    fetcher: Fetcher<Os>,
    os: Os,
}

/// The kernel's clock (ns); a refused read is 0 (nothing becomes due early on it).
fn now_ns() -> u64 {
    nexus_abi::nsec().unwrap_or(0)
}

fn line(text: &str) {
    let _ = nexus_abi::debug_println(text);
}

impl Os {
    /// The session with the stack, opened at the first use.
    fn session(&mut self) -> core::result::Result<&mut Session, StackError> {
        if self.session.is_none() {
            let opened =
                Session::open(topo::NETSTACKD.send, topo::REPLY, topo::NET_EVENTS, SESSION_NUMBER);
            match opened {
                Ok(session) => self.session = Some(session),
                Err(_) => line("fetchd: netstackd session refused"),
            }
        }
        self.session.as_mut().ok_or(StackError::NoSession)
    }
}

impl Env for Os {
    type Stream = SessionIo;
    type Who = ReplyCap;

    fn holds_net_fetch(&mut self, sender: u64) -> bool {
        self.policy_nonce = self.policy_nonce.wrapping_add(1);
        let nonce = self.policy_nonce;
        let Some(frame) =
            nexus_ipc::policyd::encode_check_cap_delegated(nonce, sender, CAP.as_bytes())
        else {
            return false;
        };
        let mut buf = [0u8; 64];
        let verdict = nexus_ipc::exchange::call_matching(
            topo::POLICYD.send,
            topo::REPLY,
            &frame,
            &mut buf,
            |rsp| nexus_ipc::policyd::decode_status_v2(rsp, OP_CHECK_CAP_DELEGATED, nonce),
        );
        matches!(verdict, Ok(STATUS_ALLOW))
    }

    fn load_tls(&mut self) -> Option<Tls> {
        let bundles = (
            crate::volume::read(ROOTS_PATH, ROOTS_BYTES_MAX),
            crate::volume::read(PINS_PATH, PINS_BYTES_MAX),
        );
        let (Some(roots), Some(pins)) = bundles else {
            line("fetchd: trust unavailable (reason=volume)");
            return None;
        };
        let trust = match SystemTrust::from_bytes(&roots, &pins) {
            Ok(trust) => trust,
            Err(reject) => {
                line(&format!("fetchd: trust unavailable (reason={})", reject.label()));
                return None;
            }
        };
        let (root_count, pin_count) = trust.counts();
        let entropy = *self.entropy.get_or_insert_with(|| {
            Box::leak(Box::new(RngdEntropy::new(Ipc::new(topo::REPLY), topo::RNGD.send)))
        });
        let clock: Arc<dyn Clock> =
            Arc::new(TimedClock::new(Ipc::new(topo::REPLY), topo::TIMED.send));
        let SystemTrust { store, pins } = trust;
        match ClientContext::new(entropy, clock.clone(), store, pins.clone(), PinPolicy::Required) {
            Ok(ctx) => {
                line(&format!("fetchd: trust loaded (roots={root_count} pins={pin_count})"));
                Some(Tls { ctx, pins, clock })
            }
            Err(reject) => {
                line(&format!("fetchd: trust unavailable (reason={})", reject.label()));
                None
            }
        }
    }

    fn resolve(&mut self, tag: u32, host: &str) -> core::result::Result<(), StackError> {
        self.session()?.resolve(tag, host.as_bytes()).map_err(|_| StackError::Refused)
    }

    fn connect(&mut self, to: WireAddr) -> core::result::Result<SessionIo, StackError> {
        let session = self.session()?;
        let tcp =
            session.tcp_connect(to, TcpOptions::default()).map_err(|_| StackError::Refused)?;
        Ok(session.io(tcp))
    }

    fn link(&mut self, stream: &SessionIo) -> Link {
        let socket = stream.socket();
        let state = socket.state();
        if socket.error() != 0 || state & tcp::RESET != 0 {
            Link::Down
        } else if state & tcp::ESTABLISHED != 0 {
            Link::Up
        } else {
            Link::Pending
        }
    }

    fn retire(&mut self, handle: u32) {
        // A session that is gone took its sockets with it.
        if let Some(session) = self.session.as_mut() {
            let _ = session.shutdown(handle);
            let _ = session.close(handle);
        }
    }

    fn stamp(&mut self, _pass_ns: u64) -> u64 {
        now_ns()
    }

    fn answer(&mut self, who: ReplyCap, reply: &Reply) {
        match reply.status {
            status::OK => line(&format!(
                "fetchd: get ok (http={} bytes={} connect_ms={} handshake_ms={} total_ms={})",
                reply.http_status,
                reply.body_len,
                reply.connect_ms,
                reply.handshake_ms,
                reply.total_ms
            )),
            status::REFUSED => {
                line(&format!("fetchd: get refused (reason={})", reason::label(reply.reason)))
            }
            status::DENIED => line("fetchd: denied (cap=net.fetch)"),
            other => line(&format!("fetchd: get {}", status::label(other))),
        }
        // A requester that is gone loses its answer, never the service.
        let _ = who.reply_and_close(&reply.encode());
    }
}

/// Builds the state and runs the loop; never returns.
pub fn service_main_loop() -> Result<()> {
    nexus_abi::service_verdict_arm();
    let mut state = Box::new(State {
        fetcher: Fetcher::new(),
        os: Os { session: None, entropy: None, policy_nonce: 0 },
    });
    let _ = nexus_service_entry::ready("fetchd: ready");
    nexus_abi::service_verdict_flush("fetchd");
    ServiceLoop::new("fetchd", topo::SERVER, on_request)
        .with_notifies([NotifySource { recv_slot: topo::NET_EVENTS.recv, on_frame: on_net_wake }])
        .with_deadlines(topo::TIMER, [GIVE_UP])
        .on_drained(drained)
        .run(&mut *state)
}

/// The one deadline: the earliest accepted request's answer.
const GIVE_UP: DeadlineSource<State> = DeadlineSource {
    kind: DeadlineKind::Protocol,
    slack_ns: 10_000_000,
    next: |s| s.fetcher.deadline(),
    run: |s, now| s.fetcher.expire(&mut s.os, now),
};

/// `OP_GET`. A request without a reply capability has nowhere to be answered and is dropped.
fn on_request(state: &mut State, request: &Request<'_>, responder: &mut Responder<'_>) {
    let Some(who) = responder.take_cap() else { return };
    let State { fetcher, os } = state;
    fetcher.request(os, now_ns(), request.sender_service_id, request.frame, who);
}

/// A wake frame of the event endpoint: the work is the drained hook's.
fn on_net_wake(_state: &mut State, _hdr: &nexus_abi::MsgHeader, _frame: &[u8]) {}

/// Once per wake, last before the park decision: the session's events, then as far as the
/// running fetch's socket allows; park only on an armed, empty event ring.
fn drained(state: &mut State, _wake_ns: u64) -> AfterDrain {
    // The wake's time is read once per wake, and a fetch whose peer answers at once runs
    // through several passes of one wake.
    let now = now_ns();
    let State { fetcher, os } = state;
    let Some(session) = os.session.as_mut() else { return AfterDrain::Park };
    session.disarm();
    let mut stir = session.take_rescan();
    let mut lost = false;
    let mut resolved: Option<(u32, Option<[u8; 4]>)> = None;
    let mut taken = 0;
    while taken < DRAIN_PER_PASS {
        let Ok(Some(e)) = session.next_event() else { break };
        taken += 1;
        if e.sock != SESSION_SOCK {
            stir = true;
            continue;
        }
        match e.kind {
            event::CLOSED => lost = true,
            // One resolve is in flight at most (one fetch runs).
            event::RESOLVED => resolved = Some((e.a, (e.flags == 0).then(|| e.b.to_le_bytes()))),
            _ => {}
        }
    }
    if lost {
        line("fetchd: netstackd ended the session");
        os.session = None;
        fetcher.session_lost(os, now);
        return AfterDrain::Park;
    }
    if let Some((tag, addr)) = resolved {
        fetcher.resolved(os, now, tag, addr);
    }
    if stir {
        fetcher.drive(os, now);
    }
    let Some(session) = os.session.as_mut() else { return AfterDrain::Park };
    match session.arm_park() {
        Ok(true) if taken < DRAIN_PER_PASS => AfterDrain::Park,
        Ok(_) => AfterDrain::Again,
        Err(_) => {
            line("fetchd: event ring broken");
            os.session = None;
            fetcher.session_lost(os, now);
            AfterDrain::Park
        }
    }
}
